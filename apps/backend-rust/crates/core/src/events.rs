//! Real-time change bus and the `GET /api/events` SSE endpoint.
//!
//! This mirrors the Python `app/services/events.py` + `app/routers/events.py`:
//! mutations publish a per-user "something changed" signal, and an authenticated
//! SSE stream fans the signal back out to the owning browser. The in-process
//! `broadcast` channel is the single-worker equivalent of Python's asyncio queue
//! registry (Redis pub/sub is a later, multi-worker optimization).

use std::convert::Infallible;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde_json::json;
use tokio::sync::broadcast;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;
use uuid::Uuid;

use crate::auth;
use crate::error::ApiError;
use crate::AppState;

/// Resource prefixes whose mutations publish a change event. Match is exact or
/// `prefix` followed by `/`, mirroring Python's `_RESOURCE_PREFIXES`. Core
/// covers every user-scoped mutation surface; the extension crate appends its
/// own prefixes through [`register_extra_prefixes`].
pub const RESOURCE_PREFIXES: &[(&str, &str)] = &[
    ("/api/tasks", "tasks"),
    ("/api/tags", "tags"),
    ("/api/lists", "lists"),
    ("/api/board-sections", "board_sections"),
    ("/api/notes", "notes"),
    ("/api/vault", "vault"),
    ("/api/preferences", "preferences"),
    ("/api/watchlist", "watchlist"),
    ("/api/habits", "habits"),
    ("/api/finance", "finance"),
    ("/api/imports", "imports"),
    ("/api/teams", "teams"),
    ("/api/calendar", "calendar"),
    ("/api/notifications", "notifications"),
];

/// Extra prefixes contributed by the extension crate at startup. Registered
/// via [`register_extra_prefixes`]; core itself never names an EE route.
static EXTRA_PREFIXES: OnceLock<Mutex<Vec<(&'static str, &'static str)>>> = OnceLock::new();

fn extra_prefixes() -> &'static Mutex<Vec<(&'static str, &'static str)>> {
    EXTRA_PREFIXES.get_or_init(|| Mutex::new(Vec::new()))
}

/// Append extension-owned resource prefixes (private build only). Idempotent:
/// repeated calls accumulate, so a late registration is never lost.
pub fn register_extra_prefixes(extra: &[(&'static str, &'static str)]) {
    if let Ok(mut list) = extra_prefixes().lock() {
        list.extend_from_slice(extra);
    }
}

/// Iterate the core prefixes followed by any extension-registered ones.
fn all_prefixes() -> impl Iterator<Item = (&'static str, &'static str)> {
    let extra = extra_prefixes()
        .lock()
        .map(|guard| guard.clone())
        .unwrap_or_default();
    RESOURCE_PREFIXES.iter().copied().chain(extra)
}

/// Map a request path to its resource name, or `None` when it is not a watched
/// mutation surface.
pub fn match_resource(path: &str) -> Option<&'static str> {
    for (prefix, resource) in all_prefixes() {
        if path == prefix || path.starts_with(&format!("{prefix}/")) {
            return Some(resource);
        }
    }
    None
}

/// A single change signal addressed to one user.
#[derive(Clone, Debug)]
pub struct UserEvent {
    pub user_id: Uuid,
    pub resource: String,
}

/// In-process, per-user change bus. Cheap to clone (the channel map is shared).
#[derive(Clone)]
pub struct EventBus {
    channels: std::sync::Arc<Mutex<std::collections::HashMap<Uuid, broadcast::Sender<UserEvent>>>>,
}

impl EventBus {
    pub fn new() -> Self {
        Self {
            channels: std::sync::Arc::new(Mutex::new(std::collections::HashMap::new())),
        }
    }

    /// Fire-and-forget publish; never fails the caller. Users with no live
    /// subscriber are skipped, so a quiet account costs nothing.
    pub fn publish(&self, user_id: Uuid, resource: &str) {
        let sender = {
            let mut channels = self
                .channels
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            // Drop channels whose stream has closed so the map cannot grow with
            // every account that ever connected.
            channels.retain(|_, tx| tx.receiver_count() > 0);
            channels.get(&user_id).cloned()
        };
        if let Some(sender) = sender {
            let _ = sender.send(UserEvent {
                user_id,
                resource: resource.to_string(),
            });
        }
    }

