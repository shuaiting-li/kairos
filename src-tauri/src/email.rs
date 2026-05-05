use chrono::{DateTime, SecondsFormat, Utc};
use serde::Deserialize;
use sqlx::SqlitePool;

use crate::{
    models::{GmailSyncResult, GmailSyncScope, ProviderEmailSummary},
    oauth,
};

const GMAIL_MESSAGES_URL: &str = "https://gmail.googleapis.com/gmail/v1/users/me/messages";
const GMAIL_SYNC_LIMIT: &str = "25";

pub fn init() {}

pub async fn sync_gmail_account(
    pool: &SqlitePool,
    account_id: i64,
    scope: Option<GmailSyncScope>,
) -> Result<GmailSyncResult, String> {
    ensure_google_account(pool, account_id).await?;

    let access_token = oauth::get_valid_google_access_token(pool, account_id).await?;
    let http_client = reqwest::Client::new();
    let scope = scope.unwrap_or_default();

    sync_gmail_account_with_client(pool, &http_client, account_id, &access_token, scope).await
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

async fn sync_gmail_account_with_client(
    pool: &SqlitePool,
    http_client: &reqwest::Client,
    account_id: i64,
    access_token: &str,
    scope: GmailSyncScope,
) -> Result<GmailSyncResult, String> {
    let message_ids = fetch_recent_gmail_message_ids(http_client, access_token, scope).await?;
    let synced_at = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
    let mut messages_stored = 0;

    for message_id in &message_ids {
        let message = fetch_gmail_message(http_client, access_token, message_id).await?;
        let metadata = ProviderEmailMetadata::from_gmail_message(account_id, message, &synced_at)?;

        upsert_provider_email(pool, &metadata).await?;
        messages_stored += 1;
    }

    Ok(GmailSyncResult {
        account_id,
        scope,
        messages_fetched: message_ids.len(),
        messages_stored,
        synced_at,
    })
}

async fn ensure_google_account(pool: &SqlitePool, account_id: i64) -> Result<(), String> {
    let exists = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*)
         FROM accounts
         WHERE id = ?1 AND provider = 'google'",
    )
    .bind(account_id)
    .fetch_one(pool)
    .await
    .map_err(|error| error.to_string())?;

    if exists != 1 {
        return Err("Google account not found.".to_string());
    }

    Ok(())
}

async fn fetch_recent_gmail_message_ids(
    http_client: &reqwest::Client,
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

async fn fetch_gmail_message(
    http_client: &reqwest::Client,
    access_token: &str,
    message_id: &str,
) -> Result<GmailMessageResponse, String> {
    let url = format!("{GMAIL_MESSAGES_URL}/{message_id}");

    http_client
        .get(url)
        .bearer_auth(access_token)
        .query(&[
            ("format", "metadata"),
            ("metadataHeaders", "From"),
            ("metadataHeaders", "Subject"),
            ("metadataHeaders", "Date"),
        ])
        .send()
        .await
        .map_err(|error| format!("Failed to fetch Gmail message metadata: {error}"))?
        .error_for_status()
        .map_err(|error| format!("Gmail message metadata request failed: {error}"))?
        .json::<GmailMessageResponse>()
        .await
        .map_err(|error| format!("Failed to parse Gmail message metadata: {error}"))
}

async fn upsert_provider_email(
    pool: &SqlitePool,
    metadata: &ProviderEmailMetadata,
) -> Result<(), String> {
    sqlx::query(
        "INSERT INTO provider_emails (
            account_id, provider, provider_message_id, provider_thread_id,
            sender, subject, snippet, received_at, synced_at
         )
         VALUES (?1, 'google', ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(provider, account_id, provider_message_id)
         DO UPDATE SET
            provider_thread_id = excluded.provider_thread_id,
            sender = excluded.sender,
            subject = excluded.subject,
            snippet = excluded.snippet,
            received_at = excluded.received_at,
            synced_at = excluded.synced_at",
    )
    .bind(metadata.account_id)
    .bind(&metadata.provider_message_id)
    .bind(&metadata.provider_thread_id)
    .bind(&metadata.sender)
    .bind(&metadata.subject)
    .bind(&metadata.snippet)
    .bind(&metadata.received_at)
    .bind(&metadata.synced_at)
    .execute(pool)
    .await
    .map_err(|error| error.to_string())?;

    Ok(())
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
        let millis = internal_date
            .parse::<i64>()
            .map_err(|error| format!("Gmail internalDate was invalid: {error}"))?;
        let received_at = DateTime::<Utc>::from_timestamp_millis(millis)
            .ok_or_else(|| "Gmail internalDate was outside supported range.".to_string())?;

        return Ok(received_at.to_rfc3339_opts(SecondsFormat::Secs, true));
    }

    let date_header = gmail_header_value(message, "Date")
        .ok_or_else(|| "Gmail metadata did not include internalDate or Date header.".to_string())?;
    let received_at = DateTime::parse_from_rfc2822(&date_header)
        .map_err(|error| format!("Gmail Date header was invalid: {error}"))?
        .with_timezone(&Utc);

    Ok(received_at.to_rfc3339_opts(SecondsFormat::Secs, true))
}

