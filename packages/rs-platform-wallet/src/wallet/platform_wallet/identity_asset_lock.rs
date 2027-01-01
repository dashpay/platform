//! A registration and a top-up of an identity paid by an asset lock, as pending operations: what
//! tells the outcome of each, and what writes that outcome to the wallet.
//!
//! The SDK gives no generic answer for a transition an asset lock pays for, so without a receipt
//! only proved reads of the lock's outpoint, and of the identity a registration creates, decide.

use dash_sdk::platform::transition::outcome::asset_lock_records_paid_failure;
use dash_sdk::platform::Fetch;
use dash_sdk::query_types::IdentityBalance;
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::KeyID;
use dpp::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;

use super::*;
use crate::changeset::{KeyWithBreadcrumb, Merge, PersistenceCapabilities};
use crate::outbox::kind::{
    ApplyError, AssetLockIdentityCreate, AssetLockIdentityTopUp, Attribution, DurablyApplied,
    Evidence,
};
use crate::outbox::record::{Attempt, DispatchState, OperationState, PendingOperation};
use crate::wallet::asset_lock::unfinished::{OutpointRead, RegisteredIdentity};
use crate::wallet::identity::state::managed_identity::key_storage::IdentityStatus;
use crate::wallet::identity::state::manager::NewIdentityKeyOrigin;
use crate::BlockTime;

impl PlatformWallet {
    /// Whether `evidence` shows that the registration the record holds executed.
    ///
    /// The identity's id follows from the lock's outpoint, so an identity under it was created by
    /// a transition this lock paid for. The key of an own lock comes from the wallet's seed, so
    /// that was this wallet, here or in another installation. The key of an invitation's lock is
    /// in its link, so there the identity's keys tell who created it.
    ///
    /// Without the identity, only a lock proved used up shows that the registration can no longer
    /// execute, and only when the identity was read no earlier than that: it may have been created
    /// between the two reads. A lock that holds a rest shows it too when it records that this very
    /// registration failed and was charged to it, in every attempt that was sent; when only some of
    /// them did, the lock can still pay for another one. Otherwise a lock that is untouched or holds
    /// a rest can still pay, and on a network that does not serve the read of the lock nothing but
    /// the identity shows anything.
    pub(crate) async fn attribute_asset_lock_identity_create(
        &self,
        create: &AssetLockIdentityCreate,
        record: &PendingOperation,
        evidence: Evidence<'_>,
    ) -> Attribution {
        let Some(signed) = signed_keys(create, record) else {
            return Attribution::Unknown;
        };
        match evidence {
            Evidence::WaitProof { result, metadata } => {
                let (id, keys) = match result {
                    // Before protocol version 16.
                    StateTransitionProofResult::VerifiedIdentity(identity) => {
                        (identity.id(), identity.public_keys())
                    }
                    StateTransitionProofResult::VerifiedCreatedIdentity(created) => {
                        (created.id, &created.loaded_public_keys)
                    }
                    _ => return Attribution::Unknown,
                };
                if id != create.identity_id() {
                    return Attribution::Unknown;
                }
                attribute_identity(create, &signed, keys, metadata.height)
            }
            // The SDK reads no asset lock, so it never finds this one consumed.
            Evidence::GatesConsumed { .. } => Attribution::Unknown,
            Evidence::NoGenericAnswer => {
                let lock = self.asset_locks().read_outpoint(&create.out_point).await;
                self.attribute_from_lock(create, record, &signed, lock)
                    .await
            }
        }
    }

    /// Whether the registration `create` of `record`, signed with the keys `signed`, executed, now
    /// that a read of its lock gave `lock`.
    async fn attribute_from_lock(
        &self,
        create: &AssetLockIdentityCreate,
        record: &PendingOperation,
        signed: &[IdentityPublicKeyInCreation],
        lock: OutpointRead,
    ) -> Attribution {
        let used_up_at = match lock {
            OutpointRead::Proved {
                state: StoredAssetLockInfo::FullyConsumed,
                height,
                ..
            } => Some(height),
            OutpointRead::Proved { state, height, .. } => {
                return attribute_charges(record, &state, height)
            }
            OutpointRead::Failed => return Attribution::Unknown,
            OutpointRead::NotServed => None,
        };
        match self
            .identity()
            .registered_identity(&create.out_point, used_up_at.unwrap_or(0))
            .await
        {
            RegisteredIdentity::Found(identity, block_time) => {
                attribute_identity(create, signed, identity.public_keys(), block_time.height)
            }
            RegisteredIdentity::Absent if used_up_at.is_some() => Attribution::NotLanded,
            RegisteredIdentity::Absent | RegisteredIdentity::Unknown(_) => Attribution::Unknown,
        }
    }

