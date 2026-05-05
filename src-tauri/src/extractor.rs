use chrono::{Datelike, Duration, Local, NaiveDate, NaiveTime, TimeZone, Weekday};

use crate::models::{EmailInput, GeneratedAction};

const EVENT_KEYWORDS: &[&str] = &[
    "meet",
    "meeting",
    "call",
    "sync",
    "coffee",
    "lunch",
    "dinner",
    "appointment",
];

const TASK_KEYWORDS: &[&str] = &[
    "please", "due", "deadline", "submit", "send", "prepare", "review", "finish", "complete",
];

pub fn extract_actions(input: &EmailInput) -> Vec<GeneratedAction> {
    extract_actions_with_base_date(input, Local::now().date_naive())
}

fn extract_actions_with_base_date(
    input: &EmailInput,
    base_date: NaiveDate,
) -> Vec<GeneratedAction> {
    let subject = input.normalized_subject();
    let body = input.normalized_body();
    let combined = format!("{subject}\n{body}");
    let lower = combined.to_lowercase();
    let source_excerpt = excerpt(&combined);
    let date = extract_date(&lower, base_date);
    let time = extract_time(&lower);
    let mut actions = Vec::new();

    if contains_any(&lower, EVENT_KEYWORDS) {
        if let Some(date) = date {
            let start_time = time.unwrap_or_else(|| NaiveTime::from_hms_opt(9, 0, 0).unwrap());
            let start_at = local_rfc3339(date, start_time);
            let end_at = local_rfc3339(date, start_time + Duration::minutes(60));

            actions.push(GeneratedAction {
                kind: "event".to_string(),
                title: event_title(input),
                summary: "Detected a meeting or event proposal.".to_string(),
                start_at: Some(start_at),
                end_at: Some(end_at),
                deadline_at: None,
                location: extract_location(&combined),
                source_excerpt: source_excerpt.clone(),
            });
        }
    }

    if contains_any(&lower, TASK_KEYWORDS)
        && (lower.contains(" by ") || lower.contains("due") || lower.contains("deadline"))
    {
        if let Some(date) = date {
            let deadline_time = time.unwrap_or_else(|| NaiveTime::from_hms_opt(17, 0, 0).unwrap());

            actions.push(GeneratedAction {
                kind: "task".to_string(),
                title: task_title(input),
                summary: "Detected a task or deadline.".to_string(),
                start_at: None,
                end_at: None,
                deadline_at: Some(local_rfc3339(date, deadline_time)),
                location: None,
                source_excerpt,
            });
        }
    }

    actions
}

fn contains_any(text: &str, keywords: &[&str]) -> bool {
    keywords.iter().any(|keyword| text.contains(keyword))
}

fn event_title(input: &EmailInput) -> String {
    let subject = clean_subject(&input.normalized_subject());

    if subject.is_empty() {
        format!("Meeting with {}", input.normalized_sender())
    } else if subject.to_lowercase().contains("meeting") {
        subject
    } else {
        format!("Meeting: {subject}")
    }
}

fn task_title(input: &EmailInput) -> String {
    let subject = clean_subject(&input.normalized_subject());

    if subject.is_empty() {
        format!("Task from {}", input.normalized_sender())
    } else {
        format!("Task: {subject}")
    }
}

fn clean_subject(subject: &str) -> String {
    let mut value = subject.trim().to_string();

    loop {
        let lower = value.to_lowercase();
        let Some(prefix) = ["re:", "fw:", "fwd:"]
            .iter()
            .find(|prefix| lower.starts_with(**prefix))
        else {
            break;
        };

        value = value[prefix.len()..].trim().to_string();
    }

    value
}

fn excerpt(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(220).collect()
}

fn local_rfc3339(date: NaiveDate, time: NaiveTime) -> String {
    let local_time = Local
        .from_local_datetime(&date.and_time(time))
        .earliest()
        .expect("local datetime should be representable");

    local_time.to_rfc3339()
}

fn extract_date(text: &str, base_date: NaiveDate) -> Option<NaiveDate> {
    extract_iso_date(text)
        .or_else(|| extract_relative_date(text, base_date))
        .or_else(|| extract_month_date(text, base_date))
        .or_else(|| extract_weekday(text, base_date))
}

fn extract_iso_date(text: &str) -> Option<NaiveDate> {
    text.split_whitespace().find_map(|token| {
        let cleaned =
            token.trim_matches(|character: char| !(character.is_ascii_digit() || character == '-'));

        NaiveDate::parse_from_str(cleaned, "%Y-%m-%d").ok()
    })
}

fn extract_relative_date(text: &str, base_date: NaiveDate) -> Option<NaiveDate> {
    if text.contains("today") {
        return Some(base_date);
    }

    if text.contains("tomorrow") {
        return Some(base_date + Duration::days(1));
    }

    None
}

fn extract_month_date(text: &str, base_date: NaiveDate) -> Option<NaiveDate> {
    let tokens = text
        .split_whitespace()
        .map(|token| token.trim_matches(|character: char| !character.is_ascii_alphanumeric()))
        .collect::<Vec<_>>();

    for pair in tokens.windows(2) {
        let Some(month) = month_number(pair[0]) else {
            continue;
        };
        let Some(day) = day_number(pair[1]) else {
            continue;
        };

        let year = if (month, day) < (base_date.month(), base_date.day()) {
            base_date.year() + 1
        } else {
            base_date.year()
        };

        if let Some(date) = NaiveDate::from_ymd_opt(year, month, day) {
            return Some(date);
        }
    }

    None
}

