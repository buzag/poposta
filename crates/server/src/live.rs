//! Live updates. Every replica LISTENs on one Postgres channel and fans events
//! out to its own WebSockets, so no extra service is needed. Presence is kept
//! in memory only: heartbeats every 10 s, expiry after 30 s of silence.

use crate::access;
use crate::auth::CurrentUser;
use crate::error::ApiResult;
use crate::AppState;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::response::Response;
use axum::Json;
use futures::{SinkExt, StreamExt};
use poposta_api_types::{Activity, ChangedThreads, ClientMsg, Person, PresenceEntry, ServerMsg, SyncResponse};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgListener;
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use uuid::Uuid;

const CHANNEL: &str = "poposta_live";
const PRESENCE_TTL: Duration = Duration::from_secs(30);
/// An open connection counts as online; refreshed every 25 s (with the ping).
const ONLINE_TTL: Duration = Duration::from_secs(70);

/// What travels over NOTIFY. IDs and small payloads only.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Envelope {
    /// Deliver to every member of an inbox.
    Inbox { inbox_id: Uuid, msg: ServerMsg },
    /// Deliver to one user's sockets.
    User { user_id: Uuid, msg: ServerMsg },
    /// A presence heartbeat from some replica.
    Beat { inbox_id: Uuid, thread_id: Option<String>, conn: Uuid, person: Person, activity: Option<Activity> },
    /// A connection opened / is still open / closed, on some replica.
    Online { conn: Uuid, person: Person, inboxes: Vec<Uuid>, alive: bool },
    /// Local only: the online list changed; each socket sends its own view.
    OnlineChanged,
}

struct OnlineSeen {
    person: Person,
    inboxes: HashSet<Uuid>,
    at: Instant,
}

#[derive(Clone)]
struct Seen {
    person: Person,
    activity: Activity,
    at: Instant,
}

pub struct Hub {
    db: PgPool,
    tx: broadcast::Sender<Envelope>,
    /// (inbox, thread) -> conn -> who / what / when
    presence: Mutex<HashMap<(Uuid, String), HashMap<Uuid, Seen>>>,
    /// conn -> who, in which mailboxes, last seen
    online: Mutex<HashMap<Uuid, OnlineSeen>>,
}

impl Hub {
    pub fn new(db: PgPool) -> Arc<Hub> {
        let (tx, _) = broadcast::channel(1024);
        Arc::new(Hub { db, tx, presence: Mutex::new(HashMap::new()), online: Mutex::new(HashMap::new()) })
    }

    async fn notify(&self, env: &Envelope) {
        let payload = match serde_json::to_string(env) {
            Ok(p) => p,
            Err(_) => return,
        };
        if payload.len() > 7900 {
            tracing::warn!("live payload too large; dropped");
            return;
        }
        if let Err(e) = sqlx::query("SELECT pg_notify($1, $2)").bind(CHANNEL).bind(payload).execute(&self.db).await {
            tracing::warn!(error = %e, "pg_notify failed");
        }
    }

    async fn record(&self, kind: &str, inbox: Option<Uuid>, user: Option<Uuid>, threads: &[String]) {
        let _ = sqlx::query("INSERT INTO events (type, inbox_id, user_id, thread_ids) VALUES ($1, $2, $3, $4)")
            .bind(kind)
            .bind(inbox)
            .bind(user)
            .bind(threads)
            .execute(&self.db)
            .await;
    }

    pub async fn threads_changed(&self, inbox_id: Uuid, thread_ids: Vec<String>, new_threads: Vec<String>) {
        self.record("threads.changed", Some(inbox_id), None, &thread_ids).await;
        // Keep NOTIFY payloads small: large batches become a "refresh all".
        let (thread_ids, new_threads) = if thread_ids.len() > 100 { (vec![], vec![]) } else { (thread_ids, new_threads) };
        self.notify(&Envelope::Inbox {
            inbox_id,
            msg: ServerMsg::ThreadsChanged { inbox_id: inbox_id.to_string(), thread_ids, new_threads },
        })
        .await;
    }

    pub async fn read_changed(&self, user_id: Uuid, inbox_id: Uuid, thread_ids: Vec<String>) {
        self.record("read.changed", Some(inbox_id), Some(user_id), &thread_ids).await;
        self.notify(&Envelope::User {
            user_id,
            msg: ServerMsg::ReadChanged { inbox_id: inbox_id.to_string(), thread_ids },
        })
        .await;
    }

