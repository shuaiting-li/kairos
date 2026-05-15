use std::{future::Future, pin::Pin, time::Duration};

use chrono::{DateTime, Local, SecondsFormat, Utc};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, SqlitePool};

use crate::models::{
    GeneratedAction, GmailAnalysisActionSummary, GmailAnalysisProgressEvent,
    GmailAnalysisProgressStatus, GmailAnalysisResult, GmailAnalysisRunningTotals,
    GmailAnalysisStatusSummary,
};

const GEMINI_API_KEY_ENV: &str = "GEMINI_API_KEY";
const GEMINI_MODEL_ENV: &str = "KAIROS_GEMINI_MODEL";
const DEFAULT_GEMINI_MODEL: &str = "gemini-2.5-flash-lite";
const GEMINI_API_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta/models";
const GEMINI_HTTP_TIMEOUT_SECS: u64 = 45;
const GEMINI_MAX_ATTEMPTS: usize = 3;
const GEMINI_RETRY_BACKOFF_MS: u64 = 750;
const GEMINI_DEFAULT_REQUEST_DELAY_MS: u64 = 4_500;
const GEMINI_REQUEST_DELAY_ENV: &str = "KAIROS_GEMINI_REQUEST_DELAY_MS";
const GEMINI_DEBUG_OUTPUT_ENV: &str = "KAIROS_GEMINI_DEBUG_OUTPUT";
const GMAIL_ANALYSIS_DEFAULT_LIMIT: u32 = 25;
const GMAIL_ANALYSIS_MAX_LIMIT: u32 = 25;
const MAX_PROMPT_BODY_CHARS: usize = 12_000;
const MAX_SOURCE_EXCERPT_CHARS: usize = 220;

pub fn init() {}

pub async fn analyze_gmail_account_with_progress<F>(
    pool: &SqlitePool,
    account_id: i64,
    limit: Option<u32>,
    run_id: Option<String>,
    progress: F,
) -> Result<GmailAnalysisResult, String>
where
    F: Fn(GmailAnalysisProgressEvent) -> Result<(), String> + Send + Sync,
{
    let config = GeminiConfig::from_env()?;
    let client = GeminiHttpClient::new(config)?;

    analyze_gmail_account_with_client_and_progress(
        pool, account_id, limit, run_id, &client, progress,
    )
    .await
}

pub async fn gmail_analysis_statuses(
    pool: &SqlitePool,
) -> Result<Vec<GmailAnalysisStatusSummary>, String> {
    sqlx::query_as::<_, GmailAnalysisStatusSummary>(
        "SELECT
            accounts.id AS account_id,
            COALESCE(SUM(CASE
                WHEN provider_emails.id IS NOT NULL AND analysis.id IS NULL THEN 1
                WHEN analysis.status = 'unprocessed' THEN 1
                ELSE 0
            END), 0) AS unprocessed_count,
            COALESCE(SUM(CASE WHEN analysis.status = 'analyzed' THEN 1 ELSE 0 END), 0) AS analyzed_count,
            COALESCE(SUM(CASE WHEN analysis.status = 'skipped' THEN 1 ELSE 0 END), 0) AS skipped_count,
            COALESCE(SUM(CASE WHEN analysis.status = 'failed' THEN 1 ELSE 0 END), 0) AS failed_count,
            MAX(analysis.analyzed_at) AS last_analyzed_at,
            (
                SELECT failed_analysis.last_error
                FROM provider_email_analysis AS failed_analysis
                INNER JOIN provider_emails AS failed_email
                    ON failed_email.id = failed_analysis.provider_email_id
                WHERE failed_email.account_id = accounts.id
                    AND failed_analysis.status = 'failed'
                    AND failed_analysis.last_error IS NOT NULL
                ORDER BY failed_analysis.updated_at DESC, failed_analysis.id DESC
                LIMIT 1
            ) AS last_error
         FROM accounts
         LEFT JOIN provider_emails
            ON provider_emails.account_id = accounts.id
            AND provider_emails.provider = accounts.provider
         LEFT JOIN provider_email_analysis AS analysis
            ON analysis.provider_email_id = provider_emails.id
         WHERE accounts.provider = 'google'
         GROUP BY accounts.id
         ORDER BY accounts.id ASC",
    )
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())
}

#[cfg(test)]
async fn analyze_gmail_account_with_client<C: GeminiClient + Sync>(
    pool: &SqlitePool,
    account_id: i64,
    limit: Option<u32>,
    client: &C,
) -> Result<GmailAnalysisResult, String> {
    analyze_gmail_account_with_client_and_progress(
        pool,
        account_id,
        limit,
        None,
        client,
        |_| Ok(()),
    )
    .await
}

async fn analyze_gmail_account_with_client_and_progress<C, F>(
    pool: &SqlitePool,
    account_id: i64,
    limit: Option<u32>,
    run_id: Option<String>,
    client: &C,
    progress: F,
) -> Result<GmailAnalysisResult, String>
where
    C: GeminiClient + Sync,
    F: Fn(GmailAnalysisProgressEvent) -> Result<(), String> + Send + Sync,
{
    let limit = normalized_analysis_limit(limit)?;

    ensure_google_account(pool, account_id).await?;

    let emails = unprocessed_gmail_rows(pool, account_id, limit).await?;
    let calendar_context = calendar_context_for_account(pool, account_id).await?;
    let analyzed_at = now_rfc3339();
    let run_id = run_id
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| format!("gmail-analysis-{account_id}-{analyzed_at}"));
    let mut result = GmailAnalysisResult {
        account_id,
        model: client.model().to_string(),
        emails_considered: 0,
        analyzed: 0,
        skipped: 0,
        failed: 0,
        actions_created: 0,
        analyzed_at: analyzed_at.clone(),
        stopped_reason: None,
    };

    for (index, email) in emails.into_iter().enumerate() {
        if index > 0 {
            let delay = client.inter_request_delay();
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
        }

        let prompt = build_gemini_prompt(&email, &calendar_context);

        match client.analyze_email(&prompt).await {
            Ok(output) => match canonicalize_gemini_analysis(&output, &email) {
                Ok(canonical) if canonical.status == CanonicalAnalysisStatus::Analyzed => {
                    if client.debug_output_enabled() {
                        log_gemini_debug_output(
                            email.id,
                            client.model(),
                            &output,
                            Some(&canonical),
                            None,
                        );
                    }

                    result.emails_considered += 1;
                    let actions_created = insert_canonical_actions_and_analysis(
                        pool,
                        email.id,
                        client.model(),
                        &canonical,
                        &analyzed_at,
                    )
                    .await?;

                    result.analyzed += 1;
                    result.actions_created += actions_created;
                    progress(progress_event(
                        &run_id,
                        account_id,
                        ProgressEventDetails {
                            email: Some(&email),
                            status: GmailAnalysisProgressStatus::Analyzed,
                            canonical: Some(&canonical),
                            actions_created,
                            error: None,
                        },
                        &result,
                    ))?;
                }
                Ok(canonical) => {
                    if client.debug_output_enabled() {
                        log_gemini_debug_output(
                            email.id,
                            client.model(),
                            &output,
                            Some(&canonical),
                            None,
                        );
                    }

                    result.emails_considered += 1;
                    let validation_notes = validation_notes_json(&canonical.validation_notes);
                    upsert_analysis_record(
                        pool,
                        AnalysisRecord {
                            provider_email_id: email.id,
                            status: "skipped",
                            model: client.model(),
                            decision: Some(canonical.decision.as_db_value()),
                            classification: Some(canonical.category.as_db_value()),
                            reason: Some(&canonical.reason),
                            confidence: canonical.confidence,
                            usage: output.usage,
                            actions_created: 0,
                            validation_notes: validation_notes.as_deref(),
                            last_error: None,
                            analyzed_at: Some(&analyzed_at),
                        },
                    )
                    .await?;

                    result.skipped += 1;
                    progress(progress_event(
                        &run_id,
                        account_id,
                        ProgressEventDetails {
                            email: Some(&email),
                            status: GmailAnalysisProgressStatus::Skipped,
                            canonical: Some(&canonical),
                            actions_created: 0,
                            error: None,
                        },
                        &result,
                    ))?;
                }
                Err(error) => {
                    if client.debug_output_enabled() {
                        log_gemini_debug_output(
                            email.id,
                            client.model(),
                            &output,
                            None,
                            Some(&error),
                        );
                    }

                    result.emails_considered += 1;
                    record_analysis_failure(
                        pool,
                        AnalysisFailure {
                            provider_email_id: email.id,
                            model: client.model(),
                            decision: Some(output.analysis.decision.as_db_value()),
                            classification: Some(output.analysis.category.as_db_value()),
                            reason: Some(&output.analysis.reason),
                            confidence: output.analysis.confidence,
                            usage: output.usage,
                            validation_notes: None,
                            error: &error,
                            analyzed_at: &analyzed_at,
                        },
                    )
                    .await?;

                    result.failed += 1;
                    progress(progress_event(
                        &run_id,
                        account_id,
                        ProgressEventDetails {
                            email: Some(&email),
                            status: GmailAnalysisProgressStatus::Failed,
                            canonical: None,
                            actions_created: 0,
                            error: Some(&error),
                        },
                        &result,
                    ))?;
                }
            },
            Err(error) => {
                if is_gemini_rate_limit_error(&error) {
                    result.stopped_reason = Some(
                        "Gemini rate limit reached; remaining Gmail messages were left queued for retry."
                            .to_string(),
                    );
                    progress(progress_event(
                        &run_id,
                        account_id,
                        ProgressEventDetails {
                            email: None,
                            status: GmailAnalysisProgressStatus::Stopped,
                            canonical: None,
                            actions_created: 0,
                            error: result.stopped_reason.as_deref(),
                        },
                        &result,
                    ))?;
                    break;
                }

                result.emails_considered += 1;
                record_analysis_failure(
                    pool,
                    AnalysisFailure {
                        provider_email_id: email.id,
                        model: client.model(),
                        decision: None,
                        classification: None,
                        reason: None,
                        confidence: None,
                        usage: GeminiUsage::default(),
                        validation_notes: None,
                        error: &error,
                        analyzed_at: &analyzed_at,
                    },
                )
                .await?;

                result.failed += 1;
                progress(progress_event(
                    &run_id,
                    account_id,
                    ProgressEventDetails {
                        email: Some(&email),
                        status: GmailAnalysisProgressStatus::Failed,
                        canonical: None,
                        actions_created: 0,
                        error: Some(&error),
                    },
                    &result,
                ))?;
            }
        }
    }

    if result.stopped_reason.is_none() {
        progress(progress_event(
            &run_id,
            account_id,
            ProgressEventDetails {
                email: None,
                status: GmailAnalysisProgressStatus::Completed,
                canonical: None,
                actions_created: 0,
                error: None,
            },
            &result,
        ))?;
    }

    Ok(result)
}

