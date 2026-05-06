use chrono::{DateTime, Duration, NaiveDate, SecondsFormat, Utc};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqlitePool};
use url::Url;

use crate::{
    models::{
        CalendarConflict, CalendarSyncResult, CalendarTarget, PendingAction,
        ProviderCalendarEventSummary, ProviderCalendarSummary,
    },
    oauth,
};

const GOOGLE_CALENDAR_LIST_URL: &str =
    "https://www.googleapis.com/calendar/v3/users/me/calendarList";
const GOOGLE_CALENDAR_API_BASE_URL: &str = "https://www.googleapis.com/calendar/v3";
const CALENDAR_SYNC_PAST_DAYS: i64 = 7;
const CALENDAR_SYNC_FUTURE_DAYS: i64 = 30;

pub fn init() {}

pub async fn sync_google_calendars(
    pool: &SqlitePool,
    account_id: i64,
) -> Result<CalendarSyncResult, String> {
    ensure_google_scope(pool, account_id, oauth::GOOGLE_CALENDAR_LIST_SCOPE).await?;

    let access_token = oauth::get_valid_google_access_token(pool, account_id).await?;
    let http_client = Client::new();

    sync_google_calendars_with_client(pool, &http_client, account_id, &access_token).await
}

pub async fn provider_calendars(pool: &SqlitePool) -> Result<Vec<ProviderCalendarSummary>, String> {
    sqlx::query_as::<_, ProviderCalendarSummary>(
        "SELECT
            id, account_id, provider, provider_calendar_id, summary, time_zone,
            access_role, primary_calendar, synced_at
         FROM provider_calendars
         ORDER BY account_id ASC, primary_calendar DESC, summary ASC, id ASC",
    )
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())
}

pub async fn recent_provider_calendar_events(
    pool: &SqlitePool,
) -> Result<Vec<ProviderCalendarEventSummary>, String> {
    sqlx::query_as::<_, ProviderCalendarEventSummary>(
        "SELECT
            id, account_id, provider, provider_calendar_id, provider_event_id,
            status, transparency, summary, location, start_at, end_at, all_day,
            time_zone, updated_at, synced_at
         FROM provider_calendar_events
         ORDER BY start_at ASC, id ASC
         LIMIT 8",
    )
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())
}

pub async fn check_calendar_conflicts(
    pool: &SqlitePool,
    start_at: &str,
    end_at: &str,
) -> Result<Vec<CalendarConflict>, String> {
    let requested_start = parse_rfc3339_utc(start_at, "Conflict start time")?;
    let requested_end = parse_rfc3339_utc(end_at, "Conflict end time")?;

    if requested_start >= requested_end {
        return Err("Conflict check end time must be after start time.".to_string());
    }

    let rows = sqlx::query_as::<_, CalendarConflictRow>(
        "SELECT
            events.id,
            events.account_id,
            events.provider_calendar_id,
            COALESCE(calendars.summary, events.provider_calendar_id) AS calendar_summary,
            events.summary AS event_summary,
            events.start_at,
            events.end_at,
            events.all_day
         FROM provider_calendar_events AS events
         LEFT JOIN provider_calendars AS calendars
            ON calendars.account_id = events.account_id
            AND calendars.provider = events.provider
            AND calendars.provider_calendar_id = events.provider_calendar_id
         WHERE events.status != 'cancelled'
            AND COALESCE(events.transparency, 'opaque') != 'transparent'",
    )
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;
    let mut conflicts = Vec::new();

    for row in rows {
        let event_start = parse_rfc3339_utc(&row.start_at, "Stored calendar event start time")?;
        let event_end = parse_rfc3339_utc(&row.end_at, "Stored calendar event end time")?;

        if intervals_overlap(requested_start, requested_end, event_start, event_end) {
            conflicts.push(CalendarConflict {
                id: row.id,
                account_id: row.account_id,
                provider_calendar_id: row.provider_calendar_id,
                calendar_summary: row.calendar_summary,
                event_summary: row.event_summary,
                start_at: row.start_at,
                end_at: row.end_at,
                all_day: row.all_day,
            });
        }
    }

    Ok(conflicts)
}

