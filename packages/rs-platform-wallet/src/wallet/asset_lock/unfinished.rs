//! Reconciling an unfinished asset lock with what Platform proves about it.
//!
//! A lock can be used on Platform while its row here says otherwise: the app stopped between
//! Platform's acceptance and the write of [`Consumed`](AssetLockStatus::Consumed), or the row was
//! rebuilt from the chain, or a rejected resume left its use unknown
//! ([`RecoveredFromChain`](AssetLockStatus::RecoveredFromChain)). One proved read of the outpoint
//! settles it.
//!
//! The read has three kinds of answer ([`OutpointRead`]): a proved state, a failed read, and a
//! network that does not serve the read. Neither of the last two says anything about the lock, and
//! neither is remembered: the next reconciliation asks again.

use dash_sdk::dapi_client::transport::TransportError;
use dash_sdk::dapi_client::DapiClientError;
use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::dapi_grpc::tonic::Code;
use dash_sdk::platform::types::identity_with_keys::fetch_large_identity;
use dash_sdk::platform::Fetch;
use dashcore::OutPoint;
use dpp::asset_lock::StoredAssetLockInfo;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::identity::Identity;
use dpp::prelude::{AssetLockProof, Identifier};
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

use super::manager::AssetLockManager;
use super::registration_slot::registration_slot;
use super::tracked::AssetLockStatus;
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::PlatformWalletChangeSet;
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::{IdentityKeySeedResolver, IdentityWallet, RegisteredAtSlot};
use crate::wallet::identity::state::managed_identity::key_storage::IdentityStatus;
use crate::{BlockTime, WalletResult};

#[cfg(feature = "shielded")]
mod drain;
mod list;
mod rule;
pub use list::{UnfinishedLock, UnfinishedLockAction, UnfinishedLocksRefresh};
pub(crate) use rule::{NewLockAdmission, NewLockPayment};

/// What one read of an outpoint's state on Platform gave.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum OutpointRead {
    /// Platform proved this state at the block of this height.
    Proved {
        state: StoredAssetLockInfo,
        height: u64,
        /// The Core height the ChainLock of that block's Core chain is at: a ChainLock proof of a
        /// higher one is refused by a node that is no further.
        core_chain_locked_height: u32,
    },
    /// No verified answer, for a reason that can pass: transport, no address to ask, a node behind,
    /// a proof that does not verify.
    Failed,
    /// The network does not serve the read: its protocol version is below the one that brings the
    /// query, or its nodes were built without it.
    NotServed,
}

impl OutpointRead {
    /// Everything not known to mean "not served" is a failed read: a caller may relax a check on a
    /// network that does not serve the read, and must not on one that did not answer.
    fn of(
        out_point: &OutPoint,
        answer: Result<(Option<StoredAssetLockInfo>, ResponseMetadata), dash_sdk::Error>,
    ) -> Self {
        let error = match answer {
            Ok((Some(state), metadata)) => {
                return Self::Proved {
                    state,
                    height: metadata.height,
                    core_chain_locked_height: metadata.core_chain_locked_height,
                }
            }
            // The read proves absence as `NotPresent`, so this is no answer.
            Ok((None, _)) => {
                tracing::warn!(outpoint = %out_point, "the read of an asset lock's state on Platform gave no state");
                return Self::Failed;
            }
            Err(error) => error,
        };
        if is_not_served(&error) {
            if matches!(
                error,
                dash_sdk::Error::ProtocolVersionNotActive { pinned: true, .. }
            ) {
                tracing::warn!(
                    outpoint = %out_point,
                    %error,
                    "this SDK is pinned below the protocol version that serves the state of an \
                     asset lock, so no lock can be checked until the pin is changed"
                );
            } else {
                tracing::info!(
                    outpoint = %out_point,
                    %error,
                    "the network does not serve the state of an asset lock"
                );
            }
            return Self::NotServed;
        }
        if matches!(error, dash_sdk::Error::Config(_)) {
            tracing::error!(
                outpoint = %out_point,
                %error,
                "the SDK's configuration does not allow a proved read of an asset lock's state"
            );
        } else {
            tracing::warn!(
                outpoint = %out_point,
                %error,
                "could not read an asset lock's state on Platform"
            );
        }
        Self::Failed
    }
}

