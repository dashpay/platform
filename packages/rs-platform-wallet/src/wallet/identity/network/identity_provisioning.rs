//! A new identity of the wallet, provisioned by the wallet: the identity index (slot) it takes,
//! held for the attempt, and the keys it registers there, handed to the host's store. A
//! registration, an invitation claim or a creation from the shielded pool then registers the
//! rows unchanged at that slot.
//!
//! The slot is the lowest the wallet knows to be unused: not an identity it stores, not a
//! registration asset lock it tracks and has not consumed (a funded registration that did not
//! finish, which only that slot can resume; a lock rebuilt from the chain, whose slot is not known,
//! keeps none), not one that a registration it sent may still register at, and not a slot a
//! provisioning of this process still holds. It is picked and held under one lock, so two flows
//! provisioning at the same moment never get the same slot, and a slot given back is taken again
//! by the next provisioning, whose identity then fills the gap the abandoned attempt left. Giving
//! a slot back fills nothing by itself: when six or more attempts overlap and only the last registers, a restore from the seed
//! made before the next identity is created stops at the empty slots below it (the search gives
//! up after five in a row). Before its keys are derived the
//! slot is looked up on Platform the way identity discovery looks an index up: a slot an identity
//! is registered at (an identity the wallet no longer stores, one another device of the seed
//! registered, or one an earlier run sent without learning the outcome) stays held and the next is
//! taken. The hold lives in memory only: a stored lease that survives a restart is not kept.
//!
//! A hold ends when provisioning fails or its result is dropped before the keys are stored, when
//! the flow that registers at the slot fails with nothing sent, and when the host gives the slot
//! up without registering ([`IdentityWallet::release_provisioned_identity_slot`]). It stays, for
//! the rest of the process, when the flow succeeds or may have sent something. A registration paid
//! by an asset lock ends it in some more cases ([`IdentityWallet::settle_registration_slot`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use dashcore::OutPoint;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;

use crate::error::PlatformWalletError;
use crate::outbox::kind::AssetLockIdentityCreate;
use crate::outbox::record::OperationState;
use crate::wallet::asset_lock::registration_slot::{
    is_open_registration, refuse_a_used_slot, registration_slot, used_identity_slots,
};
use crate::wallet::core::WalletGeneration;
use crate::wallet::pending_operations::store_error;
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::write_evidence::Written;
use crate::{PaymentDelivery, WalletResult};

use super::identity_handle::IdentityWallet;
use super::master_key_lookup::look_up_by_seed;
use super::new_identity_keys::{
    append_classical_dashpay_keys, new_identity_keys_now, NewIdentityKey, NewIdentityKeys,
    PersistedNewIdentityKey,
};
use super::registration::RegisteredAtSlot;

/// The highest identity index the wallet derives keys at: a hardened child index is below 2^31.
const LAST_IDENTITY_INDEX: u32 = (1 << 31) - 1;

/// The identity slots this wallet's provisioning holds in this process, each with the id of the
/// reservation that took it ([`SlotReservation`]).
#[derive(Debug, Default)]
pub(crate) struct IdentitySlotHolds {
    state: Mutex<HeldSlots>,
}

#[derive(Debug, Default)]
struct HeldSlots {
    held: BTreeMap<u32, u64>,
    next_reservation: u64,
}

impl IdentitySlotHolds {
    /// The holds, also after a panic elsewhere left the lock poisoned: they stay consistent, as
    /// every change is one map insert or remove.
    fn lock(&self) -> MutexGuard<'_, HeldSlots> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Holds the lowest slot not in `used` and not held, for a new reservation.
    fn reserve(self: &Arc<Self>, used: &BTreeSet<u32>) -> WalletResult<SlotReservation> {
        let mut state = self.lock();
        let identity_index = lowest_free_identity_slot(|index| {
            used.contains(&index) || state.held.contains_key(&index)
        })?;
        Ok(self.hold(&mut state, identity_index))
    }

    /// Holds `identity_index` for a new reservation, `None` when it is held already.
    fn reserve_at(self: &Arc<Self>, identity_index: u32) -> Option<SlotReservation> {
        let mut state = self.lock();
        (!state.held.contains_key(&identity_index)).then(|| self.hold(&mut state, identity_index))
    }

    fn hold(self: &Arc<Self>, state: &mut HeldSlots, identity_index: u32) -> SlotReservation {
        let id = state.next_reservation;
        state.next_reservation = state.next_reservation.wrapping_add(1);
        state.held.insert(identity_index, id);
        SlotReservation {
            holds: Arc::clone(self),
            identity_index,
            id,
            armed: true,
        }
    }