pub async fn create_google_calendar_event_for_action(
    pool: &SqlitePool,
    action: &PendingAction,
    start_at: &str,
    end_at: &str,
    target: CalendarTarget,
) -> Result<CreatedGoogleCalendarEvent, String> {
    ensure_google_scope(pool, target.account_id, oauth::GOOGLE_CALENDAR_EVENTS_SCOPE).await?;
    let calendar = writable_calendar_target(pool, &target).await?;
    let access_token = oauth::get_valid_google_access_token(pool, target.account_id).await?;
    let http_client = Client::new();

    let mut created = insert_google_event_for_action(
        &http_client,
        &access_token,
        action,
        start_at,
        end_at,
        &calendar.provider_calendar_id,
    )
    .await?;

    created.account_id = calendar.account_id;

    Ok(created)
}

async fn sync_google_calendars_with_client(
    pool: &SqlitePool,
    http_client: &Client,
    account_id: i64,
    access_token: &str,
) -> Result<CalendarSyncResult, String> {
    let now = Utc::now();
    let time_min =
        (now - Duration::days(CALENDAR_SYNC_PAST_DAYS)).to_rfc3339_opts(SecondsFormat::Secs, true);
    let time_max = (now + Duration::days(CALENDAR_SYNC_FUTURE_DAYS))
        .to_rfc3339_opts(SecondsFormat::Secs, true);
    let synced_at = now.to_rfc3339_opts(SecondsFormat::Secs, true);
    let calendars = fetch_google_calendar_list(http_client, access_token).await?;
    let calendars_synced = calendars.len();
    let mut calendars_read = 0;
    let mut events_stored = 0;

    for calendar in calendars {
        let metadata =
            ProviderCalendarMetadata::from_google_calendar(account_id, calendar, &synced_at)?;
        let should_read_events = can_read_events(&metadata.access_role);

        upsert_provider_calendar(pool, &metadata).await?;

        if should_read_events {
            calendars_read += 1;
            let events = fetch_google_calendar_events(
                http_client,
                access_token,
                CalendarEventFetchContext {
                    account_id,
                    calendar_id: &metadata.provider_calendar_id,
                    calendar_time_zone: metadata.time_zone.as_deref(),
                    time_min: &time_min,
                    time_max: &time_max,
                    synced_at: &synced_at,
                },
            )
            .await?;

            events_stored += replace_provider_calendar_events(
                pool,
                account_id,
                &metadata.provider_calendar_id,
                &time_min,
                &time_max,
                &events,
            )
            .await?;
        }
    }

    Ok(CalendarSyncResult {
        account_id,
        calendars_synced,
        calendars_read,
        events_stored,
        time_min,
        time_max,
        synced_at,
    })
}

async fn ensure_google_scope(
    pool: &SqlitePool,
    account_id: i64,
    required_scope: &str,
) -> Result<(), String> {
    let scopes = sqlx::query_scalar::<_, String>(
        "SELECT scopes
         FROM accounts
         WHERE id = ?1 AND provider = 'google'",
    )
    .bind(account_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| error.to_string())?
    .ok_or_else(|| "Google account not found.".to_string())?;

    if !scopes
        .split_whitespace()
        .any(|scope| scope == required_scope)
    {
        return Err("Reconnect Google to grant calendar permissions.".to_string());
    }

    Ok(())
}

async fn fetch_google_calendar_list(
    http_client: &Client,
    access_token: &str,
) -> Result<Vec<GoogleCalendarListEntry>, String> {
    let mut calendars = Vec::new();
    let mut page_token: Option<String> = None;

    loop {
        let mut request = http_client
            .get(GOOGLE_CALENDAR_LIST_URL)
            .bearer_auth(access_token);

        if let Some(token) = &page_token {
            request = request.query(&[("pageToken", token.as_str())]);
        }

        let response = request
            .send()
            .await
            .map_err(|error| format!("Failed to fetch Google calendars: {error}"))?
            .error_for_status()
            .map_err(|error| format!("Google calendar list request failed: {error}"))?
            .json::<GoogleCalendarListResponse>()
            .await
            .map_err(|error| format!("Failed to parse Google calendar list: {error}"))?;

        calendars.extend(response.items);
        page_token = normalize_optional_text(response.next_page_token);

        if page_token.is_none() {
            break;
        }
    }

    Ok(calendars)
}