fn normalized_analysis_limit(limit: Option<u32>) -> Result<i64, String> {
    let limit = limit.unwrap_or(GMAIL_ANALYSIS_DEFAULT_LIMIT);

    if limit == 0 {
        return Err("Gmail analysis limit must be between 1 and 25.".to_string());
    }

    Ok(i64::from(limit.min(GMAIL_ANALYSIS_MAX_LIMIT)))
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

async fn unprocessed_gmail_rows(
    pool: &SqlitePool,
    account_id: i64,
    limit: i64,
) -> Result<Vec<ProviderEmailForAnalysis>, String> {
    sqlx::query_as::<_, ProviderEmailForAnalysis>(
        "SELECT
            provider_emails.id,
            provider_emails.sender,
            provider_emails.recipient_to,
            provider_emails.recipient_cc,
            provider_emails.subject,
            provider_emails.snippet,
            provider_emails.received_at,
            provider_emails.plain_text_body
         FROM provider_emails
         LEFT JOIN provider_email_analysis AS analysis
            ON analysis.provider_email_id = provider_emails.id
         WHERE provider_emails.provider = 'google'
            AND provider_emails.account_id = ?1
            AND (analysis.id IS NULL OR analysis.status = 'unprocessed')
         ORDER BY provider_emails.received_at DESC, provider_emails.id DESC
         LIMIT ?2",
    )
    .bind(account_id)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())
}

async fn calendar_context_for_account(
    pool: &SqlitePool,
    account_id: i64,
) -> Result<Vec<CalendarContextEvent>, String> {
    sqlx::query_as::<_, CalendarContextEvent>(
        "SELECT
            COALESCE(provider_calendars.summary, provider_calendar_events.provider_calendar_id) AS calendar_summary,
            provider_calendar_events.summary AS event_summary,
            provider_calendar_events.start_at,
            provider_calendar_events.end_at,
            provider_calendar_events.location,
            provider_calendar_events.all_day
         FROM provider_calendar_events
         LEFT JOIN provider_calendars
            ON provider_calendars.account_id = provider_calendar_events.account_id
            AND provider_calendars.provider = provider_calendar_events.provider
            AND provider_calendars.provider_calendar_id = provider_calendar_events.provider_calendar_id
         WHERE provider_calendar_events.account_id = ?1
            AND provider_calendar_events.provider = 'google'
            AND provider_calendar_events.status != 'cancelled'
         ORDER BY provider_calendar_events.start_at ASC, provider_calendar_events.id ASC
         LIMIT 12",
    )
    .bind(account_id)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())
}

fn build_gemini_prompt(
    email: &ProviderEmailForAnalysis,
    calendar: &[CalendarContextEvent],
) -> String {
    let now = Local::now();
    let mut prompt = format!(
        "You are Kairos, a strict scheduling triage and extraction engine. Analyze exactly one Gmail message and return only JSON matching the schema.\n\
         Current local datetime: {}\n\
         Local timezone offset: {}\n\
         Email received_at: {}\n\n\
         Expected behavior:\n\
         - Kairos is scheduling-focused. Extract only scheduling-relevant events or tasks with explicit deadlines.\n\
         - Do not invent dates, deadlines, times, attendees, locations, durations, or task urgency.\n\
         - Use email received_at only to resolve explicit relative dates such as \"tomorrow\", \"next Thursday\", or \"by Friday\".\n\
         - If a task has no explicit date/time or deadline, skip it as category no_deadline_task.\n\
         - Skip receipts, newsletters, account/security notices, verification codes, promos, FYI notifications, and operational \"action required\" emails without an explicit due date/time.\n\
         - Treat local calendar context only as existing schedule context for conflict awareness; never create actions from calendar context itself.\n\
         - Return decision create_actions only when at least one valid event or dated task is directly supported by the email.\n\
         - Return decision skip for everything else, with a short reason explaining the decision.\n\
         - Categories are: event, dated_task, no_deadline_task, scheduling_discussion, newsletter, receipt, security_alert, account_notification, marketing, noise, non_scheduling.\n\
         - Events require title, summary, startAt, endAt, optional location, and sourceExcerpt. startAt/endAt must be RFC3339 with timezone offsets.\n\
         - Tasks require title, summary, deadlineAt, and sourceExcerpt. deadlineAt must be RFC3339 with timezone offset.\n\
         - Do not set a task deadline to email received_at unless the email explicitly names that exact deadline.\n\n\
         Gmail message:\n\
         From: {}\n\
         To: {}\n\
         Cc: {}\n\
         Subject: {}\n\
         Received: {}\n\
         Snippet: {}\n\
         Body:\n{}\n\n\
         Local calendar context:\n",
        now.to_rfc3339(),
        now.offset(),
        email.received_at,
        email.sender,
        email.recipient_to,
        email.recipient_cc,
        email.subject,
        email.received_at,
        email.snippet,
        bounded_text(&email.plain_text_body, MAX_PROMPT_BODY_CHARS)
    );

    if calendar.is_empty() {
        prompt.push_str("- No synced calendar events available.\n");
    } else {
        for event in calendar {
            prompt.push_str(&format!(
                "- [{}] {}: {} to {}{}{}\n",
                event.calendar_summary,
                event.event_summary,
                event.start_at,
                event.end_at,
                if event.all_day { " (all day)" } else { "" },
                event
                    .location
                    .as_ref()
                    .map(|location| format!(" at {location}"))
                    .unwrap_or_default()
            ));
        }
    }

    prompt
}

