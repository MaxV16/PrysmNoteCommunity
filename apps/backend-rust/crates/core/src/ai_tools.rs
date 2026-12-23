//! AI tool definitions and gating, mirroring app/services/ai_service.py.
//!
//! The core build ships the task-suite tools plus the watchlist and habit tool
//! modules. Enterprise tool modules (finance, OpenClaw, countdown, quadrant,
//! focus, GitHub, workflow, Slack) are appended by the private build; the
//! community core has none, so `tools_for_user` is a no-op filter here.

use std::future::Future;
use std::pin::Pin;
use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::ai_execute::ToolResult;
use crate::AppState;

/// The tool definitions shipped by the open core (50 tools).
pub const TOOL_DEFINITIONS_JSON: &str = include_str!("ai_tools.json");

static TOOL_DEFINITIONS: OnceLock<Vec<Value>> = OnceLock::new();

/// Parse and cache the embedded tool definitions.
pub fn tool_definitions() -> &'static [Value] {
    TOOL_DEFINITIONS
        .get_or_init(|| {
            serde_json::from_str(TOOL_DEFINITIONS_JSON)
                .expect("ai_tools.json must contain a JSON array")
        })
        .as_slice()
}

/// Boxed future returned by the EE agent-tool dispatcher.
pub type EeToolFuture<'a> = Pin<Box<dyn Future<Output = Option<ToolResult>> + Send + 'a>>;

/// Enterprise agent-tool provider. The private build registers one; the
/// community core registers none, so `tools_for_user` is a no-op filter and
/// `ee_dispatch` always falls through (mirrors the Python EE tool modules
/// appended to `TOOL_DEFINITIONS` in the paid build).
pub trait EeAgentTools: Send + Sync {
    /// JSON tool definitions to append for the in-app agent.
    fn tool_definitions(&self) -> Vec<Value>;
    /// All EE tool names (removed for free users).
    fn tool_names(&self) -> Vec<String>;
    /// EE tool names that stay available to free users even though they are
    /// enterprise-provided (for example the free-capped countdown tools).
    fn free_names(&self) -> Vec<String>;
    /// EE finance tool names (the money-routing safety net).
    fn finance_names(&self) -> Vec<String>;
    /// Dispatch an EE tool, returning None when the name is not handled here.
    fn call<'a>(
        &'a self,
        state: &'a AppState,
        user_id: Uuid,
        name: &'a str,
        args: &'a Value,
    ) -> EeToolFuture<'a>;
}

static EE_AGENT_TOOLS: OnceLock<Box<dyn EeAgentTools>> = OnceLock::new();

/// Install the EE agent-tool provider (called once by the private build).
pub fn register_ee_agent_tools(tools: Box<dyn EeAgentTools>) {
    let _ = EE_AGENT_TOOLS.set(tools);
}

fn ee_agent_tools() -> Option<&'static dyn EeAgentTools> {
    EE_AGENT_TOOLS.get().map(|boxed| boxed.as_ref())
}

/// Dispatch an EE agent tool, if the EE build registered one.
pub async fn ee_dispatch(
    state: &AppState,
    user_id: Uuid,
    name: &str,
    args: &Value,
) -> Option<ToolResult> {
    let tools = ee_agent_tools()?;
    tools.call(state, user_id, name, args).await
}

/// Map a CORE mutating tool name to the change-bus resource it affects, so a
/// successful AI or MCP tool call can publish the same `GET /api/events`
/// signal an HTTP mutation would. Read-only tools and EE tools return `None`.
pub fn mutation_resource(tool_name: &str) -> Option<&'static str> {
    match tool_name {
        "create_task"
        | "update_task"
        | "delete_task"
        | "batch_delete_tasks"
        | "delete_matching_tasks"
        | "reschedule_task"
        | "reschedule_matching_tasks"
        | "batch_create_tasks"
        | "add_event"
        | "cancel_task_by_keywords"
        | "complete_task"
        | "rename_task"
        | "duplicate_task"
        | "restore_task"
        | "add_tag_to_task"
        | "create_subtask"
        | "update_subtask"
        | "delete_subtask"
        | "reorder_subtasks"
        | "convert_description_to_subtasks"
        | "convert_subtasks_to_description"
        | "link_tasks" => Some("tasks"),
        "organize_timeline_into_sections" => Some("board_sections"),
        "create_list" | "rename_list" | "delete_list" => Some("lists"),
        "add_watchlist_item" | "update_watchlist_item" | "remove_watchlist_item" => {
            Some("watchlist")
        }
        "create_habit" | "update_habit" | "delete_habit" | "toggle_habit_log" => Some("habits"),
        "vault_create_note"
        | "vault_update_note"
        | "vault_append_to_note"
        | "vault_delete_note" => Some("vault"),
        _ => None,
    }
}

/// Enterprise-only tool names. The private build appends these definitions and
/// overrides this list; the community core ships none of them.
pub fn ee_tool_names() -> Vec<String> {
    match ee_agent_tools() {
        Some(tools) => tools.tool_names(),
        None => Vec::new(),
    }
}

fn ee_tool_definitions() -> Vec<Value> {
    match ee_agent_tools() {
        Some(tools) => tools.tool_definitions(),
        None => Vec::new(),
    }
}

/// EE tool names that remain available to free users (the EE provider decides
/// which, for example the free-capped countdown tools).
fn ee_free_names() -> Vec<String> {
    match ee_agent_tools() {
        Some(tools) => tools.free_names(),
        None => Vec::new(),
    }
}

/// Tool definitions for a request, minus the premium EE tools for free users.
/// EE tools the provider marks as free (`free_names`) are kept. In the community
/// build `ee_tool_names()` is empty, so this is the full core set (mirrors the
/// Python `tools_for_user`).
pub fn tools_for_user(premium: bool) -> Vec<Value> {
    let mut all = tool_definitions().to_vec();
    all.extend(ee_tool_definitions());
    all.extend(crate::vault::tool_definitions());
    if premium {
        return all;
    }
    // Hosted free tier: the Vault is Premium there, so its tools disappear from
    // the request. In the community build no entitlement provider is installed
    // (`is_gated()` is false), so a self-hosted user keeps them for free.
    if crate::vault::is_gated() {
        all.retain(|tool| {
            let name = tool
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(|n| n.as_str())
                .unwrap_or("");
            !name.starts_with("vault_")
        });
    }
    let ee = ee_tool_names();
    if ee.is_empty() {
        return all;
    }
    let free = ee_free_names();
    all.retain(|t| {
        let name = t
            .get("function")
            .and_then(|f| f.get("name"))
            .and_then(|n| n.as_str())
            .unwrap_or("");
        if !ee.iter().any(|n| n == name) {
            return true; // core tool
        }
        // Enterprise tool: keep it only when the provider marks it free.
        free.iter().any(|n| n == name)
    });
    all
}

/// Coarse tool families used to trim the per-turn tool payload.
///
/// Sending all 50 core definitions costs about 30 KB of JSON (plus the EE
/// modules), and that prefill is the dominant time-to-first-token cost, so a
/// turn only carries the families its message plausibly needs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ToolFamily {
    Scheduling,
    Subtasks,
    Tags,
    Lists,
    Bulk,
    Misc,
    Watchlist,
    Habits,
    Notes,
}