    pub async fn to_inbox(&self, inbox_id: Uuid, msg: ServerMsg) {
        self.notify(&Envelope::Inbox { inbox_id, msg }).await;
    }

    pub async fn to_user(&self, user_id: Uuid, msg: ServerMsg) {
        self.notify(&Envelope::User { user_id, msg }).await;
    }

    /// Who is active on a thread right now (excluding `except`).
    pub fn active(&self, inbox: Uuid, thread: &str, except: Option<Uuid>) -> Vec<PresenceEntry> {
        let map = self.presence.lock().unwrap();
        let Some(conns) = map.get(&(inbox, thread.to_string())) else { return vec![] };
        let mut by_person: HashMap<String, (Person, Activity)> = HashMap::new();
        for seen in conns.values() {
            if seen.at.elapsed() > PRESENCE_TTL || Some(seen.person.id.as_str()) == except.map(|u| u.to_string()).as_deref() {
                continue;
            }
            let rank = |a: Activity| match a {
                Activity::Viewing => 0,
                Activity::Replying => 1,
                Activity::Typing => 2,
            };
            by_person
                .entry(seen.person.id.clone())
                .and_modify(|e| {
                    if rank(seen.activity) > rank(e.1) {
                        e.1 = seen.activity;
                    }
                })
                .or_insert((seen.person.clone(), seen.activity));
        }
        let mut v: Vec<PresenceEntry> = by_person
            .into_values()
            .map(|(person, activity)| PresenceEntry { person, activity, on_behalf_of: None })
            .collect();
        v.sort_by(|a, b| a.person.name.cmp(&b.person.name));
        v
    }

    /// Applies a heartbeat; returns the (inbox, thread) keys whose presence changed.
    fn apply_beat(&self, inbox: Uuid, thread: Option<String>, conn: Uuid, person: Person, activity: Option<Activity>) -> Vec<(Uuid, String)> {
        let mut changed = Vec::new();
        let mut map = self.presence.lock().unwrap();
        // A connection is on at most one thread per inbox.
        for ((ib, th), conns) in map.iter_mut() {
            if *ib == inbox && Some(th) != thread.as_ref() && conns.remove(&conn).is_some() {
                changed.push((*ib, th.clone()));
            }
        }
        if let (Some(th), Some(act)) = (thread, activity) {
            let conns = map.entry((inbox, th.clone())).or_default();
            let prev = conns.insert(conn, Seen { person, activity: act, at: Instant::now() });
            if prev.map(|p| p.activity != act).unwrap_or(true) {
                changed.push((inbox, th));
            }
        }
        map.retain(|_, c| !c.is_empty());
        changed
    }

    fn expire(&self) -> Vec<(Uuid, String)> {
        let mut changed = Vec::new();
        let mut map = self.presence.lock().unwrap();
        for (k, conns) in map.iter_mut() {
            let before = conns.len();
            conns.retain(|_, s| s.at.elapsed() <= PRESENCE_TTL);
            if conns.len() != before {
                changed.push(k.clone());
            }
        }
        map.retain(|_, c| !c.is_empty());
        changed
    }

    /// Applies an online heartbeat; true when someone came or went.
    fn apply_online(&self, conn: Uuid, person: Person, inboxes: Vec<Uuid>, alive: bool) -> bool {
        let mut map = self.online.lock().unwrap();
        if alive {
            map.insert(conn, OnlineSeen { person, inboxes: inboxes.into_iter().collect(), at: Instant::now() }).is_none()
        } else {
            map.remove(&conn).is_some()
        }
    }

    fn expire_online(&self) -> bool {
        let mut map = self.online.lock().unwrap();
        let before = map.len();
        map.retain(|_, s| s.at.elapsed() <= ONLINE_TTL);
        map.len() != before
    }

    /// People online who share a mailbox with `me` (not `me`), by name.
    pub fn online_for(&self, me: Uuid, my_inboxes: &HashSet<Uuid>) -> Vec<Person> {
        let map = self.online.lock().unwrap();
        let me = me.to_string();
        let mut by_id: HashMap<String, Person> = HashMap::new();
        for s in map.values() {
            if s.person.id != me && s.at.elapsed() <= ONLINE_TTL && !s.inboxes.is_disjoint(my_inboxes) {
                by_id.entry(s.person.id.clone()).or_insert_with(|| s.person.clone());
            }
        }
        let mut v: Vec<Person> = by_id.into_values().collect();
        v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        v
    }

