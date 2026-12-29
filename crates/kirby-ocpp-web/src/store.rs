//! The state every screen shares: the route, the station list, the log rings, the token and the
//! event stream with its reconnect loop.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;
use serde_json::Value;
use web_sys::AbortController;

use crate::api::{self, ApiError, Health, LogPage, Station, StationDetail, StationList, encode};
use crate::log::model::{self, Entry};
use crate::route::{Route, Tab};
use crate::station::model as station_model;
use crate::steps::table::Proto;
use crate::util;

/// Pause between two rounds of reading the unit statuses of changed stations for the list.
const UNITS_ROUND_MS: i32 = 1000;

const TOKEN_KEY: &str = "kirby-ocpp-token";
/// Rows kept in the browser for each station; older ones are dropped (the server holds more).
pub const LOG_CAP: usize = 2000;
/// Entries read from the server's ring when a station opens.
const HISTORY_LIMIT: usize = 1000;
/// Most log pages read when a station opens (the server's ring holds 1024 events).
const HISTORY_PAGES: usize = 4;

/// The `since` of the next history page: after a full page that ends before `until` (the
/// newest id when the first page was read), its cursor; `None` when the history is read.
fn next_history_page(page: &LogPage, until: Option<u64>) -> Option<String> {
    if page.entries.len() < HISTORY_LIMIT {
        return None;
    }
    let cursor = page.next_cursor.as_deref()?;
    let id = model::parse_eid(cursor)?;
    let before = until.is_some_and(|until| id < until);
    before.then(|| cursor.to_owned())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Connecting,
    Open,
    Reconnecting,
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
    /// The screen the URL hash names.
    pub route: RwSignal<Route>,
    /// The station of the route, if it names one. Changes only when the station changes.
    pub station_id: Memo<Option<String>>,
    /// The tab of the route (the control tab outside a station).
    pub tab: Memo<Tab>,
    /// Grows (at most every 250 ms) when a station changed: screens that show server data read
    /// it to know when to load again.
    pub tick: RwSignal<u64>,
    /// Grows when the server says events were lost (`resync`): the log reads its history again.
    pub resync: RwSignal<u64>,
    /// The log rows of each station, oldest first.
    pub logs: RwSignal<HashMap<String, VecDeque<Entry>>>,
    seq: StoredValue<u64>,
    tick_pending: StoredValue<bool>,
    /// The single station was opened already: going back to the list stays there.
    auto_opened: StoredValue<bool>,
    /// The connector (1.6) or EVSE (2.x) statuses of each station, `(number, status)`, for the
    /// station list.
    pub units: RwSignal<HashMap<String, Vec<(u32, String)>>>,
    /// Stations whose state changed since their statuses were read.
    stale_units: StoredValue<HashSet<String>>,
    /// The statuses are being read.
    units_busy: StoredValue<bool>,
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
            route,
            station_id: Memo::new(move |_| match route.get() {
                Route::Station { id, .. } => Some(id),
                Route::Fleet => None,
            }),
            tab: Memo::new(move |_| match route.get() {
                Route::Station { tab, .. } => tab,
                Route::Fleet => Tab::Control,
            }),
            tick: RwSignal::new(0),
            resync: RwSignal::new(0),
            logs: RwSignal::new(HashMap::new()),
            seq: StoredValue::new(0),
            tick_pending: StoredValue::new(false),
            auto_opened: StoredValue::new(false),
            units: RwSignal::new(HashMap::new()),
            stale_units: StoredValue::new(HashSet::new()),
            units_busy: StoredValue::new(false),
        }
    }

    /// Goes to a screen: the hash changes (so back and forward work) and the route follows.
    pub fn navigate(&self, route: &Route) {
        if let Some(window) = web_sys::window() {
            let _ = window.location().set_hash(&route.hash());
        }
        self.route.set(route.clone());
    }

    /// Re-reads the route from the address bar (the `hashchange` event).
    pub fn follow_hash(&self) {
        let route = Route::parse(&current_hash());
        if self.route.get_untracked() != route {
            self.route.set(route);
        }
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

    /// `bump`, but at most once in 250 ms however many events arrive.
    fn bump_soon(self) {
        if self.tick_pending.get_value() {
            return;
        }
        self.tick_pending.set_value(true);
        spawn_local(async move {
            util::sleep(250).await;
            self.tick_pending.set_value(false);
            self.bump();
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

    /// Reloads the station list and the version. With one station, the first load opens it.
    pub async fn refresh_stations(&self) {
        match self.get::<StationList>("/v1/stations").await {
            Ok(list) => {
                let mut stations = list.stations;
                stations.sort_by(|a, b| a.id.cmp(&b.id));
                self.stations.update(|current| {
                    if *current != stations {
                        *current = stations;
                    }
                });
                self.loaded.set(true);
                self.open_the_only_station();
            }
            Err(ApiError::Unauthorized) => return,
            Err(_) => {}
        }
        if let Ok(health) = self.get::<Health>("/v1/health").await {
            self.version.set(health.version);
        }
    }

    /// The first time the list is known to hold one station, and the page is on the list, the
    /// page opens that station.
    fn open_the_only_station(&self) {
        if self.auto_opened.get_value() {
            return;
        }
        self.auto_opened.set_value(true);
        let only = self
            .stations
            .with_untracked(|stations| match stations.as_slice() {
                [one] => Some(one.id.clone()),
                _ => None,
            });
        if let Some(id) = only
            && self.route.get_untracked() == Route::Fleet
        {
            self.navigate(&Route::station(&id, Tab::Control));
        }
    }

    /// Keeps the unit statuses of `id` read from its `state`.
    pub fn set_units(&self, id: &str, proto: Proto, state: &Value) {
        let units: Vec<(u32, String)> = station_model::read(state, proto)
            .units
            .into_iter()
            .map(|unit| (unit.number, unit.status))
            .collect();
        self.units.maybe_update(|map| {
            if map.get(id) == Some(&units) {
                false
            } else {
                map.insert(id.to_owned(), units);
                true
            }
        });
    }

    /// Reads the unit statuses of the stations that have none yet or changed since, one station
    /// at a time, in rounds, for as long as the station list is on screen. A call while a
    /// round runs does nothing.
    pub fn follow_units(self) {
        if self.units_busy.get_value() {
            return;
        }
        self.units_busy.set_value(true);
        spawn_local(async move {
            'rounds: loop {
                let todo: Vec<(String, Proto)> = self.stations.with_untracked(|list| {
                    list.iter()
                        .filter(|s| {
                            self.stale_units.with_value(|stale| stale.contains(&s.id))
                                || self
                                    .units
                                    .with_untracked(|units| !units.contains_key(&s.id))
                        })
                        .map(|s| (s.id.clone(), Proto::parse(&s.protocol)))
                        .collect()
                });
                if todo.is_empty() {
                    break;
                }
                for (id, proto) in todo {
                    if self.station_id.get_untracked().is_some() || self.need_token.get_untracked()
                    {
                        break 'rounds;
                    }
                    self.stale_units.update_value(|stale| {
                        stale.remove(&id);
                    });
                    let path = format!("/v1/stations/{}", encode(&id));
                    match self.get::<StationDetail>(&path).await {
                        Ok(detail) => self.set_units(&id, proto, &detail.state),
                        // The next tick tries again.
                        Err(_) => break 'rounds,
                    }
                }
                util::sleep(UNITS_ROUND_MS).await;
            }
            self.units_busy.set_value(false);
        });
    }

    pub fn station(&self, id: &str) -> Option<Station> {
        self.stations
            .with(|stations| stations.iter().find(|s| s.id == id).cloned())
    }

    /// History can add rows before the last live frame with newer list keys.
    pub fn next_log_key(&self) -> u64 {
        self.seq.get_value()
    }

    /// Adds a row to the ring of its station.
    fn push_entry(&self, mut entry: Entry) {
        let key = self.seq.get_value();
        self.seq.set_value(key + 1);
        entry.key = key;
        self.logs.update(|logs| {
            let ring = logs.entry(entry.station.clone()).or_default();
            ring.push_back(entry);
            while ring.len() > LOG_CAP {
                ring.pop_front();
            }
        });
    }

    /// Reads the newest `HISTORY_LIMIT` entries the server's ring holds of `station` and adds
    /// the rows the page does not have. A page starts at the oldest entry, so the pages are
    /// followed up to the newest entry there was when the first one was read.
    pub async fn load_history(&self, station: &str) -> Result<(), ApiError> {
        let base = format!("/v1/stations/{}/log?limit={HISTORY_LIMIT}", encode(station));
        let mut raw: VecDeque<api::RawEntry> = VecDeque::new();
        let mut path = base.clone();
        let mut until = None;
        for _ in 0..HISTORY_PAGES {
            let page = self.get::<LogPage>(&path).await?;
            until = until.or_else(|| page.latest.as_deref().and_then(model::parse_eid));
            let next = next_history_page(&page, until);
            raw.extend(page.entries);
            while raw.len() > HISTORY_LIMIT {
                raw.pop_front();
            }
            match next {
                Some(cursor) => path = format!("{base}&since={cursor}"),
                None => break,
            }
        }
        let loaded: Vec<Entry> = raw
            .iter()
            .filter_map(|raw| model::from_event(&raw.event, &raw.data, Some(&raw.id)))
            .collect();
        let mut next = self.seq.get_value();
        self.logs.update(|logs| {
            let ring = logs.entry(station.to_owned()).or_default();
            model::merge(ring, loaded, &mut next, LOG_CAP);
        });
        self.seq.set_value(next);
        Ok(())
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

    /// Follows `/v1/events` for as long as the page lives. The stream starts at the newest event
    /// (the log of a station is read from `/log` when it opens) and resumes after the last id it
    /// saw when the connection drops.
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
                    // The id of a note or a `resync` is the last entry the stream accounted
                    // for, so it is a point to resume from as well.
                    if let Some(id) = &event.id {
                        *last_id.borrow_mut() = Some(id.clone());
                    }
                    self.on_event(&event);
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
            "frame" | "log" | "note" => {
                let mut data: Value = serde_json::from_str(&event.data).unwrap_or(Value::Null);
                // The note of a stream that lost events names no station: it goes to the open one.
                if event.event == "note"
                    && data["station"].is_null()
                    && let Some(id) = self.station_id.get_untracked()
                {
                    data["station"] = Value::String(id);
                }
                if let Some(entry) = model::from_event(&event.event, &data, event.id.as_deref()) {
                    self.push_entry(entry);
                }
            }
            "state_changed" => {
                if let Ok(data) = serde_json::from_str::<Value>(&event.data)
                    && let Some(station) = data["station"].as_str()
                {
                    self.stale_units.update_value(|stale| {
                        stale.insert(station.to_owned());
                    });
                }
                self.bump_soon();
            }
            "resync" => {
                if let Some(id) = self.station_id.get_untracked() {
                    self.push_entry(Entry::note(
                        &id,
                        &util::now_iso(),
                        "Events were missed while the connection was down. The log was read again.",
                    ));
                }
                self.resync.update(|n| *n += 1);
                self.bump_soon();
            }
            _ => {}
        }
    }
}

/// Shorthand for the shared store inside a component.
pub fn use_store() -> Store {
    expect_context::<Store>()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(first: u64, count: u64, latest: u64) -> LogPage {
        LogPage {
            entries: (first..first + count)
                .map(|id| api::RawEntry {
                    id: id.to_string(),
                    ..api::RawEntry::default()
                })
                .collect(),
            next_cursor: (count > 0).then(|| (first + count - 1).to_string()),
            gap: false,
            latest: Some(latest.to_string()),
        }
    }

    #[test]
    fn history_pages_are_followed_to_the_newest_entry() {
        // A full page of a ring that holds more: the next page starts after it.
        let full = page(1, 1000, 1024);
        let next = next_history_page(&full, Some(1024));
        assert_eq!(next.as_deref(), Some("1000"));
        // The rest is shorter than a page: done.
        assert_eq!(next_history_page(&page(1001, 24, 1024), Some(1024)), None);
        // A full page that reaches the newest entry of the first read: done, even when the
        // station logged more since (the event stream shows those).
        assert_eq!(next_history_page(&page(25, 1000, 1024), Some(1024)), None);
        assert_eq!(next_history_page(&page(1, 1000, 1500), Some(1000)), None);
        // Unknown newest id or cursor: one page only.
        assert_eq!(next_history_page(&full, None), None);
        let mut odd = full.clone();
        odd.next_cursor = Some("x".to_owned());
        assert_eq!(next_history_page(&odd, Some(1024)), None);
    }
}