/// Tools every turn carries: the generic task reads and the mutations users ask
/// for in plain language without naming a family ("mark the report done",
/// "move it to friday", "rename X to Y", "what is on friday").
const STOCK_TOOLS: &[&str] = &[
    "search_tasks",
    "create_task",
    "update_task",
    "complete_task",
    "delete_task",
    "get_task_details",
    "list_tasks_by_date_range",
    "rename_task",
    "reschedule_task",
    "reschedule_matching_tasks",
];

impl ToolFamily {
    /// The family a tool belongs to, or `None` when it is unknown.
    ///
    /// Unknown tools are always sent: a new tool (or an EE module the core
    /// cannot see) must never become unreachable just because nobody added it
    /// here.
    fn of(tool_name: &str) -> Option<ToolFamily> {
        if tool_name.starts_with("vault_") {
            return Some(ToolFamily::Notes);
        }
        match tool_name {
            "check_calendar"
            | "detect_conflicts"
            | "suggest_best_time"
            | "add_event"
            | "get_upcoming_deadlines" => Some(ToolFamily::Scheduling),
            "get_subtasks"
            | "create_subtask"
            | "update_subtask"
            | "delete_subtask"
            | "reorder_subtasks"
            | "convert_description_to_subtasks"
            | "convert_subtasks_to_description"
            | "suggest_subtasks" => Some(ToolFamily::Subtasks),
            "list_tags" | "add_tag_to_task" => Some(ToolFamily::Tags),
            "create_list" | "list_lists" | "rename_list" | "delete_list" | "list_sections" => {
                Some(ToolFamily::Lists)
            }
            "batch_create_tasks"
            | "batch_delete_tasks"
            | "delete_matching_tasks"
            | "reschedule_matching_tasks"
            | "cancel_task_by_keywords"
            | "organize_timeline_into_sections" => Some(ToolFamily::Bulk),
            "duplicate_task" | "restore_task" | "link_tasks" | "get_task_stats" => {
                Some(ToolFamily::Misc)
            }
            "search_titles"
            | "list_watchlist"
            | "add_watchlist_item"
            | "update_watchlist_item"
            | "remove_watchlist_item" => Some(ToolFamily::Watchlist),
            "list_habits" | "create_habit" | "update_habit" | "delete_habit"
            | "toggle_habit_log" | "get_habit_logs" => Some(ToolFamily::Habits),
            _ => None,
        }
    }

    /// Words that make a message plausibly need this family. Deliberately broad:
    /// a false positive only costs prefill, a false negative costs a wrong turn.
    fn pattern(self) -> &'static str {
        match self {
            ToolFamily::Scheduling => {
                r"(?i)\b(?:today|tonight|tomorrow|morning|afternoon|evening|week|weekend|monday|tuesday|wednesday|thursday|friday|saturday|sunday|mon|tue|tues|wed|thu|thur|thurs|fri|sat|sun|calendar|schedul\w*|reschedul\w*|due|deadline|conflicts?|overlap\w*|clash\w*|double.?book\w*|busy|free|slot|time off|remind\w*|o'?clock|a\.?m\b|p\.?m\b|\d{1,2}:\d{2})"
            }
            ToolFamily::Subtasks => {
                r"(?i)(?:sub.?tasks?|check.?lists?|break\s?(?:it\s?)?down|breakdown|step by step|\bsteps?\b|convert\w*|\bsplit\b|\bitemi[sz]e\b|\boutline\b)"
            }
            ToolFamily::Tags => r"(?i)\b(?:tags?|tagged|label\w*|categor(?:y|ies|i[sz]e))\b",
            ToolFamily::Lists => {
                r"(?i)\b(?:lists?|projects?|folders?|workspaces?|sections?|lanes?|columns?)\b"
            }
            ToolFamily::Bulk => {
                r"(?i)\b(?:batch|multiple|several|everything|matching|organi[sz]e\w*|sections?|timeline|sort\w*|group\w*|clean\s?up|bulk)\b|\b(?:all|every|each|both)\b.{0,24}\b(?:tasks?|items?|entries|events?|things?|todos?)\b|\b(?:delete|clear|remove)\s+(?:all|everything)\b"
            }
            ToolFamily::Misc => {
                r"(?i)\b(?:duplicat\w*|cop(?:y|ies)|restore\w*|undo|links?|linked|attach\w*|stats?|statistics|how many|progress|summary|count\w*)\b"
            }
            ToolFamily::Watchlist => {
                r"(?i)\b(?:watchlist|watch(?:ed|ing)?|movies?|films?|tv|tv shows?|series|episodes?|seasons?|imdb|tmdb|netflix|trailer)\b"
            }
            ToolFamily::Habits => {
                r"(?i)\b(?:habits?|streaks?|routines?|check.?ins?|work(?:ed)?\s?out|workouts?|gym|meditat\w*|journal\w*|floss\w*|water|read(?:ing)?|slept|sleep|steps)\b"
            }
            ToolFamily::Notes => {
                r"(?i)\b(?:notes?|notebooks?|vaults?|backlinks?|wiki\w*|journal|memor(?:y|ies|i[sz]e)|remember|capture|jot)\b|\bwrite\s+(?:it|this|that)\s+down\b"
            }
        }
    }
}

fn family_patterns() -> &'static [(ToolFamily, Regex)] {
    static PATTERNS: OnceLock<Vec<(ToolFamily, Regex)>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        const FAMILIES: [ToolFamily; 9] = [
            ToolFamily::Scheduling,
            ToolFamily::Subtasks,
            ToolFamily::Tags,
            ToolFamily::Lists,
            ToolFamily::Bulk,
            ToolFamily::Misc,
            ToolFamily::Watchlist,
            ToolFamily::Habits,
            ToolFamily::Notes,
        ];
        FAMILIES
            .into_iter()
            .map(|family| {
                (
                    family,
                    Regex::new(family.pattern()).expect("valid tool-family regex"),
                )
            })
            .collect()
    })
}

/// The families a message plausibly needs.
fn tool_families(message: &str) -> Vec<ToolFamily> {
    family_patterns()
        .iter()
        .filter(|(_, pattern)| pattern.is_match(message))
        .map(|(family, _)| *family)
        .collect()
}

fn tool_name_of(tool: &Value) -> &str {
    tool.get("function")
        .and_then(|f| f.get("name"))
        .and_then(|n| n.as_str())
        .unwrap_or("")
}

/// Tools whose effect is destructive and must wait for an explicit user
/// confirmation in a later turn.
pub fn is_destructive_tool(name: &str) -> bool {
    matches!(
        name,
        "delete_task"
            | "batch_delete_tasks"
            | "delete_matching_tasks"
            | "delete_subtask"
            | "delete_list"
            | "remove_watchlist_item"
            | "delete_habit"
    )
}

/// True when the message asks to delete/remove something (not a question about
/// how deletion works).
pub fn is_delete_request(message: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(?:delete|deleting|remove|removing|trash|trashing|erase|wipe|clear\s+(?:all|the|my)|empty\s+(?:the\s+)?trash)\b",
        )
        .expect("valid delete request regex")
    });
    re.is_match(message) && !question_only_start().is_match(message.trim())
}