    fn emit_presence(&self, keys: Vec<(Uuid, String)>) {
        for (inbox, thread) in keys {
            let entries = self.active(inbox, &thread, None);
            let _ = self.tx.send(Envelope::Inbox {
                inbox_id: inbox,
                msg: ServerMsg::Presence { inbox_id: inbox.to_string(), thread_id: thread, entries },
            });
        }
    }
}

pub fn spawn(state: AppState) {
    let hub = state.hub.clone();
    let db = state.db.clone();
    tokio::spawn(async move {
        loop {
            match PgListener::connect_with(&db).await {
                Ok(mut l) => {
                    if l.listen(CHANNEL).await.is_err() {
                        continue;
                    }
                    while let Ok(n) = l.recv().await {
                        let Ok(env) = serde_json::from_str::<Envelope>(n.payload()) else { continue };
                        if let Envelope::Beat { inbox_id, thread_id, conn, person, activity } = env {
                            let changed = hub.apply_beat(inbox_id, thread_id, conn, person, activity);
                            hub.emit_presence(changed);
                        } else if let Envelope::Online { conn, person, inboxes, alive } = env {
                            if hub.apply_online(conn, person, inboxes, alive) {
                                let _ = hub.tx.send(Envelope::OnlineChanged);
                            }
                        } else {
                            let _ = hub.tx.send(env);
                        }
                    }
                }
                Err(e) => tracing::warn!(error = %e, "LISTEN connect failed"),
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });

    let hub = state.hub.clone();
    let db = state.db.clone();
    tokio::spawn(async move {
        let mut tick = 0u64;
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let changed = hub.expire();
            hub.emit_presence(changed);
            if hub.expire_online() {
                let _ = hub.tx.send(Envelope::OnlineChanged);
            }
            tick += 1;
            if tick % 720 == 0 {
                // Hourly retention: events 7 days, undo rows once expired.
                let _ = sqlx::query("DELETE FROM events WHERE at < now() - interval '7 days'").execute(&db).await;
                let _ = sqlx::query("DELETE FROM undo_actions WHERE expires_at < now() - interval '1 minute'").execute(&db).await;
            }
        }
    });
}

pub async fn current_token(db: &PgPool) -> String {
    let r: Option<(Option<i64>,)> = sqlx::query_as("SELECT max(id) FROM events").fetch_optional(db).await.ok().flatten();
    r.and_then(|(m,)| m).unwrap_or(0).to_string()
}

#[derive(Deserialize)]
pub struct SyncQuery {
    since: Option<String>,
}

/// Changes since a sync token: which threads changed in which inbox
/// (mail changes for every member, read-state changes for this user).
pub async fn sync(State(s): State<AppState>, user: CurrentUser, Query(q): Query<SyncQuery>) -> ApiResult<Json<SyncResponse>> {
    let token = current_token(&s.db).await;
    let since: i64 = q.since.as_deref().and_then(|v| v.parse().ok()).unwrap_or(-1);
    let oldest: Option<(Option<i64>,)> = sqlx::query_as("SELECT min(id) FROM events").fetch_optional(&s.db).await?;
    let oldest = oldest.and_then(|(m,)| m).unwrap_or(0);
    if since < 0 || (since + 1 < oldest) {
        return Ok(Json(SyncResponse { reset: true, token, changed: vec![] }));
    }
    let rows: Vec<(Uuid, Vec<String>)> = sqlx::query_as(
        "SELECT e.inbox_id, e.thread_ids FROM events e
         JOIN memberships m ON m.inbox_id = e.inbox_id AND m.principal_id = $1
         WHERE e.id > $2 AND (e.user_id IS NULL OR e.user_id = $1) ORDER BY e.id",
    )
    .bind(user.id)
    .bind(since)
    .fetch_all(&s.db)
    .await?;
    let mut by_inbox: HashMap<Uuid, HashSet<String>> = HashMap::new();
    for (inbox, threads) in rows {
        by_inbox.entry(inbox).or_default().extend(threads);
    }
    Ok(Json(SyncResponse {
        reset: false,
        token,
        changed: by_inbox
            .into_iter()
            .map(|(i, t)| ChangedThreads { inbox_id: i.to_string(), thread_ids: t.into_iter().collect() })
            .collect(),
    }))
}

async fn session_alive(db: &PgPool, session_id: &str) -> bool {
    sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM sessions WHERE id = $1 AND expires_at > now())")
        .bind(session_id)
        .fetch_one(db)
        .await
        .unwrap_or(true)
}

