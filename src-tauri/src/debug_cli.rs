use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand, ValueEnum};
use serde::Serialize;
use sqlx::SqlitePool;

use crate::{
    ai, calendar, commands, db, email,
    models::{
        AccountSummary, ApproveActionInput, CalendarConflict, CalendarTarget, DashboardData,
        GmailAnalysisResult, GmailAnalysisStatusSummary, GmailSyncResult, GmailSyncScope,
        GmailSyncStatusSummary, PendingAction, ProviderCalendarEventSummary,
        ProviderCalendarSummary, ProviderEmailSummary,
    },
    oauth,
};

const DB_PATH_ENV: &str = "KAIROS_DB_PATH";
const APP_IDENTIFIER: &str = "com.shuaiting.kairos";
const DB_FILE_NAME: &str = "kairos.db";

#[derive(Debug, Parser)]
#[command(
    name = "kairos-debug",
    about = "Debug Kairos backend flows without launching the Tauri UI."
)]
pub struct Cli {
    #[arg(long, global = true)]
    db_path: Option<PathBuf>,
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    Db {
        #[command(subcommand)]
        command: DbCommand,
    },
    Accounts {
        #[command(subcommand)]
        command: AccountsCommand,
    },
    Gmail {
        #[command(subcommand)]
        command: GmailCommand,
    },
    Calendar {
        #[command(subcommand)]
        command: CalendarCommand,
    },
    Pending {
        #[command(subcommand)]
        command: PendingCommand,
    },
}

#[derive(Debug, Subcommand)]
enum DbCommand {
    Path,
    Summary,
}

#[derive(Debug, Subcommand)]
enum AccountsCommand {
    List,
    ConnectGoogle,
    CheckToken {
        #[arg(long)]
        account_id: i64,
    },
    Disconnect {
        #[arg(long)]
        account_id: i64,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Debug, Subcommand)]
