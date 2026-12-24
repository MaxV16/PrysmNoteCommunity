//! Tool execution engine for the in-app AI agent.
//!
//! Mirrors the Python `execute_tool_calls` in `app/services/ai_service.py`: it
//! takes the `tool_calls` the model returned, executes each core tool against
//! the database under the caller's RLS identity, and returns the `role: "tool"`
//! messages to feed back to the model. Payload shapes match the Python backend
//! so the agent behaves identically after the Rust cutover.
//!
//! This unit covers the 49 CORE tools (tasks, tags, lists, subtasks, watchlist
//! and habits). EE tools (finance, countdown, quadrant, focus, GitHub, Slack,
//! workflow, OpenClaw) are registered elsewhere and are out of scope here.

use crate::compat::{Duration, NaiveDate, NaiveTime, Utc, Weekday};
use axum::http::HeaderMap;
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, QueryBuilder, Row};
use uuid::Uuid;

use crate::board_sections;
use crate::error::ApiError;
use crate::task::{self, Task, COLUMNS};
use crate::{db, habits, tags, tasks, watchlist, AppState};

/// Cap on how many search-result tasks are handed to the model in one result.
pub(crate) const TOOL_SEARCH_MAX: i64 = 250;
/// Cap on the serialized length of a single tool result.
pub(crate) const TOOL_RESULT_MAX_CHARS: usize = 12000;
/// Headroom for the truncation marker fields.
pub(crate) const TOOL_LIST_BUDGET: usize = TOOL_RESULT_MAX_CHARS - 400;
/// Hard cap on tool calls executed per round.
pub(crate) const MAX_TOOL_CALLS_PER_ROUND: usize = 20;

const INBOX_ALIASES: [&str; 5] = ["inbox", "unscheduled", "no date", "no dates", "someday"];

/// Every field `update_task` understands. Also used to recover a model that
/// puts fields at the top level instead of inside the `fields` object, and to
/// name the valid fields in an "unknown field" error.
const UPDATE_TASK_FIELDS: &[&str] = &[
    "title",
    "description",
    "status",
    "priority",
    "start_date",
    "due_date",
    "start_time",
    "end_time",
    "list_id",
    "list_name",
    "board_section_id",
    "section_id",
    "section_name",
    "board_section_name",
    "reminder_enabled",
    "reminder_at",
    "reminder_inapp",
    "reminder_push",
    "reminder_email",
];

const UPDATE_SUBTASK_FIELDS: &[&str] = &["title", "description", "status", "priority"];

const GENERIC_SUGGESTIONS: [&str; 5] = [
    "Define scope and requirements",
    "Break down into smaller steps",
    "Set milestones and deadlines",
    "Assign resources",
    "Track progress and adjust",
];

pub type ToolResult = Result<Vec<String>, ApiError>;

fn weekday_index(day: Weekday) -> u32 {
    match day {
        Weekday::Mon => 0,
        Weekday::Tue => 1,
        Weekday::Wed => 2,
        Weekday::Thu => 3,
        Weekday::Fri => 4,
        Weekday::Sat => 5,
        Weekday::Sun => 6,
    }
}

fn weekday_from_token(token: &str) -> Option<u32> {
    match token.to_ascii_lowercase().as_str() {
        "mon" | "monday" => Some(0),
        "tue" | "tues" | "tuesday" => Some(1),
        "wed" | "weds" | "wednesday" => Some(2),
        "thu" | "thur" | "thurs" | "thursday" => Some(3),
        "fri" | "friday" => Some(4),
        "sat" | "saturday" => Some(5),
        "sun" | "sunday" => Some(6),
        _ => None,
    }
}

/// The single weekday named in a message, for correcting an off-by-one date a
/// weak model computed itself (for example Friday landing on Saturday). Skips
/// messages with explicit calendar dates, relative day words, or several
/// different weekdays, where the model's date should be trusted or the source
/// and destination cannot be told apart.
fn weekday_target_date(message: &str) -> Option<NaiveDate> {
    let lower = message.to_lowercase();
    let explicit = regex::Regex::new(
        r"\b\d{4}-\d{2}-\d{2}\b|\b\d{1,2}(?:st|nd|rd|th)\b|\b(?:jan(?:uary)?|feb(?:ruary)?|mar(?:ch)?|apr(?:il)?|may|jun(?:e)?|jul(?:y)?|aug(?:ust)?|sep(?:t|tember)?|oct(?:ober)?|nov(?:ember)?|dec(?:ember)?)\b|\b(?:today|tomorrow|tmrw|tomo|tonight)\b",
    )
    .ok()?;
    if explicit.is_match(&lower) {
        return None;
    }
    let re = regex::Regex::new(
        r"(?i)\b(?:mon(?:day)?|tue(?:s|sday)?|wed(?:s|nesday)?|thu(?:r|rs|rsday)?|fri(?:day)?|sat(?:urday)?|sun(?:day)?)\b",
    )
    .ok()?;
    let mut target: Option<u32> = None;
    for m in re.find_iter(&lower) {
        let Some(idx) = weekday_from_token(m.as_str()) else {
            continue;
        };
        match target {
            Some(prev) if prev != idx => return None,
            None => target = Some(idx),
            _ => {}
        }
    }
    let target = target?;
    let today = Utc::now().date_naive();
    let this_monday = today - Duration::days(weekday_index(today.weekday()) as i64);
    if lower.contains("next week") {
        let next_monday = this_monday + Duration::days(7);
        return Some(next_monday + Duration::days(target as i64));
    }
    let ahead = (target + 7 - weekday_index(today.weekday())) % 7;
    Some(today + Duration::days(ahead as i64))
}

fn correct_date_field(obj: &mut Map<String, Value>, key: &str, target: NaiveDate) {
    let Some(raw) = obj.get(key).and_then(|v| v.as_str()) else {
        return;
    };
    let Some(current) = parse_date_arg(Some(raw)) else {
        return;
    };
    if weekday_index(current.weekday()) == weekday_index(target.weekday()) {
        return;
    }
    if (current - target).num_days().abs() <= 7 {
        obj.insert(
            key.to_string(),
            Value::String(target.format("%Y-%m-%d").to_string()),
        );
    }
}

/// `date_from`/`date_to` describe the tasks' CURRENT dates, not the target.
/// Weak models copy the destination new_start_date into them, so a request
/// like "move the reading list to 2027-11-11" matched only tasks already on
/// 2027-11-11 and moved nothing. When another scope filter is present and the
/// user named no source-date restriction, drop source filters that merely
/// echo the destination.
fn sanitize_bulk_reschedule_args(obj: &mut Map<String, Value>, message: &str) {
    let non_empty = |key: &str| {
        obj.get(key)
            .and_then(|v| v.as_str())
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
    };
    let has_other_scope = non_empty("list_name")
        || non_empty("list_id")
        || non_empty("query")
        || obj
            .get("undated")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
    if !has_other_scope {
        return;
    }
    let lower = message.to_lowercase();
    if let Ok(source_re) = regex::Regex::new(
        r"(?i)\b(?:from|on|due|scheduled|before|after|between|until|overdue|earlier|later|spanning|starting|ending)\b",
    ) {
        if source_re.is_match(&lower) {
            return;
        }
    }
    let dest_start = obj.get("new_start_date").and_then(|v| v.as_str());
    let dest_due = obj.get("new_due_date").and_then(|v| v.as_str());
    let echoes_dest = |key: &str| {
        obj.get(key)
            .and_then(|v| v.as_str())
            .map(|v| Some(v) == dest_start || Some(v) == dest_due)
            .unwrap_or(false)
    };
    let drop_from = echoes_dest("date_from");
    let drop_to = echoes_dest("date_to");
    if drop_from {
        obj.remove("date_from");
    }
    if drop_to {
        obj.remove("date_to");
    }
}

fn week_range_for_message(message: &str) -> Option<(NaiveDate, NaiveDate)> {
    let lower = message.to_lowercase();
    let next = regex::Regex::new(r"(?i)\bnext\s+week\b").ok()?;
    let this = regex::Regex::new(r"(?i)\bthis\s+week\b").ok()?;
    let is_next = next.is_match(&lower);
    if !is_next && !this.is_match(&lower) {
        return None;
    }
    let explicit = regex::Regex::new(
        r"\b\d{4}-\d{2}-\d{2}\b|\b(?:jan(?:uary)?|feb(?:ruary)?|mar(?:ch)?|apr(?:il)?|may|jun(?:e)?|jul(?:y)?|aug(?:ust)?|sep(?:t|tember)?|oct(?:ober)?|nov(?:ember)?|dec(?:ember)?)\b",
    )
    .ok()?;
    if explicit.is_match(&lower) {
        return None;
    }
    let today = Utc::now().date_naive();
    let this_monday = today - Duration::days(weekday_index(today.weekday()) as i64);
    let start = if is_next {
        this_monday + Duration::days(7)
    } else {
        this_monday
    };
    let end = start + Duration::days(6);
    // "next week Monday/Friday" means that one day in the target week.
    let weekday_re = regex::Regex::new(
        r"(?i)\b(?:mon(?:day)?|tue(?:s|sday)?|wed(?:s|nesday)?|thu(?:r|rs|rsday)?|fri(?:day)?|sat(?:urday)?|sun(?:day)?)\b",
    )
    .ok()?;
    let mut names = Vec::new();
    for m in weekday_re.find_iter(&lower) {
        if let Some(idx) = weekday_from_token(m.as_str()) {
            if !names.contains(&idx) {
                names.push(idx);
            }
        }
    }
    if names.len() == 1 {
        let day = start + Duration::days(names[0] as i64);
        return Some((day, day));
    }
    if names.len() > 1 {
        return None;
    }
    Some((start, end))
}