    /// Write the outcome of the registration `create` to the wallet's state: the identity it
    /// created, at the slot it was signed for, and its lock as used.
    ///
    /// A failed store, an identity that could not be read and signed bytes this build cannot read
    /// are errors, and the record stays open to be applied again. An identity the wallet cannot
    /// hold at that slot is not one: that does not pass, and the open record would keep every other
    /// registration refused. The lock is recorded as used all the same.
    ///
    /// A registration that failed and paid for it leaves the lock with the rest of its value, to be
    /// resumed. Platform uses a lock up with the last charge it takes, though, whatever is left of
    /// it: that one is recorded as used when a proved read made now shows it, and refused when it is
    /// next resumed otherwise.
    ///
    /// `_lifecycle` is the lifecycle gate of the wallet's generation, held by the caller.
    pub(crate) async fn apply_asset_lock_identity_create_outcome(
        &self,
        create: &AssetLockIdentityCreate,
        record: &PendingOperation,
        outcome: &OperationState,
        _lifecycle: &RwLockReadGuard<'_, ()>,
    ) -> Result<DurablyApplied, ApplyError> {
        let registered = match outcome {
            OperationState::Landed { height, .. } => {
                let signed = signed_keys(create, record)
                    .ok_or_else(|| ApplyError::Handler(Box::new(signed_keys_unreadable())))?;
                let (identity, block_time) = self.landed_identity(create, *height).await?;
                Some((signed, identity, block_time))
            }
            OperationState::CannotLand { .. } | OperationState::Unattributed { .. } => None,
            OperationState::FailedPaid { .. } => {
                match self.asset_locks().read_outpoint(&create.out_point).await {
                    OutpointRead::Proved {
                        state: StoredAssetLockInfo::FullyConsumed,
                        ..
                    } => None,
                    OutpointRead::Proved {
                        state:
                            StoredAssetLockInfo::NotPresent | StoredAssetLockInfo::PartiallyConsumed(_),
                        ..
                    }
                    | OutpointRead::Failed
                    | OutpointRead::NotServed => return Ok(DurablyApplied::nothing_to_store()),
                }
            }
            OperationState::Abandoned => return Ok(DurablyApplied::nothing_to_store()),
            // Not outcomes: nothing to write, and nothing to close.
            OperationState::Recorded
            | OperationState::Dispatched
            | OperationState::AttemptFailedPaid { .. } => return Err(ApplyError::NotStored),
        };
        // Held until both are stored, so no other write of either comes in between.
        let mut info = self
            .core()
            .write_info()
            .await
            .map_err(|_| ApplyError::WalletRemoved)?;
        let identity = match registered {
            Some((signed, identity, block_time)) => {
                self.take_in_created_identity(&mut info, create, &signed, &identity, block_time)?
            }
            None => None,
        };
        let lock = self
            .asset_locks()
            .consume_used_lock(&mut info, &create.out_point);
        store_identity_and_lock(self.persister(), identity, lock)
    }

    /// The identity the registration `create`, which landed by `height`, created.
    ///
    /// Only an answer without it has to come from `height` or later: no block before the one that
    /// registered the identity proves it present, so an answer that has it shows the registration,
    /// and the wallet dates what it takes in by the block of that answer.
    async fn landed_identity(
        &self,
        create: &AssetLockIdentityCreate,
        height: u64,
    ) -> Result<(Identity, BlockTime), ApplyError> {
        let source = match self
            .identity()
            .registered_identity(&create.out_point, height)
            .await
        {
            RegisteredIdentity::Found(identity, block_time) => return Ok((identity, block_time)),
            RegisteredIdentity::Absent => dash_sdk::Error::Generic(format!(
                "the identity is proved absent, though its registration landed by height {height}"
            )),
            RegisteredIdentity::Unknown(error) => error,
        };
        Err(ApplyError::Handler(Box::new(
            PlatformWalletError::IdentityLookupFailed {
                identity_id: create.identity_id(),
                source,
            },
        )))
    }