enum GmailCommand {
    Status,
    Recent {
        #[arg(long)]
        account_id: i64,
        #[arg(long, default_value_t = 5)]
        limit: u32,
    },
    Sync {
        #[arg(long)]
        account_id: i64,
        #[arg(long)]
        scope: DebugGmailScope,
    },
    Analyze {
        #[arg(long)]
        account_id: i64,
        #[arg(long, default_value_t = 5)]
        limit: u32,
    },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum DebugGmailScope {
    Inbox,
    #[value(name = "all-email")]
    AllEmail,
}

impl From<DebugGmailScope> for GmailSyncScope {
    fn from(scope: DebugGmailScope) -> Self {
        match scope {
            DebugGmailScope::Inbox => Self::Inbox,
            DebugGmailScope::AllEmail => Self::AllEmail,
        }
    }
}

#[derive(Debug, Subcommand)]
enum CalendarCommand {
    List {
        #[arg(long)]
        account_id: i64,
    },
    Events {
        #[arg(long)]
        account_id: i64,
        #[arg(long, default_value_t = 10)]
        limit: u32,
    },
    Sync {
        #[arg(long)]
        account_id: i64,
    },
    Conflicts {
        #[arg(long)]
        start: String,
        #[arg(long)]
        end: String,
    },
}

#[derive(Debug, Subcommand)]
enum PendingCommand {
    List,
    Approve {
        #[arg(long)]
        action_id: i64,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        start: Option<String>,
        #[arg(long)]
        end: Option<String>,
        #[arg(long)]
        deadline: Option<String>,
        #[arg(long)]
        location: Option<String>,
        #[arg(long)]
        calendar_target: Option<String>,
        #[arg(long)]
        allow_conflicts: bool,
        #[arg(long)]
        yes: bool,
    },
    Decline {
        #[arg(long)]
        action_id: i64,
        #[arg(long)]
        yes: bool,
    },
}

pub async fn run() -> Result<(), String> {
    let cli = Cli::parse();
    let output = run_cli(cli).await?;
    println!("{output}");

    Ok(())
}

async fn run_cli(cli: Cli) -> Result<String, String> {
    let db_path = resolve_db_path(cli.db_path.clone())?;

    match cli.command {
        Command::Db {
            command: DbCommand::Path,
        } => {
            let output = DbPathOutput::from_path(&db_path);
            render(cli.json, &output, output.db_path.clone())
        }
        command => {
            let pool = db::connect_path(&db_path).await?;
            run_db_command(pool, db_path, cli.json, command).await
        }
    }
}

async fn run_db_command(
    pool: SqlitePool,
    db_path: PathBuf,
    json: bool,
    command: Command,
) -> Result<String, String> {
    match command {
        Command::Db {
            command: DbCommand::Summary,
        } => {
            let summary = db_summary(&pool, &db_path).await?;
            render(json, &summary, human_db_summary(&summary))
        }
        Command::Accounts { command } => run_accounts_command(&pool, json, command).await,
        Command::Gmail { command } => run_gmail_command(&pool, json, command).await,
        Command::Calendar { command } => run_calendar_command(&pool, json, command).await,
        Command::Pending { command } => run_pending_command(&pool, json, command).await,
        Command::Db {
            command: DbCommand::Path,
        } => unreachable!("db path is handled before opening SQLite"),
    }
}

async fn run_accounts_command(
    pool: &SqlitePool,
    json: bool,
    command: AccountsCommand,
) -> Result<String, String> {
    match command {
        AccountsCommand::List => {
            let accounts = oauth::list_accounts(pool).await?;
            render(json, &accounts, human_accounts(&accounts))
        }
        AccountsCommand::ConnectGoogle => {
            let account = oauth::connect_google_account(pool).await?;
            render(
                json,
                &account,
                format!("Connected {} as account {}.", account.email, account.id),
            )
        }
        AccountsCommand::CheckToken { account_id } => {
            oauth::get_valid_google_access_token(pool, account_id).await?;
            let account = account_by_id(pool, account_id).await?;
            let output = TokenCheckOutput {
                account_id: account.id,
                email: account.email,
                scopes: account.scopes,
                token_expires_at: account.token_expires_at,
                token_available: true,
            };
            render(
                json,
                &output,
                format!(
                    "Token available for account {} ({}), expires {}.",
                    output.account_id,
                    output.email,
                    output.token_expires_at.as_deref().unwrap_or("unknown")
                ),
            )
        }
        AccountsCommand::Disconnect { account_id, yes } => {
            require_yes(yes, "disconnect a Google account")?;
            let accounts = oauth::disconnect_google_account(pool, account_id).await?;
            render(
                json,
                &MutationOutput {
                    message: format!("Disconnected account {account_id}."),
                    result: accounts,
                },
                format!("Disconnected account {account_id}."),
            )
        }
    }
}

async fn run_gmail_command(
    pool: &SqlitePool,
    json: bool,
    command: GmailCommand,
) -> Result<String, String> {
    match command {
        GmailCommand::Status => {
            let output = GmailStatusOutput {
                sync_statuses: email::gmail_sync_statuses(pool).await?,
                analysis_statuses: ai::gmail_analysis_statuses(pool).await?,
            };
            render(json, &output, human_gmail_status(&output))
        }
        GmailCommand::Recent { account_id, limit } => {
            let emails =
                recent_provider_emails_for_account(pool, account_id, normalize_limit(limit)?)
                    .await?;
            render(json, &emails, human_provider_emails(&emails))
        }
        GmailCommand::Sync { account_id, scope } => {
            let result = email::sync_gmail_account(pool, account_id, Some(scope.into())).await?;
            render(json, &result, human_gmail_sync_result(&result))
        }
        GmailCommand::Analyze { account_id, limit } => {
            let result = ai::analyze_gmail_account_with_progress(
                pool,
                account_id,
                Some(limit),
                Some("kairos-debug".to_string()),
                |_| Ok(()),
            )
            .await?;
            render(json, &result, human_gmail_analysis_result(&result))
        }
    }
}

async fn run_calendar_command(
    pool: &SqlitePool,
    json: bool,
    command: CalendarCommand,
) -> Result<String, String> {
    match command {
        CalendarCommand::List { account_id } => {
            let calendars = calendar::provider_calendars(pool)
                .await?
                .into_iter()
                .filter(|calendar| calendar.account_id == account_id)
                .collect::<Vec<_>>();
            render(json, &calendars, human_calendars(&calendars))
        }
        CalendarCommand::Events { account_id, limit } => {
            let events =
                calendar_events_for_account(pool, account_id, normalize_limit(limit)?).await?;
            render(json, &events, human_calendar_events(&events))
        }
        CalendarCommand::Sync { account_id } => {
            let result = calendar::sync_google_calendars(pool, account_id).await?;
            render(
                json,
                &result,
                format!(
                    "Synced {} events across {} readable calendars.",
                    result.events_stored, result.calendars_read
                ),
            )
        }
        CalendarCommand::Conflicts { start, end } => {
            let conflicts = calendar::check_calendar_conflicts(pool, &start, &end).await?;
            render(json, &conflicts, human_conflicts(&conflicts))
        }
    }
}

async fn run_pending_command(
    pool: &SqlitePool,
    json: bool,
    command: PendingCommand,
) -> Result<String, String> {
    match command {
        PendingCommand::List => {
            let actions = pending_actions(pool).await?;
            render(json, &actions, human_pending_actions(&actions))
        }
        PendingCommand::Approve {
            action_id,
            title,
            start,
            end,
            deadline,
            location,
            calendar_target,
            allow_conflicts,
            yes,
        } => {
            require_yes(yes, "approve a pending action")?;
            let action = pending_action(pool, action_id).await?;
            let target = calendar_target
                .as_deref()
                .map(parse_calendar_target)
                .transpose()?;
            let input = ApproveActionInput {
                action_id,
                title: title.unwrap_or(action.title),
                kind: action.kind,
                start_at: start.or(action.start_at),
                end_at: end.or(action.end_at),
                deadline_at: deadline.or(action.deadline_at),
                location: location.or(action.location),
                summary: Some(action.summary),
                calendar_target: target,
                allow_conflicts,
            };
            let output = commands::approve_action_in_pool(pool, input).await?;
            let message = output
                .message
                .clone()
                .unwrap_or_else(|| "Approved pending action.".to_string());

            if output.status == "conflict" {
                return render(
                    json,
                    &output,
                    format!(
                        "Approval blocked by calendar conflicts.\n{}",
                        human_conflicts(&output.conflicts)
                    ),
                );
            }

            render_dashboard_mutation(json, &message, output.dashboard)
        }
        PendingCommand::Decline { action_id, yes } => {
            require_yes(yes, "decline a pending action")?;
            let dashboard = commands::decline_action_in_pool(pool, action_id).await?;
            render_dashboard_mutation(json, "Declined pending action.", dashboard)
        }
    }
}

fn resolve_db_path(cli_path: Option<PathBuf>) -> Result<PathBuf, String> {
    resolve_db_path_from(
        cli_path,
        std::env::var_os(DB_PATH_ENV).map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
        std::env::var_os("APPDATA").map(PathBuf::from),
        std::env::var_os("XDG_DATA_HOME").map(PathBuf::from),
    )
}

fn resolve_db_path_from(
    cli_path: Option<PathBuf>,
    env_path: Option<PathBuf>,
    home: Option<PathBuf>,
    local_app_data: Option<PathBuf>,
    app_data: Option<PathBuf>,
    xdg_data_home: Option<PathBuf>,
) -> Result<PathBuf, String> {
    if let Some(path) = cli_path {
        return Ok(path);
    }

    if let Some(path) = env_path.filter(|path| !path.as_os_str().is_empty()) {
        return Ok(path);
    }

    default_db_path(home, local_app_data, app_data, xdg_data_home)
}

#[cfg(target_os = "macos")]
fn default_db_path(
    home: Option<PathBuf>,
    _local_app_data: Option<PathBuf>,
    _app_data: Option<PathBuf>,
    _xdg_data_home: Option<PathBuf>,
) -> Result<PathBuf, String> {
    let home =
        home.ok_or_else(|| "HOME is required to resolve the Kairos app data path.".to_string())?;

    Ok(home
        .join("Library")
        .join("Application Support")
        .join(APP_IDENTIFIER)
        .join(DB_FILE_NAME))
}

#[cfg(target_os = "windows")]
fn default_db_path(
    _home: Option<PathBuf>,
    local_app_data: Option<PathBuf>,
    app_data: Option<PathBuf>,
    _xdg_data_home: Option<PathBuf>,
) -> Result<PathBuf, String> {
    let base = local_app_data.or(app_data).ok_or_else(|| {
        "LOCALAPPDATA or APPDATA is required to resolve the Kairos app data path.".to_string()
    })?;

    Ok(base.join(APP_IDENTIFIER).join(DB_FILE_NAME))
}

#[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
fn default_db_path(
    home: Option<PathBuf>,
    _local_app_data: Option<PathBuf>,
    _app_data: Option<PathBuf>,
    xdg_data_home: Option<PathBuf>,
) -> Result<PathBuf, String> {
    let base = match xdg_data_home {
        Some(path) if !path.as_os_str().is_empty() => path,
        _ => home
            .ok_or_else(|| "HOME is required to resolve the Kairos app data path.".to_string())?
            .join(".local")
            .join("share"),
    };

    Ok(base.join(APP_IDENTIFIER).join(DB_FILE_NAME))
}

async fn db_summary(pool: &SqlitePool, db_path: &Path) -> Result<DbSummary, String> {
    Ok(DbSummary {
        db_path: db_path.display().to_string(),
        accounts: count(pool, "SELECT COUNT(*) FROM accounts").await?,
        source_emails: count(pool, "SELECT COUNT(*) FROM source_emails").await?,
        provider_emails: count(pool, "SELECT COUNT(*) FROM provider_emails").await?,
        pending_actions: count(
            pool,
            "SELECT COUNT(*) FROM pending_actions WHERE status = 'pending'",
        )
        .await?,
        schedule_items: count(pool, "SELECT COUNT(*) FROM schedule_items").await?,
        provider_calendars: count(pool, "SELECT COUNT(*) FROM provider_calendars").await?,
        provider_calendar_events: count(pool, "SELECT COUNT(*) FROM provider_calendar_events")
            .await?,
    })
}

async fn count(pool: &SqlitePool, sql: &str) -> Result<i64, String> {
    sqlx::query_scalar::<_, i64>(sql)
        .fetch_one(pool)
        .await
        .map_err(|error| error.to_string())
}

async fn account_by_id(pool: &SqlitePool, account_id: i64) -> Result<AccountSummary, String> {
    sqlx::query_as::<_, AccountSummary>(
        "SELECT
            id, provider, provider_account_id, email, display_name, scopes,
            connected_at, token_expires_at
         FROM accounts
         WHERE id = ?1",
    )
    .bind(account_id)
    .fetch_one(pool)
    .await
    .map_err(|error| error.to_string())
}

async fn recent_provider_emails_for_account(
    pool: &SqlitePool,
    account_id: i64,
    limit: i64,
) -> Result<Vec<ProviderEmailSummary>, String> {
    sqlx::query_as::<_, ProviderEmailSummary>(
        "SELECT
            id, account_id, provider, provider_message_id, provider_thread_id,
            sender, subject, snippet, received_at, synced_at
         FROM provider_emails
         WHERE account_id = ?1
         ORDER BY received_at DESC, id DESC
         LIMIT ?2",
    )
    .bind(account_id)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())
}