fn month_number(token: &str) -> Option<u32> {
    match token.to_ascii_lowercase().as_str() {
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

fn explicit_date_tokens(message: &str) -> Vec<(usize, usize, NaiveDate)> {
    let mut found: Vec<(usize, usize, NaiveDate)> = Vec::new();
    let month = r"(?:jan(?:uary)?|feb(?:ruary)?|mar(?:ch)?|apr(?:il)?|may|jun(?:e)?|jul(?:y)?|aug(?:ust)?|sep(?:t|tember)?|oct(?:ober)?|nov(?:ember)?|dec(?:ember)?)";
    let iso = regex::Regex::new(r"\b(\d{4})-(\d{1,2})-(\d{1,2})\b").ok();
    if let Some(re) = iso {
        for caps in re.captures_iter(message) {
            let Some(m) = caps.get(0) else { continue };
            let y = caps.get(1).and_then(|v| v.as_str().parse::<i32>().ok());
            let mo = caps.get(2).and_then(|v| v.as_str().parse::<u32>().ok());
            let d = caps.get(3).and_then(|v| v.as_str().parse::<u32>().ok());
            if let (Some(y), Some(mo), Some(d)) = (y, mo, d) {
                if let Some(date) = NaiveDate::from_ymd_opt(y, mo, d) {
                    found.push((m.start(), m.end(), date));
                }
            }
        }
    }
    let day_month_year = regex::Regex::new(&format!(
        r"(?i)\b(\d{{1,2}})(?:st|nd|rd|th)?\s+({month})\s+(\d{{4}})\b"
    ))
    .ok();
    if let Some(re) = day_month_year {
        for caps in re.captures_iter(message) {
            let Some(m) = caps.get(0) else { continue };
            let d = caps.get(1).and_then(|v| v.as_str().parse::<u32>().ok());
            let mo = caps.get(2).and_then(|v| month_number(v.as_str()));
            let y = caps.get(3).and_then(|v| v.as_str().parse::<i32>().ok());
            if let (Some(y), Some(mo), Some(d)) = (y, mo, d) {
                if let Some(date) = NaiveDate::from_ymd_opt(y, mo, d) {
                    found.push((m.start(), m.end(), date));
                }
            }
        }
    }
    let month_day_year = regex::Regex::new(&format!(
        r"(?i)\b({month})\s+(\d{{1,2}})(?:st|nd|rd|th)?,?\s+(\d{{4}})\b"
    ))
    .ok();
    if let Some(re) = month_day_year {
        for caps in re.captures_iter(message) {
            let Some(m) = caps.get(0) else { continue };
            let mo = caps.get(1).and_then(|v| month_number(v.as_str()));
            let d = caps.get(2).and_then(|v| v.as_str().parse::<u32>().ok());
            let y = caps.get(3).and_then(|v| v.as_str().parse::<i32>().ok());
            if let (Some(y), Some(mo), Some(d)) = (y, mo, d) {
                if let Some(date) = NaiveDate::from_ymd_opt(y, mo, d) {
                    found.push((m.start(), m.end(), date));
                }
            }
        }
    }
    found.sort_by_key(|(start, end, _)| (*start, *end));
    found.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
    found
}

fn explicit_date_ranges(message: &str) -> Vec<(NaiveDate, NaiveDate)> {
    let tokens = explicit_date_tokens(message);
    let mut ranges = Vec::new();
    let connector = regex::Regex::new(r"(?i)\b(?:to|until|through|till)\b").ok();
    let Some(connector) = connector else {
        return ranges;
    };
    for pair in tokens.windows(2) {
        let (start1, end1, d1) = pair[0];
        let (start2, _, d2) = pair[1];
        if start2 < end1 || end1 > message.len() || start2 > message.len() {
            continue;
        }
        let between = &message[end1..start2];
        if connector.is_match(between) && d2 >= d1 {
            ranges.push((d1, d2));
        }
    }
    ranges
}

/// An explicit date range in the user's message is authoritative: models were
/// computing the inclusive end off by one (22 Mar to 2 Apr landing on 3 Apr).
/// When the created task's start matches a stated range, stamp both dates and
/// the exact inclusive day count so `duration_days` cannot drift them again.
fn apply_explicit_date_ranges(obj: &mut Map<String, Value>, message: &str) {
    let ranges = explicit_date_ranges(message);
    if ranges.is_empty() {
        return;
    }
    let raw_start = obj
        .get("start_date")
        .and_then(|v| v.as_str())
        .and_then(|s| parse_date_arg(Some(s)));
    let Some(start) = raw_start else {
        return;
    };
    let Some((pair_start, pair_end)) = ranges.iter().find(|(a, _)| *a == start) else {
        return;
    };
    let days = (*pair_end - *pair_start).num_days() + 1;
    obj.insert(
        "start_date".to_string(),
        json!(pair_start.format("%Y-%m-%d").to_string()),
    );
    obj.insert(
        "due_date".to_string(),
        json!(pair_end.format("%Y-%m-%d").to_string()),
    );
    obj.insert("duration_days".to_string(), json!(days));
}

fn normalize_tool_args_for_message(tool: &str, args: &mut Value, message: &str) {
    let Some(obj) = args.as_object_mut() else {
        return;
    };
    if matches!(tool, "create_task" | "add_event") {
        apply_explicit_date_ranges(obj, message);
    }
    if tool == "batch_create_tasks" {
        if let Some(items) = obj.get_mut("tasks").and_then(|v| v.as_array_mut()) {
            for item in items {
                if let Some(item_obj) = item.as_object_mut() {
                    apply_explicit_date_ranges(item_obj, message);
                }
            }
        }
    }
    if tool == "reschedule_matching_tasks" {
        sanitize_bulk_reschedule_args(obj, message);
    }
    if tool == "list_tasks_by_date_range" {
        if let Some((from, to)) = week_range_for_message(message) {
            obj.insert(
                "date_from".to_string(),
                Value::String(from.format("%Y-%m-%d").to_string()),
            );
            obj.insert(
                "date_to".to_string(),
                Value::String(to.format("%Y-%m-%d").to_string()),
            );
        }
    }
    let Some(target) = weekday_target_date(message) else {
        return;
    };
    match tool {
        "reschedule_task" | "reschedule_matching_tasks" => {
            correct_date_field(obj, "new_start_date", target);
            correct_date_field(obj, "new_due_date", target);
        }
        "create_task" | "add_event" => {
            correct_date_field(obj, "start_date", target);
            correct_date_field(obj, "due_date", target);
        }
        "update_task" => {
            if let Some(fields) = obj.get_mut("fields").and_then(|v| v.as_object_mut()) {
                correct_date_field(fields, "start_date", target);
                correct_date_field(fields, "due_date", target);
            }
            correct_date_field(obj, "start_date", target);
            correct_date_field(obj, "due_date", target);
        }
        "list_tasks_by_date_range" | "delete_matching_tasks" => {
            correct_date_field(obj, "date_from", target);
            correct_date_field(obj, "date_to", target);
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Public entry point
// ---------------------------------------------------------------------------

/// Execute a round of core tool calls, returning one `role: "tool"` message per
/// executed call (some tools emit more than one). Content is always a JSON
/// string, matching the Python backend.
#[allow(dead_code)]
pub(crate) async fn execute_tool_calls(
    state: &AppState,
    user_id: Uuid,
    tool_calls: &[Value],
) -> Vec<Value> {
    execute_tool_calls_outcome(state, user_id, tool_calls)
        .await
        .0
}

/// Outcome-aware variant of [`execute_tool_calls`]. The returned bool is true
/// when at least one mutating tool call actually committed (a payload with no
/// `error`), so the turn runner can tell a real side effect from a failed call
/// that the model might still narrate as success. Each successful mutation also
/// publishes the per-user change event an HTTP mutation would, so `GET
/// /api/events` fans it out to the same tab, other tabs and other devices.
pub(crate) async fn execute_tool_calls_outcome(
    state: &AppState,
    user_id: Uuid,
    tool_calls: &[Value],
) -> (Vec<Value>, bool) {
    execute_tool_calls_outcome_guarded(state, user_id, tool_calls, false, false, None).await
}

/// Message-aware variant: when the user message is a scoped bulk reschedule,
/// a hallucinated single-task `reschedule_task` call is refused with a pointer
/// to `reschedule_matching_tasks` instead of moving one task and leaving the
/// rest behind. The model then gets a chance to retry with the right tool.
pub(crate) async fn execute_tool_calls_outcome_for_message(
    state: &AppState,
    user_id: Uuid,
    tool_calls: &[Value],
    user_message: &str,
) -> (Vec<Value>, bool) {
    execute_tool_calls_outcome_guarded(
        state,
        user_id,
        tool_calls,
        crate::ai_tools::wants_bulk_reschedule(user_message),
        crate::ai_tools::blocks_destructive_tools(user_message),
        Some(user_message),
    )
    .await
}

async fn execute_tool_calls_outcome_guarded(
    state: &AppState,
    user_id: Uuid,
    tool_calls: &[Value],
    block_single_reschedule: bool,
    block_unconfirmed_delete: bool,
    user_message: Option<&str>,
) -> (Vec<Value>, bool) {
    let truncated = tool_calls.len() > MAX_TOOL_CALLS_PER_ROUND;
    let calls = if truncated {
        &tool_calls[..MAX_TOOL_CALLS_PER_ROUND]
    } else {
        tool_calls
    };

    let mut results: Vec<Value> = Vec::new();
    let mut action_succeeded = false;
    let ee_names = crate::ai_tools::ee_tool_names();
    // Titles this turn already changed. The model used to answer "mark dentist
    // as done" by calling complete_task once per same-named task, so the user
    // saw a second appointment silently completed. Guard is server side: a
    // second mutation of the same title in one turn is refused, not executed.
    let mut mutated_titles: Vec<String> = Vec::new();
    // Titles created in this turn. Asking for a task "for 10 days" used to emit
    // the same title again on each day; a second create of a title that this
    // same request already created is that mistake, so it is refused.
    let mut created_titles: Vec<String> = Vec::new();
    let allow_multi_watchlist = user_message
        .map(crate::ai_tools::allows_multiple_watchlist_adds)
        .unwrap_or(true);
    let mut watchlist_added = false;

    for tc in calls {
        let call_id = tc.get("id").cloned().unwrap_or(Value::Null);
        let fn_obj = tc.get("function");
        let name = fn_obj
            .and_then(|f| f.get("name"))
            .and_then(|n| n.as_str())
            .unwrap_or("");
        let args_raw = fn_obj
            .and_then(|f| f.get("arguments"))
            .and_then(|a| a.as_str())
            .unwrap_or("{}");
        let mut args: Value = match serde_json::from_str::<Value>(args_raw) {
            Ok(v) if v.is_object() => v,
            Ok(_) => {
                // Python calls `args.get(...)` on the parsed value; a non-dict
                // raises and is reported as a generic handler failure.
                let payload = obj_str(&json!({
                    "error": format!("The operation failed (tool: {name})"),
                    "retryable": false,
                }));
                results.push(tool_message(call_id, Value::String(payload)));
                continue;
            }
            Err(_) => {
                results.push(tool_message(
                    call_id,
                    Value::String("Invalid arguments".to_string()),
                ));
                continue;
            }
        };

        if block_single_reschedule && name == "reschedule_task" {
            results.push(tool_message(
                call_id,
                Value::String(obj_str(&json!({
                    "error": "This is a scoped multi-task move, not a single task. Do not call reschedule_task. Call reschedule_matching_tasks ONCE with the scope filters (list_name, date_from/date_to, query, or undated=true) and new_start_date (plus new_due_date only if different). It moves only open tasks by default and returns rescheduled_count and titles.",
                    "use_tool": "reschedule_matching_tasks",
                    "retryable": true,
                }))),
            ));
            continue;
        }
        if block_unconfirmed_delete && crate::ai_tools::is_destructive_tool(name) {
            results.push(tool_message(
                call_id,
                Value::String(obj_str(&json!({
                    "error": "Deletion requires explicit user confirmation in a later turn. Do NOT delete anything yet. Reply listing the exact item title(s) you would delete and ask the user to confirm (for example: 'Should I delete ...?'). Only call the delete tool after the user replies yes/confirm.",
                    "confirmation_required": true,
                    "retryable": false,
                }))),
            ));
            continue;
        }
        if let Some(message) = user_message {
            normalize_tool_args_for_message(name, &mut args, message);
        }
        if name == "add_watchlist_item" && !allow_multi_watchlist && watchlist_added {
            results.push(tool_message(
                call_id,
                Value::String(obj_str(&json!({
                    "skipped": true,
                    "error": "Only one watchlist item was added for this request. search_titles can return several similar titles; pick the single best exact match and do not add every result.",
                }))),
            ));
            continue;
        }
        let resource = crate::ai_tools::mutation_resource(name);
        // Refuse a second change to the same title within one turn (see
        // `mutated_titles`). Applies only to single-task mutation tools; batch
        // tools and anything not title-addressable are untouched.
        let mut guarded_title: Option<String> = None;
        if matches!(name, "complete_task" | "delete_task") {
            let raw = args
                .get("task_id")
                .or_else(|| args.get("task_title"))
                .cloned()
                .unwrap_or(Value::Null);
            if let Some(title) = peek_task_title(state, user_id, &raw).await {
                if mutated_titles
                    .iter()
                    .any(|m| m.eq_ignore_ascii_case(&title))
                {
                    results.push(tool_message(
                        call_id,
                        Value::String(obj_str(&json!({
                            "skipped": true,
                            "duplicate_title": title,
                            "note": "A task with this title was already changed in this request. Same-named tasks were left alone. Tell the user exactly which task was changed.",
                        }))),
                    ));
                    continue;
                }
                guarded_title = Some(title);
            }
        }
        if name == "create_task" {
            let title = arg_str(&args, "title").unwrap_or("").trim().to_lowercase();
            if !title.is_empty() && created_titles.contains(&title) {
                results.push(tool_message(
                    call_id,
                    Value::String(obj_str(&json!({
                        "skipped": true,
                        "duplicate_title": arg_str(&args, "title").unwrap_or(""),
                        "note": "This title was already created in this request. A duration or a period belongs on ONE task (start_date plus due_date, or duration_days); do not create one task per day. Tell the user the single task you created and the dates it spans.",
                    }))),
                ));
                continue;
            }
        }
        let is_write = resource.is_some() || ee_names.iter().any(|n| n == name);
        match dispatch(state, user_id, name, &args).await {
            Ok(payloads) => {
                let committed = payloads.iter().any(|p| !payload_is_error(p));
                if committed {
                    if name == "add_watchlist_item" {
                        watchlist_added = true;
                    }
                    if name == "create_task" {
                        let title = arg_str(&args, "title").unwrap_or("").trim().to_lowercase();
                        if !title.is_empty() {
                            created_titles.push(title);
                        }
                    }
                    if let Some(title) = guarded_title {
                        mutated_titles.push(title);
                    }
                    if let Some(res) = resource {
                        state.events.publish(user_id, res);
                    } else if is_write {
                        // EE tools are mapped by the extension crate; a generic
                        // signal still lets the client refresh every view.
                        state.events.publish(user_id, "sync");
                    }
                }
                if committed && is_write {
                    action_succeeded = true;
                }
                for payload in payloads {
                    results.push(tool_message(call_id.clone(), Value::String(payload)));
                }
            }
            Err(err) => {
                tracing::warn!(tool = name, error = %err, "tool call failed");
                let payload = obj_str(&json!({
                    "error": format!("The operation failed (tool: {name})"),
                    "retryable": false,
                }));
                results.push(tool_message(call_id, Value::String(payload)));
            }
        }
    }

    for r in &mut results {
        if let Some(Value::String(s)) = r.get_mut("content") {
            if s.chars().count() > TOOL_RESULT_MAX_CHARS {
                let cut: String = s.chars().take(TOOL_RESULT_MAX_CHARS).collect();
                *s = format!("{cut}\n...(truncated)");
            }
        }
    }

    if truncated {
        let last_id = calls
            .last()
            .and_then(|c| c.get("id"))
            .cloned()
            .unwrap_or(Value::Null);
        let payload = obj_str(&json!({
            "error": format!(
                "Tool-call cap reached ({MAX_TOOL_CALLS_PER_ROUND}). Stop calling tools now and summarize what was done for the user. No further tool calls were executed."
            ),
            "retryable": false,
        }));
        results.push(tool_message(last_id, Value::String(payload)));
    }

    (results, action_succeeded)
}

/// True when a tool result payload carries a non-null `error` field. Non-JSON
/// payloads (the "Invalid arguments" fallback) count as failures.
fn payload_is_error(payload: &str) -> bool {
    match serde_json::from_str::<Value>(payload) {
        Ok(Value::Object(obj)) => obj.get("error").map(|e| !e.is_null()).unwrap_or(false),
        _ => true,
    }
}

fn tool_message(call_id: Value, content: Value) -> Value {
    json!({ "tool_call_id": call_id, "role": "tool", "content": content })
}

// ---------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------

async fn dispatch(state: &AppState, user_id: Uuid, name: &str, args: &Value) -> ToolResult {
    match name {
        "search_tasks" => tool_search_tasks(state, user_id, args).await,
        "create_task" => tool_create_task(state, user_id, args).await,
        "update_task" => tool_update_task(state, user_id, args).await,
        "delete_task" => tool_delete_task(state, user_id, args).await,
        "batch_delete_tasks" => tool_batch_delete_tasks(state, user_id, args).await,
        "delete_matching_tasks" => tool_delete_matching_tasks(state, user_id, args).await,
        "get_task_details" => tool_get_task_details(state, user_id, args).await,
        "link_tasks" => tool_link_tasks(state, user_id, args).await,
        "check_calendar" => tool_check_calendar(state, user_id, args).await,
        "suggest_subtasks" => tool_suggest_subtasks(state, user_id, args).await,
        "detect_conflicts" => tool_detect_conflicts(state, user_id, args).await,
        "reschedule_task" => tool_reschedule_task(state, user_id, args).await,
        "reschedule_matching_tasks" => tool_reschedule_matching_tasks(state, user_id, args).await,
        "list_tasks_by_date_range" => tool_list_tasks_by_date_range(state, user_id, args).await,
        "suggest_best_time" => tool_suggest_best_time(state, user_id, args).await,
        "get_upcoming_deadlines" => tool_get_upcoming_deadlines(state, user_id, args).await,
        "batch_create_tasks" => tool_batch_create_tasks(state, user_id, args).await,
        "add_event" => tool_add_event(state, user_id, args).await,
        "cancel_task_by_keywords" => tool_cancel_task_by_keywords(state, user_id, args).await,
        "get_subtasks" => tool_get_subtasks(state, user_id, args).await,
        "create_subtask" => tool_create_subtask(state, user_id, args).await,
        "update_subtask" => tool_update_subtask(state, user_id, args).await,
        "delete_subtask" => tool_delete_subtask(state, user_id, args).await,
        "reorder_subtasks" => tool_reorder_subtasks(state, user_id, args).await,
        "convert_description_to_subtasks" => {
            tool_convert_description_to_subtasks(state, user_id, args).await
        }
        "convert_subtasks_to_description" => {
            tool_convert_subtasks_to_description(state, user_id, args).await
        }
        "complete_task" => tool_complete_task(state, user_id, args).await,
        "rename_task" => tool_rename_task(state, user_id, args).await,
        "duplicate_task" => tool_duplicate_task(state, user_id, args).await,
        "list_tags" => tool_list_tags(state, user_id).await,
        "add_tag_to_task" => tool_add_tag_to_task(state, user_id, args).await,
        "get_task_stats" => tool_get_task_stats(state, user_id).await,
        "restore_task" => tool_restore_task(state, user_id, args).await,
        "create_list" => tool_create_list(state, user_id, args).await,
        "list_lists" => tool_list_lists(state, user_id).await,
        "list_sections" => tool_list_sections(state, user_id, args).await,
        "rename_list" => tool_rename_list(state, user_id, args).await,
        "delete_list" => tool_delete_list(state, user_id, args).await,
        "organize_timeline_into_sections" => {
            let force = arg_bool(args, "force");
            let provider = arg_str(args, "provider").map(|s| s.to_string());
            let explicit_id = arg_str(args, "list_id")
                .filter(|s| !s.is_empty())
                .and_then(|s| Uuid::parse_str(s).ok());
            // Scope resolution: an explicit list_id wins, then a `list_name`,
            // else None which organizes EVERY dated task (the unfiltered
            // timeline). A named list organizes only that list's own scope.
            let list_id = if explicit_id.is_some() {
                explicit_id
            } else if let Some(name) = arg_str(args, "list_name").filter(|s| !s.trim().is_empty()) {
                let mut tx = begin(state, user_id).await?;
                let resolved = resolve_list_id_by_name(&mut *tx, user_id, name)
                    .await
                    .map_err(db_err)?;
                tx.commit().await.map_err(db_err)?;
                resolved
            } else {
                None
            };
            match board_sections::svc_organize_timeline(
                state,
                user_id,
                provider,
                force,
                list_id,
                &HeaderMap::new(),
            )
            .await
            {
                Ok(value) => ok1(obj_str(&value)),
                Err(err) => Err(err),
            }
        }
        "search_titles" => tool_search_titles(state, args).await,
        "list_watchlist" => tool_list_watchlist(state, user_id, args).await,
        "add_watchlist_item" => tool_add_watchlist_item(state, user_id, args).await,
        "update_watchlist_item" => tool_update_watchlist_item(state, user_id, args).await,
        "remove_watchlist_item" => tool_remove_watchlist_item(state, user_id, args).await,
        "list_habits" => tool_list_habits(state, user_id).await,
        "create_habit" => tool_create_habit(state, user_id, args).await,
        "update_habit" => tool_update_habit(state, user_id, args).await,
        "delete_habit" => tool_delete_habit(state, user_id, args).await,
        "toggle_habit_log" => tool_toggle_habit_log(state, user_id, args).await,
        "get_habit_logs" => tool_get_habit_logs(state, user_id, args).await,
        _ => {
            if let Some(result) = crate::vault::ai_call(state, user_id, name, args).await {
                return result;
            }
            if let Some(result) = crate::ai_tools::ee_dispatch(state, user_id, name, args).await {
                return result;
            }
            ok1(obj_str(&json!({
                "error": format!("Unknown tool: {name} (If you still have trouble, please open a new chat.)"),
            })))
        }
    }
}

// ---------------------------------------------------------------------------
// Small argument/format helpers
// ---------------------------------------------------------------------------

fn obj_str(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "{}".to_string())
}

fn ok1(payload: String) -> ToolResult {
    Ok(vec![payload])
}

fn ok_obj(v: Value) -> ToolResult {
    ok1(obj_str(&v))
}

fn db_err(err: sqlx::Error) -> ApiError {
    ApiError::Internal(format!("database error: {err}"))
}

async fn begin(
    state: &AppState,
    user_id: Uuid,
) -> Result<sqlx::Transaction<'_, sqlx::Postgres>, ApiError> {
    let mut tx = state.pool.begin().await.map_err(db_err)?;
    db::set_rls_user(&mut *tx, user_id, "")
        .await
        .map_err(db_err)?;
    Ok(tx)
}

/// Which task would this argument mutate? Used to refuse a second change to a
/// same-named task inside one turn, before anything is written.
async fn peek_task_title(state: &AppState, user_id: Uuid, raw: &Value) -> Option<String> {
    if raw.is_null() {
        return None;
    }
    let mut tx = state.pool.begin().await.ok()?;
    db::set_rls_user(&mut tx, user_id, "").await.ok()?;
    let id = resolve_task_id(&mut tx, user_id, raw).await.ok()??;
    let title = sql_query_scalar!(
        String,
        "SELECT title FROM tasks WHERE id = $1 AND user_id = $2 AND deleted_at IS NULL",
    )
    .bind(id)
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await
    .ok()??;
    let _ = tx.rollback().await;
    Some(title)
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(|v| v.as_str())
}

fn arg_bool(args: &Value, key: &str) -> bool {
    args.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
}

fn arg_i64(args: &Value, key: &str) -> Option<i64> {
    args.get(key).and_then(|v| v.as_i64())
}

/// Parse a `YYYY-MM-DD` date argument, returning `None` on junk.
fn parse_date_arg(value: Option<&str>) -> Option<NaiveDate> {
    let raw = value?;
    if let Some(parsed) = task::parse_date(Some(raw)) {
        return Some(parsed);
    }
    // The model used to do its own weekday arithmetic ("Friday" landing on a
    // Saturday) and to pass bare words like "friday" through as a date, which
    // silently failed to parse and left the task untouched. Resolve the common
    // human phrases here, server side, so the outcome never depends on the
    // model counting days.
    parse_relative_date(raw, crate::compat::Utc::now().date_naive())
}

/// Normalise a `date_from`/`date_to` pair. A single bound means that one day
/// ("what do I have tomorrow" often sends only `date_from`), reversed bounds
/// are swapped, and a missing pair stays `(None, None)` so the caller can
/// answer with a helpful error instead of a silently empty list.
fn normalized_range(args: &Value) -> (Option<NaiveDate>, Option<NaiveDate>) {
    let from = parse_date_arg(arg_str(args, "date_from"));
    let to = parse_date_arg(arg_str(args, "date_to"));
    match (from, to) {
        (Some(a), Some(b)) if a <= b => (Some(a), Some(b)),
        (Some(a), Some(b)) => (Some(b), Some(a)),
        (Some(a), None) => (Some(a), Some(a)),
        (None, Some(b)) => (Some(b), Some(b)),
        (None, None) => (None, None),
    }
}

/// Resolve "today", "tomorrow", a bare weekday ("friday", "next friday") and
/// simple offsets ("in 3 days", "+3", "-2") relative to `today`.
fn parse_relative_date(raw: &str, today: NaiveDate) -> Option<NaiveDate> {
    let s = raw
        .trim()
        .to_lowercase()
        .trim_end_matches('.')
        .trim()
        .to_string();
    if s.is_empty() {
        return None;
    }
    match s.as_str() {
        "today" | "tonight" => return Some(today),
        "tomorrow" | "tmrw" | "tmr" | "tomorow" => return Some(today + Duration::days(1)),
        "yesterday" => return Some(today - Duration::days(1)),
        "day after tomorrow" => return Some(today + Duration::days(2)),
        _ => {}
    }
    if let Some(days) = parse_day_offset(&s) {
        return Some(today + Duration::days(days));
    }
    let word = s
        .strip_prefix("next ")
        .or_else(|| s.strip_prefix("this "))
        .or_else(|| s.strip_prefix("coming "))
        .unwrap_or(&s)
        .trim();
    let target = match word {
        "monday" | "mon" => crate::compat::Weekday::Mon,
        "tuesday" | "tue" | "tues" => crate::compat::Weekday::Tue,
        "wednesday" | "wed" => crate::compat::Weekday::Wed,
        "thursday" | "thu" | "thur" | "thurs" => crate::compat::Weekday::Thu,
        "friday" | "fri" => crate::compat::Weekday::Fri,
        "saturday" | "sat" => crate::compat::Weekday::Sat,
        "sunday" | "sun" => crate::compat::Weekday::Sun,
        _ => return None,
    };
    // Upcoming occurrence, today included: "push it to Friday" on a Monday is
    // this week's Friday. A negative distance means the day already passed, so
    // take the next one.
    let mut delta =
        (target.num_days_from_monday() as i64) - (today.weekday().num_days_from_monday() as i64);
    if delta < 0 {
        delta += 7;
    }
    Some(today + Duration::days(delta))
}

/// "in 3 days", "+3", "-2", "3 days from now" -> day offset.
fn parse_day_offset(s: &str) -> Option<i64> {
    let stripped = s
        .strip_prefix("in ")
        .or_else(|| s.strip_prefix("after "))
        .unwrap_or(s);
    let stripped = stripped
        .trim_end_matches(" from now")
        .trim_end_matches(" from today")
        .trim_end_matches(" days")
        .trim_end_matches(" day")
        .trim();
    let numeric = stripped.strip_prefix('+').unwrap_or(stripped);
    numeric.parse::<i64>().ok()
}

/// Tolerantly parse a clock time: "14:00", "14:00:00", "2pm" -> 14:00, "9" -> 09:00.
fn parse_time_arg(value: Option<&str>) -> Option<NaiveTime> {
    let raw = value?;
    let compact: String = raw
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| *c != ' ')
        .collect();
    if compact.is_empty() {
        return None;
    }
    let re = regex::Regex::new(r"^(\d{1,2})(?::(\d{2}))?(?::(\d{2}))?(am|pm)?$").ok()?;
    let caps = re.captures(&compact)?;
    let mut hour: u32 = caps.get(1)?.as_str().parse().ok()?;
    let minute: u32 = caps
        .get(2)
        .map(|m| m.as_str().parse().ok())
        .unwrap_or(Some(0))?;
    let second: u32 = caps
        .get(3)
        .map(|m| m.as_str().parse().ok())
        .unwrap_or(Some(0))?;
    let ampm = caps.get(4).map(|m| m.as_str());
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    if let Some(ap) = ampm {
        if hour < 1 || hour > 12 {
            return None;
        }
        if ap == "pm" && hour != 12 {
            hour += 12;
        } else if ap == "am" && hour == 12 {
            hour = 0;
        }
    }
    NaiveTime::from_hms_opt(hour, minute, second)
}

/// Tolerantly parse a task/list id: whitespace and hyphens are stripped and the
/// remaining 32 hex chars must form a valid UUID.
fn safe_uuid(value: &Value) -> Option<Uuid> {
    if value.is_null() {
        return None;
    }
    let raw = match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    safe_uuid_str(&raw)
}

fn safe_uuid_str(raw: &str) -> Option<Uuid> {
    let compact: String = raw
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    if compact.len() != 32 {
        return None;
    }
    Uuid::parse_str(&compact).ok()
}

/// Resolve a `task_id` that the model may have filled with a title instead of
/// the UUID returned by `search_tasks`. Live models occasionally pass the
/// human-readable title directly, which used to fail the whole tool call and
/// leave the user with no change. Try an exact title match first, then fall
/// back to the task search ranking.
async fn resolve_task_id(
    conn: &mut PgConnection,
    user_id: Uuid,
    raw: &Value,
) -> Result<Option<Uuid>, ApiError> {
    if let Some(id) = safe_uuid(raw) {
        return Ok(Some(id));
    }
    let Some(title) = raw.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    // Prefer a top-level task over a subtask with the same title: moving or
    // completing a subtask when the user meant the parent looks like nothing
    // happened in the main list. Within that, prefer the exact same spelling
    // and then the NEWEST task: people say "dentist" for the appointment they
    // just created, and resolving to a months-old namesake made every later
    // edit land on a task the user was not looking at.
    let exact = sql_query_scalar!(Uuid,
        "SELECT id FROM tasks WHERE user_id = $1 AND deleted_at IS NULL \
         AND parent_task_id IS NULL AND lower(title) = lower($2) \
         ORDER BY (title = $2) DESC, (recurrence_parent_id IS NOT NULL) ASC, created_at DESC LIMIT 1",
    )
    .bind(user_id)
    .bind(title)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db_err)?;
    if exact.is_some() {
        return Ok(exact);
    }
    let exact = sql_query_scalar!(Uuid,
        "SELECT id FROM tasks WHERE user_id = $1 AND deleted_at IS NULL \
         AND lower(title) = lower($2) \
         ORDER BY (title = $2) DESC, (recurrence_parent_id IS NOT NULL) ASC, created_at DESC LIMIT 1",
    )
    .bind(user_id)
    .bind(title)
    .fetch_optional(&mut *conn)
    .await
    .map_err(db_err)?;
    if exact.is_some() {
        return Ok(exact);
    }
    // Partial title ("dentist" for "Dentist appointment"): newest title match
    // beats a fuzzy description match, which is how "delete dentist" used to
    // delete an unrelated older row.
    let partial = sql_query_scalar!(
        Uuid,
        "SELECT id FROM tasks WHERE user_id = $1 AND deleted_at IS NULL \
         AND parent_task_id IS NULL AND title ILIKE $2 \
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(user_id)
    .bind(format!("%{}%", title))
    .fetch_optional(&mut *conn)
    .await
    .map_err(db_err)?;
    if partial.is_some() {
        return Ok(partial);
    }
    let hits = task::search_tasks(&mut *conn, user_id, title, 1)
        .await
        .map_err(db_err)?;
    Ok(hits.first().map(|(task, _)| task.id))
}

fn is_inbox_alias(name: Option<&str>) -> bool {
    match name {
        Some(n) => {
            let t = n.trim().to_lowercase();
            !t.is_empty() && INBOX_ALIASES.contains(&t.as_str())
        }
        None => false,
    }
}

fn desc_snippet(desc: Option<&str>) -> Value {
    let s: String = desc.unwrap_or("").chars().take(160).collect();
    if s.is_empty() {
        Value::Null
    } else {
        Value::String(s)
    }
}

/// Serialize a payload embedding a list, trimming whole entries so it always
/// fits the budget and stays valid JSON. Adds `truncated`/`omitted` when cut.
fn bounded_list_payload(
    fields: Map<String, Value>,
    list_key: &str,
    items: Vec<Value>,
    budget: usize,
) -> String {
    let mut full = fields.clone();
    full.insert(list_key.to_string(), Value::Array(items.clone()));
    let serialized = serde_json::to_string(&Value::Object(full)).unwrap_or_default();
    if serialized.len() <= budget {
        return serialized;
    }

    let mut base = fields;
    base.remove(list_key);
    let mut empty = base.clone();
    empty.insert(list_key.to_string(), Value::Array(vec![]));
    let mut used = serde_json::to_string(&Value::Object(empty))
        .map(|s| s.len())
        .unwrap_or(0);

    let mut kept: Vec<Value> = Vec::new();
    for item in &items {
        let item_size = serde_json::to_string(item).map(|s| s.len()).unwrap_or(0) + 2;
        if used + item_size > budget {
            break;
        }
        kept.push(item.clone());
        used += item_size;
    }

    let omitted = items.len() - kept.len();
    let mut trimmed = base;
    trimmed.insert(list_key.to_string(), Value::Array(kept));
    trimmed.insert("truncated".to_string(), Value::Bool(true));
    trimmed.insert("omitted".to_string(), json!(omitted));
    serde_json::to_string(&Value::Object(trimmed)).unwrap_or_default()
}

fn compact_list_name(name: &str) -> String {
    name.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// Lowercase a list name and drop filler a model tends to add: leading "the"
/// and a trailing generic "list" ("the reading list" -> "reading"). Keeps the
/// caller's own words so exact/compact/substring precedence still works.
fn list_name_core(name: &str) -> String {
    let mut s = name.trim().to_lowercase();
    if let Some(rest) = s.strip_prefix("the ") {
        s = rest.trim().to_string();
    }
    if let Some(rest) = s.strip_suffix(" list") {
        s = rest.trim().to_string();
    }
    s
}

async fn resolve_list_id_by_name(
    conn: &mut PgConnection,
    user_id: Uuid,
    name: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    let needle = name.trim().to_lowercase();
    if needle.is_empty() {
        return Ok(None);
    }
    let core_needle = list_name_core(&needle);
    let compact_needle = compact_list_name(&needle);
    let compact_core_needle = compact_list_name(&core_needle);
    let rows = sql_query!("SELECT id, name FROM lists WHERE user_id = $1")
        .bind(user_id)
        .fetch_all(&mut *conn)
        .await?;
    let mut core_match: Option<Uuid> = None;
    let mut compact_match: Option<Uuid> = None;
    let mut compact_core_match: Option<Uuid> = None;
    let mut substring: Option<Uuid> = None;
    for row in &rows {
        let id: Uuid = row.try_get("id")?;
        let n: String = row.try_get("name")?;
        let normalized = n.trim().to_lowercase();
        if normalized == needle {
            return Ok(Some(id));
        }
        let core = list_name_core(&normalized);
        if !core_needle.is_empty() && core == core_needle && core_match.is_none() {
            core_match = Some(id);
        }
        let compact = compact_list_name(&normalized);
        if !compact_needle.is_empty() && compact == compact_needle && compact_match.is_none() {
            compact_match = Some(id);
        }
        let compact_core = compact_list_name(&core);
        if !compact_core_needle.is_empty()
            && compact_core == compact_core_needle
            && compact_core_match.is_none()
        {
            compact_core_match = Some(id);
        }
        if substring.is_none()
            && (!core_needle.is_empty() && core.contains(&core_needle)
                || normalized.contains(&needle))
        {
            substring = Some(id);
        }
    }
    Ok(core_match
        .or(compact_match)
        .or(compact_core_match)
        .or(substring))
}

#[derive(Debug, Clone)]
struct SectionInfo {
    id: Uuid,
    kind: String,
    title: String,
    list_id: Option<Uuid>,
    status: Option<String>,
    position: i32,
}

#[derive(Debug)]
enum SectionArg {
    Unspecified,
    Clear,
    Assigned(SectionInfo),
    NotFound {
        requested: String,
        available: Vec<String>,
    },
}

fn section_name_core(name: &str) -> String {
    let mut s = name.trim().to_lowercase();
    if let Some(rest) = s.strip_prefix("the ") {
        s = rest.trim().to_string();
    }
    for suffix in [" section", " column", " lane", " group"] {
        if let Some(rest) = s.strip_suffix(suffix) {
            let trimmed = rest.trim().to_string();
            if !trimmed.is_empty() {
                s = trimmed;
            }
            break;
        }
    }
    s
}

fn is_unsorted_section_alias(name: &str) -> bool {
    let raw = compact_list_name(name);
    let core = compact_list_name(&section_name_core(name));
    let aliases = [
        "unsorted",
        "none",
        "nosection",
        "unassigned",
        "unpinned",
        "notinsection",
    ];
    aliases.contains(&raw.as_str()) || aliases.contains(&core.as_str())
}

async fn load_sections(
    conn: &mut PgConnection,
    user_id: Uuid,
) -> Result<Vec<SectionInfo>, sqlx::Error> {
    let rows = sql_query!(
        "SELECT id, kind, title, list_id, status::text AS status, position \
         FROM board_sections WHERE user_id = $1 ORDER BY position, created_at",
    )
    .bind(user_id)
    .fetch_all(&mut *conn)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        out.push(SectionInfo {
            id: row.try_get("id")?,
            kind: row.try_get("kind")?,
            title: row.try_get("title")?,
            list_id: row.try_get("list_id")?,
            status: row.try_get("status")?,
            position: row.try_get("position")?,
        });
    }
    Ok(out)
}

fn pick_section(
    sections: &[SectionInfo],
    name: &str,
    kind_hint: Option<&str>,
    list_hint: Option<Uuid>,
) -> Option<SectionInfo> {
    let needle = name.trim().to_lowercase();
    if needle.is_empty() {
        return None;
    }
    let core_needle = section_name_core(&needle);
    let compact_needle = compact_list_name(&needle);
    let compact_core_needle = compact_list_name(&core_needle);
    let mut best: Option<(u32, u32, u32, &SectionInfo)> = None;
    for section in sections {
        if let Some(kind) = kind_hint {
            if !kind.trim().is_empty() && !section.kind.eq_ignore_ascii_case(kind.trim()) {
                continue;
            }
        }
        let normalized = section.title.trim().to_lowercase();
        let core = section_name_core(&normalized);
        let compact = compact_list_name(&normalized);
        let compact_core = compact_list_name(&core);
        let name_rank = if normalized == needle {
            0
        } else if !core_needle.is_empty() && core == core_needle {
            1
        } else if !compact_needle.is_empty() && compact == compact_needle {
            2
        } else if !compact_core_needle.is_empty() && compact_core == compact_core_needle {
            3
        } else if (!core_needle.is_empty()
            && (core.contains(&core_needle) || core_needle.contains(&core)))
            || normalized.contains(&needle)
            || needle.contains(&normalized)
        {
            4
        } else {
            continue;
        };
        let kind_rank = match section.kind.as_str() {
            "timeline" => 0,
            "board" => 1,
            "kanban" => 2,
            _ => 3,
        };
        let list_rank = match (list_hint, section.list_id) {
            (Some(a), Some(b)) if a == b => 0,
            (Some(_), None) => 1,
            (Some(_), Some(_)) => 3,
            (None, None) => 0,
            (None, Some(_)) => 1,
        };
        let score = (name_rank, kind_rank, list_rank);
        if best
            .as_ref()
            .map(|(br, bk, bl, _)| score < (*br, *bk, *bl))
            .unwrap_or(true)
        {
            best = Some((score.0, score.1, score.2, section));
        }
    }
    best.map(|(_, _, _, section)| section.clone())
}

/// Resolve a task's section argument. Accepts `section_name`,
/// `board_section_name`, `section`, `board_section_id` or `section_id`; a
/// null value or "Unsorted" clears the section pin.
async fn resolve_section_arg(
    conn: &mut PgConnection,
    user_id: Uuid,
    args: &Value,
    kind_hint: Option<&str>,
    list_hint: Option<Uuid>,
) -> Result<SectionArg, sqlx::Error> {
    for key in ["board_section_id", "section_id"] {
        if let Some(value) = args.get(key) {
            if value.is_null() {
                return Ok(SectionArg::Clear);
            }
            if let Some(raw) = value.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                if let Some(id) = safe_uuid_str(raw) {
                    let sections = load_sections(&mut *conn, user_id).await?;
                    return Ok(match sections.into_iter().find(|s| s.id == id) {
                        Some(section) => SectionArg::Assigned(section),
                        None => SectionArg::NotFound {
                            requested: raw.to_string(),
                            available: Vec::new(),
                        },
                    });
                }
                let name = raw.to_string();
                if is_unsorted_section_alias(&name) {
                    return Ok(SectionArg::Clear);
                }
                let sections = load_sections(&mut *conn, user_id).await?;
                return Ok(match pick_section(&sections, &name, kind_hint, list_hint) {
                    Some(section) => SectionArg::Assigned(section),
                    None => SectionArg::NotFound {
                        requested: name,
                        available: sections.iter().map(|s| s.title.clone()).collect(),
                    },
                });
            }
        }
    }
    for key in ["section_name", "board_section_name", "section"] {
        if let Some(value) = args.get(key) {
            if value.is_null() {
                return Ok(SectionArg::Clear);
            }
            if let Some(raw) = value.as_str().map(str::trim) {
                if raw.is_empty() {
                    continue;
                }
                if is_unsorted_section_alias(raw) {
                    return Ok(SectionArg::Clear);
                }
                let sections = load_sections(&mut *conn, user_id).await?;
                return Ok(match pick_section(&sections, raw, kind_hint, list_hint) {
                    Some(section) => SectionArg::Assigned(section),
                    None => SectionArg::NotFound {
                        requested: raw.to_string(),
                        available: sections.iter().map(|s| s.title.clone()).collect(),
                    },
                });
            }
        }
    }
    Ok(SectionArg::Unspecified)
}

async fn resolve_section_for_args(
    state: &AppState,
    user_id: Uuid,
    args: &Value,
    kind_hint: Option<&str>,
    list_hint: Option<Uuid>,
) -> Result<SectionArg, ApiError> {
    let mut tx = begin(state, user_id).await?;
    let outcome = resolve_section_arg(&mut *tx, user_id, args, kind_hint, list_hint)
        .await
        .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    Ok(outcome)
}

fn apply_section_to_request(req: &mut tasks::CreateTaskRequest, section: &SectionInfo) {
    if let Some(status) = section
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        req.status = status.to_string();
        req.board_section_id = None;
    } else {
        req.board_section_id = Some(section.id);
        if req.list_id.is_none() {
            req.list_id = section.list_id;
        }
    }
}

/// Push the shared search scope filters onto a query builder.
#[allow(clippy::too_many_arguments)]
fn push_scope(
    qb: &mut QueryBuilder<sqlx::Postgres>,
    date_from: Option<NaiveDate>,
    date_to: Option<NaiveDate>,
    priority_min: Option<i64>,
    priority_max: Option<i64>,
    resolved_list: Option<Uuid>,
    undated: bool,
    include_subtasks: bool,
    open_only: bool,
) {
    if open_only {
        qb.push(" AND status::text NOT IN ('done', 'cancelled')");
    }
    if let Some(df) = date_from {
        qb.push(" AND start_date >= ").push_bind(df);
    }
    if let Some(dt) = date_to {
        qb.push(" AND start_date <= ").push_bind(dt);
    }
    if let Some(m) = priority_min {
        qb.push(" AND priority >= ").push_bind(m);
    }
    if let Some(m) = priority_max {
        qb.push(" AND priority <= ").push_bind(m);
    }
    if let Some(l) = resolved_list {
        qb.push(" AND list_id = ").push_bind(l);
    }
    if undated {
        qb.push(" AND start_date IS NULL AND due_date IS NULL");
    }
    if !include_subtasks {
        qb.push(" AND parent_task_id IS NULL");
    }
}

/// Select the user's live tasks matching a scope, mirroring Python
/// `_scoped_tasks`. Returns the tasks, any unmatched list name and whether the
/// undated (Inbox) filter was applied.
#[allow(clippy::too_many_arguments)]
async fn scoped_tasks(
    conn: &mut PgConnection,
    user_id: Uuid,
    query: Option<&str>,
    date_from: Option<NaiveDate>,
    date_to: Option<NaiveDate>,
    list_id: Option<&str>,
    list_name: Option<&str>,
    undated: bool,
    limit: i64,
    include_subtasks: bool,
    open_only: bool,
) -> Result<(Vec<Task>, Option<String>, bool), sqlx::Error> {
    let mut qb: QueryBuilder<sqlx::Postgres> = QueryBuilder::new("SELECT ");
    qb.push(COLUMNS);
    qb.push(" FROM tasks WHERE user_id = ").push_bind(user_id);
    qb.push(" AND deleted_at IS NULL");
    if open_only {
        qb.push(" AND status::text NOT IN ('done', 'cancelled')");
    }
    if !include_subtasks {
        qb.push(" AND parent_task_id IS NULL");
    }
    let needle = query.map(|q| q.trim().to_string()).unwrap_or_default();
    if !needle.is_empty() {
        let like = format!("%{needle}%");
        qb.push(" AND (title ILIKE ").push_bind(like.clone());
        qb.push(" OR description ILIKE ").push_bind(like).push(")");
    }
    if date_from.is_some() || date_to.is_some() {
        let start = date_from.or(date_to);
        let end = date_to.or(date_from);
        qb.push(" AND (");
        qb.push("(start_date >= ")
            .push_bind(start)
            .push(" AND start_date <= ")
            .push_bind(end)
            .push(")");
        qb.push(" OR (due_date >= ")
            .push_bind(start)
            .push(" AND due_date <= ")
            .push_bind(end)
            .push(")");
        qb.push(" OR (start_date <= ")
            .push_bind(start)
            .push(" AND due_date >= ")
            .push_bind(end)
            .push(")");
        qb.push(")");
    }

    let mut resolved = list_id.and_then(safe_uuid_str);
    let mut unmatched_name: Option<String> = None;
    if resolved.is_none() {
        if let Some(lname) = list_name {
            if !lname.is_empty() {
                resolved = resolve_list_id_by_name(&mut *conn, user_id, lname).await?;
                if resolved.is_none() {
                    unmatched_name = Some(lname.to_string());
                }
            }
        }
    }
    let mut applied_undated = false;
    if let Some(lid) = resolved {
        qb.push(" AND list_id = ").push_bind(lid);
    } else if undated || is_inbox_alias(unmatched_name.as_deref()) {
        qb.push(" AND start_date IS NULL AND due_date IS NULL");
        applied_undated = true;
        unmatched_name = None;
    }

    qb.push(" ORDER BY created_at DESC, id DESC LIMIT ")
        .push_bind(limit);
    let rows = qb.build().fetch_all(&mut *conn).await?;
    let tasks = rows
        .iter()
        .map(Task::from_row)
        .collect::<Result<Vec<_>, _>>()?;
    Ok((tasks, unmatched_name, applied_undated))
}