/// Whether `error`, the final one of a read, says that the network does not serve it. It carries
/// only the last node's answer: when that is `Unimplemented`, an unreachable node may still have
/// known the method, which is why the result is never remembered.
fn is_not_served(error: &dash_sdk::Error) -> bool {
    let transport = match error {
        dash_sdk::Error::ProtocolVersionNotActive { .. } => {
            return !error.is_transient_protocol_version_refusal()
        }
        dash_sdk::Error::NoAvailableAddressesToRetry(last) => return is_not_served(last),
        dash_sdk::Error::DapiClientError(DapiClientError::Transport(transport)) => transport,
        dash_sdk::Error::DapiClientError(DapiClientError::NoAvailableAddressesToRetry(last)) => {
            last.as_ref()
        }
        _ => return false,
    };
    let TransportError::Grpc(status) = transport;
    status.code() == Code::Unimplemented
}

/// What a reconciliation established about a tracked lock.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum LockReconciliation {
    /// Platform proved that the lock still holds value: it can be resumed.
    Unconsumed,
    /// The lock is used up. `identity` is the one it registered, now held by this wallet; `None`
    /// when it registered none, or one this wallet did not take in.
    Consumed { identity: Option<RegisteredAtSlot> },
    /// Nothing was established: the read failed. The row is as it was.
    ReadFailed,
    /// Nothing was established: the network does not serve the read. The row is as it was.
    NotServed,
}

impl<B: TransactionBroadcaster + ?Sized> AssetLockManager<B> {
    pub(crate) async fn read_outpoint(&self, out_point: &OutPoint) -> OutpointRead {
        OutpointRead::of(
            out_point,
            StoredAssetLockInfo::fetch_with_metadata(&self.core.sdk, *out_point, None).await,
        )
    }

    /// Reconcile the tracked lock at `out_point` with the state Platform proves for its outpoint,
    /// and with nothing else: a registration lock goes through
    /// [`IdentityWallet::reconcile_unfinished_lock`], which first takes in the identity it paid
    /// for.
    pub(crate) async fn reconcile_with_outpoint(
        &self,
        out_point: &OutPoint,
    ) -> WalletResult<LockReconciliation> {
        match self.read_outpoint(out_point).await {
            OutpointRead::Proved { state, .. } => self.settle_proved_state(out_point, &state).await,
            OutpointRead::Failed => Ok(LockReconciliation::ReadFailed),
            OutpointRead::NotServed => Ok(LockReconciliation::NotServed),
        }
    }

    /// Write what `state`, proved for `out_point`, makes of its row
    /// ([`AssetLockStatus::after_outpoint_state`]). A store that fails is logged, not returned: the
    /// live row holds what Platform proved, a store refused for now is made again before the
    /// wallet's next one, and after a restart the stored row is reconciled again.
    async fn settle_proved_state(
        &self,
        out_point: &OutPoint,
        state: &StoredAssetLockInfo,
    ) -> WalletResult<LockReconciliation> {
        let consumed = matches!(state, StoredAssetLockInfo::FullyConsumed);
        let advanced = self
            .advance_asset_lock_status_with(
                out_point,
                |row| {
                    let holds_chain_proof = matches!(row.proof, Some(AssetLockProof::Chain(_)));
                    row.status
                        .after_outpoint_state(holds_chain_proof, state)
                        // Only a drain's own reconciliation completes a drain.
                        .filter(|status| {
                            row.operation_id.is_none() || *status != AssetLockStatus::Consumed
                        })
                },
                None,
            )
            .await;
        match advanced {
            Ok(Some(changes)) => {
                if let Err(error) = self.persister.store_or_owe(PlatformWalletChangeSet {
                    asset_locks: Some(changes),
                    ..Default::default()
                }) {
                    tracing::warn!(
                        outpoint = %out_point,
                        %error,
                        "the status Platform proved for an asset lock is not stored; it is read \
                         again after a restart"
                    );
                }
            }
            Ok(None) => {}
            // Another flow recorded the same meanwhile.
            Err(PlatformWalletError::AssetLockAlreadyConsumed(_)) if consumed => {}
            Err(error) => return Err(error),
        }
        Ok(if consumed {
            LockReconciliation::Consumed { identity: None }
        } else {
            LockReconciliation::Unconsumed
        })
    }
}

