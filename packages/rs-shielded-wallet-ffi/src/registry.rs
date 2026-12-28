//! Which wallets are open, by alias, and who may touch each one while it opens, runs calls and
//! closes.
//!
//! A wallet's files belong to one manager at a time, so an alias is taken from the first step of
//! opening to the last step of closing:
//!
//! - an alias being opened is reserved, so a second open is refused before it reaches the files;
//! - a call holds its wallet for as long as it runs, and closing waits for the calls under way;
//! - a wallet that did not close cleanly, or whose close was given up, keeps its alias and what is
//!   left of it, so the next close finishes the job and nothing opens the files meanwhile;
//! - every wallet has an owner, such as one React Native instance, and is there for no other: a call
//!   an old instance left behind does not reach the wallet a new one opened under the same alias;
//! - an owner that goes away leaves its wallets to be closed, those it is still opening included,
//!   and whoever opens such an alias next waits until it is free.
//!
//! It knows nothing of wallets, so its rules are tested without one.

use std::collections::HashMap;
use std::future::Future;
use std::ops::Deref;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::{Notify, OwnedRwLockReadGuard, RwLock};

/// What is left of a session once no call uses it: the part that has to be shut down.
pub trait Closable: Send + Sync {
    /// Shut down. After an error the same value is closed again by the next attempt.
    fn close(&self) -> impl Future<Output = Result<(), String>> + Send;
}

/// Who opens wallets, such as one React Native instance. Each one made is another than all before it,
/// and its clones are the same one.
#[derive(Clone, Default)]
pub struct Owner {
    /// It went away: it opens nothing any more, and what it was opening is closed. Only the registry
    /// reads and writes it, under the lock of its slots, which orders the accesses.
    gone: Arc<AtomicBool>,
}

impl Owner {
    fn is(&self, other: &Owner) -> bool {
        Arc::ptr_eq(&self.gone, &other.gone)
    }

    fn is_gone(&self) -> bool {
        self.gone.load(Ordering::Relaxed)
    }
}

enum Slot<S, M> {
    Opening {
        owner: Owner,
    },
    Open(Arc<Open<S>>),
    /// The close under way owns what the slot held.
    Closing,
    CloseFailed(Held<S, M>),
}

struct Open<S> {
    owner: Owner,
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

type Slots<S, M> = HashMap<String, Slot<S, M>>;

pub struct Registry<S, M> {
    slots: Mutex<Slots<S, M>>,
    /// Told whenever an alias is settled or an owner goes away.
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
    fn slots(&self) -> MutexGuard<'_, Slots<S, M>> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Take `alias` for a wallet `owner` is about to open, once a close under way is done. Dropping
    /// the reservation frees it.
    pub async fn reserve(
        &self,
        alias: &str,
        owner: &Owner,
    ) -> Result<Reservation<'_, S, M>, String> {
        loop {
            // Listening before looking, so a change in between is not missed.
            let mut settled = std::pin::pin!(self.settled.notified());
            settled.as_mut().enable();
            {
                let mut slots = self.slots();
                if owner.is_gone() {
                    return Err(format!(
                        "the owner that was to open alias {alias:?} is gone"
                    ));
                }
                match slots.get(alias) {
                    None => {
                        let opening = Slot::Opening {
                            owner: owner.clone(),
                        };
                        slots.insert(alias.to_string(), opening);
                        return Ok(Reservation {
                            registry: self,
                            alias: alias.to_string(),
                            owner: owner.clone(),
                            entered: false,
                            outcome: None,
                        });
                    }
                    Some(Slot::Opening { owner }) if !owner.is_gone() => {
                        return Err(format!("alias {alias:?} is already being opened"));
                    }
                    Some(Slot::Open(_)) => return Err(format!("alias {alias:?} is already open")),
                    Some(Slot::CloseFailed(_)) => {
                        return Err(format!(
                            "alias {alias:?} did not close cleanly: stop it again first"
                        ));
                    }
                    Some(Slot::Closing | Slot::Opening { .. }) => {}
                }
            }
            settled.await;
        }
    }