async fn fetch_google_calendar_events(
    http_client: &Client,
    access_token: &str,
    context: CalendarEventFetchContext<'_>,
) -> Result<Vec<ProviderCalendarEventMetadata>, String> {
    let mut events = Vec::new();
    let mut page_token: Option<String> = None;

    loop {
        let mut request = http_client
            .get(google_calendar_event_url(context.calendar_id, None)?)
            .bearer_auth(access_token)
            .query(&[
                ("timeMin", context.time_min),
                ("timeMax", context.time_max),
                ("singleEvents", "true"),
                ("orderBy", "startTime"),
                ("showDeleted", "false"),
            ]);

        if let Some(token) = &page_token {
            request = request.query(&[("pageToken", token.as_str())]);
        }

        let response = request
            .send()
            .await
            .map_err(|error| format!("Failed to fetch Google calendar events: {error}"))?
            .error_for_status()
            .map_err(|error| format!("Google calendar events request failed: {error}"))?
            .json::<GoogleCalendarEventsResponse>()
            .await
            .map_err(|error| format!("Failed to parse Google calendar events: {error}"))?;

        for event in response.items {
            events.push(ProviderCalendarEventMetadata::from_google_event(
                context.account_id,
                context.calendar_id,
                context.calendar_time_zone,
                event,
                context.synced_at,
            )?);
        }

        page_token = normalize_optional_text(response.next_page_token);

        if page_token.is_none() {
            break;
        }
    }

    Ok(events)
}

async fn upsert_provider_calendar(
    pool: &SqlitePool,
    metadata: &ProviderCalendarMetadata,
) -> Result<(), String> {
    sqlx::query(
        "INSERT INTO provider_calendars (
            account_id, provider, provider_calendar_id, summary, time_zone,
            access_role, primary_calendar, synced_at
         )
         VALUES (?1, 'google', ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(provider, account_id, provider_calendar_id)
         DO UPDATE SET
            summary = excluded.summary,
            time_zone = excluded.time_zone,
            access_role = excluded.access_role,
            primary_calendar = excluded.primary_calendar,
            synced_at = excluded.synced_at",
    )
    .bind(metadata.account_id)
    .bind(&metadata.provider_calendar_id)
    .bind(&metadata.summary)
    .bind(&metadata.time_zone)
    .bind(&metadata.access_role)
    .bind(metadata.primary_calendar)
    .bind(&metadata.synced_at)
    .execute(pool)
    .await
    .map_err(|error| error.to_string())?;

    Ok(())
}

async fn replace_provider_calendar_events(
    pool: &SqlitePool,
    account_id: i64,
    provider_calendar_id: &str,
    time_min: &str,
    time_max: &str,
    events: &[ProviderCalendarEventMetadata],
) -> Result<usize, String> {
    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;

    sqlx::query(
        "DELETE FROM provider_calendar_events
         WHERE account_id = ?1
            AND provider = 'google'
            AND provider_calendar_id = ?2
            AND start_at < ?3
            AND end_at > ?4",
    )
    .bind(account_id)
    .bind(provider_calendar_id)
    .bind(time_max)
    .bind(time_min)
    .execute(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;

    for event in events {
        upsert_provider_calendar_event(&mut tx, event).await?;
    }

    tx.commit().await.map_err(|error| error.to_string())?;

    Ok(events.len())
}

async fn upsert_provider_calendar_event(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    metadata: &ProviderCalendarEventMetadata,
) -> Result<(), String> {
    sqlx::query(
        "INSERT INTO provider_calendar_events (
            account_id, provider, provider_calendar_id, provider_event_id,
            status, transparency, summary, location, start_at, end_at,
            all_day, time_zone, updated_at, synced_at
         )
         VALUES (?1, 'google', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT(provider, account_id, provider_calendar_id, provider_event_id)
         DO UPDATE SET
            status = excluded.status,
            transparency = excluded.transparency,
            summary = excluded.summary,
            location = excluded.location,
            start_at = excluded.start_at,
            end_at = excluded.end_at,
            all_day = excluded.all_day,
            time_zone = excluded.time_zone,
            updated_at = excluded.updated_at,
            synced_at = excluded.synced_at",
    )
    .bind(metadata.account_id)
    .bind(&metadata.provider_calendar_id)
    .bind(&metadata.provider_event_id)
    .bind(&metadata.status)
    .bind(&metadata.transparency)
    .bind(&metadata.summary)
    .bind(&metadata.location)
    .bind(&metadata.start_at)
    .bind(&metadata.end_at)
    .bind(metadata.all_day)
    .bind(&metadata.time_zone)
    .bind(&metadata.updated_at)
    .bind(&metadata.synced_at)
    .execute(&mut **tx)
    .await
    .map_err(|error| error.to_string())?;

    Ok(())
}

async fn writable_calendar_target(
    pool: &SqlitePool,
    target: &CalendarTarget,
) -> Result<WritableCalendarTarget, String> {
    let calendar = if target.provider_calendar_id.trim().is_empty() {
        default_writable_calendar(pool, target.account_id).await?
    } else {
        sqlx::query_as::<_, WritableCalendarTarget>(
            "SELECT account_id, provider_calendar_id, access_role
             FROM provider_calendars
             WHERE account_id = ?1
                AND provider = 'google'
                AND provider_calendar_id = ?2",
        )
        .bind(target.account_id)
        .bind(target.provider_calendar_id.trim())
        .fetch_optional(pool)
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "Google calendar not found. Sync calendars before approving.".to_string())?
    };

    if !can_write_events(&calendar.access_role) {
        return Err("Selected Google calendar is read-only.".to_string());
    }

    Ok(calendar)
}