/// What the read of the identity a registration lock pays for gave.
pub(crate) enum RegisteredIdentity {
    Found(Identity, BlockTime),
    /// Proved absent, no earlier than the block asked for.
    Absent,
    Unknown(dash_sdk::Error),
}

/// The id of the identity a registration paid by the lock at `out_point` creates.
pub(crate) fn identity_id_of(out_point: &OutPoint) -> Identifier {
    // The id depends on the outpoint alone.
    ChainAssetLockProof {
        core_chain_locked_height: 0,
        out_point: *out_point,
    }
    .create_identifier()
}

impl IdentityWallet {
    /// Reconcile the tracked lock at `out_point` with what Platform proves about it.
    ///
    /// - Used up: the row becomes [`Consumed`](AssetLockStatus::Consumed). For a registration lock
    ///   the identity it created is taken into this wallet first, at the lock's identity slot, so
    ///   that a crash in between leaves a row the next reconciliation completes.
    /// - Not used up: a [`RecoveredFromChain`](AssetLockStatus::RecoveredFromChain) row that holds
    ///   its ChainLock proof becomes [`ChainLocked`](AssetLockStatus::ChainLocked) again; any other
    ///   stays as it is.
    /// - A failed read, or a network that does not serve it, changes nothing, with one exception:
    ///   on such a network a registration lock is still settled by its identity, whose read every
    ///   network serves.
    ///
    /// Only a lock of type `IdentityRegistration` is looked up by its identity: an invitation's
    /// identity belongs to the invitee.
    ///
    /// `resume` is the slot a registration is resumed at, with the wallet's seed. The seed is read
    /// only when an identity was found; failing to read it, or a seed of another wallet, is an
    /// error that changes nothing. An identity the wallet does not hold yet is taken in only when
    /// the seed derives one of its keys at that slot: a registration lock rebuilt from the chain
    /// does not say which slot it paid for.
    ///
    /// Without `resume` no identity is taken in. A lock whose identity a resume could still take
    /// in or store is then `Consumed` with its row as it was, so that the resume, which has the
    /// seed, finds it.
    ///
    /// A registration lock proved used whose identity could not be read is
    /// [`PlatformWalletError::IdentityLookupFailed`] and its row stays as it is, so the next
    /// reconciliation asks for the identity again.
    pub(crate) async fn reconcile_unfinished_lock(
        &self,
        out_point: &OutPoint,
        resume: Option<(u32, IdentityKeySeedResolver<'_>)>,
    ) -> WalletResult<LockReconciliation> {
        let (funding_type, recorded_slot) = {
            let info = self.core.ledger().read().await?;
            let lock = info
                .tracked_asset_locks
                .get(out_point)
                .ok_or(PlatformWalletError::AssetLockNotTracked(*out_point))?;
            if lock.status.is_consumed() {
                return Ok(LockReconciliation::Consumed { identity: None });
            }
            (
                lock.funding_type,
                registration_slot(lock, &info.identity_manager, &self.core.wallet_id),
            )
        };
        if funding_type != AssetLockFundingType::IdentityRegistration {
            return self.asset_locks.reconcile_with_outpoint(out_point).await;
        }
        let read = self.asset_locks.read_outpoint(out_point).await;
        self.settle_registration_lock(out_point, recorded_slot, read, resume)
            .await
    }

    /// Reconcile the invitation voucher at `out_point` with what Platform proves about it, before
    /// its link is handed out: [`Self::reconcile_unfinished_lock`], and when the state of the
    /// outpoint is not known, the identity a claim of the voucher creates. That identity proves
    /// the voucher used; its absence proves nothing, as a voucher can be used without creating it.
    pub(crate) async fn reconcile_voucher(
        &self,
        out_point: &OutPoint,
    ) -> WalletResult<LockReconciliation> {
        let unknown = match self.asset_locks.reconcile_with_outpoint(out_point).await? {
            settled @ (LockReconciliation::Unconsumed | LockReconciliation::Consumed { .. }) => {
                return Ok(settled)
            }
            unknown @ (LockReconciliation::ReadFailed | LockReconciliation::NotServed) => unknown,
        };
        match self.registered_identity(out_point, 0).await {
            RegisteredIdentity::Found(..) => {
                self.asset_locks
                    .settle_proved_state(out_point, &StoredAssetLockInfo::FullyConsumed)
                    .await
            }
            RegisteredIdentity::Absent | RegisteredIdentity::Unknown(_) => Ok(unknown),
        }
    }

    async fn settle_registration_lock(
        &self,
        out_point: &OutPoint,
        recorded_slot: Option<u32>,
        read: OutpointRead,
        resume: Option<(u32, IdentityKeySeedResolver<'_>)>,
    ) -> WalletResult<LockReconciliation> {
        // `not_served`: the lock's use is known only from its identity.
        let (consumed_at, not_served) = match read {
            OutpointRead::Failed => return Ok(LockReconciliation::ReadFailed),
            OutpointRead::Proved {
                state: StoredAssetLockInfo::FullyConsumed,
                height,
                ..
            } => (height, false),
            OutpointRead::Proved { state, .. } => {
                return self
                    .asset_locks
                    .settle_proved_state(out_point, &state)
                    .await
            }
            OutpointRead::NotServed => (0, true),
        };
        let identity = match self.registered_identity(out_point, consumed_at).await {
            RegisteredIdentity::Found(identity, block_time) => match resume {
                Some((identity_index, key_seed)) => {
                    match self
                        .adopt_registered_identity(
                            out_point,
                            identity_index,
                            identity,
                            block_time,
                            key_seed,
                        )
                        .await?
                    {
                        Adoption::Stored(identity) => Some(identity),
                        Adoption::NotStored(identity) => {
                            return Ok(LockReconciliation::Consumed {
                                identity: Some(identity),
                            })
                        }
                        Adoption::NotThisSlots => None,
                    }
                }
                None if self
                    .a_resume_may_take_in(&identity.id(), recorded_slot)
                    .await? =>
                {
                    return Ok(LockReconciliation::Consumed { identity: None })
                }
                None => None,
            },
            RegisteredIdentity::Absent | RegisteredIdentity::Unknown(_) if not_served => {
                return Ok(LockReconciliation::NotServed)
            }
            RegisteredIdentity::Absent => None,
            // Known to be used, so not to be sent; the row waits for the identity.
            RegisteredIdentity::Unknown(source) => {
                return Err(PlatformWalletError::IdentityLookupFailed {
                    identity_id: identity_id_of(out_point),
                    source,
                })
            }
        };
        // The identity's existence proves as much as the outpoint read: a registration uses its
        // lock whole.
        self.asset_locks
            .settle_proved_state(out_point, &StoredAssetLockInfo::FullyConsumed)
            .await?;
        Ok(LockReconciliation::Consumed { identity })
    }

    /// Whether a resume with the seed has something left to do for `identity_id`, which the lock of
    /// the slot `recorded_slot` registered: store it, when the wallet holds it only in memory, or
    /// take it in, when the wallet does not hold it and no other identity is in the slot. A lock
    /// whose slot is not known (`None`) may be resumed at the identity's.
    async fn a_resume_may_take_in(
        &self,
        identity_id: &Identifier,
        recorded_slot: Option<u32>,
    ) -> WalletResult<bool> {
        let info = self.core.ledger().read().await?;
        let (manager, wallet_id) = (&info.identity_manager, &self.core.wallet_id);
        if manager.is_done_with_its_lock(wallet_id, identity_id) {
            return Ok(false);
        }
        let at_slot = recorded_slot.and_then(|slot| manager.identity_id_at_index(wallet_id, slot));
        Ok(manager.wallet_identity(wallet_id, identity_id).is_some() || at_slot.is_none())
    }

    /// Read the identity the lock at `out_point` registered. An answer without one counts only from
    /// a block no older than `not_before`, the one that proved the lock used: a node behind it may
    /// not have the identity yet. Such an answer is asked for once more.
    pub(crate) async fn registered_identity(
        &self,
        out_point: &OutPoint,
        not_before: u64,
    ) -> RegisteredIdentity {
        let identity_id = identity_id_of(out_point);
        for _ in 0..2 {
            match fetch_large_identity(&self.core.sdk, identity_id, None).await {
                Ok((Some(identity), metadata)) => {
                    return RegisteredIdentity::Found(identity, BlockTime::from(metadata))
                }
                Ok((None, metadata)) if metadata.height >= not_before => {
                    return RegisteredIdentity::Absent
                }
                Ok((None, metadata)) => tracing::info!(
                    outpoint = %out_point,
                    %identity_id,
                    height = metadata.height,
                    not_before,
                    "a node behind the block that proved an asset lock used does not have its \
                     identity"
                ),
                Err(error) => {
                    tracing::warn!(
                        outpoint = %out_point,
                        %identity_id,
                        %error,
                        "could not read the identity an asset lock may have registered"
                    );
                    return RegisteredIdentity::Unknown(error);
                }
            }
        }
        RegisteredIdentity::Unknown(dash_sdk::Error::Generic(
            "the nodes asked are behind the block that proved the asset lock used".to_string(),
        ))
    }

    /// Take `identity`, proved to be registered by this wallet's lock at `out_point`, into the
    /// wallet at `identity_index`, or at the slot the wallet already holds it at, and store it with
    /// a breadcrumb for every key the seed derives there.
    async fn adopt_registered_identity(
        &self,
        out_point: &OutPoint,
        identity_index: u32,
        identity: Identity,
        block_time: BlockTime,
        key_seed: IdentityKeySeedResolver<'_>,
    ) -> WalletResult<Adoption> {
        let identity_id = identity.id();
        let wallet_id = self.core.wallet_id;
        // A seed that cannot be read now, or is another wallet's, changes nothing: a later call can
        // still take the identity in with keys that sign.
        let seed = key_seed()?;
        self.refuse_a_seed_of_another_wallet(&seed).await?;

        let slot = {
            let state = self.core.ledger().read().await?;
            state
                .identity_manager
                .wallet_identity(&wallet_id, &identity_id)
                .and_then(|held| held.identity_index)
                .unwrap_or(identity_index)
        };
        let key_decisions = self
            .derive_key_breadcrumbs(&identity, slot, self.core.sdk.network, Some(&seed))
            .await?;

        let mut info = self.core.ledger().write().await?;
        let manager = &mut info.identity_manager;
        let derived_here = key_decisions.iter().any(|key| key.breadcrumb.is_some());
        if !derived_here && manager.wallet_identity(&wallet_id, &identity_id).is_none() {
            tracing::warn!(
                outpoint = %out_point,
                %identity_id,
                slot,
                "the identity an asset lock registered is not added: the wallet derives none of \
                 its keys at the lock's slot, so a discovery scan has to find its slot"
            );
            return Ok(Adoption::NotThisSlots);
        }
        // Checked under the write that adds it: a registration or a scan may have filled the slot.
        if let Err(error) = manager.take_into_wallet(&identity, slot, wallet_id) {
            tracing::warn!(
                outpoint = %out_point,
                %identity_id,
                slot,
                %error,
                "the identity an asset lock registered is not added at the lock's slot"
            );
            return Ok(Adoption::NotThisSlots);
        }
        let managed = manager
            .managed_identity_mut(&identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(identity_id))?;
        managed.status = IdentityStatus::Active;
        let stored = managed.store_fetched_identity_keys(
            &identity,
            key_decisions,
            block_time,
            &self.persister,
        );
        let adopted = RegisteredAtSlot {
            identity: managed.identity.clone(),
            identity_index: slot,
        };
        Ok(match stored {
            Ok(()) => Adoption::Stored(adopted),
            Err(error) => {
                tracing::warn!(
                    outpoint = %out_point,
                    %identity_id,
                    %error,
                    "the identity an asset lock registered is not stored; the lock stays \
                     unconsumed, so the next reconciliation stores it again"
                );
                Adoption::NotStored(adopted)
            }
        })
    }
}

enum Adoption {
    /// The wallet holds the identity, on disk too.
    Stored(RegisteredAtSlot),
    /// The wallet holds the identity in memory; the store did not take it.
    NotStored(RegisteredAtSlot),
    /// Not taken in: the lock's slot holds another identity, or is not shown to be this one's.
    NotThisSlots,
}

#[cfg(test)]
mod tests;