fn month_number(token: &str) -> Option<u32> {
    match token {
        "jan" | "january" => Some(1),
        "feb" | "february" => Some(2),
        "mar" | "march" => Some(3),
        "apr" | "april" => Some(4),
        "may" => Some(5),
        "jun" | "june" => Some(6),
        "jul" | "july" => Some(7),
        "aug" | "august" => Some(8),
        "sep" | "sept" | "september" => Some(9),
        "oct" | "october" => Some(10),
        "nov" | "november" => Some(11),
        "dec" | "december" => Some(12),
        _ => None,
    }
}

fn day_number(token: &str) -> Option<u32> {
    let digits = token
        .chars()
        .take_while(|character| character.is_ascii_digit())
        .collect::<String>();

    digits
        .parse::<u32>()
        .ok()
        .filter(|day| (1..=31).contains(day))
}

fn extract_weekday(text: &str, base_date: NaiveDate) -> Option<NaiveDate> {
    let target = [
        ("monday", Weekday::Mon),
        ("tuesday", Weekday::Tue),
        ("wednesday", Weekday::Wed),
        ("thursday", Weekday::Thu),
        ("friday", Weekday::Fri),
        ("saturday", Weekday::Sat),
        ("sunday", Weekday::Sun),
    ]
    .iter()
    .find_map(|(name, weekday)| text.contains(name).then_some(*weekday))?;

    let current = i64::from(base_date.weekday().num_days_from_monday());
    let wanted = i64::from(target.num_days_from_monday());
    let mut delta = wanted - current;

    if delta <= 0 {
        delta += 7;
    }

    Some(base_date + Duration::days(delta))
}

fn extract_time(text: &str) -> Option<NaiveTime> {
    for token in text.split_whitespace() {
        let cleaned = token
            .trim_matches(|character: char| {
                !(character.is_ascii_alphanumeric() || character == ':')
            })
            .to_lowercase();

        if let Some(time) = parse_time_token(&cleaned) {
            return Some(time);
        }
    }

    if text.contains("noon") {
        return NaiveTime::from_hms_opt(12, 0, 0);
    }

    if text.contains("morning") {
        return NaiveTime::from_hms_opt(9, 0, 0);
    }

    if text.contains("afternoon") {
        return NaiveTime::from_hms_opt(14, 0, 0);
    }

    if text.contains("evening") {
        return NaiveTime::from_hms_opt(18, 0, 0);
    }

    None
}

fn parse_time_token(token: &str) -> Option<NaiveTime> {
    if let Some(value) = token.strip_suffix("am") {
        return parse_hour_minute(value, false);
    }

    if let Some(value) = token.strip_suffix("pm") {
        return parse_hour_minute(value, true);
    }

    if token.contains(':') {
        let (hour, minute) = token.split_once(':')?;
        return NaiveTime::from_hms_opt(hour.parse().ok()?, minute.parse().ok()?, 0);
    }

    None
}

fn parse_hour_minute(value: &str, is_pm: bool) -> Option<NaiveTime> {
    let (hour, minute) = value
        .split_once(':')
        .map_or((value, "0"), |(hour, minute)| (hour, minute));
    let mut hour = hour.parse::<u32>().ok()?;
    let minute = minute.parse::<u32>().ok()?;

    if hour == 12 && !is_pm {
        hour = 0;
    } else if is_pm && hour < 12 {
        hour += 12;
    }

    NaiveTime::from_hms_opt(hour, minute, 0)
}

fn extract_location(text: &str) -> Option<String> {
    let lower = text.to_lowercase();

    for (index, marker) in lower.match_indices(" at ") {
        let candidate = lower[index + marker.len()..].trim();
        let first_token = candidate.split_whitespace().next().unwrap_or_default();

        if parse_time_token(first_token).is_some() {
            continue;
        }

        let candidate = candidate
            .split(['.', '\n', ';', ','])
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .take(8)
            .collect::<Vec<_>>()
            .join(" ");

        if !candidate.is_empty() {
            return Some(capitalize(&candidate));
        }
    }

    None
}

fn capitalize(value: &str) -> String {
    let mut characters = value.chars();
    let Some(first) = characters.next() else {
        return String::new();
    };

    first.to_uppercase().collect::<String>() + characters.as_str()
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;

    use super::*;

    fn input(subject: &str, body: &str) -> EmailInput {
        EmailInput {
            sender: "alex@example.com".to_string(),
            subject: subject.to_string(),
            body: body.to_string(),
            received_at: None,
        }
    }

    #[test]
    fn extracts_meeting_proposal() {
        let actions = extract_actions_with_base_date(
            &input(
                "Coffee",
                "Let's meet Thursday 3pm at Costa Coffee on Strand.",
            ),
            NaiveDate::from_ymd_opt(2026, 5, 5).unwrap(),
        );

        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].kind, "event");
        assert!(actions[0]
            .start_at
            .as_ref()
            .unwrap()
            .contains("2026-05-07T15:00"));
        assert_eq!(
            actions[0].location.as_deref(),
            Some("Costa coffee on strand")
        );
    }

    #[test]
    fn extracts_deadline_task() {
        let actions = extract_actions_with_base_date(
            &input("Report", "Please submit the budget review by March 28th."),
            NaiveDate::from_ymd_opt(2026, 3, 20).unwrap(),
        );

        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].kind, "task");
        assert!(actions[0]
            .deadline_at
            .as_ref()
            .unwrap()
            .contains("2026-03-28T17:00"));
    }

    #[test]
    fn ignores_non_scheduling_email() {
        let actions = extract_actions_with_base_date(
            &input("Newsletter", "Here are product updates from this week."),
            NaiveDate::from_ymd_opt(2026, 5, 5).unwrap(),
        );

        assert!(actions.is_empty());
    }
}
