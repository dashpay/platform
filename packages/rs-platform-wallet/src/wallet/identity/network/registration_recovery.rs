//! Settling registration asset locks that created their identity without the wallet
//! recording it.
//!
//! A registration submits its identity create and waits for Platform's answer; the identity
//! is recorded, and the lock marked consumed, only once the answer arrives. A process that
//! dies during the wait leaves an identity Platform created and charged for, a wallet that
//! does not hold it, and a lock that still looks resumable. Nothing on file says the create
//! was sent, and nothing needs to: Platform derives the identity's id from the lock's
//! outpoint alone, and the tracked lock holds the identity index it was built for, so one
//! lookup by lock tells whether the identity exists, and which one it is.
//!
//! One settlement ([`IdentityWallet::settle_registration_lock`]) serves both the launch
//! pass ([`IdentityWallet::recover_registered_identities`]) and a resume of the lock
//! ([`IdentityWallet::adopt_identity_created_by_lock`]): the identity Platform proved for
//! the lock's outpoint, with each key checked against the wallet's seed, is put on file at
//! the lock's index, and only then is the lock marked consumed, both under one hold of the
//! wallet manager's write lock, for the wallet the handle was taken for.

use dash_sdk::dapi_client::RequestSettings;
use dash_sdk::platform::dashpay::identity_id_for_out_point;
use dash_sdk::platform::Fetch;
use dashcore::OutPoint;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::Identity;
use dpp::prelude::Identifier;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use key_wallet::Network;
use zeroize::Zeroizing;

use crate::changeset::{IdentityScanStateEntry, KeyWithBreadcrumb, PlatformWalletChangeSet};
use crate::error::PlatformWalletError;
use crate::wallet::identity::crypto::{identity_key_derivation, IdentityKeyDerivation};
use crate::wallet::identity::state::managed_identity::key_storage::IdentityStatus;
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::BlockTime;

use super::new_identity_keys::IdentityKeySeedResolver;
use super::IdentityWallet;

/// What [`IdentityWallet::recover_registered_identities`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RegistrationRecovery {
    /// Locks marked consumed because the wallet holds, on file, the identity each created.
    pub recovered: u32,
    /// Locks left as they were because a lookup got no answer, the identity could not be
    /// stored, or the wallet's seed was needed and not available. A later call asks again.
    pub unanswered: u32,
}

/// The identity a registration lock created, as Platform proved it.
pub(super) struct LockIdentity {
    pub(super) identity: Identity,
    /// The block of the answer that carried it.
    pub(super) block_time: BlockTime,
}

/// How [`IdentityWallet::settle_registration_lock`] left a lock whose identity exists.
pub(super) enum LockSettlement {
    /// The wallet holds the lock's identity at the lock's index, and the lock is marked
    /// consumed.
    Held(Identity),
    /// The wallet holds another identity at the lock's index, which is not replaced: a
    /// wallet holds one identity at an index. Nothing was changed.
    IndexHeldByAnother,
}

/// What [`IdentityWallet::settle_registration_lock`] does with the lock when the wallet holds
/// another identity at the lock's index.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HeldIndex {
    /// Leave the lock as it is: the caller reports the conflict.
    LeaveLock,
    /// Mark the lock consumed, under the same hold that saw the index taken: Platform has
    /// spent it on an identity the wallet does not record.
    RetireLock,
}

/// What the launch pass found out, with the wallet's seed, about a lock's identity.
enum LockIdentityKeys {
    /// The identity carries a MASTER key the wallet derives at the lock's index: its keys,
    /// each with the derivation breadcrumb the seed proved for it, or none.
    Wallets(Vec<KeyWithBreadcrumb>),
    /// The identity carries no MASTER key the wallet derives at the lock's index.
    NotWallets,
}

/// How the launch pass asks Platform about one lock: once more after a failure, and no
/// further. The pass runs in the background at every launch, where an unreachable Platform
/// must cost seconds; what went unanswered is asked again at the next call.
fn lock_lookup_settings() -> RequestSettings {
    RequestSettings {
        retries: Some(1),
        ..Default::default()
    }
}

/// `Ok` when `info` tracks `out_point` as a registration lock built for `identity_index`
/// that no wallet drain owns (a drain consumes its lock through its own reconciliation).
fn check_registration_lock(
    info: &PlatformWalletInfo,
    out_point: &OutPoint,
    identity_index: u32,
) -> Result<(), PlatformWalletError> {
    match info.tracked_asset_locks.get(out_point) {
        Some(lock)
            if lock.funding_type == AssetLockFundingType::IdentityRegistration
                && lock.identity_index == identity_index
                && lock.operation_id.is_none() =>
        {
            Ok(())
        }
        _ => Err(PlatformWalletError::InvalidIdentityData(format!(
            "asset lock {out_point} is not tracked as a registration lock for identity index \
             {identity_index}"
        ))),
    }
}

impl IdentityWallet {
    /// Record every identity a tracked registration lock of this wallet created without the
    /// wallet recording it, and mark those locks consumed.
    ///
    /// Every registration lock that is not consumed and is no wallet drain's is looked at,
    /// whatever its status: a status on file shows what reached the store, not whether the
    /// process that wrote it went on to submit. For each, the identity whose id the lock's
    /// outpoint derives:
    /// - the wallet holds it at the lock's index: the lock is marked consumed, without
    ///   asking Platform;
    /// - Platform has none: the lock is left as it is, still resumable;
    /// - Platform has one that carries a MASTER key the wallet derives at the lock's index:
    ///   that identity is put on file there, each key with the breadcrumb the seed proves
    ///   for it, and then the lock is marked consumed
    ///   ([`Self::settle_registration_lock`]). When this is the wallet's first identity and
    ///   no identity scan has left a verdict, a scan is recorded as owed, so a launch does
    ///   not take this one identity for all the wallet has;
    /// - Platform has one the wallet cannot hold there (it carries none of those MASTER
    ///   keys, or the index holds another identity): the lock is marked consumed and
    ///   nothing is recorded. Platform has spent the lock, so no resume of it can succeed,
    ///   and the verdict is not worked out again at every launch.
    ///
    /// It submits nothing and builds nothing. A lookup that got no answer ends the asking
    /// for this call, changes nothing and is counted with the locks not asked about, so
    /// calling again (the next launch, or once the network is back) is both safe and the
    /// way to finish.
    ///
    /// `key_seed` gives the seed of a wallet that holds no private key in process. It is
    /// asked for at most once, only after every lookup is done and one found an identity
    /// the wallet does not hold; it is used only once shown to be this wallet's, and
    /// dropped before anything is written. A wallet that holds its keys never asks for it.
    pub async fn recover_registered_identities(
        &self,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
    ) -> Result<RegistrationRecovery, PlatformWalletError> {
        let (locks, keys_in_process, network) = {
            let wm = self.wallet_manager.read().await;
            let (wallet, info) = self
                .current_wallet_and_info(&wm)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            let locks: Vec<(OutPoint, u32)> = info
                .tracked_asset_locks
                .values()
                .filter(|lock| {
                    lock.funding_type == AssetLockFundingType::IdentityRegistration
                        && !lock.status.is_consumed()
                        && lock.operation_id.is_none()
                })
                .map(|lock| (lock.out_point, lock.identity_index))
                .collect();
            let keys_in_process = !(wallet.is_external_signable() || wallet.is_watch_only());
            (locks, keys_in_process, wallet.network)
        };

        let mut recovery = RegistrationRecovery::default();

        // The lookups, without the seed.
        let mut found = Vec::new();
        let mut platform_answers = true;
        for (out_point, identity_index) in locks {
            if !platform_answers {
                recovery.unanswered += 1;
                continue;
            }
            match self
                .fetch_lock_identity(out_point, Some(lock_lookup_settings()))
                .await
            {
                Ok(Some(lock_identity)) => found.push((out_point, identity_index, lock_identity)),
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(
                        %out_point,
                        %error,
                        "could not ask Platform whether a registration lock created its \
                         identity; the registration locks left are asked about at a later call"
                    );
                    recovery.unanswered += 1;
                    platform_answers = false;
                }
            }
        }
        if found.is_empty() {
            return Ok(recovery);
        }