    /// Hold `identity`, which the lock of `create` paid for, at the slot of `create`. Returns what
    /// to store of it, or `None` when it is not taken in.
    ///
    /// There is no seed here to derive the slot's keys from, so only the keys the registration
    /// signed show that the slot is the identity's. One that holds none of them was created by
    /// another installation, perhaps at another slot: a discovery scan finds which.
    fn take_in_created_identity(
        &self,
        info: &mut PlatformWalletInfo,
        create: &AssetLockIdentityCreate,
        signed: &[IdentityPublicKeyInCreation],
        identity: &Identity,
        block_time: BlockTime,
    ) -> Result<Option<PlatformWalletChangeSet>, ApplyError> {
        let identity_id = identity.id();
        let slot = create.identity_index;
        let not_taken_in = |reason: &dyn std::fmt::Display| {
            tracing::warn!(outpoint = %create.out_point, %identity_id, slot, %reason,
                "the identity an asset lock registered is not added to the wallet");
        };
        let key_origin = NewIdentityKeyOrigin::DerivedAtKeyId {
            seed_verified: create.seed_verified.clone(),
        };
        let mut holds_a_signed_key = false;
        let mut without_breadcrumb = Vec::new();
        let manager = &mut info.identity_manager;
        let keys =
            manager
                .keys_to_store_with(identity)
                .into_values()
                .map(|key| {
                    let is_signed = signed.iter().any(|signed| is_same_key(signed, &key));
                    holds_a_signed_key |= is_signed;
                    let breadcrumb = (is_signed && key_origin.takes_a_breadcrumb(&key))
                        .then_some((self.wallet_id(), slot, key.id()));
                    if is_signed && breadcrumb.is_none() {
                        without_breadcrumb.push(key.id());
                    }
                    KeyWithBreadcrumb { key, breadcrumb }
                })
                .collect();
        if !holds_a_signed_key {
            not_taken_in(&"it holds none of the keys the wallet signed for");
            return Ok(None);
        }
        if let Err(error) = manager.take_into_wallet(identity, slot, self.wallet_id()) {
            not_taken_in(&error);
            return Ok(None);
        }
        let managed = manager.managed_identity_mut(&identity_id).ok_or_else(|| {
            ApplyError::Handler(Box::new(PlatformWalletError::IdentityNotFound(identity_id)))
        })?;
        managed.status = IdentityStatus::Active;
        if !without_breadcrumb.is_empty() {
            tracing::warn!(outpoint = %create.out_point, %identity_id, slot,
                key_ids = ?without_breadcrumb,
                "keys of a registered identity were not checked against the wallet's seed when it \
                 was signed; they are stored without a derivation breadcrumb");
        }
        Ok(Some(
            managed.fold_fetched_identity_keys(identity, keys, block_time),
        ))
    }

    /// Whether `evidence` shows that the top-up `top_up` executed.
    ///
    /// A top-up leaves nothing on Platform that names it: the identity's balance changes with every
    /// other transition too. So only its lock decides, and only when it is proved used up. One of
    /// the wallet's own that held all its value before the first send was then used by this top-up.
    /// Of any other, something else may have used it. The block result of the top-up is the stronger
    /// proof, and the engine looks for it before it asks here.
    pub(crate) async fn attribute_asset_lock_identity_top_up(
        &self,
        top_up: &AssetLockIdentityTopUp,
        evidence: Evidence<'_>,
    ) -> Attribution {
        match evidence {
            // It proves the identity's balance, whatever changed it. The engine asks for the block
            // result next, and when there is none, this kind for the lock.
            Evidence::WaitProof { .. } => Attribution::Unknown,
            // The SDK reads no asset lock, so it never finds this one consumed.
            Evidence::GatesConsumed { .. } => Attribution::Unknown,
            Evidence::NoGenericAnswer => {
                let lock = self.asset_locks().read_outpoint(&top_up.out_point).await;
                self.attribute_top_up_from_lock(top_up, lock).await
            }
        }
    }

    /// Whether the top-up `top_up` executed, now that a read of its lock gave `lock`.
    ///
    /// A lock that still holds value can still pay, and a network that does not serve the read of
    /// it has nothing more to say. Neither changes by asking again, unlike a read that failed.
    async fn attribute_top_up_from_lock(
        &self,
        top_up: &AssetLockIdentityTopUp,
        lock: OutpointRead,
    ) -> Attribution {
        match lock {
            OutpointRead::Proved {
                state: StoredAssetLockInfo::FullyConsumed,
                height,
                ..
            } => attribute_used_lock(top_up, height),
            OutpointRead::Proved {
                state: StoredAssetLockInfo::NotPresent | StoredAssetLockInfo::PartiallyConsumed(_),
                height,
                ..
            } => Attribution::CannotTell {
                read_at_height: height,
            },
            OutpointRead::Failed => Attribution::Unknown,
            // That the network refuses the read is no proof that it answers at all. The balance,
            // read again when the record is closed, shows that it does, and at which height.
            OutpointRead::NotServed => {
                match IdentityBalance::fetch_with_metadata(self.sdk(), top_up.identity_id, None)
                    .await
                {
                    Ok((Some(_), metadata)) => Attribution::CannotTell {
                        read_at_height: metadata.height,
                    },
                    Ok((None, _)) => Attribution::Unknown,
                    Err(error) => {
                        tracing::debug!(outpoint = %top_up.out_point, identity = %top_up.identity_id,
                            %error, "the balance of a topped up identity could not be read");
                        Attribution::Unknown
                    }
                }
            }
        }
    }

