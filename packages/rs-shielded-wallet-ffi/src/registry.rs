//! Which wallets are open, by alias, and who may touch each one while it opens, runs calls and
//! closes.
//!
//! A wallet's files belong to one manager at a time, so an alias is taken from the first step of
//! opening to the last step of closing:
//!
//! - an alias being opened is reserved, so a second open is refused before it reaches the files;
//! - a call holds its wallet for as long as it runs, and closing waits for the calls under way;
//! - a wallet that did not close cleanly keeps its alias and its manager, so the next close
//!   finishes the job and nothing opens the files meanwhile.
//!
//! It knows nothing of wallets, so its rules are tested without one.

use std::collections::HashMap;
use std::future::Future;
use std::ops::Deref;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::{OwnedRwLockReadGuard, RwLock};

/// What is left of a session once no call uses it: the part that has to be shut down.
pub trait Closable: Send + Sync {
    /// Shut down. After an error the same value is closed again by the next attempt.
    fn close(&self) -> impl Future<Output = Result<(), String>> + Send;
}

enum Slot<S, M> {
    Opening,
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
}

impl<S, M> Default for Registry<S, M> {
    fn default() -> Self {
        Self {
            slots: Mutex::new(HashMap::new()),
        }
    }
}

impl<S: Into<M>, M: Closable> Registry<S, M> {
    /// Every change of the map is one insert or remove, so a panic elsewhere leaves it whole.
    fn slots(&self) -> MutexGuard<'_, HashMap<String, Slot<S, M>>> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Take `alias` for a wallet about to be opened. Dropping the reservation frees it.
    pub fn reserve(&self, alias: &str) -> Result<Reservation<'_, S, M>, String> {
        let mut slots = self.slots();
        if let Some(slot) = slots.get(alias) {
            return Err(match slot {
                Slot::Opening => format!("alias {alias:?} is already being opened"),
                Slot::Open(_) => format!("alias {alias:?} is already open"),
                Slot::Closing => format!("alias {alias:?} is still being closed"),
                Slot::CloseFailed(_) => {
                    format!("alias {alias:?} did not close cleanly: stop it again first")
                }
            });
        }
        slots.insert(alias.to_string(), Slot::Opening);
        Ok(Reservation {
            registry: self,
            alias: alias.to_string(),
            outcome: None,
        })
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
            Some(Slot::Opening) => Err(format!("alias {alias:?} is still being opened")),
            Some(Slot::Closing | Slot::CloseFailed(_)) => {
                Err(format!("alias {alias:?} is being closed"))
            }
            None => Err(format!("unknown alias {alias:?}")),
        }
    }

    /// Close the wallet of `alias`: refuse new calls, wait for those under way, shut down, and
    /// free the alias. `Ok` for an alias that is not open. After an error the alias stays taken
    /// and this may be called again.
    pub async fn close(&self, alias: &str) -> Result<(), String> {
        enum Held<S, M> {
            Session(Arc<Open<S>>),
            Rest(M),
        }
        let held = {
            let mut slots = self.slots();
            match slots.remove(alias) {
                None => return Ok(()),
                Some(Slot::Open(open)) => {
                    slots.insert(alias.to_string(), Slot::Closing);
                    Held::Session(open)
                }
                Some(Slot::CloseFailed(rest)) => {
                    slots.insert(alias.to_string(), Slot::Closing);
                    Held::Rest(rest)
                }
                Some(slot @ (Slot::Opening | Slot::Closing)) => {
                    let doing = match slot {
                        Slot::Opening => "opened",
                        _ => "closed",
                    };
                    slots.insert(alias.to_string(), slot);
                    return Err(format!("alias {alias:?} is still being {doing}"));
                }
            }
        };
        let mut closing = Closing {
            registry: self,
            alias,
            rest: None,
        };
        closing.rest = match held {
            Held::Rest(rest) => Some(rest),
            Held::Session(open) => {
                drop(Arc::clone(&open.calls).write_owned().await);
                // The last reference: no call is left, and the slot gave up its own.
                Arc::into_inner(open).map(|open| open.session.into())
            }
        };
        if let Some(rest) = &closing.rest {
            rest.close().await?;
        }
        // Released before the alias is, so whoever opens it next finds the files free.
        drop(closing.rest.take());
        Ok(())
    }
}

/// An alias taken for a wallet that is being opened.
pub struct Reservation<'a, S, M> {
    registry: &'a Registry<S, M>,
    alias: String,
    outcome: Option<Slot<S, M>>,
}

impl<S, M> Reservation<'_, S, M> {
    /// The wallet opened.
    pub fn open(mut self, session: S) {
        self.outcome = Some(Slot::Open(Arc::new(Open {
            session,
            calls: Arc::new(RwLock::new(())),
        })));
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

/// A close under way. Dropped with something still in `rest`, by an error or a panic, it leaves
/// that for the next attempt.
struct Closing<'a, S, M> {
    registry: &'a Registry<S, M>,
    alias: &'a str,
    rest: Option<M>,
}

impl<S, M> Drop for Closing<'_, S, M> {
    fn drop(&mut self) {
        settle(
            self.registry,
            self.alias,
            self.rest.take().map(Slot::CloseFailed),
        );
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
}

#[cfg(test)]
mod tests;