#[derive(Debug, Clone)]
struct ProviderEmailMetadata {
    account_id: i64,
    provider_message_id: String,
    provider_thread_id: String,
    sender: String,
    subject: String,
    snippet: String,
    received_at: String,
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
            return Err("Gmail message metadata did not include an id.".to_string());
        }

        if provider_thread_id.is_empty() {
            return Err("Gmail message metadata did not include a thread id.".to_string());
        }

        let sender = gmail_header_value(&message, "From").unwrap_or_default();
        let subject = gmail_header_value(&message, "Subject").unwrap_or_default();
        let received_at = gmail_received_at(&message)?;
        let snippet = message.snippet.unwrap_or_default();

        Ok(Self {
            account_id,
            provider_message_id,
            provider_thread_id,
            sender,
            subject,
            snippet,
            received_at,
            synced_at: synced_at.to_string(),
        })
    }
}

#[derive(Debug, Deserialize)]
struct GmailListResponse {
    messages: Option<Vec<GmailListMessage>>,
}

#[derive(Debug, Deserialize)]
struct GmailListMessage {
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
}

#[derive(Debug, Deserialize)]
struct GmailPayload {
    #[serde(default)]
    headers: Vec<GmailHeader>,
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
    fn parses_gmail_metadata_json() {
        let message = serde_json::from_str::<GmailMessageResponse>(
            r#"{
                "id": "msg-1",
                "threadId": "thread-1",
                "snippet": "Can we meet tomorrow?",
                "internalDate": "1710000000000",
                "payload": {
                    "headers": [
                        { "name": "From", "value": "Alex <alex@example.com>" },
                        { "name": "Subject", "value": "Meeting" },
                        { "name": "Date", "value": "Sat, 9 Mar 2024 16:00:00 +0000" }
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
        assert_eq!("Meeting", metadata.subject);
        assert_eq!("Can we meet tomorrow?", metadata.snippet);
        assert_eq!("2024-03-09T16:00:00Z", metadata.received_at);
    }

    #[tokio::test]
    async fn provider_email_upsert_is_idempotent_for_same_gmail_message() {
        let pool = test_pool().await;
        let account_id = insert_test_google_account(&pool).await;
        let first = test_provider_email(account_id, "Initial snippet");
        let mut second = test_provider_email(account_id, "Updated snippet");

        second.subject = "Updated subject".to_string();

        upsert_provider_email(&pool, &first).await.unwrap();
        upsert_provider_email(&pool, &second).await.unwrap();

        let count: (i64,) = sqlx::query_as(
            "SELECT COUNT(*)
             FROM provider_emails
             WHERE account_id = ?1 AND provider_message_id = 'gmail-msg-1'",
        )
        .bind(account_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        let row: (String, String) = sqlx::query_as(
            "SELECT subject, snippet
             FROM provider_emails
             WHERE account_id = ?1 AND provider_message_id = 'gmail-msg-1'",
        )
        .bind(account_id)
        .fetch_one(&pool)
        .await
        .unwrap();

        assert_eq!(1, count.0);
        assert_eq!("Updated subject", row.0);
        assert_eq!("Updated snippet", row.1);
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
            messages_fetched: 1,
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

    async fn test_pool() -> SqlitePool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();

        db::run_migrations(&pool).await.unwrap();

        pool
    }

    async fn insert_test_google_account(pool: &SqlitePool) -> i64 {
        let result = sqlx::query(
            "INSERT INTO accounts (
                provider, provider_account_id, email, display_name,
                scopes, connected_at, token_expires_at, keychain_account
             )
             VALUES (
                'google', 'google-sub', 'alex@example.com', 'Alex',
                'openid email profile https://www.googleapis.com/auth/gmail.readonly',
                datetime('now'), '2026-05-05T18:00:00Z', 'google:google-sub'
             )",
        )
        .execute(pool)
        .await
        .unwrap();

        result.last_insert_rowid()
    }

    fn test_provider_email(account_id: i64, snippet: &str) -> ProviderEmailMetadata {
        ProviderEmailMetadata {
            account_id,
            provider_message_id: "gmail-msg-1".to_string(),
            provider_thread_id: "gmail-thread-1".to_string(),
            sender: "alex@example.com".to_string(),
            subject: "Initial subject".to_string(),
            snippet: snippet.to_string(),
            received_at: "2026-05-05T18:00:00Z".to_string(),
            synced_at: "2026-05-05T18:01:00Z".to_string(),
        }
    }
}
