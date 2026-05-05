use serde::{Deserialize, Serialize};
use sqlx::FromRow;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailInput {
    pub sender: String,
    pub subject: String,
    pub body: String,
    pub received_at: Option<String>,
}

impl EmailInput {
    pub fn validate(&self) -> Result<(), String> {
        if self.sender.trim().is_empty() {
            return Err("Sender is required.".to_string());
        }

        if self.subject.trim().is_empty() && self.body.trim().is_empty() {
            return Err("Subject or body is required.".to_string());
        }

        Ok(())
    }

    pub fn normalized_sender(&self) -> String {
        self.sender.trim().to_string()
    }

    pub fn normalized_subject(&self) -> String {
        self.subject.trim().to_string()
    }

    pub fn normalized_body(&self) -> String {
        self.body.trim().to_string()
    }
}

#[derive(Debug, Clone)]
pub struct GeneratedAction {
    pub kind: String,
    pub title: String,
    pub summary: String,
    pub start_at: Option<String>,
    pub end_at: Option<String>,
    pub deadline_at: Option<String>,
    pub location: Option<String>,
    pub source_excerpt: String,
}

#[derive(Debug, Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct SourceEmailSummary {
    pub id: i64,
    pub sender: String,
    pub subject: String,
    pub source_excerpt: String,
    pub created_at: String,
}

#[derive(Debug, Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct PendingAction {
    pub id: i64,
    pub email_id: i64,
    pub kind: String,
    pub title: String,
    pub summary: String,
    pub start_at: Option<String>,
    pub end_at: Option<String>,
    pub deadline_at: Option<String>,
    pub location: Option<String>,
    pub source_excerpt: String,
    pub status: String,
    pub created_at: String,
}

#[derive(Debug, Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleItem {
    pub id: i64,
    pub action_id: i64,
    pub kind: String,
    pub title: String,
    pub start_at: String,
    pub end_at: String,
    pub location: Option<String>,
    pub source_excerpt: String,
    pub created_at: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardData {
    pub pending_actions: Vec<PendingAction>,
    pub schedule: Vec<ScheduleItem>,
    pub recent_emails: Vec<SourceEmailSummary>,
}

#[derive(Debug, Clone, Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct AccountSummary {
    pub id: i64,
    pub provider: String,
    pub provider_account_id: String,
    pub email: String,
    pub display_name: Option<String>,
    pub scopes: String,
    pub connected_at: String,
    pub token_expires_at: Option<String>,
}
