//! The state every screen shares: the route, the station list, the live frame ring, the token and
//! the event stream with its reconnect loop.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;
use web_sys::AbortController;

use crate::api::{self, ActionList, ApiError, Frame, Health, History, Station, encode};
use crate::frames::{FRAME_CAP, LogFrame, merge_frames};
use crate::route::{Route, Tab};
use crate::util;

const TOKEN_KEY: &str = "kirby-csms-token";
/// Stations whose last activity is read from the history when the list opens.
const ACTIVITY_LOOKUPS: usize = 100;
/// Inbound CALLs that change what a transaction list shows.
const TRANSACTION_ACTIONS: [&str; 4] = [
    "StartTransaction",
    "StopTransaction",
    "MeterValues",
    "TransactionEvent",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrameRefresh {
    Transactions,
    Overview,
}

fn frame_refresh(frame: &Frame, route: &Route) -> Option<FrameRefresh> {
    if frame.direction != "in" {
        return None;
    }
    // Heartbeats and report parts can arrive without a state event.
    // Even a truncated frame keeps its action.
    match (frame.action.as_deref()?, route) {
        (
            "NotifyReport" | "Heartbeat",
            Route::Station {
                id,
                tab: Tab::Overview,
            },
        ) if id == &frame.station && frame.kind == "call" => Some(FrameRefresh::Overview),
        (action, _) if TRANSACTION_ACTIONS.contains(&action) => Some(FrameRefresh::Transactions),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Connecting,
    Open,
    Reconnecting,
}

/// A command a shortcut has chosen: the Commands tab of `station` opens with `action` selected and
/// the fields filled in; nothing is sent until the user presses Send.
#[derive(Debug, Clone, PartialEq)]
pub struct Prefill {
    pub station: String,
    pub action: String,
    /// Field names and the values they start with.
    pub values: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy)]
pub struct Store {
    pub token: RwSignal<Option<String>>,
    pub need_token: RwSignal<bool>,
    pub stations: RwSignal<Vec<Station>>,
    /// Whether the station list has been read once: an id missing from it is only "not known"
    /// after that.
    pub loaded: RwSignal<bool>,
    pub version: RwSignal<String>,
    pub live: RwSignal<Link>,
    pub frames: RwSignal<VecDeque<LogFrame>>,
    /// The screen the URL hash names.
    pub route: RwSignal<Route>,
    /// The station of the route, if it names one. Changes only when the station changes.
    pub station_id: Memo<Option<String>>,
    /// The tab of the route (the overview tab outside a station).
    pub tab: Memo<Tab>,
    /// Whether the route is the transactions view.
    pub on_transactions: Memo<bool>,
    /// Grows whenever a station connected, disconnected, changed state or was forgotten:
    /// screens that show server data read it to know when to load again.
    pub tick: RwSignal<u64>,
    /// Grows (at most once a second) when a transaction may have changed.
    pub tx_tick: RwSignal<u64>,
    /// Whether the station drawer is open (narrow screens).
    pub drawer: RwSignal<bool>,
    /// The time of the latest frame or connection event of each station.
    pub activity: RwSignal<HashMap<String, String>>,
    /// A command waiting for the Commands tab to pick it up.
    pub prefill: RwSignal<Option<Prefill>>,
    /// The action tables read so far, by protocol.
    pub actions: RwSignal<HashMap<String, ActionList>>,
    /// The latest upstream failure of each station in relay mode (`--upstream`), cleared when
    /// the station connects again.
    pub upstream_failures: RwSignal<HashMap<String, UpstreamFailure>>,
    seq: StoredValue<u64>,
    tick_pending: StoredValue<bool>,
    tx_pending: StoredValue<bool>,
    asked: StoredValue<HashSet<String>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct StationEvent {
    station: Option<String>,
    ts: Option<String>,
}

/// An `upstream_failed` event: the relay connection of a station failed or ended.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Default)]
#[serde(default)]
pub struct UpstreamFailure {
    station: Option<String>,
    pub ts: Option<String>,
    pub reason: String,
}

/// Keeps the last relay failure of each station: a new connection clears it, and a
/// forgotten station drops its entry, so the map never outgrows the known stations.
fn note_upstream(
    map: &mut HashMap<String, UpstreamFailure>,
    event: &str,
    station: &str,
    failure: Option<UpstreamFailure>,
) {
    match (event, failure) {
        ("upstream_failed", Some(failure)) => {
            map.insert(station.to_owned(), failure);
        }
        ("connected" | "forgotten", _) => {
            map.remove(station);
        }
        _ => {}
    }
}

fn current_hash() -> String {
    web_sys::window()
        .and_then(|w| w.location().hash().ok())
        .unwrap_or_default()
}

impl Store {
    pub fn new() -> Self {
        let token = util::stored(true, TOKEN_KEY).filter(|token| !token.is_empty());
        let route = RwSignal::new(Route::parse(&current_hash()));
        Self {
            token: RwSignal::new(token),
            need_token: RwSignal::new(false),
            stations: RwSignal::new(Vec::new()),
            loaded: RwSignal::new(false),
            version: RwSignal::new(String::new()),
            live: RwSignal::new(Link::Connecting),
            frames: RwSignal::new(VecDeque::new()),
            route,
            station_id: Memo::new(move |_| match route.get() {
                Route::Station { id, .. } => Some(id),
                _ => None,
            }),
            tab: Memo::new(move |_| match route.get() {
                Route::Station { tab, .. } => tab,
                _ => Tab::Overview,
            }),
            on_transactions: Memo::new(move |_| route.get() == Route::Transactions),
            tick: RwSignal::new(0),
            tx_tick: RwSignal::new(0),
            drawer: RwSignal::new(false),
            activity: RwSignal::new(HashMap::new()),
            prefill: RwSignal::new(None),
            actions: RwSignal::new(HashMap::new()),
            upstream_failures: RwSignal::new(HashMap::new()),
            seq: StoredValue::new(0),
            tick_pending: StoredValue::new(false),
            tx_pending: StoredValue::new(false),
            asked: StoredValue::new(HashSet::new()),
        }
    }

    /// Goes to a screen: the hash changes (so back and forward work) and the route follows.
    pub fn navigate(&self, route: &Route) {
        if let Some(window) = web_sys::window() {
            let _ = window.location().set_hash(&route.hash());
        }
        self.route.set(route.clone());
        self.drawer.set(false);
    }

    /// Re-reads the route from the address bar (the `hashchange` event).
    pub fn follow_hash(&self) {
        let route = Route::parse(&current_hash());
        if self.route.get_untracked() != route {
            self.route.set(route);
        }
        self.drawer.set(false);
    }

    /// Uses `token` for every request from now on (`None` forgets it).
    pub fn set_token(&self, token: Option<String>) {
        util::store(true, TOKEN_KEY, token.as_deref());
        self.token.set(token);
        self.need_token.set(false);
        self.bump();
    }

    pub fn bump(&self) {
        self.tick.update(|tick| *tick += 1);
    }

    /// `bump`, but at most once in 150 ms however many events arrive.
    pub(crate) fn bump_soon(self) {
        if self.tick_pending.get_value() {
            return;
        }
        self.tick_pending.set_value(true);
        spawn_local(async move {
            util::sleep(150).await;
            self.tick_pending.set_value(false);
            self.bump();
        });
    }

    /// Tells the transaction lists to load again, at most once a second.
    fn bump_tx_soon(self) {
        if self.tx_pending.get_value() {
            return;
        }
        self.tx_pending.set_value(true);
        spawn_local(async move {
            util::sleep(1000).await;
            self.tx_pending.set_value(false);
            self.tx_tick.update(|tick| *tick += 1);
        });
    }

    fn check<T>(&self, result: &Result<T, ApiError>) {
        if matches!(result, Err(ApiError::Unauthorized)) {
            self.need_token.set(true);
        }
    }

    /// `GET path` as JSON; a `401` opens the token prompt.
    pub async fn get<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T, ApiError> {
        let result =
            api::request_json("GET", path, None, self.token.get_untracked().as_deref()).await;
        self.check(&result);
        result
    }

    /// A request with an optional JSON body; returns the answer text.
    pub async fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
    ) -> Result<String, ApiError> {
        let result = api::request(method, path, body, self.token.get_untracked().as_deref()).await;
        self.check(&result);
        result
    }

    /// Reloads the station list and the version.
    pub async fn refresh_stations(&self) {
        if let Ok(list) = self.get::<StationList>("/v1/stations").await {
            let mut stations = list.stations;
            stations.sort_by(|a, b| a.id.cmp(&b.id));
            self.stations.update(|current| {
                if *current != stations {
                    *current = stations;
                }
            });
            self.loaded.set(true);
        }
        if let Ok(health) = self.get::<Health>("/v1/health").await {
            self.version.set(health.version);
        }
    }

    pub fn station(&self, id: &str) -> Option<Station> {
        self.stations
            .with(|stations| stations.iter().find(|s| s.id == id).cloned())
    }

    /// Notes that `station` was active at `ts` (kept when it is older than what is known).
    fn note_activity(&self, station: &str, ts: &str) {
        let newer = self
            .activity
            .with_untracked(|map| map.get(station).is_none_or(|known| known.as_str() < ts));
        if newer {
            self.activity.update(|map| {
                map.insert(station.to_owned(), ts.to_owned());
            });
        }
    }

    /// Reads the newest frame of the history for the stations whose last activity is not known
    /// yet (the live frames only cover the time since the page opened). Each station is asked
    /// once.
    pub fn load_activity(self) {
        let ids: Vec<String> = self
            .stations
            .with_untracked(|stations| stations.iter().map(|s| s.id.clone()).collect());
        self.lookup_activity(ids);
    }

    /// [`Store::load_activity`] for one station.
    pub fn load_activity_of(self, id: &str) {
        self.lookup_activity(vec![id.to_owned()]);
    }

    fn lookup_activity(self, ids: Vec<String>) {
        let missing: Vec<String> = self.asked.with_value(|asked| {
            ids.into_iter()
                .filter(|id| !asked.contains(id))
                .filter(|id| self.activity.with_untracked(|map| !map.contains_key(id)))
                .take(ACTIVITY_LOOKUPS)
                .collect()
        });
        if missing.is_empty() {
            return;
        }
        self.asked
            .update_value(|asked| asked.extend(missing.iter().cloned()));
        spawn_local(async move {
            for id in missing {
                let path = format!("/v1/stations/{}/history?limit=1", encode(&id));
                match self.get::<History>(&path).await {
                    Ok(history) => {
                        if let Some(frame) = history.frames.last() {
                            self.note_activity(&id, &frame.ts);
                        }
                    }
                    Err(ApiError::Unauthorized) => return,
                    Err(_) => {}
                }
            }
        });
    }

    /// Reads the action table of `protocol` once and keeps it.
    pub async fn ensure_actions(&self, protocol: &str) -> Result<(), ApiError> {
        if self
            .actions
            .with_untracked(|tables| tables.contains_key(protocol))
        {
            return Ok(());
        }
        let path = format!("/v1/actions?protocol={}", encode(protocol));
        let list = self.get::<ActionList>(&path).await?;
        self.actions.update(|tables| {
            tables.insert(protocol.to_owned(), list);
        });
        Ok(())
    }

    /// History can add rows before the last live frame with newer list keys.
    pub fn next_frame_key(&self) -> u64 {
        self.seq.get_value()
    }

    fn push_frame(&self, frame: Frame) {
        self.note_activity(&frame.station, &frame.ts);
        match self
            .route
            .with_untracked(|route| frame_refresh(&frame, route))
        {
            Some(FrameRefresh::Transactions) => self.bump_tx_soon(),
            Some(FrameRefresh::Overview) => self.bump_soon(),
            None => {}
        }
        let seq = self.seq.get_value();
        self.seq.set_value(seq + 1);
        self.frames.update(|frames| {
            frames.push_back(LogFrame { seq, frame });
            while frames.len() > FRAME_CAP {
                frames.pop_front();
            }
        });
    }

    /// Adds frames loaded from the history that the ring does not hold yet, oldest first.
    pub fn merge_history(&self, station: &str, loaded: Vec<Frame>) {
        if let Some(newest) = loaded
            .iter()
            .filter(|row| row.station == station)
            .map(|f| f.ts.as_str())
            .max()
        {
            self.note_activity(station, newest);
        }
        let mut next = self.seq.get_value();
        self.frames
            .update(|frames| merge_frames(frames, station, loaded, &mut next));
        self.seq.set_value(next);
    }

    /// Starts the first load and the event stream; call once.
    pub fn start(self) {
        let first = self;
        Effect::new(move |_| {
            first.tick.track();
            first.need_token.track();
            spawn_local(async move {
                if !first.need_token.get_untracked() {
                    first.refresh_stations().await;
                }
            });
        });
        spawn_local(async move { self.run_stream().await });
    }

    async fn run_stream(self) {
        let last_id: RefCell<Option<String>> = RefCell::new(None);
        let mut delay = 1000;
        loop {
            if self.need_token.get_untracked() {
                util::sleep(300).await;
                continue;
            }
            let Ok(controller) = AbortController::new() else {
                util::sleep(2000).await;
                continue;
            };
            let signal = controller.signal();
            let token = self.token.get_untracked();
            let resume = last_id.borrow().clone();
            let opened = RefCell::new(false);
            let result = api::stream_events(
                token.as_deref(),
                resume.as_deref(),
                &signal,
                |event| {
                    if let Some(id) = &event.id {
                        *last_id.borrow_mut() = Some(id.clone());
                    }
                    self.on_event(&event);
                    true
                },
                || {
                    *opened.borrow_mut() = true;
                    self.live.set(Link::Open);
                    self.bump_soon();
                },
            )
            .await;
            if *opened.borrow() {
                delay = 1000;
            }
            match result {
                Err(ApiError::Unauthorized) => {
                    self.need_token.set(true);
                    self.live.set(Link::Connecting);
                    continue;
                }
                Ok(()) | Err(_) => self.live.set(Link::Reconnecting),
            }
            util::sleep(delay).await;
            delay = (delay * 2).min(15_000);
        }
    }

    fn on_event(&self, event: &api::SseEvent) {
        match event.event.as_str() {
            "frame" => {
                if let Ok(frame) = serde_json::from_str::<Frame>(&event.data) {
                    self.push_frame(frame);
                }
            }
            "connected" | "disconnected" | "state" | "forgotten" | "resync" => {
                let named: StationEvent = serde_json::from_str(&event.data).unwrap_or_default();
                if let (Some(id), Some(ts)) = (&named.station, &named.ts)
                    && matches!(event.event.as_str(), "connected" | "disconnected")
                {
                    self.note_activity(id, ts);
                }
                if let Some(id) = &named.station {
                    self.upstream_failures
                        .update(|map| note_upstream(map, &event.event, id, None));
                }
                // A station that is gone must not stay open.
                if event.event == "forgotten"
                    && let Some(id) = &named.station
                    && self.station_id.get_untracked().as_deref() == Some(id.as_str())
                {
                    self.navigate(&Route::Fleet);
                }
                self.bump_soon();
            }
            "upstream_failed" => {
                if let Ok(failure) = serde_json::from_str::<UpstreamFailure>(&event.data)
                    && let Some(id) = failure.station.clone()
                {
                    self.upstream_failures
                        .update(|map| note_upstream(map, &event.event, &id, Some(failure)));
                }
            }
            _ => {}
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct StationList {
    stations: Vec<Station>,
}

/// Shorthand for the shared store inside a component.
pub fn use_store() -> Store {
    expect_context::<Store>()
}

/// What `use_fetch` gives back: the latest answer, the latest error text and a loading flag.
#[derive(Debug)]
pub struct Fetched<T: Send + Sync + 'static> {
    pub data: RwSignal<Option<T>>,
    pub error: RwSignal<Option<String>>,
    pub loading: RwSignal<bool>,
    reload: RwSignal<u64>,
}

// Only signals inside: copying never needs `T: Copy`.
impl<T: Send + Sync + 'static> Clone for Fetched<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: Send + Sync + 'static> Copy for Fetched<T> {}

impl<T: Send + Sync + 'static> Fetched<T> {
    /// Loads again now.
    pub fn reload(&self) {
        self.reload.try_update(|n| *n += 1);
    }
}

/// Loads `path()` as JSON and again whenever the path changes, the server reports a change
/// (see [`Store::tick`]) or `reload` is called. An answer to an older request is dropped.
pub fn use_fetch<T>(path: impl Fn() -> String + 'static) -> Fetched<T>
where
    T: for<'de> Deserialize<'de> + Send + Sync + 'static,
{
    fetch_on(path, false)
}

/// Like [`use_fetch`], and also loads again when a transaction may have changed
/// (see [`Store::tx_tick`]).
pub fn use_tx_fetch<T>(path: impl Fn() -> String + 'static) -> Fetched<T>
where
    T: for<'de> Deserialize<'de> + Send + Sync + 'static,
{
    fetch_on(path, true)
}

fn fetch_on<T>(path: impl Fn() -> String + 'static, transactions: bool) -> Fetched<T>
where
    T: for<'de> Deserialize<'de> + Send + Sync + 'static,
{
    let store = use_store();
    let fetched = Fetched {
        data: RwSignal::new(None),
        error: RwSignal::new(None),
        loading: RwSignal::new(false),
        reload: RwSignal::new(0),
    };
    let latest = StoredValue::new(0_u64);
    Effect::new(move |_| {
        store.tick.track();
        if transactions {
            store.tx_tick.track();
        }
        fetched.reload.track();
        store.need_token.track();
        let path = path();
        let request = latest.get_value() + 1;
        latest.set_value(request);
        fetched.loading.set(true);
        spawn_local(async move {
            let result = store.get::<T>(&path).await;
            if latest.try_get_value() != Some(request) {
                return;
            }
            fetched.loading.try_set(false);
            match result {
                Ok(value) => {
                    fetched.data.try_set(Some(value));
                    fetched.error.try_set(None);
                }
                Err(error) => {
                    fetched.error.try_set(Some(error.to_string()));
                }
            }
        });
    });
    fetched
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_parts_and_heartbeats_refresh_only_the_open_station_overview() {
        let route = Route::station("CP-1", Tab::Overview);
        let mut frame = Frame {
            direction: "in".into(),
            kind: "call".into(),
            station: "CP-1".into(),
            action: Some("NotifyReport".into()),
            ..Frame::default()
        };
        for payload in [
            serde_json::json!({"seqNo": 0, "tbc": true}),
            serde_json::json!({"seqNo": 1}),
            serde_json::json!({"truncated": true, "originalBytes": 90000}),
        ] {
            frame.payload = Some(payload);
            assert_eq!(frame_refresh(&frame, &route), Some(FrameRefresh::Overview));
        }
        for other in [
            Route::Fleet,
            Route::station("CP-2", Tab::Overview),
            Route::station("CP-1", Tab::Commands),
        ] {
            assert_eq!(frame_refresh(&frame, &other), None);
        }
        frame.direction = "out".into();
        assert_eq!(frame_refresh(&frame, &route), None);
        frame.direction = "in".into();
        frame.kind = "send".into();
        assert_eq!(frame_refresh(&frame, &route), None);
        frame.kind = "call".into();
        frame.action = Some("Heartbeat".into());
        assert_eq!(frame_refresh(&frame, &route), Some(FrameRefresh::Overview));
        assert_eq!(
            frame_refresh(&frame, &Route::station("CP-2", Tab::Overview)),
            None
        );
        assert_eq!(frame_refresh(&frame, &Route::Transactions), None);
        frame.action = Some("TransactionEvent".into());
        assert_eq!(
            frame_refresh(&frame, &Route::Transactions),
            Some(FrameRefresh::Transactions)
        );
    }

    fn failure(station: &str) -> UpstreamFailure {
        UpstreamFailure {
            station: Some(station.to_owned()),
            ts: None,
            reason: "upstream unavailable".to_owned(),
        }
    }

    #[test]
    fn forgotten_and_reconnected_stations_drop_their_relay_failure() {
        let mut map = HashMap::new();
        for n in 0..50 {
            let id = format!("CP-{n}");
            note_upstream(&mut map, "upstream_failed", &id, Some(failure(&id)));
            note_upstream(&mut map, "forgotten", &id, None);
        }
        assert!(map.is_empty());

        note_upstream(&mut map, "upstream_failed", "CP-1", Some(failure("CP-1")));
        note_upstream(&mut map, "disconnected", "CP-1", None);
        assert_eq!(map.get("CP-1"), Some(&failure("CP-1")));
        note_upstream(&mut map, "connected", "CP-1", None);
        assert!(map.is_empty());
    }
}
