use std::path::Path;

use sqlx::{
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
    Row, SqlitePool,
};
use tauri::{AppHandle, Manager};

const MIGRATIONS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS source_emails (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        sender TEXT NOT NULL,
        subject TEXT NOT NULL,
        body TEXT NOT NULL,
        received_at TEXT,
        source_excerpt TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
    );",
    "CREATE TABLE IF NOT EXISTS pending_actions (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        email_id INTEGER REFERENCES source_emails(id) ON DELETE CASCADE,
        provider_email_id INTEGER REFERENCES provider_emails(id) ON DELETE CASCADE,
        kind TEXT NOT NULL CHECK (kind IN ('event', 'task')),
        title TEXT NOT NULL,
        summary TEXT NOT NULL,
        start_at TEXT,
        end_at TEXT,
        deadline_at TEXT,
        location TEXT,
        source_excerpt TEXT NOT NULL,
        status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'declined')),
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT,
        approved_at TEXT,
        declined_at TEXT,
        CHECK (
            (email_id IS NOT NULL AND provider_email_id IS NULL)
            OR (email_id IS NULL AND provider_email_id IS NOT NULL)
        )
    );",
    "CREATE TABLE IF NOT EXISTS schedule_items (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        action_id INTEGER NOT NULL UNIQUE REFERENCES pending_actions(id) ON DELETE CASCADE,
        kind TEXT NOT NULL CHECK (kind IN ('event', 'task')),
        title TEXT NOT NULL,
        start_at TEXT NOT NULL,
        end_at TEXT NOT NULL,
        location TEXT,
        source_excerpt TEXT NOT NULL,
        created_at TEXT NOT NULL DEFAULT (datetime('now'))
    );",
    "CREATE INDEX IF NOT EXISTS idx_pending_actions_status_created
        ON pending_actions(status, created_at);",
    "CREATE INDEX IF NOT EXISTS idx_schedule_items_start
        ON schedule_items(start_at);",
    "CREATE TABLE IF NOT EXISTS accounts (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        provider TEXT NOT NULL CHECK (provider IN ('google')),
        provider_account_id TEXT NOT NULL,
        email TEXT NOT NULL,
        display_name TEXT,
        scopes TEXT NOT NULL,
        connected_at TEXT NOT NULL DEFAULT (datetime('now')),
        token_expires_at TEXT,
        keychain_account TEXT NOT NULL,
        UNIQUE(provider, provider_account_id)
    );",
    "CREATE INDEX IF NOT EXISTS idx_accounts_provider
        ON accounts(provider);",
    "CREATE TABLE IF NOT EXISTS provider_emails (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        provider TEXT NOT NULL CHECK (provider IN ('google')),
        provider_message_id TEXT NOT NULL,
        provider_thread_id TEXT NOT NULL,
        sender TEXT NOT NULL,
        recipient_to TEXT NOT NULL DEFAULT '',
        recipient_cc TEXT NOT NULL DEFAULT '',
        subject TEXT NOT NULL,
        message_id TEXT,
        label_ids TEXT NOT NULL DEFAULT '[]',
        snippet TEXT NOT NULL,
        received_at TEXT NOT NULL,
        internal_date TEXT,
        size_estimate INTEGER,
        plain_text_body TEXT NOT NULL DEFAULT '',
        html_body TEXT,
        attachment_metadata_json TEXT NOT NULL DEFAULT '[]',
        history_id TEXT,
        synced_at TEXT NOT NULL,
        UNIQUE(provider, account_id, provider_message_id)
    );",
    "CREATE INDEX IF NOT EXISTS idx_provider_emails_account_received
        ON provider_emails(account_id, received_at);",
    "CREATE TABLE IF NOT EXISTS provider_email_sync_state (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        provider TEXT NOT NULL CHECK (provider IN ('google')),
        scope TEXT NOT NULL CHECK (scope IN ('inbox', 'all_email')),
        current_history_id TEXT,
        last_successful_sync_at TEXT,
        last_attempted_sync_at TEXT,
        last_error TEXT,
        last_sync_mode TEXT CHECK (last_sync_mode IS NULL OR last_sync_mode IN ('manual', 'background')),
        background_enabled INTEGER NOT NULL DEFAULT 1,
        UNIQUE(provider, account_id, scope)
    );",
    "CREATE INDEX IF NOT EXISTS idx_provider_email_sync_state_account
        ON provider_email_sync_state(account_id);",
    "CREATE TABLE IF NOT EXISTS provider_email_analysis (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        provider_email_id INTEGER NOT NULL UNIQUE REFERENCES provider_emails(id) ON DELETE CASCADE,
        status TEXT NOT NULL CHECK (status IN ('unprocessed', 'analyzed', 'skipped', 'failed')),
        model TEXT NOT NULL,
        decision TEXT,
        classification TEXT,
        reason TEXT,
        confidence REAL,
        input_tokens INTEGER,
        output_tokens INTEGER,
        total_tokens INTEGER,
        actions_created INTEGER NOT NULL DEFAULT 0,
        validation_notes TEXT,
        last_error TEXT,
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now')),
        analyzed_at TEXT
    );",
    "CREATE INDEX IF NOT EXISTS idx_provider_email_analysis_status
        ON provider_email_analysis(status, updated_at);",
    "CREATE TABLE IF NOT EXISTS provider_calendars (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        provider TEXT NOT NULL CHECK (provider IN ('google')),
        provider_calendar_id TEXT NOT NULL,
        summary TEXT NOT NULL,
        time_zone TEXT,
        access_role TEXT NOT NULL,
        primary_calendar INTEGER NOT NULL DEFAULT 0,
        synced_at TEXT NOT NULL,
        UNIQUE(provider, account_id, provider_calendar_id)
    );",
    "CREATE INDEX IF NOT EXISTS idx_provider_calendars_account
        ON provider_calendars(account_id);",
    "CREATE TABLE IF NOT EXISTS provider_calendar_events (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        provider TEXT NOT NULL CHECK (provider IN ('google')),
        provider_calendar_id TEXT NOT NULL,
        provider_event_id TEXT NOT NULL,
        status TEXT NOT NULL,
        transparency TEXT,
        summary TEXT NOT NULL,
        location TEXT,
        start_at TEXT NOT NULL,
        end_at TEXT NOT NULL,
        all_day INTEGER NOT NULL DEFAULT 0,
        time_zone TEXT,
        updated_at TEXT,
        synced_at TEXT NOT NULL,
        UNIQUE(provider, account_id, provider_calendar_id, provider_event_id)
    );",
    "CREATE INDEX IF NOT EXISTS idx_provider_calendar_events_account_start
        ON provider_calendar_events(account_id, start_at);",
    "CREATE INDEX IF NOT EXISTS idx_provider_calendar_events_calendar_start
        ON provider_calendar_events(account_id, provider_calendar_id, start_at);",
    "CREATE TABLE IF NOT EXISTS provider_write_operations (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        action_id INTEGER NOT NULL REFERENCES pending_actions(id) ON DELETE CASCADE,
        provider TEXT NOT NULL CHECK (provider IN ('google')),
        provider_account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        provider_calendar_id TEXT NOT NULL,
        operation_type TEXT NOT NULL CHECK (operation_type IN ('create_event')),
        status TEXT NOT NULL CHECK (status IN ('pending', 'succeeded', 'failed')),
        provider_event_id TEXT,
        provider_event_link TEXT,
        error_message TEXT,
        created_at TEXT NOT NULL DEFAULT (datetime('now')),
        updated_at TEXT NOT NULL DEFAULT (datetime('now'))
    );",
    "CREATE INDEX IF NOT EXISTS idx_provider_write_operations_action
        ON provider_write_operations(action_id, created_at);",
    "CREATE INDEX IF NOT EXISTS idx_provider_write_operations_status
        ON provider_write_operations(status, updated_at);",
];

