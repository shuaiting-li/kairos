use std::future::Future;

use chrono::{DateTime, Duration, Utc};
use sqlx::SqlitePool;
use tauri::{AppHandle, Emitter, State};

use crate::{
    ai, calendar, email, extractor,
    models::{
        AccountSummary, ApproveActionInput, ApproveActionOutput, CalendarConflict,
        CalendarSyncResult, CalendarTarget, DashboardData, EmailInput, GmailAnalysisResult,
        GmailSyncResult, GmailSyncScope, PendingAction, ProviderWriteOperationSummary,
        ScheduleItem, SourceEmailSummary,
    },
    oauth,
    state::AppState,
};

#[tauri::command]
pub async fn load_dashboard(state: State<'_, AppState>) -> Result<DashboardData, String> {
    load_dashboard_data(&state.pool).await
}

#[tauri::command]
pub async fn analyze_email(
    state: State<'_, AppState>,
    input: EmailInput,
) -> Result<Vec<PendingAction>, String> {
    input.validate()?;

    let generated_actions = extractor::extract_actions(&input);
    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|error| error.to_string())?;
    let source_excerpt = input
        .normalized_body()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(220)
        .collect::<String>();

    let email_result = sqlx::query(
        "INSERT INTO source_emails (sender, subject, body, received_at, source_excerpt)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )
    .bind(input.normalized_sender())
    .bind(input.normalized_subject())
    .bind(input.normalized_body())
    .bind(input.received_at)
    .bind(source_excerpt)
    .execute(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    let email_id = email_result.last_insert_rowid();
    let mut action_ids = Vec::new();

    for action in generated_actions {
        let action_result = sqlx::query(
            "INSERT INTO pending_actions (
                email_id, kind, title, summary, start_at, end_at, deadline_at, location, source_excerpt
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )
        .bind(email_id)
        .bind(action.kind)
        .bind(action.title)
        .bind(action.summary)
        .bind(action.start_at)
        .bind(action.end_at)
        .bind(action.deadline_at)
        .bind(action.location)
        .bind(action.source_excerpt)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;

        action_ids.push(action_result.last_insert_rowid());
    }

    tx.commit().await.map_err(|error| error.to_string())?;
    pending_actions_by_ids(&state.pool, &action_ids).await
}

#[tauri::command]
pub async fn approve_action(
    state: State<'_, AppState>,
    input: ApproveActionInput,
) -> Result<ApproveActionOutput, String> {
    approve_action_in_pool(&state.pool, input).await
}

pub(crate) async fn approve_action_in_pool(
    pool: &SqlitePool,
    input: ApproveActionInput,
) -> Result<ApproveActionOutput, String> {
    let pool_for_writer = pool.clone();

    approve_action_in_pool_with_writer(pool, input, move |request| {
        let pool = pool_for_writer.clone();

        async move {
            calendar::create_google_calendar_event_for_action(
                &pool,
                &request.action,
                &request.start_at,
                &request.end_at,
                request.target,
            )
            .await
        }
    })
    .await
}

async fn approve_action_in_pool_with_writer<F, Fut>(
    pool: &SqlitePool,
    input: ApproveActionInput,
    calendar_writer: F,
) -> Result<ApproveActionOutput, String>
where
    F: Fn(CalendarWriteRequest) -> Fut,
    Fut: Future<Output = Result<calendar::CreatedGoogleCalendarEvent, String>>,
{
    let action = pending_action_by_id(pool, input.action_id).await?;

    if action.status != "pending" {
        return Err("Only pending actions can be approved.".to_string());
    }

    let approved = validate_approve_action_input(&action, input)?;
    let conflicts = if approved.kind == "event" {
        calendar::check_calendar_conflicts(
            pool,
            &approved.schedule_start_at,
            &approved.schedule_end_at,
        )
        .await?
    } else {
        Vec::new()
    };

    if !conflicts.is_empty() && !approved.allow_conflicts {
        return Ok(ApproveActionOutput {
            status: "conflict".to_string(),
            dashboard: load_dashboard_data(pool).await?,
            conflicts,
            message: Some(
                "Calendar conflicts were found. Review them and approve again only if the overlap is intentional."
                    .to_string(),
            ),
        });
    }

    let write_operation_id = persist_approval_intent(pool, &action, &approved).await?;
    let edited_action = action_with_approved_values(&action, &approved);
    let provider_event = if let (Some(operation_id), Some(target)) =
        (write_operation_id, approved.calendar_target.clone())
    {
        match calendar_writer(CalendarWriteRequest {
            action: edited_action,
            start_at: approved.schedule_start_at.clone(),
            end_at: approved.schedule_end_at.clone(),
            target,
        })
        .await
        {
            Ok(event) => {
                mark_provider_write_operation_succeeded(pool, operation_id, &event).await?;
                Some(event)
            }
            Err(error) => {
                mark_provider_write_operation_failed(pool, operation_id, &error).await?;
                return Err(format!(
                    "Google Calendar write failed: {error}. The pending action remains reviewable."
                ));
            }
        }
    } else {
        None
    };

    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;

    sqlx::query(
        "INSERT INTO schedule_items (
            action_id, kind, title, start_at, end_at, location, source_excerpt,
            provider, provider_account_id, provider_calendar_id, provider_event_id,
            provider_event_link
        )
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
        ON CONFLICT(action_id)
        DO UPDATE SET
            kind = excluded.kind,
            title = excluded.title,
            start_at = excluded.start_at,
            end_at = excluded.end_at,
            location = excluded.location,
            source_excerpt = excluded.source_excerpt,
            provider = excluded.provider,
            provider_account_id = excluded.provider_account_id,
            provider_calendar_id = excluded.provider_calendar_id,
            provider_event_id = excluded.provider_event_id,
            provider_event_link = excluded.provider_event_link",
    )
    .bind(action.id)
    .bind(&approved.kind)
    .bind(&approved.title)
    .bind(&approved.schedule_start_at)
    .bind(&approved.schedule_end_at)
    .bind(&approved.location)
    .bind(&action.source_excerpt)
    .bind(provider_event.as_ref().map(|_| "google"))
    .bind(provider_event.as_ref().map(|event| event.account_id))
    .bind(
        provider_event
            .as_ref()
            .map(|event| event.provider_calendar_id.as_str()),
    )
    .bind(
        provider_event
            .as_ref()
            .map(|event| event.provider_event_id.as_str()),
    )
    .bind(
        provider_event
            .as_ref()
            .and_then(|event| event.provider_event_link.as_deref()),
    )
    .execute(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;

    let result = sqlx::query(
        "UPDATE pending_actions
         SET title = ?2,
            summary = ?3,
            start_at = ?4,
            end_at = ?5,
            deadline_at = ?6,
            location = ?7,
            status = 'approved',
            approved_at = datetime('now'),
            updated_at = datetime('now')
         WHERE id = ?1 AND status = 'pending'",
    )
    .bind(action.id)
    .bind(&approved.title)
    .bind(&approved.summary)
    .bind(&approved.start_at)
    .bind(&approved.end_at)
    .bind(&approved.deadline_at)
    .bind(&approved.location)
    .execute(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;

    if result.rows_affected() != 1 {
        return Err("Action was not approved.".to_string());
    }

    tx.commit().await.map_err(|error| error.to_string())?;
    let message = if !conflicts.is_empty() && approved.allow_conflicts {
        Some("Action approved with an explicit conflict override.".to_string())
    } else {
        None
    };

    Ok(ApproveActionOutput {
        status: "approved".to_string(),
        dashboard: load_dashboard_data(pool).await?,
        conflicts,
        message,
    })
}

#[derive(Debug, Clone)]
struct ApprovedAction {
    kind: String,
    title: String,
    summary: String,
    start_at: Option<String>,
    end_at: Option<String>,
    deadline_at: Option<String>,
    location: Option<String>,
    schedule_start_at: String,
    schedule_end_at: String,
    calendar_target: Option<CalendarTarget>,
    allow_conflicts: bool,
}

#[derive(Debug, Clone)]
struct CalendarWriteRequest {
    action: PendingAction,
    start_at: String,
    end_at: String,
    target: CalendarTarget,
}

fn validate_approve_action_input(
    action: &PendingAction,
    input: ApproveActionInput,
) -> Result<ApprovedAction, String> {
    let kind = input.kind.trim().to_string();
    if !matches!(kind.as_str(), "event" | "task") {
        return Err("Action kind is invalid.".to_string());
    }
    if kind != action.kind {
        return Err("Action kind cannot be changed during approval.".to_string());
    }

    let title = input.title.trim().to_string();
    if title.is_empty() {
        return Err("Title is required.".to_string());
    }

    let summary = normalize_optional_text(input.summary).unwrap_or_else(|| action.summary.clone());
    let start_at = normalize_optional_text(input.start_at);
    let end_at = normalize_optional_text(input.end_at);
    let deadline_at = normalize_optional_text(input.deadline_at);
    let location = normalize_optional_text(input.location);
    let calendar_target = if kind == "event" {
        normalize_calendar_target(input.calendar_target)
    } else {
        None
    };

    let (schedule_start_at, schedule_end_at) = if kind == "event" {
        let start = start_at
            .as_deref()
            .ok_or_else(|| "Event approval requires a start time.".to_string())?;
        let end = end_at
            .as_deref()
            .ok_or_else(|| "Event approval requires an end time.".to_string())?;

        validate_time_range(start, end, "Event")?;
        (start.to_string(), end.to_string())
    } else {
        let start = start_at
            .as_deref()
            .or(deadline_at.as_deref())
            .ok_or_else(|| "Task approval requires a start time or deadline.".to_string())?;
        let end = match end_at.as_deref() {
            Some(end) => end.to_string(),
            None => task_end_at(start).unwrap_or_else(|| start.to_string()),
        };

        validate_time_range(start, &end, "Task")?;
        (start.to_string(), end)
    };

    if let Some(deadline) = deadline_at.as_deref() {
        parse_datetime(deadline, "Deadline")?;
    }

    Ok(ApprovedAction {
        kind,
        title,
        summary,
        start_at,
        end_at,
        deadline_at,
        location,
        schedule_start_at,
        schedule_end_at,
        calendar_target,
        allow_conflicts: input.allow_conflicts,
    })
}

async fn persist_approval_intent(
    pool: &SqlitePool,
    action: &PendingAction,
    approved: &ApprovedAction,
) -> Result<Option<i64>, String> {
    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;

    let result = sqlx::query(
        "UPDATE pending_actions
         SET title = ?2,
            summary = ?3,
            start_at = ?4,
            end_at = ?5,
            deadline_at = ?6,
            location = ?7,
            updated_at = datetime('now')
         WHERE id = ?1 AND status = 'pending'",
    )
    .bind(action.id)
    .bind(&approved.title)
    .bind(&approved.summary)
    .bind(&approved.start_at)
    .bind(&approved.end_at)
    .bind(&approved.deadline_at)
    .bind(&approved.location)
    .execute(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;

    if result.rows_affected() != 1 {
        return Err("Only pending actions can be approved.".to_string());
    }

    let operation_id = if let Some(target) = &approved.calendar_target {
        let result = sqlx::query(
            "INSERT INTO provider_write_operations (
                action_id, provider, provider_account_id, provider_calendar_id,
                operation_type, status
             )
             VALUES (?1, 'google', ?2, ?3, 'create_event', 'pending')",
        )
        .bind(action.id)
        .bind(target.account_id)
        .bind(&target.provider_calendar_id)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;

        Some(result.last_insert_rowid())
    } else {
        None
    };

    tx.commit().await.map_err(|error| error.to_string())?;

    Ok(operation_id)
}

async fn mark_provider_write_operation_succeeded(
    pool: &SqlitePool,
    operation_id: i64,
    event: &calendar::CreatedGoogleCalendarEvent,
) -> Result<(), String> {
    let result = sqlx::query(
        "UPDATE provider_write_operations
         SET status = 'succeeded',
            provider_event_id = ?2,
            provider_event_link = ?3,
            error_message = NULL,
            updated_at = datetime('now')
         WHERE id = ?1 AND status = 'pending'",
    )
    .bind(operation_id)
    .bind(&event.provider_event_id)
    .bind(&event.provider_event_link)
    .execute(pool)
    .await
    .map_err(|error| error.to_string())?;

    if result.rows_affected() != 1 {
        return Err("Provider write operation was not marked succeeded.".to_string());
    }

    Ok(())
}

async fn mark_provider_write_operation_failed(
    pool: &SqlitePool,
    operation_id: i64,
    error_message: &str,
) -> Result<(), String> {
    let result = sqlx::query(
        "UPDATE provider_write_operations
         SET status = 'failed',
            error_message = ?2,
            updated_at = datetime('now')
         WHERE id = ?1 AND status = 'pending'",
    )
    .bind(operation_id)
    .bind(error_message)
    .execute(pool)
    .await
    .map_err(|error| error.to_string())?;

    if result.rows_affected() != 1 {
        return Err("Provider write operation was not marked failed.".to_string());
    }

    Ok(())
}

fn action_with_approved_values(action: &PendingAction, approved: &ApprovedAction) -> PendingAction {
    let mut action = action.clone();

    action.kind = approved.kind.clone();
    action.title = approved.title.clone();
    action.summary = approved.summary.clone();
    action.start_at = approved.start_at.clone();
    action.end_at = approved.end_at.clone();
    action.deadline_at = approved.deadline_at.clone();
    action.location = approved.location.clone();

    action
}

fn normalize_calendar_target(target: Option<CalendarTarget>) -> Option<CalendarTarget> {
    target.and_then(|target| {
        let provider_calendar_id = target.provider_calendar_id.trim().to_string();

        if provider_calendar_id.is_empty() {
            None
        } else {
            Some(CalendarTarget {
                account_id: target.account_id,
                provider_calendar_id,
            })
        }
    })
}

fn validate_time_range(start_at: &str, end_at: &str, label: &str) -> Result<(), String> {
    let start = parse_datetime(start_at, &format!("{label} start time"))?;
    let end = parse_datetime(end_at, &format!("{label} end time"))?;

    if end <= start {
        return Err(format!("{label} end time must be after start time."));
    }

    Ok(())
}

fn parse_datetime(value: &str, label: &str) -> Result<DateTime<Utc>, String> {
    DateTime::parse_from_rfc3339(value)
        .map(|date| date.with_timezone(&Utc))
        .map_err(|error| format!("{label} was invalid: {error}"))
}

fn normalize_optional_text(value: Option<String>) -> Option<String> {
    value
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

#[tauri::command]
pub async fn decline_action(
    state: State<'_, AppState>,
    action_id: i64,
) -> Result<DashboardData, String> {
    decline_action_in_pool(&state.pool, action_id).await
}

pub(crate) async fn decline_action_in_pool(
    pool: &SqlitePool,
    action_id: i64,
) -> Result<DashboardData, String> {
    let result = sqlx::query(
        "UPDATE pending_actions
         SET status = 'declined', declined_at = datetime('now'), updated_at = datetime('now')
         WHERE id = ?1 AND status = 'pending'",
    )
    .bind(action_id)
    .execute(pool)
    .await
    .map_err(|error| error.to_string())?;

    if result.rows_affected() != 1 {
        return Err("Only pending actions can be declined.".to_string());
    }

    load_dashboard_data(pool).await
}

#[tauri::command]
pub async fn reset_demo_data(state: State<'_, AppState>) -> Result<DashboardData, String> {
    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|error| error.to_string())?;

    sqlx::query("DELETE FROM schedule_items")
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
    sqlx::query("DELETE FROM pending_actions")
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
    sqlx::query("DELETE FROM source_emails")
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;

    tx.commit().await.map_err(|error| error.to_string())?;
    load_dashboard_data(&state.pool).await
}

#[tauri::command]
pub async fn list_accounts(state: State<'_, AppState>) -> Result<Vec<AccountSummary>, String> {
    oauth::list_accounts(&state.pool).await
}

#[tauri::command]
pub async fn connect_google_account(state: State<'_, AppState>) -> Result<AccountSummary, String> {
    oauth::connect_google_account(&state.pool).await
}

#[tauri::command]
pub async fn disconnect_google_account(
    state: State<'_, AppState>,
    account_id: i64,
) -> Result<Vec<AccountSummary>, String> {
    oauth::disconnect_google_account(&state.pool, account_id).await
}

#[tauri::command]
pub async fn sync_gmail_account(
    state: State<'_, AppState>,
    account_id: i64,
    scope: Option<GmailSyncScope>,
) -> Result<GmailSyncResult, String> {
    email::sync_gmail_account(&state.pool, account_id, scope).await
}

#[tauri::command]
pub async fn analyze_gmail_account(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: i64,
    limit: Option<u32>,
    run_id: Option<String>,
) -> Result<GmailAnalysisResult, String> {
    ai::analyze_gmail_account_with_progress(&state.pool, account_id, limit, run_id, move |event| {
        app.emit("gmail-analysis-progress", event)
            .map_err(|error| error.to_string())
    })
    .await
}

#[tauri::command]
pub async fn sync_google_calendars(
    state: State<'_, AppState>,
    account_id: i64,
) -> Result<CalendarSyncResult, String> {
    calendar::sync_google_calendars(&state.pool, account_id).await
}

#[tauri::command]
pub async fn check_calendar_conflicts(
    state: State<'_, AppState>,
    start_at: String,
    end_at: String,
) -> Result<Vec<CalendarConflict>, String> {
    calendar::check_calendar_conflicts(&state.pool, &start_at, &end_at).await
}

async fn load_dashboard_data(pool: &SqlitePool) -> Result<DashboardData, String> {
    let pending_actions = sqlx::query_as::<_, PendingAction>(
        "SELECT
            id, email_id, provider_email_id, kind, title, summary, start_at, end_at, deadline_at,
            location, source_excerpt, status, created_at
         FROM pending_actions
         WHERE status = 'pending'
         ORDER BY created_at DESC, id DESC",
    )
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;
    let schedule = sqlx::query_as::<_, ScheduleItem>(
        "SELECT
            id, action_id, kind, title, start_at, end_at, location, source_excerpt,
            created_at, provider, provider_account_id, provider_calendar_id,
            provider_event_id, provider_event_link
         FROM schedule_items
         ORDER BY start_at ASC, id ASC",
    )
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;
    let recent_emails = sqlx::query_as::<_, SourceEmailSummary>(
        "SELECT id, sender, subject, source_excerpt, created_at
         FROM source_emails
         ORDER BY created_at DESC, id DESC
         LIMIT 5",
    )
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;
    let provider_emails = email::recent_provider_emails(pool).await?;
    let gmail_sync_statuses = email::gmail_sync_statuses(pool).await?;
    let gmail_analysis_statuses = ai::gmail_analysis_statuses(pool).await?;
    let provider_calendars = calendar::provider_calendars(pool).await?;
    let provider_calendar_events = calendar::recent_provider_calendar_events(pool).await?;
    let provider_write_operations = sqlx::query_as::<_, ProviderWriteOperationSummary>(
        "SELECT
            id, action_id, provider, provider_account_id, provider_calendar_id,
            operation_type, status, provider_event_id, provider_event_link,
            error_message, created_at, updated_at
         FROM provider_write_operations
         ORDER BY created_at DESC, id DESC
         LIMIT 20",
    )
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;

    Ok(DashboardData {
        pending_actions,
        schedule,
        recent_emails,
        provider_emails,
        gmail_sync_statuses,
        gmail_analysis_statuses,
        provider_calendars,
        provider_calendar_events,
        provider_write_operations,
    })
}

async fn pending_actions_by_ids(
    pool: &SqlitePool,
    action_ids: &[i64],
) -> Result<Vec<PendingAction>, String> {
    let mut actions = Vec::new();

    for action_id in action_ids {
        actions.push(pending_action_by_id(pool, *action_id).await?);
    }

    Ok(actions)
}

async fn pending_action_by_id(pool: &SqlitePool, action_id: i64) -> Result<PendingAction, String> {
    sqlx::query_as::<_, PendingAction>(
        "SELECT
            id, email_id, provider_email_id, kind, title, summary, start_at, end_at, deadline_at,
            location, source_excerpt, status, created_at
         FROM pending_actions
         WHERE id = ?1",
    )
    .bind(action_id)
    .fetch_one(pool)
    .await
    .map_err(|error| error.to_string())
}

fn task_end_at(start_at: &str) -> Option<String> {
    DateTime::parse_from_rfc3339(start_at)
        .ok()
        .map(|start| (start + Duration::minutes(30)).to_rfc3339())
}

#[cfg(test)]
mod tests {
    use sqlx::sqlite::SqlitePoolOptions;

    use super::*;
    use crate::db;

    #[tokio::test]
    async fn approves_task_with_edited_title_and_deadline() {
        let pool = test_pool().await;
        let action_id = insert_pending_action(
            &pool,
            PendingActionFixture {
                kind: "task",
                title: "Original task",
                start_at: None,
                end_at: None,
                deadline_at: Some("2026-05-06T10:00:00Z"),
                location: None,
            },
        )
        .await;

        let output = approve_action_in_pool(
            &pool,
            ApproveActionInput {
                action_id,
                title: "Edited task".to_string(),
                kind: "task".to_string(),
                start_at: None,
                end_at: None,
                deadline_at: Some("2026-05-07T12:00:00Z".to_string()),
                location: None,
                summary: Some("Edited summary".to_string()),
                calendar_target: None,
                allow_conflicts: false,
            },
        )
        .await
        .unwrap();

        assert_eq!("approved", output.status);

        let row: (String, String, String, Option<String>) = sqlx::query_as(
            "SELECT pending_actions.status, schedule_items.title, schedule_items.start_at, pending_actions.deadline_at
             FROM pending_actions
             JOIN schedule_items ON schedule_items.action_id = pending_actions.id
             WHERE pending_actions.id = ?1",
        )
        .bind(action_id)
        .fetch_one(&pool)
        .await
        .unwrap();

        assert_eq!("approved", row.0);
        assert_eq!("Edited task", row.1);
        assert_eq!("2026-05-07T12:00:00Z", row.2);
        assert_eq!(Some("2026-05-07T12:00:00Z".to_string()), row.3);
    }

    #[tokio::test]
    async fn approves_event_with_edited_title_time_and_location() {
        let pool = test_pool().await;
        let action_id = insert_pending_action(
            &pool,
            PendingActionFixture {
                kind: "event",
                title: "Original event",
                start_at: Some("2026-05-06T10:00:00Z"),
                end_at: Some("2026-05-06T11:00:00Z"),
                deadline_at: None,
                location: Some("Old room"),
            },
        )
        .await;

        let output = approve_action_in_pool(
            &pool,
            ApproveActionInput {
                action_id,
                title: "Edited event".to_string(),
                kind: "event".to_string(),
                start_at: Some("2026-05-06T12:00:00Z".to_string()),
                end_at: Some("2026-05-06T13:00:00Z".to_string()),
                deadline_at: None,
                location: Some("New room".to_string()),
                summary: None,
                calendar_target: None,
                allow_conflicts: false,
            },
        )
        .await
        .unwrap();

        assert_eq!("approved", output.status);

        let row: (String, String, String, String, Option<String>) = sqlx::query_as(
            "SELECT pending_actions.status, schedule_items.title, schedule_items.start_at,
                schedule_items.end_at, schedule_items.location
             FROM pending_actions
             JOIN schedule_items ON schedule_items.action_id = pending_actions.id
             WHERE pending_actions.id = ?1",
        )
        .bind(action_id)
        .fetch_one(&pool)
        .await
        .unwrap();

        assert_eq!("approved", row.0);
        assert_eq!("Edited event", row.1);
        assert_eq!("2026-05-06T12:00:00Z", row.2);
        assert_eq!("2026-05-06T13:00:00Z", row.3);
        assert_eq!(Some("New room".to_string()), row.4);
    }

    #[tokio::test]
    async fn rejects_empty_approval_title() {
        let pool = test_pool().await;
        let action_id = insert_event_action(&pool).await;

        let error = approve_action_in_pool(
            &pool,
            ApproveActionInput {
                action_id,
                title: "   ".to_string(),
                kind: "event".to_string(),
                start_at: Some("2026-05-06T12:00:00Z".to_string()),
                end_at: Some("2026-05-06T13:00:00Z".to_string()),
                deadline_at: None,
                location: None,
                summary: None,
                calendar_target: None,
                allow_conflicts: false,
            },
        )
        .await
        .unwrap_err();

        assert_eq!("Title is required.", error);
        assert_eq!(0, schedule_item_count(&pool).await);
    }

    #[tokio::test]
    async fn rejects_invalid_event_time_range() {
        let pool = test_pool().await;
        let action_id = insert_event_action(&pool).await;

        let error = approve_action_in_pool(
            &pool,
            ApproveActionInput {
                action_id,
                title: "Edited event".to_string(),
                kind: "event".to_string(),
                start_at: Some("2026-05-06T13:00:00Z".to_string()),
                end_at: Some("2026-05-06T12:00:00Z".to_string()),
                deadline_at: None,
                location: None,
                summary: None,
                calendar_target: None,
                allow_conflicts: false,
            },
        )
        .await
        .unwrap_err();

        assert_eq!("Event end time must be after start time.", error);
        assert_eq!(0, schedule_item_count(&pool).await);
    }

    #[tokio::test]
    async fn rejects_event_approval_with_conflicts_without_override() {
        let pool = test_pool().await;
        let account_id = insert_test_google_account(&pool).await;
        insert_conflicting_calendar_event(&pool, account_id).await;
        let action_id = insert_event_action(&pool).await;

        let output = approve_action_in_pool_with_writer(
            &pool,
            ApproveActionInput {
                action_id,
                title: "Conflicting event".to_string(),
                kind: "event".to_string(),
                start_at: Some("2026-05-06T14:30:00Z".to_string()),
                end_at: Some("2026-05-06T15:30:00Z".to_string()),
                deadline_at: None,
                location: None,
                summary: None,
                calendar_target: Some(CalendarTarget {
                    account_id,
                    provider_calendar_id: "primary".to_string(),
                }),
                allow_conflicts: false,
            },
            |_| async { Err("writer should not be called".to_string()) },
        )
        .await
        .unwrap();

        assert_eq!("conflict", output.status);
        assert_eq!(1, output.conflicts.len());
        assert_eq!("pending", pending_action_status(&pool, action_id).await);
        assert_eq!(0, provider_write_operation_count(&pool).await);
        assert_eq!(0, schedule_item_count(&pool).await);
    }

    #[tokio::test]
    async fn allows_event_approval_with_conflict_override_and_tracks_success() {
        let pool = test_pool().await;
        let account_id = insert_test_google_account(&pool).await;
        insert_conflicting_calendar_event(&pool, account_id).await;
        let action_id = insert_event_action(&pool).await;

        let output = approve_action_in_pool_with_writer(
            &pool,
            ApproveActionInput {
                action_id,
                title: "Override event".to_string(),
                kind: "event".to_string(),
                start_at: Some("2026-05-06T14:30:00Z".to_string()),
                end_at: Some("2026-05-06T15:30:00Z".to_string()),
                deadline_at: None,
                location: Some("Room 1".to_string()),
                summary: None,
                calendar_target: Some(CalendarTarget {
                    account_id,
                    provider_calendar_id: "primary".to_string(),
                }),
                allow_conflicts: true,
            },
            |request| async move {
                Ok(calendar::CreatedGoogleCalendarEvent {
                    account_id: request.target.account_id,
                    provider_calendar_id: request.target.provider_calendar_id,
                    provider_event_id: "created-event".to_string(),
                    provider_event_link: Some("https://calendar.google.com/event".to_string()),
                })
            },
        )
        .await
        .unwrap();

        assert_eq!("approved", output.status);
        assert_eq!(1, output.conflicts.len());
        assert_eq!(
            Some("Action approved with an explicit conflict override.".to_string()),
            output.message
        );

        let operation: (String, Option<String>, Option<String>) = sqlx::query_as(
            "SELECT status, provider_event_id, error_message
             FROM provider_write_operations
             WHERE action_id = ?1",
        )
        .bind(action_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        let schedule: (Option<String>, Option<i64>, Option<String>, Option<String>) =
            sqlx::query_as(
                "SELECT provider, provider_account_id, provider_calendar_id, provider_event_id
                 FROM schedule_items
                 WHERE action_id = ?1",
            )
            .bind(action_id)
            .fetch_one(&pool)
            .await
            .unwrap();

        assert_eq!("succeeded", operation.0);
        assert_eq!(Some("created-event".to_string()), operation.1);
        assert_eq!(None, operation.2);
        assert_eq!(Some("google".to_string()), schedule.0);
        assert_eq!(Some(account_id), schedule.1);
        assert_eq!(Some("primary".to_string()), schedule.2);
        assert_eq!(Some("created-event".to_string()), schedule.3);
    }

    #[tokio::test]
    async fn records_failed_provider_write_and_keeps_action_pending() {
        let pool = test_pool().await;
        let account_id = insert_test_google_account(&pool).await;
        let action_id = insert_event_action(&pool).await;

        let error = approve_action_in_pool_with_writer(
            &pool,
            ApproveActionInput {
                action_id,
                title: "Provider failure".to_string(),
                kind: "event".to_string(),
                start_at: Some("2026-05-06T12:00:00Z".to_string()),
                end_at: Some("2026-05-06T13:00:00Z".to_string()),
                deadline_at: None,
                location: Some("Room 2".to_string()),
                summary: None,
                calendar_target: Some(CalendarTarget {
                    account_id,
                    provider_calendar_id: "primary".to_string(),
                }),
                allow_conflicts: false,
            },
            |_| async { Err("simulated provider failure".to_string()) },
        )
        .await
        .unwrap_err();

        assert!(error.contains("Google Calendar write failed: simulated provider failure"));
        assert_eq!("pending", pending_action_status(&pool, action_id).await);
        assert_eq!(0, schedule_item_count(&pool).await);

        let operation: (String, Option<String>, Option<String>) = sqlx::query_as(
            "SELECT status, provider_event_id, error_message
             FROM provider_write_operations
             WHERE action_id = ?1",
        )
        .bind(action_id)
        .fetch_one(&pool)
        .await
        .unwrap();

        assert_eq!("failed", operation.0);
        assert_eq!(None, operation.1);
        assert_eq!(Some("simulated provider failure".to_string()), operation.2);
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

    async fn insert_event_action(pool: &SqlitePool) -> i64 {
        insert_pending_action(
            pool,
            PendingActionFixture {
                kind: "event",
                title: "Event",
                start_at: Some("2026-05-06T10:00:00Z"),
                end_at: Some("2026-05-06T11:00:00Z"),
                deadline_at: None,
                location: None,
            },
        )
        .await
    }

    async fn insert_pending_action(pool: &SqlitePool, fixture: PendingActionFixture<'_>) -> i64 {
        let email = sqlx::query(
            "INSERT INTO source_emails (sender, subject, body, source_excerpt)
             VALUES ('alex@example.com', 'Schedule', 'Body', 'Source excerpt')",
        )
        .execute(pool)
        .await
        .unwrap();

        let action = sqlx::query(
            "INSERT INTO pending_actions (
                email_id, kind, title, summary, start_at, end_at, deadline_at, location, source_excerpt
             )
             VALUES (?1, ?2, ?3, 'Summary', ?4, ?5, ?6, ?7, 'Source excerpt')",
        )
        .bind(email.last_insert_rowid())
        .bind(fixture.kind)
        .bind(fixture.title)
        .bind(fixture.start_at)
        .bind(fixture.end_at)
        .bind(fixture.deadline_at)
        .bind(fixture.location)
        .execute(pool)
        .await
        .unwrap();

        action.last_insert_rowid()
    }

    async fn insert_test_google_account(pool: &SqlitePool) -> i64 {
        let result = sqlx::query(
            "INSERT INTO accounts (
                provider, provider_account_id, email, display_name,
                scopes, connected_at, token_expires_at, keychain_account
             )
             VALUES (
                'google', 'google-sub', 'alex@example.com', 'Alex',
                'openid email profile https://www.googleapis.com/auth/calendar.events https://www.googleapis.com/auth/calendar.calendarlist.readonly',
                datetime('now'), '2026-05-06T10:00:00Z', 'google:google-sub'
             )",
        )
        .execute(pool)
        .await
        .unwrap();

        result.last_insert_rowid()
    }

    async fn insert_conflicting_calendar_event(pool: &SqlitePool, account_id: i64) {
        sqlx::query(
            "INSERT INTO provider_calendar_events (
                account_id, provider, provider_calendar_id, provider_event_id,
                status, transparency, summary, location, start_at, end_at,
                all_day, time_zone, updated_at, synced_at
             )
             VALUES (
                ?1, 'google', 'primary', 'busy-event', 'confirmed', 'opaque',
                'Busy', NULL, '2026-05-06T14:00:00Z', '2026-05-06T15:00:00Z',
                0, 'Europe/London', '2026-05-06T10:00:00Z', '2026-05-06T10:00:00Z'
             )",
        )
        .bind(account_id)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn pending_action_status(pool: &SqlitePool, action_id: i64) -> String {
        sqlx::query_scalar::<_, String>("SELECT status FROM pending_actions WHERE id = ?1")
            .bind(action_id)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn schedule_item_count(pool: &SqlitePool) -> i64 {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM schedule_items")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn provider_write_operation_count(pool: &SqlitePool) -> i64 {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM provider_write_operations")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    struct PendingActionFixture<'a> {
        kind: &'a str,
        title: &'a str,
        start_at: Option<&'a str>,
        end_at: Option<&'a str>,
        deadline_at: Option<&'a str>,
        location: Option<&'a str>,
    }
}