fn canonicalize_gemini_analysis(
    output: &GeminiAnalysisOutput,
    email: &ProviderEmailForAnalysis,
) -> Result<CanonicalAnalysis, String> {
    let analysis = &output.analysis;
    let reason = normalize_text(Some(&analysis.reason))
        .unwrap_or_else(|| "Gemini returned no explanation.".to_string());

    if analysis.decision == GeminiDecision::Skip || analysis.category.is_always_skip() {
        return Ok(CanonicalAnalysis {
            status: CanonicalAnalysisStatus::Skipped,
            decision: GeminiDecision::Skip,
            category: analysis.category,
            reason,
            confidence: analysis.confidence,
            actions: Vec::new(),
            validation_notes: Vec::new(),
            usage: output.usage,
        });
    }

    let mut actions = Vec::new();
    let mut validation_notes = Vec::new();

    for action in &analysis.actions {
        match validate_canonical_action(action, email) {
            CanonicalActionValidation::Valid(action) => actions.push(action),
            CanonicalActionValidation::Dropped(note) => validation_notes.push(note),
            CanonicalActionValidation::Invalid(error) => return Err(error),
        }
    }

    if actions.is_empty() {
        let mut skip_reason = reason;
        if !validation_notes.is_empty() {
            skip_reason = format!("{skip_reason} {}", validation_notes.join(" "));
        } else if analysis.actions.is_empty() {
            validation_notes
                .push("Gemini chose create_actions but returned no actions.".to_string());
        }

        return Ok(CanonicalAnalysis {
            status: CanonicalAnalysisStatus::Skipped,
            decision: GeminiDecision::Skip,
            category: if analysis.category == GeminiCategory::DatedTask {
                GeminiCategory::NoDeadlineTask
            } else {
                analysis.category
            },
            reason: skip_reason,
            confidence: analysis.confidence,
            actions,
            validation_notes,
            usage: output.usage,
        });
    }

    Ok(CanonicalAnalysis {
        status: CanonicalAnalysisStatus::Analyzed,
        decision: GeminiDecision::CreateActions,
        category: analysis.category,
        reason,
        confidence: analysis.confidence,
        actions,
        validation_notes,
        usage: output.usage,
    })
}

fn validate_canonical_action(
    action: &GeminiSuggestedAction,
    email: &ProviderEmailForAnalysis,
) -> CanonicalActionValidation {
    let Some(title) = normalize_text(action.title.as_deref()) else {
        return CanonicalActionValidation::Invalid("Gemini action title was empty.".to_string());
    };
    let Some(summary) = normalize_text(action.summary.as_deref()) else {
        return CanonicalActionValidation::Invalid("Gemini action summary was empty.".to_string());
    };
    let source_excerpt = normalize_text(action.source_excerpt.as_deref())
        .unwrap_or_else(|| excerpt_from_email(email));

    match action.kind {
        GeminiActionKind::Event => {
            let start_at = match required_rfc3339(action.start_at.as_deref(), "event startAt") {
                Ok(value) => value,
                Err(error) => return CanonicalActionValidation::Invalid(error),
            };
            let end_at = match required_rfc3339(action.end_at.as_deref(), "event endAt") {
                Ok(value) => value,
                Err(error) => return CanonicalActionValidation::Invalid(error),
            };

            let start = match parse_rfc3339(&start_at) {
                Ok(value) => value,
                Err(error) => return CanonicalActionValidation::Invalid(error),
            };
            let end = match parse_rfc3339(&end_at) {
                Ok(value) => value,
                Err(error) => return CanonicalActionValidation::Invalid(error),
            };

            if start >= end {
                return CanonicalActionValidation::Invalid(
                    "Gemini event endAt must be after startAt.".to_string(),
                );
            }

            CanonicalActionValidation::Valid(GeneratedAction {
                kind: "event".to_string(),
                title,
                summary,
                start_at: Some(start_at),
                end_at: Some(end_at),
                deadline_at: None,
                location: normalize_text(action.location.as_deref()),
                source_excerpt,
            })
        }
        GeminiActionKind::Task => {
            let Some(deadline_at) = normalize_text(action.deadline_at.as_deref()) else {
                return CanonicalActionValidation::Dropped(
                    "Dropped task without an explicit or resolved deadline.".to_string(),
                );
            };
            if let Err(error) = parse_rfc3339(&deadline_at) {
                return CanonicalActionValidation::Invalid(error);
            }
            if deadline_matches_email_received_at(&deadline_at, &email.received_at) {
                return CanonicalActionValidation::Dropped(
                    "Dropped task deadline equal to email received_at; treated as fabricated."
                        .to_string(),
                );
            }

            CanonicalActionValidation::Valid(GeneratedAction {
                kind: "task".to_string(),
                title,
                summary,
                start_at: None,
                end_at: None,
                deadline_at: Some(deadline_at),
                location: None,
                source_excerpt,
            })
        }
    }
}

async fn insert_canonical_actions_and_analysis(
    pool: &SqlitePool,
    provider_email_id: i64,
    model: &str,
    canonical: &CanonicalAnalysis,
    analyzed_at: &str,
) -> Result<usize, String> {
    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;

    for action in &canonical.actions {
        sqlx::query(
            "INSERT INTO pending_actions (
                provider_email_id, kind, title, summary, start_at, end_at,
                deadline_at, location, source_excerpt
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )
        .bind(provider_email_id)
        .bind(&action.kind)
        .bind(&action.title)
        .bind(&action.summary)
        .bind(&action.start_at)
        .bind(&action.end_at)
        .bind(&action.deadline_at)
        .bind(&action.location)
        .bind(&action.source_excerpt)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
    }

    let validation_notes = validation_notes_json(&canonical.validation_notes);
    upsert_analysis_record_in_transaction(
        &mut tx,
        AnalysisRecord {
            provider_email_id,
            status: "analyzed",
            model,
            decision: Some(canonical.decision.as_db_value()),
            classification: Some(canonical.category.as_db_value()),
            reason: Some(&canonical.reason),
            confidence: canonical.confidence,
            usage: canonical.usage,
            actions_created: canonical.actions.len(),
            validation_notes: validation_notes.as_deref(),
            last_error: None,
            analyzed_at: Some(analyzed_at),
        },
    )
    .await?;

    tx.commit().await.map_err(|error| error.to_string())?;

    Ok(canonical.actions.len())
}

async fn record_analysis_failure(
    pool: &SqlitePool,
    failure: AnalysisFailure<'_>,
) -> Result<(), String> {
    let last_error = bounded_text(failure.error, 500);

    upsert_analysis_record(
        pool,
        AnalysisRecord {
            provider_email_id: failure.provider_email_id,
            status: "failed",
            model: failure.model,
            decision: failure.decision,
            classification: failure.classification,
            reason: failure.reason,
            confidence: failure.confidence,
            usage: failure.usage,
            actions_created: 0,
            validation_notes: failure.validation_notes,
            last_error: Some(&last_error),
            analyzed_at: Some(failure.analyzed_at),
        },
    )
    .await
}

async fn upsert_analysis_record(
    pool: &SqlitePool,
    record: AnalysisRecord<'_>,
) -> Result<(), String> {
    sqlx::query(ANALYSIS_UPSERT_SQL)
        .bind(record.provider_email_id)
        .bind(record.status)
        .bind(record.model)
        .bind(record.decision)
        .bind(record.classification)
        .bind(record.reason)
        .bind(record.confidence)
        .bind(record.usage.input_tokens)
        .bind(record.usage.output_tokens)
        .bind(record.usage.total_tokens)
        .bind(i64::try_from(record.actions_created).map_err(|error| error.to_string())?)
        .bind(record.validation_notes)
        .bind(record.last_error)
        .bind(record.analyzed_at)
        .execute(pool)
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}

async fn upsert_analysis_record_in_transaction(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    record: AnalysisRecord<'_>,
) -> Result<(), String> {
    sqlx::query(ANALYSIS_UPSERT_SQL)
        .bind(record.provider_email_id)
        .bind(record.status)
        .bind(record.model)
        .bind(record.decision)
        .bind(record.classification)
        .bind(record.reason)
        .bind(record.confidence)
        .bind(record.usage.input_tokens)
        .bind(record.usage.output_tokens)
        .bind(record.usage.total_tokens)
        .bind(i64::try_from(record.actions_created).map_err(|error| error.to_string())?)
        .bind(record.validation_notes)
        .bind(record.last_error)
        .bind(record.analyzed_at)
        .execute(&mut **tx)
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}

const ANALYSIS_UPSERT_SQL: &str = "INSERT INTO provider_email_analysis (
        provider_email_id, status, model, decision, classification, reason,
        confidence, input_tokens, output_tokens, total_tokens, actions_created,
        validation_notes, last_error, analyzed_at
    )
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
    ON CONFLICT(provider_email_id)
    DO UPDATE SET
        status = excluded.status,
        model = excluded.model,
        decision = excluded.decision,
        classification = excluded.classification,
        reason = excluded.reason,
        confidence = excluded.confidence,
        input_tokens = excluded.input_tokens,
        output_tokens = excluded.output_tokens,
        total_tokens = excluded.total_tokens,
        actions_created = excluded.actions_created,
        validation_notes = excluded.validation_notes,
        last_error = excluded.last_error,
        updated_at = datetime('now'),
        analyzed_at = excluded.analyzed_at";