    /// Ends the hold on `identity_index`, whoever took it. Returns whether there was one.
    fn release(&self, identity_index: u32) -> bool {
        self.lock().held.remove(&identity_index).is_some()
    }

    /// Ends the hold on `identity_index` only when reservation `id` still has it.
    fn release_reservation(&self, identity_index: u32, id: u64) {
        let mut state = self.lock();
        if state.held.get(&identity_index) == Some(&id) {
            state.held.remove(&identity_index);
        }
    }
}

/// A slot provisioning holds, released when this is dropped unless it was kept
/// ([`Self::keep`]): a provisioning that fails, is cancelled, or whose keys are never stored gives
/// its slot back by itself. It releases only its own hold, so a later reservation of the same slot
/// keeps its own.
#[derive(Debug)]
pub(crate) struct SlotReservation {
    holds: Arc<IdentitySlotHolds>,
    identity_index: u32,
    id: u64,
    armed: bool,
}

impl SlotReservation {
    /// Keeps the hold past this reservation: it then ends only as the module documentation says.
    pub(crate) fn keep(mut self) -> u32 {
        self.armed = false;
        self.identity_index
    }
}

impl Drop for SlotReservation {
    fn drop(&mut self) {
        if self.armed {
            self.holds.release_reservation(self.identity_index, self.id);
        }
    }
}

/// The lowest identity index `is_used` does not take. Refused, as made before anything was
/// dispatched, when every index the wallet derives keys at is taken.
fn lowest_free_identity_slot(is_used: impl Fn(u32) -> bool) -> WalletResult<u32> {
    (0..=LAST_IDENTITY_INDEX)
        .find(|index| !is_used(*index))
        .ok_or_else(|| {
            PlatformWalletError::KeyDerivation(
                "no identity slot is left: the wallet derives identity keys below 2^31".to_string(),
            )
            .before_dispatch()
        })
}

/// A new identity of the wallet, provisioned: the slot the wallet holds for it and the keys it
/// registers there, each with its private key, for the host to store
/// ([`IdentityWallet::persist_provisioned_identity_keys`]).
///
/// Only the wallet that provisioned it stores its keys: it carries that wallet's generation,
/// which no caller outside this crate can set.
#[derive(Debug)]
pub struct ProvisionedIdentityKeys {
    /// The identity index the keys were derived at, which the registration, claim or creation
    /// from the pool registers at.
    pub identity_index: u32,
    /// The keys, in key id order: the ones [`super::new_identity_keys`] decides at
    /// `keys.network_version`, then the classical DashPay pair when it was asked for and the
    /// network takes it. `keys.funding_minimum_credits` covers all of them.
    pub keys: NewIdentityKeys,
    /// Whether the classical DashPay pair is among the keys.
    pub includes_classical_dashpay_keys: bool,
    issuer: Weak<WalletGeneration>,
    reservation: SlotReservation,
}

/// A new identity of the wallet whose keys the host stored: the slot the wallet holds for it and
/// the keys to register there, without their private keys.
#[derive(Debug, Clone)]
pub struct ProvisionedIdentity {
    /// The identity index the keys were derived at.
    pub identity_index: u32,
    /// The keys, in key id order, as [`ProvisionedIdentityKeys::keys`] holds them.
    pub keys: Vec<PersistedNewIdentityKey>,
    /// The protocol version the keys were decided at: the network's.
    pub network_version: u32,
    /// The credits an asset lock funding an identity create with exactly these keys must hold,
    /// by the estimate at `network_version`.
    pub funding_minimum_credits: Credits,
    /// Whether the classical DashPay pair is among the keys.
    pub includes_classical_dashpay_keys: bool,
}

