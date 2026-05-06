use std::collections::HashSet;

use base64::{
    engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD},
    Engine as _,
};
use chrono::{DateTime, SecondsFormat, Utc};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqlitePool};

use crate::{
    models::{
        GmailSyncCursorStatus, GmailSyncMode, GmailSyncResult, GmailSyncScope,
        GmailSyncStatusSummary, ProviderEmailSummary,
    },
    oauth,
};

const GMAIL_MESSAGES_URL: &str = "https://gmail.googleapis.com/gmail/v1/users/me/messages";
const GMAIL_HISTORY_URL: &str = "https://gmail.googleapis.com/gmail/v1/users/me/history";
const GMAIL_PROFILE_URL: &str = "https://gmail.googleapis.com/gmail/v1/users/me/profile";
const GMAIL_READONLY_SCOPE: &str = "https://www.googleapis.com/auth/gmail.readonly";
const GMAIL_SYNC_LIMIT: &str = "25";
const GMAIL_HISTORY_LIMIT: &str = "100";

pub fn init() {}

pub async fn sync_gmail_account(
    pool: &SqlitePool,
    account_id: i64,
    scope: Option<GmailSyncScope>,
) -> Result<GmailSyncResult, String> {
    sync_gmail_account_with_mode(
        pool,
        account_id,
        scope.unwrap_or_default(),
        GmailSyncMode::Manual,
    )
    .await
}

pub async fn sync_background_gmail_accounts(
    pool: &SqlitePool,
) -> Result<Vec<GmailSyncResult>, String> {
    let accounts = google_accounts_for_background_sync(pool).await?;
    let mut results = Vec::new();

    for account in accounts {
        if !account.background_enabled || !has_gmail_scope(&account.scopes) {
            continue;
        }

        if let Ok(result) = sync_gmail_account_with_mode(
            pool,
            account.id,
            GmailSyncScope::Inbox,
            GmailSyncMode::Background,
        )
        .await
        {
            results.push(result);
        }
    }

    Ok(results)
}

pub async fn recent_provider_emails(
    pool: &SqlitePool,
) -> Result<Vec<ProviderEmailSummary>, String> {
    sqlx::query_as::<_, ProviderEmailSummary>(
        "SELECT
            id, account_id, provider, provider_message_id, provider_thread_id,
            sender, subject, snippet, received_at, synced_at
         FROM provider_emails
         ORDER BY received_at DESC, id DESC
         LIMIT 5",
    )
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())
}

pub async fn gmail_sync_statuses(pool: &SqlitePool) -> Result<Vec<GmailSyncStatusSummary>, String> {
    sqlx::query_as::<_, GmailSyncStatusSummary>(
        "SELECT
            account_id, provider, scope, current_history_id,
            last_successful_sync_at, last_attempted_sync_at, last_error,
            last_sync_mode, background_enabled
         FROM provider_email_sync_state
         ORDER BY account_id ASC, scope ASC",
    )
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())
}

async fn sync_gmail_account_with_mode(
    pool: &SqlitePool,
    account_id: i64,
    scope: GmailSyncScope,
    sync_mode: GmailSyncMode,
) -> Result<GmailSyncResult, String> {
    let attempted_at = now_rfc3339();

    ensure_google_account_with_gmail_scope(pool, account_id).await?;
    record_gmail_sync_attempt(pool, account_id, scope, sync_mode, &attempted_at).await?;

    let result = async {
        let access_token = oauth::get_valid_google_access_token(pool, account_id).await?;
        let http_client = Client::new();

        sync_gmail_account_with_client(
            pool,
            &http_client,
            account_id,
            &access_token,
            scope,
            sync_mode,
        )
        .await
    }
    .await;

    if let Err(error) = &result {
        record_gmail_sync_error(pool, account_id, scope, sync_mode, &attempted_at, error).await?;
    }

    result
}

async fn sync_gmail_account_with_client(
    pool: &SqlitePool,
    http_client: &Client,
    account_id: i64,
    access_token: &str,
    scope: GmailSyncScope,
    sync_mode: GmailSyncMode,
) -> Result<GmailSyncResult, String> {
    let state = gmail_sync_state(pool, account_id, scope).await?;
    let synced_at = now_rfc3339();
    let (counts, current_history_id, cursor_status) =
        if let Some(history_id) = state.current_history_id {
            match run_incremental_sync(
                pool,
                http_client,
                account_id,
                access_token,
                scope,
                &history_id,
                &synced_at,
            )
            .await
            {
                Ok((counts, current_history_id)) => (
                    counts,
                    current_history_id,
                    GmailSyncCursorStatus::Incremental,
                ),
                Err(GmailSyncFailure::ExpiredHistoryId) => {
                    let (counts, current_history_id) = run_initial_sync(
                        pool,
                        http_client,
                        account_id,
                        access_token,
                        scope,
                        &synced_at,
                    )
                    .await?;

                    (counts, current_history_id, GmailSyncCursorStatus::Reset)
                }
                Err(GmailSyncFailure::Other(error)) => return Err(error),
            }
        } else {
            let (counts, current_history_id) = run_initial_sync(
                pool,
                http_client,
                account_id,
                access_token,
                scope,
                &synced_at,
            )
            .await?;

            (
                counts,
                current_history_id,
                GmailSyncCursorStatus::Initialized,
            )
        };

    record_gmail_sync_success(
        pool,
        account_id,
        scope,
        sync_mode,
        &current_history_id,
        &synced_at,
    )
    .await?;

    Ok(GmailSyncResult {
        account_id,
        scope,
        sync_mode,
        cursor_status,
        messages_fetched: counts.fetched,
        messages_inserted: counts.inserted,
        messages_updated: counts.updated,
        messages_skipped_duplicates: counts.skipped_duplicates,
        messages_stored: counts.inserted + counts.updated,
        synced_at,
    })
}

