//! The events of the last while, for clients that ask for them now and then.

use std::collections::VecDeque;
use std::fmt;
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use platform_consensus::proto::abci::Event;
use serde_json::{json, Value};
use tokio::sync::watch;
use tokio::time::{timeout_at, Instant};

use crate::calls::{RpcError, MAX_QUERY};
use crate::events::Notice;
use crate::params::Params;
use crate::query::Query;

/// How much longer than asked for an event can stay, so that not each new one drops old ones.
const SLOP: Duration = Duration::from_secs(30);
const DEFAULT_ITEMS: usize = 10;
const MAX_ITEMS: usize = 100;
const MIN_WAIT: Duration = Duration::from_secs(1);
const MAX_WAIT: Duration = Duration::from_secs(30);

/// How much a log keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventLogSettings {
    /// How long an event stays, until the newest one.
    pub window: Duration,
    /// How many events stay, or 0 for as many as there are in that time.
    pub max_items: usize,
}

/// The place of an event in the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Cursor {
    /// In nanoseconds since 1970.
    time: u64,
    number: u16,
}

impl Cursor {
    fn is_zero(self) -> bool {
        self == Self::default()
    }

    /// Only the time counts, as in Tenderdash.
    fn is_before(self, other: Self) -> bool {
        self.time < other.time
    }

    fn since(self, earlier: Self) -> Duration {
        Duration::from_nanos(self.time.saturating_sub(earlier.time))
    }
}

impl fmt::Display for Cursor {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_zero() {
            return Ok(());
        }
        write!(formatter, "{:016x}-{:04x}", self.time, self.number)
    }
}

impl FromStr for Cursor {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        if text.is_empty() {
            return Ok(Self::default());
        }
        let (time, number) = text.split_once('-').ok_or("invalid cursor format")?;
        Ok(Self {
            time: u64::from_str_radix(time, 16)
                .map_err(|error| format!("invalid timestamp: {error}"))?,
            number: u16::from_str_radix(number, 16)
                .map_err(|error| format!("invalid sequence: {error}"))?,
        })
    }
}

#[derive(Clone)]
struct Item {
    cursor: Cursor,
    /// What queries pick it by.
    events: Arc<[Event]>,
    notice: Arc<Notice>,
}

#[derive(Default)]
struct State {
    /// The newest one comes first.
    items: VecDeque<Item>,
    number: u16,
}

impl State {
    fn ends(&self) -> (Cursor, Cursor) {
        let cursor = |item: Option<&Item>| item.map(|item| item.cursor).unwrap_or_default();
        (cursor(self.items.back()), cursor(self.items.front()))
    }

    fn drop_old(&mut self, settings: &EventLogSettings) {
        let (oldest, newest) = self.ends();
        let size = self.items.len();
        if settings.max_items > 0 && size > settings.max_items {
            self.items.truncate(3 * size / 4);
        } else if newest.since(oldest) >= settings.window + SLOP {
            let is_old = |item: &Item| newest.since(item.cursor) > settings.window;
            while self.items.back().is_some_and(is_old) {
                self.items.pop_back();
            }
        }
    }
}

/// What a client asks for.
struct Wanted {
    query: Option<Query>,
    most: usize,
    before: Cursor,
    after: Cursor,
    wait: Duration,
}

impl Wanted {
    fn read(params: &Params) -> Result<Self, RpcError> {
        let text = match params.value("filter") {
            Value::Null => "",
            Value::Object(filter) => match filter.get("query") {
                None | Some(Value::Null) => "",
                Some(Value::String(query)) => query,
                Some(_) => return Err(RpcError::invalid_params("the query is not text")),
            },
            _ => return Err(RpcError::invalid_params("the filter has a query")),
        };
        if text.len() > MAX_QUERY {
            return Err(RpcError::internal("maximum query length exceeded"));
        }
        let query =
            match text {
                "" => None,
                text => Some(Query::parse(text).map_err(|error| {
                    RpcError::internal(format!("invalid filter query: {error}"))
                })?),
            };
        let cursor = |name| {
            let text = params.text(name)?;
            text.parse::<Cursor>()
                .map_err(|error| RpcError::internal(format!("invalid cursor {text:?}: {error}")))
        };
        let wait = params.number("waitTime")?.unwrap_or_default();
        let wait = Duration::from_nanos(u64::try_from(wait).unwrap_or_default());
        Ok(Self {
            query,
            most: match params.number("maxItems")? {
                Some(most) if most > 0 => usize::try_from(most).unwrap_or(MAX_ITEMS).min(MAX_ITEMS),
                _ => DEFAULT_ITEMS,
            },
            before: cursor("before")?,
            after: cursor("after")?,
            wait: wait.clamp(MIN_WAIT, MAX_WAIT),
        })
    }

    fn picks(&self, item: &Item) -> bool {
        (self.before.is_zero() || item.cursor.is_before(self.before))
            && (self.after.is_zero() || self.after.is_before(item.cursor))
            && self
                .query
                .as_ref()
                .is_none_or(|query| query.matches(&item.events))
    }
}

/// The log.
pub(crate) struct EventLog {
    settings: EventLogSettings,
    state: Mutex<State>,
    newest: watch::Sender<Cursor>,
}