/// Soft-delete the given roots and their descendants (recursive), returning the
/// number of rows affected.
async fn soft_delete_ids(
    conn: &mut PgConnection,
    user_id: Uuid,
    ids: &[Uuid],
) -> Result<u64, sqlx::Error> {
    if ids.is_empty() {
        return Ok(0);
    }
    let sql = "WITH RECURSIVE tree AS ( \
                 SELECT id FROM tasks WHERE user_id = $1 AND id = ANY($2) \
                 UNION ALL SELECT t.id FROM tasks t JOIN tree \
                   ON t.parent_task_id = tree.id OR t.recurrence_parent_id = tree.id \
               ) UPDATE tasks SET deleted_at = now(), updated_at = now() \
               WHERE id IN (SELECT id FROM tree)";
    let result = sql_query!(sql)
        .bind(user_id)
        .bind(ids)
        .execute(&mut *conn)
        .await?;
    Ok(result.rows_affected())
}

// ---------------------------------------------------------------------------
// Task tools
// ---------------------------------------------------------------------------

async fn tool_search_tasks(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let query = arg_str(args, "query").unwrap_or("").to_string();
    let date_from = arg_str(args, "date_from");
    let date_to = arg_str(args, "date_to");
    let priority_min = arg_i64(args, "priority_min");
    let priority_max = arg_i64(args, "priority_max");
    let list_arg = arg_str(args, "list_id");
    let list_name = arg_str(args, "list_name");
    let mut undated = arg_bool(args, "undated");
    let include_subtasks = arg_bool(args, "include_subtasks");
    let open_only = arg_bool(args, "open_only");
    let q_lower = query.trim().to_lowercase();

    let mut resolved_list = list_arg.and_then(safe_uuid_str);
    let mut found_tasks: Vec<Task> = if q_lower.is_empty() {
        let mut tx = begin(state, user_id).await?;
        let (scoped, unmatched, _applied) = scoped_tasks(
            &mut *tx,
            user_id,
            None,
            parse_date_arg(date_from),
            parse_date_arg(date_to),
            list_arg,
            list_name,
            undated,
            TOOL_SEARCH_MAX,
            include_subtasks,
            open_only,
        )
        .await
        .map_err(db_err)?;
        if let Some(name) = unmatched {
            tx.rollback().await.ok();
            return ok_obj(json!({
                "error": format!("No list named '{name}' was found, so nothing was searched. Check the exact list name (spelling differences like 'Wish list' and 'Wishlist' are matched automatically)."),
                "found": 0,
                "hint": "If you are not sure which list the task is in, call search_tasks again WITHOUT list_name to search all lists.",
            }));
        }
        tx.commit().await.map_err(db_err)?;
        scoped
            .into_iter()
            .filter(|t| {
                priority_min.map_or(true, |m| (t.priority as i64) >= m)
                    && priority_max.map_or(true, |m| (t.priority as i64) <= m)
            })
            .collect()
    } else {
        let mut tx = begin(state, user_id).await?;
        if resolved_list.is_none() {
            if let Some(lname) = list_name.filter(|s| !s.trim().is_empty()) {
                resolved_list = resolve_list_id_by_name(&mut *tx, user_id, lname)
                    .await
                    .map_err(db_err)?;
                if resolved_list.is_none() {
                    if is_inbox_alias(Some(lname)) {
                        undated = true;
                    } else {
                        tx.rollback().await.ok();
                        return ok_obj(json!({
                            "error": format!("No list named '{lname}' was found, so nothing was searched. Check the exact list name (spelling differences like 'Wish list' and 'Wishlist' are matched automatically)."),
                            "found": 0,
                            "hint": "If you are not sure which list the task is in, call search_tasks again WITHOUT list_name to search all lists.",
                        }));
                    }
                }
            }
        }
        match ranked_search(
            &mut *tx,
            user_id,
            &q_lower,
            parse_date_arg(date_from),
            parse_date_arg(date_to),
            priority_min,
            priority_max,
            resolved_list,
            undated,
            include_subtasks,
            open_only,
        )
        .await
        {
            Ok(rows) => {
                tx.commit().await.map_err(db_err)?;
                rows
            }
            Err(_) => {
                // A failed pg_trgm statement aborts the transaction, so the
                // SQLite/LIKE fallback must run on a fresh one.
                tx.rollback().await.ok();
                let mut tx2 = begin(state, user_id).await?;
                let rows = ilike_search(
                    &mut *tx2,
                    user_id,
                    &query,
                    parse_date_arg(date_from),
                    parse_date_arg(date_to),
                    priority_min,
                    priority_max,
                    resolved_list,
                    undated,
                    include_subtasks,
                    open_only,
                )
                .await
                .map_err(db_err)?;
                tx2.commit().await.map_err(db_err)?;
                rows
            }
        }
    };

    // Subtasks are hidden from search by default. A bare title lookup that
    // found no parent task should still find a matching subtask so the model
    // can complete or rename it by name instead of claiming it does not exist.
    if !q_lower.is_empty() && !include_subtasks && found_tasks.is_empty() {
        let mut tx = begin(state, user_id).await?;
        let rows = match ranked_search(
            &mut *tx,
            user_id,
            &q_lower,
            parse_date_arg(date_from),
            parse_date_arg(date_to),
            priority_min,
            priority_max,
            resolved_list,
            undated,
            true,
            open_only,
        )
        .await
        {
            Ok(rows) => {
                tx.commit().await.map_err(db_err)?;
                rows
            }
            Err(_) => {
                tx.rollback().await.ok();
                let mut tx2 = begin(state, user_id).await?;
                let rows = ilike_search(
                    &mut *tx2,
                    user_id,
                    &query,
                    parse_date_arg(date_from),
                    parse_date_arg(date_to),
                    priority_min,
                    priority_max,
                    resolved_list,
                    undated,
                    true,
                    open_only,
                )
                .await
                .map_err(db_err)?;
                tx2.commit().await.map_err(db_err)?;
                rows
            }
        };
        found_tasks = rows;
    }

    let found: Vec<Value> = found_tasks
        .iter()
        .map(|t| {
            json!({
                "id": t.id.to_string(),
                "title": t.title,
                "status": t.status,
                "priority": t.priority,
                "start_date": t.start_date.map(|d| d.to_string()),
                "due_date": t.due_date.map(|d| d.to_string()),
                "description": desc_snippet(t.description.as_deref()),
            })
        })
        .collect();
    let mut fields = Map::new();
    fields.insert("found".to_string(), json!(found.len()));

    // A scoped search that matched nothing is where the model used to stop and
    // report "I cannot find it in <list>", even when the list was only a
    // format/example reference ("same format as the task wishlist in the
    // wishlist list") or the user said the task lives in another list. Point
    // to the matches outside the filtered list so the next round can act.
    let scoped_name = list_name
        .map(str::trim)
        .filter(|s| !s.is_empty() && resolved_list.is_some())
        .map(str::to_string);
    if found.is_empty() && !q_lower.is_empty() {
        if let Some(lname) = scoped_name {
            let mut tx = begin(state, user_id).await?;
            let all_rows = ilike_search(
                &mut *tx,
                user_id,
                &query,
                parse_date_arg(date_from),
                parse_date_arg(date_to),
                priority_min,
                priority_max,
                None,
                undated,
                include_subtasks,
                open_only,
            )
            .await
            .unwrap_or_default();
            let outside: Vec<&Task> = all_rows
                .iter()
                .filter(|t| t.list_id != resolved_list)
                .take(5)
                .collect();
            let mut outside_items: Vec<Value> = Vec::new();
            for t in outside {
                let list_label: Option<String> = match t.list_id {
                    Some(lid) => sql_query_scalar!(
                        String,
                        "SELECT name FROM lists WHERE id = $1 AND user_id = $2",
                    )
                    .bind(lid)
                    .bind(user_id)
                    .fetch_optional(&mut *tx)
                    .await
                    .ok()
                    .flatten(),
                    None => None,
                };
                outside_items.push(json!({
                    "id": t.id.to_string(),
                    "title": t.title,
                    "status": t.status,
                    "priority": t.priority,
                    "start_date": t.start_date.map(|d| d.to_string()),
                    "due_date": t.due_date.map(|d| d.to_string()),
                    "description": desc_snippet(t.description.as_deref()),
                    "list_name": list_label.unwrap_or_else(|| "My Tasks".to_string()),
                }));
            }
            tx.commit().await.map_err(db_err)?;
            fields.insert("searched_list".to_string(), json!(lname));
            if outside_items.is_empty() {
                fields.insert(
                    "hint".to_string(),
                    json!(format!(
                        "0 matches in list '{lname}'. That searched only that list. If the user did not explicitly restrict the search to '{lname}' (for example it was only a format/template reference), call search_tasks again WITHOUT list_name across all lists before saying the task cannot be found."
                    )),
                );
            } else {
                fields.insert(
                    "hint".to_string(),
                    json!(format!(
                        "0 matches in list '{lname}', but matching task(s) exist in another list (see other_list_matches). If the user did not explicitly restrict the search to '{lname}' (for example it was only a format/template reference), or says the task is in another list, use other_list_matches or call search_tasks again WITHOUT list_name to search all lists. Do NOT tell the user the task does not exist."
                    )),
                );
                fields.insert("other_list_matches".to_string(), json!(outside_items));
            }
        }
    }
    ok1(bounded_list_payload(
        fields,
        "tasks",
        found,
        TOOL_LIST_BUDGET,
    ))
}

#[allow(clippy::too_many_arguments)]
async fn ranked_search(
    conn: &mut PgConnection,
    user_id: Uuid,
    q_lower: &str,
    date_from: Option<NaiveDate>,
    date_to: Option<NaiveDate>,
    priority_min: Option<i64>,
    priority_max: Option<i64>,
    resolved_list: Option<Uuid>,
    undated: bool,
    include_subtasks: bool,
    open_only: bool,
) -> Result<Vec<Task>, sqlx::Error> {
    let mut qb: QueryBuilder<sqlx::Postgres> = QueryBuilder::new("SELECT ");
    qb.push(COLUMNS);
    qb.push(" FROM tasks WHERE user_id = ").push_bind(user_id);
    qb.push(" AND deleted_at IS NULL AND (lower(title) % ")
        .push_bind(q_lower);
    qb.push(" OR lower(coalesce(description, '')) % ")
        .push_bind(q_lower)
        .push(")");
    push_scope(
        &mut qb,
        date_from,
        date_to,
        priority_min,
        priority_max,
        resolved_list,
        undated,
        include_subtasks,
        open_only,
    );
    qb.push(" ORDER BY GREATEST(similarity(lower(title), ")
        .push_bind(q_lower);
    qb.push("), similarity(lower(coalesce(description, '')), ")
        .push_bind(q_lower);
    qb.push(")) DESC LIMIT ").push_bind(TOOL_SEARCH_MAX);
    let rows = qb.build().fetch_all(&mut *conn).await?;
    rows.iter().map(Task::from_row).collect()
}

#[allow(clippy::too_many_arguments)]
async fn ilike_search(
    conn: &mut PgConnection,
    user_id: Uuid,
    query: &str,
    date_from: Option<NaiveDate>,
    date_to: Option<NaiveDate>,
    priority_min: Option<i64>,
    priority_max: Option<i64>,
    resolved_list: Option<Uuid>,
    undated: bool,
    include_subtasks: bool,
    open_only: bool,
) -> Result<Vec<Task>, sqlx::Error> {
    let like = format!("%{query}%");
    let mut qb: QueryBuilder<sqlx::Postgres> = QueryBuilder::new("SELECT ");
    qb.push(COLUMNS);
    qb.push(" FROM tasks WHERE user_id = ").push_bind(user_id);
    qb.push(" AND deleted_at IS NULL AND (title ILIKE ")
        .push_bind(like.clone());
    qb.push(" OR description ILIKE ").push_bind(like).push(")");
    push_scope(
        &mut qb,
        date_from,
        date_to,
        priority_min,
        priority_max,
        resolved_list,
        undated,
        include_subtasks,
        open_only,
    );
    qb.push(" LIMIT ").push_bind(TOOL_SEARCH_MAX);
    let rows = qb.build().fetch_all(&mut *conn).await?;
    rows.iter().map(Task::from_row).collect()
}

/// Normalize a date argument to `YYYY-MM-DD`, dropping junk. The create service
/// validates strictly, so a stray "tomorrow" must not abort the whole insert
/// (Python's `_parse_date` returned None for the same reason).
fn norm_date_arg(args: &Value, key: &str) -> Option<String> {
    parse_date_arg(arg_str(args, key)).map(|d| d.format("%Y-%m-%d").to_string())
}

/// Normalize a clock argument to `HH:MM:SS`, accepting convenience forms
/// ("2pm", "14:00", "9"). The model is told HH:MM, but it often emits "2pm";
/// passing that straight to the strict service 422s and drops the whole task.
fn norm_time_arg(args: &Value, key: &str) -> Option<String> {
    parse_time_arg(arg_str(args, key)).map(|t| t.format("%H:%M:%S").to_string())
}

/// Resolve the list a create should land in. An explicit `list_id` wins; a
/// `list_name` is matched case-insensitively (like search_tasks). When neither
/// is given, the task is left for the service default (the main list) so it
/// shows in the unfiltered All Tasks view rather than the sidebar-active list.
async fn resolve_create_list(
    state: &AppState,
    user_id: Uuid,
    args: &Value,
) -> Result<Option<Uuid>, ApiError> {
    if args.get("list_id").and_then(safe_uuid).is_some() {
        return Ok(None);
    }
    let Some(name) = arg_str(args, "list_name").filter(|s| !s.trim().is_empty()) else {
        return Ok(None);
    };
    let mut tx = begin(state, user_id).await?;
    let resolved = resolve_list_id_by_name(&mut *tx, user_id, name)
        .await
        .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    Ok(resolved)
}

fn build_create_request(
    args: &Value,
    title: &str,
    forced_priority: Option<i64>,
    resolved_list: Option<Uuid>,
) -> tasks::CreateTaskRequest {
    let priority = forced_priority
        .or_else(|| arg_i64(args, "priority"))
        .unwrap_or(2);
    // "make it last 10 days" is ONE task spanning a period, not ten tasks. The
    // model used to emit a task per day because the schema had no way to say a
    // duration, so accept it explicitly and derive the end date here.
    let mut start_date = norm_date_arg(args, "start_date");
    let mut due_date = norm_date_arg(args, "due_date");
    let mut start_time = norm_time_arg(args, "start_time");
    // "remind me to call mum tomorrow at 5pm" often lands as reminder_at only.
    // Fill the missing task date/time from the reminder instead of leaving a
    // timeless task on the timeline.
    if let Some(rem) = arg_str(args, "reminder_at") {
        if let Some((date_part, time_part)) = rem.split_once('T') {
            if start_date.is_none() && parse_date_arg(Some(date_part)).is_some() {
                start_date = Some(date_part.to_string());
            }
            if start_time.is_none() {
                let hhmm: String = time_part.chars().take(5).collect();
                if let Some(t) = parse_time_arg(Some(&hhmm)) {
                    start_time = Some(t.format("%H:%M:%S").to_string());
                }
            }
        } else if start_date.is_none() && parse_date_arg(Some(rem)).is_some() {
            start_date = Some(rem.to_string());
        }
    }
    // The stated duration wins over a model-computed due_date: the model used
    // to be off by one ("10 days" ending on day 9), and the user's period is
    // the authoritative input.
    if let Some(days) = arg_i64(args, "duration_days").filter(|d| *d >= 1) {
        let from = parse_date_arg(start_date.as_deref())
            .or_else(|| parse_date_arg(due_date.as_deref()))
            .unwrap_or_else(|| crate::compat::Utc::now().date_naive());
        let span = (days - 1).min(3650);
        let end = from + crate::compat::Duration::days(span);
        start_date = Some(from.format("%Y-%m-%d").to_string());
        due_date = Some(end.format("%Y-%m-%d").to_string());
    }
    tasks::CreateTaskRequest {
        title: title.to_string(),
        parent_task_id: None,
        board_section_id: None,
        description: arg_str(args, "description").map(|s| s.to_string()),
        status: "backlog".to_string(),
        priority: task::normalize_priority(Some(priority)) as i64,
        start_date,
        due_date,
        start_time,
        end_time: norm_time_arg(args, "end_time"),
        recurrence_rule: arg_str(args, "recurrence_rule").map(|s| s.to_string()),
        recurrence_end_date: norm_date_arg(args, "recurrence_end_date"),
        estimated_minutes: arg_i64(args, "estimated_minutes").map(|v| v as i32),
        tag_ids: None,
        list_id: resolved_list.or_else(|| args.get("list_id").and_then(safe_uuid)),
        reminder_enabled: arg_bool(args, "reminder_enabled"),
        reminder_at: arg_str(args, "reminder_at").map(|s| s.to_string()),
        reminder_inapp: args.get("reminder_inapp").and_then(|v| v.as_bool()),
        reminder_push: args.get("reminder_push").and_then(|v| v.as_bool()),
        reminder_email: args.get("reminder_email").and_then(|v| v.as_bool()),
    }
}

/// Keep conflict warnings short and readable for the model and the user:
/// conflict queries cap at the top 3 same-day overlaps, and long titles are trimmed.
fn conflict_title(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= 60 {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(57).collect();
    out.push_str("...");
    out
}

async fn create_task_conflicts(
    state: &AppState,
    user_id: Uuid,
    task_id: Uuid,
    ts: NaiveDate,
    te: NaiveDate,
    new_prio: i16,
) -> Result<Vec<Value>, ApiError> {
    let mut tx = begin(state, user_id).await?;
    let rows = sql_query!(
        "SELECT id, title, priority, start_date, due_date FROM tasks \
         WHERE user_id = $1 AND id <> $2 AND deleted_at IS NULL \
         AND status::text NOT IN ('done', 'cancelled') \
         AND (start_date IS NOT NULL OR due_date IS NOT NULL) \
         AND COALESCE(start_date, due_date) <= $4 \
         AND COALESCE(due_date, start_date) >= $3 \
         ORDER BY priority ASC, COALESCE(start_date, due_date) LIMIT 3",
    )
    .bind(user_id)
    .bind(task_id)
    .bind(ts)
    .bind(te)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    let mut out = Vec::new();
    for r in &rows {
        let id: Uuid = r.try_get("id").map_err(db_err)?;
        if id == task_id {
            continue;
        }
        let prio: i16 = r.try_get("priority").map_err(db_err)?;
        let raw_title: String = r.try_get("title").map_err(db_err)?;
        out.push(json!({
            "id": id.to_string(),
            "title": conflict_title(&raw_title),
            "priority": prio,
            "start_date": r.try_get::<Option<NaiveDate>, _>("start_date").map_err(db_err)?.map(|d| d.to_string()),
            "due_date": r.try_get::<Option<NaiveDate>, _>("due_date").map_err(db_err)?.map(|d| d.to_string()),
            "outranks_new": task::normalize_priority(Some(prio as i64)) < new_prio,
        }));
    }
    Ok(out)
}

async fn tool_create_task(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let title = arg_str(args, "title").unwrap_or("Untitled").to_string();
    let mut payloads: Vec<String> = Vec::new();

    {
        let mut tx = begin(state, user_id).await?;
        let snippet: String = title.chars().take(30).collect();
        let pattern = format!("%{snippet}%");
        let dup = sql_query!(
            "SELECT id, title, status::text AS status FROM tasks \
             WHERE user_id = $1 AND deleted_at IS NULL AND title ILIKE $2 \
             AND status::text NOT IN ('done', 'cancelled') LIMIT 3",
        )
        .bind(user_id)
        .bind(&pattern)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_err)?;
        tx.commit().await.map_err(db_err)?;
        if !dup.is_empty() {
            let similar: Vec<Value> = dup
                .iter()
                .map(|r| {
                    json!({
                        "id": r.get::<Uuid, _>("id").to_string(),
                        "title": r.get::<String, _>("title"),
                        "status": r.get::<String, _>("status"),
                    })
                })
                .collect();
            payloads.push(obj_str(&json!({
                "warning": "duplicate_check",
                "message": format!(
                    "Found {} similar existing task(s). Created the new task, but you may want to review duplicates.",
                    similar.len()
                ),
                "similar_tasks": similar,
            })));
        }
    }

    let resolved_list = resolve_create_list(state, user_id, args).await?;
    let section_outcome = resolve_section_for_args(
        state,
        user_id,
        args,
        arg_str(args, "section_kind"),
        resolved_list,
    )
    .await?;
    let section_assigned = match section_outcome {
        SectionArg::Unspecified | SectionArg::Clear => None,
        SectionArg::Assigned(section) => Some(section),
        SectionArg::NotFound {
            requested,
            available,
        } => {
            return ok_obj(json!({
                "created": false,
                "error": format!("Section '{requested}' not found, so the task was not created."),
                "available_sections": available,
                "hint": "Call list_sections to see the exact section titles, then retry with section_name. Do not create the task in Unsorted when the user named a section.",
            }));
        }
    };
    let mut req = build_create_request(args, &title, None, resolved_list);
    if let Some(section) = &section_assigned {
        apply_section_to_request(&mut req, section);
    }
    let created = tasks::svc_create_task(state, user_id, req).await?;
    let task_id = created
        .get("id")
        .and_then(|v| v.as_str())
        .and_then(|s| Uuid::parse_str(s).ok());
    let ts = parse_date_arg(created.get("start_date").and_then(|v| v.as_str()));
    let te = parse_date_arg(created.get("due_date").and_then(|v| v.as_str()));
    let new_prio = task::normalize_priority(Some(
        created
            .get("priority")
            .and_then(|v| v.as_i64())
            .unwrap_or(2),
    ));

    let mut created_payload = json!({
        "created": true,
        "task": {
            "id": created.get("id").cloned().unwrap_or(Value::Null),
            "title": created.get("title").cloned().unwrap_or(Value::Null),
            "start_date": created.get("start_date").cloned().unwrap_or(Value::Null),
            "due_date": created.get("due_date").cloned().unwrap_or(Value::Null),
        },
    });
    // A pre-formatted span the model can quote verbatim: it used to describe a
    // 2026-10-27..2026-11-05 task as ending on November 4 after doing its own
    // arithmetic. Counting the start day is the server's job.
    if let Some(section) = &section_assigned {
        created_payload["section"] = json!({
            "id": section.id.to_string(),
            "title": section.title,
            "kind": section.kind,
            "status": section.status,
        });
    }
    if let (Some(start), Some(end)) = (ts, te) {
        let days = (end - start).num_days() + 1;
        created_payload["task"]["span"] = json!(format!("{} to {} ({days} days)", start, end));
        created_payload["task"]["end_date_note"] =
            json!("due_date is the LAST day, inclusive; quote the span verbatim");
    }

    if let (Some(tid), Some(ts)) = (task_id, ts) {
        let te = te.unwrap_or(ts);
        let conflicts = create_task_conflicts(state, user_id, tid, ts, te, new_prio).await?;
        if !conflicts.is_empty() {
            created_payload["conflict_warning"] = json!({
                "conflict_count": conflicts.len(),
                "message": "This task overlaps existing task(s) on the same day. Mention at most these top 3 conflicts, one compact line each, e.g. `Conflict: \"Dentist\" (2026-12-19, priority 1)`. Do not list more or use verbose multi-line blocks.",
                "conflicts": conflicts,
            });
        }
    }
    payloads.push(obj_str(&created_payload));
    Ok(payloads)
}

/// Read the update payload from `fields`. Models occasionally send the object
/// as a JSON string, or forget the wrapper and put fields at the top level; both
/// used to turn into a silent no-op that still reported `"updated": true`.
fn update_fields_from_args(args: &Value, valid_fields: &[&str]) -> Map<String, Value> {
    let mut fields = match args.get("fields") {
        Some(Value::Object(map)) => map.clone(),
        Some(Value::String(raw)) => serde_json::from_str::<Value>(raw)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default(),
        _ => Map::new(),
    };
    if fields.is_empty() {
        if let Some(obj) = args.as_object() {
            for key in valid_fields {
                if let Some(value) = obj.get(*key) {
                    fields.insert((*key).to_string(), value.clone());
                }
            }
        }
    }
    fields
}

/// Rename a task.
///
/// A dedicated flat tool on purpose: the hosted model reliably picks the
/// dedicated verbs (`complete_task`, `reschedule_task`) but answered "rename X
/// to Y" with prose instead of calling the generic `update_task`, whose payload
/// is a nested `fields` object. This forwards to the same update path.
async fn tool_rename_task(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let new_title = args
        .get("new_title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(new_title) = new_title else {
        return ok_obj(json!({
            "updated": false,
            "error": "new_title is required",
        }));
    };
    let mut forwarded = args.clone();
    if let Some(obj) = forwarded.as_object_mut() {
        obj.insert("fields".to_string(), json!({ "title": new_title }));
    }
    tool_update_task(state, user_id, &forwarded).await
}