async fn calendar_events_for_account(
    pool: &SqlitePool,
    account_id: i64,
    limit: i64,
) -> Result<Vec<ProviderCalendarEventSummary>, String> {
    sqlx::query_as::<_, ProviderCalendarEventSummary>(
        "SELECT
            id, account_id, provider, provider_calendar_id, provider_event_id,
            status, transparency, summary, location, start_at, end_at, all_day,
            time_zone, updated_at, synced_at
         FROM provider_calendar_events
         WHERE account_id = ?1
         ORDER BY start_at ASC, id ASC
         LIMIT ?2",
    )
    .bind(account_id)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())
}

async fn pending_actions(pool: &SqlitePool) -> Result<Vec<PendingAction>, String> {
    sqlx::query_as::<_, PendingAction>(
        "SELECT
            id, email_id, provider_email_id, kind, title, summary, start_at, end_at, deadline_at,
            location, source_excerpt, status, created_at
         FROM pending_actions
         WHERE status = 'pending'
         ORDER BY created_at DESC, id DESC",
    )
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())
}

async fn pending_action(pool: &SqlitePool, action_id: i64) -> Result<PendingAction, String> {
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

fn normalize_limit(limit: u32) -> Result<i64, String> {
    if limit == 0 {
        return Err("Limit must be greater than 0.".to_string());
    }

    Ok(i64::from(limit.min(100)))
}

fn parse_calendar_target(value: &str) -> Result<CalendarTarget, String> {
    let (account_id, provider_calendar_id) = value
        .split_once("::")
        .ok_or_else(|| "Calendar target must use <account_id>::<calendar_id>.".to_string())?;
    let account_id = account_id
        .parse::<i64>()
        .map_err(|_| "Calendar target account id must be an integer.".to_string())?;
    if provider_calendar_id.trim().is_empty() {
        return Err("Calendar target calendar id is required.".to_string());
    }

    Ok(CalendarTarget {
        account_id,
        provider_calendar_id: provider_calendar_id.to_string(),
    })
}

fn require_yes(yes: bool, action: &str) -> Result<(), String> {
    if yes {
        Ok(())
    } else {
        Err(format!("Refusing to {action} without --yes."))
    }
}

fn render<T: Serialize>(json: bool, value: &T, human: String) -> Result<String, String> {
    if json {
        serde_json::to_string_pretty(value).map_err(|error| error.to_string())
    } else {
        Ok(human)
    }
}

fn render_dashboard_mutation(
    json: bool,
    message: &str,
    dashboard: DashboardData,
) -> Result<String, String> {
    let human = format!(
        "{message}\nPending actions: {}\nSchedule items: {}",
        dashboard.pending_actions.len(),
        dashboard.schedule.len()
    );

    render(
        json,
        &MutationOutput {
            message: message.to_string(),
            result: dashboard,
        },
        human,
    )
}

fn human_db_summary(summary: &DbSummary) -> String {
    format!(
        "DB: {}\naccounts: {}\nsource_emails: {}\nprovider_emails: {}\npending_actions: {}\nschedule_items: {}\nprovider_calendars: {}\nprovider_calendar_events: {}",
        summary.db_path,
        summary.accounts,
        summary.source_emails,
        summary.provider_emails,
        summary.pending_actions,
        summary.schedule_items,
        summary.provider_calendars,
        summary.provider_calendar_events
    )
}

fn human_accounts(accounts: &[AccountSummary]) -> String {
    if accounts.is_empty() {
        return "No accounts.".to_string();
    }

    accounts
        .iter()
        .map(|account| {
            format!(
                "{}: {} {} scopes=[{}] token_expires={}",
                account.id,
                account.provider,
                account.email,
                account.scopes,
                account.token_expires_at.as_deref().unwrap_or("unknown")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn human_gmail_status(status: &GmailStatusOutput) -> String {
    let sync = if status.sync_statuses.is_empty() {
        "No Gmail sync state.".to_string()
    } else {
        status
            .sync_statuses
            .iter()
            .map(|entry| {
                format!(
                    "account={} scope={} last_success={} last_error={}",
                    entry.account_id,
                    entry.scope,
                    entry.last_successful_sync_at.as_deref().unwrap_or("never"),
                    entry.last_error.as_deref().unwrap_or("none")
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let analysis = if status.analysis_statuses.is_empty() {
        "No Gmail analysis state.".to_string()
    } else {
        status
            .analysis_statuses
            .iter()
            .map(|entry| {
                format!(
                    "account={} queued={} analyzed={} skipped={} failed={} last_error={}",
                    entry.account_id,
                    entry.unprocessed_count,
                    entry.analyzed_count,
                    entry.skipped_count,
                    entry.failed_count,
                    entry.last_error.as_deref().unwrap_or("none")
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    format!("Sync:\n{sync}\nAnalysis:\n{analysis}")
}

fn human_provider_emails(emails: &[ProviderEmailSummary]) -> String {
    if emails.is_empty() {
        return "No synced Gmail messages.".to_string();
    }

    emails
        .iter()
        .map(|email| {
            format!(
                "{}: {} from {} at {}",
                email.id, email.subject, email.sender, email.received_at
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn human_gmail_sync_result(result: &GmailSyncResult) -> String {
    format!(
        "Synced account {}: fetched={}, inserted={}, updated={}, duplicates={}, scope={:?}.",
        result.account_id,
        result.messages_fetched,
        result.messages_inserted,
        result.messages_updated,
        result.messages_skipped_duplicates,
        result.scope
    )
}

fn human_gmail_analysis_result(result: &GmailAnalysisResult) -> String {
    format!(
        "Analyzed account {} with {}: considered={}, actions={}, skipped={}, failed={}{}",
        result.account_id,
        result.model,
        result.emails_considered,
        result.actions_created,
        result.skipped,
        result.failed,
        result
            .stopped_reason
            .as_ref()
            .map(|reason| format!("\nStopped: {reason}"))
            .unwrap_or_default()
    )
}

fn human_calendars(calendars: &[ProviderCalendarSummary]) -> String {
    if calendars.is_empty() {
        return "No synced calendars.".to_string();
    }

    calendars
        .iter()
        .map(|calendar| {
            format!(
                "{}: {} role={} primary={}",
                calendar.provider_calendar_id,
                calendar.summary,
                calendar.access_role,
                calendar.primary_calendar
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn human_calendar_events(events: &[ProviderCalendarEventSummary]) -> String {
    if events.is_empty() {
        return "No synced calendar events.".to_string();
    }

    events
        .iter()
        .map(|event| {
            format!(
                "{}: {} {} to {} status={}",
                event.id, event.summary, event.start_at, event.end_at, event.status
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn human_conflicts(conflicts: &[CalendarConflict]) -> String {
    if conflicts.is_empty() {
        return "No conflicts.".to_string();
    }

    conflicts
        .iter()
        .map(|conflict| {
            format!(
                "{} on {}: {} to {}",
                conflict.event_summary,
                conflict.calendar_summary,
                conflict.start_at,
                conflict.end_at
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn human_pending_actions(actions: &[PendingAction]) -> String {
    if actions.is_empty() {
        return "No pending actions.".to_string();
    }

    actions
        .iter()
        .map(|action| {
            format!(
                "{}: [{}] {} start={} deadline={}",
                action.id,
                action.kind,
                action.title,
                action.start_at.as_deref().unwrap_or("none"),
                action.deadline_at.as_deref().unwrap_or("none")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DbPathOutput {
    db_path: String,
}

impl DbPathOutput {
    fn from_path(path: &Path) -> Self {
        Self {
            db_path: path.display().to_string(),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DbSummary {
    db_path: String,
    accounts: i64,
    source_emails: i64,
    provider_emails: i64,
    pending_actions: i64,
    schedule_items: i64,
    provider_calendars: i64,
    provider_calendar_events: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct GmailStatusOutput {
    sync_statuses: Vec<GmailSyncStatusSummary>,
    analysis_statuses: Vec<GmailAnalysisStatusSummary>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TokenCheckOutput {
    account_id: i64,
    email: String,
    scopes: String,
    token_expires_at: Option<String>,
    token_available: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct MutationOutput<T> {
    message: String,
    result: T,
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    #[test]
    fn parses_documented_commands() {
        Cli::try_parse_from([
            "kairos-debug",
            "gmail",
            "sync",
            "--account-id",
            "42",
            "--scope",
            "all-email",
        ])
        .unwrap();
        Cli::try_parse_from([
            "kairos-debug",
            "--json",
            "pending",
            "approve",
            "--action-id",
            "7",
            "--calendar-target",
            "1::primary",
            "--yes",
        ])
        .unwrap();
    }

    #[test]
    fn rejects_missing_required_flags() {
        assert!(
            Cli::try_parse_from(["kairos-debug", "gmail", "sync", "--account-id", "42"]).is_err()
        );
        assert!(Cli::try_parse_from([
            "kairos-debug",
            "calendar",
            "conflicts",
            "--start",
            "2026-01-01T00:00:00Z"
        ])
        .is_err());
    }

    #[test]
    fn db_path_resolution_honors_cli_then_env_then_default() {
        let cli_path = PathBuf::from("/tmp/cli.db");
        let env_path = PathBuf::from("/tmp/env.db");
        let home = PathBuf::from("/Users/alex");

        assert_eq!(
            cli_path,
            resolve_db_path_from(
                Some(cli_path.clone()),
                Some(env_path.clone()),
                Some(home.clone()),
                None,
                None,
                None
            )
            .unwrap()
        );
        assert_eq!(
            env_path,
            resolve_db_path_from(
                None,
                Some(env_path.clone()),
                Some(home.clone()),
                None,
                None,
                None
            )
            .unwrap()
        );
        assert!(
            resolve_db_path_from(None, None, Some(home), None, None, None)
                .unwrap()
                .ends_with(DB_FILE_NAME)
        );
    }

    #[test]
    fn write_commands_fail_without_yes() {
        assert!(require_yes(false, "approve a pending action").is_err());
        assert!(require_yes(true, "approve a pending action").is_ok());
    }

    #[test]
    fn json_output_serializes_stable_objects() {
        let output = render(
            true,
            &DbPathOutput {
                db_path: "/tmp/kairos.db".to_string(),
            },
            String::new(),
        )
        .unwrap();

        assert!(output.contains("dbPath"));
        assert!(output.contains("/tmp/kairos.db"));
    }

    #[test]
    fn token_check_output_does_not_expose_secret_fields() {
        let output = render(
            true,
            &TokenCheckOutput {
                account_id: 1,
                email: "alex@example.com".to_string(),
                scopes: "openid email".to_string(),
                token_expires_at: Some("2026-05-15T12:00:00Z".to_string()),
                token_available: true,
            },
            String::new(),
        )
        .unwrap();

        assert!(!output.contains("access_token"));
        assert!(!output.contains("refresh_token"));
        assert!(!output.contains("keychain"));
        assert!(!output.contains("GEMINI_API_KEY"));
    }
}