/// True when the user is confirming a pending action ("yes", "confirm",
/// "go ahead", "delete it", "do it").
pub fn is_delete_confirmation(message: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        // Confirmations must be short: a bare "yes/confirm/go ahead" plus at
        // most a pronoun target, or "delete/remove/trash it|them|all|that".
        // An unanchored "delete all" match made "delete all tasks in the
        // Reading list" look like a confirmation and skipped the safety guard.
        Regex::new(
            r"(?i)^\s*(?:(?:yes|yeah|yep|yup|y|sure|ok(?:ay)?|confirm(?:ed)?|go\s+ahead|do\s+it|please\s+do|i(?:'m|\s+am|\s*m)\s+sure)(?:[\s,!.]+(?:yes|yeah|yep|yup|y|sure|ok(?:ay)?|confirm(?:ed)?|go\s+ahead|do\s+it|please(?:\s+do)?|now|thanks|i(?:'m|\s+am|\s*m)\s+sure|(?:delete|remove|trash)\s+(?:it|them|all|that|these|those)|it|them|all|that|these|those))*[\s.!]*|(?:delete|remove|trash)\s+(?:it|them|all|that|these|those)(?:\s+(?:please|now|thanks))?[\s.!]*)\s*$",
        )
        .expect("valid delete confirmation regex")
    });
    re.is_match(message)
}

/// True when the current message is an initial delete request that has not
/// been confirmed yet. Used to block destructive tools server-side so a weak
/// model cannot delete on the first ask against the prompt's confirmation rule.
pub fn needs_delete_confirmation(message: &str) -> bool {
    is_delete_request(message) && !is_delete_confirmation(message)
}

/// True when the user is backing out of a delete/removal ("no", "cancel that",
/// "don't delete it", "never mind"). Destructive tools must stay blocked even
/// though the message does not itself look like a delete request.
pub fn is_delete_cancellation(message: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(
            r"(?i)^\s*(?:no|nope|nah|cancel(?:\s+that)?|stop|don'?t(?:\s+do\s+that)?|do\s+not(?:\s+do\s+that)?|never\s*mind|forget\s+it|leave\s+it)\b",
        )
        .expect("valid delete cancellation regex")
    });
    re.is_match(message)
}

/// Whether destructive tools should be refused for this turn: on an
/// unconfirmed request or on a cancellation/refusal of a pending action.
pub fn blocks_destructive_tools(message: &str) -> bool {
    needs_delete_confirmation(message) || is_delete_cancellation(message)
}

/// True when the message asks to add several watchlist items (a list, "and",
/// a comma or a number), so the single-add guard should let all of them pass.
pub fn allows_multiple_watchlist_adds(message: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(
            r"(?i)(?:,|;|:|\band\b|\b\d+\b|\b(?:two|three|four|five|six|seven|eight|nine|ten|several|multiple|these|those|movies|shows|films|series|titles|items)\b)",
        )
        .expect("valid multi-watchlist regex")
    });
    re.is_match(message)
}

/// Extract the task/subtask title from a simple imperative completion request
/// ("mark pick dates done", "complete the report"). Used only as a server-side
/// fallback after the hosted model refuses despite having complete_task, so a
/// weak model cannot leave "mark pick dates done" unanswered.
pub fn simple_completion_title(message: &str) -> Option<String> {
    let trimmed = message.trim();
    let patterns = [
        r"(?i)^(?:please\s+)?(?:mark|set|check(?:\s+off)?)\s+(?:the\s+)?(?:sub-?task\s+|task\s+)?(.+?)\s+(?:as\s+)?(?:done|complete|completed|finished|dun)[.!]*$",
        r"(?i)^(?:please\s+)?(?:complete|finish)\s+(?:the\s+)?(?:sub-?task\s+|task\s+)?(.+?)[.!]*$",
        r"(?i)^(?:i\s+)?(?:already|alredy|just)?\s*(?:took|did|finished|completed|ate|drank)?\s*(?:my\s+|the\s+)?(.+?)(?:,|\s+)(?:and\s+)?(?:mark|set|check)\s+it\s+(?:as\s+)?(?:done|dun|complete|completed|finished)[.!]*$",
    ];
    for pattern in patterns {
        let re = Regex::new(pattern).ok()?;
        if let Some(caps) = re.captures(trimmed) {
            let title = caps
                .get(1)?
                .as_str()
                .trim()
                .trim_matches('"')
                .trim_end_matches([',', ';', ':', '.'])
                .trim();
            if !title.is_empty() && title.chars().count() <= 200 {
                return Some(title.to_string());
            }
        }
    }
    None
}

/// Extract `(task title, tag name)` from a simple imperative tag request so the
/// runner can still add a tag when the hosted model stops after list_tags.
pub fn simple_tag_request(message: &str) -> Option<(String, String)> {
    let trimmed = message.trim();
    let patterns = [
        r"(?i)^(?:please\s+)?(?:put|move)\s+(.+?)\s+in(?:to)?\s+(?:the\s+)?(?:.+?)\s+list\s+and\s+(?:tag|label)\s+(?:it|the\s+task|this|that)?\s*(?:with|as)?\s+([a-z0-9][\w -]{0,40})$",
        r"(?i)^(?:please\s+)?(?:tag|label)\s+(.+?)\s+(?:as|with)\s+([a-z0-9][\w -]{0,40})$",
        r"(?i)^(?:please\s+)?add\s+(?:the\s+)?tag\s+([a-z0-9][\w -]{0,40})\s+to\s+(.+?)[.!]*$",
    ];
    for (idx, pattern) in patterns.iter().enumerate() {
        let re = Regex::new(pattern).ok()?;
        if let Some(caps) = re.captures(trimmed) {
            let (task_raw, tag_idx) = if idx == 2 { (2, 1) } else { (1, 2) };
            let task = caps.get(task_raw)?.as_str().trim().trim_matches('"').trim();
            let tag = caps.get(tag_idx)?.as_str().trim().trim_matches('"').trim();
            if !task.is_empty() && !tag.is_empty() {
                return Some((task.to_string(), tag.to_string()));
            }
        }
    }
    None
}

/// True when a message asks to move a scoped set of tasks (all/not-done tasks
/// in a list, a date range, a keyword sweep, "all of them") rather than one
/// named task. Such turns must not offer the single-task `reschedule_task`:
/// weaker models keep picking it and moving one task, then repeating it when
/// the user says "all of them".
pub fn wants_bulk_reschedule(message: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(
            r"(?i)(?:\b(?:all\s+(?:of\s+)?(?:them|everything)|everything|all\s+(?:tasks?|items?|todos?|entries|things?))\b|\b(?:all|every|each|both)\b.{0,30}\b(?:tasks?|items?|todos?|entries|things?|them)\b|\b(?:not\s+done|undone|unfinished|open|remaining|incomplete|pending)\s+(?:tasks?|items?|todos?)\b|\b(?:move|moved|moving|reschedule|rescheduling|shift|push|snooze|bump)\b.{0,100}\b(?:tasks|items|todos|entries)\b)",
        )
        .expect("valid bulk-reschedule regex")
    });
    re.is_match(message)
}