async fn default_writable_calendar(
    pool: &SqlitePool,
    account_id: i64,
) -> Result<WritableCalendarTarget, String> {
    sqlx::query_as::<_, WritableCalendarTarget>(
        "SELECT account_id, provider_calendar_id, access_role
         FROM provider_calendars
         WHERE account_id = ?1
            AND provider = 'google'
            AND access_role IN ('owner', 'writer')
         ORDER BY primary_calendar DESC, summary ASC, id ASC
         LIMIT 1",
    )
    .bind(account_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| error.to_string())?
    .ok_or_else(|| "No writable Google calendar is available.".to_string())
}

async fn insert_google_event_for_action(
    http_client: &Client,
    access_token: &str,
    action: &PendingAction,
    start_at: &str,
    end_at: &str,
    provider_calendar_id: &str,
) -> Result<CreatedGoogleCalendarEvent, String> {
    let provider_event_id = google_event_id_for_action(action.id);
    let request = GoogleEventInsertRequest {
        id: provider_event_id.as_str(),
        summary: action.title.as_str(),
        location: action
            .location
            .as_deref()
            .map(str::trim)
            .filter(|location| !location.is_empty()),
        description: source_excerpt_description(action),
        start: GoogleEventDateTimeRequest {
            date_time: start_at,
        },
        end: GoogleEventDateTimeRequest { date_time: end_at },
    };
    let mut url = google_calendar_event_url(provider_calendar_id, None)?;

    url.query_pairs_mut().append_pair("sendUpdates", "none");

    let response = http_client
        .post(url)
        .bearer_auth(access_token)
        .json(&request)
        .send()
        .await
        .map_err(|error| format!("Failed to create Google calendar event: {error}"))?;

    if response.status() == StatusCode::CONFLICT {
        return fetch_google_event_by_id(
            http_client,
            access_token,
            provider_calendar_id,
            &provider_event_id,
        )
        .await;
    }

    let event = response
        .error_for_status()
        .map_err(|error| format!("Google calendar event create request failed: {error}"))?
        .json::<GoogleCreatedEventResponse>()
        .await
        .map_err(|error| format!("Failed to parse created Google calendar event: {error}"))?;

    CreatedGoogleCalendarEvent::from_google_response(provider_calendar_id, event)
}

async fn fetch_google_event_by_id(
    http_client: &Client,
    access_token: &str,
    provider_calendar_id: &str,
    provider_event_id: &str,
) -> Result<CreatedGoogleCalendarEvent, String> {
    let event = http_client
        .get(google_calendar_event_url(
            provider_calendar_id,
            Some(provider_event_id),
        )?)
        .bearer_auth(access_token)
        .send()
        .await
        .map_err(|error| format!("Failed to fetch existing Google calendar event: {error}"))?
        .error_for_status()
        .map_err(|error| format!("Google existing calendar event request failed: {error}"))?
        .json::<GoogleCreatedEventResponse>()
        .await
        .map_err(|error| format!("Failed to parse existing Google calendar event: {error}"))?;

    CreatedGoogleCalendarEvent::from_google_response(provider_calendar_id, event)
}

fn google_calendar_event_url(
    provider_calendar_id: &str,
    provider_event_id: Option<&str>,
) -> Result<Url, String> {
    let mut url = Url::parse(GOOGLE_CALENDAR_API_BASE_URL).map_err(|error| error.to_string())?;
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|_| "Google Calendar API URL cannot be a base URL.".to_string())?;

        segments
            .push("calendars")
            .push(provider_calendar_id)
            .push("events");

        if let Some(event_id) = provider_event_id {
            segments.push(event_id);
        }
    }

    Ok(url)
}

fn google_event_id_for_action(action_id: i64) -> String {
    format!("kairosaction{action_id}")
}

fn source_excerpt_description(action: &PendingAction) -> String {
    let excerpt = action.source_excerpt.trim();

    if excerpt.is_empty() {
        "Source excerpt unavailable.".to_string()
    } else {
        format!("Source excerpt:\n{excerpt}")
    }
}