pub async fn connect(app: &AppHandle) -> Result<SqlitePool, String> {
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    let db_path = data_dir.join("kairos.db");

    connect_path(&db_path).await
}

pub async fn connect_path(db_path: &Path) -> Result<SqlitePool, String> {
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            format!(
                "Failed to create SQLite database directory {}: {error}",
                parent.display()
            )
        })?;
    }

    let options = SqliteConnectOptions::new()
        .filename(db_path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await
        .map_err(|error| {
            format!(
                "Failed to open SQLite database at {}: {error}",
                db_path.display()
            )
        })?;

    run_migrations(&pool).await?;

    Ok(pool)
}

pub async fn run_migrations(pool: &SqlitePool) -> Result<(), String> {
    for migration in MIGRATIONS {
        sqlx::query(migration)
            .execute(pool)
            .await
            .map_err(|error| error.to_string())?;
    }

    ensure_pending_action_provider_origin(pool).await?;
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_pending_actions_status_created
         ON pending_actions(status, created_at);",
    )
    .execute(pool)
    .await
    .map_err(|error| error.to_string())?;
    ensure_provider_email_columns(pool).await?;
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_provider_emails_message_id
         ON provider_emails(provider, message_id);",
    )
    .execute(pool)
    .await
    .map_err(|error| error.to_string())?;
    ensure_provider_email_analysis_columns(pool).await?;
    ensure_schedule_item_provider_columns(pool).await?;
    ensure_provider_write_operations_table(pool).await?;

    Ok(())
}