fn required_rfc3339(value: Option<&str>, field_name: &str) -> Result<String, String> {
    let value =
        normalize_text(value).ok_or_else(|| format!("Gemini action {field_name} was empty."))?;

    parse_rfc3339(&value)?;

    Ok(value)
}

fn parse_rfc3339(value: &str) -> Result<DateTime<Utc>, String> {
    DateTime::parse_from_rfc3339(value)
        .map(|datetime| datetime.with_timezone(&Utc))
        .map_err(|error| format!("Gemini returned invalid RFC3339 datetime: {error}"))
}

fn deadline_matches_email_received_at(deadline_at: &str, received_at: &str) -> bool {
    match (parse_rfc3339(deadline_at), parse_rfc3339(received_at)) {
        (Ok(deadline), Ok(received)) => deadline == received,
        _ => false,
    }
}

fn validation_notes_json(notes: &[String]) -> Option<String> {
    if notes.is_empty() {
        return None;
    }

    serde_json::to_string(notes).ok()
}

struct ProgressEventDetails<'a> {
    email: Option<&'a ProviderEmailForAnalysis>,
    status: GmailAnalysisProgressStatus,
    canonical: Option<&'a CanonicalAnalysis>,
    actions_created: usize,
    error: Option<&'a str>,
}

fn progress_event(
    run_id: &str,
    account_id: i64,
    details: ProgressEventDetails<'_>,
    result: &GmailAnalysisResult,
) -> GmailAnalysisProgressEvent {
    GmailAnalysisProgressEvent {
        run_id: run_id.to_string(),
        account_id,
        provider_email_id: details.email.map(|email| email.id),
        sender: details.email.map(|email| email.sender.clone()),
        subject: details.email.map(|email| email.subject.clone()),
        received_at: details.email.map(|email| email.received_at.clone()),
        status: details.status,
        decision: details
            .canonical
            .map(|canonical| canonical.decision.as_db_value().to_string()),
        category: details
            .canonical
            .map(|canonical| canonical.category.as_db_value().to_string()),
        reason: details.canonical.map(|canonical| canonical.reason.clone()),
        confidence: details.canonical.and_then(|canonical| canonical.confidence),
        action_summaries: details
            .canonical
            .map(|canonical| {
                canonical
                    .actions
                    .iter()
                    .map(|action| GmailAnalysisActionSummary {
                        kind: action.kind.clone(),
                        title: action.title.clone(),
                        start_at: action.start_at.clone(),
                        end_at: action.end_at.clone(),
                        deadline_at: action.deadline_at.clone(),
                        location: action.location.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        actions_created: details.actions_created,
        error: details.error.map(ToString::to_string),
        totals: GmailAnalysisRunningTotals {
            emails_considered: result.emails_considered,
            analyzed: result.analyzed,
            skipped: result.skipped,
            failed: result.failed,
            actions_created: result.actions_created,
        },
    }
}

fn excerpt_from_email(email: &ProviderEmailForAnalysis) -> String {
    let text = if email.plain_text_body.trim().is_empty() {
        &email.snippet
    } else {
        &email.plain_text_body
    };

    bounded_text(&collapse_whitespace(text), MAX_SOURCE_EXCERPT_CHARS)
}

fn normalize_text(value: Option<&str>) -> Option<String> {
    value
        .map(collapse_whitespace)
        .filter(|value| !value.is_empty())
}

fn collapse_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn bounded_text(value: &str, max_chars: usize) -> String {
    value.chars().take(max_chars).collect()
}

fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn gemini_response_schema() -> serde_json::Value {
    json!({
        "type": "OBJECT",
        "properties": {
            "decision": {
                "type": "STRING",
                "enum": ["create_actions", "skip"]
            },
            "category": {
                "type": "STRING",
                "enum": [
                    "event",
                    "dated_task",
                    "no_deadline_task",
                    "scheduling_discussion",
                    "newsletter",
                    "receipt",
                    "security_alert",
                    "account_notification",
                    "marketing",
                    "noise",
                    "non_scheduling"
                ]
            },
            "confidence": {
                "type": "NUMBER"
            },
            "reason": {
                "type": "STRING"
            },
            "actions": {
                "type": "ARRAY",
                "items": {
                    "type": "OBJECT",
                    "properties": {
                        "kind": {
                            "type": "STRING",
                            "enum": ["event", "task"]
                        },
                        "title": {
                            "type": "STRING"
                        },
                        "summary": {
                            "type": "STRING"
                        },
                        "startAt": {
                            "type": "STRING"
                        },
                        "endAt": {
                            "type": "STRING"
                        },
                        "deadlineAt": {
                            "type": "STRING"
                        },
                        "location": {
                            "type": "STRING"
                        },
                        "sourceExcerpt": {
                            "type": "STRING"
                        }
                    },
                    "required": ["kind", "title", "summary", "sourceExcerpt"]
                }
            }
        },
        "required": ["decision", "category", "confidence", "reason", "actions"]
    })
}

fn build_generate_content_request(prompt: &str) -> GeminiGenerateContentRequest<'_> {
    GeminiGenerateContentRequest {
        contents: vec![GeminiRequestContent {
            role: "user",
            parts: vec![GeminiRequestPart { text: prompt }],
        }],
        generation_config: GeminiGenerationConfig {
            temperature: 0.1,
            response_mime_type: "application/json",
            response_schema: gemini_response_schema(),
        },
    }
}

fn generate_content_url(model: &str) -> String {
    format!("{GEMINI_API_BASE_URL}/{model}:generateContent")
}

fn should_retry_gemini_status(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::TOO_MANY_REQUESTS
            | StatusCode::INTERNAL_SERVER_ERROR
            | StatusCode::BAD_GATEWAY
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::GATEWAY_TIMEOUT
    )
}

fn is_gemini_rate_limit_error(error: &str) -> bool {
    error.contains("HTTP status 429") || error.contains("Too Many Requests")
}

fn gemini_retry_backoff(attempt: usize) -> Duration {
    Duration::from_millis(GEMINI_RETRY_BACKOFF_MS * attempt as u64)
}

fn parse_gemini_generate_content_response(
    response: GeminiGenerateContentResponse,
) -> Result<GeminiAnalysisOutput, String> {
    let text = response
        .candidates
        .first()
        .and_then(|candidate| candidate.content.as_ref())
        .map(|content| {
            content
                .parts
                .iter()
                .filter_map(|part| part.text.as_deref())
                .collect::<Vec<_>>()
                .join("")
        })
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
        .ok_or_else(|| "Gemini response did not include analysis JSON.".to_string())?;
    let analysis = serde_json::from_str::<GeminiEmailAnalysis>(&text)
        .map_err(|error| format!("Gemini returned invalid analysis JSON: {error}"))?;

    Ok(GeminiAnalysisOutput {
        analysis,
        usage: response.usage_metadata.unwrap_or_default().into(),
    })
}

fn log_gemini_debug_output(
    provider_email_id: i64,
    model: &str,
    output: &GeminiAnalysisOutput,
    canonical: Option<&CanonicalAnalysis>,
    validation_error: Option<&str>,
) {
    let payload = json!({
        "providerEmailId": provider_email_id,
        "model": model,
        "analysis": &output.analysis,
        "canonical": canonical.map(|canonical| json!({
            "status": match canonical.status {
                CanonicalAnalysisStatus::Analyzed => "analyzed",
                CanonicalAnalysisStatus::Skipped => "skipped",
            },
            "decision": canonical.decision.as_db_value(),
            "category": canonical.category.as_db_value(),
            "reason": &canonical.reason,
            "actionsCreated": canonical.actions.len(),
            "validationNotes": &canonical.validation_notes,
        })),
        "validationError": validation_error,
        "usage": output.usage,
    });
    let payload = serde_json::to_string_pretty(&payload)
        .unwrap_or_else(|error| format!("failed to serialize Gemini debug output: {error}"));

    eprintln!("KAIROS_GEMINI_DEBUG_OUTPUT\n{payload}");
}

trait GeminiClient {
    fn model(&self) -> &str;

    fn inter_request_delay(&self) -> Duration {
        Duration::ZERO
    }

    fn debug_output_enabled(&self) -> bool {
        false
    }

    fn analyze_email<'a>(
        &'a self,
        prompt: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<GeminiAnalysisOutput, String>> + Send + 'a>>;
}

struct GeminiHttpClient {
    http_client: Client,
    config: GeminiConfig,
}

impl GeminiHttpClient {
    fn new(config: GeminiConfig) -> Result<Self, String> {
        Ok(Self {
            http_client: Client::builder()
                .timeout(Duration::from_secs(GEMINI_HTTP_TIMEOUT_SECS))
                .build()
                .map_err(|error| format!("Failed to build Gemini HTTP client: {error}"))?,
            config,
        })
    }
}

impl GeminiClient for GeminiHttpClient {
    fn model(&self) -> &str {
        &self.config.model
    }

    fn inter_request_delay(&self) -> Duration {
        self.config.request_delay
    }

    fn debug_output_enabled(&self) -> bool {
        self.config.debug_output
    }

    fn analyze_email<'a>(
        &'a self,
        prompt: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<GeminiAnalysisOutput, String>> + Send + 'a>> {
        Box::pin(async move {
            for attempt in 1..=GEMINI_MAX_ATTEMPTS {
                let response = self
                    .http_client
                    .post(generate_content_url(&self.config.model))
                    .header("x-goog-api-key", &self.config.api_key)
                    .json(&build_generate_content_request(prompt))
                    .send()
                    .await;

                let response = match response {
                    Ok(response) => response,
                    Err(error)
                        if attempt < GEMINI_MAX_ATTEMPTS
                            && (error.is_timeout() || error.is_connect()) =>
                    {
                        tokio::time::sleep(gemini_retry_backoff(attempt)).await;
                        continue;
                    }
                    Err(error) => return Err(format!("Failed to call Gemini: {error}")),
                };
                let status = response.status();

                if status.is_success() {
                    let response = response
                        .json::<GeminiGenerateContentResponse>()
                        .await
                        .map_err(|error| format!("Failed to parse Gemini response: {error}"))?;

                    return parse_gemini_generate_content_response(response);
                }

                if attempt < GEMINI_MAX_ATTEMPTS && should_retry_gemini_status(status) {
                    tokio::time::sleep(gemini_retry_backoff(attempt)).await;
                    continue;
                }

                return Err(format!("Gemini request failed: HTTP status {status}"));
            }

            Err("Gemini request failed after retry attempts.".to_string())
        })
    }
}

#[derive(Debug, Clone)]
struct GeminiConfig {
    api_key: String,
    model: String,
    request_delay: Duration,
    debug_output: bool,
}

impl GeminiConfig {
    fn from_env() -> Result<Self, String> {
        let mut config = Self::from_values(
            std::env::var(GEMINI_API_KEY_ENV).ok(),
            std::env::var(GEMINI_MODEL_ENV).ok(),
        )?;
        config.request_delay =
            parse_gemini_request_delay(std::env::var(GEMINI_REQUEST_DELAY_ENV).ok())?;
        config.debug_output = parse_env_bool(std::env::var(GEMINI_DEBUG_OUTPUT_ENV).ok())?;

        Ok(config)
    }

    fn from_values(api_key: Option<String>, model: Option<String>) -> Result<Self, String> {
        let api_key = api_key
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .ok_or_else(|| format!("{GEMINI_API_KEY_ENV} is required for Gemini analysis."))?;
        let model = model
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| DEFAULT_GEMINI_MODEL.to_string());

        Ok(Self {
            api_key,
            model,
            request_delay: Duration::from_millis(GEMINI_DEFAULT_REQUEST_DELAY_MS),
            debug_output: false,
        })
    }
}