    /// Write the outcome of the top-up `top_up` to the wallet's state: the identity's balance, if
    /// the wallet holds the identity, then its lock as used.
    ///
    /// Each is stored durably before the next one is touched, and a failed one is an error: the
    /// record stays open and both are written again. A stop in between leaves a record whose
    /// outcome is known, and the same happens.
    ///
    /// A top-up whose outcome nothing proved may not have executed, and its lock then still holds
    /// the value: the lock is recorded as used only when a proved read made now shows it. Otherwise
    /// its row stays as it is, and the user can resume it. A node behind the block the outcome was
    /// read at may not know yet that the lock is used, so its word that it is not is asked for
    /// again later.
    pub(crate) async fn apply_asset_lock_identity_top_up_outcome(
        &self,
        top_up: &AssetLockIdentityTopUp,
        outcome: &OperationState,
        lifecycle: &RwLockReadGuard<'_, ()>,
    ) -> Result<DurablyApplied, ApplyError> {
        match outcome {
            OperationState::Landed { .. } => {
                self.apply_identity_balance_outcome(&top_up.identity_id, outcome, lifecycle)
                    .await?;
            }
            // The lock is read first: the balance stored beside a used one must come from a block
            // no older than the one that proves it used.
            OperationState::Unattributed { consumed_by_height } => {
                let not_read = |why: &str| {
                    let error = dash_sdk::Error::Generic(format!(
                        "whether asset lock {} is used up could not be read{why}",
                        top_up.out_point
                    ));
                    ApplyError::Handler(Box::new(error.into()))
                };
                let used_by = match self.asset_locks().read_outpoint(&top_up.out_point).await {
                    OutpointRead::Proved {
                        state: StoredAssetLockInfo::FullyConsumed,
                        height,
                        ..
                    } => Some(height),
                    OutpointRead::Proved {
                        state:
                            StoredAssetLockInfo::NotPresent | StoredAssetLockInfo::PartiallyConsumed(_),
                        height,
                        ..
                    } if height < *consumed_by_height => {
                        return Err(not_read(": the node asked is behind the outcome"))
                    }
                    OutpointRead::Proved { .. } | OutpointRead::NotServed => None,
                    OutpointRead::Failed => return Err(not_read("")),
                };
                let no_older_than = OperationState::Unattributed {
                    consumed_by_height: used_by
                        .map_or(*consumed_by_height, |used| used.max(*consumed_by_height)),
                };
                let applied = self
                    .apply_identity_balance_outcome(&top_up.identity_id, &no_older_than, lifecycle)
                    .await?;
                if used_by.is_none() {
                    return Ok(applied);
                }
            }
            // Something else used the lock up.
            OperationState::CannotLand { .. } => {}
            // Platform charges a lock only for a registration.
            OperationState::FailedPaid { .. } | OperationState::Abandoned => {
                return Ok(DurablyApplied::nothing_to_store())
            }
            // Not outcomes: nothing to write, and nothing to close.
            OperationState::Recorded
            | OperationState::Dispatched
            | OperationState::AttemptFailedPaid { .. } => return Err(ApplyError::NotStored),
        }
        let mut info = self
            .core()
            .write_info()
            .await
            .map_err(|_| ApplyError::WalletRemoved)?;
        match self
            .asset_locks()
            .consume_used_lock(&mut info, &top_up.out_point)
        {
            Some(changes) => DurablyApplied::from_store(self.persister(), changes),
            None => Ok(DurablyApplied::nothing_to_store()),
        }
    }
}

/// What a lock proved used up at `height` shows of the top-up `top_up` it was to pay for.
fn attribute_used_lock(top_up: &AssetLockIdentityTopUp, height: u64) -> Attribution {
    if top_up.unused_before_send && !top_up.origin.lock_key_is_shared() {
        Attribution::Landed { height }
    } else {
        Attribution::InputConsumed { by_height: height }
    }
}