async fn run_initial_sync(
    pool: &SqlitePool,
    http_client: &Client,
    account_id: i64,
    access_token: &str,
    scope: GmailSyncScope,
    synced_at: &str,
) -> Result<(GmailSyncCounts, String), String> {
    let profile = fetch_gmail_profile(http_client, access_token).await?;
    let message_ids = fetch_recent_gmail_message_ids(http_client, access_token, scope).await?;
    let counts = fetch_store_gmail_messages(
        pool,
        http_client,
        account_id,
        access_token,
        &message_ids,
        synced_at,
    )
    .await?;

    Ok((counts, profile.history_id))
}

async fn run_incremental_sync(
    pool: &SqlitePool,
    http_client: &Client,
    account_id: i64,
    access_token: &str,
    scope: GmailSyncScope,
    start_history_id: &str,
    synced_at: &str,
) -> Result<(GmailSyncCounts, String), GmailSyncFailure> {
    let mut page_token: Option<String> = None;
    let mut message_ids = Vec::new();
    let mut current_history_id = start_history_id.to_string();

    loop {
        let response = fetch_gmail_history(
            http_client,
            access_token,
            scope,
            start_history_id,
            page_token.as_deref(),
        )
        .await?;

        message_ids.extend(message_ids_from_history(&response));
        if let Some(history_id) = response.history_id {
            current_history_id = history_id;
        }
        page_token = normalize_optional_text(response.next_page_token);

        if page_token.is_none() {
            break;
        }
    }

    message_ids.sort();
    message_ids.dedup();

    let counts = fetch_store_gmail_messages(
        pool,
        http_client,
        account_id,
        access_token,
        &message_ids,
        synced_at,
    )
    .await
    .map_err(GmailSyncFailure::Other)?;

    Ok((counts, current_history_id))
}

async fn fetch_store_gmail_messages(
    pool: &SqlitePool,
    http_client: &Client,
    account_id: i64,
    access_token: &str,
    message_ids: &[String],
    synced_at: &str,
) -> Result<GmailSyncCounts, String> {
    let mut counts = GmailSyncCounts {
        fetched: message_ids.len(),
        ..GmailSyncCounts::default()
    };

    for message_id in message_ids {
        let message = fetch_gmail_message(http_client, access_token, message_id).await?;
        let metadata = ProviderEmailMetadata::from_gmail_message(account_id, message, synced_at)?;

        match upsert_provider_email(pool, &metadata).await? {
            EmailUpsertOutcome::Inserted => counts.inserted += 1,
            EmailUpsertOutcome::Updated => counts.updated += 1,
            EmailUpsertOutcome::SkippedDuplicate => counts.skipped_duplicates += 1,
        }
    }

    Ok(counts)
}

async fn ensure_google_account_with_gmail_scope(
    pool: &SqlitePool,
    account_id: i64,
) -> Result<(), String> {
    let scopes = sqlx::query_scalar::<_, String>(
        "SELECT scopes
         FROM accounts
         WHERE id = ?1 AND provider = 'google'",
    )
    .bind(account_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| error.to_string())?
    .ok_or_else(|| "Google account not found.".to_string())?;

    if !has_gmail_scope(&scopes) {
        return Err("Reconnect Google to grant Gmail read permission.".to_string());
    }

    Ok(())
}

async fn google_accounts_for_background_sync(
    pool: &SqlitePool,
) -> Result<Vec<GoogleAccountForSync>, String> {
    sqlx::query_as::<_, GoogleAccountForSync>(
        "SELECT
            accounts.id,
            accounts.scopes,
            COALESCE(sync_state.background_enabled, 1) AS background_enabled
         FROM accounts
         LEFT JOIN provider_email_sync_state AS sync_state
            ON sync_state.account_id = accounts.id
            AND sync_state.provider = accounts.provider
            AND sync_state.scope = 'inbox'
         WHERE accounts.provider = 'google'
         ORDER BY accounts.id ASC",
    )
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())
}

async fn gmail_sync_state(
    pool: &SqlitePool,
    account_id: i64,
    scope: GmailSyncScope,
) -> Result<GmailSyncState, String> {
    let current_history_id = sqlx::query_scalar::<_, Option<String>>(
        "SELECT current_history_id
         FROM provider_email_sync_state
         WHERE account_id = ?1 AND provider = 'google' AND scope = ?2",
    )
    .bind(account_id)
    .bind(scope.as_db_value())
    .fetch_optional(pool)
    .await
    .map_err(|error| error.to_string())?
    .flatten()
    .and_then(|history_id| normalize_optional_text(Some(history_id)));

    Ok(GmailSyncState { current_history_id })
}

async fn record_gmail_sync_attempt(
    pool: &SqlitePool,
    account_id: i64,
    scope: GmailSyncScope,
    sync_mode: GmailSyncMode,
    attempted_at: &str,
) -> Result<(), String> {
    sqlx::query(
        "INSERT INTO provider_email_sync_state (
            account_id, provider, scope, last_attempted_sync_at,
            last_sync_mode, background_enabled
         )
         VALUES (?1, 'google', ?2, ?3, ?4, 1)
         ON CONFLICT(provider, account_id, scope)
         DO UPDATE SET
            last_attempted_sync_at = excluded.last_attempted_sync_at,
            last_sync_mode = excluded.last_sync_mode",
    )
    .bind(account_id)
    .bind(scope.as_db_value())
    .bind(attempted_at)
    .bind(sync_mode.as_db_value())
    .execute(pool)
    .await
    .map_err(|error| error.to_string())?;

    Ok(())
}