    /// Start a call on the wallet `owner` has open under `alias`.
    pub fn call(&self, alias: &str, owner: &Owner) -> Result<Call<S>, String> {
        match self.slots().get(alias) {
            Some(Slot::Open(open)) if open.owner.is(owner) => {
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
            Some(Slot::Open(_)) | None => Err(format!("unknown alias {alias:?}")),
        }
    }

    /// Begin to close the wallet `owner` has open under `alias`: from here on new calls are refused.
    /// `None` when it has none. One that did not close cleanly may be closed by anyone, because its
    /// owner may be gone. The close is done by [`Closing::finish`].
    pub fn start_close(
        &self,
        alias: &str,
        owner: &Owner,
    ) -> Result<Option<Closing<'_, S, M>>, String> {
        let mut slots = self.slots();
        if matches!(slots.get(alias), Some(Slot::Open(open)) if !open.owner.is(owner)) {
            return Ok(None);
        }
        let held = match slots.remove(alias) {
            None => return Ok(None),
            Some(Slot::Open(open)) => Held::Session(open),
            Some(Slot::CloseFailed(held)) => held,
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

    /// `owner` goes away. Returns the closes of its open wallets, to be finished in the background;
    /// new calls on them are refused from here on. A wallet it is still opening is closed by the
    /// reservation.
    pub fn abandon(&self, owner: &Owner) -> Vec<Closing<'_, S, M>> {
        let mut closing = Vec::new();
        let mut slots = self.slots();
        owner.gone.store(true, Ordering::Relaxed);
        for (alias, slot) in slots.iter_mut() {
            if !matches!(slot, Slot::Open(open) if open.owner.is(owner)) {
                continue;
            }
            if let Slot::Open(open) = std::mem::replace(slot, Slot::Closing) {
                closing.push(Closing {
                    registry: self,
                    alias: alias.clone(),
                    held: Some(Held::Session(open)),
                });
            }
        }
        drop(slots);
        // An open of this owner that waits for an alias has to stop waiting.
        self.settled.notify_waiters();
        closing
    }
}

/// An alias taken for a wallet that is being opened.
pub struct Reservation<'a, S, M> {
    registry: &'a Registry<S, M>,
    alias: String,
    owner: Owner,
    /// The alias already holds the wallet, and is not the reservation's to settle any more.
    entered: bool,
    outcome: Option<Slot<S, M>>,
}

impl<'a, S: Into<M>, M: Closable> Reservation<'a, S, M> {
    /// The wallet opened. Returns its close when its owner went away meanwhile.
    pub fn open(mut self, session: S) -> Option<Closing<'a, S, M>> {
        let open = Arc::new(Open {
            owner: self.owner.clone(),
            session,
            calls: Arc::new(RwLock::new(())),
        });
        // Decided and entered under one lock: an owner that goes away finds the wallet either
        // still opening or open. The slot or the close gets the only reference: a close that starts
        // as soon as the lock is free must not find another one left here.
        let mut slots = self.registry.slots();
        let (slot, held) = if self.owner.is_gone() {
            (Slot::Closing, Some(Held::Session(open)))
        } else {
            (Slot::Open(open), None)
        };
        slots.insert(self.alias.clone(), slot);
        drop(slots);
        self.entered = true;
        held.map(|held| Closing {
            registry: self.registry,
            alias: self.alias.clone(),
            held: Some(held),
        })
    }

    /// The wallet did not open, and what was started for it did not close cleanly either.
    pub fn close_failed(mut self, rest: M) {
        self.outcome = Some(Slot::CloseFailed(Held::Rest(rest)));
    }
}

impl<S, M> Drop for Reservation<'_, S, M> {
    fn drop(&mut self) {
        if !self.entered {
            settle(self.registry, &self.alias, self.outcome.take());
        }
    }
}

/// What a close still has to shut down.
enum Held<S, M> {
    Session(Arc<Open<S>>),
    Rest(M),
}

/// A close under way. Dropped before it is finished, by an error, a panic or a cancelled task, it
/// leaves what it still holds for the next attempt.
pub struct Closing<'a, S, M> {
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
        self.held = match self.held.take() {
            Some(Held::Session(open)) => Some(match Arc::try_unwrap(open) {
                Ok(open) => Held::Rest(open.session.into()),
                Err(open) => Held::Session(open),
            }),
            held => held,
        };
        match &self.held {
            Some(Held::Rest(rest)) => rest.close().await?,
            Some(Held::Session(_)) => return Err("a call still uses the wallet".into()),
            None => {}
        }
        // Released before the alias is, so whoever opens it next finds the files free.
        drop(self.held.take());
        Ok(())
    }
}

impl<S, M> Drop for Closing<'_, S, M> {
    fn drop(&mut self) {
        let left = self.held.take().map(Slot::CloseFailed);
        settle(self.registry, &self.alias, left);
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