/// Tool definitions for one turn: the stock task tools plus the families the
/// message points at, keeping every tool with no known family (EE modules, new
/// tools) so nothing becomes unreachable.
///
/// The caller must fall back to [`tools_for_user`] when the turn gets nudged
/// after a refusal, otherwise a message whose intent was not recognised would
/// stay locked out of its family for the whole turn.
pub fn tools_for_message(premium: bool, message: &str) -> Vec<Value> {
    let all = tools_for_user(premium);
    // "yes delete it" / "remove it please" are confirmations of whatever the
    // previous turn proposed: the family keyword (list, habit, watchlist) is
    // absent, so send the full set or delete_list/delete_habit are unreachable
    // and the model picks delete_task instead.
    if is_delete_confirmation(message) {
        return all;
    }
    let wanted = tool_families(message);
    let bulk_reschedule = wants_bulk_reschedule(message);
    // No recognised family: send the stock set. It covers the plain task
    // reads/writes, and a miss is repaired by the nudge path, which resends the
    // full set.
    all.into_iter()
        .filter(|tool| {
            let name = tool_name_of(tool);
            if bulk_reschedule && name == "reschedule_task" {
                return false;
            }
            if bulk_reschedule && name == "reschedule_matching_tasks" {
                return true;
            }
            if STOCK_TOOLS.contains(&name) {
                return true;
            }
            match ToolFamily::of(name) {
                None => true,
                Some(family) => wanted.contains(&family),
            }
        })
        .collect()
}

/// Premium-check provider installed by the private build. The community build
/// registers none, so every user is treated as eligible for the full core set.
pub trait AiPremiumCheck: Send + Sync {
    fn is_premium<'a>(
        &'a self,
        pool: &'a PgPool,
        user_id: Uuid,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>>;
}

static AI_PREMIUM_CHECK: OnceLock<Box<dyn AiPremiumCheck>> = OnceLock::new();

/// Install the Premium-check provider (called once by the private build).
pub fn register_premium_check(check: Box<dyn AiPremiumCheck>) {
    let _ = AI_PREMIUM_CHECK.set(check);
}

/// Whether the caller's subscription grants Premium (active plan or 14-day
/// trial). The private build installs the subscription-backed check; the
/// community build has none, so the full core tool set is available.
pub async fn is_premium_for(pool: &PgPool, user_id: Uuid) -> bool {
    match AI_PREMIUM_CHECK.get() {
        Some(check) => check.is_premium(pool, user_id).await,
        None => true,
    }
}

fn refusal_patterns() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r"(?i)(?:don't have the necessary tools|don't have (?:access|any tools|a tool|the tools|tools to|tools for)|don't have the (?:necessary |required |needed |proper |sufficient )?(?:access|tools?|permissions?|ability|capability)|i (?:do not|don'?t) have (?:the )?(?:access|tools?|permissions?|ability|capability)|(?:can'?t|cannot|not able to|unable to) (?:post|send|share|message|dm|invite|comment|react|stand ?up)|cannot assist|can't assist|as an ai|not able to|was(?:n'?t| not) able to|unable to (?:do|help|assist|complete|perform|process|find|locate|update|delete|remove|create|add|change|schedule|access)|(?:could not|couldn'?t) (?:do|help|complete|perform|process|find|locate|update|delete|remove|create|add|change|schedule|access)|failed to (?:do|complete|perform|process|find|locate|update|delete|remove|create|add|change|schedule|access)|i'?m (?:just |merely )?an ai|i (?:am |'m )?not (?:able|capable|equipped|designed)|i cannot (?:call|execute|use|access) tools|no (?:tools?|functions?) (?:available|defined|provided))",
        )
        .expect("valid refusal regex")
    })
}

fn hallucinated_action_patterns() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r"(?i)(?:(?:i'?ve |i have |i just )?(?:created|deleted|removed|scheduled|completed|added|marked|updated|changed|moved|rescheduled|renamed|cancell?ed|assigned|tagged|untagged|linked|unlinked|duplicated|split|merged|archived|restored|paused|resumed|started|stopped|paid|fixed|cleared|set)\b|(?:let me|i will|going to|i'?ll|i'?m going to)\s+(?:(?:try|attempt|start|begin|go ahead and|now)\s+)?(?:creat(?:e|es|ed|ing)|delet(?:e|es|ed|ing)|remov(?:e|es|ed|ing)|schedul(?:e|es|ed|ing)|complet(?:e|es|ed|ing)|updat(?:e|es|ed|ing)|chang(?:e|es|ed|ing)|reschedul(?:e|es|ed|ing)|cancell?(?:s|ed|ing)?|add(?:s|ed|ing)?|mark(?:s|ed|ing)?|mov(?:e|es|ed|ing))\b)",
        )
        .expect("valid hallucination regex")
    })
}

fn action_keywords() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r"(?i)\b(?:delet\w*|remov\w*|creat\w*|schedul\w*|updat\w*|complet\w*|reschedul\w*|renam\w*|remind\w*|notif\w*|duplicat\w*|cancell?\w*|chang\w*|mark\w*|finish\w*|find|search\w*|mov\w*|add|ad|split|merge|post|send|share|dm|message|standup|stand|digest|slack|github|pull request|pr|issue|review|invite|react|comment|triage|repository|repo|channel|tag\w*|label\w*|categor\w*|put)\b",
        )
        .expect("valid action regex")
    })
}

/// The user stating their own plan with a day or time ("I have a dentist
/// appointment tomorrow at 9am", "lunch with Sam on Friday at 1"). This is an
/// implicit add, not a question.
fn stated_plan_pattern() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r"(?i)\b(?:(?:i (?:have|'?ve got|got|need|booked|am having|'?m having)|there(?:'s| is))|(?:lunch|dinner|breakfast|meeting|call|appointment|coffee|drinks|flight|trip|class|exam|interview))\b.{0,60}\b(?:today|tonight|tomorrow|(?:next |this )?(?:mon|tues|wednes|thurs|fri|satur|sun)day|at \d{1,2}(?::\d{2})?\s*(?:am|pm)?|\d{1,2}(?::\d{2})?\s*(?:am|pm))\b",
        )
        .expect("valid stated plan regex")
    })
}

/// The reply asserts a task already exists. Fine only when a tool result backs
/// it up, which `needs_tool_retry` cannot see, so it is used only together with
/// `stated_plan_pattern` and no tool round.
fn claims_existing_schedule() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r"(?i)(you (?:already )?have|you'?ve got|you already scheduled|it'?s already|already (?:scheduled|on your|in your)|is scheduled for|(?:task|appointment|event) (?:is|was) already)",
        )
        .expect("valid existing schedule regex")
    })
}