async fn ensure_pending_action_provider_origin(pool: &SqlitePool) -> Result<(), String> {
    let rows = sqlx::query("PRAGMA table_info(pending_actions)")
        .fetch_all(pool)
        .await
        .map_err(|error| error.to_string())?;
    let provider_email_column_exists = rows.iter().any(|row| {
        row.try_get::<String, _>("name")
            .map(|name| name == "provider_email_id")
            .unwrap_or(false)
    });
    let email_id_is_required = rows
        .iter()
        .find_map(|row| match row.try_get::<String, _>("name") {
            Ok(name) if name == "email_id" => row.try_get::<i64, _>("notnull").ok(),
            _ => None,
        })
        .unwrap_or(0)
        != 0;

    if provider_email_column_exists && !email_id_is_required {
        return Ok(());
    }

    let mut connection = pool.acquire().await.map_err(|error| error.to_string())?;

    sqlx::query("PRAGMA foreign_keys = OFF")
        .execute(&mut *connection)
        .await
        .map_err(|error| error.to_string())?;
    let migration_result = async {
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS pending_actions_new (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                email_id INTEGER REFERENCES source_emails(id) ON DELETE CASCADE,
                provider_email_id INTEGER REFERENCES provider_emails(id) ON DELETE CASCADE,
                kind TEXT NOT NULL CHECK (kind IN ('event', 'task')),
                title TEXT NOT NULL,
                summary TEXT NOT NULL,
                start_at TEXT,
                end_at TEXT,
                deadline_at TEXT,
                location TEXT,
                source_excerpt TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'declined')),
                created_at TEXT NOT NULL DEFAULT (datetime('now')),
                updated_at TEXT,
                approved_at TEXT,
                declined_at TEXT,
                CHECK (
                    (email_id IS NOT NULL AND provider_email_id IS NULL)
                    OR (email_id IS NULL AND provider_email_id IS NOT NULL)
                )
            );",
        )
        .execute(&mut *connection)
        .await
        .map_err(|error| error.to_string())?;
        sqlx::query(
            "INSERT INTO pending_actions_new (
                id, email_id, provider_email_id, kind, title, summary,
                start_at, end_at, deadline_at, location, source_excerpt,
                status, created_at, updated_at, approved_at, declined_at
            )
            SELECT
                id, email_id, NULL, kind, title, summary,
                start_at, end_at, deadline_at, location, source_excerpt,
                status, created_at, updated_at, approved_at, declined_at
            FROM pending_actions;",
        )
        .execute(&mut *connection)
        .await
        .map_err(|error| error.to_string())?;
        sqlx::query("DROP TABLE pending_actions")
            .execute(&mut *connection)
            .await
            .map_err(|error| error.to_string())?;
        sqlx::query("ALTER TABLE pending_actions_new RENAME TO pending_actions")
            .execute(&mut *connection)
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
    .await;

    sqlx::query("PRAGMA foreign_keys = ON")
        .execute(&mut *connection)
        .await
        .map_err(|error| error.to_string())?;

    migration_result
}

