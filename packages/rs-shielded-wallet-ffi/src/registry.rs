//! Which wallets are open, by alias, and who may touch each one while it opens, runs calls and
//! closes.
//!
//! A wallet's files belong to one manager at a time, so an alias is taken from the first step of
//! opening to the last step of closing:
//!
//! - an alias being opened is reserved, so a second open is refused before it reaches the files;
//! - a call holds its wallet for as long as it runs, and closing waits for the calls under way;
//! - a wallet that did not close cleanly keeps its alias and its manager, so the next close
//!   finishes the job and nothing opens the files meanwhile;
//! - an owner that goes away gives its wallet up without waiting, and whoever opens the alias next
//!   waits until it is free.
//!
//! It knows nothing of wallets, so its rules are tested without one.

use std::collections::HashMap;
use std::future::Future;
use std::ops::Deref;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::{Notify, OwnedRwLockReadGuard, RwLock};

/// What is left of a session once no call uses it: the part that has to be shut down.
pub trait Closable: Send + Sync {
    /// Shut down. After an error the same value is closed again by the next attempt.
    fn close(&self) -> impl Future<Output = Result<(), String>> + Send;
}

enum Slot<S, M> {
    Opening {
        /// Given up before it was open: it is closed as soon as it is.
        given_up: bool,
    },
    Open(Arc<Open<S>>),
    /// The close under way owns what the slot held.
    Closing,
    CloseFailed(M),
}

struct Open<S> {
    session: S,
    /// Read-held by every call under way. Closing takes the write side to wait for them.
    calls: Arc<RwLock<()>>,
}

/// A call on an open wallet. The wallet does not close before this is dropped.
pub struct Call<S> {
    // Dropped before `_under_way`, so once closing has waited for the calls it holds the last
    // reference.
    open: Arc<Open<S>>,
    _under_way: OwnedRwLockReadGuard<()>,
}

impl<S> Deref for Call<S> {
    type Target = S;

    fn deref(&self) -> &S {
        &self.open.session
    }
}

pub struct Registry<S, M> {
    slots: Mutex<HashMap<String, Slot<S, M>>>,
    /// Told whenever an alias is settled.
    settled: Notify,
}

impl<S, M> Default for Registry<S, M> {
    fn default() -> Self {
        Self {
            slots: Mutex::new(HashMap::new()),
            settled: Notify::new(),
        }
    }
}

impl<S: Into<M>, M: Closable> Registry<S, M> {
    /// Every change of the map is one insert or remove, so a panic elsewhere leaves it whole.
    fn slots(&self) -> MutexGuard<'_, HashMap<String, Slot<S, M>>> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Take `alias` for a wallet about to be opened, once a close under way is done. Dropping the
    /// reservation frees it.
    pub async fn reserve(&self, alias: &str) -> Result<Reservation<'_, S, M>, String> {
        loop {
            // Listening before looking, so a close that ends in between is not missed.
            let mut settled = std::pin::pin!(self.settled.notified());
            settled.as_mut().enable();
            {
                let mut slots = self.slots();
                match slots.get(alias) {
                    None => {
                        slots.insert(alias.to_string(), Slot::Opening { given_up: false });
                        return Ok(Reservation {
                            registry: self,
                            alias: alias.to_string(),
                            outcome: None,
                        });
                    }
                    Some(Slot::Opening { given_up: false }) => {
                        return Err(format!("alias {alias:?} is already being opened"));
                    }
                    Some(Slot::Open(_)) => return Err(format!("alias {alias:?} is already open")),
                    Some(Slot::CloseFailed(_)) => {
                        return Err(format!(
                            "alias {alias:?} did not close cleanly: stop it again first"
                        ));
                    }
                    Some(Slot::Closing | Slot::Opening { given_up: true }) => {}
                }
            }
            settled.await;
        }
    }

    /// Start a call on the open wallet of `alias`.
    pub fn call(&self, alias: &str) -> Result<Call<S>, String> {
        match self.slots().get(alias) {
            Some(Slot::Open(open)) => {
                let under_way = Arc::clone(&open.calls)
                    .try_read_owned()
                    .map_err(|_| format!("alias {alias:?} is being closed"))?;
                Ok(Call {
                    open: Arc::clone(open),
                    _under_way: under_way,
                })
            }
            Some(Slot::Opening { .. }) => Err(format!("alias {alias:?} is still being opened")),
            Some(Slot::Closing | Slot::CloseFailed(_)) => {
                Err(format!("alias {alias:?} is being closed"))
            }
            None => Err(format!("unknown alias {alias:?}")),
        }
    }

    /// Begin to close the wallet of `alias`: from here on new calls are refused. `None` for an alias
    /// that is not open. The close is done by [`Closing::finish`].
    pub fn start_close(&self, alias: &str) -> Result<Option<Closing<'_, S, M>>, String> {
        let mut slots = self.slots();
        let held = match slots.remove(alias) {
            None => return Ok(None),
            Some(Slot::Open(open)) => Held::Session(open),
            Some(Slot::CloseFailed(rest)) => Held::Rest(rest),
            Some(slot @ (Slot::Opening { .. } | Slot::Closing)) => {
                let doing = match slot {
                    Slot::Opening { .. } => "opened",
                    _ => "closed",
                };
                slots.insert(alias.to_string(), slot);
                return Err(format!("alias {alias:?} is still being {doing}"));
            }
        };
        slots.insert(alias.to_string(), Slot::Closing);
        Ok(Some(Closing {
            registry: self,
            alias: alias.to_string(),
            held: Some(held),
        }))
    }

    /// Give the wallet of `alias` up, for an owner that will not come back to it. The returned close
    /// is to be finished in the background. A wallet still being opened is closed by its opener.
    pub fn give_up(&self, alias: &str) -> Option<Closing<'_, S, M>> {
        if let Some(Slot::Opening { given_up }) = self.slots().get_mut(alias) {
            *given_up = true;
            return None;
        }
        // An `Err` is a close under way, which does the same.
        self.start_close(alias).ok().flatten()
    }
}