        // What needs the seed, for every identity found, with no request in between: the
        // seed is dropped at the end of this block, before anything is written.
        let mut checked = Vec::new();
        {
            let seed = if keys_in_process {
                None
            } else {
                match self.resolve_recovery_seed(key_seed).await {
                    Some(seed) => Some(seed),
                    None => {
                        recovery.unanswered += found.len() as u32;
                        return Ok(recovery);
                    }
                }
            };
            for (out_point, identity_index, lock_identity) in found {
                match self
                    .lock_identity_keys(
                        &lock_identity.identity,
                        identity_index,
                        network,
                        seed.as_deref(),
                    )
                    .await
                {
                    Ok(keys) => checked.push((out_point, identity_index, lock_identity, keys)),
                    Err(error) => {
                        tracing::warn!(
                            %out_point,
                            identity_index,
                            %error,
                            "a registration lock created its identity, but its keys could \
                             not be checked against the wallet's seed"
                        );
                        recovery.unanswered += 1;
                    }
                }
            }
        }

        for (out_point, identity_index, lock_identity, keys) in checked {
            let settled = match keys {
                LockIdentityKeys::Wallets(key_decisions) => self
                    .settle_registration_lock(
                        out_point,
                        identity_index,
                        lock_identity,
                        key_decisions,
                        HeldIndex::RetireLock,
                    )
                    .await
                    .map(Some),
                LockIdentityKeys::NotWallets => {
                    tracing::warn!(
                        %out_point,
                        identity_index,
                        "a registration lock created an identity that carries no master key \
                         this wallet derives at the lock's index; the identity is not \
                         recorded and the spent lock is marked consumed"
                    );
                    self.retire_registration_lock(out_point, identity_index)
                        .await
                        .map(|()| None)
                }
            };
            match settled {
                Ok(Some(LockSettlement::Held(identity))) => {
                    tracing::info!(
                        %out_point,
                        identity_id = %identity.id(),
                        identity_index,
                        "recorded the identity a registration lock had created"
                    );
                    recovery.recovered += 1;
                }
                Ok(Some(LockSettlement::IndexHeldByAnother)) => {
                    tracing::warn!(
                        %out_point,
                        identity_index,
                        "a registration lock created an identity at an index where the \
                         wallet holds another; the wallet holds one identity at an index, \
                         so this one is not recorded and the spent lock is marked consumed"
                    );
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(
                        %out_point,
                        identity_index,
                        %error,
                        "a registration lock created its identity, but the lock could not \
                         be settled; it is left for a later call"
                    );
                    recovery.unanswered += 1;
                }
            }
        }
        Ok(recovery)
    }

    /// The identity Platform holds under the id `out_point` derives: the one the lock
    /// created, when it created one.
    pub(super) async fn fetch_lock_identity(
        &self,
        out_point: OutPoint,
        settings: Option<RequestSettings>,
    ) -> Result<Option<LockIdentity>, dash_sdk::Error> {
        let (identity, metadata) = Identity::fetch_with_metadata(
            &self.sdk,
            identity_id_for_out_point(out_point),
            settings,
        )
        .await?;
        Ok(identity.map(|identity| LockIdentity {
            identity,
            block_time: BlockTime::from(metadata),
        }))
    }

    /// The identity this handle's wallet holds at its identity index `identity_index`, when
    /// it is `identity_id`.
    pub(super) async fn held_identity_at(
        &self,
        identity_id: &Identifier,
        identity_index: u32,
    ) -> Option<Identity> {
        let wm = self.wallet_manager.read().await;
        let (_, info) = self.current_wallet_and_info(&wm)?;
        let manager = &info.identity_manager;
        (manager.identity_id_at_index(&self.wallet_id, identity_index) == Some(*identity_id))
            .then(|| manager.identity(identity_id))
            .flatten()
            .map(|managed| managed.identity.clone())
    }

    /// Put the identity the registration lock at `out_point` created on file at
    /// `identity_index` and mark the lock consumed, under one hold of
    /// the wallet manager's write lock, in the wallet this handle was taken for (one
    /// removed, or re-created under its id, is refused as
    /// [`PlatformWalletError::WalletNotFound`]).
    ///
    /// `lock_identity` is the identity as Platform proved it for the lock's outpoint and
    /// `key_decisions` its keys' breadcrumb decisions ([`Self::derive_key_breadcrumbs`]).
    /// On a backend that commits a changeset whole, the identity, its keys and the lock's
    /// consumed row reach the store together or not at all. On any other, the row is
    /// stored only after the identity's store succeeded, since such a backend may keep
    /// part of a changeset it refused; a refusal of the row leaves the identity held and
    /// the lock unconsumed, which a later call settles. Either way memory follows only a store that
    /// succeeded: a failed one leaves the lock, and an identity the wallet holds, as they
    /// were, for a later call. An identity the wallet already has at the index is written
    /// again with the lock, since holding it in memory does not show that an earlier store
    /// of it succeeded; an answer older than the held revision settles nothing.
    ///
    /// The lock must be tracked as a registration lock for `identity_index`, and the
    /// identity must not be known to the wallet outside that slot (one it only watches is
    /// not moved into a slot here): both are refused with nothing changed. An index that
    /// holds another identity is left to its holder; `on_held_index` says what becomes of
    /// the lock then.
    ///
    /// The first identity of a wallet no identity scan has left a verdict for is no
    /// evidence that the wallet has no other: a scan is recorded as owed (the verdict of a
    /// scan cut off before it probed anything) in the same changeset, which the launch
    /// sequence reads before it trusts the identities on file.
    pub(super) async fn settle_registration_lock(
        &self,
        out_point: OutPoint,
        identity_index: u32,
        lock_identity: LockIdentity,
        key_decisions: Vec<KeyWithBreadcrumb>,
        on_held_index: HeldIndex,
    ) -> Result<LockSettlement, PlatformWalletError> {
        let identity_id = identity_id_for_out_point(out_point);
        let wallet_id = self.wallet_id;
        let mut wm = self.wallet_manager.write().await;
        let info = self.current_wallet_info_mut(&mut wm)?;
        check_registration_lock(info, &out_point, identity_index)?;
        let held = match info
            .identity_manager
            .identity_id_at_index(&wallet_id, identity_index)
        {
            Some(holder) if holder == identity_id => true,
            Some(_) => {
                if on_held_index == HeldIndex::RetireLock {
                    // Under the hold that saw the index taken: released first, the holder
                    // could be removed and a lock retired whose identity the free index
                    // would have taken.
                    let changeset = self.asset_locks.consume_asset_lock_in(info, &out_point)?;
                    self.asset_locks.queue_asset_lock_changeset(changeset);
                }
                return Ok(LockSettlement::IndexHeldByAnother);
            }
            None => {
                if info.identity_manager.identity(&identity_id).is_some() {
                    return Err(PlatformWalletError::InvalidIdentityData(format!(
                        "identity {identity_id} is known to the wallet outside identity \
                         index {identity_index}; it is not recorded there"
                    )));
                }
                false
            }
        };
        let scan_owed = (!held
            && info
                .identity_manager
                .wallet_identity_ids(&wallet_id)
                .is_empty()
            && info
                .identity_manager
                .identity_scan_state(&wallet_id)
                .is_none())
        .then(|| IdentityScanStateEntry::incomplete(0, 0, Vec::new()));
        // A backend that does not commit a changeset whole may keep the lock's row of a
        // store whose identity it refused: there the row is written only after the
        // identity's store succeeded.
        let one_changeset = self.persister.commits_changesets_whole();
        let consumed_row = self.asset_locks.consumed_asset_lock_row(info, &out_point)?;
        let row_after_identity =
            (!one_changeset && !consumed_row.asset_locks.is_empty()).then(|| consumed_row.clone());
        let with = PlatformWalletChangeSet {
            asset_locks: (one_changeset && !consumed_row.asset_locks.is_empty())
                .then_some(consumed_row),
            identity_scan_state: scan_owed.clone(),
            ..Default::default()
        };
        if held {
            let managed = info
                .identity_manager
                .managed_identity_mut(&identity_id)
                .ok_or(PlatformWalletError::IdentityNotFound(identity_id))?;
            // An answer older than what the wallet holds does not carry every key of the
            // held revision, so it cannot put that revision on file whole.
            if lock_identity.identity.revision() < managed.identity.revision() {
                return Err(PlatformWalletError::InvalidIdentityData(format!(
                    "Platform answered with revision {} of identity {identity_id}, older \
                     than revision {} the wallet holds; its lock is left for a later call",
                    lock_identity.identity.revision(),
                    managed.identity.revision()
                )));
            }
            // Folded into a copy: the identity the wallet holds changes only once the
            // copy is on file.
            let mut settled = managed.clone();
            settled.status = IdentityStatus::Active;
            settled
                .store_fetched_identity_keys_with(
                    &lock_identity.identity,
                    key_decisions,
                    lock_identity.block_time,
                    with,
                    &self.persister,
                )
                .map_err(|error| {
                    PlatformWalletError::Persistence(format!(
                        "identity {identity_id} and its keys were not persisted: {error}"
                    ))
                })?;
            *managed = settled;
        } else {
            info.identity_manager.add_fetched_identity(
                lock_identity.identity,
                identity_index,
                wallet_id,
                key_decisions,
                lock_identity.block_time,
                with,
                &self.persister,
            )?;
        }
        // The identity and the owed scan are on file: the scan is owed in memory from here,
        // whatever becomes of the lock's row below.
        if let Some(verdict) = scan_owed {
            info.identity_manager
                .record_identity_scan(wallet_id, verdict);
        }
        // The identity is on file. Where the row did not go with it, the row is stored
        // now, checked: a refusal leaves the lock as it was, with its identity held, and a
        // later call writes both again.
        if let Some(row) = row_after_identity {
            self.persister
                .store(PlatformWalletChangeSet {
                    asset_locks: Some(row),
                    ..Default::default()
                })
                .map_err(|error| {
                    PlatformWalletError::Persistence(format!(
                        "the consumed registration lock {out_point} of identity \
                         {identity_id} was not persisted: {error}"
                    ))
                })?;
        }
        // The lock's row is on file. Memory follows.
        self.asset_locks.consume_asset_lock_in(info, &out_point)?;
        let identity = info
            .identity_manager
            .identity(&identity_id)
            .map(|managed| managed.identity.clone())
            .ok_or(PlatformWalletError::IdentityNotFound(identity_id))?;
        Ok(LockSettlement::Held(identity))
    }

    /// Mark consumed, in the wallet this handle was taken for, a registration lock for
    /// `identity_index` that Platform has spent on an identity the wallet does not record.
    async fn retire_registration_lock(
        &self,
        out_point: OutPoint,
        identity_index: u32,
    ) -> Result<(), PlatformWalletError> {
        let mut wm = self.wallet_manager.write().await;
        let info = self.current_wallet_info_mut(&mut wm)?;
        check_registration_lock(info, &out_point, identity_index)?;
        let changeset = self.asset_locks.consume_asset_lock_in(info, &out_point)?;
        self.asset_locks.queue_asset_lock_changeset(changeset);
        Ok(())
    }

    /// Whether `identity` carries a MASTER key the wallet derives at `identity_index`, and,
    /// when it does, the breadcrumb decision for each of its keys. `seed` is the seed of a
    /// wallet that holds no private key in process, `None` for one that does. Asks Platform
    /// nothing.
    async fn lock_identity_keys(
        &self,
        identity: &Identity,
        identity_index: u32,
        network: Network,
        seed: Option<&[u8; 64]>,
    ) -> Result<LockIdentityKeys, PlatformWalletError> {
        let decisions = self
            .derive_key_breadcrumbs(identity, identity_index, network, seed)
            .await?;
        if decisions
            .iter()
            .any(|decision| decision.key.id() == 0 && decision.breadcrumb.is_some())
        {
            return Ok(LockIdentityKeys::Wallets(decisions));
        }
        // No breadcrumb for key 0 shows it is not the wallet's only when the wallet derives
        // keys of its type from what it holds (the wallet's own rule,
        // `identity_key_derivation`): a type it derives nowhere, or one of the seed's trees
        // in a wallet made from an extended private key, was not checked at all.
        let Some(master) = identity.public_keys().get(&0) else {
            return Ok(LockIdentityKeys::NotWallets);
        };
        let checked = match identity_key_derivation(master.key_type()) {
            None => false,
            Some(IdentityKeyDerivation::Secp256k1Bip32) => true,
            Some(IdentityKeyDerivation::Hardened(_) | IdentityKeyDerivation::P384) => {
                seed.is_some() || {
                    let wm = self.wallet_manager.read().await;
                    let (wallet, _) = self.current_wallet_and_info(&wm).ok_or_else(|| {
                        PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id))
                    })?;
                    wallet.wallet_seed_bytes().is_some()
                }
            }
        };
        if !checked {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "identity {} has a master key of a type this wallet cannot derive from what \
                 it holds; whether it is the wallet's is not known",
                identity.id()
            )));
        }
        Ok(LockIdentityKeys::NotWallets)
    }

    /// The host's seed for settling a registration lock, once it is shown to be this
    /// wallet's; `None`, logged, when it is not available.
    pub(super) async fn resolve_recovery_seed(
        &self,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
    ) -> Option<Zeroizing<[u8; 64]>> {
        let Some(resolve_seed) = key_seed else {
            tracing::warn!(
                "a registration lock created an identity this wallet does not hold, and no \
                 seed was given to check it with"
            );
            return None;
        };
        let seed = match resolve_seed() {
            Ok(seed) => seed,
            Err(error) => {
                tracing::warn!(
                    %error,
                    "could not read the wallet's seed to check an identity a registration \
                     lock created"
                );
                return None;
            }
        };
        match self.refuse_a_seed_of_another_wallet(&seed).await {
            Ok(()) => Some(seed),
            Err(error) => {
                tracing::warn!(
                    %error,
                    "the seed given to check an identity a registration lock created is not \
                     shown to be this wallet's"
                );
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::master_key_lookup::test_support::{
        bip32_identity, post_quantum_identity, restored_wallet,
    };
    use super::super::signing_key::tests::CapturingStore;
    use super::*;
    use crate::changeset::{
        ClientStartState, IdentityKeyDerivationIndices, PersistenceError, PlatformWalletChangeSet,
        PlatformWalletPersistence,
    };
    use crate::events::{EventHandler, PlatformEventHandler};
    use crate::wallet::asset_lock::tracked::{AssetLockStatus, TrackedAssetLock};
    use crate::wallet::platform_wallet::WalletId;
    use crate::{PlatformWallet, PlatformWalletManager};
    use dash_sdk::platform::identity_keys::derive_identity_key;
    use dash_sdk::Sdk;
    use dashcore::Transaction;
    use dpp::identity::accessors::IdentitySettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::BinaryData;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    const SEED: [u8; 64] = [7; 64];
    const NETWORK: Network = Network::Testnet;
    const INDEX: u32 = 1;

    /// The outpoint of a lock, distinct for each `lock_time`.
    fn lock_out_point(lock_time: u32) -> (Transaction, OutPoint) {
        let transaction = Transaction {
            version: 3,
            lock_time,
            input: vec![],
            output: vec![],
            special_transaction_payload: None,
        };
        let out_point = OutPoint::new(transaction.txid(), 0);
        (transaction, out_point)
    }

    /// The identity the wallet registers at [`INDEX`], as the lock at `out_point` creates it.
    fn identity_created_by(out_point: OutPoint) -> Identity {
        let mut identity = bip32_identity(&SEED, NETWORK, INDEX, 0);
        identity.set_id(identity_id_for_out_point(out_point));
        identity
    }

    async fn track(
        wallet: &PlatformWallet,
        lock_time: u32,
        funding_type: AssetLockFundingType,
        status: AssetLockStatus,
        operation_id: Option<[u8; 16]>,
    ) -> OutPoint {
        let (transaction, out_point) = lock_out_point(lock_time);
        let mut wm = wallet.identity().wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet.wallet_id()).unwrap();
        info.tracked_asset_locks.insert(
            out_point,
            TrackedAssetLock {
                operation_id,
                out_point,
                transaction,
                account_index: 0,
                funding_type,
                identity_index: INDEX,
                amount: 10_000,
                status,
                proof: None,
                shielded_recipient: None,
            },
        );
        out_point
    }

    async fn track_registration(wallet: &PlatformWallet, status: AssetLockStatus) -> OutPoint {
        track(
            wallet,
            0,
            AssetLockFundingType::IdentityRegistration,
            status,
            None,
        )
        .await
    }

    async fn lock_status(wallet: &PlatformWallet, out_point: &OutPoint) -> AssetLockStatus {
        let wm = wallet.identity().wallet_manager.read().await;
        wm.get_wallet_info(&wallet.wallet_id())
            .unwrap()
            .tracked_asset_locks[out_point]
            .status
            .clone()
    }

    async fn holder_of_index(wallet: &PlatformWallet) -> Option<Identifier> {
        let wm = wallet.identity().wallet_manager.read().await;
        wm.get_wallet_info(&wallet.wallet_id())
            .unwrap()
            .identity_manager
            .identity_id_at_index(&wallet.wallet_id(), INDEX)
    }

    /// A wallet restored from [`SEED`] that holds no private key in process, as a wallet
    /// whose seed lives in the host's keychain does: its seed comes from the resolver. Its
    /// store commits a changeset whole.
    async fn wallet_on(sdk: Sdk) -> (Arc<PlatformWallet>, Arc<CapturingStore>) {
        let (wallet, store) = restored_wallet(sdk, &SEED, NETWORK).await;
        store.commit_changesets_whole();
        (wallet, store)
    }

    /// The revision of the identity the wallet holds at [`INDEX`].
    async fn held_revision(wallet: &PlatformWallet) -> Option<u64> {
        let wm = wallet.identity().wallet_manager.read().await;
        let manager = &wm
            .get_wallet_info(&wallet.wallet_id())
            .unwrap()
            .identity_manager;
        let id = manager.identity_id_at_index(&wallet.wallet_id(), INDEX)?;
        manager
            .identity(&id)
            .map(|managed| managed.identity.revision())
    }

    /// Runs the recovery with a resolver that gives [`SEED`], and returns what it did with
    /// how many times the seed was asked for.
    async fn recover(wallet: &PlatformWallet) -> (RegistrationRecovery, usize) {
        let asked = AtomicUsize::new(0);
        let key_seed = || {
            asked.fetch_add(1, Ordering::SeqCst);
            Ok(Zeroizing::new(SEED))
        };
        let recovery = wallet
            .identity()
            .recover_registered_identities(Some(&key_seed))
            .await
            .unwrap();
        (recovery, asked.load(Ordering::SeqCst))
    }

    /// A mock SDK where Platform holds `identity` under its id.
    async fn sdk_holding(identity: &Identity) -> Sdk {
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        sdk.mock()
            .expect_fetch(identity.id(), Some(identity.clone()))
            .await
            .unwrap();
        sdk
    }

    /// Has the wallet hold `identity` at `identity_index`.
    async fn hold(wallet: &PlatformWallet, identity: Identity, identity_index: u32) {
        let mut wm = wallet.identity().wallet_manager.write().await;
        let info = wm.get_wallet_info_mut(&wallet.wallet_id()).unwrap();
        info.identity_manager
            .add_identity_unstored(identity, identity_index, wallet.wallet_id())
            .unwrap();
    }

    /// Whether the wallet's identity manager knows `identity_id` at all.
    async fn knows(wallet: &PlatformWallet, identity_id: &Identifier) -> bool {
        let wm = wallet.identity().wallet_manager.read().await;
        wm.get_wallet_info(&wallet.wallet_id())
            .unwrap()
            .identity_manager
            .identity(identity_id)
            .is_some()
    }

    async fn scan_is_owed(wallet: &PlatformWallet) -> bool {
        let wm = wallet.identity().wallet_manager.read().await;
        wm.get_wallet_info(&wallet.wallet_id())
            .unwrap()
            .identity_manager
            .identity_scan_is_incomplete(&wallet.wallet_id())
    }

    /// A MASTER key of a type Platform cannot be searched by (`ML_DSA_65_HASH256`) is still
    /// the wallet's when its seed derives it: the identity is recorded, not taken for
    /// another wallet's.
    #[tokio::test]
    async fn should_record_an_identity_whose_master_key_is_derived_but_not_searchable() {
        let (_, out_point) = lock_out_point(0);
        let derived = derive_identity_key(&SEED, NETWORK, KeyType::ML_DSA_65_HASH256, INDEX, 0)
            .expect("derives");
        let master: IdentityPublicKey = IdentityPublicKeyV0 {
            id: 0,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::MASTER,
            contract_bounds: None,
            key_type: KeyType::ML_DSA_65_HASH256,
            read_only: false,
            data: BinaryData::new(derived.public_key_data.to_vec()),
            disabled_at: None,
        }
        .into();
        let on_chain = Identity::V0(IdentityV0 {
            id: identity_id_for_out_point(out_point),
            public_keys: BTreeMap::from([(0, master)]),
            balance: 1_000_000,
            revision: 0,
        });
        let (wallet, _) = wallet_on(sdk_holding(&on_chain).await).await;
        track_registration(&wallet, AssetLockStatus::InstantSendLocked).await;

        let (recovery, _) = recover(&wallet).await;

        assert_eq!(
            recovery,
            RegistrationRecovery {
                recovered: 1,
                unanswered: 0
            }
        );
        assert_eq!(holder_of_index(&wallet).await, Some(on_chain.id()));
        assert_eq!(
            lock_status(&wallet, &out_point).await,
            AssetLockStatus::Consumed
        );
    }

    /// The process died while the registration waited for Platform's answer: the identity
    /// exists on Platform, the wallet does not hold it and its lock still looks resumable.
    /// The recovery records the identity at the lock's index, with the breadcrumb its key
    /// signs by, and marks the lock consumed, in memory and in what reaches the store. The
    /// identity is the one Platform holds for the lock's outpoint: the index is not looked
    /// up by its master keys (the mock has no answer for those lookups).
    #[tokio::test]
    async fn should_record_the_identity_a_registration_lock_created_and_consume_the_lock() {
        let (_, out_point) = lock_out_point(0);
        let on_chain = identity_created_by(out_point);
        let (wallet, store) = wallet_on(sdk_holding(&on_chain).await).await;
        assert_eq!(
            track_registration(&wallet, AssetLockStatus::InstantSendLocked).await,
            out_point
        );

        let (recovery, seed_reads) = recover(&wallet).await;

        assert_eq!(
            recovery,
            RegistrationRecovery {
                recovered: 1,
                unanswered: 0
            }
        );
        assert_eq!(
            seed_reads, 1,
            "the seed is read once, to check the identity"
        );
        assert_eq!(holder_of_index(&wallet).await, Some(on_chain.id()));
        assert_eq!(
            lock_status(&wallet, &out_point).await,
            AssetLockStatus::Consumed
        );
        let stored = store.take();
        let key = stored
            .iter()
            .filter_map(|changeset| changeset.identity_keys.as_ref())
            .find_map(|keys| keys.upserts.get(&(on_chain.id(), 0)))
            .expect("the identity's key reaches the store");
        assert_eq!(
            key.derivation_indices,
            Some(IdentityKeyDerivationIndices {
                identity_index: INDEX,
                key_index: 0,
            })
        );
        let with_identity = stored
            .iter()
            .find(|changeset| changeset.identity_keys.is_some())
            .expect("the identity reaches the store");
        assert!(
            with_identity.asset_locks.as_ref().is_some_and(|locks| {
                locks
                    .asset_locks
                    .get(&out_point)
                    .is_some_and(|lock| lock.status == AssetLockStatus::Consumed)
            }),
            "the consumed lock reaches the store in the identity's changeset"
        );
        assert!(
            stored
                .iter()
                .filter(|changeset| changeset.asset_locks.is_some())
                .count()
                == 1,
            "and nowhere else"
        );
    }

    /// The process died before the create was submitted, or Platform refused it: there is
    /// no identity for the lock, which stays resumable.
    #[tokio::test]
    async fn should_leave_a_lock_that_created_no_identity_resumable() {
        let (_, out_point) = lock_out_point(0);
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        sdk.mock()
            .expect_fetch(identity_id_for_out_point(out_point), None::<Identity>)
            .await
            .unwrap();
        let (wallet, store) = wallet_on(sdk).await;
        track_registration(&wallet, AssetLockStatus::ChainLocked).await;

        let (recovery, seed_reads) = recover(&wallet).await;

        assert_eq!(recovery, RegistrationRecovery::default());
        assert_eq!(
            seed_reads, 0,
            "no identity was found, so the seed is not read"
        );
        assert_eq!(
            lock_status(&wallet, &out_point).await,
            AssetLockStatus::ChainLocked
        );
        assert_eq!(holder_of_index(&wallet).await, None);
        assert!(store.take().is_empty(), "nothing is stored");
    }

    /// Platform does not answer (the mock has no answer for the lookup): nothing changes,
    /// the lock is counted, and the locks after it are counted without being asked about.
    #[tokio::test]
    async fn should_change_nothing_and_count_the_locks_platform_did_not_answer_for() {
        let (wallet, store) = wallet_on(dash_sdk::SdkBuilder::new_mock().build().unwrap()).await;
        let out_point = track_registration(&wallet, AssetLockStatus::InstantSendLocked).await;
        track(
            &wallet,
            1,
            AssetLockFundingType::IdentityRegistration,
            AssetLockStatus::ChainLocked,
            None,
        )
        .await;

        let (recovery, seed_reads) = recover(&wallet).await;

        assert_eq!(
            recovery,
            RegistrationRecovery {
                recovered: 0,
                unanswered: 2
            }
        );
        assert_eq!(seed_reads, 0);
        assert_eq!(
            lock_status(&wallet, &out_point).await,
            AssetLockStatus::InstantSendLocked
        );
        assert!(store.take().is_empty(), "nothing is stored");
    }

    /// The wallet holds the identity at the lock's index and the lock is not consumed
    /// (the process died in between, or an earlier store of the identity failed and left
    /// it in memory only). Holding it does not show it is on file: the identity Platform
    /// has is written again, with its key's breadcrumb, in the changeset that consumes the
    /// lock.
    #[tokio::test]
    async fn should_write_a_held_identity_again_with_the_lock_it_consumes() {
        let (_, out_point) = lock_out_point(0);
        let on_chain = identity_created_by(out_point);
        let (wallet, store) = wallet_on(sdk_holding(&on_chain).await).await;
        track_registration(&wallet, AssetLockStatus::ChainLocked).await;
        hold(&wallet, on_chain.clone(), INDEX).await;
        store.take();

        let (recovery, _) = recover(&wallet).await;

        assert_eq!(
            recovery,
            RegistrationRecovery {
                recovered: 1,
                unanswered: 0
            }
        );
        assert_eq!(
            lock_status(&wallet, &out_point).await,
            AssetLockStatus::Consumed
        );
        let stored = store.take();
        assert_eq!(stored.len(), 1, "one changeset: {stored:?}");
        assert!(stored[0].identities.is_some());
        assert_eq!(
            stored[0]
                .identity_keys
                .as_ref()
                .and_then(|keys| keys.upserts.get(&(on_chain.id(), 0)))
                .and_then(|key| key.derivation_indices),
            Some(IdentityKeyDerivationIndices {
                identity_index: INDEX,
                key_index: 0,
            })
        );
        assert!(stored[0].asset_locks.is_some());
    }

    /// An identity at the lock's id that carries no MASTER key the wallet derives at the
    /// lock's index is not the wallet's: it is not recorded. Platform has spent the lock,
    /// so it is marked consumed, and the next launch does not read the seed for it again.
    #[tokio::test]
    async fn should_consume_the_lock_of_an_identity_without_the_wallets_master_key() {
        let (_, out_point) = lock_out_point(0);
        let mut foreign = bip32_identity(&[9u8; 64], NETWORK, INDEX, 0);
        foreign.set_id(identity_id_for_out_point(out_point));
        let (wallet, _) = wallet_on(sdk_holding(&foreign).await).await;
        track_registration(&wallet, AssetLockStatus::ChainLocked).await;

        let (recovery, seed_reads) = recover(&wallet).await;

        assert_eq!(recovery, RegistrationRecovery::default());
        assert_eq!(seed_reads, 1);
        assert_eq!(holder_of_index(&wallet).await, None);
        assert_eq!(
            lock_status(&wallet, &out_point).await,
            AssetLockStatus::Consumed
        );

        let (recovery, seed_reads) = recover(&wallet).await;

        assert_eq!(recovery, RegistrationRecovery::default());
        assert_eq!(seed_reads, 0, "a settled lock is not looked at again");
    }

    /// The wallet holds another identity at the lock's index. A wallet holds one identity
    /// at an index: the holder stays, the lock's identity is not recorded, and the spent
    /// lock is marked consumed.
    #[tokio::test]
    async fn should_keep_the_identity_the_index_holds_and_consume_the_lock() {
        let (_, out_point) = lock_out_point(0);
        let on_chain = identity_created_by(out_point);
        let holder = post_quantum_identity(&SEED, NETWORK, INDEX, 0xB2);
        let (wallet, _) = wallet_on(sdk_holding(&on_chain).await).await;
        track_registration(&wallet, AssetLockStatus::ChainLocked).await;
        hold(&wallet, holder.clone(), INDEX).await;

        let (recovery, _) = recover(&wallet).await;

        assert_eq!(recovery, RegistrationRecovery::default());
        assert_eq!(holder_of_index(&wallet).await, Some(holder.id()));
        assert!(!knows(&wallet, &on_chain.id()).await);
        assert_eq!(
            lock_status(&wallet, &out_point).await,
            AssetLockStatus::Consumed
        );
    }

    /// An identity the wallet only watches (looked up by name, say) is not moved into a
    /// slot here, and its lock is not consumed over it: the wallet would be left with a
    /// consumed lock and no identity of its own.
    #[tokio::test]
    async fn should_leave_the_lock_of_an_identity_the_wallet_only_watches() {
        let (_, out_point) = lock_out_point(0);
        let on_chain = identity_created_by(out_point);
        let (wallet, _) = wallet_on(sdk_holding(&on_chain).await).await;
        track_registration(&wallet, AssetLockStatus::ChainLocked).await;
        {
            let identity_wallet = wallet.identity();
            let mut wm = identity_wallet.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet.wallet_id()).unwrap();
            info.identity_manager
                .add_out_of_wallet_identity(on_chain.clone(), &identity_wallet.persister)
                .unwrap();
        }

        let (recovery, _) = recover(&wallet).await;

        assert_eq!(
            recovery,
            RegistrationRecovery {
                recovered: 0,
                unanswered: 1
            }
        );
        assert_eq!(holder_of_index(&wallet).await, None);
        assert_eq!(
            lock_status(&wallet, &out_point).await,
            AssetLockStatus::ChainLocked
        );
    }

    /// A status on file shows what reached the store, not whether the process that wrote
    /// it went on to submit: a registration lock whose row still says `Built` is asked
    /// about. Consumed locks, a wallet drain's lock and a top-up lock are not.
    #[tokio::test]
    async fn should_ask_about_every_unconsumed_registration_lock_and_no_other() {
        let (_, built) = lock_out_point(0);
        let on_chain = identity_created_by(built);
        let (wallet, _) = wallet_on(sdk_holding(&on_chain).await).await;
        track_registration(&wallet, AssetLockStatus::Built).await;
        let skipped = [
            track(
                &wallet,
                1,
                AssetLockFundingType::IdentityRegistration,
                AssetLockStatus::Consumed,
                None,
            )
            .await,
            track(
                &wallet,
                2,
                AssetLockFundingType::IdentityRegistration,
                AssetLockStatus::ChainLocked,
                Some([1; 16]),
            )
            .await,
            track(
                &wallet,
                3,
                AssetLockFundingType::IdentityTopUp,
                AssetLockStatus::ChainLocked,
                None,
            )
            .await,
        ];
        let before = [
            lock_status(&wallet, &skipped[0]).await,
            lock_status(&wallet, &skipped[1]).await,
            lock_status(&wallet, &skipped[2]).await,
        ];

        // The mock answers for the `Built` lock alone: a lookup for any other would fail
        // and be counted.
        let (recovery, _) = recover(&wallet).await;

        assert_eq!(
            recovery,
            RegistrationRecovery {
                recovered: 1,
                unanswered: 0
            }
        );
        assert_eq!(
            lock_status(&wallet, &built).await,
            AssetLockStatus::Consumed
        );
        for (out_point, before) in skipped.iter().zip(before) {
            assert_eq!(lock_status(&wallet, out_point).await, before);
        }
    }

    /// Without the wallet's seed (no resolver, or one that gives another wallet's seed) the
    /// identity cannot be shown to be this wallet's: nothing is recorded, the lock stays,
    /// and it is counted for a later call.
    #[tokio::test]
    async fn should_leave_the_lock_for_later_when_the_wallets_seed_is_not_available() {
        let (_, out_point) = lock_out_point(0);
        let on_chain = identity_created_by(out_point);
        let other_seed = || Ok(Zeroizing::new([9u8; 64]));
        let resolvers: [Option<IdentityKeySeedResolver<'_>>; 2] = [None, Some(&other_seed)];
        for key_seed in resolvers {
            let (wallet, _) = wallet_on(sdk_holding(&on_chain).await).await;
            track_registration(&wallet, AssetLockStatus::ChainLocked).await;

            let recovery = wallet
                .identity()
                .recover_registered_identities(key_seed)
                .await
                .unwrap();

            assert_eq!(
                recovery,
                RegistrationRecovery {
                    recovered: 0,
                    unanswered: 1
                }
            );
            assert_eq!(holder_of_index(&wallet).await, None);
            assert_eq!(
                lock_status(&wallet, &out_point).await,
                AssetLockStatus::ChainLocked
            );
        }
    }

    /// Refuses every changeset that carries an identity or its keys, and counts the
    /// changesets that brought an asset lock. It does not commit a changeset whole.
    #[derive(Default)]
    struct IdentityRefusingStore(AtomicUsize);

    impl PlatformWalletPersistence for IdentityRefusingStore {
        fn store(
            &self,
            _: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            if changeset.asset_locks.is_some() {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
            if changeset.identities.is_some() || changeset.identity_keys.is_some() {
                return Err(PersistenceError::backend("identity rows refused"));
            }
            Ok(())
        }
        fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    struct Events;
    impl EventHandler for Events {}
    impl PlatformEventHandler for Events {}

    /// A wallet restored from [`SEED`] over a store that refuses identities.
    async fn wallet_refusing_identities(
        sdk: Sdk,
    ) -> (Arc<PlatformWallet>, Arc<IdentityRefusingStore>) {
        let store = Arc::new(IdentityRefusingStore::default());
        let manager = PlatformWalletManager::new(Arc::new(sdk), store.clone(), Arc::new(Events));
        let wallet = manager
            .create_wallet_from_seed_bytes(
                NETWORK,
                &SEED,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .unwrap();
        (wallet, store)
    }

    /// The lock is the only record that the identity is owed to the wallet. A store that
    /// refuses the identity leaves the lock as it was, and the wallet without the identity
    /// for the session too, so a second call in the same process tries the store again
    /// instead of consuming the lock for an identity that is not on file. The store does
    /// not commit a changeset whole, so it is never handed the lock's consumed row: it
    /// could have kept that row of a changeset whose identity it refused.
    #[tokio::test]
    async fn should_keep_the_lock_when_the_identity_cannot_be_stored() {
        let (_, out_point) = lock_out_point(0);
        let on_chain = identity_created_by(out_point);
        let (wallet, store) = wallet_refusing_identities(sdk_holding(&on_chain).await).await;
        track_registration(&wallet, AssetLockStatus::ChainLocked).await;

        for _ in 0..2 {
            let (recovery, _) = recover(&wallet).await;

            assert_eq!(
                recovery,
                RegistrationRecovery {
                    recovered: 0,
                    unanswered: 1
                }
            );
            assert!(!knows(&wallet, &on_chain.id()).await);
            assert_eq!(
                lock_status(&wallet, &out_point).await,
                AssetLockStatus::ChainLocked
            );
        }
        assert_eq!(store.0.load(Ordering::SeqCst), 0, "no lock row was sent");
    }

    /// On a store that does not commit a changeset whole, the lock's consumed row is
    /// written after the identity's changeset, never in it.
    #[tokio::test]
    async fn should_write_the_lock_after_the_identity_on_a_store_that_may_keep_part() {
        let (_, out_point) = lock_out_point(0);
        let on_chain = identity_created_by(out_point);
        let (wallet, store) = restored_wallet(sdk_holding(&on_chain).await, &SEED, NETWORK).await;
        track_registration(&wallet, AssetLockStatus::ChainLocked).await;

        let (recovery, _) = recover(&wallet).await;

        assert_eq!(recovery.recovered, 1);
        let stored = store.take();
        let identity_at = stored
            .iter()
            .position(|changeset| changeset.identity_keys.is_some())
            .expect("the identity reaches the store");
        let lock_at = stored
            .iter()
            .position(|changeset| changeset.asset_locks.is_some())
            .expect("the consumed lock reaches the store");
        assert!(identity_at < lock_at, "{stored:?}");
    }

    /// Keeps identities and refuses every changeset that brings an asset lock. It does
    /// not commit a changeset whole.
    #[derive(Default)]
    struct LockRefusingStore;

    impl PlatformWalletPersistence for LockRefusingStore {
        fn store(
            &self,
            _: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            if changeset.asset_locks.is_some() {
                return Err(PersistenceError::backend("lock rows refused"));
            }
            Ok(())
        }
        fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    /// The identity is stored and the lock's row, written after it, is refused: the wallet
    /// holds the identity, the lock is not consumed, nothing is reported as recovered, and
    /// a second call in the same process tries again.
    #[tokio::test]
    async fn should_keep_the_lock_unconsumed_when_its_row_cannot_be_stored_after_the_identity() {
        let (_, out_point) = lock_out_point(0);
        let on_chain = identity_created_by(out_point);
        let manager = PlatformWalletManager::new(
            Arc::new(sdk_holding(&on_chain).await),
            Arc::new(LockRefusingStore),
            Arc::new(Events),
        );
        let wallet = manager
            .create_wallet_from_seed_bytes(
                NETWORK,
                &SEED,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .unwrap();
        track_registration(&wallet, AssetLockStatus::ChainLocked).await;

        for _ in 0..2 {
            let (recovery, _) = recover(&wallet).await;

            assert_eq!(
                recovery,
                RegistrationRecovery {
                    recovered: 0,
                    unanswered: 1
                }
            );
            assert_eq!(holder_of_index(&wallet).await, Some(on_chain.id()));
            assert_eq!(
                lock_status(&wallet, &out_point).await,
                AssetLockStatus::ChainLocked
            );
            assert!(
                wallet
                    .identity()
                    .wallet_manager
                    .read()
                    .await
                    .get_wallet_info(&wallet.wallet_id())
                    .unwrap()
                    .identity_manager
                    .identity_scan_is_incomplete(&wallet.wallet_id()),
                "the scan stays owed"
            );
        }
    }

    /// A settlement the store refuses leaves the identity the wallet holds as it was: a
    /// later refresh still sees the newer revision as new and stores its keys.
    #[tokio::test]
    async fn should_leave_a_held_identity_as_it_was_when_its_settlement_cannot_be_stored() {
        let (_, out_point) = lock_out_point(0);
        let held = identity_created_by(out_point);
        let mut on_chain = held.clone();
        on_chain.set_revision(1);
        let (wallet, _) = wallet_refusing_identities(sdk_holding(&on_chain).await).await;
        track_registration(&wallet, AssetLockStatus::ChainLocked).await;
        hold(&wallet, held, INDEX).await;

        let (recovery, _) = recover(&wallet).await;

        assert_eq!(
            recovery,
            RegistrationRecovery {
                recovered: 0,
                unanswered: 1
            }
        );
        assert_eq!(held_revision(&wallet).await, Some(0));
        assert_eq!(
            lock_status(&wallet, &out_point).await,
            AssetLockStatus::ChainLocked
        );
    }

    /// An answer older than the revision the wallet holds does not carry every key of that
    /// revision: nothing is stored and the lock is left for a later call.
    #[tokio::test]
    async fn should_leave_the_lock_when_platform_answers_with_an_older_revision_than_held() {
        let (_, out_point) = lock_out_point(0);
        let on_chain = identity_created_by(out_point);
        let mut held = on_chain.clone();
        held.set_revision(2);
        let (wallet, store) = wallet_on(sdk_holding(&on_chain).await).await;
        track_registration(&wallet, AssetLockStatus::ChainLocked).await;
        hold(&wallet, held, INDEX).await;
        store.take();

        let (recovery, _) = recover(&wallet).await;

        assert_eq!(
            recovery,
            RegistrationRecovery {
                recovered: 0,
                unanswered: 1
            }
        );
        assert_eq!(held_revision(&wallet).await, Some(2));
        assert_eq!(
            lock_status(&wallet, &out_point).await,
            AssetLockStatus::ChainLocked
        );
        assert!(store.take().is_empty(), "nothing is stored");
    }

    /// A handle taken before its wallet was removed and re-created under the same id
    /// settles nothing in the replacement: its lock stays, and it receives no identity.
    #[tokio::test]
    async fn should_settle_nothing_in_a_wallet_recreated_under_the_handles_id() {
        let (_, out_point) = lock_out_point(0);
        let on_chain = identity_created_by(out_point);
        let manager = PlatformWalletManager::new(
            Arc::new(sdk_holding(&on_chain).await),
            Arc::new(CapturingStore::default()),
            Arc::new(Events),
        );
        let create = || {
            manager.create_wallet_from_seed_bytes(
                NETWORK,
                &SEED,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
        };
        let stale = create().await.unwrap().identity().clone();
        manager.remove_wallet(&stale.wallet_id).await.unwrap();
        let replacement = create().await.unwrap();
        assert_eq!(replacement.wallet_id(), stale.wallet_id);
        track_registration(&replacement, AssetLockStatus::ChainLocked).await;
        let lock_identity = stale
            .fetch_lock_identity(out_point, None)
            .await
            .unwrap()
            .expect("Platform holds the lock's identity");
        let key_decisions = stale
            .derive_key_breadcrumbs(&lock_identity.identity, INDEX, NETWORK, Some(&SEED))
            .await
            .unwrap();

        let settled = stale
            .settle_registration_lock(
                out_point,
                INDEX,
                lock_identity,
                key_decisions,
                HeldIndex::RetireLock,
            )
            .await;

        assert!(
            matches!(settled, Err(PlatformWalletError::WalletNotFound(_))),
            "a stale handle settles nothing"
        );
        assert_eq!(holder_of_index(&replacement).await, None);
        assert_eq!(
            lock_status(&replacement, &out_point).await,
            AssetLockStatus::ChainLocked
        );
    }

    /// The first identity of a wallet that no identity scan has left a verdict for does
    /// not show that the wallet has no other: recording it leaves a scan owed, which the
    /// launch sequence reads before it trusts the identities on file.
    #[tokio::test]
    async fn should_leave_an_identity_scan_owed_when_it_records_a_wallets_first_identity() {
        let (_, out_point) = lock_out_point(0);
        let on_chain = identity_created_by(out_point);
        let (wallet, _) = wallet_on(sdk_holding(&on_chain).await).await;
        track_registration(&wallet, AssetLockStatus::ChainLocked).await;
        assert!(!scan_is_owed(&wallet).await);

        recover(&wallet).await;

        assert_eq!(holder_of_index(&wallet).await, Some(on_chain.id()));
        assert!(scan_is_owed(&wallet).await);
    }

    /// A wallet that already holds an identity, or whose last scan left a verdict, owes no
    /// scan for one more identity: the verdict on record stays as it is.
    #[tokio::test]
    async fn should_leave_the_scan_verdict_of_a_wallet_that_already_holds_an_identity() {
        let (_, out_point) = lock_out_point(0);
        let on_chain = identity_created_by(out_point);
        let (wallet, _) = wallet_on(sdk_holding(&on_chain).await).await;
        track_registration(&wallet, AssetLockStatus::ChainLocked).await;
        hold(&wallet, bip32_identity(&SEED, NETWORK, 0, 0xC3), 0).await;

        recover(&wallet).await;

        assert_eq!(holder_of_index(&wallet).await, Some(on_chain.id()));
        assert!(!scan_is_owed(&wallet).await);
    }
}