async fn ensure_provider_email_columns(pool: &SqlitePool) -> Result<(), String> {
    ensure_column(
        pool,
        "provider_emails",
        "message_id",
        "ALTER TABLE provider_emails ADD COLUMN message_id TEXT",
    )
    .await?;
    ensure_column(
        pool,
        "provider_emails",
        "recipient_to",
        "ALTER TABLE provider_emails ADD COLUMN recipient_to TEXT NOT NULL DEFAULT ''",
    )
    .await?;
    ensure_column(
        pool,
        "provider_emails",
        "recipient_cc",
        "ALTER TABLE provider_emails ADD COLUMN recipient_cc TEXT NOT NULL DEFAULT ''",
    )
    .await?;
    ensure_column(
        pool,
        "provider_emails",
        "label_ids",
        "ALTER TABLE provider_emails ADD COLUMN label_ids TEXT NOT NULL DEFAULT '[]'",
    )
    .await?;
    ensure_column(
        pool,
        "provider_emails",
        "internal_date",
        "ALTER TABLE provider_emails ADD COLUMN internal_date TEXT",
    )
    .await?;
    ensure_column(
        pool,
        "provider_emails",
        "size_estimate",
        "ALTER TABLE provider_emails ADD COLUMN size_estimate INTEGER",
    )
    .await?;
    ensure_column(
        pool,
        "provider_emails",
        "plain_text_body",
        "ALTER TABLE provider_emails ADD COLUMN plain_text_body TEXT NOT NULL DEFAULT ''",
    )
    .await?;
    ensure_column(
        pool,
        "provider_emails",
        "html_body",
        "ALTER TABLE provider_emails ADD COLUMN html_body TEXT",
    )
    .await?;
    ensure_column(
        pool,
        "provider_emails",
        "attachment_metadata_json",
        "ALTER TABLE provider_emails ADD COLUMN attachment_metadata_json TEXT NOT NULL DEFAULT '[]'",
    )
    .await?;
    ensure_column(
        pool,
        "provider_emails",
        "history_id",
        "ALTER TABLE provider_emails ADD COLUMN history_id TEXT",
    )
    .await
}

async fn ensure_provider_email_analysis_columns(pool: &SqlitePool) -> Result<(), String> {
    ensure_column(
        pool,
        "provider_email_analysis",
        "decision",
        "ALTER TABLE provider_email_analysis ADD COLUMN decision TEXT",
    )
    .await?;
    ensure_column(
        pool,
        "provider_email_analysis",
        "reason",
        "ALTER TABLE provider_email_analysis ADD COLUMN reason TEXT",
    )
    .await?;
    ensure_column(
        pool,
        "provider_email_analysis",
        "validation_notes",
        "ALTER TABLE provider_email_analysis ADD COLUMN validation_notes TEXT",
    )
    .await
}

async fn ensure_schedule_item_provider_columns(pool: &SqlitePool) -> Result<(), String> {
    ensure_column(
        pool,
        "schedule_items",
        "provider",
        "ALTER TABLE schedule_items ADD COLUMN provider TEXT CHECK (provider IS NULL OR provider IN ('google'))",
    )
    .await?;
    ensure_column(
        pool,
        "schedule_items",
        "provider_account_id",
        "ALTER TABLE schedule_items ADD COLUMN provider_account_id INTEGER",
    )
    .await?;
    ensure_column(
        pool,
        "schedule_items",
        "provider_calendar_id",
        "ALTER TABLE schedule_items ADD COLUMN provider_calendar_id TEXT",
    )
    .await?;
    ensure_column(
        pool,
        "schedule_items",
        "provider_event_id",
        "ALTER TABLE schedule_items ADD COLUMN provider_event_id TEXT",
    )
    .await?;
    ensure_column(
        pool,
        "schedule_items",
        "provider_event_link",
        "ALTER TABLE schedule_items ADD COLUMN provider_event_link TEXT",
    )
    .await
}