/// An alias taken for a wallet that is being opened.
pub struct Reservation<'a, S, M> {
    registry: &'a Registry<S, M>,
    alias: String,
    outcome: Option<Slot<S, M>>,
}

impl<'a, S: Into<M>, M: Closable> Reservation<'a, S, M> {
    /// The wallet opened. Returns its close when it was given up meanwhile.
    pub fn open(mut self, session: S) -> Option<Closing<'a, S, M>> {
        let open = Arc::new(Open {
            session,
            calls: Arc::new(RwLock::new(())),
        });
        let mut slots = self.registry.slots();
        if matches!(
            slots.get(&self.alias),
            Some(Slot::Opening { given_up: true })
        ) {
            slots.insert(self.alias.clone(), Slot::Closing);
            drop(slots);
            let closing = Closing {
                registry: self.registry,
                alias: self.alias.clone(),
                held: Some(Held::Session(open)),
            };
            // The alias is the close's to settle now.
            self.outcome = Some(Slot::Closing);
            return Some(closing);
        }
        drop(slots);
        self.outcome = Some(Slot::Open(open));
        None
    }

    /// The wallet did not open, and what was started for it did not close cleanly either.
    pub fn close_failed(mut self, rest: M) {
        self.outcome = Some(Slot::CloseFailed(rest));
    }
}

impl<S, M> Drop for Reservation<'_, S, M> {
    fn drop(&mut self) {
        settle(self.registry, &self.alias, self.outcome.take());
    }
}

enum Held<S, M> {
    Session(Arc<Open<S>>),
    Rest(M),
}

/// A close under way. Dropped before it is finished, by an error or a panic, it leaves what it still
/// holds for the next attempt.
pub struct Closing<'a, S: Into<M>, M> {
    registry: &'a Registry<S, M>,
    alias: String,
    held: Option<Held<S, M>>,
}

impl<S: Into<M>, M: Closable> Closing<'_, S, M> {
    /// Wait for the calls under way, shut down, and free the alias. After an error the alias stays
    /// taken, and the wallet can be closed again.
    pub async fn finish(mut self) -> Result<(), String> {
        if let Some(Held::Session(open)) = &self.held {
            let calls = Arc::clone(&open.calls);
            drop(calls.write_owned().await);
        }
        self.held = self.held.take().and_then(Held::into_rest).map(Held::Rest);
        if let Some(Held::Rest(rest)) = &self.held {
            rest.close().await?;
        }
        // Released before the alias is, so whoever opens it next finds the files free.
        drop(self.held.take());
        Ok(())
    }
}

impl<S: Into<M>, M> Held<S, M> {
    /// The part to shut down. `None` while a call still uses the session.
    fn into_rest(self) -> Option<M> {
        match self {
            Held::Session(open) => Arc::into_inner(open).map(|open| open.session.into()),
            Held::Rest(rest) => Some(rest),
        }
    }
}

impl<S: Into<M>, M> Drop for Closing<'_, S, M> {
    fn drop(&mut self) {
        let rest = self.held.take().and_then(Held::into_rest);
        settle(self.registry, &self.alias, rest.map(Slot::CloseFailed));
    }
}

/// Replace what `alias` holds, or free it.
fn settle<S, M>(registry: &Registry<S, M>, alias: &str, slot: Option<Slot<S, M>>) {
    let mut slots = registry
        .slots
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    match slot {
        Some(slot) => slots.insert(alias.to_string(), slot),
        None => slots.remove(alias),
    };
    drop(slots);
    registry.settled.notify_waiters();
}

#[cfg(test)]
mod tests;