fn parse_env_bool(value: Option<String>) -> Result<bool, String> {
    let Some(value) = value
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
    else {
        return Ok(false);
    };

    match value.as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => Err(format!(
            "{GEMINI_DEBUG_OUTPUT_ENV} must be one of 1, true, yes, on, 0, false, no, or off."
        )),
    }
}

fn parse_gemini_request_delay(value: Option<String>) -> Result<Duration, String> {
    let Some(value) = value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    else {
        return Ok(Duration::from_millis(GEMINI_DEFAULT_REQUEST_DELAY_MS));
    };
    let milliseconds = value
        .parse::<u64>()
        .map_err(|_| format!("{GEMINI_REQUEST_DELAY_ENV} must be a non-negative integer."))?;

    if milliseconds > 60_000 {
        return Err(format!("{GEMINI_REQUEST_DELAY_ENV} must be 60000 or less."));
    }

    Ok(Duration::from_millis(milliseconds))
}

#[derive(Debug, FromRow)]
struct ProviderEmailForAnalysis {
    id: i64,
    sender: String,
    recipient_to: String,
    recipient_cc: String,
    subject: String,
    snippet: String,
    received_at: String,
    plain_text_body: String,
}

#[derive(Debug, FromRow)]
struct CalendarContextEvent {
    calendar_summary: String,
    event_summary: String,
    start_at: String,
    end_at: String,
    location: Option<String>,
    all_day: bool,
}

struct AnalysisRecord<'a> {
    provider_email_id: i64,
    status: &'a str,
    model: &'a str,
    decision: Option<&'a str>,
    classification: Option<&'a str>,
    reason: Option<&'a str>,
    confidence: Option<f64>,
    usage: GeminiUsage,
    actions_created: usize,
    validation_notes: Option<&'a str>,
    last_error: Option<&'a str>,
    analyzed_at: Option<&'a str>,
}

struct AnalysisFailure<'a> {
    provider_email_id: i64,
    model: &'a str,
    decision: Option<&'a str>,
    classification: Option<&'a str>,
    reason: Option<&'a str>,
    confidence: Option<f64>,
    usage: GeminiUsage,
    validation_notes: Option<&'a str>,
    error: &'a str,
    analyzed_at: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CanonicalAnalysisStatus {
    Analyzed,
    Skipped,
}

#[derive(Debug, Clone)]
struct CanonicalAnalysis {
    status: CanonicalAnalysisStatus,
    decision: GeminiDecision,
    category: GeminiCategory,
    reason: String,
    confidence: Option<f64>,
    actions: Vec<GeneratedAction>,
    validation_notes: Vec<String>,
    usage: GeminiUsage,
}

