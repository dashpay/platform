//! One call at a time for a request, from its look at the earlier operations until its own is
//! recorded.
//!
//! The look and the record are two steps with network reads between them, so the store's check at
//! the insert is not enough: of two calls for the same request, one could look while the other had
//! recorded nothing yet, and record its own once the other's had executed and was closed. Both
//! would pay.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use super::kind::OperationKind;
use super::record::{Gate, IntentKey, OperationId};
use super::store::OutboxStoreError;
use super::{Outbox, Reservation, ReserveError};
use crate::wallet::platform_wallet::WalletId;

/// What the calls for one request that overlap share.
#[derive(Default)]
struct Turn {
    /// Held by the one that may look and record.
    lock: Arc<AsyncMutex<()>>,
    /// What they recorded, in order.
    recorded: Mutex<Vec<OperationId>>,
}

impl Turn {
    fn recorded(&self) -> MutexGuard<'_, Vec<OperationId>> {
        self.recorded.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The turns of the requests that a call is waiting for or holds.
#[derive(Default)]
pub(super) struct Turns(Mutex<BTreeMap<(WalletId, IntentKey), Arc<Turn>>>);

impl Turns {
    fn of(&self, wallet_id: WalletId, intent_key: &IntentKey) -> Arc<Turn> {
        let mut turns = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        // Those that no call waits for or holds.
        turns.retain(|_, turn| Arc::strong_count(turn) > 1);
        Arc::clone(turns.entry((wallet_id, intent_key.clone())).or_default())
    }
}

/// The right to look at the earlier operations of a request and to record its own. Until this one
/// is used up or dropped, another call for the same request of the wallet waits
/// ([`Outbox::admit`]) or is not admitted ([`Outbox::try_admit`]).
///
/// Only [`Outbox::reserve_admitted`] uses it up, once the operation is recorded: a step that is
/// given one cannot record without it, nor let the next call look before the record exists.
/// Dropped before that (the call failed, or the host cancelled it), it leaves nothing behind.
///
/// It is held over network reads, so it is taken before every other lock and never waited for
/// under one: not under the wallet's lifecycle gate, which a removal waits for. The lock of an
/// operation being resolved, the lifecycle gate and the store's own are taken under it. It is not
/// held while the host signs, nor over the send or the result wait.
///
/// It orders the calls of one [`Outbox`]. Two managers over one store do not wait for each other.
pub(crate) struct Admission {
    wallet_id: WalletId,
    intent_key: IntentKey,
    /// See [`Self::earlier`].
    earlier: Vec<OperationId>,
    turn: Arc<Turn>,
    _held: OwnedMutexGuard<()>,
}

impl Admission {
    /// What a second call for the request must not repeat.
    pub(crate) fn intent_key(&self) -> &IntentKey {
        &self.intent_key
    }

    /// The operations of the request that were open when this call began, or were recorded while
    /// it waited. One may be closed by now, and it still refuses this call if it executed: the
    /// caller asked without knowing of it.
    pub(crate) fn earlier(&self) -> &[OperationId] {
        &self.earlier
    }
}

impl Outbox {
    /// Wait until no other call for the request `intent_key` of the wallet is between its look at
    /// the earlier operations and its record.
    ///
    /// The caller holds neither the wallet's lifecycle gate nor another lock ([`Admission`]).
    pub(crate) async fn admit(
        &self,
        wallet_id: WalletId,
        intent_key: IntentKey,
    ) -> Result<Admission, OutboxStoreError> {
        let turn = self.turns.of(wallet_id, &intent_key);
        // Counted before the open ones are read, so that one recorded in between is in both and
        // not in neither.
        let recorded_before = turn.recorded().len();
        let mut earlier = self.open_operations_of(wallet_id, &intent_key)?;
        let held = Arc::clone(&turn.lock).lock_owned().await;
        for id in turn.recorded().iter().skip(recorded_before) {
            if !earlier.contains(id) {
                earlier.push(*id);
            }
        }
        Ok(Admission {
            wallet_id,
            intent_key,
            earlier,
            turn,
            _held: held,
        })
    }

    /// [`Self::admit`] for a call that does not wait: `None` while another one holds the turn.
    ///
    /// For a request whose turn is held for as long as the network takes: a registration waits
    /// for the ChainLock of the lock that pays for it.
    pub(crate) fn try_admit(
        &self,
        wallet_id: WalletId,
        intent_key: IntentKey,
    ) -> Result<Option<Admission>, OutboxStoreError> {
        let turn = self.turns.of(wallet_id, &intent_key);
        let Ok(held) = Arc::clone(&turn.lock).try_lock_owned() else {
            return Ok(None);
        };
        // Read under the turn, so no call that takes one records an operation in between.
        let earlier = self.open_operations_of(wallet_id, &intent_key)?;
        Ok(Some(Admission {
            wallet_id,
            intent_key,
            earlier,
            turn,
            _held: held,
        }))
    }

    fn open_operations_of(
        &self,
        wallet_id: WalletId,
        intent_key: &IntentKey,
    ) -> Result<Vec<OperationId>, OutboxStoreError> {
        Ok(self
            .open_operations(wallet_id)?
            .into_iter()
            .filter(|record| record.intent_key == *intent_key)
            .map(|record| record.id)
            .collect())
    }

    /// [`Self::reserve`] for the request `admission` was given for. The next call for it is let
    /// in once the operation is recorded, or refused.
    pub(crate) fn reserve_admitted(
        &self,
        admission: Admission,
        kind: OperationKind,
        gates: Vec<Gate>,
    ) -> Result<Reservation, ReserveError> {
        let reservation = self.reserve(
            admission.wallet_id,
            kind,
            admission.intent_key.clone(),
            gates,
        )?;
        admission.turn.recorded().push(reservation.id());
        Ok(reservation)
    }
}