/// Verbs that ask for a persisted change. Read-only requests ("what do I have
/// tomorrow", "find my task") intentionally do not match, so a legitimate
/// search summary can never be replaced by the honest-failure fallback.
fn mutation_intent_patterns() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r"(?i)\b(?:delet(?:e|es|ed|ing)|remov(?:e|es|ed|ing)|creat(?:e|es|ed|ing)|schedul(?:e|es|ed|ing)|updat(?:e|es|ed|ing)|edit(?:s|ed|ing)?|complet(?:e|es|ed|ing)|reschedul(?:e|es|ed|ing)|renam(?:e|es|ed|ing)|duplicat(?:e|es|ed|ing)|cancel(?:s|led|ing)?|chang(?:e|es|ed|ing)|mark(?:s|ed|ing)?|finish(?:es|ed|ing)?|mov(?:e|es|ed|ing)|add(?:s|ed|ing)?|split(?:s|ting)?|merg(?:e|es|ed|ing)|post(?:s|ed|ing)?|send(?:s|ing)?|sent|shar(?:e|es|ed|ing)|dm|dms|messag(?:e|es|ed|ing)|invit(?:e|es|ed|ing)|react(?:s|ed|ing)?|comment(?:s|ed|ing)?|triag(?:e|es|ed|ing)|archiv(?:e|es|ed|ing)|restor(?:e|es|ed|ing)|pay(?:s|ed|ing)?|record(?:s|ed|ing)?|payment(?:s)?|tag(?:s|ged|ging)?|label(?:s|led|ling)?|categor(?:y|ies|ize|ized|ising|izing)?|put)\b",
        )
        .expect("valid mutation-intent regex")
    })
}

fn confirmation_question_patterns() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r"(?i)(?:should i|shall i|want me to|would you like(?: me)? to|like me to|do you want me to|confirm|proceed|go ahead)",
        )
        .expect("valid confirmation regex")
    })
}

fn question_only_start() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r"(?i)^(?:what|who|when|where|why|how|is|are|can|could|would|will|do|does|did)\b",
        )
        .expect("valid question regex")
    })
}

fn money_intent_pattern() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r"(?i)(?:\b(?:income|salary|wage|payday|paycheck|earn|expense|spend|bill|debt|loan|mortgage|rent|credit|payment|overdue|overdraft|savings|afford|budget|tax|euros?|dollars?|pounds?|eur|usd)\b)|(?:€|\$|£)\s?\d|\d[\d.,]*\s?(?:€|\$|£|eur|usd)\b",
        )
        .expect("valid money regex")
    })
}

/// True when the message mentions money (income, bills, debts, amounts,
/// currency) that should route to the finance tools rather than tasks.
pub fn money_intent(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    money_intent_pattern().is_match(text)
}

/// Enterprise finance tool names. The private build appends these definitions;
/// the community core ships none, so the money-routing safety net never fires
/// here (mirrors the Python `finance_tool_names()` returning an empty set).
pub fn finance_tool_names() -> Vec<String> {
    match ee_agent_tools() {
        Some(tools) => tools.finance_names(),
        None => Vec::new(),
    }
}

/// True when the model's text is a tool refusal (mirrors the Python
/// `_TOOL_REFUSAL_PATTERNS.search`).
pub fn is_tool_refusal(content: &str) -> bool {
    refusal_patterns().is_match(content)
}

/// True when the reply claims a capability the app actually has ("I don't have
/// the ability to mark tasks as done"). Kept separate from the broader refusal
/// patterns so a useful "I could not find that task" still reaches the user.
pub fn denies_capability(content: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r"(?i)(?:i (?:currently )?(?:do not|don't) have (?:the )?(?:ability|capability|permission|access|tools?|necessary tools|required tools|needed tools)|i(?:'m| am) not (?:able|capable|equipped|designed) to|i (?:cannot|can't) (?:do that|help with that|mark|update|change|move|delete|complete|create|add|schedule))",
        )
        .expect("valid capability denial regex")
    })
    .is_match(content)
}

/// True when the model narrated an action it never actually took (mirrors the
/// Python `_HALLUCINATED_ACTION_PATTERNS.search`).
pub fn has_hallucinated_action(content: &str) -> bool {
    hallucinated_action_patterns().is_match(content)
}

/// True when the user actually asked for a persisted change. Used to scope the
/// honest-failure fallback so read-only questions are never rewritten.
pub fn has_mutation_intent(user_message: &str) -> bool {
    let lower = user_message.trim().to_lowercase();
    if ["is ", "are ", "was ", "were "]
        .iter()
        .any(|p| lower.starts_with(p))
    {
        return false;
    }
    mutation_intent_patterns().is_match(user_message)
}

/// True when the reply asks the user to confirm/proceed instead of claiming the
/// change already happened. A question such as "Should I delete it?" is not a
/// hallucinated action.
pub fn is_confirmation_question(content: &str) -> bool {
    let lower = content.to_lowercase();
    const TRAILING_CONFIRMATIONS: [&str; 8] = [
        "once you confirm",
        "if you confirm",
        "when you confirm",
        "after you confirm",
        "waiting for confirmation",
        "awaiting confirmation",
        "confirm to proceed",
        "pending confirmation",
    ];
    if TRAILING_CONFIRMATIONS
        .iter()
        .any(|phrase| lower.contains(phrase))
    {
        return true;
    }
    content.contains('?') && confirmation_question_patterns().is_match(content)
}