async fn tool_update_task(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let raw_id = args.get("task_id").cloned().unwrap_or(Value::Null);
    let fields = update_fields_from_args(args, UPDATE_TASK_FIELDS);
    if fields.is_empty() {
        return ok_obj(json!({
            "error": "No fields to update",
            "hint": "Pass at least one supported field in the fields object, for example {\"fields\":{\"list_name\":\"Christmas\"}}.",
            "valid_fields": UPDATE_TASK_FIELDS,
        }));
    }

    let mut tx = begin(state, user_id).await?;
    let Some(task_uuid) = resolve_task_id(&mut tx, user_id, &raw_id).await? else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found", "task_id": raw_id }));
    };
    let Some(mut t) = task::find_task(&mut *tx, task_uuid, user_id, false)
        .await
        .map_err(db_err)?
    else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found" }));
    };

    let mut payloads: Vec<String> = Vec::new();
    let mut applied: Vec<String> = Vec::new();
    for (key, value) in &fields {
        match key.as_str() {
            "title" => match value.as_str().map(str::trim) {
                Some(title) if !title.is_empty() => {
                    t.title = title.to_string();
                    applied.push(key.clone());
                }
                _ => payloads.push(obj_str(&json!({
                    "error": "title must be a non-empty string"
                }))),
            },
            "description" => {
                if value.is_null() {
                    t.description = None;
                    applied.push(key.clone());
                } else if let Some(s) = value.as_str() {
                    t.description = Some(s.to_string());
                    applied.push(key.clone());
                } else {
                    payloads.push(obj_str(&json!({
                        "error": "description must be a string or null"
                    })));
                }
            }
            "status" => {
                let status = value.as_str().unwrap_or("");
                if matches!(
                    status,
                    "backlog" | "todo" | "in_progress" | "done" | "cancelled"
                ) {
                    t.status = status.to_string();
                    applied.push(key.clone());
                } else {
                    payloads.push(obj_str(&json!({
                        "error": "status must be one of backlog, todo, in_progress, done, cancelled"
                    })));
                }
            }
            "priority" => match value.as_i64() {
                Some(priority) => {
                    t.priority = task::normalize_priority(Some(priority));
                    applied.push(key.clone());
                }
                None => payloads.push(obj_str(&json!({
                    "error": "priority must be a number (1 = high, 2 = medium, 3 = low)"
                }))),
            },
            "start_date" => {
                if value.is_null() {
                    t.start_date = None;
                    applied.push(key.clone());
                } else if let Some(raw) = value.as_str() {
                    match parse_date_arg(Some(raw)) {
                        Some(date) => {
                            t.start_date = Some(date);
                            applied.push(key.clone());
                        }
                        None => payloads.push(obj_str(&json!({
                            "error": "start_date must be a YYYY-MM-DD date"
                        }))),
                    }
                } else {
                    payloads.push(obj_str(&json!({
                        "error": "start_date must be a YYYY-MM-DD date or null"
                    })));
                }
            }
            "due_date" => {
                if value.is_null() {
                    t.due_date = None;
                    applied.push(key.clone());
                } else if let Some(raw) = value.as_str() {
                    match parse_date_arg(Some(raw)) {
                        Some(date) => {
                            t.due_date = Some(date);
                            applied.push(key.clone());
                        }
                        None => payloads.push(obj_str(&json!({
                            "error": "due_date must be a YYYY-MM-DD date"
                        }))),
                    }
                } else {
                    payloads.push(obj_str(&json!({
                        "error": "due_date must be a YYYY-MM-DD date or null"
                    })));
                }
            }
            "start_time" => {
                if value.is_null() {
                    t.start_time = None;
                    applied.push(key.clone());
                } else if let Some(raw) = value.as_str() {
                    match parse_time_arg(Some(raw)) {
                        Some(time) => {
                            t.start_time = Some(time);
                            applied.push(key.clone());
                        }
                        None => payloads.push(obj_str(&json!({
                            "error": "start_time must be a clock time such as 14:00"
                        }))),
                    }
                } else {
                    payloads.push(obj_str(&json!({
                        "error": "start_time must be a clock time such as 14:00, or null"
                    })));
                }
            }
            "end_time" => {
                if value.is_null() {
                    t.end_time = None;
                    applied.push(key.clone());
                } else if let Some(raw) = value.as_str() {
                    match parse_time_arg(Some(raw)) {
                        Some(time) => {
                            t.end_time = Some(time);
                            applied.push(key.clone());
                        }
                        None => payloads.push(obj_str(&json!({
                            "error": "end_time must be a clock time such as 15:00"
                        }))),
                    }
                } else {
                    payloads.push(obj_str(&json!({
                        "error": "end_time must be a clock time such as 15:00, or null"
                    })));
                }
            }
            "list_id" => {
                if value.is_null() {
                    t.list_id = None;
                    applied.push(key.clone());
                } else {
                    let Some(list_uuid) = safe_uuid(value) else {
                        payloads.push(obj_str(&json!({
                            "error": "List not found",
                            "hint": "When the user names a list, pass fields.list_name instead of a raw id."
                        })));
                        continue;
                    };
                    let owned = sql_query_scalar!(
                        i32,
                        "SELECT 1 FROM lists WHERE id = $1 AND user_id = $2",
                    )
                    .bind(list_uuid)
                    .bind(user_id)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db_err)?;
                    if owned.is_none() {
                        payloads.push(obj_str(&json!({
                            "error": "List not found",
                            "hint": "When the user names a list, pass fields.list_name instead of a raw id."
                        })));
                        continue;
                    }
                    t.list_id = Some(list_uuid);
                    applied.push(key.clone());
                }
            }
            "list_name" => {
                let Some(name) = value.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                    payloads.push(obj_str(&json!({
                        "error": "list_name must be a non-empty string"
                    })));
                    continue;
                };
                match resolve_list_id_by_name(&mut *tx, user_id, name)
                    .await
                    .map_err(db_err)?
                {
                    Some(id) => {
                        t.list_id = Some(id);
                        applied.push(key.clone());
                    }
                    None => payloads.push(obj_str(
                        &json!({ "error": format!("List '{name}' not found") }),
                    )),
                }
            }
            "board_section_id" | "section_id" | "section_name" | "board_section_name" => {
                let mut single = Map::new();
                single.insert(key.clone(), value.clone());
                match resolve_section_arg(
                    &mut *tx,
                    user_id,
                    &Value::Object(single),
                    arg_str(args, "section_kind"),
                    t.list_id,
                )
                .await
                .map_err(db_err)?
                {
                    SectionArg::Unspecified => {}
                    SectionArg::Clear => {
                        t.board_section_id = None;
                        applied.push(key.clone());
                    }
                    SectionArg::Assigned(section) => {
                        if let Some(status) = section
                            .status
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            t.status = status.to_string();
                            t.board_section_id = None;
                        } else {
                            t.board_section_id = Some(section.id);
                        }
                        applied.push(key.clone());
                    }
                    SectionArg::NotFound {
                        requested,
                        available,
                    } => payloads.push(obj_str(&json!({
                        "error": format!("Section '{requested}' not found"),
                        "available_sections": available,
                        "hint": "Call list_sections to see the exact section titles, or use 'Unsorted' to clear the section.",
                    }))),
                }
            }
            "reminder_enabled" => match value.as_bool() {
                Some(enabled) => {
                    t.reminder_enabled = enabled;
                    if !enabled {
                        t.reminder_at = None;
                    }
                    applied.push(key.clone());
                }
                None => payloads.push(obj_str(&json!({
                    "error": "reminder_enabled must be true or false"
                }))),
            },
            "reminder_at" => {
                if value.is_null() {
                    t.reminder_at = None;
                    applied.push(key.clone());
                } else if let Some(raw) = value.as_str() {
                    match task::parse_datetime(raw) {
                        Some(at) => {
                            t.reminder_at = Some(at);
                            t.reminder_enabled = true;
                            applied.push(key.clone());
                        }
                        None => payloads.push(obj_str(&json!({
                            "error": "reminder_at must be an ISO 8601 date-time"
                        }))),
                    }
                } else {
                    payloads.push(obj_str(&json!({
                        "error": "reminder_at must be an ISO 8601 date-time or null"
                    })));
                }
            }
            "reminder_inapp" => match value.as_bool() {
                Some(on) => {
                    t.reminder_inapp = on;
                    applied.push(key.clone());
                }
                None => payloads.push(obj_str(&json!({
                    "error": "reminder_inapp must be true or false"
                }))),
            },
            "reminder_push" => match value.as_bool() {
                Some(on) => {
                    t.reminder_push = on;
                    applied.push(key.clone());
                }
                None => payloads.push(obj_str(&json!({
                    "error": "reminder_push must be true or false"
                }))),
            },
            "reminder_email" => match value.as_bool() {
                Some(on) => {
                    t.reminder_email = on;
                    applied.push(key.clone());
                }
                None => payloads.push(obj_str(&json!({
                    "error": "reminder_email must be true or false"
                }))),
            },
            other => payloads.push(obj_str(&json!({
                "error": format!("Unknown field: {other}"),
                "valid_fields": UPDATE_TASK_FIELDS,
            }))),
        }
    }

    if t.status == "done" || t.status == "cancelled" {
        t.reminder_at = None;
    }

    // Nothing valid was supplied: leave the task untouched and return only the
    // errors, so the model can retry instead of believing a no-op succeeded.
    if applied.is_empty() {
        tx.rollback().await.ok();
        return Ok(payloads);
    }

    let completed = fields.get("status").and_then(|v| v.as_str()) == Some("done");
    tasks::persist_task(&mut *tx, &t).await.map_err(db_err)?;
    if completed {
        sql_query!("UPDATE tasks SET completed_at = now() WHERE id = $1 AND user_id = $2")
            .bind(t.id)
            .bind(user_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
    }
    tx.commit().await.map_err(db_err)?;
    let had_error = payloads.iter().any(|p| {
        serde_json::from_str::<Value>(p)
            .map(|v| v.get("error").is_some())
            .unwrap_or(false)
    });
    if had_error {
        // Some fields did apply, but at least one failed. Report the partial
        // result explicitly and never emit `updated: true`.
        payloads.push(obj_str(&json!({ "partial": true, "applied": applied })));
    } else {
        payloads.push(obj_str(
            &json!({ "updated": true, "task_id": task_uuid.to_string() }),
        ));
    }
    Ok(payloads)
}

async fn tool_delete_task(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let raw_id = args.get("task_id").cloned().unwrap_or(Value::Null);
    let mut tx = begin(state, user_id).await?;
    let Some(task_uuid) = resolve_task_id(&mut tx, user_id, &raw_id).await? else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found", "task_id": raw_id }));
    };
    let exists = task::find_task(&mut *tx, task_uuid, user_id, false)
        .await
        .map_err(db_err)?;
    if exists.is_none() {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found" }));
    }
    soft_delete_ids(&mut *tx, user_id, &[task_uuid])
        .await
        .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    ok_obj(json!({
        "deleted": true,
        "task_id": task_uuid.to_string(),
        "note": "Moved to Trash (restorable for 14 days)",
    }))
}

async fn tool_batch_delete_tasks(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let raw_ids: Vec<Value> = match args.get("task_ids").and_then(|v| v.as_array()) {
        Some(arr) if !arr.is_empty() => arr.clone(),
        _ => return ok_obj(json!({ "error": "task_ids must be a non-empty list" })),
    };

    let mut valid_ids: Vec<Uuid> = Vec::new();
    let mut invalid: Vec<Value> = Vec::new();
    for tid in &raw_ids {
        match safe_uuid(tid) {
            Some(u) => valid_ids.push(u),
            None => invalid.push(json!({ "task_id": tid.clone(), "reason": "invalid_id" })),
        }
    }

    let mut tx = begin(state, user_id).await?;
    let owned: Vec<Uuid> = if valid_ids.is_empty() {
        Vec::new()
    } else {
        let rows = sql_query!(
            "SELECT id FROM tasks WHERE user_id = $1 AND deleted_at IS NULL AND id = ANY($2)",
        )
        .bind(user_id)
        .bind(&valid_ids)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_err)?;
        rows.iter().map(|r| r.get::<Uuid, _>("id")).collect()
    };
    if !owned.is_empty() {
        soft_delete_ids(&mut *tx, user_id, &owned)
            .await
            .map_err(db_err)?;
    }
    tx.commit().await.map_err(db_err)?;

    let owned_set: std::collections::HashSet<Uuid> = owned.into_iter().collect();
    let deleted_ids: Vec<String> = valid_ids
        .iter()
        .filter(|id| owned_set.contains(id))
        .map(|id| id.to_string())
        .collect();
    let mut failed: Vec<Value> = invalid;
    for id in &valid_ids {
        if !owned_set.contains(id) {
            failed.push(json!({ "task_id": id.to_string(), "reason": "not_found" }));
        }
    }
    ok_obj(json!({
        "requested": raw_ids.len(),
        "deleted_count": deleted_ids.len(),
        "failed_count": failed.len(),
        "deleted_ids": deleted_ids,
        "failed_ids": failed,
        "note": "Tasks were moved to the Trash (restorable for 14 days).",
    }))
}

async fn tool_delete_matching_tasks(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let query = arg_str(args, "query");
    let date_from = arg_str(args, "date_from");
    let date_to = arg_str(args, "date_to");
    let list_arg = arg_str(args, "list_id");
    let list_name = arg_str(args, "list_name");
    let undated = arg_bool(args, "undated");

    let has_scope = query.map(|q| !q.trim().is_empty()).unwrap_or(false)
        || date_from.is_some()
        || date_to.is_some()
        || list_arg.map(|s| !s.is_empty()).unwrap_or(false)
        || list_name.map(|s| !s.is_empty()).unwrap_or(false)
        || undated;
    if !has_scope {
        return ok_obj(json!({
            "error": "Refusing to delete: no scope given. Pass a query, a date range, list_id/list_name, or undated=true."
        }));
    }

    let mut tx = begin(state, user_id).await?;
    let (scoped, unmatched_name, _applied) = scoped_tasks(
        &mut *tx,
        user_id,
        query,
        parse_date_arg(date_from),
        parse_date_arg(date_to),
        list_arg,
        list_name,
        undated,
        TOOL_SEARCH_MAX,
        false,
        false,
    )
    .await
    .map_err(db_err)?;
    if let Some(name) = unmatched_name {
        tx.rollback().await.ok();
        return ok_obj(json!({
            "error": format!("No list named '{name}' was found, so nothing was deleted."),
            "deleted_count": 0,
        }));
    }

    let targets: Vec<Task> = scoped
        .into_iter()
        .filter(|t| t.parent_task_id.is_none())
        .collect();
    let ids: Vec<Uuid> = targets.iter().map(|t| t.id).collect();
    let deleted = if ids.is_empty() {
        0usize
    } else {
        soft_delete_ids(&mut *tx, user_id, &ids)
            .await
            .map_err(db_err)?;
        ids.len()
    };
    tx.commit().await.map_err(db_err)?;

    let mut note = "Tasks were moved to the Trash (restorable for 14 days).".to_string();
    if (ids.len() as i64) >= TOOL_SEARCH_MAX {
        note.push_str(
            " More matches may remain: call delete_matching_tasks again with the same scope.",
        );
    }
    let titles: Vec<Value> = targets
        .iter()
        .take(50)
        .map(|t| {
            json!({
                "title": t.title,
                "start_date": t.start_date.map(|d| d.to_string()),
            })
        })
        .collect();
    ok_obj(json!({
        "deleted_count": deleted,
        "failed_count": ids.len().saturating_sub(deleted),
        "deleted_titles": titles,
        "note": note,
    }))
}

async fn tool_get_task_details(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let raw = args.get("task_id").cloned().unwrap_or(Value::Null);
    let mut tx = begin(state, user_id).await?;
    let Some(task_id) = resolve_task_id(&mut tx, user_id, &raw).await? else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found" }));
    };
    let Some(t) = task::find_task(&mut *tx, task_id, user_id, false)
        .await
        .map_err(db_err)?
    else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found" }));
    };
    let mut tag_map = task::tags_for(&mut *tx, &[task_id]).await.map_err(db_err)?;
    let tag_values = tag_map.remove(&task_id).unwrap_or_default();
    let link_rows = sql_query!(
        "SELECT id, source_task_id, target_task_id, link_type::text AS link_type \
         FROM task_links WHERE user_id = $1 AND (source_task_id = $2 OR target_task_id = $2)",
    )
    .bind(user_id)
    .bind(task_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    let links: Vec<Value> = link_rows
        .iter()
        .map(|r| {
            json!({
                "id": r.get::<Uuid, _>("id").to_string(),
                "source_id": r.get::<Uuid, _>("source_task_id").to_string(),
                "target_id": r.get::<Uuid, _>("target_task_id").to_string(),
                "link_type": r.get::<String, _>("link_type"),
            })
        })
        .collect();
    let subtask_rows = sql_query!(
        "SELECT id, title, status::text AS status FROM tasks \
         WHERE parent_task_id = $1 AND user_id = $2 AND deleted_at IS NULL ORDER BY sort_order",
    )
    .bind(task_id)
    .bind(user_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    let subtasks: Vec<Value> = subtask_rows
        .iter()
        .map(|r| {
            json!({
                "id": r.get::<Uuid, _>("id").to_string(),
                "title": r.get::<String, _>("title"),
                "status": r.get::<String, _>("status"),
            })
        })
        .collect();
    tx.commit().await.map_err(db_err)?;

    ok_obj(json!({
        "id": t.id.to_string(),
        "title": t.title,
        "description": t.description,
        "status": t.status,
        "priority": t.priority,
        "start_date": t.start_date.map(|d| d.to_string()),
        "due_date": t.due_date.map(|d| d.to_string()),
        "reminder_enabled": t.reminder_enabled,
        "reminder_at": t.reminder_at.map(|v| v.to_rfc3339()),
        "reminder_inapp": t.reminder_inapp,
        "reminder_push": t.reminder_push,
        "reminder_email": t.reminder_email,
        "tags": tag_values,
        "links": links,
        "subtasks": subtasks,
    }))
}

async fn tool_link_tasks(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let source_raw = args.get("source_id").cloned().unwrap_or(Value::Null);
    let target_raw = args.get("target_id").cloned().unwrap_or(Value::Null);
    let link_type = arg_str(args, "link_type").unwrap_or("related").to_string();
    let (Some(source_id), Some(target_id)) = (safe_uuid(&source_raw), safe_uuid(&target_raw))
    else {
        return ok_obj(json!({ "error": "One or both tasks not found" }));
    };
    let mut tx = begin(state, user_id).await?;
    let source_ok = task::find_task(&mut *tx, source_id, user_id, false)
        .await
        .map_err(db_err)?
        .is_some();
    let target_ok = task::find_task(&mut *tx, target_id, user_id, false)
        .await
        .map_err(db_err)?
        .is_some();
    if !source_ok || !target_ok {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "One or both tasks not found" }));
    }
    let row = sql_query!(
        "INSERT INTO task_links (user_id, source_task_id, target_task_id, link_type) \
         VALUES ($1, $2, $3, $4::task_link_type) RETURNING id",
    )
    .bind(user_id)
    .bind(source_id)
    .bind(target_id)
    .bind(&link_type)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    let link_id: Uuid = row.get("id");
    tx.commit().await.map_err(db_err)?;
    ok_obj(json!({
        "created": true,
        "link": {
            "id": link_id.to_string(),
            "source_id": source_raw,
            "target_id": target_raw,
            "link_type": link_type,
        },
    }))
}

async fn tool_check_calendar(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let (date_from, date_to) = normalized_range(args);
    let Some((date_from, date_to)) = date_from.zip(date_to) else {
        return ok_obj(json!({
            "error": "A date is required",
            "note": "Pass date_from and date_to as YYYY-MM-DD."
        }));
    };
    let mut tx = begin(state, user_id).await?;
    let rows = sql_query!(
        "SELECT COALESCE(start_date, due_date)::text AS day, COUNT(*) AS count FROM tasks \
         WHERE user_id = $1 AND deleted_at IS NULL \
         AND COALESCE(start_date, due_date) IS NOT NULL \
         AND status::text NOT IN ('done', 'cancelled') \
         AND COALESCE(start_date, due_date) >= $2 AND COALESCE(start_date, due_date) <= $3 \
         GROUP BY COALESCE(start_date, due_date) ORDER BY COALESCE(start_date, due_date)",
    )
    .bind(user_id)
    .bind(date_from)
    .bind(date_to)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    let density: Vec<Value> = rows
        .iter()
        .map(|r| json!({ "date": r.get::<String, _>("day"), "count": r.get::<i64, _>("count") }))
        .collect();
    ok_obj(json!({
        "date_from": date_from.to_string(),
        "date_to": date_to.to_string(),
        "density": density,
    }))
}

async fn tool_suggest_subtasks(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let raw = args.get("task_id").cloned().unwrap_or(Value::Null);
    let Some(task_id) = safe_uuid(&raw) else {
        return ok_obj(json!({ "error": "Task not found" }));
    };
    let mut tx = begin(state, user_id).await?;
    let Some(t) = task::find_task(&mut *tx, task_id, user_id, false)
        .await
        .map_err(db_err)?
    else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found" }));
    };
    tx.commit().await.map_err(db_err)?;
    let suggestions: Vec<Value> = GENERIC_SUGGESTIONS.iter().map(|s| json!(s)).collect();
    ok_obj(json!({ "task_id": raw, "title": t.title, "suggestions": suggestions }))
}

async fn tool_detect_conflicts(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let raw = args.get("task_id").cloned().unwrap_or(Value::Null);
    let Some(task_id) = safe_uuid(&raw) else {
        return ok_obj(json!({ "error": "Task not found or has no date range" }));
    };
    let mut tx = begin(state, user_id).await?;
    let Some(t) = task::find_task(&mut *tx, task_id, user_id, false)
        .await
        .map_err(db_err)?
    else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found or has no date range" }));
    };
    let (Some(ts), Some(te)) = (t.start_date, t.due_date) else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found or has no date range" }));
    };
    let rows = sql_query!(
        "SELECT id, title, priority, start_date, due_date FROM tasks \
         WHERE user_id = $1 AND id <> $2 AND deleted_at IS NULL \
         AND status::text NOT IN ('done', 'cancelled') \
         AND COALESCE(start_date, due_date) <= $4 \
         AND COALESCE(due_date, start_date) >= $3 \
         ORDER BY priority ASC, COALESCE(start_date, due_date) LIMIT 3",
    )
    .bind(user_id)
    .bind(task_id)
    .bind(ts)
    .bind(te)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;

    let new_tier = task::normalize_priority(Some(t.priority as i64));
    let mut conflicts: Vec<Value> = Vec::new();
    let mut resolutions: Vec<Value> = Vec::new();
    for r in &rows {
        let id: Uuid = r.get("id");
        let prio: i16 = r.get("priority");
        let raw_title: String = r.get("title");
        let title = conflict_title(&raw_title);
        conflicts.push(json!({
            "id": id.to_string(),
            "title": title,
            "priority": prio,
            "start_date": r.get::<Option<NaiveDate>, _>("start_date").map(|d| d.to_string()),
            "due_date": r.get::<Option<NaiveDate>, _>("due_date").map(|d| d.to_string()),
        }));
        let ct_tier = task::normalize_priority(Some(prio as i64));
        let (action, reason) = if ct_tier < new_tier {
            (
                "suggest_move_new_task",
                format!("Existing task has higher priority ({ct_tier}) than new task ({new_tier})"),
            )
        } else if ct_tier == new_tier {
            (
                "conflict_warning",
                "Same priority - user should decide".to_string(),
            )
        } else {
            (
                "suggest_reschedule",
                format!("Lower priority ({ct_tier}) than new task ({new_tier})"),
            )
        };
        resolutions.push(json!({
            "action": action,
            "task_id": id.to_string(),
            "task_title": title,
            "reason": reason,
        }));
    }
    ok_obj(json!({
        "task_id": raw,
        "task_title": t.title,
        "task_priority": t.priority,
        "start_date": ts.to_string(),
        "due_date": te.to_string(),
        "conflict_count": conflicts.len(),
        "conflicts": conflicts,
        "suggested_resolutions": resolutions,
    }))
}

async fn tool_reschedule_task(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let raw = args.get("task_id").cloned().unwrap_or(Value::Null);
    let new_start = arg_str(args, "new_start_date");
    let new_due = arg_str(args, "new_due_date");
    let start_time_raw = arg_str(args, "new_start_time");
    let end_time_raw = arg_str(args, "new_end_time");
    let new_start_time = parse_time_arg(start_time_raw);
    let new_end_time = parse_time_arg(end_time_raw);
    if start_time_raw.is_some() && new_start_time.is_none() {
        return ok_obj(
            json!({ "error": "new_start_time must be a clock time such as 10:00 or 10am" }),
        );
    }
    if end_time_raw.is_some() && new_end_time.is_none() {
        return ok_obj(
            json!({ "error": "new_end_time must be a clock time such as 11:00 or 11am" }),
        );
    }
    let reason = arg_str(args, "reason").unwrap_or("").to_string();
    let parsed_new_start = parse_date_arg(new_start);
    let parsed_new_due = parse_date_arg(new_due);
    if new_start.is_some() && parsed_new_start.is_none() {
        return ok_obj(json!({ "error": "new_start_date must be a date in YYYY-MM-DD format" }));
    }
    if new_due.is_some() && parsed_new_due.is_none() {
        return ok_obj(json!({ "error": "new_due_date must be a date in YYYY-MM-DD format" }));
    }

    let mut tx = begin(state, user_id).await?;
    let Some(task_id) = resolve_task_id(&mut tx, user_id, &raw).await? else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found" }));
    };
    let Some(mut t) = task::find_task(&mut *tx, task_id, user_id, false)
        .await
        .map_err(db_err)?
    else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found" }));
    };
    if new_start.is_some() {
        t.start_date = parsed_new_start;
    }
    if new_due.is_some() {
        t.due_date = parsed_new_due;
    }
    if new_start_time.is_some() {
        t.start_time = new_start_time;
    }
    if new_end_time.is_some() {
        t.end_time = new_end_time;
    }
    tasks::persist_task(&mut *tx, &t).await.map_err(db_err)?;

    let mut conflict_info: Value = Value::Null;
    if let (Some(ts), Some(te)) = (t.start_date, t.due_date) {
        let rows = sql_query!(
            "SELECT id, title, priority FROM tasks \
             WHERE user_id = $1 AND id <> $2 AND deleted_at IS NULL \
             AND status::text NOT IN ('done', 'cancelled') \
             AND COALESCE(start_date, due_date) <= $4 \
             AND COALESCE(due_date, start_date) >= $3 \
             ORDER BY priority ASC, COALESCE(start_date, due_date) LIMIT 3",
        )
        .bind(user_id)
        .bind(task_id)
        .bind(ts)
        .bind(te)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_err)?;
        if !rows.is_empty() {
            let conflicts: Vec<Value> = rows
                .iter()
                .take(5)
                .map(|r| {
                    json!({
                        "id": r.get::<Uuid, _>("id").to_string(),
                        "title": r.get::<String, _>("title"),
                        "priority": r.get::<i16, _>("priority"),
                    })
                })
                .collect();
            conflict_info = json!({ "conflict_count": rows.len(), "conflicts": conflicts });
        }
    }
    tx.commit().await.map_err(db_err)?;
    ok_obj(json!({
        "rescheduled": true,
        "task_id": task_id.to_string(),
        "new_start_date": t.start_date.map(|d| d.to_string()),
        "new_due_date": t.due_date.map(|d| d.to_string()),
        "new_start_time": t.start_time.map(|v| v.format("%H:%M").to_string()),
        "new_end_time": t.end_time.map(|v| v.format("%H:%M").to_string()),
        "reason": reason,
        "conflicts": conflict_info,
    }))
}

async fn tool_reschedule_matching_tasks(
    state: &AppState,
    user_id: Uuid,
    args: &Value,
) -> ToolResult {
    let query = arg_str(args, "query");
    let date_from = arg_str(args, "date_from");
    let date_to = arg_str(args, "date_to");
    let list_arg = arg_str(args, "list_id");
    let list_name = arg_str(args, "list_name");
    let undated = arg_bool(args, "undated");
    let include_done = arg_bool(args, "include_done");
    let new_start_raw = arg_str(args, "new_start_date");
    let new_due_raw = arg_str(args, "new_due_date");
    let start_time_raw = arg_str(args, "new_start_time");
    let end_time_raw = arg_str(args, "new_end_time");

    let has_scope = query.map(|q| !q.trim().is_empty()).unwrap_or(false)
        || date_from.is_some()
        || date_to.is_some()
        || list_arg.map(|s| !s.is_empty()).unwrap_or(false)
        || list_name.map(|s| !s.trim().is_empty()).unwrap_or(false)
        || undated;
    if !has_scope {
        return ok_obj(json!({
            "error": "Refusing to reschedule: no scope given. Pass a query, a date range, list_id/list_name, or undated=true.",
            "rescheduled_count": 0,
        }));
    }

    let parsed_new_start = parse_date_arg(new_start_raw);
    let parsed_new_due = parse_date_arg(new_due_raw);
    if new_start_raw.is_some() && parsed_new_start.is_none() {
        return ok_obj(json!({
            "error": "new_start_date must be a date in YYYY-MM-DD format",
            "rescheduled_count": 0,
        }));
    }
    if new_due_raw.is_some() && parsed_new_due.is_none() {
        return ok_obj(json!({
            "error": "new_due_date must be a date in YYYY-MM-DD format",
            "rescheduled_count": 0,
        }));
    }
    let new_start_time = parse_time_arg(start_time_raw);
    let new_end_time = parse_time_arg(end_time_raw);
    if start_time_raw.is_some() && new_start_time.is_none() {
        return ok_obj(json!({
            "error": "new_start_time must be a clock time such as 10:00 or 10am",
            "rescheduled_count": 0,
        }));
    }
    if end_time_raw.is_some() && new_end_time.is_none() {
        return ok_obj(json!({
            "error": "new_end_time must be a clock time such as 11:00 or 11am",
            "rescheduled_count": 0,
        }));
    }
    if parsed_new_start.is_none()
        && parsed_new_due.is_none()
        && new_start_time.is_none()
        && new_end_time.is_none()
    {
        return ok_obj(json!({
            "error": "Refusing to reschedule: pass at least one of new_start_date, new_due_date, new_start_time or new_end_time.",
            "rescheduled_count": 0,
        }));
    }

    let mut tx = begin(state, user_id).await?;
    let (scoped, unmatched_name, _applied) = scoped_tasks(
        &mut *tx,
        user_id,
        query,
        parse_date_arg(date_from),
        parse_date_arg(date_to),
        list_arg,
        list_name,
        undated,
        TOOL_SEARCH_MAX,
        false,
        !include_done,
    )
    .await
    .map_err(db_err)?;
    if let Some(name) = unmatched_name {
        tx.rollback().await.ok();
        return ok_obj(json!({
            "error": format!("No list named '{name}' was found, so nothing was rescheduled."),
            "rescheduled_count": 0,
        }));
    }

    let targets: Vec<Task> = scoped
        .into_iter()
        .filter(|t| t.parent_task_id.is_none())
        .collect();
    let mut changed_titles: Vec<Value> = Vec::new();
    let rescheduled = targets.len();
    for mut t in targets {
        let previous_start = t.start_date.map(|d| d.to_string());
        let previous_due = t.due_date.map(|d| d.to_string());
        if let Some(d) = parsed_new_start {
            t.start_date = Some(d);
            if parsed_new_due.is_none() {
                t.due_date = Some(d);
            }
        }
        if let Some(d) = parsed_new_due {
            t.due_date = Some(d);
        }
        if new_start_time.is_some() {
            t.start_time = new_start_time;
        }
        if new_end_time.is_some() {
            t.end_time = new_end_time;
        }
        tasks::persist_task(&mut *tx, &t).await.map_err(db_err)?;
        if changed_titles.len() < 50 {
            changed_titles.push(json!({
                "title": t.title,
                "previous_start_date": previous_start,
                "previous_due_date": previous_due,
                "new_start_date": t.start_date.map(|d| d.to_string()),
                "new_due_date": t.due_date.map(|d| d.to_string()),
            }));
        }
    }
    tx.commit().await.map_err(db_err)?;

    let mut note = if include_done {
        "All matching tasks (including done/cancelled) were rescheduled.".to_string()
    } else {
        "Only open (not done) tasks were rescheduled; done and cancelled tasks were left unchanged."
            .to_string()
    };
    if (rescheduled as i64) >= TOOL_SEARCH_MAX {
        note.push_str(
            " More matches may remain: call reschedule_matching_tasks again with the same scope.",
        );
    }
    ok_obj(json!({
        "rescheduled_count": rescheduled,
        "rescheduled_titles": changed_titles,
        "note": note,
    }))
}