impl IdentityWallet {
    /// Provisions a new identity of this wallet: picks its slot and holds it, then derives the
    /// keys it registers there from the wallet's BIP39 `seed`.
    ///
    /// The slot is the lowest identity index that no identity the wallet stores, no registration
    /// asset lock it tracks and has not consumed, no registration it sent that may still execute,
    /// and no other provisioning holds, and at which Platform holds no identity (`look_up_seed_identity_index`, one proved lookup per MASTER key type;
    /// a slot with an identity stays held and the next is taken). It is picked and held under one
    /// lock, so a concurrent call gets another. The keys are [`new_identity_keys_now`]'s at that
    /// slot: the SDK's post-quantum set where the network admits it (with the two keys for key
    /// exchanges where it has the key exchange contract, protocol version 16 on), the classical
    /// secp256k1 set before. With `with_classical_dashpay_keys`, the classical DashPay pair follows
    /// them where the network takes it (it has no key exchange contract); where it has the
    /// contract, no pair is added, as every create refuses one there. A reclaim of an invitation
    /// passes `false`.
    ///
    /// The hold ends when this call fails or is cancelled, when the result is dropped before
    /// [`Self::persist_provisioned_identity_keys`] keeps it, when the flow that registers at the
    /// slot (`register_identity_with_funding`, `register_from_addresses`, `claim_invitation`,
    /// `shielded_identity_create_from_pool`) fails with nothing sent, or when the host gives it
    /// back ([`Self::release_provisioned_identity_slot`]); otherwise it lasts until the process
    /// ends. A seed of another wallet is refused before any slot is held
    /// ([`PlatformWalletError::SeedMismatch`]), and a lookup Platform does not answer refuses the
    /// call. Every error is marked as made before anything was dispatched.
    pub async fn provision_new_identity_keys(
        &self,
        seed: &[u8; 64],
        with_classical_dashpay_keys: bool,
    ) -> WalletResult<ProvisionedIdentityKeys> {
        self.refuse_a_seed_of_another_wallet(seed)
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let reservation = loop {
            let reservation = self.reserve_next_identity_slot().await?;
            // A failure or a cancellation drops the reservation, which gives the slot back.
            if self
                .slot_is_free_on_platform(seed, reservation.identity_index)
                .await
                .map_err(PlatformWalletError::before_dispatch)?
            {
                break reservation;
            }
            // Registered on Platform already: the slot stays held, and the next is taken.
            reservation.keep();
        };
        let identity_index = reservation.identity_index;
        let (keys, includes_classical_dashpay_keys) = self
            .provisioned_keys_at(seed, identity_index, with_classical_dashpay_keys)
            .await?;
        Ok(ProvisionedIdentityKeys {
            identity_index,
            keys,
            includes_classical_dashpay_keys,
            issuer: Arc::downgrade(self.core.generation()),
            reservation,
        })
    }

    /// Whether Platform holds no identity registered at `identity_index` of the wallet whose
    /// BIP39 seed is `seed`, by the rule identity discovery finds identities by: one proved
    /// lookup for each MASTER key type an identity registered there may carry
    /// (`look_up_seed_identity_index`). An error when a lookup went unanswered and none found an
    /// identity: the slot is then not known to be free.
    async fn slot_is_free_on_platform(
        &self,
        seed: &[u8; 64],
        identity_index: u32,
    ) -> WalletResult<bool> {
        let lookup =
            look_up_by_seed(&self.core.sdk, seed, self.core.sdk.network, identity_index).await?;
        let registered = lookup
            .found
            .first()
            .map(|found| found.identity.id())
            .or(lookup.unverified.first().copied());
        if let Some(identity_id) = registered {
            tracing::info!(
                identity_index,
                %identity_id,
                "an identity is registered at the slot the wallet would provision; another slot \
                 is taken"
            );
            return Ok(false);
        }
        if lookup.too_many_holders {
            // Not known to be free, and asking again would not tell
            tracing::info!(
                identity_index,
                "too many identities hold a key of the slot the wallet would provision; another \
                 slot is taken"
            );
            return Ok(false);
        }
        match lookup.unanswered.into_iter().next() {
            None => Ok(true),
            Some((_, error)) => Err(PlatformWalletError::Sdk(error)),
        }
    }

    async fn provisioned_keys_at(
        &self,
        seed: &[u8; 64],
        identity_index: u32,
        with_classical_dashpay_keys: bool,
    ) -> WalletResult<(NewIdentityKeys, bool)> {
        let network = self.core.sdk.network;
        let keys = new_identity_keys_now(&self.core.sdk, seed, network, identity_index).await?;
        if !with_classical_dashpay_keys {
            return Ok((keys, false));
        }
        append_classical_dashpay_keys(seed, network, identity_index, keys)
    }