async fn record_gmail_sync_success(
    pool: &SqlitePool,
    account_id: i64,
    scope: GmailSyncScope,
    sync_mode: GmailSyncMode,
    current_history_id: &str,
    synced_at: &str,
) -> Result<(), String> {
    sqlx::query(
        "INSERT INTO provider_email_sync_state (
            account_id, provider, scope, current_history_id,
            last_successful_sync_at, last_attempted_sync_at, last_error,
            last_sync_mode, background_enabled
         )
         VALUES (?1, 'google', ?2, ?3, ?4, ?4, NULL, ?5, 1)
         ON CONFLICT(provider, account_id, scope)
         DO UPDATE SET
            current_history_id = excluded.current_history_id,
            last_successful_sync_at = excluded.last_successful_sync_at,
            last_attempted_sync_at = excluded.last_attempted_sync_at,
            last_error = NULL,
            last_sync_mode = excluded.last_sync_mode",
    )
    .bind(account_id)
    .bind(scope.as_db_value())
    .bind(current_history_id)
    .bind(synced_at)
    .bind(sync_mode.as_db_value())
    .execute(pool)
    .await
    .map_err(|error| error.to_string())?;

    Ok(())
}

async fn record_gmail_sync_error(
    pool: &SqlitePool,
    account_id: i64,
    scope: GmailSyncScope,
    sync_mode: GmailSyncMode,
    attempted_at: &str,
    error: &str,
) -> Result<(), String> {
    sqlx::query(
        "INSERT INTO provider_email_sync_state (
            account_id, provider, scope, last_attempted_sync_at,
            last_error, last_sync_mode, background_enabled
         )
         VALUES (?1, 'google', ?2, ?3, ?4, ?5, 1)
         ON CONFLICT(provider, account_id, scope)
         DO UPDATE SET
            last_attempted_sync_at = excluded.last_attempted_sync_at,
            last_error = excluded.last_error,
            last_sync_mode = excluded.last_sync_mode",
    )
    .bind(account_id)
    .bind(scope.as_db_value())
    .bind(attempted_at)
    .bind(error)
    .bind(sync_mode.as_db_value())
    .execute(pool)
    .await
    .map_err(|error| error.to_string())?;

    Ok(())
}

async fn fetch_gmail_profile(
    http_client: &Client,
    access_token: &str,
) -> Result<GmailProfileResponse, String> {
    let response = http_client
        .get(GMAIL_PROFILE_URL)
        .bearer_auth(access_token)
        .send()
        .await
        .map_err(|error| format!("Failed to fetch Gmail profile: {error}"))?
        .error_for_status()
        .map_err(|error| format!("Gmail profile request failed: {error}"))?
        .json::<GmailProfileResponse>()
        .await
        .map_err(|error| format!("Failed to parse Gmail profile: {error}"))?;

    if response.history_id.trim().is_empty() {
        return Err("Gmail profile did not include a history id.".to_string());
    }

    Ok(response)
}

async fn fetch_recent_gmail_message_ids(
    http_client: &Client,
    access_token: &str,
    scope: GmailSyncScope,
) -> Result<Vec<String>, String> {
    let response = http_client
        .get(GMAIL_MESSAGES_URL)
        .bearer_auth(access_token)
        .query(&gmail_list_query(scope))
        .send()
        .await
        .map_err(|error| format!("Failed to fetch Gmail message list: {error}"))?
        .error_for_status()
        .map_err(|error| format!("Gmail message list request failed: {error}"))?
        .json::<GmailListResponse>()
        .await
        .map_err(|error| format!("Failed to parse Gmail message list: {error}"))?;

    Ok(response
        .messages
        .unwrap_or_default()
        .into_iter()
        .map(|message| message.id)
        .collect())
}

fn gmail_list_query(scope: GmailSyncScope) -> Vec<(&'static str, &'static str)> {
    let mut query = vec![("maxResults", GMAIL_SYNC_LIMIT)];

    if scope == GmailSyncScope::Inbox {
        query.push(("labelIds", "INBOX"));
    }

    query
}

async fn fetch_gmail_history(
    http_client: &Client,
    access_token: &str,
    scope: GmailSyncScope,
    start_history_id: &str,
    page_token: Option<&str>,
) -> Result<GmailHistoryResponse, GmailSyncFailure> {
    let mut query = vec![
        ("startHistoryId", start_history_id.to_string()),
        ("historyTypes", "messageAdded".to_string()),
        ("maxResults", GMAIL_HISTORY_LIMIT.to_string()),
    ];

    if scope == GmailSyncScope::Inbox {
        query.push(("labelId", "INBOX".to_string()));
    }

    if let Some(page_token) = page_token {
        query.push(("pageToken", page_token.to_string()));
    }

    let response = http_client
        .get(GMAIL_HISTORY_URL)
        .bearer_auth(access_token)
        .query(&query)
        .send()
        .await
        .map_err(|error| {
            GmailSyncFailure::Other(format!("Failed to fetch Gmail history: {error}"))
        })?;

    if response.status() == StatusCode::NOT_FOUND {
        return Err(GmailSyncFailure::ExpiredHistoryId);
    }

    response
        .error_for_status()
        .map_err(|error| GmailSyncFailure::Other(format!("Gmail history request failed: {error}")))?
        .json::<GmailHistoryResponse>()
        .await
        .map_err(|error| GmailSyncFailure::Other(format!("Failed to parse Gmail history: {error}")))
}