impl EventLog {
    pub(crate) fn new(settings: EventLogSettings) -> Self {
        Self {
            settings,
            state: Mutex::default(),
            newest: watch::Sender::default(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn add(&self, notice: Arc<Notice>) {
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let time = u64::try_from(time.as_nanos()).unwrap_or(u64::MAX);
        self.add_at(notice, time);
    }

    fn add_at(&self, notice: Arc<Notice>, time: u64) {
        let events = notice.events.iter().chain(&notice.height).cloned();
        let events = events.collect();
        let mut state = self.state();
        state.number = state.number.wrapping_add(1);
        let (_, newest) = state.ends();
        let cursor = Cursor {
            // The clock can go back, the log cannot.
            time: time.max(newest.time.saturating_add(1)),
            number: state.number,
        };
        state.items.push_front(Item {
            cursor,
            events,
            notice,
        });
        state.drop_old(&self.settings);
        drop(state);
        self.newest.send_replace(cursor);
    }

    /// The newest events of those a client wants and that came after what it `saw`, one more than it
    /// takes if there is one, with the ends of the log.
    fn scan(&self, wanted: &Wanted, saw: Cursor) -> (Vec<Item>, Cursor, Cursor) {
        let state = self.state();
        let items = state
            .items
            .iter()
            .take_while(|item| item.cursor != saw && !item.cursor.is_before(wanted.after))
            .filter(|item| wanted.picks(item))
            .take(wanted.most + 1);
        let (oldest, newest) = state.ends();
        (items.cloned().collect(), oldest, newest)
    }

    /// Answers a call. When there is nothing yet and the client did not ask for old events only,
    /// this waits a while.
    pub(crate) async fn answer(&self, params: &Params) -> Result<Value, RpcError> {
        let wanted = Wanted::read(params)?;
        let deadline = Instant::now() + wanted.wait;
        let mut newest = self.newest.subscribe();
        let mut saw = Cursor::default();
        let (mut items, oldest, newest) = loop {
            newest.borrow_and_update();
            let found = self.scan(&wanted, saw);
            saw = found.2;
            let is_over = !found.0.is_empty() || !wanted.before.is_zero();
            if is_over || timeout_at(deadline, newest.changed()).await.is_err() {
                break found;
            }
        };
        let has_more = items.len() > wanted.most;
        items.truncate(wanted.most);
        let items: Vec<Value> = items
            .iter()
            .map(|item| {
                json!({
                    "cursor": item.cursor.to_string(),
                    "event": item.notice.name,
                    "data": item.notice.data,
                })
            })
            .collect();
        Ok(json!({
            "items": items,
            "more": has_more,
            "oldest": oldest.to_string(),
            "newest": newest.to_string(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::named_notice;
    use crate::params::find;

    const SECOND: u64 = 1_000_000_000;

    fn log(max_items: usize) -> EventLog {
        EventLog::new(EventLogSettings {
            window: Duration::from_secs(30),
            max_items,
        })
    }

    fn add(log: &EventLog, name: &'static str, seconds: u64) {
        let notice = named_notice(name, &json!({"at": seconds}));
        log.add_at(Arc::new(notice), seconds * SECOND);
    }

    async fn ask(log: &EventLog, params: Value) -> Result<(Vec<u64>, bool), RpcError> {
        let method = find("events").expect("a method");
        let params = Params::from_json(method, params).expect("parameters");
        let answer = log.answer(&params).await?;
        let items = answer["items"].as_array().expect("items").iter();
        let times = items.filter_map(|item| item["data"]["value"]["at"].as_u64());
        Ok((times.collect(), answer["more"] == true))
    }

    #[tokio::test(start_paused = true)]
    async fn should_give_the_newest_events_that_fit() {
        let log = log(0);
        for seconds in 1..=20 {
            let name = if seconds % 2 == 0 { "Vote" } else { "Polka" };
            add(&log, name, seconds);
        }
        let cursor = |seconds: u64| Cursor {
            time: seconds * SECOND,
            number: 0,
        };
        let newest: Vec<u64> = (11..=20).rev().collect();
        let votes = json!({"query": "tm.event = 'Vote'"});
        for (params, times, has_more) in [
            (json!({}), newest, true),
            (json!({"maxItems": 2}), vec![20, 19], true),
            (json!({"maxItems": 2, "filter": votes}), vec![20, 18], true),
            (
                json!({"after": cursor(18).to_string()}),
                vec![20, 19],
                false,
            ),
            (json!({"before": cursor(3).to_string()}), vec![2, 1], false),
            (json!({"before": cursor(1).to_string()}), vec![], false),
        ] {
            let answer = ask(&log, params.clone()).await;
            assert_eq!(answer, Ok((times, has_more)), "{params}");
        }
        for params in [
            json!({"after": "zz"}),
            json!({"filter": "tm.event = 'Vote'"}),
            json!({"filter": {"query": "Vote"}}),
        ] {
            assert!(ask(&log, params.clone()).await.is_err(), "{params}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_wait_for_an_event_that_fits() {
        let log = log(0);
        let votes = json!({"filter": {"query": "tm.event = 'Vote'"}});
        assert_eq!(ask(&log, votes.clone()).await, Ok((vec![], false)));
        let (answer, ()) = tokio::join!(ask(&log, votes), async {
            add(&log, "Polka", 1);
            tokio::task::yield_now().await;
            add(&log, "Vote", 2);
        });
        assert_eq!(answer, Ok((vec![2], false)));
    }

    #[test]
    fn should_drop_what_is_old_or_too_much() {
        let times = |log: &EventLog| -> Vec<u64> {
            let state = log.state();
            state
                .items
                .iter()
                .map(|item| item.cursor.time / SECOND)
                .collect()
        };
        let by_age = log(0);
        for seconds in [1, 40, 60, 61] {
            add(&by_age, "Vote", seconds);
        }
        assert_eq!(times(&by_age), [61, 60, 40]);
        let by_size = log(4);
        for seconds in 1..=5 {
            add(&by_size, "Vote", seconds);
        }
        assert_eq!(times(&by_size), [5, 4, 3]);
    }
}
