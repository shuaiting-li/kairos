use chrono::{DateTime, Duration};
use sqlx::SqlitePool;
use tauri::{AppHandle, Emitter, State};

use crate::{
    ai, calendar, email, extractor,
    models::{
        AccountSummary, CalendarConflict, CalendarSyncResult, CalendarTarget, DashboardData,
        EmailInput, GmailAnalysisResult, GmailSyncResult, GmailSyncScope, PendingAction,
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
    action_id: i64,
    calendar_target: Option<CalendarTarget>,
) -> Result<DashboardData, String> {
    approve_action_in_pool(&state.pool, action_id, calendar_target).await
}

pub(crate) async fn approve_action_in_pool(
    pool: &SqlitePool,
    action_id: i64,
    calendar_target: Option<CalendarTarget>,
) -> Result<DashboardData, String> {
    let action = pending_action_by_id(pool, action_id).await?;

    if action.status != "pending" {
        return Err("Only pending actions can be approved.".to_string());
    }

    let start_at = action
        .start_at
        .clone()
        .or_else(|| action.deadline_at.clone())
        .ok_or_else(|| "Action has no schedulable date.".to_string())?;
    let end_at = action
        .end_at
        .clone()
        .or_else(|| task_end_at(&start_at))
        .unwrap_or_else(|| start_at.clone());
    let provider_event = if action.kind == "event" {
        match calendar_target {
            Some(target) => Some(
                calendar::create_google_calendar_event_for_action(
                    pool, &action, &start_at, &end_at, target,
                )
                .await?,
            ),
            None => None,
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
    .bind(&action.kind)
    .bind(&action.title)
    .bind(&start_at)
    .bind(&end_at)
    .bind(&action.location)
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
         SET status = 'approved', approved_at = datetime('now'), updated_at = datetime('now')
         WHERE id = ?1 AND status = 'pending'",
    )
    .bind(action_id)
    .execute(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;

    if result.rows_affected() != 1 {
        return Err("Action was not approved.".to_string());
    }

    tx.commit().await.map_err(|error| error.to_string())?;
    load_dashboard_data(pool).await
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

    Ok(DashboardData {
        pending_actions,
        schedule,
        recent_emails,
        provider_emails,
        gmail_sync_statuses,
        gmail_analysis_statuses,
        provider_calendars,
        provider_calendar_events,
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
