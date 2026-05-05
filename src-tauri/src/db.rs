use sqlx::{
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
    SqlitePool,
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
        subject TEXT NOT NULL,
        snippet TEXT NOT NULL,
        received_at TEXT NOT NULL,
        synced_at TEXT NOT NULL,
        UNIQUE(provider, account_id, provider_message_id)
    );",
    "CREATE INDEX IF NOT EXISTS idx_provider_emails_account_received
        ON provider_emails(account_id, received_at);",
];

pub async fn connect(app: &AppHandle) -> Result<SqlitePool, String> {
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    std::fs::create_dir_all(&data_dir).map_err(|error| error.to_string())?;
    let db_path = data_dir.join("kairos.db");

    let options = SqliteConnectOptions::new()
        .filename(db_path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await
        .map_err(|error| error.to_string())?;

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
}
