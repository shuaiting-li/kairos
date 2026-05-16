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
pub struct ProviderEmailSummary {
    pub id: i64,
    pub account_id: i64,
    pub provider: String,
    pub provider_message_id: String,
    pub provider_thread_id: String,
    pub sender: String,
    pub subject: String,
    pub snippet: String,
    pub received_at: String,
    pub synced_at: String,
}

#[derive(Debug, Clone, Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct PendingAction {
    pub id: i64,
    pub email_id: Option<i64>,
    pub provider_email_id: Option<i64>,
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
    pub provider: Option<String>,
    pub provider_account_id: Option<i64>,
    pub provider_calendar_id: Option<String>,
    pub provider_event_id: Option<String>,
    pub provider_event_link: Option<String>,
}

#[derive(Debug, Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ProviderCalendarSummary {
    pub id: i64,
    pub account_id: i64,
    pub provider: String,
    pub provider_calendar_id: String,
    pub summary: String,
    pub time_zone: Option<String>,
    pub access_role: String,
    pub primary_calendar: bool,
    pub synced_at: String,
}

#[derive(Debug, Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ProviderCalendarEventSummary {
    pub id: i64,
    pub account_id: i64,
    pub provider: String,
    pub provider_calendar_id: String,
    pub provider_event_id: String,
    pub status: String,
    pub transparency: Option<String>,
    pub summary: String,
    pub location: Option<String>,
    pub start_at: String,
    pub end_at: String,
    pub all_day: bool,
    pub time_zone: Option<String>,
    pub updated_at: Option<String>,
    pub synced_at: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApproveActionInput {
    pub action_id: i64,
    pub title: String,
    pub kind: String,
    pub start_at: Option<String>,
    pub end_at: Option<String>,
    pub deadline_at: Option<String>,
    pub location: Option<String>,
    pub summary: Option<String>,
    pub calendar_target: Option<CalendarTarget>,
    pub allow_conflicts: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApproveActionOutput {
    pub status: String,
    pub dashboard: DashboardData,
    pub conflicts: Vec<CalendarConflict>,
    pub message: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardData {
    pub pending_actions: Vec<PendingAction>,
    pub schedule: Vec<ScheduleItem>,
    pub recent_emails: Vec<SourceEmailSummary>,
    pub provider_emails: Vec<ProviderEmailSummary>,
    pub gmail_sync_statuses: Vec<GmailSyncStatusSummary>,
    pub gmail_analysis_statuses: Vec<GmailAnalysisStatusSummary>,
    pub provider_calendars: Vec<ProviderCalendarSummary>,
    pub provider_calendar_events: Vec<ProviderCalendarEventSummary>,
    pub provider_write_operations: Vec<ProviderWriteOperationSummary>,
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

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum GmailSyncScope {
    #[default]
    Inbox,
    AllEmail,
}

impl GmailSyncScope {
    pub fn as_db_value(self) -> &'static str {
        match self {
            Self::Inbox => "inbox",
            Self::AllEmail => "all_email",
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum GmailSyncMode {
    Manual,
    Background,
}

impl GmailSyncMode {
    pub fn as_db_value(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Background => "background",
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum GmailSyncCursorStatus {
    Initialized,
    Incremental,
    Reset,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GmailSyncResult {
    pub account_id: i64,
    pub scope: GmailSyncScope,
    pub sync_mode: GmailSyncMode,
    pub cursor_status: GmailSyncCursorStatus,
    pub messages_fetched: usize,
    pub messages_inserted: usize,
    pub messages_updated: usize,
    pub messages_skipped_duplicates: usize,
    pub messages_stored: usize,
    pub synced_at: String,
}

#[derive(Debug, Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct GmailSyncStatusSummary {
    pub account_id: i64,
    pub provider: String,
    pub scope: String,
    pub current_history_id: Option<String>,
    pub last_successful_sync_at: Option<String>,
    pub last_attempted_sync_at: Option<String>,
    pub last_error: Option<String>,
    pub last_sync_mode: Option<String>,
    pub background_enabled: bool,
}

#[derive(Debug, Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct GmailAnalysisStatusSummary {
    pub account_id: i64,
    pub unprocessed_count: i64,
    pub analyzed_count: i64,
    pub skipped_count: i64,
    pub failed_count: i64,
    pub last_analyzed_at: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GmailAnalysisResult {
    pub account_id: i64,
    pub model: String,
    pub emails_considered: usize,
    pub analyzed: usize,
    pub skipped: usize,
    pub failed: usize,
    pub actions_created: usize,
    pub analyzed_at: String,
    pub stopped_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GmailAnalysisProgressEvent {
    pub run_id: String,
    pub account_id: i64,
    pub provider_email_id: Option<i64>,
    pub sender: Option<String>,
    pub subject: Option<String>,
    pub received_at: Option<String>,
    pub status: GmailAnalysisProgressStatus,
    pub decision: Option<String>,
    pub category: Option<String>,
    pub reason: Option<String>,
    pub confidence: Option<f64>,
    pub action_summaries: Vec<GmailAnalysisActionSummary>,
    pub actions_created: usize,
    pub error: Option<String>,
    pub totals: GmailAnalysisRunningTotals,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GmailAnalysisProgressStatus {
    Analyzed,
    Skipped,
    Failed,
    Stopped,
    Completed,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GmailAnalysisActionSummary {
    pub kind: String,
    pub title: String,
    pub start_at: Option<String>,
    pub end_at: Option<String>,
    pub deadline_at: Option<String>,
    pub location: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GmailAnalysisRunningTotals {
    pub emails_considered: usize,
    pub analyzed: usize,
    pub skipped: usize,
    pub failed: usize,
    pub actions_created: usize,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarTarget {
    pub account_id: i64,
    pub provider_calendar_id: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarSyncResult {
    pub account_id: i64,
    pub calendars_synced: usize,
    pub calendars_read: usize,
    pub events_stored: usize,
    pub time_min: String,
    pub time_max: String,
    pub synced_at: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarConflict {
    pub id: i64,
    pub account_id: i64,
    pub provider_calendar_id: String,
    pub calendar_summary: String,
    pub event_summary: String,
    pub start_at: String,
    pub end_at: String,
    pub all_day: bool,
}

#[derive(Debug, Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ProviderWriteOperationSummary {
    pub id: i64,
    pub action_id: i64,
    pub provider: String,
    pub provider_account_id: i64,
    pub provider_calendar_id: String,
    pub operation_type: String,
    pub status: String,
    pub provider_event_id: Option<String>,
    pub provider_event_link: Option<String>,
    pub error_message: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}