async fn tool_list_tasks_by_date_range(
    state: &AppState,
    user_id: Uuid,
    args: &Value,
) -> ToolResult {
    let (date_from, date_to) = normalized_range(args);
    let Some((date_from, date_to)) = date_from.zip(date_to) else {
        // No usable date used to mean "every comparison is NULL" and a silent
        // empty list, which the model then narrated as "nothing scheduled".
        return ok_obj(json!({
            "error": "A date is required",
            "note": "Pass date_from and date_to as YYYY-MM-DD (use the same date for a single day)."
        }));
    };
    let list_arg = arg_str(args, "list_id").and_then(safe_uuid_str);

    let mut tx = begin(state, user_id).await?;
    let rows = sql_query!(
        "SELECT id, title, priority, status::text AS status, start_date, due_date, description \
         FROM tasks WHERE user_id = $1 AND deleted_at IS NULL \
         AND status::text NOT IN ('done', 'cancelled') \
         AND (start_date IS NOT NULL OR due_date IS NOT NULL) \
         AND ((start_date >= $2 AND start_date <= $3) \
              OR (due_date >= $2 AND due_date <= $3) \
              OR (COALESCE(start_date, due_date) <= $2 AND COALESCE(due_date, start_date) >= $3)) \
         AND ($4::uuid IS NULL OR list_id = $4) \
         ORDER BY COALESCE(start_date, due_date)",
    )
    .bind(user_id)
    .bind(date_from)
    .bind(date_to)
    .bind(list_arg)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;

    let tasks: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.get::<Uuid, _>("id").to_string(),
                "title": r.get::<String, _>("title"),
                "priority": r.get::<i16, _>("priority"),
                "status": r.get::<String, _>("status"),
                "start_date": r.get::<Option<NaiveDate>, _>("start_date").map(|d| d.to_string()),
                "due_date": r.get::<Option<NaiveDate>, _>("due_date").map(|d| d.to_string()),
                "description": desc_snippet(r.get::<Option<String>, _>("description").as_deref()),
            })
        })
        .collect();
    let mut fields = Map::new();
    fields.insert("date_from".to_string(), json!(date_from.to_string()));
    fields.insert("date_to".to_string(), json!(date_to.to_string()));
    fields.insert("count".to_string(), json!(tasks.len()));
    ok1(bounded_list_payload(
        fields,
        "tasks",
        tasks,
        TOOL_LIST_BUDGET,
    ))
}

async fn tool_suggest_best_time(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let desired_date = parse_date_arg(arg_str(args, "desired_date"));
    let duration_hours = args.get("duration_hours").cloned().unwrap_or(json!(1));
    let min_priority = arg_i64(args, "min_priority_to_consider").unwrap_or(2);

    let allowed: Vec<i16> = (1i16..=3).filter(|p| (*p as i64) <= min_priority).collect();
    let mut tx = begin(state, user_id).await?;
    let rows = sql_query!(
        "SELECT priority FROM tasks WHERE user_id = $1 AND deleted_at IS NULL \
         AND start_date = $2 AND status::text NOT IN ('done', 'cancelled') \
         AND priority = ANY($3) ORDER BY priority ASC",
    )
    .bind(user_id)
    .bind(desired_date)
    .bind(&allowed)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;

    let day_count = rows.len();
    let mut suggestions: Vec<String> = Vec::new();
    if day_count <= 3 {
        suggestions.push("morning slot (9am-12pm)".to_string());
        suggestions.push("afternoon slot (1pm-5pm)".to_string());
    } else if day_count <= 5 {
        suggestions.push("early morning (7am-9am)".to_string());
        suggestions.push("late afternoon (4pm-6pm)".to_string());
    } else {
        suggestions.push("day is crowded - consider adjacent dates".to_string());
        let tomorrow = Utc::now().date_naive() + Duration::days(1);
        suggestions.push(format!("suggest checking {} instead", tomorrow));
    }
    ok_obj(json!({
        "desired_date": desired_date.map(|d| d.to_string()),
        "duration_hours": duration_hours,
        "tasks_that_day": day_count,
        "suggestions": suggestions,
    }))
}

async fn tool_get_upcoming_deadlines(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let days_ahead = arg_i64(args, "days_ahead").unwrap_or(7);
    let today = Utc::now().date_naive();
    let end = today + Duration::days(days_ahead);
    let mut tx = begin(state, user_id).await?;
    let rows = sql_query!(
        "SELECT id, title, priority, due_date, status::text AS status FROM tasks \
         WHERE user_id = $1 AND deleted_at IS NULL AND due_date IS NOT NULL \
         AND status::text NOT IN ('done', 'cancelled') \
         AND due_date >= $2 AND due_date <= $3 ORDER BY due_date, priority ASC",
    )
    .bind(user_id)
    .bind(today)
    .bind(end)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    let deadlines: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.get::<Uuid, _>("id").to_string(),
                "title": r.get::<String, _>("title"),
                "priority": r.get::<i16, _>("priority"),
                "due_date": r.get::<NaiveDate, _>("due_date").to_string(),
                "status": r.get::<String, _>("status"),
            })
        })
        .collect();
    ok_obj(json!({
        "days_ahead": days_ahead,
        "count": deadlines.len(),
        "deadlines": deadlines,
    }))
}

async fn tool_batch_create_tasks(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let batch = args
        .get("tasks")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    if batch.len() > 50 {
        return ok_obj(json!({ "error": "Too many tasks in one batch (max 50)" }));
    }
    // Top-level scope/section arguments apply to every item that does not set
    // its own, so "add these to the Important section" reaches every task.
    let inheritance = [
        "list_name",
        "list_id",
        "section_name",
        "board_section_name",
        "board_section_id",
        "section_id",
        "section_kind",
    ];
    let mut effective: Vec<Value> = Vec::with_capacity(batch.len());
    for item in &batch {
        let mut merged = item.clone();
        if let Some(obj) = merged.as_object_mut() {
            if let Some(parent) = args.as_object() {
                for key in inheritance {
                    if !obj.contains_key(key) {
                        if let Some(value) = parent.get(key) {
                            obj.insert(key.to_string(), value.clone());
                        }
                    }
                }
            }
        }
        effective.push(merged);
    }
    // Pre-resolve lists and sections before creating anything, so a bad
    // section name never leaves a partial batch in Unsorted.
    let mut resolved: Vec<(Option<Uuid>, Option<SectionInfo>)> =
        Vec::with_capacity(effective.len());
    for item in &effective {
        let resolved_list = resolve_create_list(state, user_id, item).await?;
        let outcome = resolve_section_for_args(
            state,
            user_id,
            item,
            arg_str(item, "section_kind"),
            resolved_list,
        )
        .await?;
        let section = match outcome {
            SectionArg::Unspecified | SectionArg::Clear => None,
            SectionArg::Assigned(section) => Some(section),
            SectionArg::NotFound {
                requested,
                available,
            } => {
                return ok_obj(json!({
                    "created_count": 0,
                    "created": false,
                    "error": format!("Section '{requested}' not found, so no tasks were created."),
                    "available_sections": available,
                    "hint": "Call list_sections to see the exact section titles, then retry batch_create_tasks with section_name. Do not leave the tasks in Unsorted when the user named a section.",
                }));
            }
        };
        resolved.push((resolved_list, section));
    }
    // A duration ("make it last 10 days") was once turned into ten tasks, one
    // per day. Three or more entries sharing a title is that pattern, never an
    // intended batch, so keep the first and report the collapse.
    let mut title_counts: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    for item in &effective {
        let t = item
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("Untitled")
            .trim()
            .to_lowercase();
        *title_counts.entry(t).or_insert(0) += 1;
    }
    let mut collapsed: Vec<String> = Vec::new();
    let mut seen_repeated: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut created: Vec<Value> = Vec::new();
    for (idx, item) in effective.iter().enumerate() {
        let raw_title = item
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("Untitled");
        let mut title: String = raw_title.trim().chars().take(500).collect();
        if title.is_empty() {
            title = "Untitled".to_string();
        }
        let key = title.to_lowercase();
        if title_counts.get(&key).copied().unwrap_or(0) >= 3 {
            if !seen_repeated.insert(key.clone()) {
                collapsed.push(title.clone());
                continue;
            }
        }
        let (resolved_list, section) = &resolved[idx];
        let mut req = build_create_request(item, &title, None, *resolved_list);
        if let Some(section) = section {
            apply_section_to_request(&mut req, section);
        }
        let value = tasks::svc_create_task(state, user_id, req).await?;
        let mut entry = json!({
            "id": value.get("id").cloned().unwrap_or(Value::Null),
            "title": value.get("title").cloned().unwrap_or(Value::Null),
        });
        if let Some(section) = section {
            entry["section"] = json!({
                "id": section.id.to_string(),
                "title": section.title,
                "kind": section.kind,
                "status": section.status,
            });
        }
        created.push(entry);
    }
    if collapsed.is_empty() {
        return ok_obj(json!({ "created_count": created.len(), "tasks": created }));
    }
    ok_obj(json!({
        "created_count": created.len(),
        "tasks": created,
        "collapsed_duplicates": collapsed.len(),
        "note": "Repeated identical titles were collapsed into one task. A duration is a single task with a due_date, not one task per day.",
    }))
}

async fn tool_add_event(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let title = arg_str(args, "title").unwrap_or("Untitled").to_string();
    let resolved_list = resolve_create_list(state, user_id, args).await?;
    let section_outcome = resolve_section_for_args(
        state,
        user_id,
        args,
        arg_str(args, "section_kind"),
        resolved_list,
    )
    .await?;
    let section_assigned = match section_outcome {
        SectionArg::Unspecified | SectionArg::Clear => None,
        SectionArg::Assigned(section) => Some(section),
        SectionArg::NotFound {
            requested,
            available,
        } => {
            return ok_obj(json!({
                "created": false,
                "error": format!("Section '{requested}' not found, so the event was not created."),
                "available_sections": available,
                "hint": "Call list_sections to see the exact section titles, then retry add_event with section_name.",
            }));
        }
    };
    let mut req = build_create_request(args, &title, Some(2), resolved_list);
    if let Some(section) = &section_assigned {
        apply_section_to_request(&mut req, section);
    }
    let created = tasks::svc_create_task(state, user_id, req).await?;
    let task_id = created
        .get("id")
        .and_then(|v| v.as_str())
        .and_then(|s| Uuid::parse_str(s).ok());
    let ts = parse_date_arg(created.get("start_date").and_then(|v| v.as_str()));
    let te = parse_date_arg(created.get("due_date").and_then(|v| v.as_str()));
    let new_prio = task::normalize_priority(Some(
        created
            .get("priority")
            .and_then(|v| v.as_i64())
            .unwrap_or(2),
    ));

    let mut payload = json!({
        "created": true,
        "task": {
            "id": created.get("id").cloned().unwrap_or(Value::Null),
            "title": created.get("title").cloned().unwrap_or(Value::Null),
            "start_date": created.get("start_date").cloned().unwrap_or(Value::Null),
        },
    });
    if let Some(section) = &section_assigned {
        payload["section"] = json!({
            "id": section.id.to_string(),
            "title": section.title,
            "kind": section.kind,
            "status": section.status,
        });
    }
    if let (Some(tid), Some(ts)) = (task_id, ts) {
        let te = te.unwrap_or(ts);
        let mut tx = begin(state, user_id).await?;
        let rows = sql_query!(
            "SELECT id, title, priority, start_date FROM tasks \
             WHERE user_id = $1 AND id <> $2 AND deleted_at IS NULL \
             AND status::text NOT IN ('done', 'cancelled') \
             AND COALESCE(start_date, due_date) <= $4 \
             AND COALESCE(due_date, start_date) >= $3 \
             ORDER BY priority ASC, COALESCE(start_date, due_date) LIMIT 3",
        )
        .bind(user_id)
        .bind(tid)
        .bind(ts)
        .bind(te)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_err)?;
        tx.commit().await.map_err(db_err)?;
        let mut conflicts: Vec<Value> = Vec::new();
        for r in &rows {
            let id: Uuid = r.get("id");
            if id == tid {
                continue;
            }
            let prio: i16 = r.get("priority");
            let raw_title: String = r.get("title");
            conflicts.push(json!({
                "id": id.to_string(),
                "title": conflict_title(&raw_title),
                "priority": prio,
                "start_date": r.get::<Option<NaiveDate>, _>("start_date").map(|d| d.to_string()),
                "outranks_new": task::normalize_priority(Some(prio as i64)) < new_prio,
            }));
        }
        if !conflicts.is_empty() {
            payload["conflict_warning"] = json!({
                "conflict_count": conflicts.len(),
                "message": "This event overlaps existing tasks. Mention at most these top 3 conflicts, one compact line each, e.g. `Conflict: \"Dentist\" (2026-12-19, priority 1)`. Do not list more or use verbose multi-line blocks.",
                "conflicts": conflicts,
            });
        }
    }
    ok_obj(payload)
}

async fn tool_cancel_task_by_keywords(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let query = arg_str(args, "query").unwrap_or("").trim().to_string();
    let date_arg = parse_date_arg(arg_str(args, "date"));
    let mut cancelled: Vec<Value> = Vec::new();
    if !query.is_empty() {
        let pattern = format!("%{query}%");
        let mut tx = begin(state, user_id).await?;
        let rows = sql_query!(
            "SELECT id, title, start_date FROM tasks WHERE user_id = $1 AND deleted_at IS NULL \
             AND status::text NOT IN ('done', 'cancelled') \
             AND lower(title) LIKE lower($2) \
             AND ($3::date IS NULL OR start_date = $3) \
             ORDER BY start_date LIMIT 20",
        )
        .bind(user_id)
        .bind(&pattern)
        .bind(date_arg)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_err)?;
        for r in &rows {
            let id: Uuid = r.get("id");
            sql_query!(
                "UPDATE tasks SET status = 'cancelled'::task_status, updated_at = now() WHERE id = $1",
            )
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
            cancelled.push(json!({
                "id": id.to_string(),
                "title": r.get::<String, _>("title"),
                "start_date": r.get::<Option<NaiveDate>, _>("start_date").map(|d| d.to_string()),
            }));
        }
        tx.commit().await.map_err(db_err)?;
    }
    ok_obj(json!({
        "cancelled_count": cancelled.len(),
        "cancelled": cancelled,
        "note": "Tasks were marked cancelled, not deleted. If cancelled_count == 0, no open task matched - ask the user which task they mean.",
    }))
}

async fn tool_get_subtasks(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let raw = args.get("task_id").cloned().unwrap_or(Value::Null);
    let mut tx = begin(state, user_id).await?;
    let Some(task_id) = resolve_task_id(&mut *tx, user_id, &raw).await? else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found" }));
    };
    let Some(parent) = task::find_task(&mut *tx, task_id, user_id, false)
        .await
        .map_err(db_err)?
    else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found" }));
    };
    let rows = sql_query!(
        "SELECT id, title, status::text AS status, priority, sort_order, description FROM tasks \
         WHERE parent_task_id = $1 AND user_id = $2 AND deleted_at IS NULL ORDER BY sort_order",
    )
    .bind(parent.id)
    .bind(user_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    let subtasks: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.get::<Uuid, _>("id").to_string(),
                "title": r.get::<String, _>("title"),
                "status": r.get::<String, _>("status"),
                "priority": r.get::<i16, _>("priority"),
                "sort_order": r.get::<i32, _>("sort_order"),
                "description": r.get::<Option<String>, _>("description"),
            })
        })
        .collect();
    ok_obj(json!({ "task_id": raw, "count": subtasks.len(), "subtasks": subtasks }))
}

async fn tool_create_subtask(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let raw = args
        .get("task_id")
        .or_else(|| args.get("parent_task_id"))
        .cloned()
        .unwrap_or(Value::Null);
    let title = arg_str(args, "title").unwrap_or("").to_string();
    let description = arg_str(args, "description").map(|s| s.to_string());

    let mut tx = begin(state, user_id).await?;
    let Some(task_id) = resolve_task_id(&mut *tx, user_id, &raw).await? else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found" }));
    };
    let Some(parent) = task::find_task(&mut *tx, task_id, user_id, false)
        .await
        .map_err(db_err)?
    else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found" }));
    };
    let sort_order: i32 = sql_query_scalar_infer!(
        "SELECT COALESCE(MAX(sort_order), -1) + 1 FROM tasks WHERE parent_task_id = $1"
    )
    .bind(parent.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    let row = sql_query!(
        "INSERT INTO tasks (user_id, parent_task_id, title, description, status, priority, sort_order) \
         VALUES ($1, $2, $3, $4, 'todo'::task_status, $5, $6) RETURNING id",
    )
    .bind(user_id)
    .bind(parent.id)
    .bind(&title)
    .bind(&description)
    .bind(parent.priority)
    .bind(sort_order)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    let child_id: Uuid = row.get("id");
    tx.commit().await.map_err(db_err)?;
    ok_obj(json!({
        "created": true,
        "subtask": { "id": child_id.to_string(), "title": title, "status": "todo" },
    }))
}

async fn tool_update_subtask(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let raw_parent = args.get("task_id").cloned().unwrap_or(Value::Null);
    let raw_child = args.get("subtask_id").cloned().unwrap_or(Value::Null);
    let (Some(parent_id), Some(child_id)) = (safe_uuid(&raw_parent), safe_uuid(&raw_child)) else {
        return ok_obj(json!({ "error": "Subtask not found" }));
    };
    let fields = update_fields_from_args(args, UPDATE_SUBTASK_FIELDS);
    if fields.is_empty() {
        return ok_obj(json!({
            "error": "No fields to update",
            "hint": "Pass at least one of title, description, status, or priority in the fields object.",
            "valid_fields": UPDATE_SUBTASK_FIELDS,
        }));
    }

    let mut tx = begin(state, user_id).await?;
    if task::find_task(&mut *tx, parent_id, user_id, false)
        .await
        .map_err(db_err)?
        .is_none()
    {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found" }));
    }
    let Some(mut child) = task::find_task(&mut *tx, child_id, user_id, false)
        .await
        .map_err(db_err)?
    else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Subtask not found" }));
    };
    if child.parent_task_id != Some(parent_id) {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Subtask not found" }));
    }

    let mut payloads: Vec<String> = Vec::new();
    let mut applied: Vec<String> = Vec::new();
    for (key, value) in &fields {
        match key.as_str() {
            "title" => match value.as_str().map(str::trim) {
                Some(title) if !title.is_empty() => {
                    child.title = title.to_string();
                    applied.push(key.clone());
                }
                _ => payloads.push(obj_str(&json!({
                    "error": "title must be a non-empty string"
                }))),
            },
            "description" => {
                if value.is_null() {
                    child.description = None;
                    applied.push(key.clone());
                } else if let Some(s) = value.as_str() {
                    child.description = Some(s.to_string());
                    applied.push(key.clone());
                } else {
                    payloads.push(obj_str(&json!({
                        "error": "description must be a string or null"
                    })));
                }
            }
            "status" => {
                let status = value.as_str().unwrap_or("");
                if matches!(
                    status,
                    "backlog" | "todo" | "in_progress" | "done" | "cancelled"
                ) {
                    child.status = status.to_string();
                    applied.push(key.clone());
                } else {
                    payloads.push(obj_str(&json!({
                        "error": "status must be one of backlog, todo, in_progress, done, cancelled"
                    })));
                }
            }
            "priority" => match value.as_i64() {
                Some(priority) => {
                    child.priority = task::normalize_priority(Some(priority));
                    applied.push(key.clone());
                }
                None => payloads.push(obj_str(&json!({
                    "error": "priority must be a number (1 = high, 2 = medium, 3 = low)"
                }))),
            },
            other => payloads.push(obj_str(&json!({
                "error": format!("Unknown field: {other}"),
                "valid_fields": UPDATE_SUBTASK_FIELDS,
            }))),
        }
    }

    if applied.is_empty() {
        tx.rollback().await.ok();
        return Ok(payloads);
    }

    let completed = fields.get("status").and_then(|v| v.as_str()) == Some("done");
    tasks::persist_task(&mut *tx, &child)
        .await
        .map_err(db_err)?;
    if completed {
        sql_query!("UPDATE tasks SET completed_at = now() WHERE id = $1 AND user_id = $2")
            .bind(child.id)
            .bind(user_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
    }
    tx.commit().await.map_err(db_err)?;

    let had_error = payloads.iter().any(|p| {
        serde_json::from_str::<Value>(p)
            .map(|v| v.get("error").is_some())
            .unwrap_or(false)
    });
    if had_error {
        payloads.push(obj_str(&json!({ "partial": true, "applied": applied })));
    } else {
        payloads.push(obj_str(&json!({
            "updated": true,
            "subtask": {
                "id": child.id.to_string(),
                "title": child.title,
                "status": child.status,
                "priority": child.priority,
            },
        })));
    }
    Ok(payloads)
}

async fn tool_delete_subtask(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let raw_parent = args.get("task_id").cloned().unwrap_or(Value::Null);
    let raw_child = args.get("subtask_id").cloned().unwrap_or(Value::Null);
    let (Some(parent_id), Some(child_id)) = (safe_uuid(&raw_parent), safe_uuid(&raw_child)) else {
        return ok_obj(json!({ "error": "Subtask not found" }));
    };
    let mut tx = begin(state, user_id).await?;
    if task::find_task(&mut *tx, parent_id, user_id, false)
        .await
        .map_err(db_err)?
        .is_none()
    {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found" }));
    }
    let Some(child) = task::find_task(&mut *tx, child_id, user_id, false)
        .await
        .map_err(db_err)?
    else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Subtask not found" }));
    };
    if child.parent_task_id != Some(parent_id) {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Subtask not found" }));
    }
    sql_query!("DELETE FROM tasks WHERE id = $1 AND user_id = $2")
        .bind(child.id)
        .bind(user_id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    ok_obj(json!({ "deleted": true, "subtask_id": raw_child }))
}

async fn tool_reorder_subtasks(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let raw = args.get("task_id").cloned().unwrap_or(Value::Null);
    let Some(task_id) = safe_uuid(&raw) else {
        return ok_obj(json!({ "error": "Task not found" }));
    };
    let ordered_raw: Vec<Value> = args
        .get("ordered_ids")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let mut tx = begin(state, user_id).await?;
    if task::find_task(&mut *tx, task_id, user_id, false)
        .await
        .map_err(db_err)?
        .is_none()
    {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found" }));
    }
    let rows = sql_query!(
        "SELECT id FROM tasks WHERE parent_task_id = $1 AND user_id = $2 AND deleted_at IS NULL",
    )
    .bind(task_id)
    .bind(user_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    let children: std::collections::HashSet<Uuid> =
        rows.iter().map(|r| r.get::<Uuid, _>("id")).collect();

    let mut ordered: Vec<Value> = Vec::new();
    for (rank, raw_child) in ordered_raw.iter().enumerate() {
        let Some(child_id) = safe_uuid(raw_child) else {
            continue;
        };
        if !children.contains(&child_id) {
            continue;
        }
        sql_query!("UPDATE tasks SET sort_order = $2 WHERE id = $1")
            .bind(child_id)
            .bind(rank as i32)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        ordered.push(json!({ "id": child_id.to_string(), "sort_order": rank }));
    }
    tx.commit().await.map_err(db_err)?;
    ok_obj(json!({ "reordered": true, "subtasks": ordered }))
}

async fn tool_convert_description_to_subtasks(
    state: &AppState,
    user_id: Uuid,
    args: &Value,
) -> ToolResult {
    let raw = args.get("task_id").cloned().unwrap_or(Value::Null);
    let mut tx = begin(state, user_id).await?;
    let Some(task_id) = resolve_task_id(&mut *tx, user_id, &raw).await? else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found" }));
    };
    let Some(parent) = task::find_task(&mut *tx, task_id, user_id, false)
        .await
        .map_err(db_err)?
    else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found" }));
    };
    let items = tasks::split_bullets(parent.description.as_deref());
    let mut created: Vec<Value> = Vec::new();
    for (rank, title) in items.iter().enumerate() {
        let trimmed: String = title.chars().take(500).collect();
        let row = sql_query!(
            "INSERT INTO tasks (user_id, parent_task_id, title, status, priority, sort_order) \
             VALUES ($1, $2, $3, 'todo'::task_status, $4, $5) RETURNING id",
        )
        .bind(user_id)
        .bind(parent.id)
        .bind(&trimmed)
        .bind(parent.priority)
        .bind(rank as i32)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;
        created.push(json!({ "id": row.get::<Uuid, _>("id").to_string(), "title": trimmed }));
    }
    sql_query!("UPDATE tasks SET description = NULL, updated_at = now() WHERE id = $1")
        .bind(parent.id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    ok_obj(json!({
        "converted": true,
        "subtask_count": created.len(),
        "subtasks": created,
    }))
}

async fn tool_convert_subtasks_to_description(
    state: &AppState,
    user_id: Uuid,
    args: &Value,
) -> ToolResult {
    let raw = args.get("task_id").cloned().unwrap_or(Value::Null);
    let mut tx = begin(state, user_id).await?;
    let Some(task_id) = resolve_task_id(&mut *tx, user_id, &raw).await? else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found" }));
    };
    let Some(parent) = task::find_task(&mut *tx, task_id, user_id, false)
        .await
        .map_err(db_err)?
    else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found" }));
    };
    let rows = sql_query!(
        "SELECT id, title FROM tasks WHERE parent_task_id = $1 AND user_id = $2 \
         AND deleted_at IS NULL ORDER BY sort_order, created_at",
    )
    .bind(task_id)
    .bind(user_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    let description: Option<String> = if rows.is_empty() {
        None
    } else {
        let bullets = rows
            .iter()
            .map(|r| format!("- {}", r.get::<String, _>("title")))
            .collect::<Vec<_>>()
            .join("\n");
        Some(
            match parent
                .description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(existing) => format!("{existing}\n\n{bullets}"),
                None => bullets,
            },
        )
    };
    let subtask_count = rows.len();
    if !rows.is_empty() {
        let child_ids: Vec<Uuid> = rows.iter().map(|r| r.get::<Uuid, _>("id")).collect();
        sql_query!("DELETE FROM tasks WHERE id = ANY($1) AND user_id = $2")
            .bind(&child_ids)
            .bind(user_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        sql_query!("UPDATE tasks SET description = $2, updated_at = now() WHERE id = $1")
            .bind(task_id)
            .bind(&description)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
    }
    tx.commit().await.map_err(db_err)?;
    ok_obj(json!({
        "converted": true,
        "task_id": task_id.to_string(),
        "subtask_count": subtask_count,
        "description": description,
    }))
}