fn can_read_events(access_role: &str) -> bool {
    matches!(access_role, "owner" | "writer" | "reader")
}

fn can_write_events(access_role: &str) -> bool {
    matches!(access_role, "owner" | "writer")
}

fn intervals_overlap(
    first_start: DateTime<Utc>,
    first_end: DateTime<Utc>,
    second_start: DateTime<Utc>,
    second_end: DateTime<Utc>,
) -> bool {
    first_start < second_end && second_start < first_end
}

fn parse_rfc3339_utc(value: &str, label: &str) -> Result<DateTime<Utc>, String> {
    DateTime::parse_from_rfc3339(value)
        .map(|date| date.with_timezone(&Utc))
        .map_err(|error| format!("{label} was invalid: {error}"))
}

fn normalize_optional_text(value: Option<String>) -> Option<String> {
    value
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

fn normalize_text(value: String, fallback: &str) -> String {
    let value = value.trim().to_string();

    if value.is_empty() {
        fallback.to_string()
    } else {
        value
    }
}

#[derive(Debug, Clone)]
struct ProviderCalendarMetadata {
    account_id: i64,
    provider_calendar_id: String,
    summary: String,
    time_zone: Option<String>,
    access_role: String,
    primary_calendar: bool,
    synced_at: String,
}

impl ProviderCalendarMetadata {
    fn from_google_calendar(
        account_id: i64,
        calendar: GoogleCalendarListEntry,
        synced_at: &str,
    ) -> Result<Self, String> {
        let provider_calendar_id = calendar.id.trim().to_string();
        let access_role = calendar.access_role.trim().to_string();

        if provider_calendar_id.is_empty() {
            return Err("Google calendar metadata did not include an id.".to_string());
        }

        if access_role.is_empty() {
            return Err("Google calendar metadata did not include an access role.".to_string());
        }

        Ok(Self {
            account_id,
            provider_calendar_id,
            summary: normalize_text(calendar.summary, "(Untitled calendar)"),
            time_zone: normalize_optional_text(calendar.time_zone),
            access_role,
            primary_calendar: calendar.primary,
            synced_at: synced_at.to_string(),
        })
    }
}

#[derive(Debug, Clone)]
struct ProviderCalendarEventMetadata {
    account_id: i64,
    provider_calendar_id: String,
    provider_event_id: String,
    status: String,
    transparency: Option<String>,
    summary: String,
    location: Option<String>,
    start_at: String,
    end_at: String,
    all_day: bool,
    time_zone: Option<String>,
    updated_at: Option<String>,
    synced_at: String,
}

impl ProviderCalendarEventMetadata {
    fn from_google_event(
        account_id: i64,
        provider_calendar_id: &str,
        calendar_time_zone: Option<&str>,
        event: GoogleCalendarEventResponse,
        synced_at: &str,
    ) -> Result<Self, String> {
        let provider_event_id = event.id.trim().to_string();

        if provider_event_id.is_empty() {
            return Err("Google calendar event metadata did not include an id.".to_string());
        }

        let EventInterval {
            start_at,
            end_at,
            all_day,
            time_zone,
        } = event_interval(event.start, event.end, calendar_time_zone)?;

        Ok(Self {
            account_id,
            provider_calendar_id: provider_calendar_id.to_string(),
            provider_event_id,
            status: normalize_text(event.status, "confirmed"),
            transparency: normalize_optional_text(event.transparency),
            summary: normalize_optional_text(event.summary)
                .unwrap_or_else(|| "(No title)".to_string()),
            location: normalize_optional_text(event.location),
            start_at,
            end_at,
            all_day,
            time_zone,
            updated_at: normalize_optional_text(event.updated),
            synced_at: synced_at.to_string(),
        })
    }
}

fn event_interval(
    start: GoogleEventDate,
    end: GoogleEventDate,
    calendar_time_zone: Option<&str>,
) -> Result<EventInterval, String> {
    if let (Some(start_date), Some(end_date)) = (start.date.as_deref(), end.date.as_deref()) {
        let start_at = parse_all_day_date(start_date, "Google all-day event start date")?;
        let end_at = parse_all_day_date(end_date, "Google all-day event end date")?;

        return Ok(EventInterval {
            start_at,
            end_at,
            all_day: true,
            time_zone: normalize_optional_text(start.time_zone)
                .or_else(|| normalize_optional_text(end.time_zone))
                .or_else(|| calendar_time_zone.map(str::to_string)),
        });
    }

    let start_at = start
        .date_time
        .as_deref()
        .ok_or_else(|| "Google timed event did not include a start dateTime.".to_string())?;
    let end_at = end
        .date_time
        .as_deref()
        .ok_or_else(|| "Google timed event did not include an end dateTime.".to_string())?;
    let start_at = parse_rfc3339_utc(start_at, "Google timed event start dateTime")?
        .to_rfc3339_opts(SecondsFormat::Secs, true);
    let end_at = parse_rfc3339_utc(end_at, "Google timed event end dateTime")?
        .to_rfc3339_opts(SecondsFormat::Secs, true);

    Ok(EventInterval {
        start_at,
        end_at,
        all_day: false,
        time_zone: normalize_optional_text(start.time_zone)
            .or_else(|| normalize_optional_text(end.time_zone))
            .or_else(|| calendar_time_zone.map(str::to_string)),
    })
}

fn parse_all_day_date(value: &str, label: &str) -> Result<String, String> {
    let date = NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .map_err(|error| format!("{label} was invalid: {error}"))?;
    let date_time = date
        .and_hms_opt(0, 0, 0)
        .ok_or_else(|| format!("{label} was outside supported range."))?
        .and_utc();

    Ok(date_time.to_rfc3339_opts(SecondsFormat::Secs, true))
}

#[derive(Debug)]
struct EventInterval {
    start_at: String,
    end_at: String,
    all_day: bool,
    time_zone: Option<String>,
}

#[derive(Debug, FromRow)]
struct WritableCalendarTarget {
    account_id: i64,
    provider_calendar_id: String,
    access_role: String,
}

struct CalendarEventFetchContext<'a> {
    account_id: i64,
    calendar_id: &'a str,
    calendar_time_zone: Option<&'a str>,
    time_min: &'a str,
    time_max: &'a str,
    synced_at: &'a str,
}