async fn ensure_provider_write_operations_table(pool: &SqlitePool) -> Result<(), String> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS provider_write_operations (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            action_id INTEGER NOT NULL REFERENCES pending_actions(id) ON DELETE CASCADE,
            provider TEXT NOT NULL CHECK (provider IN ('google')),
            provider_account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
            provider_calendar_id TEXT NOT NULL,
            operation_type TEXT NOT NULL CHECK (operation_type IN ('create_event')),
            status TEXT NOT NULL CHECK (status IN ('pending', 'succeeded', 'failed')),
            provider_event_id TEXT,
            provider_event_link TEXT,
            error_message TEXT,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            updated_at TEXT NOT NULL DEFAULT (datetime('now'))
        );",
    )
    .execute(pool)
    .await
    .map_err(|error| error.to_string())?;
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_provider_write_operations_action
         ON provider_write_operations(action_id, created_at);",
    )
    .execute(pool)
    .await
    .map_err(|error| error.to_string())?;
    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_provider_write_operations_status
         ON provider_write_operations(status, updated_at);",
    )
    .execute(pool)
    .await
    .map_err(|error| error.to_string())?;

    Ok(())
}

async fn ensure_column(
    pool: &SqlitePool,
    table_name: &str,
    column_name: &str,
    alter_sql: &str,
) -> Result<(), String> {
    let rows = sqlx::query(&format!("PRAGMA table_info({table_name})"))
        .fetch_all(pool)
        .await
        .map_err(|error| error.to_string())?;
    let exists = rows.iter().any(|row| {
        row.try_get::<String, _>("name")
            .map(|name| name == column_name)
            .unwrap_or(false)
    });

    if !exists {
        sqlx::query(alter_sql)
            .execute(pool)
            .await
            .map_err(|error| error.to_string())?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use sqlx::sqlite::SqlitePoolOptions;

    use super::*;

    #[tokio::test]
    async fn migrations_create_mvp_tables() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();

        run_migrations(&pool).await.unwrap();

        let row: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'")
            .fetch_one(&pool)
            .await
            .unwrap();

        assert!(row.0 >= 5);
    }

    #[tokio::test]
    async fn migrations_create_provider_emails_table() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();

        run_migrations(&pool).await.unwrap();

        let row: (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'provider_emails'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();

        assert_eq!(1, row.0);
    }

    #[tokio::test]
    async fn migrations_create_gmail_sync_state_and_extended_email_storage() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();

        run_migrations(&pool).await.unwrap();

        let sync_state: (i64,) = sqlx::query_as(
            "SELECT COUNT(*)
             FROM sqlite_master
             WHERE type = 'table' AND name = 'provider_email_sync_state'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        let provider_email_columns = sqlx::query("PRAGMA table_info(provider_emails)")
            .fetch_all(&pool)
            .await
            .unwrap()
            .into_iter()
            .filter_map(|row| row.try_get::<String, _>("name").ok())
            .collect::<Vec<_>>();

        assert_eq!(1, sync_state.0);
        assert!(provider_email_columns.contains(&"message_id".to_string()));
        assert!(provider_email_columns.contains(&"recipient_to".to_string()));
        assert!(provider_email_columns.contains(&"plain_text_body".to_string()));
        assert!(provider_email_columns.contains(&"attachment_metadata_json".to_string()));
        assert!(provider_email_columns.contains(&"history_id".to_string()));
    }

    #[tokio::test]
    async fn migrations_create_provider_email_analysis_and_provider_action_origin() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();

        run_migrations(&pool).await.unwrap();

        let analysis_table: (i64,) = sqlx::query_as(
            "SELECT COUNT(*)
             FROM sqlite_master
             WHERE type = 'table' AND name = 'provider_email_analysis'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        let pending_action_columns = sqlx::query("PRAGMA table_info(pending_actions)")
            .fetch_all(&pool)
            .await
            .unwrap();
        let provider_email_column_exists = pending_action_columns.iter().any(|row| {
            row.try_get::<String, _>("name")
                .map(|name| name == "provider_email_id")
                .unwrap_or(false)
        });
        let email_id_notnull = pending_action_columns
            .iter()
            .find_map(|row| match row.try_get::<String, _>("name") {
                Ok(name) if name == "email_id" => row.try_get::<i64, _>("notnull").ok(),
                _ => None,
            })
            .unwrap_or(1);

        assert_eq!(1, analysis_table.0);
        assert!(provider_email_column_exists);
        assert_eq!(0, email_id_notnull);

        let analysis_columns = sqlx::query("PRAGMA table_info(provider_email_analysis)")
            .fetch_all(&pool)
            .await
            .unwrap()
            .into_iter()
            .filter_map(|row| row.try_get::<String, _>("name").ok())
            .collect::<Vec<_>>();
        assert!(analysis_columns.contains(&"decision".to_string()));
        assert!(analysis_columns.contains(&"reason".to_string()));
        assert!(analysis_columns.contains(&"validation_notes".to_string()));
    }

    #[tokio::test]
    async fn migrations_upgrade_legacy_pending_actions_without_provider_origin() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();

        sqlx::query(
            "CREATE TABLE source_emails (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                sender TEXT NOT NULL,
                subject TEXT NOT NULL,
                body TEXT NOT NULL,
                received_at TEXT,
                source_excerpt TEXT NOT NULL,
                created_at TEXT NOT NULL DEFAULT (datetime('now'))
            );",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TABLE pending_actions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                email_id INTEGER NOT NULL REFERENCES source_emails(id) ON DELETE CASCADE,
                kind TEXT NOT NULL CHECK (kind IN ('event', 'task')),
                title TEXT NOT NULL,
                summary TEXT NOT NULL,
                start_at TEXT,
                end_at TEXT,
                deadline_at TEXT,
                location TEXT,
                source_excerpt TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'approved', 'declined')),
                created_at TEXT NOT NULL DEFAULT (datetime('now')),
                updated_at TEXT,
                approved_at TEXT,
                declined_at TEXT
            );",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO source_emails (sender, subject, body, source_excerpt)
             VALUES ('alex@example.com', 'Coffee', 'Coffee tomorrow?', 'Coffee tomorrow?')",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO pending_actions (email_id, kind, title, summary, source_excerpt)
             VALUES (1, 'event', 'Coffee', 'Detected meeting.', 'Coffee tomorrow?')",
        )
        .execute(&pool)
        .await
        .unwrap();

        run_migrations(&pool).await.unwrap();

        let row: (i64, Option<i64>, String) = sqlx::query_as(
            "SELECT email_id, provider_email_id, title
             FROM pending_actions
             WHERE id = 1",
        )
        .fetch_one(&pool)
        .await
        .unwrap();

        assert_eq!(1, row.0);
        assert_eq!(None, row.1);
        assert_eq!("Coffee", row.2);
    }

    #[tokio::test]
    async fn migrations_create_calendar_tables_and_schedule_provider_columns() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();

        run_migrations(&pool).await.unwrap();

        let calendar_tables: (i64,) = sqlx::query_as(
            "SELECT COUNT(*)
             FROM sqlite_master
             WHERE type = 'table'
                AND name IN ('provider_calendars', 'provider_calendar_events')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        let provider_columns = sqlx::query("PRAGMA table_info(schedule_items)")
            .fetch_all(&pool)
            .await
            .unwrap()
            .into_iter()
            .filter_map(|row| row.try_get::<String, _>("name").ok())
            .collect::<Vec<_>>();

        assert_eq!(2, calendar_tables.0);
        assert!(provider_columns.contains(&"provider".to_string()));
        assert!(provider_columns.contains(&"provider_account_id".to_string()));
        assert!(provider_columns.contains(&"provider_calendar_id".to_string()));
        assert!(provider_columns.contains(&"provider_event_id".to_string()));
    }

    #[tokio::test]
    async fn migrations_create_provider_write_operations_table() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();

        run_migrations(&pool).await.unwrap();

        let write_operation_table: (i64,) = sqlx::query_as(
            "SELECT COUNT(*)
             FROM sqlite_master
             WHERE type = 'table' AND name = 'provider_write_operations'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        let columns = sqlx::query("PRAGMA table_info(provider_write_operations)")
            .fetch_all(&pool)
            .await
            .unwrap()
            .into_iter()
            .filter_map(|row| row.try_get::<String, _>("name").ok())
            .collect::<Vec<_>>();

        assert_eq!(1, write_operation_table.0);
        assert!(columns.contains(&"provider_account_id".to_string()));
        assert!(columns.contains(&"provider_calendar_id".to_string()));
        assert!(columns.contains(&"provider_event_id".to_string()));
        assert!(columns.contains(&"error_message".to_string()));
    }
}
