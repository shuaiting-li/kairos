use std::time::Duration;

use sqlx::SqlitePool;
use tokio::time::{self, MissedTickBehavior};

use crate::email;

const GMAIL_BACKGROUND_SYNC_INTERVAL: Duration = Duration::from_secs(120);

pub fn init(pool: SqlitePool) {
    tauri::async_runtime::spawn(async move {
        let mut interval = time::interval(GMAIL_BACKGROUND_SYNC_INTERVAL);

        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);

        loop {
            interval.tick().await;

            if let Err(error) = email::sync_background_gmail_accounts(&pool).await {
                eprintln!("Gmail background sync failed: {error}");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gmail_background_sync_interval_is_two_minutes() {
        assert_eq!(Duration::from_secs(120), GMAIL_BACKGROUND_SYNC_INTERVAL);
    }
}