#[derive(Debug, FromRow)]
struct CalendarConflictRow {
    id: i64,
    account_id: i64,
    provider_calendar_id: String,
    calendar_summary: String,
    event_summary: String,
    start_at: String,
    end_at: String,
    all_day: bool,
}

#[derive(Debug)]
pub struct CreatedGoogleCalendarEvent {
    pub account_id: i64,
    pub provider_calendar_id: String,
    pub provider_event_id: String,
    pub provider_event_link: Option<String>,
}

impl CreatedGoogleCalendarEvent {
    fn from_google_response(
        provider_calendar_id: &str,
        event: GoogleCreatedEventResponse,
    ) -> Result<Self, String> {
        let provider_event_id = event.id.trim().to_string();

        if provider_event_id.is_empty() {
            return Err("Created Google calendar event did not include an id.".to_string());
        }

        Ok(Self {
            account_id: 0,
            provider_calendar_id: provider_calendar_id.to_string(),
            provider_event_id,
            provider_event_link: normalize_optional_text(event.html_link),
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoogleCalendarListResponse {
    #[serde(default)]
    items: Vec<GoogleCalendarListEntry>,
    next_page_token: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoogleCalendarListEntry {
    id: String,
    summary: String,
    time_zone: Option<String>,
    access_role: String,
    #[serde(default)]
    primary: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoogleCalendarEventsResponse {
    #[serde(default)]
    items: Vec<GoogleCalendarEventResponse>,
    next_page_token: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoogleCalendarEventResponse {
    id: String,
    status: String,
    summary: Option<String>,
    location: Option<String>,
    transparency: Option<String>,
    updated: Option<String>,
    start: GoogleEventDate,
    end: GoogleEventDate,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoogleEventDate {
    date: Option<String>,
    date_time: Option<String>,
    time_zone: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct GoogleEventInsertRequest<'a> {
    id: &'a str,
    summary: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    location: Option<&'a str>,
    description: String,
    start: GoogleEventDateTimeRequest<'a>,
    end: GoogleEventDateTimeRequest<'a>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct GoogleEventDateTimeRequest<'a> {
    date_time: &'a str,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoogleCreatedEventResponse {
    id: String,
    html_link: Option<String>,
}

#[cfg(test)]
mod tests {
    use sqlx::sqlite::SqlitePoolOptions;

    use super::*;
    use crate::db;

    #[test]
    fn parses_google_calendar_list_json() {
        let response = serde_json::from_str::<GoogleCalendarListResponse>(
            r#"{
                "items": [
                    {
                        "id": "primary",
                        "summary": "Alex",
                        "timeZone": "Europe/London",
                        "accessRole": "owner",
                        "primary": true
                    }
                ]
            }"#,
        )
        .unwrap();
        let metadata = ProviderCalendarMetadata::from_google_calendar(
            7,
            response.items.into_iter().next().unwrap(),
            "2026-05-06T10:00:00Z",
        )
        .unwrap();

        assert_eq!(7, metadata.account_id);
        assert_eq!("primary", metadata.provider_calendar_id);
        assert_eq!("Alex", metadata.summary);
        assert_eq!(Some("Europe/London".to_string()), metadata.time_zone);
        assert_eq!("owner", metadata.access_role);
        assert!(metadata.primary_calendar);
    }

    #[test]
    fn parses_google_timed_event_json() {
        let event = serde_json::from_str::<GoogleCalendarEventResponse>(
            r#"{
                "id": "event-1",
                "status": "confirmed",
                "summary": "Planning",
                "location": "Office",
                "transparency": "opaque",
                "updated": "2026-05-06T10:30:00Z",
                "start": { "dateTime": "2026-05-06T15:00:00+01:00", "timeZone": "Europe/London" },
                "end": { "dateTime": "2026-05-06T16:00:00+01:00", "timeZone": "Europe/London" }
            }"#,
        )
        .unwrap();
        let metadata = ProviderCalendarEventMetadata::from_google_event(
            7,
            "primary",
            Some("Europe/London"),
            event,
            "2026-05-06T10:00:00Z",
        )
        .unwrap();

        assert_eq!("event-1", metadata.provider_event_id);
        assert_eq!("confirmed", metadata.status);
        assert_eq!(Some("opaque".to_string()), metadata.transparency);
        assert_eq!("Planning", metadata.summary);
        assert_eq!("2026-05-06T14:00:00Z", metadata.start_at);
        assert_eq!("2026-05-06T15:00:00Z", metadata.end_at);
        assert!(!metadata.all_day);
    }

    #[test]
    fn parses_google_all_day_cancelled_transparent_events() {
        let event = serde_json::from_str::<GoogleCalendarEventResponse>(
            r#"{
                "id": "event-2",
                "status": "cancelled",
                "summary": "Holiday",
                "transparency": "transparent",
                "start": { "date": "2026-05-06" },
                "end": { "date": "2026-05-07" }
            }"#,
        )
        .unwrap();
        let metadata = ProviderCalendarEventMetadata::from_google_event(
            7,
            "primary",
            Some("Europe/London"),
            event,
            "2026-05-06T10:00:00Z",
        )
        .unwrap();

        assert_eq!("cancelled", metadata.status);
        assert_eq!(Some("transparent".to_string()), metadata.transparency);
        assert_eq!("2026-05-06T00:00:00Z", metadata.start_at);
        assert_eq!("2026-05-07T00:00:00Z", metadata.end_at);
        assert!(metadata.all_day);
    }

    #[tokio::test]
    async fn calendar_and_event_upserts_are_idempotent() {
        let pool = test_pool().await;
        let account_id = insert_test_google_account(&pool, true).await;
        let calendar = ProviderCalendarMetadata {
            account_id,
            provider_calendar_id: "primary".to_string(),
            summary: "Initial".to_string(),
            time_zone: Some("Europe/London".to_string()),
            access_role: "owner".to_string(),
            primary_calendar: true,
            synced_at: "2026-05-06T10:00:00Z".to_string(),
        };
        let mut updated_calendar = calendar.clone();

        updated_calendar.summary = "Updated".to_string();
        upsert_provider_calendar(&pool, &calendar).await.unwrap();
        upsert_provider_calendar(&pool, &updated_calendar)
            .await
            .unwrap();

        let event = test_event(account_id, "Initial");
        let updated_event = test_event(account_id, "Updated");
        let mut tx = pool.begin().await.unwrap();

        upsert_provider_calendar_event(&mut tx, &event)
            .await
            .unwrap();
        upsert_provider_calendar_event(&mut tx, &updated_event)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let calendar_row: (i64, String) = sqlx::query_as(
            "SELECT COUNT(*), summary
             FROM provider_calendars
             WHERE account_id = ?1 AND provider_calendar_id = 'primary'",
        )
        .bind(account_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        let event_row: (i64, String) = sqlx::query_as(
            "SELECT COUNT(*), summary
             FROM provider_calendar_events
             WHERE account_id = ?1 AND provider_event_id = 'event-1'",
        )
        .bind(account_id)
        .fetch_one(&pool)
        .await
        .unwrap();

        assert_eq!(1, calendar_row.0);
        assert_eq!("Updated", calendar_row.1);
        assert_eq!(1, event_row.0);
        assert_eq!("Updated", event_row.1);
    }

    #[tokio::test]
    async fn missing_calendar_list_scope_returns_reconnect_error() {
        let pool = test_pool().await;
        let account_id = insert_test_google_account(&pool, false).await;
        let error = ensure_google_scope(&pool, account_id, oauth::GOOGLE_CALENDAR_LIST_SCOPE)
            .await
            .unwrap_err();

        assert_eq!("Reconnect Google to grant calendar permissions.", error);
    }

    #[tokio::test]
    async fn conflict_detection_catches_busy_overlaps_only() {
        let pool = test_pool().await;
        let account_id = insert_test_google_account(&pool, true).await;
        upsert_provider_calendar(
            &pool,
            &ProviderCalendarMetadata {
                account_id,
                provider_calendar_id: "primary".to_string(),
                summary: "Primary".to_string(),
                time_zone: Some("Europe/London".to_string()),
                access_role: "owner".to_string(),
                primary_calendar: true,
                synced_at: "2026-05-06T10:00:00Z".to_string(),
            },
        )
        .await
        .unwrap();
        let busy = test_event(account_id, "Busy");
        let mut transparent = test_event(account_id, "Transparent");
        let mut cancelled = test_event(account_id, "Cancelled");
        let mut tx = pool.begin().await.unwrap();

        transparent.provider_event_id = "event-transparent".to_string();
        transparent.transparency = Some("transparent".to_string());
        cancelled.provider_event_id = "event-cancelled".to_string();
        cancelled.status = "cancelled".to_string();

        upsert_provider_calendar_event(&mut tx, &busy)
            .await
            .unwrap();
        upsert_provider_calendar_event(&mut tx, &transparent)
            .await
            .unwrap();
        upsert_provider_calendar_event(&mut tx, &cancelled)
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let conflicts =
            check_calendar_conflicts(&pool, "2026-05-06T14:30:00Z", "2026-05-06T15:30:00Z")
                .await
                .unwrap();

        assert_eq!(1, conflicts.len());
        assert_eq!("Busy", conflicts[0].event_summary);
    }

    #[test]
    fn deterministic_google_event_id_uses_action_id() {
        assert_eq!("kairosaction42", google_event_id_for_action(42));
    }

    #[test]
    fn google_calendar_event_url_uses_calendar_id_as_single_path_segment() {
        let url = google_calendar_event_url("li.private0@gmail.com", Some("kairosaction42"))
            .unwrap()
            .to_string();

        assert_eq!(
            "https://www.googleapis.com/calendar/v3/calendars/li.private0@gmail.com/events/kairosaction42",
            url
        );
        assert!(!url.contains("calendars//"));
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

    async fn insert_test_google_account(pool: &SqlitePool, calendar_scope: bool) -> i64 {
        let scopes = if calendar_scope {
            "openid email profile https://www.googleapis.com/auth/gmail.readonly https://www.googleapis.com/auth/calendar.events https://www.googleapis.com/auth/calendar.calendarlist.readonly"
        } else {
            "openid email profile https://www.googleapis.com/auth/gmail.readonly https://www.googleapis.com/auth/calendar.events"
        };
        let result = sqlx::query(
            "INSERT INTO accounts (
                provider, provider_account_id, email, display_name,
                scopes, connected_at, token_expires_at, keychain_account
             )
             VALUES (
                'google', 'google-sub', 'alex@example.com', 'Alex',
                ?1, datetime('now'), '2026-05-06T10:00:00Z', 'google:google-sub'
             )",
        )
        .bind(scopes)
        .execute(pool)
        .await
        .unwrap();

        result.last_insert_rowid()
    }

    fn test_event(account_id: i64, summary: &str) -> ProviderCalendarEventMetadata {
        ProviderCalendarEventMetadata {
            account_id,
            provider_calendar_id: "primary".to_string(),
            provider_event_id: "event-1".to_string(),
            status: "confirmed".to_string(),
            transparency: Some("opaque".to_string()),
            summary: summary.to_string(),
            location: None,
            start_at: "2026-05-06T14:00:00Z".to_string(),
            end_at: "2026-05-06T15:00:00Z".to_string(),
            all_day: false,
            time_zone: Some("Europe/London".to_string()),
            updated_at: Some("2026-05-06T10:00:00Z".to_string()),
            synced_at: "2026-05-06T10:00:00Z".to_string(),
        }
    }
}