async fn tool_complete_task(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let raw = args.get("task_id").cloned().unwrap_or(Value::Null);
    let mut tx = begin(state, user_id).await?;
    let Some(task_id) = resolve_task_id(&mut tx, user_id, &raw).await? else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found", "task_id": raw }));
    };
    let exists = task::find_task(&mut *tx, task_id, user_id, false)
        .await
        .map_err(db_err)?;
    let Some(mut target) = exists else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found" }));
    };
    sql_query!(
        "UPDATE tasks SET status = 'done'::task_status, completed_at = now(), \
         reminder_at = NULL, updated_at = now() \
         WHERE id = $1 AND user_id = $2",
    )
    .bind(task_id)
    .bind(user_id)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    // Same-named siblings are the reason "mark dentist done" once completed two
    // tasks: the model saw a list and acted on each. Report the exact task that
    // changed and say the siblings were left alone.
    let others: i64 = sql_query_scalar_infer!(
        "SELECT count(*) FROM tasks WHERE user_id = $1 AND deleted_at IS NULL \
         AND lower(title) = lower($2) AND id <> $3 AND status <> 'done'::task_status",
    )
    .bind(user_id)
    .bind(&target.title)
    .bind(task_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    target.status = "done".to_string();
    ok_obj(json!({
        "completed": true,
        "task_id": task_id.to_string(),
        "title": target.title,
        "start_date": target.start_date.map(|d| d.format("%Y-%m-%d").to_string()),
        "due_date": target.due_date.map(|d| d.format("%Y-%m-%d").to_string()),
        "status": "done",
        "other_same_name_tasks": others,
        "note": "Only this task was changed. Do not complete same-named tasks unless the user asks.",
    }))
}

async fn tool_duplicate_task(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let raw = args.get("task_id").cloned().unwrap_or(Value::Null);
    let mut tx = begin(state, user_id).await?;
    // Accept a title as well as a UUID, like the other task tools; the model
    // often passes the visible task name straight to duplicate_task.
    let Some(task_id) = resolve_task_id(&mut *tx, user_id, &raw).await? else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found", "task_id": raw }));
    };
    let Some(t) = task::find_task(&mut *tx, task_id, user_id, false)
        .await
        .map_err(db_err)?
    else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found" }));
    };
    let row = sql_query!(
        "INSERT INTO tasks (user_id, parent_task_id, title, description, status, priority, \
         start_date, due_date, start_time, end_time, is_all_day, estimated_minutes, \
         recurrence_rule, recurrence_end_date, sort_order, is_archived, list_id) \
         VALUES ($1, $2, $3, $4, 'todo'::task_status, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, false, $15) \
         RETURNING id",
    )
    .bind(user_id)
    .bind(t.parent_task_id)
    .bind(&t.title)
    .bind(&t.description)
    .bind(t.priority)
    .bind(t.start_date)
    .bind(t.due_date)
    .bind(t.start_time)
    .bind(t.end_time)
    .bind(t.is_all_day)
    .bind(t.estimated_minutes)
    .bind(&t.recurrence_rule)
    .bind(t.recurrence_end_date)
    .bind(t.sort_order)
    .bind(t.list_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    let new_id: Uuid = row.get("id");
    tx.commit().await.map_err(db_err)?;
    ok_obj(json!({ "created": true, "task": { "id": new_id.to_string(), "title": t.title } }))
}

async fn tool_list_tags(state: &AppState, user_id: Uuid) -> ToolResult {
    let arr = tags::svc_list_tags(state, user_id).await?;
    let list = arr.as_array().cloned().unwrap_or_default();
    let note = if list.is_empty() {
        "No tags exist yet. add_tag_to_task creates a tag automatically, so call it with tag_name even when this list is empty."
    } else {
        "add_tag_to_task also creates a new tag if the name is not listed here."
    };
    ok_obj(json!({ "count": list.len(), "tags": list, "note": note }))
}

async fn tool_add_tag_to_task(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let raw = args.get("task_id").cloned().unwrap_or(Value::Null);
    let tag_name = arg_str(args, "tag_name").unwrap_or("").trim().to_string();
    if tag_name.is_empty() {
        return ok_obj(json!({ "error": "tag_name is required" }));
    }
    let mut tx = begin(state, user_id).await?;
    let Some(task_id) = resolve_task_id(&mut tx, user_id, &raw).await? else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found" }));
    };
    tx.rollback().await.ok();
    match tags::svc_add_tag_to_task(state, user_id, task_id, tag_name).await {
        Ok(tag) => ok_obj(json!({
            "added": true,
            "task_id": task_id.to_string(),
            "tag": {
                "id": tag.get("id").cloned().unwrap_or(Value::Null),
                "name": tag.get("name").cloned().unwrap_or(Value::Null),
            },
        })),
        Err(ApiError::NotFound(_)) => ok_obj(json!({ "error": "Task not found" })),
        Err(other) => Err(other),
    }
}

async fn tool_get_task_stats(state: &AppState, user_id: Uuid) -> ToolResult {
    let mut tx = begin(state, user_id).await?;
    let rows = sql_query!(
        "SELECT status::text AS status, COUNT(*) AS count FROM tasks \
         WHERE user_id = $1 AND deleted_at IS NULL GROUP BY status",
    )
    .bind(user_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    let mut stats = Map::new();
    let mut total: i64 = 0;
    for r in &rows {
        let status: String = r.get("status");
        let count: i64 = r.get("count");
        total += count;
        stats.insert(status, json!(count));
    }
    ok_obj(json!({ "stats": stats, "total": total }))
}

async fn tool_restore_task(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let raw = args.get("task_id").cloned().unwrap_or(Value::Null);
    let Some(task_id) = safe_uuid(&raw) else {
        return ok_obj(json!({ "error": "Invalid task_id format", "task_id": raw }));
    };
    let mut tx = begin(state, user_id).await?;
    let Some(t) = task::find_task(&mut *tx, task_id, user_id, true)
        .await
        .map_err(db_err)?
    else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "Task not found in trash" }));
    };
    let sql = "WITH RECURSIVE tree AS ( \
                 SELECT id FROM tasks WHERE id = $1 AND user_id = $2 \
                 UNION ALL SELECT t.id FROM tasks t JOIN tree \
                   ON t.parent_task_id = tree.id OR t.recurrence_parent_id = tree.id \
               ) UPDATE tasks SET deleted_at = NULL, updated_at = now() WHERE id IN (SELECT id FROM tree)";
    sql_query!(sql)
        .bind(t.id)
        .bind(user_id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    ok_obj(json!({ "restored": true, "task_id": raw }))
}

async fn tool_create_list(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let name: String = arg_str(args, "name")
        .unwrap_or("")
        .trim()
        .chars()
        .take(200)
        .collect();
    if name.is_empty() {
        return ok_obj(json!({ "error": "List name is required" }));
    }
    if task::is_reserved_list_name(&name) {
        return ok_obj(json!({ "error": "\"My Tasks\" is reserved for the default list" }));
    }
    let mut tx = begin(state, user_id).await?;
    let count: i64 = sql_query_scalar_infer!("SELECT COUNT(*) FROM lists WHERE user_id = $1")
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;
    if count >= 200 {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "List limit reached (200)" }));
    }
    let max_pos: Option<i32> =
        sql_query_scalar_infer!("SELECT MAX(position) FROM lists WHERE user_id = $1")
            .bind(user_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;
    let row = sql_query!(
        "INSERT INTO lists (user_id, name, position) VALUES ($1, $2, $3) RETURNING id, name",
    )
    .bind(user_id)
    .bind(&name)
    .bind(max_pos.unwrap_or(0) + 1)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_err)?;
    let list_id: Uuid = row.get("id");
    let list_name: String = row.get("name");
    tx.commit().await.map_err(db_err)?;
    crate::lists::invalidate_lists(state, user_id).await;
    ok_obj(json!({ "created": true, "list": { "id": list_id.to_string(), "name": list_name } }))
}

async fn tool_list_lists(state: &AppState, user_id: Uuid) -> ToolResult {
    let mut tx = begin(state, user_id).await?;
    let rows = sql_query!(
        "SELECT id, name, position FROM lists WHERE user_id = $1 ORDER BY position, created_at",
    )
    .bind(user_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    let lists: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.get::<Uuid, _>("id").to_string(),
                "name": r.get::<String, _>("name"),
                "position": r.get::<i32, _>("position"),
            })
        })
        .collect();
    ok_obj(json!({ "count": lists.len(), "lists": lists }))
}

async fn tool_list_sections(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let kind = arg_str(args, "kind")
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    if let Some(kind) = &kind {
        if !matches!(kind.as_str(), "board" | "kanban" | "timeline") {
            return ok_obj(json!({
                "error": "kind must be one of board, kanban or timeline",
            }));
        }
    }
    let mut tx = begin(state, user_id).await?;
    let list_id_arg = args.get("list_id").and_then(safe_uuid);
    let list_name = arg_str(args, "list_name")
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let list_filter = if let Some(id) = list_id_arg {
        Some(id)
    } else if let Some(name) = list_name {
        match resolve_list_id_by_name(&mut *tx, user_id, name)
            .await
            .map_err(db_err)?
        {
            Some(id) => Some(id),
            None => {
                tx.rollback().await.ok();
                return ok_obj(json!({
                    "error": format!("No list named '{name}' was found."),
                    "hint": "Call list_lists to see exact list names, or omit list_name to list sections across lists.",
                }));
            }
        }
    } else {
        None
    };
    let sections = load_sections(&mut *tx, user_id).await.map_err(db_err)?;
    let list_rows = sql_query!("SELECT id, name FROM lists WHERE user_id = $1")
        .bind(user_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_err)?;
    let mut list_names: std::collections::HashMap<Uuid, String> = std::collections::HashMap::new();
    for row in &list_rows {
        list_names.insert(row.get("id"), row.get("name"));
    }
    let count_rows = sql_query!(
        "SELECT board_section_id, COUNT(*) AS count FROM tasks          WHERE user_id = $1 AND deleted_at IS NULL AND board_section_id IS NOT NULL          GROUP BY board_section_id",
    )
    .bind(user_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    let mut task_counts: std::collections::HashMap<Uuid, i64> = std::collections::HashMap::new();
    for row in &count_rows {
        task_counts.insert(row.get("board_section_id"), row.get("count"));
    }
    tx.commit().await.map_err(db_err)?;
    let out: Vec<Value> = sections
        .iter()
        .filter(|s| kind.as_deref().map(|k| s.kind == k).unwrap_or(true))
        .filter(|s| list_filter.map(|id| s.list_id == Some(id)).unwrap_or(true))
        .map(|s| {
            json!({
                "id": s.id.to_string(),
                "title": s.title,
                "kind": s.kind,
                "list_id": s.list_id.map(|u| u.to_string()),
                "list_name": s.list_id.and_then(|id| list_names.get(&id).cloned()),
                "status": s.status,
                "position": s.position,
                "task_count": task_counts.get(&s.id).copied().unwrap_or(0),
            })
        })
        .collect();
    ok_obj(json!({
        "count": out.len(),
        "sections": out,
        "note": "Tasks with no section appear in the virtual 'Unsorted' lane. Pass section_name (or fields.section_name) to create_task, batch_create_tasks, add_event or update_task to pin a task to a named section; pass section_name='Unsorted' or null to clear it.",
    }))
}

async fn tool_rename_list(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let name: String = arg_str(args, "name")
        .unwrap_or("")
        .trim()
        .chars()
        .take(200)
        .collect();
    if name.is_empty() {
        return ok_obj(json!({ "error": "List name is required" }));
    }
    let raw_id = args.get("list_id").cloned().unwrap_or(Value::Null);
    let mut tx = begin(state, user_id).await?;
    let list_id = match safe_uuid(&raw_id) {
        Some(id) => id,
        None => {
            let old_name = raw_id
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .or_else(|| arg_str(args, "list_name").map(str::to_string));
            let resolved = match old_name {
                Some(old_name) => resolve_list_id_by_name(&mut *tx, user_id, &old_name)
                    .await
                    .map_err(db_err)?,
                None => None,
            };
            let Some(id) = resolved else {
                tx.rollback().await.ok();
                return ok_obj(json!({ "error": "List not found", "list_id": raw_id }));
            };
            id
        }
    };
    let row = sql_query!("SELECT name FROM lists WHERE id = $1 AND user_id = $2")
        .bind(list_id)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;
    let Some(_row) = row else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "List not found" }));
    };
    if task::is_reserved_list_name(&name) {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "\"My Tasks\" is reserved for the default list" }));
    }
    let default_id = task::default_list_id(&mut *tx, user_id)
        .await
        .map_err(db_err)?;
    if list_id == default_id {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "The default 'My Tasks' list cannot be renamed." }));
    }
    sql_query!("UPDATE lists SET name = $1, updated_at = now() WHERE id = $2")
        .bind(&name)
        .bind(list_id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    crate::lists::invalidate_lists(state, user_id).await;
    ok_obj(json!({ "renamed": true, "list": { "id": list_id.to_string(), "name": name } }))
}

async fn tool_delete_list(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let raw_id = args.get("list_id").cloned().unwrap_or(Value::Null);
    let mut tx = begin(state, user_id).await?;
    let list_id = match safe_uuid(&raw_id) {
        Some(id) => id,
        None => {
            let name = raw_id
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .or_else(|| arg_str(args, "list_name").map(str::to_string));
            let resolved = match name {
                Some(name) => resolve_list_id_by_name(&mut *tx, user_id, &name)
                    .await
                    .map_err(db_err)?,
                None => None,
            };
            let Some(id) = resolved else {
                tx.rollback().await.ok();
                return ok_obj(json!({ "error": "List not found", "list_id": raw_id }));
            };
            id
        }
    };
    let row = sql_query!("SELECT name FROM lists WHERE id = $1 AND user_id = $2")
        .bind(list_id)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;
    let Some(_row) = row else {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "List not found" }));
    };
    let default_id = task::default_list_id(&mut *tx, user_id)
        .await
        .map_err(db_err)?;
    if list_id == default_id {
        tx.rollback().await.ok();
        return ok_obj(json!({ "error": "The default 'My Tasks' list cannot be deleted." }));
    }
    sql_query!("UPDATE tasks SET list_id = $1 WHERE list_id = $2 AND user_id = $3")
        .bind(default_id)
        .bind(list_id)
        .bind(user_id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    sql_query!("DELETE FROM lists WHERE id = $1")
        .bind(list_id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
    tx.commit().await.map_err(db_err)?;
    crate::lists::invalidate_lists(state, user_id).await;
    ok_obj(json!({
        "deleted": true,
        "list_id": raw_id,
        "note": "Its tasks were moved to the default 'My Tasks' list.",
    }))
}

// ---------------------------------------------------------------------------
// Watchlist tools
// ---------------------------------------------------------------------------

fn watchlist_tool_error(name: &str, message: &str) -> ToolResult {
    ok_obj(json!({
        "error": format!("{message} (tool: {name}. If you still have trouble, please open a new chat.)"),
    }))
}

async fn tool_search_titles(state: &AppState, args: &Value) -> ToolResult {
    let query = arg_str(args, "query").unwrap_or("").trim().to_string();
    if query.is_empty() {
        return watchlist_tool_error("search_titles", "query is required.");
    }
    let arr = watchlist::svc_search_titles(state, query).await?;
    let items = arr.as_array().cloned().unwrap_or_default();
    let capped: Vec<Value> = items
        .iter()
        .take(8)
        .map(|r| {
            json!({
                "tmdb_id": r.get("tmdb_id").cloned().unwrap_or(Value::Null),
                "media_type": r.get("media_type").cloned().unwrap_or(Value::Null),
                "title": r.get("title").cloned().unwrap_or(Value::Null),
                "release_year": r.get("release_year").cloned().unwrap_or(Value::Null),
                "poster_url": watchlist::poster_url(r.get("poster_path").and_then(|p| p.as_str())),
            })
        })
        .collect();
    ok_obj(json!({ "count": capped.len(), "results": capped }))
}

async fn tool_list_watchlist(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let status = match arg_str(args, "status") {
        Some(s) if ["plan_to_watch", "watching", "watched"].contains(&s) => Some(s.to_string()),
        _ => None,
    };
    let arr = watchlist::svc_list_watchlist(state, user_id, status).await?;
    let items = arr.as_array().cloned().unwrap_or_default();
    ok_obj(json!({ "count": items.len(), "items": items }))
}

async fn tool_add_watchlist_item(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let media_type = arg_str(args, "media_type").unwrap_or("").trim().to_string();
    if !["movie", "tv"].contains(&media_type.as_str()) {
        return watchlist_tool_error("add_watchlist_item", "media_type must be movie or tv");
    }
    let title = arg_str(args, "title").unwrap_or("").trim().to_string();
    let tmdb_id = match args.get("tmdb_id") {
        Some(Value::Null) | None => None,
        Some(v) => match v.as_i64() {
            Some(n) => Some(n),
            None => {
                return watchlist_tool_error(
                    "add_watchlist_item",
                    "tmdb_id must be an integer when provided",
                )
            }
        },
    };
    if tmdb_id.is_none() && title.is_empty() {
        return watchlist_tool_error(
            "add_watchlist_item",
            "title is required when tmdb_id is not provided",
        );
    }
    let payload = watchlist::WatchlistAddRequest {
        tmdb_id,
        media_type,
        title,
        release_year: arg_i64(args, "release_year").map(|v| v as i32),
        poster_path: arg_str(args, "poster_path").map(|s| s.to_string()),
        status: arg_str(args, "status").map(|s| s.to_string()),
        rating: arg_i64(args, "rating").map(|v| v as i16),
        notes: arg_str(args, "notes").map(|s| s.to_string()),
    };
    match watchlist::svc_add_watchlist_item(state, user_id, payload).await {
        Ok(item) => ok_obj(json!({ "created": true, "item": item })),
        Err(ApiError::Conflict(_)) => ok_obj(json!({
            "error": "Already on your watchlist (tool: add_watchlist_item. If you still have trouble, please open a new chat.)",
            "code": 409,
        })),
        Err(ApiError::Unprocessable(msg)) | Err(ApiError::BadRequest(msg)) => {
            watchlist_tool_error("add_watchlist_item", &msg)
        }
        Err(other) => Err(other),
    }
}

async fn resolve_watchlist_item_id(
    state: &AppState,
    user_id: Uuid,
    args: &Value,
) -> Result<Option<Uuid>, ApiError> {
    let raw = arg_str(args, "item_id")
        .or_else(|| arg_str(args, "title"))
        .or_else(|| arg_str(args, "name"))
        .unwrap_or("")
        .trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let parsed_uuid = Uuid::parse_str(raw).ok();
    let arr = watchlist::svc_list_watchlist(state, user_id, None).await?;
    let items = arr.as_array().cloned().unwrap_or_default();
    let mut exact: Option<Uuid> = None;
    let mut contains: Option<Uuid> = None;
    for item in &items {
        let Some(id) = item
            .get("id")
            .and_then(|v| v.as_str())
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            continue;
        };
        if parsed_uuid == Some(id) {
            return Ok(Some(id));
        }
        let title = item.get("title").and_then(|v| v.as_str()).unwrap_or("");
        if title.eq_ignore_ascii_case(raw) {
            exact = Some(id);
        } else if contains.is_none()
            && !raw.is_empty()
            && title.to_lowercase().contains(&raw.to_lowercase())
        {
            contains = Some(id);
        }
    }
    if let Some(id) = exact.or(contains) {
        return Ok(Some(id));
    }
    // A weak model sometimes invents a UUID for "remove it" when the user has
    // exactly one watchlist item. Removing that sole item matches the intent.
    if parsed_uuid.is_some() && items.len() == 1 {
        return Ok(items[0]
            .get("id")
            .and_then(|v| v.as_str())
            .and_then(|s| Uuid::parse_str(s).ok()));
    }
    Ok(parsed_uuid)
}

async fn tool_update_watchlist_item(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let Some(item_id) = resolve_watchlist_item_id(state, user_id, args).await? else {
        return watchlist_tool_error("update_watchlist_item", "Watchlist item not found");
    };
    let mut body = Map::new();
    for key in ["status", "rating", "notes", "watched_at"] {
        if let Some(v) = args.get(key) {
            body.insert(key.to_string(), v.clone());
        }
    }
    match watchlist::svc_update_watchlist_item(state, user_id, item_id, Value::Object(body)).await {
        Ok(item) => ok_obj(json!({ "updated": true, "item": item })),
        Err(ApiError::NotFound(_)) => {
            watchlist_tool_error("update_watchlist_item", "Watchlist item not found")
        }
        Err(ApiError::Unprocessable(msg)) | Err(ApiError::BadRequest(msg)) => {
            watchlist_tool_error("update_watchlist_item", &msg)
        }
        Err(other) => Err(other),
    }
}

async fn tool_remove_watchlist_item(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let Some(item_id) = resolve_watchlist_item_id(state, user_id, args).await? else {
        return watchlist_tool_error("remove_watchlist_item", "Watchlist item not found");
    };
    match watchlist::svc_remove_watchlist_item(state, user_id, item_id).await {
        Ok(()) => ok_obj(json!({ "deleted": true, "item_id": item_id.to_string() })),
        Err(ApiError::NotFound(_)) => {
            watchlist_tool_error("remove_watchlist_item", "Watchlist item not found")
        }
        Err(other) => Err(other),
    }
}

// ---------------------------------------------------------------------------
// Habit tools
// ---------------------------------------------------------------------------

fn habit_tool_error(name: &str, message: &str) -> ToolResult {
    watchlist_tool_error(name, message)
}

async fn tool_list_habits(state: &AppState, user_id: Uuid) -> ToolResult {
    let arr = habits::svc_list_habits(state, user_id).await?;
    let items = arr.as_array().cloned().unwrap_or_default();
    ok_obj(json!({ "count": items.len(), "habits": items }))
}

async fn tool_create_habit(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let title = arg_str(args, "title").unwrap_or("").trim().to_string();
    if title.is_empty() {
        return habit_tool_error("create_habit", "title is required.");
    }
    if title.chars().count() > 500 {
        return habit_tool_error("create_habit", "title must be at most 500 characters");
    }
    let frequency = arg_str(args, "frequency").unwrap_or("daily").to_string();
    if !["daily", "weekly", "monthly"].contains(&frequency.as_str()) {
        return habit_tool_error("create_habit", "frequency must be daily, weekly or monthly");
    }
    let target_count = arg_i64(args, "target_count").unwrap_or(1).max(1) as i32;
    let color = arg_str(args, "color")
        .map(|c| c.chars().take(7).collect::<String>())
        .filter(|c| !c.is_empty());
    let req = habits::CreateHabitRequest {
        title,
        frequency,
        target_count,
        color,
    };
    let habit = habits::svc_create_habit(state, user_id, req).await?;
    ok_obj(json!({ "created": true, "habit": habit }))
}

async fn resolve_habit_id(
    state: &AppState,
    user_id: Uuid,
    args: &Value,
) -> Result<Option<Uuid>, ApiError> {
    let raw = arg_str(args, "habit_id")
        .or_else(|| arg_str(args, "name"))
        .or_else(|| arg_str(args, "title"))
        .unwrap_or("")
        .trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let parsed_uuid = Uuid::parse_str(raw).ok();
    let arr = habits::svc_list_habits(state, user_id).await?;
    let items = arr.as_array().cloned().unwrap_or_default();
    let mut exact: Option<Uuid> = None;
    let mut contains: Option<Uuid> = None;
    for item in &items {
        let Some(id) = item
            .get("id")
            .and_then(|v| v.as_str())
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            continue;
        };
        if parsed_uuid == Some(id) {
            return Ok(Some(id));
        }
        let title = item.get("title").and_then(|v| v.as_str()).unwrap_or("");
        if title.eq_ignore_ascii_case(raw) {
            exact = Some(id);
        } else if contains.is_none()
            && !raw.is_empty()
            && title.to_lowercase().contains(&raw.to_lowercase())
        {
            contains = Some(id);
        }
    }
    if let Some(id) = exact.or(contains) {
        return Ok(Some(id));
    }
    if parsed_uuid.is_some() && items.len() == 1 {
        return Ok(items[0]
            .get("id")
            .and_then(|v| v.as_str())
            .and_then(|s| Uuid::parse_str(s).ok()));
    }
    Ok(parsed_uuid)
}

async fn tool_update_habit(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let Some(habit_id) = resolve_habit_id(state, user_id, args).await? else {
        return habit_tool_error("update_habit", "Habit not found");
    };
    if let Some(title) = arg_str(args, "title") {
        let title = title.trim();
        if title.is_empty() {
            return habit_tool_error("update_habit", "title cannot be empty");
        }
        if title.chars().count() > 500 {
            return habit_tool_error("update_habit", "title must be at most 500 characters");
        }
    }
    if let Some(freq) = arg_str(args, "frequency") {
        if !["daily", "weekly", "monthly"].contains(&freq) {
            return habit_tool_error("update_habit", "frequency must be daily, weekly or monthly");
        }
    }
    let req = habits::UpdateHabitRequest {
        title: arg_str(args, "title").map(|s| s.trim().to_string()),
        frequency: arg_str(args, "frequency").map(|s| s.to_string()),
        target_count: arg_i64(args, "target_count").map(|v| v.max(1) as i32),
        color: arg_str(args, "color")
            .map(|c| c.chars().take(7).collect::<String>())
            .filter(|c| !c.is_empty()),
    };
    match habits::svc_update_habit(state, user_id, habit_id, req).await {
        Ok(habit) => ok_obj(json!({ "updated": true, "habit": habit })),
        Err(ApiError::NotFound(_)) => habit_tool_error("update_habit", "Habit not found"),
        Err(other) => Err(other),
    }
}

async fn tool_delete_habit(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let Some(habit_id) = resolve_habit_id(state, user_id, args).await? else {
        return habit_tool_error("delete_habit", "Habit not found");
    };
    match habits::svc_delete_habit(state, user_id, habit_id).await {
        Ok(()) => ok_obj(json!({ "deleted": true, "habit_id": habit_id.to_string() })),
        Err(ApiError::NotFound(_)) => habit_tool_error("delete_habit", "Habit not found"),
        Err(other) => Err(other),
    }
}

async fn tool_toggle_habit_log(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let Some(habit_id) = resolve_habit_id(state, user_id, args).await? else {
        return habit_tool_error("toggle_habit_log", "Habit not found");
    };
    match habits::svc_toggle_habit_log(state, user_id, habit_id).await {
        Ok(value) => ok1(obj_str(&value)),
        Err(ApiError::NotFound(_)) => habit_tool_error("toggle_habit_log", "Habit not found"),
        Err(other) => Err(other),
    }
}