enum CanonicalActionValidation {
    Valid(GeneratedAction),
    Dropped(String),
    Invalid(String),
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct GeminiUsage {
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    total_tokens: Option<i64>,
}

#[derive(Debug, Clone)]
struct GeminiAnalysisOutput {
    analysis: GeminiEmailAnalysis,
    usage: GeminiUsage,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct GeminiEmailAnalysis {
    decision: GeminiDecision,
    category: GeminiCategory,
    confidence: Option<f64>,
    reason: String,
    #[serde(default)]
    actions: Vec<GeminiSuggestedAction>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum GeminiDecision {
    CreateActions,
    Skip,
}

impl GeminiDecision {
    fn as_db_value(self) -> &'static str {
        match self {
            Self::CreateActions => "create_actions",
            Self::Skip => "skip",
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum GeminiCategory {
    Event,
    DatedTask,
    NoDeadlineTask,
    SchedulingDiscussion,
    Newsletter,
    Receipt,
    SecurityAlert,
    AccountNotification,
    Marketing,
    Noise,
    NonScheduling,
}

impl GeminiCategory {
    fn as_db_value(self) -> &'static str {
        match self {
            Self::Event => "event",
            Self::DatedTask => "dated_task",
            Self::NoDeadlineTask => "no_deadline_task",
            Self::SchedulingDiscussion => "scheduling_discussion",
            Self::Newsletter => "newsletter",
            Self::Receipt => "receipt",
            Self::SecurityAlert => "security_alert",
            Self::AccountNotification => "account_notification",
            Self::Marketing => "marketing",
            Self::Noise => "noise",
            Self::NonScheduling => "non_scheduling",
        }
    }

    fn is_always_skip(self) -> bool {
        matches!(
            self,
            Self::NoDeadlineTask
                | Self::SchedulingDiscussion
                | Self::Newsletter
                | Self::Receipt
                | Self::SecurityAlert
                | Self::AccountNotification
                | Self::Marketing
                | Self::Noise
                | Self::NonScheduling
        )
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct GeminiSuggestedAction {
    kind: GeminiActionKind,
    title: Option<String>,
    summary: Option<String>,
    start_at: Option<String>,
    end_at: Option<String>,
    deadline_at: Option<String>,
    location: Option<String>,
    source_excerpt: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum GeminiActionKind {
    Event,
    Task,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct GeminiGenerateContentRequest<'a> {
    contents: Vec<GeminiRequestContent<'a>>,
    generation_config: GeminiGenerationConfig,
}

#[derive(Debug, Serialize)]
struct GeminiRequestContent<'a> {
    role: &'a str,
    parts: Vec<GeminiRequestPart<'a>>,
}

#[derive(Debug, Serialize)]
struct GeminiRequestPart<'a> {
    text: &'a str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct GeminiGenerationConfig {
    temperature: f32,
    response_mime_type: &'static str,
    response_schema: serde_json::Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiGenerateContentResponse {
    #[serde(default)]
    candidates: Vec<GeminiCandidate>,
    usage_metadata: Option<GeminiUsageMetadata>,
}

#[derive(Debug, Deserialize)]
struct GeminiCandidate {
    content: Option<GeminiResponseContent>,
}

#[derive(Debug, Deserialize)]
struct GeminiResponseContent {
    #[serde(default)]
    parts: Vec<GeminiResponsePart>,
}

#[derive(Debug, Deserialize)]
struct GeminiResponsePart {
    text: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiUsageMetadata {
    prompt_token_count: Option<i64>,
    candidates_token_count: Option<i64>,
    total_token_count: Option<i64>,
}

impl From<GeminiUsageMetadata> for GeminiUsage {
    fn from(metadata: GeminiUsageMetadata) -> Self {
        Self {
            input_tokens: metadata.prompt_token_count,
            output_tokens: metadata.candidates_token_count,
            total_tokens: metadata.total_token_count,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use sqlx::sqlite::SqlitePoolOptions;

    use super::*;
    use crate::db;

    #[test]
    fn missing_gemini_api_key_returns_clear_error() {
        let error = GeminiConfig::from_values(None, None).unwrap_err();

        assert!(error.contains(GEMINI_API_KEY_ENV));
        assert!(error.contains("required"));
    }

    #[test]
    fn gemini_config_defaults_to_flash_lite_model() {
        let config = GeminiConfig::from_values(Some("test-key".to_string()), None).unwrap();

        assert_eq!(DEFAULT_GEMINI_MODEL, config.model);
        assert_eq!(
            Duration::from_millis(GEMINI_DEFAULT_REQUEST_DELAY_MS),
            config.request_delay
        );
    }

    #[test]
    fn gemini_request_delay_env_is_bounded() {
        assert_eq!(
            Duration::from_millis(1250),
            parse_gemini_request_delay(Some("1250".to_string())).unwrap()
        );
        assert!(parse_gemini_request_delay(Some("nope".to_string())).is_err());
        assert!(parse_gemini_request_delay(Some("60001".to_string())).is_err());
    }

    #[test]
    fn gemini_debug_output_env_accepts_boolean_values() {
        assert!(parse_env_bool(Some("1".to_string())).unwrap());
        assert!(parse_env_bool(Some("true".to_string())).unwrap());
        assert!(!parse_env_bool(Some("0".to_string())).unwrap());
        assert!(!parse_env_bool(None).unwrap());
        assert!(parse_env_bool(Some("maybe".to_string())).is_err());
    }

    #[test]
    fn gemini_request_serialization_includes_schema_and_no_secret() {
        let request = build_generate_content_request("Analyze this email.");
        let payload = serde_json::to_string(&request).unwrap();

        assert!(generate_content_url(DEFAULT_GEMINI_MODEL).contains(DEFAULT_GEMINI_MODEL));
        assert!(payload.contains("responseMimeType"));
        assert!(payload.contains("responseSchema"));
        assert!(payload.contains("decision"));
        assert!(payload.contains("category"));
        assert!(payload.contains("reason"));
        assert!(!payload.contains("test-key"));
        assert!(!payload.contains(GEMINI_API_KEY_ENV));
    }

    #[test]
    fn prompt_includes_no_fabrication_rules_and_canonical_categories() {
        let prompt = build_gemini_prompt(&test_email(), &[]);

        assert!(prompt.contains("Do not invent dates"));
        assert!(prompt.contains("no_deadline_task"));
        assert!(prompt.contains("security_alert"));
        assert!(prompt.contains("calendar context only as existing schedule context"));
        assert!(prompt.contains("Return decision create_actions"));
    }

    #[test]
    fn gemini_retries_only_transient_http_statuses() {
        assert!(should_retry_gemini_status(StatusCode::SERVICE_UNAVAILABLE));
        assert!(should_retry_gemini_status(StatusCode::TOO_MANY_REQUESTS));
        assert!(!should_retry_gemini_status(StatusCode::BAD_REQUEST));
        assert!(!should_retry_gemini_status(StatusCode::UNAUTHORIZED));
    }

    #[test]
    fn parses_gemini_event_response() {
        let output = parse_gemini_generate_content_response(gemini_response_with_text(
            r#"{
                "decision": "create_actions",
                "category": "event",
                "confidence": 0.92,
                "reason": "The message explicitly proposes coffee tomorrow at 3pm.",
                "actions": [{
                    "kind": "event",
                    "title": "Coffee with Alex",
                    "summary": "Meet Alex for coffee.",
                    "startAt": "2026-05-09T15:00:00+01:00",
                    "endAt": "2026-05-09T16:00:00+01:00",
                    "location": "Costa Coffee",
                    "sourceExcerpt": "Let's meet tomorrow at 3pm."
                }]
            }"#,
        ))
        .unwrap();

        assert_eq!(GeminiDecision::CreateActions, output.analysis.decision);
        assert_eq!(GeminiCategory::Event, output.analysis.category);
        assert_eq!(1, output.analysis.actions.len());
        assert_eq!(Some(12), output.usage.input_tokens);
        assert_eq!(Some(20), output.usage.total_tokens);
    }

    #[test]
    fn parses_gemini_task_and_mixed_responses() {
        let task = parse_gemini_generate_content_response(gemini_response_with_text(
            r#"{
                "decision": "create_actions",
                "category": "dated_task",
                "confidence": 0.88,
                "reason": "The message asks for a report by an explicit Friday deadline.",
                "actions": [{
                    "kind": "task",
                    "title": "Submit report",
                    "summary": "Submit the report.",
                    "deadlineAt": "2026-05-10T17:00:00+01:00",
                    "sourceExcerpt": "Please submit the report by Friday."
                }]
            }"#,
        ))
        .unwrap();
        let mixed = parse_gemini_generate_content_response(gemini_response_with_text(
            r#"{
                "decision": "create_actions",
                "category": "event",
                "confidence": 0.81,
                "reason": "The message includes a concrete meeting and a follow-up deadline.",
                "actions": [
                    {
                        "kind": "event",
                        "title": "Budget sync",
                        "summary": "Budget sync call.",
                        "startAt": "2026-05-11T10:00:00+01:00",
                        "endAt": "2026-05-11T10:30:00+01:00",
                        "sourceExcerpt": "Budget sync Monday 10am."
                    },
                    {
                        "kind": "task",
                        "title": "Send deck",
                        "summary": "Send the deck after the call.",
                        "deadlineAt": "2026-05-11T12:00:00+01:00",
                        "sourceExcerpt": "Send the deck after."
                    }
                ]
            }"#,
        ))
        .unwrap();

        assert_eq!(GeminiActionKind::Task, task.analysis.actions[0].kind);
        assert_eq!(2, mixed.analysis.actions.len());
    }

    #[test]
    fn parses_skip_response_with_missing_optional_dates() {
        let output = parse_gemini_generate_content_response(gemini_response_with_text(
            r#"{
                "decision": "skip",
                "category": "newsletter",
                "confidence": 0.97,
                "reason": "This is a newsletter without scheduling intent.",
                "actions": []
            }"#,
        ))
        .unwrap();
        let canonical = canonicalize_gemini_analysis(&output, &test_email()).unwrap();

        assert_eq!(GeminiCategory::Newsletter, output.analysis.category);
        assert_eq!(CanonicalAnalysisStatus::Skipped, canonical.status);
        assert!(canonical.actions.is_empty());
    }

    #[test]
    fn malformed_gemini_json_returns_clear_error() {
        let error = parse_gemini_generate_content_response(gemini_response_with_text("{not-json"))
            .unwrap_err();

        assert!(error.contains("invalid analysis JSON"));
    }

    #[test]
    fn invalid_dates_fail_validation() {
        let email = test_email();
        let output = GeminiAnalysisOutput {
            analysis: GeminiEmailAnalysis {
                decision: GeminiDecision::CreateActions,
                category: GeminiCategory::Event,
                confidence: Some(0.9),
                reason: "The message proposes coffee.".to_string(),
                actions: vec![GeminiSuggestedAction {
                    kind: GeminiActionKind::Event,
                    title: Some("Coffee".to_string()),
                    summary: Some("Meet for coffee.".to_string()),
                    start_at: Some("tomorrow 3pm".to_string()),
                    end_at: Some("2026-05-09T16:00:00+01:00".to_string()),
                    deadline_at: None,
                    location: None,
                    source_excerpt: Some("Coffee tomorrow.".to_string()),
                }],
            },
            usage: GeminiUsage::default(),
        };

        assert!(canonicalize_gemini_analysis(&output, &email).is_err());
    }

    #[test]
    fn no_deadline_task_is_canonicalized_as_skipped() {
        let output = GeminiAnalysisOutput {
            analysis: GeminiEmailAnalysis {
                decision: GeminiDecision::CreateActions,
                category: GeminiCategory::DatedTask,
                confidence: Some(0.72),
                reason: "The message asks for an action but gives no deadline.".to_string(),
                actions: vec![GeminiSuggestedAction {
                    kind: GeminiActionKind::Task,
                    title: Some("Review account".to_string()),
                    summary: Some("Review the account notice.".to_string()),
                    start_at: None,
                    end_at: None,
                    deadline_at: None,
                    location: None,
                    source_excerpt: Some("Action required: review your account.".to_string()),
                }],
            },
            usage: GeminiUsage::default(),
        };
        let canonical = canonicalize_gemini_analysis(&output, &test_email()).unwrap();

        assert_eq!(CanonicalAnalysisStatus::Skipped, canonical.status);
        assert_eq!(GeminiCategory::NoDeadlineTask, canonical.category);
        assert!(canonical.reason.contains("no deadline"));
    }

    #[test]
    fn task_deadline_equal_to_received_at_is_treated_as_fabricated() {
        let output = GeminiAnalysisOutput {
            analysis: GeminiEmailAnalysis {
                decision: GeminiDecision::CreateActions,
                category: GeminiCategory::DatedTask,
                confidence: Some(0.7),
                reason: "The model guessed a deadline.".to_string(),
                actions: vec![GeminiSuggestedAction {
                    kind: GeminiActionKind::Task,
                    title: Some("Review account".to_string()),
                    summary: Some("Review the account.".to_string()),
                    start_at: None,
                    end_at: None,
                    deadline_at: Some("2026-05-08T10:00:00Z".to_string()),
                    location: None,
                    source_excerpt: Some("Action required.".to_string()),
                }],
            },
            usage: GeminiUsage::default(),
        };
        let canonical = canonicalize_gemini_analysis(&output, &test_email()).unwrap();

        assert_eq!(CanonicalAnalysisStatus::Skipped, canonical.status);
        assert!(canonical
            .validation_notes
            .iter()
            .any(|note| note.contains("fabricated")));
    }

    #[test]
    fn mixed_response_keeps_valid_actions_and_records_validation_notes() {
        let output = GeminiAnalysisOutput {
            analysis: GeminiEmailAnalysis {
                decision: GeminiDecision::CreateActions,
                category: GeminiCategory::Event,
                confidence: Some(0.84),
                reason: "The message contains one meeting and one undated follow-up.".to_string(),
                actions: vec![
                    GeminiSuggestedAction {
                        kind: GeminiActionKind::Event,
                        title: Some("Coffee with Alex".to_string()),
                        summary: Some("Meet Alex for coffee.".to_string()),
                        start_at: Some("2026-05-09T15:00:00+01:00".to_string()),
                        end_at: Some("2026-05-09T16:00:00+01:00".to_string()),
                        deadline_at: None,
                        location: Some("Costa Coffee".to_string()),
                        source_excerpt: Some("Coffee tomorrow at 3pm.".to_string()),
                    },
                    GeminiSuggestedAction {
                        kind: GeminiActionKind::Task,
                        title: Some("Follow up".to_string()),
                        summary: Some("Follow up after the coffee.".to_string()),
                        start_at: None,
                        end_at: None,
                        deadline_at: None,
                        location: None,
                        source_excerpt: Some("Follow up after.".to_string()),
                    },
                ],
            },
            usage: GeminiUsage::default(),
        };
        let canonical = canonicalize_gemini_analysis(&output, &test_email()).unwrap();

        assert_eq!(CanonicalAnalysisStatus::Analyzed, canonical.status);
        assert_eq!(1, canonical.actions.len());
        assert_eq!(1, canonical.validation_notes.len());
    }

    #[test]
    fn prompt_includes_calendar_context_without_token_strings() {
        let prompt = build_gemini_prompt(
            &test_email(),
            &[CalendarContextEvent {
                calendar_summary: "Work".to_string(),
                event_summary: "Standup".to_string(),
                start_at: "2026-05-09T09:00:00+01:00".to_string(),
                end_at: "2026-05-09T09:30:00+01:00".to_string(),
                location: None,
                all_day: false,
            }],
        );

        assert!(prompt.contains("Standup"));
        assert!(prompt.contains("Current local datetime"));
        assert!(!prompt.contains("access_token"));
        assert!(!prompt.contains("refresh_token"));
        assert!(!prompt.contains(GEMINI_API_KEY_ENV));
    }

    #[tokio::test]
    async fn gemini_analysis_creates_provider_linked_pending_action() {
        let pool = test_pool().await;
        let account_id = insert_test_account(&pool).await;
        let provider_email_id = insert_provider_email(&pool, account_id, "Meet tomorrow").await;
        let client = FakeGeminiClient::new(vec![Ok(GeminiAnalysisOutput {
            analysis: GeminiEmailAnalysis {
                decision: GeminiDecision::CreateActions,
                category: GeminiCategory::Event,
                confidence: Some(0.9),
                reason: "The email explicitly proposes coffee tomorrow at 3pm.".to_string(),
                actions: vec![GeminiSuggestedAction {
                    kind: GeminiActionKind::Event,
                    title: Some("Coffee with Alex".to_string()),
                    summary: Some("Meet Alex for coffee.".to_string()),
                    start_at: Some("2026-05-09T15:00:00+01:00".to_string()),
                    end_at: Some("2026-05-09T16:00:00+01:00".to_string()),
                    deadline_at: None,
                    location: Some("Costa Coffee".to_string()),
                    source_excerpt: Some("Meet tomorrow".to_string()),
                }],
            },
            usage: GeminiUsage {
                input_tokens: Some(10),
                output_tokens: Some(5),
                total_tokens: Some(15),
            },
        })]);

        let result = analyze_gmail_account_with_client(&pool, account_id, None, &client)
            .await
            .unwrap();
        let action: (Option<i64>, Option<i64>, String) = sqlx::query_as(
            "SELECT email_id, provider_email_id, title
             FROM pending_actions
             WHERE provider_email_id = ?1",
        )
        .bind(provider_email_id)
        .fetch_one(&pool)
        .await
        .unwrap();

        assert_eq!(1, result.actions_created);
        assert_eq!(None, action.0);
        assert_eq!(Some(provider_email_id), action.1);
        assert_eq!("Coffee with Alex", action.2);
    }

    #[tokio::test]
    async fn analysis_is_idempotent_for_completed_email() {
        let pool = test_pool().await;
        let account_id = insert_test_account(&pool).await;
        let provider_email_id = insert_provider_email(&pool, account_id, "Already done").await;

        upsert_analysis_record(
            &pool,
            AnalysisRecord {
                provider_email_id,
                status: "analyzed",
                model: DEFAULT_GEMINI_MODEL,
                decision: Some("create_actions"),
                classification: Some("event"),
                reason: Some("Already analyzed."),
                confidence: Some(0.9),
                usage: GeminiUsage::default(),
                actions_created: 1,
                validation_notes: None,
                last_error: None,
                analyzed_at: Some("2026-05-08T10:00:00Z"),
            },
        )
        .await
        .unwrap();

        let client = FakeGeminiClient::new(Vec::new());
        let result = analyze_gmail_account_with_client(&pool, account_id, None, &client)
            .await
            .unwrap();

        assert_eq!(0, result.emails_considered);
        assert_eq!(0, client.prompt_count());
    }

    #[tokio::test]
    async fn failed_analysis_records_error_and_creates_no_action() {
        let pool = test_pool().await;
        let account_id = insert_test_account(&pool).await;
        let provider_email_id = insert_provider_email(&pool, account_id, "Bad model output").await;
        let client = FakeGeminiClient::new(vec![Err("model unavailable".to_string())]);

        let result = analyze_gmail_account_with_client(&pool, account_id, None, &client)
            .await
            .unwrap();
        let analysis: (String, String) = sqlx::query_as(
            "SELECT status, last_error
             FROM provider_email_analysis
             WHERE provider_email_id = ?1",
        )
        .bind(provider_email_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        let action_count: (i64,) = sqlx::query_as(
            "SELECT COUNT(*)
             FROM pending_actions
             WHERE provider_email_id = ?1",
        )
        .bind(provider_email_id)
        .fetch_one(&pool)
        .await
        .unwrap();

        assert_eq!(1, result.failed);
        assert_eq!("failed", analysis.0);
        assert_eq!("model unavailable", analysis.1);
        assert_eq!(0, action_count.0);
    }

    #[tokio::test]
    async fn rate_limit_stops_batch_without_marking_email_failed() {
        let pool = test_pool().await;
        let account_id = insert_test_account(&pool).await;
        let first_email_id = insert_provider_email(&pool, account_id, "First queued").await;
        let second_email_id = insert_provider_email(&pool, account_id, "Second queued").await;
        let client = FakeGeminiClient::new(vec![Err(
            "Gemini request failed: HTTP status 429 Too Many Requests".to_string(),
        )]);

        let result = analyze_gmail_account_with_client(&pool, account_id, None, &client)
            .await
            .unwrap();
        let analysis_count: (i64,) = sqlx::query_as(
            "SELECT COUNT(*)
             FROM provider_email_analysis
             WHERE provider_email_id IN (?1, ?2)",
        )
        .bind(first_email_id)
        .bind(second_email_id)
        .fetch_one(&pool)
        .await
        .unwrap();

        assert_eq!(0, result.emails_considered);
        assert_eq!(0, result.failed);
        assert!(result.stopped_reason.unwrap().contains("rate limit"));
        assert_eq!(1, client.prompt_count());
        assert_eq!(0, analysis_count.0);
    }

    #[tokio::test]
    async fn per_email_progress_events_include_running_totals() {
        let pool = test_pool().await;
        let account_id = insert_test_account(&pool).await;
        insert_provider_email(&pool, account_id, "Receipt for your order").await;
        insert_provider_email(&pool, account_id, "Coffee tomorrow").await;
        let client = FakeGeminiClient::new(vec![
            Ok(GeminiAnalysisOutput {
                analysis: GeminiEmailAnalysis {
                    decision: GeminiDecision::CreateActions,
                    category: GeminiCategory::Event,
                    confidence: Some(0.91),
                    reason: "The message explicitly proposes coffee tomorrow at 3pm.".to_string(),
                    actions: vec![GeminiSuggestedAction {
                        kind: GeminiActionKind::Event,
                        title: Some("Coffee with Alex".to_string()),
                        summary: Some("Meet Alex for coffee.".to_string()),
                        start_at: Some("2026-05-09T15:00:00+01:00".to_string()),
                        end_at: Some("2026-05-09T16:00:00+01:00".to_string()),
                        deadline_at: None,
                        location: None,
                        source_excerpt: Some("Coffee tomorrow".to_string()),
                    }],
                },
                usage: GeminiUsage::default(),
            }),
            Ok(GeminiAnalysisOutput {
                analysis: GeminiEmailAnalysis {
                    decision: GeminiDecision::Skip,
                    category: GeminiCategory::Receipt,
                    confidence: Some(0.96),
                    reason: "This is a receipt without scheduling intent.".to_string(),
                    actions: Vec::new(),
                },
                usage: GeminiUsage::default(),
            }),
        ]);
        let events = Arc::new(Mutex::new(Vec::new()));
        let events_for_progress = Arc::clone(&events);

        let result = analyze_gmail_account_with_client_and_progress(
            &pool,
            account_id,
            Some(2),
            Some("run-1".to_string()),
            &client,
            move |event| {
                events_for_progress.lock().unwrap().push(event);
                Ok(())
            },
        )
        .await
        .unwrap();
        let events = events.lock().unwrap();

        assert_eq!(2, result.emails_considered);
        assert_eq!(3, events.len());
        assert_eq!("run-1", events[0].run_id);
        assert_eq!(GmailAnalysisProgressStatus::Analyzed, events[0].status);
        assert_eq!(1, events[0].totals.actions_created);
        assert_eq!(GmailAnalysisProgressStatus::Skipped, events[1].status);
        assert_eq!(2, events[1].totals.emails_considered);
        assert_eq!(GmailAnalysisProgressStatus::Completed, events[2].status);
    }

    #[tokio::test]
    async fn manual_email_actions_still_work_with_provider_origin_schema() {
        let pool = test_pool().await;

        sqlx::query(
            "INSERT INTO source_emails (sender, subject, body, source_excerpt)
             VALUES ('alex@example.com', 'Coffee', 'Meet tomorrow', 'Meet tomorrow')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO pending_actions (email_id, kind, title, summary, source_excerpt)
             VALUES (1, 'event', 'Coffee', 'Detected meeting.', 'Meet tomorrow')",
        )
        .execute(&pool)
        .await
        .unwrap();

        let row: (Option<i64>, Option<i64>) =
            sqlx::query_as("SELECT email_id, provider_email_id FROM pending_actions")
                .fetch_one(&pool)
                .await
                .unwrap();

        assert_eq!(Some(1), row.0);
        assert_eq!(None, row.1);
    }

    fn gemini_response_with_text(text: &str) -> GeminiGenerateContentResponse {
        GeminiGenerateContentResponse {
            candidates: vec![GeminiCandidate {
                content: Some(GeminiResponseContent {
                    parts: vec![GeminiResponsePart {
                        text: Some(text.to_string()),
                    }],
                }),
            }],
            usage_metadata: Some(GeminiUsageMetadata {
                prompt_token_count: Some(12),
                candidates_token_count: Some(8),
                total_token_count: Some(20),
            }),
        }
    }

    fn test_email() -> ProviderEmailForAnalysis {
        ProviderEmailForAnalysis {
            id: 1,
            sender: "alex@example.com".to_string(),
            recipient_to: "kairos@example.com".to_string(),
            recipient_cc: String::new(),
            subject: "Coffee".to_string(),
            snippet: "Meet tomorrow?".to_string(),
            received_at: "2026-05-08T10:00:00Z".to_string(),
            plain_text_body: "Let's meet tomorrow at 3pm.".to_string(),
        }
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

    async fn insert_test_account(pool: &SqlitePool) -> i64 {
        let result = sqlx::query(
            "INSERT INTO accounts (
                provider, provider_account_id, email, display_name,
                scopes, connected_at, token_expires_at, keychain_account
             )
             VALUES (
                'google', 'google-sub', 'alex@example.com', 'Alex',
                'openid email profile https://www.googleapis.com/auth/gmail.readonly',
                '2026-05-08T10:00:00Z', '2026-05-08T11:00:00Z', 'google:google-sub'
             )",
        )
        .execute(pool)
        .await
        .unwrap();

        result.last_insert_rowid()
    }

    async fn insert_provider_email(pool: &SqlitePool, account_id: i64, body: &str) -> i64 {
        let result = sqlx::query(
            "INSERT INTO provider_emails (
                account_id, provider, provider_message_id, provider_thread_id,
                sender, recipient_to, recipient_cc, subject, snippet, received_at,
                plain_text_body, synced_at
             )
             VALUES (
                ?1, 'google', ?2, 'thread-1', 'alex@example.com',
                'kairos@example.com', '', 'Coffee', ?3, '2026-05-08T10:00:00Z',
                ?3, '2026-05-08T10:01:00Z'
             )",
        )
        .bind(account_id)
        .bind(format!("msg-{body}"))
        .bind(body)
        .execute(pool)
        .await
        .unwrap();

        result.last_insert_rowid()
    }

    struct FakeGeminiClient {
        responses: Mutex<Vec<Result<GeminiAnalysisOutput, String>>>,
        prompts: Mutex<Vec<String>>,
    }

    impl FakeGeminiClient {
        fn new(responses: Vec<Result<GeminiAnalysisOutput, String>>) -> Self {
            Self {
                responses: Mutex::new(responses.into_iter().rev().collect()),
                prompts: Mutex::new(Vec::new()),
            }
        }

        fn prompt_count(&self) -> usize {
            self.prompts.lock().unwrap().len()
        }
    }

    impl GeminiClient for FakeGeminiClient {
        fn model(&self) -> &str {
            DEFAULT_GEMINI_MODEL
        }

        fn analyze_email<'a>(
            &'a self,
            prompt: &'a str,
        ) -> Pin<Box<dyn Future<Output = Result<GeminiAnalysisOutput, String>> + Send + 'a>>
        {
            Box::pin(async move {
                self.prompts.lock().unwrap().push(prompt.to_string());
                self.responses
                    .lock()
                    .unwrap()
                    .pop()
                    .unwrap_or_else(|| Err("unexpected Gemini call".to_string()))
            })
        }
    }
}
