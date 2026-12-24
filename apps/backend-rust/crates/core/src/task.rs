//! Task model, serialization and shared query helpers.
//!
//! Mirrors the Python `models/task.py` + `services/task_service.py` semantics
//! that are user-visible: the `tasks` row shape, the `{"detail": ...}` error
//! contract, ISO date/time parsing and the priority/status coercions. Team
//! sharing (`task_shares`) is honoured on read/access queries via
//! [`access_condition`]; writes that mutate a task's parent, board section or
//! list stay owner-scoped. Recurring expansion and background embeddings live
//! elsewhere.

use std::collections::{BTreeMap, HashSet};

use crate::compat::{DateTime, NaiveDate, NaiveTime, Utc};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Row};
use uuid::Uuid;

use crate::error::ApiError;

/// Default list created on demand for a user with no explicit list.
pub const DEFAULT_LIST_NAME: &str = "My Tasks";

/// Whether a name is reserved for the default list. Case-insensitive and
/// trimmed so a renamed or imported list cannot shadow "My Tasks".
pub fn is_reserved_list_name(name: &str) -> bool {
    name.trim().eq_ignore_ascii_case(DEFAULT_LIST_NAME)
}

/// Valid task statuses, matching the Postgres `task_status` enum values.
pub const STATUSES: [&str; 5] = ["backlog", "todo", "in_progress", "done", "cancelled"];

/// Column projection shared by every task query. `status` is cast to text so it
/// maps to a `String` instead of a Postgres enum type.
pub const COLUMNS: &str =
    "id, user_id, parent_task_id, recurrence_parent_id, board_section_id, board_order, \
     title, description, status::text AS status, priority, start_date, due_date, \
     start_time, end_time, is_all_day, estimated_minutes, recurrence_rule, \
     recurrence_end_date, sort_order, is_archived, reminder_enabled, reminder_at, \
     reminder_inapp, reminder_push, reminder_email, list_id, \
     deleted_at, completed_at, created_at, updated_at";

/// A row of the `tasks` table.
#[derive(Debug, Clone)]
pub struct Task {
    pub id: Uuid,
    pub user_id: Uuid,
    pub parent_task_id: Option<Uuid>,
    pub recurrence_parent_id: Option<Uuid>,
    pub board_section_id: Option<Uuid>,
    pub board_order: Option<i32>,
    pub title: String,
    pub description: Option<String>,
    pub status: String,
    pub priority: i16,
    pub start_date: Option<NaiveDate>,
    pub due_date: Option<NaiveDate>,
    pub start_time: Option<NaiveTime>,
    pub end_time: Option<NaiveTime>,
    pub is_all_day: bool,
    pub estimated_minutes: Option<i32>,
    pub recurrence_rule: Option<String>,
    pub recurrence_end_date: Option<NaiveDate>,
    pub sort_order: i32,
    pub is_archived: bool,
    pub reminder_enabled: bool,
    /// When a one-off reminder should fire (UTC), if one is scheduled.
    pub reminder_at: Option<DateTime>,
    pub reminder_inapp: bool,
    pub reminder_push: bool,
    pub reminder_email: bool,
    pub list_id: Option<Uuid>,
    pub deleted_at: Option<DateTime>,
    pub completed_at: Option<DateTime>,
    pub created_at: Option<DateTime>,
    pub updated_at: Option<DateTime>,
}

impl Task {
    /// Map a projected row (using [`COLUMNS`]) to a [`Task`].
    pub fn from_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            user_id: row.try_get("user_id")?,
            parent_task_id: row.try_get("parent_task_id")?,
            recurrence_parent_id: row.try_get("recurrence_parent_id")?,
            board_section_id: row.try_get("board_section_id")?,
            board_order: row.try_get("board_order")?,
            title: row.try_get("title")?,
            description: row.try_get("description")?,
            status: row.try_get("status")?,
            priority: row.try_get("priority")?,
            start_date: row.try_get("start_date")?,
            due_date: row.try_get("due_date")?,
            start_time: row.try_get("start_time")?,
            end_time: row.try_get("end_time")?,
            is_all_day: row.try_get("is_all_day")?,
            estimated_minutes: row.try_get("estimated_minutes")?,
            recurrence_rule: row.try_get("recurrence_rule")?,
            recurrence_end_date: row.try_get("recurrence_end_date")?,
            sort_order: row.try_get("sort_order")?,
            is_archived: row.try_get("is_archived")?,
            reminder_enabled: row.try_get("reminder_enabled")?,
            reminder_at: row.try_get("reminder_at")?,
            reminder_inapp: row.try_get("reminder_inapp")?,
            reminder_push: row.try_get("reminder_push")?,
            reminder_email: row.try_get("reminder_email")?,
            list_id: row.try_get("list_id")?,
            deleted_at: row.try_get("deleted_at")?,
            completed_at: row.try_get("completed_at")?,
            created_at: row.try_get("created_at")?,
            updated_at: row.try_get("updated_at")?,
        })
    }
}