async fn tool_get_habit_logs(state: &AppState, user_id: Uuid, args: &Value) -> ToolResult {
    let Some(habit_id) = resolve_habit_id(state, user_id, args).await? else {
        return habit_tool_error("get_habit_logs", "Habit not found");
    };
    let from = parse_date_arg(arg_str(args, "from"));
    let to = parse_date_arg(arg_str(args, "to"));
    match habits::svc_get_habit_logs(state, user_id, habit_id, from, to).await {
        Ok(value) => {
            let arr = value.as_array().cloned().unwrap_or_default();
            let logs: Vec<Value> = arr
                .iter()
                .map(|l| {
                    json!({
                        "id": l.get("id").cloned().unwrap_or(Value::Null),
                        "completed_at": l.get("completed_at").cloned().unwrap_or(Value::Null),
                    })
                })
                .collect();
            ok_obj(json!({
                "habit_id": habit_id.to_string(),
                "count": logs.len(),
                "logs": logs,
            }))
        }
        Err(ApiError::NotFound(_)) => habit_tool_error("get_habit_logs", "Habit not found"),
        Err(other) => Err(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_time_arg_accepts_convenience_forms() {
        assert_eq!(
            parse_time_arg(Some("14:00")),
            NaiveTime::from_hms_opt(14, 0, 0)
        );
        assert_eq!(
            parse_time_arg(Some("14:00:30")),
            NaiveTime::from_hms_opt(14, 0, 30)
        );
        assert_eq!(
            parse_time_arg(Some("2pm")),
            NaiveTime::from_hms_opt(14, 0, 0)
        );
        assert_eq!(parse_time_arg(Some("9")), NaiveTime::from_hms_opt(9, 0, 0));
        assert_eq!(
            parse_time_arg(Some("12am")),
            NaiveTime::from_hms_opt(0, 0, 0)
        );
        assert_eq!(
            parse_time_arg(Some("12pm")),
            NaiveTime::from_hms_opt(12, 0, 0)
        );
        assert_eq!(parse_time_arg(Some("7:5")), None);
        assert_eq!(parse_time_arg(Some("24:00")), None);
        assert_eq!(parse_time_arg(Some("13pm")), None);
        assert_eq!(parse_time_arg(Some("")), None);
        assert_eq!(parse_time_arg(None), None);
    }

    #[test]
    fn conflict_title_trims_long_titles() {
        assert_eq!(conflict_title("  Dentist  "), "Dentist");
        let long = "x".repeat(80);
        let trimmed = conflict_title(&long);
        assert_eq!(trimmed.chars().count(), 60);
        assert!(trimmed.ends_with("..."));
    }

    #[test]
    fn safe_uuid_accepts_hyphens_and_spaces() {
        let canonical = "550e8400-e29b-41d4-a716-446655440000";
        let expected = Uuid::parse_str(canonical).unwrap();
        assert_eq!(safe_uuid(&json!(canonical)), Some(expected));
        assert_eq!(
            safe_uuid(&json!("550e8400e29b41d4a716446655440000")),
            Some(expected)
        );
        assert_eq!(
            safe_uuid(&json!(
                "5 5 0 e 8 4 0 0 - e 2 9 b - 4 1 d 4 - a 7 1 6 - 4 4 6 6 5 5 4 4 0 0 0 0"
            )),
            Some(expected)
        );
        assert_eq!(safe_uuid(&json!("not-a-uuid")), None);
        assert_eq!(safe_uuid(&Value::Null), None);
        assert_eq!(safe_uuid(&json!("")), None);
    }

    #[test]
    fn bounded_list_payload_truncates_whole_entries() {
        let items: Vec<Value> = (0..50)
            .map(|i| json!({ "id": i.to_string(), "title": "x".repeat(200) }))
            .collect();
        let mut fields = Map::new();
        fields.insert("found".to_string(), json!(items.len()));
        let out = bounded_list_payload(fields, "tasks", items.clone(), 1000);
        let parsed: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["truncated"], true);
        assert!(parsed["omitted"].as_u64().unwrap() > 0);
        assert!(parsed["tasks"].as_array().unwrap().len() < items.len());
        assert!(out.len() <= 1000);

        let mut small = Map::new();
        small.insert("found".to_string(), json!(1));
        let full = bounded_list_payload(small, "tasks", vec![json!({ "id": "1" })], 11600);
        let parsed_full: Value = serde_json::from_str(&full).unwrap();
        assert!(parsed_full.get("truncated").is_none());
    }

    #[test]
    fn parse_time_arg_rejects_malformed_and_out_of_range_values() {
        for bad in [
            Some(""),
            Some(" "),
            Some("7:5"),
            Some("24:00"),
            Some("23:60"),
            Some("23:59:60"),
            Some("13pm"),
            Some("0pm"),
            Some("0am"),
            Some("noon"),
            Some("2 pm tomorrow"),
            Some("-1:00"),
            Some("1:2:3"),
            Some("12:00pmx"),
            Some("12:00:00pmx"),
            None,
        ] {
            assert_eq!(parse_time_arg(bad), None, "expected rejection for {bad:?}");
        }
        for (raw, hour, minute, second) in [
            ("00:00", 0, 0, 0),
            ("23:59:59", 23, 59, 59),
            ("12:30", 12, 30, 0),
            ("12am", 0, 0, 0),
            ("12pm", 12, 0, 0),
            ("1am", 1, 0, 0),
            ("1pm", 13, 0, 0),
            (" 9 ", 9, 0, 0),
            ("9:05", 9, 5, 0),
        ] {
            assert_eq!(
                parse_time_arg(Some(raw)),
                NaiveTime::from_hms_opt(hour, minute, second),
                "unexpected parse for {raw:?}"
            );
        }
    }

    #[test]
    fn relative_dates_resolve_server_side_not_by_the_model() {
        // 2026-10-26 is a Monday. "Friday" must be 2026-10-30, never a
        // Saturday, because the model no longer does the arithmetic.
        let today = NaiveDate::from_ymd_opt(2026, 10, 26).unwrap();
        for (raw, expected) in [
            ("friday", "2026-10-30"),
            ("Friday", "2026-10-30"),
            ("next friday", "2026-10-30"),
            ("monday", "2026-10-26"),
            ("tomorrow", "2026-10-27"),
            ("tonight", "2026-10-26"),
            ("yesterday", "2026-10-25"),
            ("day after tomorrow", "2026-10-28"),
            ("wednesday", "2026-10-28"),
            ("in 3 days", "2026-10-29"),
            ("+2", "2026-10-28"),
            ("-1", "2026-10-25"),
            ("3 days from now", "2026-10-29"),
        ] {
            let expected = NaiveDate::parse_from_str(expected, "%Y-%m-%d").unwrap();
            assert_eq!(
                parse_relative_date(raw, today),
                Some(expected),
                "for {raw:?}"
            );
        }
        assert_eq!(parse_relative_date("someday", today), None);
        assert_eq!(parse_relative_date("", today), None);
    }

    #[test]
    fn normalized_range_fills_a_single_bound_and_swaps_reversed_bounds() {
        let args = |from: &str, to: &str| {
            let mut map = Map::new();
            if !from.is_empty() {
                map.insert("date_from".to_string(), json!(from));
            }
            if !to.is_empty() {
                map.insert("date_to".to_string(), json!(to));
            }
            Value::Object(map)
        };
        let one = NaiveDate::from_ymd_opt(2026, 10, 27).unwrap();
        // Only date_from: the range is that single day, not "no rows" (a NULL
        // comparison used to return an empty list for a one-date request).
        assert_eq!(
            normalized_range(&args("2026-10-27", "")),
            (Some(one), Some(one))
        );
        assert_eq!(
            normalized_range(&args("", "2026-10-27")),
            (Some(one), Some(one))
        );
        let later = NaiveDate::from_ymd_opt(2026, 10, 30).unwrap();
        assert_eq!(
            normalized_range(&args("2026-10-30", "2026-10-27")),
            (Some(one), Some(later))
        );
        assert_eq!(normalized_range(&args("", "")), (None, None));
    }

    #[test]
    fn parse_date_arg_accepts_iso_dates_and_datetimes() {
        for (raw, expected) in [
            ("2026-10-17", NaiveDate::from_ymd_opt(2026, 10, 17)),
            ("2026-1-7", NaiveDate::from_ymd_opt(2026, 1, 7)),
        ] {
            assert_eq!(
                parse_date_arg(Some(raw)),
                expected,
                "unexpected parse for {raw:?}"
            );
        }
        assert_eq!(
            parse_date_arg(Some("2024-02-29")),
            NaiveDate::from_ymd_opt(2024, 2, 29)
        );
        assert_eq!(
            parse_date_arg(Some("2026-10-17T13:45:00Z")),
            NaiveDate::from_ymd_opt(2026, 10, 17)
        );
        assert_eq!(
            parse_date_arg(Some("2026-10-17T13:45:00")),
            NaiveDate::from_ymd_opt(2026, 10, 17)
        );
        for bad in [
            Some(""),
            Some(" "),
            Some("2026-13-01"),
            Some("2026-02-30"),
            Some("2025-02-29"),
            Some("17/10/2026"),
            Some("whenever"),
            None,
        ] {
            assert_eq!(parse_date_arg(bad), None, "expected rejection for {bad:?}");
        }
        // Spoken days resolve now (see relative_dates_resolve_server_side...).
        assert!(parse_date_arg(Some("tomorrow")).is_some());
    }

    #[test]
    fn safe_uuid_rejects_lookalike_and_partial_ids() {
        for value in [
            json!(null),
            json!(""),
            json!(" "),
            json!("not-a-uuid"),
            json!("550e8400-e29b-41d4-a716-44665544000"),
            json!("550e8400-e29b-41d4-a716-4466554400000"),
            json!("550e8400-e29b-41d4-a716-44665544000z"),
            json!(42),
            json!(true),
            json!({}),
            json!([]),
        ] {
            assert_eq!(safe_uuid(&value), None, "expected rejection for {value}");
        }
        let canonical = "550e8400-e29b-41d4-a716-446655440000";
        let expected = Uuid::parse_str(canonical).unwrap();
        for value in [
            canonical,
            "550E8400-E29B-41D4-A716-446655440000",
            " 550e8400-e29b-41d4-a716-446655440000 ",
            "550e8400-e29b-41d4-a716446655440000",
            "550e8400e29b41d4a716446655440000",
        ] {
            assert_eq!(
                safe_uuid(&json!(value)),
                Some(expected),
                "failed for {value}"
            );
        }
    }

    #[test]
    fn bounded_list_payload_handles_unicode_and_empty_lists() {
        let mut fields = Map::new();
        fields.insert("found".to_string(), json!(0));
        let out = bounded_list_payload(fields, "tasks", Vec::new(), 1000);
        let parsed: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["found"], 0);
        assert_eq!(parsed["tasks"].as_array().unwrap().len(), 0);

        let items = vec![json!({ "title": "é".repeat(300), "emoji": "🧪" })];
        let mut fields = Map::new();
        fields.insert("found".to_string(), json!(1));
        let out = bounded_list_payload(fields, "tasks", items, 500);
        assert!(out.len() <= 500);
        let parsed: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["truncated"], true);
        assert!(parsed["omitted"].as_u64().unwrap() >= 1);
    }

    #[tokio::test]
    async fn unknown_tool_returns_python_message() {
        let state = AppState::lazy(crate::config::tests::sample("test"));
        let calls = vec![json!({
            "id": "call_1",
            "function": { "name": "nope", "arguments": "{}" },
        })];
        let out = execute_tool_calls(&state, Uuid::new_v4(), &calls).await;
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["role"], "tool");
        assert_eq!(out[0]["tool_call_id"], "call_1");
        let content = out[0]["content"].as_str().unwrap();
        let payload: Value = serde_json::from_str(content).unwrap();
        assert_eq!(
            payload["error"],
            "Unknown tool: nope (If you still have trouble, please open a new chat.)"
        );
    }

    #[tokio::test]
    async fn cap_truncates_and_appends_note() {
        let state = AppState::lazy(crate::config::tests::sample("test"));
        let calls: Vec<Value> = (0..25)
            .map(|i| {
                json!({
                    "id": format!("call_{i}"),
                    "function": { "name": "nope", "arguments": "{}" },
                })
            })
            .collect();
        let out = execute_tool_calls(&state, Uuid::new_v4(), &calls).await;
        assert_eq!(out.len(), MAX_TOOL_CALLS_PER_ROUND + 1);
        let last = out.last().unwrap();
        assert_eq!(
            last["tool_call_id"],
            format!("call_{}", MAX_TOOL_CALLS_PER_ROUND - 1)
        );
        let payload: Value = serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
        assert!(payload["error"]
            .as_str()
            .unwrap()
            .contains("Tool-call cap reached (20)"));
    }

    fn live_state() -> Option<AppState> {
        let url = std::env::var("DATABASE_URL").ok()?;
        let mut settings = crate::config::tests::sample("test");
        settings.database_url = url;
        Some(AppState::lazy(settings))
    }

    fn first_content(out: &[Value]) -> Value {
        let content = out[0]["content"].as_str().expect("content string");
        serde_json::from_str(content).expect("payload json")
    }

    #[tokio::test]
    async fn create_search_and_details_round_trip() {
        let Some(state) = live_state() else {
            return;
        };
        let email = format!("rust-ai-exec-{}@test.local", Uuid::new_v4());
        let user = crate::user::create_email_user(&state.pool, &email, "not-a-real-hash", None)
            .await
            .expect("create user");

        let create_args = json!({ "title": "AI Rust task", "priority": 1 });
        let created = execute_tool_calls(
            &state,
            user.id,
            &[json!({
                "id": "c1",
                "function": { "name": "create_task", "arguments": serde_json::to_string(&create_args).unwrap() },
            })],
        )
        .await;
        let payload = first_content(&created);
        assert_eq!(payload["created"], true);
        let task_id = payload["task"]["id"].as_str().unwrap().to_string();

        let search_args = json!({ "query": "AI Rust task" });
        let searched = execute_tool_calls(
            &state,
            user.id,
            &[json!({
                "id": "c2",
                "function": { "name": "search_tasks", "arguments": serde_json::to_string(&search_args).unwrap() },
            })],
        )
        .await;
        let search_payload = first_content(&searched);
        assert_eq!(search_payload["found"], 1);
        assert_eq!(search_payload["tasks"][0]["title"], "AI Rust task");

        let detail_args = json!({ "task_id": task_id });
        let detailed = execute_tool_calls(
            &state,
            user.id,
            &[json!({
                "id": "c3",
                "function": { "name": "get_task_details", "arguments": serde_json::to_string(&detail_args).unwrap() },
            })],
        )
        .await;
        let detail_payload = first_content(&detailed);
        assert_eq!(detail_payload["id"], task_id);
        assert_eq!(detail_payload["title"], "AI Rust task");
        assert_eq!(detail_payload["priority"], 1);

        for sql in [
            "DELETE FROM tasks WHERE user_id = $1",
            "DELETE FROM lists WHERE user_id = $1",
            "DELETE FROM users WHERE id = $1",
        ] {
            sql_query!(sql)
                .bind(user.id)
                .execute(&state.pool)
                .await
                .expect("cleanup");
        }
    }

    #[tokio::test]
    async fn mutating_tools_accept_a_task_title_instead_of_a_uuid() {
        let Some(state) = live_state() else {
            return;
        };
        let email = format!("rust-ai-title-{}@test.local", Uuid::new_v4());
        let user = crate::user::create_email_user(&state.pool, &email, "not-a-real-hash", None)
            .await
            .expect("create user");

        let call = |id: &'static str, name: &'static str, args: Value| {
            json!({
                "id": id,
                "function": { "name": name, "arguments": serde_json::to_string(&args).unwrap() },
            })
        };

        let created = execute_tool_calls(
            &state,
            user.id,
            &[call(
                "c1",
                "create_task",
                json!({ "title": "Title resolution task" }),
            )],
        )
        .await;
        let task_id = first_content(&created)["task"]["id"]
            .as_str()
            .expect("task id")
            .to_string();

        let updated = execute_tool_calls(
            &state,
            user.id,
            &[call(
                "c2",
                "update_task",
                json!({
                    "task_id": "title resolution TASK",
                    "fields": { "title": "Renamed by title" },
                }),
            )],
        )
        .await;
        assert_eq!(first_content(&updated)["updated"], true);

        let completed = execute_tool_calls(
            &state,
            user.id,
            &[call(
                "c3",
                "complete_task",
                json!({ "task_id": "Renamed by title" }),
            )],
        )
        .await;
        let completed_payload = first_content(&completed);
        assert_eq!(completed_payload["completed"], true);
        assert_eq!(completed_payload["task_id"], task_id);

        let status: String = sql_query_scalar_infer!(
            "SELECT status::text FROM tasks WHERE id = $1 AND user_id = $2"
        )
        .bind(Uuid::parse_str(&task_id).unwrap())
        .bind(user.id)
        .fetch_one(&state.pool)
        .await
        .expect("task status");
        assert_eq!(status, "done");

        let deleted = execute_tool_calls(
            &state,
            user.id,
            &[call(
                "c4",
                "delete_task",
                json!({ "task_id": "Renamed by title" }),
            )],
        )
        .await;
        assert_eq!(first_content(&deleted)["deleted"], true);

        for sql in [
            "DELETE FROM tasks WHERE user_id = $1",
            "DELETE FROM lists WHERE user_id = $1",
            "DELETE FROM users WHERE id = $1",
        ] {
            sql_query!(sql)
                .bind(user.id)
                .execute(&state.pool)
                .await
                .expect("cleanup");
        }
    }

    #[tokio::test]
    async fn update_task_moves_to_list_by_name() {
        let Some(state) = live_state() else {
            return;
        };
        let email = format!("rust-ai-listname-{}@test.local", Uuid::new_v4());
        let user = crate::user::create_email_user(&state.pool, &email, "not-a-real-hash", None)
            .await
            .expect("create user");

        let call = |id: &'static str, name: &'static str, args: Value| {
            json!({
                "id": id,
                "function": { "name": name, "arguments": serde_json::to_string(&args).unwrap() },
            })
        };

        let list_id: String = sql_query_scalar_infer!(
            "INSERT INTO lists (user_id, name, position) VALUES ($1, $2, 0) RETURNING id::text",
        )
        .bind(user.id)
        .bind("christmas 26")
        .fetch_one(&state.pool)
        .await
        .expect("create list");

        let created = execute_tool_calls(
            &state,
            user.id,
            &[call(
                "c1",
                "create_task",
                json!({ "title": "Christmas task" }),
            )],
        )
        .await;
        let task_id = first_content(&created)["task"]["id"]
            .as_str()
            .expect("task id")
            .to_string();

        let updated = execute_tool_calls(
            &state,
            user.id,
            &[call(
                "c2",
                "update_task",
                json!({
                    "task_id": "Christmas task",
                    "fields": { "list_name": "christmas 26" },
                }),
            )],
        )
        .await;
        assert_eq!(first_content(&updated)["updated"], true);

        let moved_list_id: String = sql_query_scalar_infer!(
            "SELECT list_id::text FROM tasks WHERE id = $1 AND user_id = $2"
        )
        .bind(Uuid::parse_str(&task_id).unwrap())
        .bind(user.id)
        .fetch_one(&state.pool)
        .await
        .expect("task list id");
        assert_eq!(moved_list_id, list_id);

        let missing = execute_tool_calls(
            &state,
            user.id,
            &[call(
                "c3",
                "update_task",
                json!({
                    "task_id": "Christmas task",
                    "fields": { "list_name": "no such list" },
                }),
            )],
        )
        .await;
        let missing_payload = first_content(&missing);
        assert!(missing_payload.get("updated").is_none());
        assert!(missing_payload.get("error").is_some());

        // Models sometimes omit the fields wrapper. Recover top-level fields
        // instead of silently committing an empty update.
        let top_level = execute_tool_calls(
            &state,
            user.id,
            &[call(
                "c4",
                "update_task",
                json!({ "task_id": "Christmas task", "status": "done" }),
            )],
        )
        .await;
        assert_eq!(first_content(&top_level)["updated"], true);
        let status: String = sql_query_scalar_infer!(
            "SELECT status::text FROM tasks WHERE id = $1 AND user_id = $2"
        )
        .bind(Uuid::parse_str(&task_id).unwrap())
        .bind(user.id)
        .fetch_one(&state.pool)
        .await
        .expect("task status");
        assert_eq!(status, "done");

        // An unknown field must fail loudly instead of being ignored while
        // `updated: true` tells the model everything worked.
        let unknown = execute_tool_calls(
            &state,
            user.id,
            &[call(
                "c5",
                "update_task",
                json!({
                    "task_id": "Christmas task",
                    "fields": { "colour": "red" },
                }),
            )],
        )
        .await;
        let unknown_payload = first_content(&unknown);
        assert!(unknown_payload.get("updated").is_none());
        assert!(unknown_payload["error"]
            .as_str()
            .unwrap()
            .contains("Unknown field"));

        let empty = execute_tool_calls(
            &state,
            user.id,
            &[call(
                "c6",
                "update_task",
                json!({ "task_id": "Christmas task", "fields": {} }),
            )],
        )
        .await;
        let empty_payload = first_content(&empty);
        assert!(empty_payload.get("updated").is_none());
        assert!(empty_payload["error"]
            .as_str()
            .unwrap()
            .contains("No fields to update"));

        for sql in [
            "DELETE FROM tasks WHERE user_id = $1",
            "DELETE FROM lists WHERE user_id = $1",
            "DELETE FROM users WHERE id = $1",
        ] {
            sql_query!(sql)
                .bind(user.id)
                .execute(&state.pool)
                .await
                .expect("cleanup");
        }
    }

    #[tokio::test]
    async fn update_subtask_rejects_unknown_fields_and_accepts_top_level_fields() {
        let Some(state) = live_state() else {
            return;
        };
        let email = format!("rust-ai-subtask-update-{}@test.local", Uuid::new_v4());
        let user = crate::user::create_email_user(&state.pool, &email, "not-a-real-hash", None)
            .await
            .expect("create user");

        let call = |id: &'static str, name: &'static str, args: Value| {
            json!({
                "id": id,
                "function": { "name": name, "arguments": serde_json::to_string(&args).unwrap() },
            })
        };

        let created = execute_tool_calls(
            &state,
            user.id,
            &[call(
                "c1",
                "create_task",
                json!({ "title": "Subtask parent" }),
            )],
        )
        .await;
        let parent_id = first_content(&created)["task"]["id"]
            .as_str()
            .expect("parent id")
            .to_string();

        let child = execute_tool_calls(
            &state,
            user.id,
            &[call(
                "c2",
                "create_subtask",
                json!({ "task_id": parent_id, "title": "Child task" }),
            )],
        )
        .await;
        let child_id = first_content(&child)["subtask"]["id"]
            .as_str()
            .expect("child id")
            .to_string();

        let unknown = execute_tool_calls(
            &state,
            user.id,
            &[call(
                "c3",
                "update_subtask",
                json!({
                    "task_id": parent_id,
                    "subtask_id": child_id,
                    "fields": { "colour": "red" },
                }),
            )],
        )
        .await;
        let unknown_payload = first_content(&unknown);
        assert!(unknown_payload.get("updated").is_none());
        assert!(unknown_payload["error"]
            .as_str()
            .unwrap()
            .contains("Unknown field"));

        let updated = execute_tool_calls(
            &state,
            user.id,
            &[call(
                "c4",
                "update_subtask",
                json!({
                    "task_id": parent_id,
                    "subtask_id": child_id,
                    "status": "done",
                }),
            )],
        )
        .await;
        let updated_payload = first_content(&updated);
        assert_eq!(updated_payload["updated"], true);
        assert_eq!(updated_payload["subtask"]["status"], "done");

        for sql in [
            "DELETE FROM tasks WHERE user_id = $1",
            "DELETE FROM lists WHERE user_id = $1",
            "DELETE FROM users WHERE id = $1",
        ] {
            sql_query!(sql)
                .bind(user.id)
                .execute(&state.pool)
                .await
                .expect("cleanup");
        }
    }

    #[tokio::test]
    async fn malformed_tool_arguments_are_reported_without_panicking() {
        let Some(state) = live_state() else {
            return;
        };
        let calls = vec![
            json!({
                "id": "bad-json",
                "function": { "name": "complete_task", "arguments": "{not json" },
            }),
            json!({
                "id": "non-object",
                "function": { "name": "complete_task", "arguments": "[]" },
            }),
            json!({
                "id": "missing-id",
                "function": { "name": "complete_task", "arguments": "{}" },
            }),
            json!({
                "id": "missing-args",
                "function": { "name": "delete_task" },
            }),
        ];
        let out = execute_tool_calls(&state, Uuid::new_v4(), &calls).await;
        assert_eq!(out.len(), 4);
        assert_eq!(out[0]["content"], "Invalid arguments");

        let non_object: Value = serde_json::from_str(out[1]["content"].as_str().unwrap()).unwrap();
        assert!(non_object["error"]
            .as_str()
            .unwrap()
            .contains("complete_task"));

        for entry in &out[2..] {
            let payload: Value = serde_json::from_str(entry["content"].as_str().unwrap()).unwrap();
            assert_eq!(payload["error"], "Task not found");
        }
    }

    #[tokio::test]
    async fn bulk_reschedule_message_blocks_single_task_tool() {
        let state = AppState::lazy(crate::config::tests::sample("test"));
        let calls = vec![json!({
            "id": "c1",
            "function": {
                "name": "reschedule_task",
                "arguments": "{\"task_id\":\"AliExpress cart\",\"new_start_date\":\"2027-10-10\"}"
            },
        })];
        let (results, committed) = execute_tool_calls_outcome_for_message(
            &state,
            Uuid::new_v4(),
            &calls,
            "in the wishlist list, move the not done tasks to the 10th of october 2027.",
        )
        .await;
        assert!(!committed, "blocked call must not count as a mutation");
        let payload = first_content(&results);
        assert_eq!(payload["use_tool"], "reschedule_matching_tasks");
        assert!(payload["error"]
            .as_str()
            .unwrap_or("")
            .contains("reschedule_matching_tasks"));
    }

    #[tokio::test]
    async fn unconfirmed_delete_is_blocked_before_touching_the_database() {
        let state = AppState::lazy(crate::config::tests::sample("test"));
        let calls = vec![json!({
            "id": "d1",
            "function": {
                "name": "delete_task",
                "arguments": "{\"task_id\":\"11111111-1111-1111-1111-111111111111\"}"
            },
        })];
        let (results, committed) = execute_tool_calls_outcome_for_message(
            &state,
            Uuid::new_v4(),
            &calls,
            "delete the task Delete target",
        )
        .await;
        assert!(!committed, "blocked delete must not count as a mutation");
        let payload = first_content(&results);
        assert_eq!(payload["confirmation_required"], true);
        assert!(payload["error"]
            .as_str()
            .unwrap_or("")
            .contains("confirmation"));
    }

    #[test]
    fn weekday_target_date_is_resolved_and_corrected() {
        let target = weekday_target_date("move Dentist appointment to friday at 3pm and rename it")
            .expect("friday target");
        assert_eq!(weekday_index(target.weekday()), 4);
        // A model passing the following Saturday must be pulled back to the
        // Friday the user asked for.
        let wrong = (target + Duration::days(1)).format("%Y-%m-%d").to_string();
        let mut args = json!({
            "task_id": "Dentist appointment",
            "new_start_date": wrong,
            "new_start_time": "15:00"
        });
        normalize_tool_args_for_message(
            "reschedule_task",
            &mut args,
            "move Dentist appointment to friday at 3pm and rename it to Dentist checkup",
        );
        assert_eq!(
            args["new_start_date"],
            Value::String(target.format("%Y-%m-%d").to_string())
        );
        // Two weekdays or an explicit date are left alone.
        assert!(weekday_target_date("move from friday to monday").is_none());
        assert!(weekday_target_date("move to friday the 25th").is_none());
        // "next week" resolves to that weekday in next week's Monday-Sunday
        // range, and list_tasks_by_date_range gets the exact week range.
        let today = Utc::now().date_naive();
        let this_monday = today - Duration::days(weekday_index(today.weekday()) as i64);
        let (from, to) = week_range_for_message("whats on my calendar next week?").unwrap();
        assert_eq!(from, this_monday + Duration::days(7));
        assert_eq!(to, this_monday + Duration::days(13));
        let mut args = json!({ "date_from": "2026-12-21", "date_to": "2026-12-27" });
        normalize_tool_args_for_message(
            "list_tasks_by_date_range",
            &mut args,
            "whats on my calendar next week?",
        );
        assert_eq!(
            args["date_from"],
            Value::String(from.format("%Y-%m-%d").to_string())
        );
        assert_eq!(
            args["date_to"],
            Value::String(to.format("%Y-%m-%d").to_string())
        );
    }

    #[test]
    fn bulk_reschedule_drops_destination_echoed_as_source_date() {
        let mut args = json!({
            "list_name": "reading",
            "date_from": "2027-11-11",
            "date_to": "2027-11-11",
            "new_start_date": "2027-11-11"
        });
        normalize_tool_args_for_message(
            "reschedule_matching_tasks",
            &mut args,
            "move the not done tasks in the reading list to the 11th of november 2027",
        );
        assert!(args.get("date_from").is_none());
        assert!(args.get("date_to").is_none());
        assert_eq!(args["new_start_date"], "2027-11-11");

        // An explicit source range is preserved.
        let mut source = json!({
            "list_name": "reading",
            "date_from": "2027-11-11",
            "date_to": "2027-11-11",
            "new_start_date": "2027-11-12"
        });
        normalize_tool_args_for_message(
            "reschedule_matching_tasks",
            &mut source,
            "move tasks from friday to saturday",
        );
        assert_eq!(source["date_from"], "2027-11-11");
        assert_eq!(source["new_start_date"], "2027-11-12");
    }

    #[test]
    fn payload_is_error_only_for_error_objects() {
        assert!(payload_is_error("{\"error\":\"Task not found\"}"));
        assert!(!payload_is_error("{\"created\":true}"));
        // Non-JSON (the "Invalid arguments" fallback) counts as a failure.
        assert!(payload_is_error("Invalid arguments"));
    }

    #[test]
    fn duration_days_makes_one_spanning_task() {
        // "make the dentist appointment last like 10 days" became ten tasks,
        // one per day. It is one task from the start date to start + 9.
        let req = build_create_request(
            &json!({ "title": "Dentist", "start_date": "2026-10-27", "duration_days": 10 }),
            "Dentist",
            None,
            None,
        );
        assert_eq!(req.start_date.as_deref(), Some("2026-10-27"));
        assert_eq!(req.due_date.as_deref(), Some("2026-11-05"));
        // A one day duration is just that day, never a zero-width or negative span.
        let req = build_create_request(
            &json!({ "title": "Dentist", "start_date": "2026-10-27", "duration_days": 1 }),
            "Dentist",
            None,
            None,
        );
        assert_eq!(req.due_date.as_deref(), Some("2026-10-27"));
        // The stated duration wins over a model-computed due_date: a model that
        // is off by one must not shorten the period the user asked for.
        let req = build_create_request(
            &json!({ "title": "Dentist", "start_date": "2026-10-27", "due_date": "2026-11-04", "duration_days": 10 }),
            "Dentist",
            None,
            None,
        );
        assert_eq!(req.due_date.as_deref(), Some("2026-11-05"));
    }

    #[test]
    fn build_create_request_normalizes_clock_and_date_junk() {
        // "2pm" must be coerced to 14:00:00 instead of aborting the insert.
        let req = build_create_request(
            &json!({ "title": "Testing", "start_date": "2026-10-03", "start_time": "2pm" }),
            "Testing",
            None,
            None,
        );
        assert_eq!(req.start_date.as_deref(), Some("2026-10-03"));
        assert_eq!(req.start_time.as_deref(), Some("14:00:00"));
        let req = build_create_request(
            &json!({ "title": "Call mum", "reminder_at": "2026-12-22T17:00:00Z" }),
            "Call mum",
            None,
            None,
        );
        assert_eq!(req.start_date.as_deref(), Some("2026-12-22"));
        assert_eq!(req.start_time.as_deref(), Some("17:00:00"));
        // Junk dates are dropped (like Python), never passed to the strict
        // validator, while spoken days now resolve to a real date.
        let req = build_create_request(
            &json!({ "title": "Testing", "start_date": "someday", "start_time": "sometime" }),
            "Testing",
            None,
            None,
        );
        assert_eq!(req.start_date, None);
        assert_eq!(req.start_time, None);
        let req = build_create_request(
            &json!({ "title": "Testing", "start_date": "tomorrow" }),
            "Testing",
            None,
            None,
        );
        let tomorrow = (crate::compat::Utc::now().date_naive() + Duration::days(1))
            .format("%Y-%m-%d")
            .to_string();
        assert_eq!(req.start_date.as_deref(), Some(tomorrow.as_str()));
        // No list named means no list_id: the service defaults to the main list.
        assert_eq!(req.list_id, None);
    }

    #[test]
    fn build_create_request_carries_reminder_schedule_and_channels() {
        let req = build_create_request(
            &json!({
                "title": "Call the bank",
                "reminder_at": "2026-10-18T09:00:00Z",
                "reminder_inapp": false,
                "reminder_push": true,
                "reminder_email": true
            }),
            "Call the bank",
            None,
            None,
        );
        assert_eq!(req.reminder_at.as_deref(), Some("2026-10-18T09:00:00Z"));
        assert_eq!(req.reminder_inapp, Some(false));
        assert_eq!(req.reminder_push, Some(true));
        assert_eq!(req.reminder_email, Some(true));
    }

    #[test]
    fn build_create_request_uses_resolved_list_and_explicit_id() {
        let resolved = Uuid::new_v4();
        // A name the model supplied, already resolved server-side, wins.
        let req = build_create_request(
            &json!({ "title": "Mobile fix", "list_name": "mobile app list" }),
            "Mobile fix",
            None,
            Some(resolved),
        );
        assert_eq!(req.list_id, Some(resolved));
        // An explicit list_id is honored when no name was resolved.
        let explicit = Uuid::new_v4();
        let req = build_create_request(
            &json!({ "title": "X", "list_id": explicit.to_string() }),
            "X",
            None,
            None,
        );
        assert_eq!(req.list_id, Some(explicit));
    }

    /// The exact reported case: "stuff to do tmr at 2pm" then "testing". A
    /// convenience clock time must persist a real task with the right day/time.
    #[tokio::test]
    async fn create_task_with_convenience_clock_time_persists() {
        let Some(state) = live_state() else {
            return;
        };
        let email = format!("rust-ai-clock-{}@test.local", Uuid::new_v4());
        let user = crate::user::create_email_user(&state.pool, &email, "not-a-real-hash", None)
            .await
            .expect("create user");

        let tomorrow = (Utc::now() + Duration::days(1))
            .date_naive()
            .format("%Y-%m-%d")
            .to_string();
        let create_args = json!({
            "title": "Testing",
            "start_date": tomorrow,
            "start_time": "2pm",
        });
        let created = execute_tool_calls(
            &state,
            user.id,
            &[json!({
                "id": "c1",
                "function": { "name": "create_task", "arguments": serde_json::to_string(&create_args).unwrap() },
            })],
        )
        .await;
        let payload = first_content(&created);
        assert_eq!(
            payload["created"], true,
            "create_task must succeed: {payload}"
        );
        let task_id = Uuid::parse_str(payload["task"]["id"].as_str().unwrap()).unwrap();

        let (stored_date, stored_time): (Option<NaiveDate>, Option<NaiveTime>) =
            sql_query_as_infer!(
                "SELECT start_date, start_time FROM tasks WHERE id = $1 AND user_id = $2"
            )
            .bind(task_id)
            .bind(user.id)
            .fetch_one(&state.pool)
            .await
            .expect("read back task");
        assert_eq!(
            stored_date,
            NaiveDate::parse_from_str(&tomorrow, "%Y-%m-%d").ok()
        );
        assert_eq!(stored_time, NaiveTime::from_hms_opt(14, 0, 0));

        for sql in [
            "DELETE FROM tasks WHERE user_id = $1",
            "DELETE FROM lists WHERE user_id = $1",
            "DELETE FROM users WHERE id = $1",
        ] {
            sql_query!(sql)
                .bind(user.id)
                .execute(&state.pool)
                .await
                .expect("cleanup");
        }
    }

    /// AI tool mutations run in a background task and must publish the same
    /// per-user change event an HTTP mutation would, so the SSE stream (and
    /// every other tab/device) refreshes without a manual reload.
    #[tokio::test]
    async fn ai_tool_mutation_publishes_change_event() {
        let Some(state) = live_state() else {
            return;
        };
        let email = format!("rust-ai-event-{}@test.local", Uuid::new_v4());
        let user = crate::user::create_email_user(&state.pool, &email, "not-a-real-hash", None)
            .await
            .expect("create user");

        let mut rx = state.events.subscribe(user.id);
        let args = json!({ "title": "Event task" });
        let (_, committed) = execute_tool_calls_outcome(
            &state,
            user.id,
            &[json!({
                "id": "c1",
                "function": { "name": "create_task", "arguments": serde_json::to_string(&args).unwrap() },
            })],
        )
        .await;
        assert!(
            committed,
            "a successful create_task must report a committed action"
        );

        let event = tokio::time::timeout(std::time::Duration::from_millis(500), rx.recv())
            .await
            .expect("a change event must be published")
            .expect("event bus open");
        assert_eq!(event.user_id, user.id);
        assert_eq!(event.resource, "tasks");

        for sql in [
            "DELETE FROM tasks WHERE user_id = $1",
            "DELETE FROM lists WHERE user_id = $1",
            "DELETE FROM users WHERE id = $1",
        ] {
            sql_query!(sql)
                .bind(user.id)
                .execute(&state.pool)
                .await
                .expect("cleanup");
        }
    }

    /// A failed mutation must not report a committed action, so the turn runner
    /// can force the honest "nothing was saved" reply.
    #[tokio::test]
    async fn failed_mutation_reports_no_committed_action() {
        let Some(state) = live_state() else {
            return;
        };
        let email = format!("rust-ai-fail-{}@test.local", Uuid::new_v4());
        let user = crate::user::create_email_user(&state.pool, &email, "not-a-real-hash", None)
            .await
            .expect("create user");
        // A whitespace-only title is rejected by validate_create, so create_task
        // fails deterministically and must report no committed action.
        let args = json!({ "title": "   " });
        let (results, committed) = execute_tool_calls_outcome(
            &state,
            user.id,
            &[json!({
                "id": "c1",
                "function": { "name": "create_task", "arguments": serde_json::to_string(&args).unwrap() },
            })],
        )
        .await;
        assert!(!committed);
        let payload = first_content(&results);
        assert!(payload.get("error").is_some());

        for sql in [
            "DELETE FROM tasks WHERE user_id = $1",
            "DELETE FROM lists WHERE user_id = $1",
            "DELETE FROM users WHERE id = $1",
        ] {
            sql_query!(sql)
                .bind(user.id)
                .execute(&state.pool)
                .await
                .expect("cleanup");
        }
    }

    #[tokio::test]
    async fn update_task_sets_and_clears_a_scheduled_reminder() {
        let Some(state) = live_state() else {
            return;
        };
        let email = format!("rust-ai-reminder-{}@test.local", Uuid::new_v4());
        let user = crate::user::create_email_user(&state.pool, &email, "not-a-real-hash", None)
            .await
            .expect("create user");

        let call = |id: &'static str, name: &'static str, args: Value| {
            json!({
                "id": id,
                "function": { "name": name, "arguments": serde_json::to_string(&args).unwrap() },
            })
        };

        let created = execute_tool_calls(
            &state,
            user.id,
            &[call(
                "c1",
                "create_task",
                json!({ "title": "Reminder target" }),
            )],
        )
        .await;
        let task_id = first_content(&created)["task"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        let updated = execute_tool_calls(
            &state,
            user.id,
            &[call(
                "c2",
                "update_task",
                json!({
                    "task_id": task_id,
                    "fields": {
                        "reminder_at": "2026-10-18T09:00:00Z",
                        "reminder_email": true
                    }
                }),
            )],
        )
        .await;
        assert_eq!(first_content(&updated)["updated"], true);

        let detail = execute_tool_calls(
            &state,
            user.id,
            &[call(
                "c3",
                "get_task_details",
                json!({ "task_id": task_id }),
            )],
        )
        .await;
        let payload = first_content(&detail);
        assert_eq!(payload["reminder_enabled"], true);
        assert_eq!(payload["reminder_at"], "2026-10-18T09:00:00+00:00");
        assert_eq!(payload["reminder_email"], true);

        let cleared = execute_tool_calls(
            &state,
            user.id,
            &[call(
                "c4",
                "update_task",
                json!({ "task_id": task_id, "fields": { "reminder_at": null } }),
            )],
        )
        .await;
        assert_eq!(first_content(&cleared)["updated"], true);
        let detail = execute_tool_calls(
            &state,
            user.id,
            &[call(
                "c5",
                "get_task_details",
                json!({ "task_id": task_id }),
            )],
        )
        .await;
        assert_eq!(first_content(&detail)["reminder_at"], Value::Null);

        for sql in [
            "DELETE FROM tasks WHERE user_id = $1",
            "DELETE FROM lists WHERE user_id = $1",
            "DELETE FROM users WHERE id = $1",
        ] {
            sql_query!(sql)
                .bind(user.id)
                .execute(&state.pool)
                .await
                .expect("cleanup");
        }
    }

    #[test]
    fn compact_list_name_ignores_spaces_and_punctuation() {
        assert_eq!(compact_list_name("Wish list"), "wishlist");
        assert_eq!(compact_list_name("Wishlist!"), "wishlist");
        assert_eq!(compact_list_name("  Grocery-List "), "grocerylist");
        assert_eq!(list_name_core("the reading list"), "reading");
        assert_eq!(list_name_core("Reading"), "reading");
    }

    #[tokio::test]
    async fn scoped_open_search_and_bulk_reschedule_by_list() {
        let Some(state) = live_state() else {
            return;
        };
        let email = format!("rust-ai-bulk-move-{}@test.local", Uuid::new_v4());
        let user = crate::user::create_email_user(&state.pool, &email, "not-a-real-hash", None)
            .await
            .expect("create user");

        let call = |id: &'static str, name: &'static str, args: Value| {
            json!({
                "id": id,
                "function": { "name": name, "arguments": serde_json::to_string(&args).unwrap() },
            })
        };
        let run = |calls: Vec<Value>| {
            let state = &state;
            let user_id = user.id;
            async move {
                let out = execute_tool_calls(state, user_id, &calls).await;
                first_content(&out)
            }
        };

        for list in ["Wishlist", "Other"] {
            sql_query!("INSERT INTO lists (user_id, name, position) VALUES ($1, $2, 0)")
                .bind(user.id)
                .bind(list)
                .execute(&state.pool)
                .await
                .expect("create list");
        }
        for (i, title) in ["Wish A", "Wish B", "Wish C", "Wish Done"]
            .iter()
            .enumerate()
        {
            let created = run(vec![call(
                "c1",
                "create_task",
                json!({ "title": title, "list_name": "Wishlist" }),
            )])
            .await;
            assert_eq!(created["created"], true, "create {title}: {created} on {i}");
        }
        let created = run(vec![call(
            "c2",
            "create_task",
            json!({ "title": "Other task", "list_name": "Other" }),
        )])
        .await;
        assert_eq!(created["created"], true);
        let done = run(vec![call(
            "c3",
            "complete_task",
            json!({ "task_id": "Wish Done" }),
        )])
        .await;
        assert_eq!(done["completed"], true);

        // "Wish list" resolves to the stored "Wishlist" list, and open_only
        // returns the three open tasks, never the done one or Other.
        let searched = run(vec![call(
            "c4",
            "search_tasks",
            json!({ "list_name": "Wish list", "open_only": true }),
        )])
        .await;
        assert_eq!(searched["found"], 3, "open search: {searched}");
        for task in searched["tasks"].as_array().unwrap() {
            assert_ne!(task["status"], "done");
            assert_ne!(task["title"], "Other task");
        }

        // A genuinely missing list is an error, never a silent empty success.
        let missing = run(vec![call(
            "c5",
            "search_tasks",
            json!({ "list_name": "No Such List", "open_only": true }),
        )])
        .await;
        assert!(missing["error"]
            .as_str()
            .unwrap_or("")
            .contains("No list named 'No Such List'"));

        let moved = run(vec![call(
            "c6",
            "reschedule_matching_tasks",
            json!({ "list_name": "Wish list", "new_start_date": "2027-10-10" }),
        )])
        .await;
        assert_eq!(moved["rescheduled_count"], 3, "bulk move: {moved}");
        assert_eq!(moved["rescheduled_titles"].as_array().unwrap().len(), 3);

        let rows = sql_query!(
            "SELECT title, start_date::text AS start_date, due_date::text AS due_date, status::text AS status \
             FROM tasks WHERE user_id = $1 AND deleted_at IS NULL ORDER BY title"
        )
        .bind(user.id)
        .fetch_all(&state.pool)
        .await
        .expect("read tasks");
        for row in rows {
            let title: String = row.get("title");
            let start: Option<String> = row.get("start_date");
            let due: Option<String> = row.get("due_date");
            if matches!(title.as_str(), "Wish A" | "Wish B" | "Wish C") {
                assert_eq!(start.as_deref(), Some("2027-10-10"), "{title}");
                assert_eq!(due.as_deref(), Some("2027-10-10"), "{title}");
            } else {
                assert_eq!(start, None, "{title} must not move");
                assert_eq!(due, None, "{title} must not move");
            }
        }

        for sql in [
            "DELETE FROM tasks WHERE user_id = $1",
            "DELETE FROM lists WHERE user_id = $1",
            "DELETE FROM users WHERE id = $1",
        ] {
            sql_query!(sql)
                .bind(user.id)
                .execute(&state.pool)
                .await
                .expect("cleanup");
        }
    }

    #[tokio::test]
    async fn scoped_search_zero_points_to_other_list_and_converts_subtasks_by_title() {
        let Some(state) = live_state() else {
            return;
        };
        let email = format!("rust-ai-cross-list-{}@test.local", Uuid::new_v4());
        let user = crate::user::create_email_user(&state.pool, &email, "not-a-real-hash", None)
            .await
            .expect("create user");

        let call = |id: &'static str, name: &'static str, args: Value| {
            json!({
                "id": id,
                "function": { "name": name, "arguments": serde_json::to_string(&args).unwrap() },
            })
        };
        let run = |calls: Vec<Value>| {
            let state = &state;
            let user_id = user.id;
            async move {
                let out = execute_tool_calls(state, user_id, &calls).await;
                first_content(&out)
            }
        };

        for list in ["Wishlist", "Other"] {
            sql_query!("INSERT INTO lists (user_id, name, position) VALUES ($1, $2, 0)")
                .bind(user.id)
                .bind(list)
                .execute(&state.pool)
                .await
                .expect("create list");
        }
        let reference = run(vec![call(
            "c1",
            "create_task",
            json!({
                "title": "Wishlist",
                "list_name": "Wishlist",
                "description": "- Example item"
            }),
        )])
        .await;
        assert_eq!(reference["created"], true, "reference: {reference}");
        let target = run(vec![call(
            "c2",
            "create_task",
            json!({
                "title": "Order",
                "list_name": "Other",
                "description": "Notes:"
            }),
        )])
        .await;
        assert_eq!(target["created"], true, "target: {target}");
        for step in ["Pick dates", "Book hotel"] {
            let created = run(vec![call(
                "c3",
                "create_subtask",
                json!({ "task_id": "Order", "title": step }),
            )])
            .await;
            assert_eq!(created["created"], true, "subtask {step}: {created}");
        }

        // The reference list in "same format as the task wishlist in the
        // wishlist list" is not a scope. A zero-result scoped search must point
        // to the match in the other list instead of leaving the model to claim
        // the task does not exist.
        let scoped = run(vec![call(
            "c4",
            "search_tasks",
            json!({ "query": "order", "list_name": "Wishlist" }),
        )])
        .await;
        assert_eq!(scoped["found"], 0, "scoped: {scoped}");
        assert_eq!(scoped["searched_list"], "Wishlist");
        let hint = scoped["hint"].as_str().unwrap_or("");
        assert!(hint.contains("another list"), "hint: {hint}");
        let outside = scoped["other_list_matches"].as_array().unwrap();
        assert_eq!(outside.len(), 1, "outside: {scoped}");
        assert_eq!(outside[0]["title"], "Order");
        assert_eq!(outside[0]["list_name"], "Other");

        // The unscoped retry finds the target and subtask conversion accepts
        // its exact title, keeping existing description text and order.
        let found = run(vec![call(
            "c5",
            "search_tasks",
            json!({ "query": "order" }),
        )])
        .await;
        assert_eq!(found["found"], 1, "unscoped: {found}");
        assert_eq!(found["tasks"][0]["title"], "Order");

        let converted = run(vec![call(
            "c6",
            "convert_subtasks_to_description",
            json!({ "task_id": "Order" }),
        )])
        .await;
        assert_eq!(converted["converted"], true, "convert: {converted}");
        assert_eq!(converted["subtask_count"], 2);
        assert_eq!(
            converted["description"],
            "Notes:\n\n- Pick dates\n- Book hotel"
        );
        let leftovers = run(vec![call(
            "c7",
            "get_subtasks",
            json!({ "task_id": "Order" }),
        )])
        .await;
        assert_eq!(leftovers["count"], 0, "leftovers: {leftovers}");

        for sql in [
            "DELETE FROM tasks WHERE user_id = $1",
            "DELETE FROM lists WHERE user_id = $1",
            "DELETE FROM users WHERE id = $1",
        ] {
            sql_query!(sql)
                .bind(user.id)
                .execute(&state.pool)
                .await
                .expect("cleanup");
        }
    }

    #[test]
    fn explicit_date_ranges_keep_the_stated_inclusive_end() {
        let message = "add these in as long tasks: Student Reading Week Monday, 15 February 2027 to Friday 19 February 2027 and Easter Vacation Monday, 22 March 2027 to Friday, 2 April 2027";
        let ranges = explicit_date_ranges(message);
        assert_eq!(ranges.len(), 2, "ranges: {ranges:?}");
        assert_eq!(ranges[0].0.to_string(), "2027-02-15");
        assert_eq!(ranges[0].1.to_string(), "2027-02-19");
        assert_eq!(ranges[1].0.to_string(), "2027-03-22");
        assert_eq!(ranges[1].1.to_string(), "2027-04-02");

        let mut args = json!({
            "title": "Easter Vacation",
            "start_date": "2027-03-22",
            "due_date": "2027-04-03",
            "duration_days": 13
        });
        normalize_tool_args_for_message("create_task", &mut args, message);
        assert_eq!(args["start_date"], "2027-03-22");
        assert_eq!(args["due_date"], "2027-04-02");
        assert_eq!(args["duration_days"], 12);

        let mut batch = json!({
            "tasks": [
                { "title": "Student Reading Week", "start_date": "2027-02-15", "due_date": "2027-02-20" },
                { "title": "Easter Vacation", "start_date": "2027-03-22", "due_date": "2027-04-03" }
            ]
        });
        normalize_tool_args_for_message("batch_create_tasks", &mut batch, message);
        assert_eq!(batch["tasks"][0]["due_date"], "2027-02-19");
        assert_eq!(batch["tasks"][1]["due_date"], "2027-04-02");
    }

    #[test]
    fn section_names_match_loosely_and_prefer_timeline_over_other_kinds() {
        let sections = vec![
            SectionInfo {
                id: Uuid::new_v4(),
                kind: "kanban".into(),
                title: "Important".into(),
                list_id: None,
                status: Some("todo".into()),
                position: 0,
            },
            SectionInfo {
                id: Uuid::new_v4(),
                kind: "timeline".into(),
                title: "Important".into(),
                list_id: None,
                status: None,
                position: 1,
            },
            SectionInfo {
                id: Uuid::new_v4(),
                kind: "timeline".into(),
                title: "Reading".into(),
                list_id: None,
                status: None,
                position: 2,
            },
        ];
        let picked = pick_section(&sections, "the important section", None, None).unwrap();
        assert_eq!(picked.kind, "timeline");
        assert_eq!(picked.title, "Important");
        let reading = pick_section(&sections, "read", None, None).unwrap();
        assert_eq!(reading.title, "Reading");
        assert!(pick_section(&sections, "missing", None, None).is_none());
        assert!(is_unsorted_section_alias("Unsorted"));
        assert!(is_unsorted_section_alias("no section"));
        assert!(!is_unsorted_section_alias("Important"));
    }

    #[tokio::test]
    async fn create_and_update_tasks_apply_named_sections_and_exact_ranges() {
        let Some(state) = live_state() else {
            return;
        };
        let email = format!("rust-ai-sections-{}@test.local", Uuid::new_v4());
        let user = crate::user::create_email_user(&state.pool, &email, "not-a-real-hash", None)
            .await
            .expect("create user");
        let section_id: Uuid = sql_query_scalar!(
            Uuid,
            "INSERT INTO board_sections (user_id, kind, title, status, position) \
             VALUES ($1, 'timeline', 'Important', NULL, 0) RETURNING id",
        )
        .bind(user.id)
        .fetch_one(&state.pool)
        .await
        .expect("section");

        let call = |id: &'static str, name: &'static str, args: Value| {
            json!({
                "id": id,
                "function": { "name": name, "arguments": serde_json::to_string(&args).unwrap() },
            })
        };
        let message = "add these in as long tasks into the important section: Student Reading Week 15 February 2027 to 19 February 2027 and Easter Vacation 22 March 2027 to 2 April 2027";

        let (out, _) = execute_tool_calls_outcome_for_message(
            &state,
            user.id,
            &[call(
                "c1",
                "create_task",
                json!({
                    "title": "Easter Vacation",
                    "start_date": "2027-03-22",
                    "due_date": "2027-04-03",
                    "priority": 1,
                    "section_name": "the important section"
                }),
            )],
            message,
        )
        .await;
        let easter = first_content(&out);
        assert_eq!(easter["created"], true, "easter: {easter}");
        assert_eq!(easter["task"]["start_date"], "2027-03-22");
        assert_eq!(easter["task"]["due_date"], "2027-04-02");
        assert_eq!(easter["section"]["title"], "Important");
        assert_eq!(easter["section"]["id"], section_id.to_string());

        let pinned: Option<Uuid> = {
            let mut tx = begin(&state, user.id).await.expect("tx");
            let row = sql_query!(
                "SELECT board_section_id FROM tasks WHERE user_id = $1 AND title = 'Easter Vacation' AND deleted_at IS NULL",
            )
            .bind(user.id)
            .fetch_one(&mut *tx)
            .await
            .expect("task row");
            tx.commit().await.expect("commit");
            row.get("board_section_id")
        };
        assert_eq!(pinned, Some(section_id));

        let (out, _) = execute_tool_calls_outcome_for_message(
            &state,
            user.id,
            &[call(
                "c2",
                "create_task",
                json!({ "title": "Missing section task", "section_name": "No Such Section" }),
            )],
            "add it to the no such section",
        )
        .await;
        let missing = first_content(&out);
        assert_eq!(missing["created"], false, "missing: {missing}");
        assert!(missing["error"]
            .as_str()
            .unwrap_or("")
            .contains("Section 'No Such Section' not found"));
        assert!(missing["available_sections"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "Important"));

        let (out, _) = execute_tool_calls_outcome_for_message(
            &state,
            user.id,
            &[call(
                "c3",
                "update_task",
                json!({ "task_id": "Easter Vacation", "fields": { "section_name": "Unsorted" } }),
            )],
            "move Easter Vacation out of the section",
        )
        .await;
        assert_eq!(first_content(&out)["updated"], true);
        let cleared: Option<Uuid> = {
            let mut tx = begin(&state, user.id).await.expect("tx");
            let row = sql_query!(
                "SELECT board_section_id FROM tasks WHERE user_id = $1 AND title = 'Easter Vacation' AND deleted_at IS NULL",
            )
            .bind(user.id)
            .fetch_one(&mut *tx)
            .await
            .expect("task row");
            tx.commit().await.expect("commit");
            row.get("board_section_id")
        };
        assert_eq!(cleared, None);

        let (out, _) = execute_tool_calls_outcome_for_message(
            &state,
            user.id,
            &[call("c4", "list_sections", json!({}))],
            "list sections",
        )
        .await;
        let sections = first_content(&out);
        assert_eq!(sections["count"], 1, "sections: {sections}");
        assert_eq!(sections["sections"][0]["title"], "Important");
        assert_eq!(sections["sections"][0]["kind"], "timeline");

        for sql in [
            "DELETE FROM tasks WHERE user_id = $1",
            "DELETE FROM board_sections WHERE user_id = $1",
            "DELETE FROM users WHERE id = $1",
        ] {
            sql_query!(sql)
                .bind(user.id)
                .execute(&state.pool)
                .await
                .expect("cleanup");
        }
    }
}