/// True when the model's text reply is a refusal or a hallucinated completion
/// for an action-y user request, so the caller should retry on the paid floor
/// model. False for clean Q&A where a tool-free answer is fine.
pub fn needs_tool_retry(content: &str, user_message: &str) -> bool {
    if content.is_empty() {
        return true;
    }
    // A confirmation question ("Should I delete it?") is the desired reply on
    // an unconfirmed destructive request; nudging would force an immediate
    // delete instead of waiting for the user's yes.
    if needs_delete_confirmation(user_message) && is_confirmation_question(content) {
        return false;
    }
    if refusal_patterns().is_match(content) {
        return true;
    }
    if hallucinated_action_patterns().is_match(content) {
        return true;
    }
    if money_intent(user_message) && !question_only_start().is_match(user_message) {
        return true;
    }
    if question_only_start().is_match(user_message) && !user_message.contains('$') {
        return false;
    }
    // "I have a dentist appointment tomorrow at 9am" is a request to add it.
    // Answering "you already have it" without a tool round is the stale-memory
    // failure the user reported, where the reply described a task that was not
    // on the timeline at all. Questions are handled above, so a genuine "what
    // do I have tomorrow" answer is never retried.
    if stated_plan_pattern().is_match(user_message) && claims_existing_schedule().is_match(content)
    {
        return true;
    }
    action_keywords().is_match(user_message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_definitions_are_well_formed() {
        let defs = tool_definitions();
        assert_eq!(defs.len(), 50);
        for def in defs {
            let name = def
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(|n| n.as_str());
            assert!(name.is_some(), "every tool needs a function name");
        }
    }

    #[test]
    fn core_tools_exclude_enterprise_names() {
        let names: Vec<&str> = tool_definitions()
            .iter()
            .filter_map(|t| {
                t.get("function")
                    .and_then(|f| f.get("name"))
                    .and_then(|n| n.as_str())
            })
            .collect();
        assert!(names.contains(&"search_tasks"));
        assert!(names.contains(&"list_habits"));
        assert!(names.contains(&"search_titles"));
        assert!(!names.contains(&"add_financial_item"));
        assert!(!names.contains(&"send_slack_message"));
    }

    #[test]
    fn tools_for_user_returns_all_for_premium() {
        // The Vault tools are appended for every build; no EE provider is
        // installed in the core test build, so both tiers get the same set.
        let full = tool_definitions().len() + crate::vault::tool_definitions().len();
        assert_eq!(tools_for_user(true).len(), full);
        assert_eq!(tools_for_user(false).len(), full);
    }

    fn names_of(tools: &[Value]) -> Vec<&str> {
        tools.iter().map(|t| tool_name_of(t)).collect()
    }

    #[test]
    fn tools_for_message_without_a_family_is_the_stock_set() {
        // "mark the report done" names no family: the stock task tools must
        // still be there, and the families it cannot need must not be.
        let tools = tools_for_message(true, "mark the report done");
        let names = names_of(&tools);
        for stock in STOCK_TOOLS {
            assert!(names.contains(stock), "missing stock tool {stock}");
        }
        assert!(names.contains(&"complete_task"));
        assert!(!names.contains(&"add_watchlist_item"));
        assert!(!names.contains(&"create_habit"));
        assert!(!names.contains(&"create_subtask"));
        assert!(!names.contains(&"add_event"));
        // The Vault tools are a family, so a task-only message drops them.
        assert!(!names.iter().any(|n| n.starts_with("vault_")));
    }

    #[test]
    fn tools_for_message_selects_the_family_it_hears() {
        let watchlist_tools =
            tools_for_message(true, "mark severance as watched, that show was great");
        let watchlist = names_of(&watchlist_tools);
        assert!(watchlist.contains(&"list_watchlist"));
        assert!(watchlist.contains(&"update_watchlist_item"));
        assert!(!watchlist.contains(&"create_habit"));

        let habit_tools = tools_for_message(true, "did my workout");
        let habits = names_of(&habit_tools);
        assert!(habits.contains(&"toggle_habit_log"));
        assert!(!habits.contains(&"search_titles"));

        let subtask_tools = tools_for_message(true, "break this down into smaller steps");
        let subtasks = names_of(&subtask_tools);
        assert!(subtasks.contains(&"suggest_subtasks"));
        assert!(subtasks.contains(&"convert_description_to_subtasks"));

        let tag_tools = tools_for_message(true, "tag the budget task as urgent");
        let tags = names_of(&tag_tools);
        assert!(tags.contains(&"add_tag_to_task"));
        assert!(tags.contains(&"list_tags"));

        let note_tools = tools_for_message(true, "remember that the plumber comes Tuesday");
        let notes = names_of(&note_tools);
        assert!(notes.iter().any(|n| n.starts_with("vault_")));
    }

    #[test]
    fn bulk_reschedule_hides_the_single_task_tool() {
        for message in [
            "in the wishlist list, move the not done tasks to the 10th of october 2027.",
            "all of them",
            "push all open tasks in Work to Friday",
            "move the tasks due today to tomorrow",
        ] {
            assert!(wants_bulk_reschedule(message), "should be bulk: {message}");
            let tools = tools_for_message(true, message);
            let names = names_of(&tools);
            assert!(
                names.contains(&"reschedule_matching_tasks"),
                "bulk tool missing for {message}"
            );
            assert!(
                !names.contains(&"reschedule_task"),
                "single-task tool leaked into bulk turn: {message}"
            );
        }
        for message in [
            "move the dentist to friday",
            "push pay rent to the 5th",
            "reschedule AliExpress cart to 2027-10-10",
        ] {
            assert!(
                !wants_bulk_reschedule(message),
                "should stay single: {message}"
            );
            let tools = tools_for_message(true, message);
            let names = names_of(&tools);
            assert!(
                names.contains(&"reschedule_task"),
                "single tool missing for {message}"
            );
        }
    }

    #[test]
    fn delete_requests_are_blocked_until_confirmed() {
        assert!(needs_delete_confirmation("delete the task Delete target"));
        assert!(needs_delete_confirmation(
            "remove The Matrix from my watchlist"
        ));
        assert!(needs_delete_confirmation(
            "delete all tasks in the Reading list"
        ));
        assert!(needs_delete_confirmation(
            "remove The Matrix from my watchlist"
        ));
        assert!(!needs_delete_confirmation("yes delete it"));
        assert!(!needs_delete_confirmation("yes im sure delete it"));
        assert!(!needs_delete_confirmation("confirm, go ahead"));
        assert!(!needs_delete_confirmation("delete them"));
        assert!(!needs_delete_confirmation("remove it please"));
        assert!(!is_delete_confirmation("ok delete all tasks in reading"));
        assert!(is_delete_cancellation("no cancel that"));
        assert!(is_delete_cancellation("never mind"));
        assert!(is_delete_cancellation("don't delete it"));
        assert!(blocks_destructive_tools("no cancel that"));
        assert!(blocks_destructive_tools("delete all tasks in Reading"));
        assert!(!blocks_destructive_tools("yes delete it"));
        assert!(!is_delete_cancellation("create a task"));
        assert!(!needs_delete_confirmation(
            "what happens when I delete a task?"
        ));
        // A confirmation question after the blocked delete must not be nudged
        // into deleting immediately.
        assert!(!needs_tool_retry(
            "Should I delete Delete target?",
            "delete the task Delete target"
        ));
        assert!(is_destructive_tool("delete_task"));
        assert!(is_destructive_tool("remove_watchlist_item"));
        assert!(!is_destructive_tool("complete_task"));
        assert!(denies_capability(
            "I'm sorry, but I currently don't have the tools needed to assist with that."
        ));
        assert_eq!(
            simple_completion_title("mark pick dates done").as_deref(),
            Some("pick dates")
        );
        assert_eq!(
            simple_completion_title("complete the report").as_deref(),
            Some("report")
        );
        assert_eq!(
            simple_completion_title("mark buy milk as done").as_deref(),
            Some("buy milk")
        );
        assert_eq!(
            simple_completion_title("i alredy took my vitamns, mark it dun").as_deref(),
            Some("vitamns")
        );
        assert_eq!(
            simple_tag_request("put Rename me in the Work list and tag it groceries"),
            Some(("Rename me".to_string(), "groceries".to_string()))
        );
        assert_eq!(
            simple_tag_request("tag Buy milk as urgent"),
            Some(("Buy milk".to_string(), "urgent".to_string()))
        );
        assert!(simple_completion_title("what is due this week?").is_none());
        assert!(allows_multiple_watchlist_adds(
            "add Inception and Dune to my watchlist"
        ));
        assert!(!allows_multiple_watchlist_adds(
            "add the matrix to my watchlist"
        ));
    }

    #[test]
    fn tools_for_message_keeps_unknown_tools_and_stays_cheaper() {
        // A tool with no known family is never filtered out, so a future tool
        // (or an EE module) cannot silently become unreachable.
        let tools = tools_for_message(true, "mark the report done");
        let unknown: Vec<&str> = names_of(&tools)
            .into_iter()
            .filter(|n| !STOCK_TOOLS.contains(n) && ToolFamily::of(n).is_none())
            .collect();
        // Confirmations of a previous delete/remove get the full tool set so
        // the model can see delete_list, delete_habit and remove_watchlist_item.
        let confirm_tools = tools_for_message(true, "yes delete it");
        let confirm = names_of(&confirm_tools);
        assert!(confirm.contains(&"delete_list"));
        assert!(confirm.contains(&"delete_habit"));
        assert!(confirm.contains(&"remove_watchlist_item"));
        let all_unknown = names_of(&tools_for_user(true))
            .into_iter()
            .filter(|n| !STOCK_TOOLS.contains(n) && ToolFamily::of(n).is_none())
            .count();
        assert_eq!(unknown.len(), all_unknown);

        // The whole point: a plain task turn must carry far less JSON than the
        // full set.
        let trimmed: usize = tools.iter().map(|t| t.to_string().len()).sum();
        let full: usize = tools_for_user(true)
            .iter()
            .map(|t| t.to_string().len())
            .sum();
        assert!(
            trimmed * 2 < full,
            "expected a large trim, got {trimmed} vs {full}"
        );
    }

    #[test]
    fn community_has_no_ee_tools_or_free_names() {
        // No EE provider is registered in the core build.
        assert!(ee_tool_names().is_empty());
        assert!(ee_free_names().is_empty());
    }

    #[tokio::test]
    async fn premium_check_defaults_to_true_without_a_provider() {
        // No provider registered: every user is eligible for the full set. A
        // lazy pool is enough because the default path never touches the DB.
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://prysm:prysm@localhost:5432/prysm")
            .expect("lazy pool");
        assert!(is_premium_for(&pool, uuid::Uuid::nil()).await);
    }

    #[test]
    fn money_intent_detects_amounts_and_keywords() {
        assert!(money_intent("I pay 40 euros a month"));
        assert!(money_intent("my rent is due"));
        assert!(money_intent("I spent $250"));
        assert!(!money_intent("what is the weather"));
        assert!(!money_intent(""));
    }

    #[test]
    fn capability_denials_are_detected_but_misses_are_not() {
        assert!(denies_capability(
            "I'm sorry, but I currently don't have the ability to mark tasks as done."
        ));
        assert!(denies_capability(
            "I can't update tasks on your behalf right now."
        ));
        assert!(!denies_capability("I could not find a task called rent."));
        assert!(!denies_capability("I've marked it done."));
    }

    #[test]
    fn needs_tool_retry_flags_refusals_and_actions() {
        assert!(needs_tool_retry("", "create a task"));
        assert!(needs_tool_retry(
            "I don't have access to that",
            "create a task"
        ));
        assert!(needs_tool_retry("I've created the task", "create a task"));
        assert!(!needs_tool_retry(
            "It is sunny today",
            "what is the weather"
        ));
    }

    #[test]
    fn stated_plan_answered_with_an_existing_task_forces_a_retry() {
        // The reported failure: "I have a dentist appointment tomorrow at 9am"
        // answered with "you already have ... tomorrow at 9:00AM" while no such
        // task existed on that day. Without a tool round the reply is a guess
        // from memory, so it must be retried with the tools available.
        assert!(needs_tool_retry(
            "I see that you already have a dentist appointment scheduled for tomorrow at 9:00AM.",
            "I have a dentist appointment tomorrow at 9am."
        ));
        assert!(needs_tool_retry(
            "It's already on your calendar for Friday at 1pm.",
            "lunch with Sam on friday at 1pm"
        ));
        // Genuine questions and unrelated statements must never be retried.
        assert!(!needs_tool_retry(
            "You have 3 tasks due today.",
            "what do i have today"
        ));
        assert!(!needs_tool_retry(
            "Noted, I will keep that in mind.",
            "I have been tired lately"
        ));
    }

    #[test]
    fn mutation_intent_separates_writes_from_reads() {
        for message in [
            "delete Buy milk",
            "removing the old task",
            "create a task for tomorrow",
            "schedule the meeting",
            "update the due date",
            "edit my notes",
            "mark it done",
            "complete the report",
            "reschedule it to Friday",
            "rename the list",
            "duplicate this task",
            "cancel the recurring task",
            "change the priority",
            "move it to backlog",
            "add a tag",
            "split the task",
            "merge these two",
            "send it to Slack",
            "share this task",
            "invite a member",
            "comment on the issue",
            "triage my inbox",
            "archive the old ones",
            "restore the deleted task",
            "record a payment",
        ] {
            assert!(
                has_mutation_intent(message),
                "expected mutation intent: {message}"
            );
        }
        for message in [
            "what do I have tomorrow?",
            "which tasks are due today",
            "find my dentist appointment",
            "search for Buy milk",
            "show me my week",
            "how many tasks are done",
            "who is assigned to this",
            "is the report finished",
            "",
        ] {
            assert!(
                !has_mutation_intent(message),
                "unexpected mutation intent: {message}"
            );
        }
    }

    #[test]
    fn confirmation_questions_are_not_claims() {
        for content in [
            "Should I delete it?",
            "Shall I mark it done?",
            "Do you want me to remove the tag?",
            "Would you like me to reschedule it?",
            "I will delete it once you confirm.",
            "Proceed?",
        ] {
            assert!(
                is_confirmation_question(content),
                "expected confirmation: {content}"
            );
        }
        for content in [
            "I've deleted it.",
            "The task is done.",
            "Should I delete it",
            "I found 2 tasks.",
        ] {
            assert!(
                !is_confirmation_question(content),
                "unexpected confirmation: {content}"
            );
        }
    }

    /// Battery of real, messy user phrasings: when the model answers with plain
    /// text (or a refusal) instead of calling a tool, the retry safety net must
    /// fire so the request is re-driven with the toolset.
    #[test]
    fn needs_tool_retry_covers_misspelled_and_abbreviated_requests() {
        let action_phrases = [
            "add taks buy milk tomorow",
            "mark the report done",
            "remind me pay rent on the 1st",
            "delete all the work taks",
            "mark severance watched",
            "move it to friday",
            "create a doc ap next tuesday",
            "update my wrk schedule",
            "schedule my workout every monday",
        ];
        for phrase in action_phrases {
            assert!(
                needs_tool_retry("Sure, here is some text instead.", phrase),
                "expected a tool retry for: {phrase}"
            );
        }

        let qa_phrases = [
            "what is the weather today",
            "who won the game last night",
            "explain how recurrence works",
        ];
        for phrase in qa_phrases {
            assert!(
                !needs_tool_retry("Here is a plain answer.", phrase),
                "expected no tool retry for: {phrase}"
            );
        }
    }

    #[test]
    fn refusal_detection_handles_casual_and_typoed_output() {
        assert!(is_tool_refusal("I don't have the tools for that"));
        assert!(is_tool_refusal("I cannot assist with that"));
        assert!(is_tool_refusal("I'm not able to do that"));
        assert!(!is_tool_refusal("Added Buy milk for tomorrow."));
    }

    #[test]
    fn hallucinated_action_is_flagged() {
        assert!(has_hallucinated_action("I've created the task for you."));
        assert!(has_hallucinated_action("Done! I scheduled it."));
        // Past-tense claims that are not in the create/delete family used to slip
        // through, so a model could say it moved a task without calling a tool.
        assert!(has_hallucinated_action(
            "I've moved the rent payment to December 5th."
        ));
        assert!(has_hallucinated_action("Updated the due date to Friday."));
        assert!(has_hallucinated_action("I have renamed the list."));
    }

    #[test]
    fn mutation_resource_covers_writes_only() {
        assert_eq!(mutation_resource("create_task"), Some("tasks"));
        assert_eq!(mutation_resource("add_event"), Some("tasks"));
        assert_eq!(mutation_resource("delete_task"), Some("tasks"));
        assert_eq!(mutation_resource("create_habit"), Some("habits"));
        assert_eq!(mutation_resource("add_watchlist_item"), Some("watchlist"));
        assert_eq!(mutation_resource("create_list"), Some("lists"));
        // Read-only tools must never publish a change signal.
        assert_eq!(mutation_resource("search_tasks"), None);
        assert_eq!(mutation_resource("list_tags"), None);
        assert_eq!(mutation_resource("get_task_details"), None);
        assert_eq!(mutation_resource("unknown_tool"), None);
    }

    #[test]
    fn money_intent_edge_cases() {
        for text in [
            "I get paid 3200 EUR on the 1st",
            "my salary arrives friday",
            "rent is overdue",
            "credit card debt",
            "coffee cost me €3.50",
            "£40 for the train",
            "250 usd invoice",
            "I need to budget for taxes",
            "loan payment",
            "savings goal",
        ] {
            assert!(money_intent(text), "expected money intent: {text}");
        }
        for text in [
            "",
            " ",
            "what is the weather",
            "call mum tomorrow",
            "review the design doc",
            "the number 42",
            "Eurovision is on saturday",
        ] {
            assert!(!money_intent(text), "expected no money intent: {text}");
        }
    }

    #[test]
    fn needs_tool_retry_ambiguous_and_hostile_inputs() {
        let retry = [
            "",
            "I don't have the necessary tools",
            "I cannot assist with that",
            "As an AI, I can't do that",
            "I've created and scheduled it",
            "I will delete the old tasks",
            "Found 3 matching tasks",
            "Sure! Let me update that for you",
            "I wasn't able to find it",
            "Failed to complete the operation",
            "No tools are available",
        ];
        for content in retry {
            assert!(
                needs_tool_retry(content, "create a task for tomorrow"),
                "expected retry for model output: {content}"
            );
        }

        let no_retry = [
            ("It is 18 degrees and sunny.", "what is the weather"),
            (
                "Recurrence repeats a task on a schedule.",
                "explain how recurrence works",
            ),
            ("A task is a unit of work.", "what is a task"),
            ("Yes, that is possible.", "can I share a list"),
            ("Use the plus button.", "how do I add a task"),
        ];
        for (content, message) in no_retry {
            assert!(
                !needs_tool_retry(content, message),
                "expected no retry for {content:?} / {message:?}"
            );
        }

        let typo_actions = [
            "creat taks buy milk",
            "delet all done taks",
            "reschedul meeting to friday",
            "ad tag urgent",
            "complet the report",
            "schedul dentist next week",
            "updat due date",
            "remov duplicate",
            "find my notes",
            "mark as done",
        ];
        for message in typo_actions {
            assert!(
                needs_tool_retry("Here is a plain answer.", message),
                "expected retry for request: {message}"
            );
        }
    }

    #[test]
    fn refusal_and_hallucination_never_fire_on_clean_results() {
        let refusals = [
            "I don't have access",
            "I cannot assist",
            "I'm not able to do that",
            "I was not able to find it",
            "Unable to create the task",
            "Failed to update the task",
            "I cannot call tools",
            "No functions available",
            "I'm just an AI",
            "I do not have the ability",
        ];
        for text in refusals {
            assert!(is_tool_refusal(text), "expected refusal: {text}");
            assert!(needs_tool_retry(text, "do something"));
        }

        let clean = [
            "Added Buy milk for tomorrow.",
            "Done. The task is now in progress.",
            "I found your task and moved it to Friday.",
            "Here is a summary of your week.",
            "Your task was created successfully.",
        ];
        for text in clean {
            assert!(!is_tool_refusal(text), "unexpected refusal: {text}");
        }

        for text in [
            "I found 3 tasks",
            "I located 1 matching task.",
            "I noticed 2 tasks due today.",
        ] {
            assert!(
                !has_hallucinated_action(text),
                "read-only summary treated as a hallucinated action: {text}"
            );
        }

        for text in [
            "I've created the task",
            "I deleted the old one",
            "I scheduled it for Friday",
            "I've marked it complete",
            "I will create that now",
            "Let me update the due date",
            "I'm going to reschedule it",
            "I've added the tag",
            "I will move it to backlog",
        ] {
            assert!(
                has_hallucinated_action(text),
                "expected hallucination: {text}"
            );
        }

        for text in [
            "Here is how you can create a task",
            "The task list is empty",
            "You can schedule it yourself",
            "This task is due Friday",
            "Your notes are below",
        ] {
            assert!(
                !has_hallucinated_action(text),
                "unexpected hallucination: {text}"
            );
        }
    }

    #[test]
    fn tool_registry_has_no_duplicate_names_and_stays_bounded() {
        let functions: Vec<&Value> = tool_definitions()
            .iter()
            .filter_map(|t| t.get("function"))
            .collect();
        assert_eq!(functions.len(), tool_definitions().len());
        let names: Vec<&str> = functions
            .iter()
            .filter_map(|f| f.get("name").and_then(Value::as_str))
            .collect();
        assert_eq!(names.len(), functions.len());
        assert!(!names.is_empty());
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len(), "duplicate tool names");
        assert!(names.iter().all(|n| !n.trim().is_empty()));
        assert!(names.len() <= 64, "toolset unexpectedly large");
        for function in functions {
            assert!(function
                .get("description")
                .and_then(Value::as_str)
                .is_some());
            assert!(function.get("parameters").is_some());
        }
    }

    #[test]
    fn mutation_resource_never_flags_reads_or_unknown_names() {
        for name in [
            "search_tasks",
            "list_tags",
            "get_task_details",
            "get_subtasks",
            "list_tasks_by_date_range",
            "check_calendar",
            "suggest_best_time",
            "list_habits",
            "get_habit_logs",
            "list_watchlist",
            "search_titles",
            "list_memories",
            "",
            " ",
            "CREATE_TASK",
            "create-task",
            "delete_everything",
        ] {
            assert_eq!(
                mutation_resource(name),
                None,
                "unexpected resource for {name}"
            );
        }
        let writes = [
            ("create_task", "tasks"),
            ("update_task", "tasks"),
            ("delete_task", "tasks"),
            ("complete_task", "tasks"),
            ("rename_task", "tasks"),
            ("duplicate_task", "tasks"),
            ("add_tag_to_task", "tasks"),
            ("create_subtask", "tasks"),
            ("update_subtask", "tasks"),
            ("delete_subtask", "tasks"),
            ("reorder_subtasks", "tasks"),
            ("reschedule_task", "tasks"),
            ("reschedule_matching_tasks", "tasks"),
            ("batch_create_tasks", "tasks"),
            ("batch_delete_tasks", "tasks"),
            ("add_event", "tasks"),
            ("create_habit", "habits"),
            ("toggle_habit_log", "habits"),
            ("add_watchlist_item", "watchlist"),
            ("update_watchlist_item", "watchlist"),
            ("remove_watchlist_item", "watchlist"),
            ("create_list", "lists"),
        ];
        for (name, expected) in writes {
            assert_eq!(
                mutation_resource(name),
                Some(expected),
                "wrong resource for {name}"
            );
        }
    }
}