fn message_ids_from_history(response: &GmailHistoryResponse) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();

    for record in response.history.as_deref().unwrap_or_default() {
        for message_added in record.messages_added.as_deref().unwrap_or_default() {
            let id = message_added.message.id.trim();

            if !id.is_empty() && seen.insert(id.to_string()) {
                ids.push(id.to_string());
            }
        }
    }

    ids
}

async fn fetch_gmail_message(
    http_client: &Client,
    access_token: &str,
    message_id: &str,
) -> Result<GmailMessageResponse, String> {
    let url = format!("{GMAIL_MESSAGES_URL}/{message_id}");

    http_client
        .get(url)
        .bearer_auth(access_token)
        .query(&[("format", "full")])
        .send()
        .await
        .map_err(|error| format!("Failed to fetch Gmail message: {error}"))?
        .error_for_status()
        .map_err(|error| format!("Gmail message request failed: {error}"))?
        .json::<GmailMessageResponse>()
        .await
        .map_err(|error| format!("Failed to parse Gmail message: {error}"))
}

async fn upsert_provider_email(
    pool: &SqlitePool,
    metadata: &ProviderEmailMetadata,
) -> Result<EmailUpsertOutcome, String> {
    if let Some(message_id) = &metadata.message_id {
        let duplicate = sqlx::query_as::<_, ExistingProviderEmail>(
            "SELECT account_id, provider_message_id
             FROM provider_emails
             WHERE provider = 'google' AND message_id = ?1
             LIMIT 1",
        )
        .bind(message_id)
        .fetch_optional(pool)
        .await
        .map_err(|error| error.to_string())?;

        if let Some(duplicate) = duplicate {
            if duplicate.account_id != metadata.account_id
                || duplicate.provider_message_id != metadata.provider_message_id
            {
                return Ok(EmailUpsertOutcome::SkippedDuplicate);
            }
        }
    }

    let existing_id = sqlx::query_scalar::<_, i64>(
        "SELECT id
         FROM provider_emails
         WHERE provider = 'google'
            AND account_id = ?1
            AND provider_message_id = ?2",
    )
    .bind(metadata.account_id)
    .bind(&metadata.provider_message_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| error.to_string())?;
    let attachment_metadata_json = serde_json::to_string(&metadata.attachments)
        .map_err(|error| format!("Failed to serialize Gmail attachment metadata: {error}"))?;
    let label_ids =
        serde_json::to_string(&metadata.label_ids).map_err(|error| error.to_string())?;

    sqlx::query(
        "INSERT INTO provider_emails (
            account_id, provider, provider_message_id, provider_thread_id,
            sender, recipient_to, recipient_cc, subject, message_id,
            label_ids, snippet, received_at, internal_date, size_estimate,
            plain_text_body, html_body, attachment_metadata_json, history_id,
            synced_at
         )
         VALUES (?1, 'google', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
         ON CONFLICT(provider, account_id, provider_message_id)
         DO UPDATE SET
            provider_thread_id = excluded.provider_thread_id,
            sender = excluded.sender,
            recipient_to = excluded.recipient_to,
            recipient_cc = excluded.recipient_cc,
            subject = excluded.subject,
            message_id = excluded.message_id,
            label_ids = excluded.label_ids,
            snippet = excluded.snippet,
            received_at = excluded.received_at,
            internal_date = excluded.internal_date,
            size_estimate = excluded.size_estimate,
            plain_text_body = excluded.plain_text_body,
            html_body = excluded.html_body,
            attachment_metadata_json = excluded.attachment_metadata_json,
            history_id = excluded.history_id,
            synced_at = excluded.synced_at",
    )
    .bind(metadata.account_id)
    .bind(&metadata.provider_message_id)
    .bind(&metadata.provider_thread_id)
    .bind(&metadata.sender)
    .bind(&metadata.recipient_to)
    .bind(&metadata.recipient_cc)
    .bind(&metadata.subject)
    .bind(&metadata.message_id)
    .bind(&label_ids)
    .bind(&metadata.snippet)
    .bind(&metadata.received_at)
    .bind(&metadata.internal_date)
    .bind(metadata.size_estimate)
    .bind(&metadata.plain_text_body)
    .bind(&metadata.html_body)
    .bind(&attachment_metadata_json)
    .bind(&metadata.history_id)
    .bind(&metadata.synced_at)
    .execute(pool)
    .await
    .map_err(|error| error.to_string())?;

    Ok(if existing_id.is_some() {
        EmailUpsertOutcome::Updated
    } else {
        EmailUpsertOutcome::Inserted
    })
}