    /// Subscribe to one user's signals. Each account gets its own bounded
    /// buffer, so a slow reader (a sleeping laptop) cannot evict another
    /// account's changes the way one global channel could.
    pub fn subscribe(&self, user_id: Uuid) -> broadcast::Receiver<UserEvent> {
        let mut channels = self
            .channels
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        channels.retain(|_, tx| tx.receiver_count() > 0);
        let sender = channels
            .entry(user_id)
            .or_insert_with(|| broadcast::channel(64).0);
        sender.subscribe()
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

pub fn router() -> Router<AppState> {
    Router::new().route("/api/events", get(stream_events))
}

/// `GET /api/events` - authenticated `text/event-stream`. Emits `retry: 5000`
/// and a `: connected` comment first, then `event: change` frames, with a
/// keep-alive `: ping` every 15s (Python's heartbeat cadence).
async fn stream_events(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let token = auth::token_from_headers(&headers)
        .ok_or_else(|| ApiError::Unauthorized("Could not validate credentials".to_string()))?;
    let user = auth::authenticate(&state.settings.jwt_secret_key, &token)?;
    let user_id = user.user_id;

    let initial = tokio_stream::iter(vec![
        Ok::<Event, Infallible>(Event::default().retry(Duration::from_secs(5))),
        Ok::<Event, Infallible>(Event::default().comment("connected")),
    ]);
    let changes =
        BroadcastStream::new(state.events.subscribe(user_id)).filter_map(move |msg| match msg {
            Ok(event) => {
                let payload = json!({ "resource": event.resource, "ids": [] }).to_string();
                Some(Ok(Event::default().event("change").data(payload)))
            }
            Err(_) => None,
        });

    // nginx buffers proxied responses by default; without this header a change
    // signal can sit in a proxy buffer instead of reaching the browser now.
    let mut response = Sse::new(initial.chain(changes))
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("ping"),
        )
        .into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
        .headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_prefixes_match_exactly_or_with_a_subpath() {
        assert_eq!(match_resource("/api/tasks"), Some("tasks"));
        assert_eq!(match_resource("/api/tasks/123"), Some("tasks"));
        assert_eq!(match_resource("/api/habits"), Some("habits"));
        assert_eq!(match_resource("/api/health"), None);
        assert_eq!(match_resource("/api/auth/login"), None);
    }

    /// Imported task batches and team/calendar/notification writes must publish
    /// too, so another device converges without waiting for the slow interval.
    #[test]
    fn core_covers_every_user_scoped_mutation_surface() {
        assert_eq!(match_resource("/api/imports/tasks"), Some("imports"));
        assert_eq!(match_resource("/api/teams/abc/tasks"), Some("teams"));
        assert_eq!(match_resource("/api/calendar/pull"), Some("calendar"));
        assert_eq!(match_resource("/api/notifications"), Some("notifications"));
    }

    #[test]
    fn extension_prefixes_are_matched_after_registration() {
        assert_eq!(match_resource("/api/widgets"), None);
        register_extra_prefixes(&[("/api/widgets", "widgets")]);
        assert_eq!(match_resource("/api/widgets"), Some("widgets"));
        assert_eq!(match_resource("/api/widgets/42"), Some("widgets"));
        // Registering twice must not lose the earlier entry.
        register_extra_prefixes(&[("/api/gadgets", "gadgets")]);
        assert_eq!(match_resource("/api/widgets"), Some("widgets"));
        assert_eq!(match_resource("/api/gadgets/active"), Some("gadgets"));
    }

    #[tokio::test]
    async fn events_are_delivered_only_to_the_owning_user() {
        let bus = EventBus::new();
        let me = Uuid::new_v4();
        let other = Uuid::new_v4();
        let mut mine = bus.subscribe(me);
        let mut theirs = bus.subscribe(other);

        bus.publish(me, "tasks");
        bus.publish(other, "habits");

        let mine_event = tokio::time::timeout(Duration::from_millis(500), mine.recv())
            .await
            .expect("an event must arrive")
            .expect("channel must stay open");
        assert_eq!(mine_event.user_id, me);
        assert_eq!(mine_event.resource, "tasks");

        let theirs_event = tokio::time::timeout(Duration::from_millis(500), theirs.recv())
            .await
            .expect("an event must arrive")
            .expect("channel must stay open");
        assert_eq!(theirs_event.user_id, other);
        assert_eq!(theirs_event.resource, "habits");
    }
}