/// Store the identity and its used lock durably: as one changeset when the store takes one whole
/// or not at all, the identity first otherwise. A lock stored as used without its identity would
/// leave nothing that leads to the identity.
fn store_identity_and_lock(
    persister: &WalletPersister,
    identity: Option<PlatformWalletChangeSet>,
    lock: Option<PlatformWalletChangeSet>,
) -> Result<DurablyApplied, ApplyError> {
    let is_atomic = persister
        .persistence_capabilities()
        .contains(PersistenceCapabilities::ATOMIC_CHANGESETS);
    let stores = match (identity, lock) {
        (Some(mut identity), Some(lock)) if is_atomic => {
            identity.merge(lock);
            vec![identity]
        }
        (identity, lock) => identity.into_iter().chain(lock).collect(),
    };
    stores
        .into_iter()
        .try_fold(DurablyApplied::nothing_to_store(), |_, changes| {
            DurablyApplied::from_store(persister, changes)
        })
}

/// The keys the registration `create` was signed to create, from the bytes `record` stores.
/// `None` when this build cannot read them, or when they are not a registration paid by the lock of
/// `create`, which is a bug.
pub(super) fn signed_keys(
    create: &AssetLockIdentityCreate,
    record: &PendingOperation,
) -> Option<Vec<IdentityPublicKeyInCreation>> {
    match record.attempts.last().and_then(Attempt::transition) {
        Some(StateTransition::IdentityCreate(signed))
            if signed.identity_id() == create.identity_id() =>
        {
            Some(signed.public_keys().to_vec())
        }
        _ => {
            tracing::error!(operation = %record.id, outpoint = %create.out_point,
                "the stored bytes of an identity registration are unreadable, or not one its asset \
                 lock pays for");
            None
        }
    }
}

/// The error of a registration that executed, when [`signed_keys`] reads none.
pub(super) fn signed_keys_unreadable() -> PlatformWalletError {
    PlatformWalletError::PendingOperationStore(
        "the keys an identity registration signed cannot be read from its record; a scan for \
         identities finds the one it registered"
            .to_string(),
    )
}

/// What `lock`, proved at `height` and not used up, shows of `record`: whether it was charged for
/// each attempt that may have reached a node. Platform refuses an attempt it was charged for from
/// then on, whoever sends it.
///
/// An attempt this build cannot read is not known to have failed, so it may still execute.
fn attribute_charges(
    record: &PendingOperation,
    lock: &StoredAssetLockInfo,
    height: u64,
) -> Attribution {
    let failed = |attempt: &Attempt| {
        let recorded = PlatformVersion::get(attempt.protocol_version)
            .map_err(|error| dash_sdk::Error::Protocol(error.into()))
            .and_then(|version| asset_lock_records_paid_failure(&attempt.raw(), lock, version));
        recorded.unwrap_or_else(|error| {
            tracing::warn!(operation = %record.id, %error,
                "cannot tell whether an asset lock was charged for a registration");
            false
        })
    };
    let sent = record
        .attempts
        .iter()
        .filter(|attempt| attempt.dispatch != DispatchState::NotYet);
    let (charged, not_charged): (Vec<_>, Vec<_>) = sent.partition(|attempt| failed(attempt));
    match (charged.is_empty(), not_charged.is_empty()) {
        (true, _) => Attribution::Unknown,
        (false, true) => Attribution::FailedPaid { by_height: height },
        (false, false) => Attribution::AttemptFailedPaid { by_height: height },
    }
}

/// Whether the identity the lock of `create` paid for, proved at `height` to hold `keys`, was
/// created by the registration signed with the keys `signed`.
fn attribute_identity(
    create: &AssetLockIdentityCreate,
    signed: &[IdentityPublicKeyInCreation],
    keys: &BTreeMap<KeyID, IdentityPublicKey>,
    height: u64,
) -> Attribution {
    let holds = |signed| keys.values().any(|key| is_same_key(signed, key));
    if create.origin.lock_key_is_shared() && !signed.iter().all(holds) {
        return Attribution::NotLanded;
    }
    Attribution::Landed { height }
}

/// Whether `identity` holds one of the keys `signed` by a registration at a slot of this wallet: that
/// shows the slot is the identity's.
pub(super) fn holds_a_signed_key(
    identity: &Identity,
    signed: &[IdentityPublicKeyInCreation],
) -> bool {
    let mut keys = identity.public_keys().values();
    keys.any(|key| signed.iter().any(|signed| is_same_key(signed, key)))
}

/// Whether `key`, held by an identity, is the key `signed` creates. A later update can disable a
/// key or raise its limits, and never changes what is compared here.
fn is_same_key(signed: &IdentityPublicKeyInCreation, key: &IdentityPublicKey) -> bool {
    signed.id() == key.id() && signed.key_type() == key.key_type() && signed.data() == key.data()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod top_up_tests;