fn gmail_header_value(message: &GmailMessageResponse, name: &str) -> Option<String> {
    let payload = message.payload.as_ref()?;

    payload
        .headers
        .iter()
        .find(|header| header.name.eq_ignore_ascii_case(name))
        .map(|header| header.value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn gmail_received_at(message: &GmailMessageResponse) -> Result<String, String> {
    if let Some(internal_date) = &message.internal_date {
        return gmail_internal_date_to_rfc3339(internal_date);
    }

    let date_header = gmail_header_value(message, "Date")
        .ok_or_else(|| "Gmail message did not include internalDate or Date header.".to_string())?;
    let received_at = DateTime::parse_from_rfc2822(&date_header)
        .map_err(|error| format!("Gmail Date header was invalid: {error}"))?
        .with_timezone(&Utc);

    Ok(received_at.to_rfc3339_opts(SecondsFormat::Secs, true))
}

fn gmail_internal_date_to_rfc3339(internal_date: &str) -> Result<String, String> {
    let millis = internal_date
        .parse::<i64>()
        .map_err(|error| format!("Gmail internalDate was invalid: {error}"))?;
    let received_at = DateTime::<Utc>::from_timestamp_millis(millis)
        .ok_or_else(|| "Gmail internalDate was outside supported range.".to_string())?;

    Ok(received_at.to_rfc3339_opts(SecondsFormat::Secs, true))
}

fn parse_gmail_mime(payload: &GmailPayload) -> Result<ParsedGmailMime, String> {
    let mut parsed = ParsedGmailMime::default();

    collect_gmail_mime(payload, &mut parsed)?;

    if parsed.plain_text_body.trim().is_empty() {
        if let Some(html_body) = &parsed.html_body {
            parsed.plain_text_body = html_to_text(html_body);
        }
    }

    Ok(parsed)
}

fn collect_gmail_mime(payload: &GmailPayload, parsed: &mut ParsedGmailMime) -> Result<(), String> {
    let mime_type = payload.mime_type.as_deref().unwrap_or_default();
    let filename = payload.filename.as_deref().unwrap_or_default();

    if !filename.trim().is_empty()
        || payload
            .body
            .as_ref()
            .and_then(|body| body.attachment_id.as_ref())
            .is_some()
    {
        parsed.attachments.push(GmailAttachmentMetadata {
            filename: normalize_optional_text(payload.filename.clone()),
            mime_type: normalize_optional_text(payload.mime_type.clone()),
            size: payload.body.as_ref().and_then(|body| body.size),
            attachment_id: payload
                .body
                .as_ref()
                .and_then(|body| normalize_optional_text(body.attachment_id.clone())),
        });
    } else if let Some(data) = payload.body.as_ref().and_then(|body| body.data.as_ref()) {
        let decoded = decode_gmail_body_data(data)?;

        if mime_type.eq_ignore_ascii_case("text/plain") {
            append_body_segment(&mut parsed.plain_text_body, &decoded);
        } else if mime_type.eq_ignore_ascii_case("text/html") {
            let html_body = parsed.html_body.get_or_insert_with(String::new);

            append_body_segment(html_body, &decoded);
        }
    }

    for part in payload.parts.as_deref().unwrap_or_default() {
        collect_gmail_mime(part, parsed)?;
    }

    Ok(())
}

fn decode_gmail_body_data(data: &str) -> Result<String, String> {
    let data = data.trim();
    let bytes = URL_SAFE_NO_PAD
        .decode(data)
        .or_else(|_| URL_SAFE.decode(data))
        .map_err(|error| format!("Gmail message body data was not valid base64url: {error}"))?;

    Ok(String::from_utf8_lossy(&bytes).to_string())
}

fn append_body_segment(body: &mut String, segment: &str) {
    let segment = segment.trim();

    if segment.is_empty() {
        return;
    }

    if !body.is_empty() {
        body.push_str("\n\n");
    }

    body.push_str(segment);
}

fn html_to_text(html: &str) -> String {
    let mut output = String::new();
    let mut in_tag = false;

    for character in html.chars() {
        match character {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                output.push(' ');
            }
            _ if !in_tag => output.push(character),
            _ => {}
        }
    }

    output
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn has_gmail_scope(scopes: &str) -> bool {
    scopes
        .split_whitespace()
        .any(|scope| scope == GMAIL_READONLY_SCOPE)
}

fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn normalize_optional_text(value: Option<String>) -> Option<String> {
    value
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

#[derive(Debug, Clone)]
struct ProviderEmailMetadata {
    account_id: i64,
    provider_message_id: String,
    provider_thread_id: String,
    sender: String,
    recipient_to: String,
    recipient_cc: String,
    subject: String,
    message_id: Option<String>,
    label_ids: Vec<String>,
    snippet: String,
    received_at: String,
    internal_date: Option<String>,
    size_estimate: Option<i64>,
    plain_text_body: String,
    html_body: Option<String>,
    attachments: Vec<GmailAttachmentMetadata>,
    history_id: Option<String>,
    synced_at: String,
}

impl ProviderEmailMetadata {
    fn from_gmail_message(
        account_id: i64,
        message: GmailMessageResponse,
        synced_at: &str,
    ) -> Result<Self, String> {
        let provider_message_id = message.id.trim().to_string();
        let provider_thread_id = message.thread_id.trim().to_string();

        if provider_message_id.is_empty() {
            return Err("Gmail message did not include an id.".to_string());
        }

        if provider_thread_id.is_empty() {
            return Err("Gmail message did not include a thread id.".to_string());
        }

        let sender = gmail_header_value(&message, "From").unwrap_or_default();
        let recipient_to = gmail_header_value(&message, "To").unwrap_or_default();
        let recipient_cc = gmail_header_value(&message, "Cc").unwrap_or_default();
        let subject = gmail_header_value(&message, "Subject").unwrap_or_default();
        let message_id = gmail_header_value(&message, "Message-ID")
            .or_else(|| gmail_header_value(&message, "Message-Id"));
        let received_at = gmail_received_at(&message)?;
        let internal_date = message
            .internal_date
            .as_deref()
            .map(gmail_internal_date_to_rfc3339)
            .transpose()?;
        let parsed_mime = message
            .payload
            .as_ref()
            .map(parse_gmail_mime)
            .transpose()?
            .unwrap_or_default();

        Ok(Self {
            account_id,
            provider_message_id,
            provider_thread_id,
            sender,
            recipient_to,
            recipient_cc,
            subject,
            message_id,
            label_ids: message.label_ids.unwrap_or_default(),
            snippet: message.snippet.unwrap_or_default(),
            received_at,
            internal_date,
            size_estimate: message.size_estimate,
            plain_text_body: parsed_mime.plain_text_body,
            html_body: parsed_mime.html_body,
            attachments: parsed_mime.attachments,
            history_id: normalize_optional_text(message.history_id),
            synced_at: synced_at.to_string(),
        })
    }
}

#[derive(Debug, Default)]
struct GmailSyncCounts {
    fetched: usize,
    inserted: usize,
    updated: usize,
    skipped_duplicates: usize,
}

#[derive(Debug)]
enum EmailUpsertOutcome {
    Inserted,
    Updated,
    SkippedDuplicate,
}

#[derive(Debug)]
enum GmailSyncFailure {
    ExpiredHistoryId,
    Other(String),
}

#[derive(Debug, FromRow)]
struct GmailSyncState {
    current_history_id: Option<String>,
}

#[derive(Debug, FromRow)]
struct GoogleAccountForSync {
    id: i64,
    scopes: String,
    background_enabled: bool,
}

#[derive(Debug, FromRow)]
struct ExistingProviderEmail {
    account_id: i64,
    provider_message_id: String,
}

#[derive(Debug, Default)]
struct ParsedGmailMime {
    plain_text_body: String,
    html_body: Option<String>,
    attachments: Vec<GmailAttachmentMetadata>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct GmailAttachmentMetadata {
    filename: Option<String>,
    mime_type: Option<String>,
    size: Option<i64>,
    attachment_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GmailProfileResponse {
    history_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GmailListResponse {
    messages: Option<Vec<GmailListMessage>>,
}

#[derive(Debug, Deserialize)]
struct GmailListMessage {
    id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GmailHistoryResponse {
    history: Option<Vec<GmailHistoryRecord>>,
    history_id: Option<String>,
    next_page_token: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GmailHistoryRecord {
    messages_added: Option<Vec<GmailHistoryMessageAdded>>,
}

#[derive(Debug, Deserialize)]
struct GmailHistoryMessageAdded {
    message: GmailHistoryMessage,
}

#[derive(Debug, Deserialize)]
struct GmailHistoryMessage {
    id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GmailMessageResponse {
    id: String,
    thread_id: String,
    snippet: Option<String>,
    internal_date: Option<String>,
    payload: Option<GmailPayload>,
    label_ids: Option<Vec<String>>,
    size_estimate: Option<i64>,
    history_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GmailPayload {
    mime_type: Option<String>,
    filename: Option<String>,
    body: Option<GmailMessagePartBody>,
    #[serde(default)]
    headers: Vec<GmailHeader>,
    parts: Option<Vec<GmailPayload>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GmailMessagePartBody {
    attachment_id: Option<String>,
    size: Option<i64>,
    data: Option<String>,
}

#[derive(Debug, Deserialize)]
struct GmailHeader {
    name: String,
    value: String,
}

#[cfg(test)]
mod tests {
    use sqlx::sqlite::SqlitePoolOptions;

    use super::*;
    use crate::db;

    #[test]
    fn parses_gmail_full_message_json_with_plain_text_and_attachment_metadata() {
        let message = serde_json::from_str::<GmailMessageResponse>(
            r#"{
                "id": "msg-1",
                "threadId": "thread-1",
                "snippet": "Can we meet tomorrow?",
                "internalDate": "1710000000000",
                "historyId": "999",
                "labelIds": ["INBOX", "IMPORTANT"],
                "sizeEstimate": 1234,
                "payload": {
                    "mimeType": "multipart/mixed",
                    "headers": [
                        { "name": "From", "value": "Alex <alex@example.com>" },
                        { "name": "To", "value": "Kairos <kairos@example.com>" },
                        { "name": "Cc", "value": "ops@example.com" },
                        { "name": "Subject", "value": "Meeting" },
                        { "name": "Message-ID", "value": "<shared@example.com>" },
                        { "name": "Date", "value": "Sat, 9 Mar 2024 16:00:00 +0000" }
                    ],
                    "parts": [
                        {
                            "mimeType": "text/plain",
                            "filename": "",
                            "body": { "data": "Q2FuIHdlIG1lZXQgdG9tb3Jyb3c_" }
                        },
                        {
                            "mimeType": "application/pdf",
                            "filename": "brief.pdf",
                            "body": { "attachmentId": "att-1", "size": 42 }
                        }
                    ]
                }
            }"#,
        )
        .unwrap();
        let metadata =
            ProviderEmailMetadata::from_gmail_message(7, message, "2026-05-05T18:00:00Z").unwrap();

        assert_eq!(7, metadata.account_id);
        assert_eq!("msg-1", metadata.provider_message_id);
        assert_eq!("thread-1", metadata.provider_thread_id);
        assert_eq!("Alex <alex@example.com>", metadata.sender);
        assert_eq!("Kairos <kairos@example.com>", metadata.recipient_to);
        assert_eq!("ops@example.com", metadata.recipient_cc);
        assert_eq!("Meeting", metadata.subject);
        assert_eq!(
            Some("<shared@example.com>".to_string()),
            metadata.message_id
        );
        assert_eq!(
            vec!["INBOX".to_string(), "IMPORTANT".to_string()],
            metadata.label_ids
        );
        assert_eq!("Can we meet tomorrow?", metadata.snippet);
        assert_eq!("2024-03-09T16:00:00Z", metadata.received_at);
        assert_eq!(
            Some("2024-03-09T16:00:00Z".to_string()),
            metadata.internal_date
        );
        assert_eq!(Some(1234), metadata.size_estimate);
        assert_eq!("Can we meet tomorrow?", metadata.plain_text_body);
        assert_eq!(1, metadata.attachments.len());
        assert_eq!(
            Some("brief.pdf".to_string()),
            metadata.attachments[0].filename
        );
        assert_eq!(
            Some("att-1".to_string()),
            metadata.attachments[0].attachment_id
        );
    }

    #[test]
    fn mime_parser_uses_html_fallback_when_plain_text_is_missing() {
        let payload = serde_json::from_str::<GmailPayload>(
            r#"{
                "mimeType": "text/html",
                "filename": "",
                "body": { "data": "PHA-SGVsbG8gPGI-S2Fpcm9zPC9iPiAmbmJzcDsgd29ybGQ8L3A-" }
            }"#,
        )
        .unwrap();
        let parsed = parse_gmail_mime(&payload).unwrap();

        assert_eq!("Hello Kairos world", parsed.plain_text_body);
        assert!(parsed.html_body.unwrap().contains("<b>Kairos</b>"));
    }

    #[test]
    fn decoder_accepts_padded_gmail_base64url_body() {
        assert_eq!("Hi", decode_gmail_body_data("SGk=").unwrap());
    }

    #[test]
    fn history_response_extracts_unique_message_added_ids() {
        let response = serde_json::from_str::<GmailHistoryResponse>(
            r#"{
                "history": [
                    {
                        "messagesAdded": [
                            { "message": { "id": "msg-1" } },
                            { "message": { "id": "msg-2" } }
                        ]
                    },
                    {
                        "messagesAdded": [
                            { "message": { "id": "msg-1" } },
                            { "message": { "id": "" } }
                        ]
                    }
                ],
                "historyId": "100"
            }"#,
        )
        .unwrap();

        assert_eq!(
            vec!["msg-1".to_string(), "msg-2".to_string()],
            message_ids_from_history(&response)
        );
    }

    #[tokio::test]
    async fn provider_email_upsert_is_idempotent_for_same_gmail_message() {
        let pool = test_pool().await;
        let account_id = insert_test_google_account(&pool, "google-sub").await;
        let first = test_provider_email(account_id, "gmail-msg-1", Some("<shared@example.com>"));
        let mut second =
            test_provider_email(account_id, "gmail-msg-1", Some("<shared@example.com>"));

        second.subject = "Updated subject".to_string();
        second.snippet = "Updated snippet".to_string();

        assert!(matches!(
            upsert_provider_email(&pool, &first).await.unwrap(),
            EmailUpsertOutcome::Inserted
        ));
        assert!(matches!(
            upsert_provider_email(&pool, &second).await.unwrap(),
            EmailUpsertOutcome::Updated
        ));

        let row: (i64, String, String, String) = sqlx::query_as(
            "SELECT COUNT(*), subject, snippet, plain_text_body
             FROM provider_emails
             WHERE account_id = ?1 AND provider_message_id = 'gmail-msg-1'",
        )
        .bind(account_id)
        .fetch_one(&pool)
        .await
        .unwrap();

        assert_eq!(1, row.0);
        assert_eq!("Updated subject", row.1);
        assert_eq!("Updated snippet", row.2);
        assert_eq!("Message body", row.3);
    }

    #[tokio::test]
    async fn provider_email_upsert_skips_duplicate_message_id_across_accounts() {
        let pool = test_pool().await;
        let first_account_id = insert_test_google_account(&pool, "google-sub-1").await;
        let second_account_id = insert_test_google_account(&pool, "google-sub-2").await;

        upsert_provider_email(
            &pool,
            &test_provider_email(
                first_account_id,
                "gmail-msg-1",
                Some("<shared@example.com>"),
            ),
        )
        .await
        .unwrap();
        let outcome = upsert_provider_email(
            &pool,
            &test_provider_email(
                second_account_id,
                "gmail-msg-2",
                Some("<shared@example.com>"),
            ),
        )
        .await
        .unwrap();
        let count: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM provider_emails WHERE message_id = '<shared@example.com>'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();

        assert!(matches!(outcome, EmailUpsertOutcome::SkippedDuplicate));
        assert_eq!(1, count.0);
    }

    #[tokio::test]
    async fn sync_state_records_attempt_success_and_error() {
        let pool = test_pool().await;
        let account_id = insert_test_google_account(&pool, "google-sub").await;

        record_gmail_sync_attempt(
            &pool,
            account_id,
            GmailSyncScope::Inbox,
            GmailSyncMode::Manual,
            "2026-05-06T10:00:00Z",
        )
        .await
        .unwrap();
        record_gmail_sync_success(
            &pool,
            account_id,
            GmailSyncScope::Inbox,
            GmailSyncMode::Manual,
            "history-1",
            "2026-05-06T10:01:00Z",
        )
        .await
        .unwrap();
        record_gmail_sync_error(
            &pool,
            account_id,
            GmailSyncScope::Inbox,
            GmailSyncMode::Background,
            "2026-05-06T10:02:00Z",
            "network unavailable",
        )
        .await
        .unwrap();

        let statuses = gmail_sync_statuses(&pool).await.unwrap();

        assert_eq!(1, statuses.len());
        assert_eq!(
            Some("history-1".to_string()),
            statuses[0].current_history_id
        );
        assert_eq!(
            Some("network unavailable".to_string()),
            statuses[0].last_error
        );
        assert_eq!(Some("background".to_string()), statuses[0].last_sync_mode);
    }

    #[tokio::test]
    async fn sync_state_treats_uninitialized_history_cursor_as_missing() {
        let pool = test_pool().await;
        let account_id = insert_test_google_account(&pool, "google-sub").await;

        record_gmail_sync_attempt(
            &pool,
            account_id,
            GmailSyncScope::Inbox,
            GmailSyncMode::Manual,
            "2026-05-06T10:00:00Z",
        )
        .await
        .unwrap();

        let state = gmail_sync_state(&pool, account_id, GmailSyncScope::Inbox)
            .await
            .unwrap();

        assert_eq!(None, state.current_history_id);

        sqlx::query(
            "UPDATE provider_email_sync_state
             SET current_history_id = ''
             WHERE account_id = ?1 AND provider = 'google' AND scope = 'inbox'",
        )
        .bind(account_id)
        .execute(&pool)
        .await
        .unwrap();

        let state = gmail_sync_state(&pool, account_id, GmailSyncScope::Inbox)
            .await
            .unwrap();

        assert_eq!(None, state.current_history_id);
    }

    #[tokio::test]
    async fn sync_returns_clear_error_for_missing_account() {
        let pool = test_pool().await;
        let error = sync_gmail_account(&pool, 999, None).await.unwrap_err();

        assert_eq!("Google account not found.", error);
    }

    #[test]
    fn gmail_sync_scope_defaults_to_inbox_query() {
        let query = gmail_list_query(GmailSyncScope::default());

        assert!(query.contains(&("maxResults", GMAIL_SYNC_LIMIT)));
        assert!(query.contains(&("labelIds", "INBOX")));
    }

    #[test]
    fn gmail_all_email_query_omits_inbox_label_filter() {
        let query = gmail_list_query(GmailSyncScope::AllEmail);

        assert!(query.contains(&("maxResults", GMAIL_SYNC_LIMIT)));
        assert!(!query.iter().any(|(key, _)| *key == "labelIds"));
    }

    #[test]
    fn gmail_command_response_structs_do_not_expose_tokens() {
        let result = GmailSyncResult {
            account_id: 1,
            scope: GmailSyncScope::Inbox,
            sync_mode: GmailSyncMode::Manual,
            cursor_status: GmailSyncCursorStatus::Initialized,
            messages_fetched: 1,
            messages_inserted: 1,
            messages_updated: 0,
            messages_skipped_duplicates: 0,
            messages_stored: 1,
            synced_at: "2026-05-05T18:00:00Z".to_string(),
        };
        let email = ProviderEmailSummary {
            id: 1,
            account_id: 1,
            provider: "google".to_string(),
            provider_message_id: "msg-1".to_string(),
            provider_thread_id: "thread-1".to_string(),
            sender: "alex@example.com".to_string(),
            subject: "Meeting".to_string(),
            snippet: "Can we meet tomorrow?".to_string(),
            received_at: "2026-05-05T18:00:00Z".to_string(),
            synced_at: "2026-05-05T18:00:00Z".to_string(),
        };
        let payload = format!(
            "{}{}",
            serde_json::to_string(&result).unwrap(),
            serde_json::to_string(&email).unwrap()
        );

        assert!(!payload.contains("access"));
        assert!(!payload.contains("refresh"));
    }

    #[tokio::test]
    async fn background_scheduler_skips_accounts_without_gmail_scope() {
        let pool = test_pool().await;

        insert_google_account_with_scopes(&pool, "google-sub", "openid email profile").await;

        let results = sync_background_gmail_accounts(&pool).await.unwrap();

        assert!(results.is_empty());
    }

    async fn test_pool() -> SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();

        db::run_migrations(&pool).await.unwrap();

        pool
    }

    async fn insert_test_google_account(pool: &SqlitePool, subject: &str) -> i64 {
        insert_google_account_with_scopes(pool, subject, GMAIL_READONLY_SCOPE).await
    }

    async fn insert_google_account_with_scopes(
        pool: &SqlitePool,
        subject: &str,
        scopes: &str,
    ) -> i64 {
        let result = sqlx::query(
            "INSERT INTO accounts (
                provider, provider_account_id, email, display_name,
                scopes, connected_at, token_expires_at, keychain_account
             )
             VALUES (
                'google', ?1, ?2, 'Alex',
                ?3, datetime('now'), '2026-05-05T18:00:00Z', ?4
             )",
        )
        .bind(subject)
        .bind(format!("{subject}@example.com"))
        .bind(scopes)
        .bind(format!("google:{subject}"))
        .execute(pool)
        .await
        .unwrap();

        result.last_insert_rowid()
    }

    fn test_provider_email(
        account_id: i64,
        provider_message_id: &str,
        message_id: Option<&str>,
    ) -> ProviderEmailMetadata {
        ProviderEmailMetadata {
            account_id,
            provider_message_id: provider_message_id.to_string(),
            provider_thread_id: "gmail-thread-1".to_string(),
            sender: "alex@example.com".to_string(),
            recipient_to: "kairos@example.com".to_string(),
            recipient_cc: String::new(),
            subject: "Initial subject".to_string(),
            message_id: message_id.map(str::to_string),
            label_ids: vec!["INBOX".to_string()],
            snippet: "Initial snippet".to_string(),
            received_at: "2026-05-05T18:00:00Z".to_string(),
            internal_date: Some("2026-05-05T18:00:00Z".to_string()),
            size_estimate: Some(100),
            plain_text_body: "Message body".to_string(),
            html_body: None,
            attachments: Vec::new(),
            history_id: Some("history-1".to_string()),
            synced_at: "2026-05-05T18:01:00Z".to_string(),
        }
    }
}