/// Serialize a task exactly like Python `_serialize_task` (dates ISO, times
/// `HH:MM`, uuids as strings, status as its enum value, tags attached).
pub fn task_json(task: &Task, tags: Option<&[serde_json::Value]>) -> serde_json::Value {
    serde_json::json!({
        "id": task.id.to_string(),
        "user_id": task.user_id.to_string(),
        "parent_task_id": task.parent_task_id.map(|u| u.to_string()),
        "recurrence_parent_id": task.recurrence_parent_id.map(|u| u.to_string()),
        "board_section_id": task.board_section_id.map(|u| u.to_string()),
        "board_order": task.board_order,
        "title": task.title,
        "description": task.description,
        "status": task.status,
        "priority": task.priority,
        "start_date": task.start_date.map(|d| d.to_string()),
        "due_date": task.due_date.map(|d| d.to_string()),
        "start_time": task.start_time.map(|t| t.format("%H:%M").to_string()),
        "end_time": task.end_time.map(|t| t.format("%H:%M").to_string()),
        "is_all_day": task.is_all_day,
        "estimated_minutes": task.estimated_minutes,
        "recurrence_rule": task.recurrence_rule,
        "recurrence_end_date": task.recurrence_end_date.map(|d| d.to_string()),
        "sort_order": task.sort_order,
        "is_archived": task.is_archived,
        "reminder_enabled": task.reminder_enabled,
        "reminder_at": task.reminder_at.map(|dt| dt.to_rfc3339()),
        "reminder_inapp": task.reminder_inapp,
        "reminder_push": task.reminder_push,
        "reminder_email": task.reminder_email,
        "list_id": task.list_id.map(|u| u.to_string()),
        "deleted_at": task.deleted_at.map(|dt| dt.to_rfc3339()),
        "completed_at": task.completed_at.map(|dt| dt.to_rfc3339()),
        "created_at": task.created_at.map(|dt| dt.to_rfc3339()),
        "updated_at": task.updated_at.map(|dt| dt.to_rfc3339()),
        "tags": tags.map(|t| t.to_vec()).unwrap_or_default(),
    })
}

/// Normalize a request priority to the 3 app tiers (1 high, 2 medium, 3 low).
pub fn normalize_priority(priority: Option<i64>) -> i16 {
    match priority {
        None => 2,
        Some(v) if v <= 0 => 2,
        Some(v) if v <= 1 => 1,
        Some(v) if v == 2 => 2,
        Some(_) => 3,
    }
}

/// Parse a `YYYY-MM-DD` date, returning `None` on malformed input.
///
/// Tolerant of surrounding whitespace and of a full ISO datetime (a model
/// sometimes sends `2026-10-14T09:30:00` where only a date is expected); the
/// date part is used in that case.
pub fn parse_date(value: Option<&str>) -> Option<NaiveDate> {
    let raw = value?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(date) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        return Some(date);
    }
    if let Ok(dt) = crate::compat::DateTime::parse_from_rfc3339(raw) {
        return Some(dt.date_naive());
    }
    if let Ok(dt) = crate::compat::NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%.f") {
        return Some(dt.date());
    }
    if let Ok(dt) = crate::compat::NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S") {
        return Some(dt.date());
    }
    None
}

/// Parse an `HH:MM` (or `HH:MM:SS`/`HHMM`) time, returning `None` on malformed
/// input. Tolerates surrounding whitespace and a single-digit hour (`9:30`).
pub fn parse_time(value: Option<&str>) -> Option<NaiveTime> {
    let raw = value?.trim();
    if raw.is_empty() {
        return None;
    }
    let normalized = if raw.len() == 5 {
        format!("{raw}:00")
    } else {
        raw.to_string()
    };
    NaiveTime::parse_from_str(&normalized, "%H:%M:%S")
        .or_else(|_| NaiveTime::parse_from_str(raw, "%H:%M"))
        .or_else(|_| NaiveTime::parse_from_str(raw, "%H%M"))
        .ok()
}