pub async fn ws(State(s): State<AppState>, user: CurrentUser, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(move |socket| connection(s, user, socket))
}

async fn connection(s: AppState, user: CurrentUser, socket: WebSocket) {
    let conn = Uuid::new_v4();
    let me = access::person(user.id, &user.name, &user.email);
    let mut rx = s.hub.tx.subscribe();
    let (mut sink, mut stream) = socket.split();

    let load_inboxes = |db: PgPool, uid: Uuid| async move {
        let rows: Vec<(Uuid,)> = sqlx::query_as("SELECT inbox_id FROM memberships WHERE principal_id = $1")
            .bind(uid)
            .fetch_all(&db)
            .await
            .unwrap_or_default();
        rows.into_iter().map(|(i,)| i).collect::<HashSet<Uuid>>()
    };
    let mut inboxes = load_inboxes(s.db.clone(), user.id).await;

    let hello = ServerMsg::Hello { token: current_token(&s.db).await };
    if sink.send(WsMessage::Text(serde_json::to_string(&hello).unwrap().into())).await.is_err() {
        return;
    }
    // Online: tell every replica this connection is open, and send who else is.
    let online_beat = |inboxes: &HashSet<Uuid>, alive: bool| Envelope::Online {
        conn,
        person: me.clone(),
        inboxes: inboxes.iter().copied().collect(),
        alive,
    };
    s.hub.notify(&online_beat(&inboxes, true)).await;
    let first = ServerMsg::Online { people: s.hub.online_for(user.id, &inboxes) };
    if sink.send(WsMessage::Text(serde_json::to_string(&first).unwrap().into())).await.is_err() {
        s.hub.notify(&online_beat(&inboxes, false)).await;
        return;
    }
    let mut ping = tokio::time::interval(Duration::from_secs(25));
    let mut my_inboxes_beats: HashSet<Uuid> = HashSet::new();
    let mut last_beat = std::time::Instant::now() - Duration::from_secs(1);

    loop {
        tokio::select! {
            incoming = stream.next() => {
                let Some(Ok(msg)) = incoming else { break };
                let WsMessage::Text(text) = msg else { continue };
                let Ok(ClientMsg::Presence { inbox_id, thread_id, activity }) = serde_json::from_str::<ClientMsg>(&text) else { continue };
                let Ok(inbox) = Uuid::parse_str(&inbox_id) else { continue };
                if !inboxes.contains(&inbox) { continue; }
                // Presence is a few updates a minute; more is not a person.
                if last_beat.elapsed() < Duration::from_millis(250) { continue; }
                last_beat = std::time::Instant::now();
                my_inboxes_beats.insert(inbox);
                s.hub.notify(&Envelope::Beat { inbox_id: inbox, thread_id, conn, person: me.clone(), activity }).await;
            }
            env = rx.recv() => {
                let env = match env {
                    Ok(e) => e,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                };
                let msg = match env {
                    Envelope::OnlineChanged => ServerMsg::Online { people: s.hub.online_for(user.id, &inboxes) },
                    Envelope::Inbox { inbox_id, msg } if inboxes.contains(&inbox_id) => msg,
                    Envelope::User { user_id, msg } if user_id == user.id => {
                        if matches!(msg, ServerMsg::MembershipChanged) {
                            inboxes = load_inboxes(s.db.clone(), user.id).await;
                        }
                        msg
                    }
                    _ => continue,
                };
                let Ok(text) = serde_json::to_string(&msg) else { continue };
                if sink.send(WsMessage::Text(text.into())).await.is_err() { break; }
            }
            _ = ping.tick() => {
                // Signed out, or the session was ended by an admin: stop.
                if !user.is_bot && !session_alive(&s.db, &user.session_id).await { break; }
                if sink.send(WsMessage::Ping(Vec::new().into())).await.is_err() { break; }
                s.hub.notify(&online_beat(&inboxes, true)).await;
            }
        }
    }
    s.hub.notify(&online_beat(&inboxes, false)).await;
    // Clear this connection's presence everywhere at once.
    for inbox in my_inboxes_beats {
        s.hub.notify(&Envelope::Beat { inbox_id: inbox, thread_id: None, conn, person: me.clone(), activity: None }).await;
    }
}