    /// Hands each key of `provisioned`, in order, to `persist`, the host's store for a key's
    /// private key, while this handle's wallet is still the one the wallet manager holds
    /// ([`Self::persist_new_identity_keys`], whose rules apply), and returns the provisioned
    /// identity without the private keys, which are wiped as each `persist` returns. Once every
    /// key is stored the slot stays held for the flow that registers there.
    ///
    /// `provisioned` must come from this wallet's [`Self::provision_new_identity_keys`]; keys of
    /// another wallet are refused before any is handed over
    /// ([`PlatformWalletError::KeyDerivation`]), and that wallet's hold ends. A refusal or a
    /// failure `persist` returns ends the slot's hold: nothing was registered at it, and keys
    /// stored before stay where `persist` put them, to be overwritten by the same keys when the
    /// slot is provisioned again.
    pub async fn persist_provisioned_identity_keys(
        &self,
        provisioned: ProvisionedIdentityKeys,
        persist: impl FnMut(&NewIdentityKey) -> Result<(), PlatformWalletError>,
    ) -> WalletResult<ProvisionedIdentity> {
        if !Weak::ptr_eq(&provisioned.issuer, &Arc::downgrade(self.core.generation())) {
            // Dropping `provisioned` gives the slot back to the wallet that holds it.
            return Err(PlatformWalletError::KeyDerivation(format!(
                "the keys of identity index {} were provisioned by another wallet: only the \
                 wallet that provisioned them stores them",
                provisioned.identity_index
            ))
            .before_dispatch());
        }
        let ProvisionedIdentityKeys {
            identity_index,
            keys:
                NewIdentityKeys {
                    keys,
                    network_version,
                    funding_minimum_credits,
                },
            includes_classical_dashpay_keys,
            reservation,
            ..
        } = provisioned;
        // A failure, or a cancellation, drops the reservation, which gives the slot back.
        let keys = self.persist_new_identity_keys(keys, persist).await?;
        reservation.keep();
        Ok(ProvisionedIdentity {
            identity_index,
            keys,
            network_version,
            funding_minimum_credits,
            includes_classical_dashpay_keys,
        })
    }

    /// Gives up the hold [`Self::provision_new_identity_keys`] keeps on `identity_index`, for a
    /// host that provisioned a new identity there and will register nothing at it: the user
    /// cancelled, or a check of the host's own refused the attempt before any registration was
    /// asked for. The next provisioning may then take the slot again, and its identity fills the
    /// gap; the release alone fills nothing (see the module documentation).
    ///
    /// Only the in-memory hold ends: a stored identity or a tracked registration lock at the
    /// slot keeps it by itself, and Platform is asked again before the slot is provisioned. The
    /// host must not call it while a registration, claim or creation from the shielded pool at
    /// the slot may still run, nor after one returned (that flow ends the hold itself when
    /// nothing was sent), nor for a slot it was not given. Returns whether a hold was ended.
    pub fn release_provisioned_identity_slot(&self, identity_index: u32) -> bool {
        self.operations.identity_slots.release(identity_index)
    }

    /// Reserves the lowest free identity slot of this wallet (see
    /// [`Self::provision_new_identity_keys`]) without asking Platform: the slots the wallet's
    /// stored identities, its unconsumed registration locks and the registrations it sent take are
    /// read first, then the slot is picked and held under the holds' lock, so no concurrent call
    /// picks it too. A slot a provisioning holds stays held until it is released, so a stored
    /// identity or a tracked lock that appears between the two steps is at a slot already held.
    pub(crate) async fn reserve_next_identity_slot(&self) -> WalletResult<SlotReservation> {
        let mut used: BTreeSet<u32> = self
            .registrations_that_may_still_land()
            .await
            .map_err(PlatformWalletError::before_dispatch)?
            .iter()
            .map(|sent| sent.identity_index)
            .collect();
        {
            let info = self
                .core
                .ledger()
                .read()
                .await
                .map_err(PlatformWalletError::before_dispatch)?;
            used.extend(used_identity_slots(&info, &self.core.wallet_id));
        }
        self.operations.identity_slots.reserve(&used)
    }