/// Parse an ISO-8601 (RFC3339) reminder timestamp, or a naive local datetime
/// treated as UTC. Returns `None` on malformed input.
pub fn parse_datetime(value: &str) -> Option<DateTime> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(value) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(ndt) = crate::compat::NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f") {
        return Some(ndt.and_utc());
    }
    if let Ok(ndt) = crate::compat::NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M") {
        return Some(ndt.and_utc());
    }
    if let Ok(ndt) = crate::compat::NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S") {
        return Some(ndt.and_utc());
    }
    None
}

/// Whether a string is a valid task status.
pub fn valid_status(status: &str) -> bool {
    STATUSES.contains(&status)
}

/// The 422 message used when a status is invalid (matches Python ordering).
pub fn invalid_status_message() -> String {
    "Invalid status. Must be one of: backlog, cancelled, done, in_progress, todo".to_string()
}

/// Parse a path/query/body id, mapping malformed values to the Python 404.
pub fn require_uuid(value: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(value).map_err(|_| ApiError::NotFound("Invalid id".to_string()))
}

/// Validate that a task's date/time order is coherent (Python `validate_task_order`).
pub fn validate_order(
    start_date: Option<NaiveDate>,
    due_date: Option<NaiveDate>,
    start_time: Option<NaiveTime>,
    end_time: Option<NaiveTime>,
) -> Result<(), ApiError> {
    if let (Some(start), Some(due)) = (start_date, due_date) {
        if due < start {
            return Err(ApiError::Unprocessable(
                "End date must be on or after the start date".to_string(),
            ));
        }
    }
    if let (Some(start), Some(end)) = (start_time, end_time) {
        let same_day = match (start_date, due_date) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        };
        if same_day && end <= start {
            return Err(ApiError::Unprocessable(
                "End time must be after the start time".to_string(),
            ));
        }
    }
    Ok(())
}