    /// The registrations this wallet sent that may still register an identity: its open ones, and
    /// the ones that were closed with no outcome, because the user gave up on them, while their
    /// lock is not used up. No other registration may take the slot of one.
    ///
    /// A lock's row does not always give the slot: an invitation taken back registers at a slot
    /// its lock was not made for, and after a restart no hold is left to keep it. Another identity
    /// registered there has the same keys, so Platform would refuse the later of the two and
    /// charge its lock.
    async fn registrations_that_may_still_land(
        &self,
    ) -> WalletResult<Vec<AssetLockIdentityCreate>> {
        // Read before the ledger is locked: a store may be the host's.
        let operations = self
            .core
            .outbox
            .summaries(self.core.wallet_id)
            .map_err(store_error)?;
        let info = self.core.ledger().read().await?;
        let can_still_pay = |out_point: &OutPoint| {
            let lock = info.tracked_asset_locks.get(out_point);
            lock.is_some_and(|lock| !lock.status.is_consumed())
        };
        Ok(operations
            .iter()
            .filter_map(|operation| {
                let create = operation.kind.as_ref()?.asset_lock_identity_create()?;
                let may_still_register = match operation.state {
                    Some(OperationState::Abandoned | OperationState::Unattributed { .. }) => {
                        can_still_pay(&create.out_point)
                    }
                    _ => operation.open,
                };
                may_still_register.then(|| create.clone())
            })
            .collect())
    }

    /// Refuses `identity_index` for a registration that may go to any slot, when one this wallet
    /// sent from another lock may still register there
    /// ([`Self::registrations_that_may_still_land`]). `resumed` is the lock that pays, `None` for a
    /// new one: what was sent from that lock registers the same identity.
    ///
    /// Not for a registration lock: it registers only at its own slot
    /// ([`Self::take_slot_for_lock`]), so a refusal there would leave it with none.
    pub(crate) async fn refuse_slot_of_a_sent_registration(
        &self,
        identity_index: u32,
        resumed: Option<&OutPoint>,
    ) -> WalletResult<()> {
        let sent = self.registrations_that_may_still_land().await?;
        let other = sent
            .iter()
            .find(|sent| sent.identity_index == identity_index && Some(&sent.out_point) != resumed);
        other.map_or(Ok(()), |other| {
            Err(PlatformWalletError::InvalidParameter(format!(
                "an earlier registration, paid by asset lock {}, may still register at identity \
                 slot {identity_index}: resume that lock, or start again so that the wallet picks \
                 a free slot",
                other.out_point
            )))
        })
    }

    /// The slot the next provisioning would try first. Holds nothing: it is where a host is offered
    /// to resume a registration lock whose slot is not known.
    pub(crate) fn lowest_free_slot(&self, info: &PlatformWalletInfo) -> WalletResult<u32> {
        let used = used_identity_slots(info, &self.core.wallet_id);
        let holds = self.operations.identity_slots.lock();
        lowest_free_identity_slot(|index| used.contains(&index) || holds.held.contains_key(&index))
    }