/// Resolve (or lazily create) the user's default list.
pub async fn default_list_id(conn: &mut PgConnection, user_id: Uuid) -> Result<Uuid, sqlx::Error> {
    let existing: Option<Uuid> = sql_query_scalar_infer!(
        "SELECT id FROM lists WHERE user_id = $1 AND lower(btrim(name)) = lower($2) \
         ORDER BY (name = $2) DESC, position, created_at, id LIMIT 1",
    )
    .bind(user_id)
    .bind(DEFAULT_LIST_NAME)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(id) = existing {
        return Ok(id);
    }
    let next: i32 = sql_query_scalar_infer!(
        "SELECT COALESCE(MAX(position), 0) + 1 FROM lists WHERE user_id = $1",
    )
    .bind(user_id)
    .fetch_one(&mut *conn)
    .await?;
    sql_query_scalar_infer!(
        "INSERT INTO lists (user_id, name, position) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(user_id)
    .bind(DEFAULT_LIST_NAME)
    .bind(next)
    .fetch_one(&mut *conn)
    .await
}

/// SQL predicate granting a user access to a task: their own tasks plus any
/// task shared with a team they belong to (Python `task_access_condition`).
/// A whole-team share has `task_shares.user_id IS NULL`; a share aimed at one
/// member sets `task_shares.user_id`, and only that member sees it.
/// `p` is the placeholder index the user id is bound to.
pub fn access_condition(p: usize) -> String {
    format!(
        "(user_id = ${p} OR id IN (SELECT ts.task_id FROM task_shares ts \
         JOIN team_members tm ON tm.team_id = ts.team_id \
         WHERE tm.user_id = ${p} AND ts.user_id IS NULL) \
         OR id IN (SELECT ts.task_id FROM task_shares ts WHERE ts.user_id = ${p}))"
    )
}

/// Fetch a task by id (honours team sharing); `include_trashed` also returns soft-deleted rows.
pub async fn find_task(
    conn: &mut PgConnection,
    id: Uuid,
    user_id: Uuid,
    include_trashed: bool,
) -> Result<Option<Task>, sqlx::Error> {
    let access = access_condition(2);
    let sql = if include_trashed {
        format!("SELECT {COLUMNS} FROM tasks WHERE id = $1 AND {access}")
    } else {
        format!("SELECT {COLUMNS} FROM tasks WHERE id = $1 AND {access} AND deleted_at IS NULL")
    };
    let row = sql_query!(&sql)
        .bind(id)
        .bind(user_id)
        .fetch_optional(&mut *conn)
        .await?;
    row.as_ref().map(Task::from_row).transpose()
}

/// Load `{task_id: [{id, name, color}]}` for the given tasks in one query.
pub async fn tags_for(
    conn: &mut PgConnection,
    task_ids: &[Uuid],
) -> Result<BTreeMap<Uuid, Vec<serde_json::Value>>, sqlx::Error> {
    let mut map: BTreeMap<Uuid, Vec<serde_json::Value>> = BTreeMap::new();
    if task_ids.is_empty() {
        return Ok(map);
    }
    let rows = sql_query!(
        "SELECT tt.task_id, t.id, t.name, t.color FROM task_tags tt \
         JOIN tags t ON t.id = tt.tag_id WHERE tt.task_id = ANY($1)",
    )
    .bind(task_ids)
    .fetch_all(&mut *conn)
    .await?;
    for row in rows {
        let task_id: Uuid = row.try_get("task_id")?;
        let id: Uuid = row.try_get("id")?;
        let name: String = row.try_get("name")?;
        let color: Option<String> = row.try_get("color")?;
        map.entry(task_id)
            .or_default()
            .push(serde_json::json!({ "id": id.to_string(), "name": name, "color": color }));
    }
    Ok(map)
}

/// Search tasks by similarity, falling back to a substring match when the
/// `pg_trgm` extension/operators are unavailable (Python `search_tasks`).
///
/// Parity with the Python reference: the query is lowercased and trimmed, the
/// rank is the greatest similarity across `lower(title)`,
/// `lower(coalesce(description, ''))` and the best matching tag name, the `%`
/// operator gates title/description/tag-name matches, and results come back
/// ordered by descending rank. The fallback path is a bound-parameter ILIKE
/// over title/description/tag-name with rank `0.0` (never a SQL `concat`, so the
/// same SQL is safe on every dialect), sorted by rank descending.
pub async fn search_tasks(
    conn: &mut PgConnection,
    user_id: Uuid,
    query: &str,
    limit: i64,
) -> Result<Vec<(Task, f64)>, sqlx::Error> {
    let q_lower = query.trim().to_lowercase();
    if q_lower.is_empty() {
        return Ok(Vec::new());
    }

    let trgm_access = access_condition(2);
    let trgm_sql = format!(
        "SELECT {COLUMNS}, GREATEST( \
             CASE WHEN lower(title) = $1 THEN 1.0 \
                  WHEN lower(title) LIKE ('%' || $1 || '%') THEN 0.9 \
                  ELSE 0 END, \
             similarity(lower(title), $1), \
             similarity(lower(coalesce(description, '')), $1), \
             COALESCE((SELECT MAX(similarity(lower(tg.name), $1)) FROM task_tags tt \
                 JOIN tags tg ON tg.id = tt.tag_id WHERE tt.task_id = tasks.id), 0) \
         )::float8 AS rank FROM tasks \
         WHERE {trgm_access} AND deleted_at IS NULL AND ( \
             lower(title) % $1 \
             OR lower(coalesce(description, '')) % $1 \
             OR id IN (SELECT tt.task_id FROM task_tags tt JOIN tags tg ON tg.id = tt.tag_id \
                 WHERE lower(tg.name) % $1) \
         ) \
         ORDER BY rank DESC, created_at DESC LIMIT $3"
    );
    let trgm = sql_query!(&trgm_sql)
        .bind(&q_lower)
        .bind(user_id)
        .bind(limit)
        .fetch_all(&mut *conn)
        .await
        .and_then(|rows| {
            rows.iter()
                .map(|row| {
                    let task = Task::from_row(row)?;
                    let rank: f64 = row.try_get("rank")?;
                    Ok((task, rank))
                })
                .collect::<Result<Vec<(Task, f64)>, sqlx::Error>>()
        });
    if let Ok(mut ranked) = trgm {
        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        return Ok(ranked);
    }

    let like_access = access_condition(1);
    let like_sql = format!(
        "SELECT {COLUMNS}, 0.0::float8 AS rank FROM tasks \
         WHERE {like_access} AND deleted_at IS NULL AND ( \
             title ILIKE $2 \
             OR description ILIKE $2 \
             OR id IN (SELECT tt.task_id FROM task_tags tt JOIN tags tg ON tg.id = tt.tag_id \
                 WHERE tg.name ILIKE $2) \
         ) \
         ORDER BY created_at DESC LIMIT $3"
    );
    let pattern = format!("%{query}%");
    let rows = sql_query!(&like_sql)
        .bind(user_id)
        .bind(&pattern)
        .bind(limit)
        .fetch_all(&mut *conn)
        .await?;
    let mut ranked: Vec<(Task, f64)> = rows
        .iter()
        .map(|row| {
            let task = Task::from_row(row)?;
            let rank: f64 = row.try_get("rank")?;
            Ok((task, rank))
        })
        .collect::<Result<_, sqlx::Error>>()?;
    ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    Ok(ranked)
}

/// Move tasks into a board section (or a status bucket), renumbering the
/// sibling `board_order`. Returns the number of moved tasks.
pub async fn move_tasks_to_section(
    conn: &mut PgConnection,
    user_id: Uuid,
    task_ids: &[Uuid],
    section_id: Option<Uuid>,
    section_status: Option<&str>,
    index: i64,
) -> Result<u64, sqlx::Error> {
    // Dedupe while preserving order.
    let mut seen = HashSet::new();
    let moved: Vec<Uuid> = task_ids
        .iter()
        .copied()
        .filter(|id| seen.insert(*id))
        .collect();
    if moved.is_empty() {
        return Ok(0);
    }

    let access = access_condition(1);
    // Sibling rows currently in the destination bucket, in display order.
    let sibling_sql = if section_id.is_none() {
        format!(
            "SELECT id FROM tasks WHERE {access} AND deleted_at IS NULL \
             AND board_section_id IS NULL AND NOT (id = ANY($2)) \
             ORDER BY board_order ASC NULLS LAST, created_at ASC"
        )
    } else if let Some(status) = section_status {
        let _ = status;
        format!(
            "SELECT id FROM tasks WHERE {access} AND deleted_at IS NULL \
             AND status = $3::task_status AND board_section_id IS NULL AND NOT (id = ANY($2)) \
             ORDER BY board_order ASC NULLS LAST, created_at ASC"
        )
    } else {
        format!(
            "SELECT id FROM tasks WHERE {access} AND deleted_at IS NULL \
             AND board_section_id = $3 AND NOT (id = ANY($2)) \
             ORDER BY board_order ASC NULLS LAST, created_at ASC"
        )
    };
    let mut q = sql_query!(&sibling_sql).bind(user_id).bind(&moved);
    if section_id.is_none() {
        // no extra bind
    } else if let Some(status) = section_status {
        q = q.bind(status);
    } else {
        q = q.bind(section_id);
    }
    let sibling_rows = q.fetch_all(&mut *conn).await?;
    let mut order: Vec<Uuid> = sibling_rows
        .iter()
        .map(|r| r.try_get::<Uuid, _>("id"))
        .collect::<Result<_, _>>()?;

    let clamped = index.clamp(0, order.len() as i64) as usize;
    order.splice(clamped..clamped, moved.iter().copied());

    // Apply the destination bucket to the moved rows, then renumber everyone.
    if let Some(status) = section_status {
        sql_query!(&format!(
            "UPDATE tasks SET board_section_id = NULL, status = $3::task_status, updated_at = now() \
             WHERE {access} AND id = ANY($2)"
        ))
        .bind(user_id)
        .bind(&moved)
        .bind(status)
        .execute(&mut *conn)
        .await?;
    } else {
        sql_query!(&format!(
            "UPDATE tasks SET board_section_id = $3, updated_at = now() WHERE {access} AND id = ANY($2)"
        ))
        .bind(user_id)
        .bind(&moved)
        .bind(section_id)
        .execute(&mut *conn)
        .await?;
    }

    if !order.is_empty() {
        let positions: Vec<i32> = (0..order.len() as i32).collect();
        sql_query!(
            "UPDATE tasks AS t SET board_order = v.position, updated_at = now() \
             FROM unnest($1::uuid[], $2::int[]) AS v(id, position) WHERE t.id = v.id",
        )
        .bind(&order)
        .bind(&positions)
        .execute(&mut *conn)
        .await?;
    }

    Ok(moved.len() as u64)
}