    /// Records `identity_index` as the slot of the registration lock at `out_point`, for a resume
    /// at that slot, when the wallet does not know the lock's own ([`registration_slot`]). Does
    /// nothing to any other lock. `seed` is this wallet's.
    ///
    /// Refused, with the lock as it was, when an identity is at the slot, in this wallet or on
    /// Platform, when another registration lock is for it, a registration sent earlier may still
    /// register there or a provisioning holds it, and when Platform does not answer: Platform
    /// charges the lock for a registration with keys that are already registered. A host that
    /// provisioned the slot itself gives it back first
    /// ([`Self::release_provisioned_identity_slot`]); the slot the wallet offers is never a held
    /// one.
    ///
    /// Holds the slot as a provisioning does, so that none running now picks it; the hold ends as
    /// one of those ([`Self::settle_registration_slot`]). A slot that Platform has an identity at,
    /// or may still get one at, stays held, so that the wallet offers another one next.
    ///
    /// Stored before it returns, and before the wallet's own row shows it, so that whatever becomes
    /// of the registration, a restart too, the next resume derives the same keys and no new
    /// identity is given the slot.
    pub(crate) async fn take_slot_for_lock(
        &self,
        out_point: &OutPoint,
        identity_index: u32,
        seed: &[u8; 64],
    ) -> WalletResult<()> {
        let wallet_id = &self.core.wallet_id;
        let needs_a_slot = |info: &PlatformWalletInfo| -> WalletResult<bool> {
            let lock = info
                .tracked_asset_locks
                .get(out_point)
                .ok_or(PlatformWalletError::AssetLockNotTracked(*out_point))?;
            Ok(is_open_registration(lock)
                && registration_slot(lock, &info.identity_manager, wallet_id).is_none())
        };
        if !needs_a_slot(&*self.core.ledger().read().await?)? {
            return Ok(());
        }
        let Some(reservation) = self.operations.identity_slots.reserve_at(identity_index) else {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "identity slot {identity_index} is held for another new identity: resume asset \
                 lock {out_point} at a free slot"
            )));
        };
        let is_free = !self
            .registrations_that_may_still_land()
            .await?
            .iter()
            .any(|sent| sent.identity_index == identity_index)
            // Only a read: a failure of it sent nothing.
            && self
                .slot_is_free_on_platform(seed, identity_index)
                .await
                .map_err(PlatformWalletError::before_dispatch)?;
        if !is_free {
            reservation.keep();
            return Err(PlatformWalletError::InvalidParameter(format!(
                "identity slot {identity_index} is already registered on Platform, or an earlier \
                 registration may still register it: resume asset lock {out_point} at the slot the \
                 wallet offers for it now"
            )));
        }

        // Held through the store, so no other resume of the lock acts between it and the row.
        let mut info = self.core.ledger().write().await?;
        // Another resume may have taken a slot for it meanwhile: the resolver, which checks the
        // recorded slot, then refuses this one unless it is the same.
        if !needs_a_slot(&info)? {
            return Ok(());
        }
        let lock = info
            .tracked_asset_locks
            .get(out_point)
            .ok_or(PlatformWalletError::AssetLockNotTracked(*out_point))?;
        refuse_a_used_slot(&info, wallet_id, lock, identity_index)?;
        let mut with_slot = lock.clone();
        with_slot.identity_index = identity_index;
        self.persister
            .store_registration_slot((&with_slot).into())
            .map_err(|error| {
                PlatformWalletError::Persistence(format!(
                    "the identity slot of asset lock {out_point} was not stored, so its \
                     registration was not resumed: {error}"
                ))
            })?;
        info.tracked_asset_locks.insert(*out_point, with_slot);
        reservation.keep();
        Ok(())
    }

    /// Ends the hold a provisioning keeps on `identity_index` when `result`, the outcome of the
    /// flow that registered at it, is a failure with nothing sent: the slot holds nothing, and the
    /// next provisioning may take it again. A success keeps it (the wallet stores the identity
    /// there), and so does a failure that may have sent something (an identity may exist there)
    /// or that holds an asset lock ([`Self::settle_registration_slot`]). A flow at a slot this
    /// wallet did not provision ends no hold of its own, but one at the slot a concurrent
    /// provisioning holds ends that hold.
    pub(crate) fn settle_identity_slot<T>(&self, identity_index: u32, result: &WalletResult<T>) {
        if let Err(error) = result {
            if error.payment_delivery() == PaymentDelivery::NotSent {
                self.operations.identity_slots.release(identity_index);
            }
        }
    }

    /// [`Self::settle_identity_slot`] for a registration paid by an asset lock, `registered`. A
    /// host that takes an invitation back provisions a slot for every try, so the hold ends in each
    /// other case too where the call left nothing at `identity_index`:
    ///
    /// - it returned the identity an earlier attempt registered at another slot;
    /// - it failed with its lock held, and the lock keeps no slot by itself: an invitation's lock
    ///   registers at any. A registration lock keeps the slot it was made for;
    /// - its lock turned out to be used already.
    ///
    /// A registration sent earlier keeps its own slot without a hold
    /// ([`Self::registrations_that_may_still_land`]).
    pub(crate) async fn settle_registration_slot(
        &self,
        identity_index: u32,
        registered: &WalletResult<Written<RegisteredAtSlot>>,
    ) {
        let left_nothing = match registered {
            Ok(registered) => registered.value.identity_index != identity_index,
            Err(error) => match error.payment_delivery() {
                PaymentDelivery::NotSent => true,
                PaymentDelivery::LockHeld(out_point) => {
                    self.core.ledger().read().await.is_ok_and(|info| {
                        let lock = info.tracked_asset_locks.get(&out_point);
                        !lock.is_some_and(is_open_registration)
                    })
                }
                PaymentDelivery::MaybeSent => matches!(
                    error.dispatched_source(),
                    PlatformWalletError::AssetLockAlreadyConsumed(_)
                ),
            },
        };
        if left_nothing {
            self.operations.identity_slots.release(identity_index);
        }
    }

    /// The slots this wallet's provisioning holds now, lowest first.
    #[cfg(test)]
    pub(crate) fn held_identity_slots(&self) -> Vec<u32> {
        self.operations
            .identity_slots
            .lock()
            .held
            .keys()
            .copied()
            .collect()
    }
}

#[cfg(test)]
mod tests;
