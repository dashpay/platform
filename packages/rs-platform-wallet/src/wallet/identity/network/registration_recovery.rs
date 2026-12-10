//! Settling registration asset locks that created their identity without the wallet
//! recording it.
//!
//! A registration submits its identity create and waits for Platform's answer; the identity
//! is recorded, and the lock marked consumed, only once the answer arrives. A process that
//! dies during the wait leaves an identity Platform created and charged for, a wallet that
//! does not hold it, and a lock that still looks resumable. Nothing on file says the create
//! was sent, and nothing needs to: Platform derives the identity's id from the lock's
//! outpoint alone, and the tracked lock holds the identity index it was built for, so one
//! lookup by lock tells whether the identity exists, and a load by index records it.

use dash_sdk::platform::dashpay::identity_id_for_out_point;
use dash_sdk::platform::Fetch;
use dashcore::OutPoint;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::Identity;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use zeroize::Zeroizing;

use crate::error::PlatformWalletError;
use crate::wallet::asset_lock::tracked::AssetLockStatus;

use super::new_identity_keys::IdentityKeySeedResolver;
use super::*;

/// What [`IdentityWallet::recover_registered_identities`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RegistrationRecovery {
    /// Locks marked consumed because the wallet now holds the identity each created.
    pub recovered: u32,
    /// Locks left as they were because a lookup got no answer, the identity could not be
    /// stored, or the wallet's seed was needed and not available. A later call asks again.
    pub unanswered: u32,
}

/// Where the wallet's seed comes from when an identity has to be loaded.
enum SeedSource {
    /// The wallet holds its keys in process.
    Resident,
    /// The seed lives with the host and has not been asked for yet.
    Unresolved,
    /// The host's seed, shown to be this wallet's.
    Resolved(Zeroizing<[u8; 64]>),
    /// No resolver, a resolver that failed, or a seed of another wallet.
    Unavailable,
}

impl IdentityWallet {
    /// Record every identity a tracked registration lock of this wallet created without the
    /// wallet recording it, and mark those locks consumed.
    ///
    /// Asks Platform, for each registration lock that may have been submitted (not `Built`,
    /// not consumed, not a wallet drain's), for the identity whose id it derives from the
    /// lock's outpoint:
    /// - none: the lock is left as it is, still resumable;
    /// - one the wallet holds in a registration slot: the lock is marked consumed;
    /// - one the wallet does not hold: the lock's identity index is loaded as any index is
    ///   ([`Self::load_identity_by_index`]), which finds the identity by the MASTER key the
    ///   wallet derives there and stores it with its keys' derivation breadcrumbs. When that
    ///   load took the lock's identity, the lock is marked consumed; an identity that does
    ///   not carry the wallet's MASTER key at that index is left alone, with its lock.
    ///
    /// It submits nothing and builds nothing. A lookup that got no answer changes nothing
    /// and is counted, so calling again (the next launch, or once the network is back) is
    /// both safe and the way to finish.
    ///
    /// `key_seed` gives the seed of a wallet that holds no private key in process; it is
    /// asked for at most once, only after a lock's identity was found that the wallet does
    /// not hold, and used only once shown to be this wallet's. A wallet that holds its keys
    /// never asks for it.
    pub async fn recover_registered_identities(
        &self,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
    ) -> Result<RegistrationRecovery, PlatformWalletError> {
        let (locks, mut seed) = {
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
                        && lock.status != AssetLockStatus::Built
                        && lock.operation_id.is_none()
                })
                .map(|lock| (lock.out_point, lock.identity_index))
                .collect();
            let seed = if wallet.is_external_signable() || wallet.is_watch_only() {
                SeedSource::Unresolved
            } else {
                SeedSource::Resident
            };
            (locks, seed)
        };

        let mut recovery = RegistrationRecovery::default();
        for (out_point, identity_index) in locks {
            let identity_id = identity_id_for_out_point(out_point);
            match Identity::fetch(&self.sdk, identity_id).await {
                Ok(Some(_)) => {}
                Ok(None) => continue,
                Err(error) => {
                    tracing::warn!(
                        %out_point,
                        %error,
                        "could not ask Platform whether a registration lock created its identity"
                    );
                    recovery.unanswered += 1;
                    continue;
                }
            }

            if !self.holds_identity(&identity_id).await {
                if matches!(seed, SeedSource::Unresolved) {
                    seed = self.resolve_recovery_seed(key_seed).await;
                }
                let loaded = match &seed {
                    SeedSource::Resident => self.load_identity_by_index(identity_index).await,
                    SeedSource::Resolved(seed) => {
                        self.load_identity_by_index_from_seed(identity_index, seed)
                            .await
                    }
                    SeedSource::Unresolved | SeedSource::Unavailable => {
                        recovery.unanswered += 1;
                        continue;
                    }
                };
                match loaded {
                    Ok(Some(identity)) if identity.id() == identity_id => {
                        tracing::info!(
                            %out_point,
                            %identity_id,
                            identity_index,
                            "recorded the identity a registration lock had created"
                        );
                    }
                    Ok(_) => {
                        tracing::warn!(
                            %out_point,
                            identity_index,
                            "a registration lock created an identity that does not carry this \
                             wallet's master key at the lock's index; both are left as they are"
                        );
                        continue;
                    }
                    Err(error) => {
                        tracing::warn!(
                            %out_point,
                            identity_index,
                            %error,
                            "a registration lock created its identity, but it could not be \
                             recorded"
                        );
                        recovery.unanswered += 1;
                        continue;
                    }
                }
            }

            match self.asset_locks.consume_asset_lock(&out_point).await {
                Ok(_) => recovery.recovered += 1,
                Err(error) => {
                    tracing::warn!(
                        %out_point,
                        %error,
                        "a registration lock's identity is recorded, but the lock could not be \
                         marked consumed"
                    );
                    recovery.unanswered += 1;
                }
            }
        }
        Ok(recovery)
    }

    /// The host's seed for [`Self::recover_registered_identities`], once it is shown to be
    /// this wallet's.
    async fn resolve_recovery_seed(
        &self,
        key_seed: Option<IdentityKeySeedResolver<'_>>,
    ) -> SeedSource {
        let Some(resolve_seed) = key_seed else {
            tracing::warn!(
                "a registration lock created an identity this wallet does not hold, and no \
                 seed was given to load it with"
            );
            return SeedSource::Unavailable;
        };
        let seed = match resolve_seed() {
            Ok(seed) => seed,
            Err(error) => {
                tracing::warn!(
                    %error,
                    "could not read the wallet's seed to load an identity a registration lock \
                     created"
                );
                return SeedSource::Unavailable;
            }
        };
        match self.refuse_a_seed_of_another_wallet(&seed).await {
            Ok(()) => SeedSource::Resolved(seed),
            Err(error) => {
                tracing::warn!(
                    %error,
                    "the seed given to load an identity a registration lock created is not \
                     shown to be this wallet's"
                );
                SeedSource::Unavailable
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::master_key_lookup::test_support::{
        bip32_identity, expect_index_lookups, restored_wallet,
    };
    use super::super::signing_key::tests::CapturingStore;
    use super::*;
    use crate::changeset::IdentityKeyDerivationIndices;
    use crate::wallet::asset_lock::tracked::TrackedAssetLock;
    use crate::PlatformWallet;
    use dash_sdk::Sdk;
    use dashcore::Transaction;
    use dpp::identity::accessors::IdentitySettersV0;
    use dpp::identity::KeyType;
    use dpp::prelude::Identifier;
    use key_wallet::Network;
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
    /// whose seed lives in the host's keychain does: its seed comes from the resolver.
    async fn wallet_on(sdk: Sdk) -> (Arc<PlatformWallet>, Arc<CapturingStore>) {
        restored_wallet(sdk, &SEED, NETWORK).await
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

    /// The process died while the registration waited for Platform's answer: the identity
    /// exists on Platform, the wallet does not hold it and its lock still looks resumable.
    /// The recovery records the identity at the lock's index, with the breadcrumb its key
    /// signs by, and marks the lock consumed, in memory and in what reaches the store.
    #[tokio::test]
    async fn should_record_the_identity_a_registration_lock_created_and_consume_the_lock() {
        let (_, out_point) = lock_out_point(0);
        let on_chain = identity_created_by(out_point);
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        sdk.mock()
            .expect_fetch(on_chain.id(), Some(on_chain.clone()))
            .await
            .unwrap();
        expect_index_lookups(
            &mut sdk,
            &SEED,
            NETWORK,
            INDEX,
            &[(KeyType::ECDSA_SECP256K1, on_chain.clone())],
        )
        .await;
        let (wallet, store) = wallet_on(sdk).await;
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
        assert_eq!(seed_reads, 1, "the seed is read once, to load the identity");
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
        let lock = stored
            .iter()
            .filter_map(|changeset| changeset.asset_locks.as_ref())
            .find_map(|locks| locks.asset_locks.get(&out_point))
            .expect("the consumed lock reaches the store");
        assert_eq!(lock.status, AssetLockStatus::Consumed);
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

    /// With no answer from Platform (no network at launch) nothing is written and the lock
    /// is counted, so the next call asks again.
    #[tokio::test]
    async fn should_change_nothing_and_count_a_lock_platform_did_not_answer_for() {
        // The mock has no answer for the lookup, which fails it.
        let sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        let (wallet, store) = wallet_on(sdk).await;
        let out_point = track_registration(&wallet, AssetLockStatus::InstantSendLocked).await;

        let (recovery, seed_reads) = recover(&wallet).await;

        assert_eq!(
            recovery,
            RegistrationRecovery {
                recovered: 0,
                unanswered: 1
            }
        );
        assert_eq!(seed_reads, 0);
        assert_eq!(
            lock_status(&wallet, &out_point).await,
            AssetLockStatus::InstantSendLocked
        );
        assert!(store.take().is_empty(), "nothing is stored");
    }

    /// The identity was stored and the process died before the lock was marked consumed, or
    /// a wallet restored from its seed found the identity by a scan while its lock was
    /// reconstructed from the chain: only the lock is settled, with no load.
    #[tokio::test]
    async fn should_only_consume_the_lock_of_an_identity_the_wallet_already_holds() {
        let (_, out_point) = lock_out_point(0);
        let on_chain = identity_created_by(out_point);
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        sdk.mock()
            .expect_fetch(on_chain.id(), Some(on_chain.clone()))
            .await
            .unwrap();
        let (wallet, _) = wallet_on(sdk).await;
        track_registration(&wallet, AssetLockStatus::RecoveredFromChain).await;
        {
            let mut wm = wallet.identity().wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet.wallet_id()).unwrap();
            info.identity_manager
                .add_identity_unstored(on_chain.clone(), INDEX, wallet.wallet_id())
                .unwrap();
        }

        let (recovery, seed_reads) = recover(&wallet).await;

        assert_eq!(
            recovery,
            RegistrationRecovery {
                recovered: 1,
                unanswered: 0
            }
        );
        assert_eq!(seed_reads, 0, "an identity the wallet holds needs no load");
        assert_eq!(
            lock_status(&wallet, &out_point).await,
            AssetLockStatus::Consumed
        );
    }

    /// An identity at the lock's id that does not carry the wallet's MASTER key at the
    /// lock's index is not this wallet's to place there: it and the lock are left alone.
    #[tokio::test]
    async fn should_leave_an_identity_without_the_wallets_master_key_and_its_lock() {
        let (_, out_point) = lock_out_point(0);
        let on_chain = identity_created_by(out_point);
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        sdk.mock()
            .expect_fetch(on_chain.id(), Some(on_chain.clone()))
            .await
            .unwrap();
        // No identity carries a MASTER key the wallet derives at the index.
        expect_index_lookups(&mut sdk, &SEED, NETWORK, INDEX, &[]).await;
        let (wallet, _) = wallet_on(sdk).await;
        track_registration(&wallet, AssetLockStatus::ChainLocked).await;

        let (recovery, seed_reads) = recover(&wallet).await;

        assert_eq!(recovery, RegistrationRecovery::default());
        assert_eq!(seed_reads, 1);
        assert_eq!(holder_of_index(&wallet).await, None);
        assert_eq!(
            lock_status(&wallet, &out_point).await,
            AssetLockStatus::ChainLocked
        );
    }

    /// Only a registration lock that may have been submitted is asked about: not one still
    /// `Built`, not a lock of another funding type, not a wallet drain's (settled by its own
    /// reconciliation) and not a consumed one. The mock answers no lookup, so one made
    /// would be counted.
    #[tokio::test]
    async fn should_ask_only_about_registration_locks_that_may_have_been_submitted() {
        let sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        let (wallet, _) = wallet_on(sdk).await;
        let registration = AssetLockFundingType::IdentityRegistration;
        track(&wallet, 0, registration, AssetLockStatus::Built, None).await;
        track(&wallet, 1, registration, AssetLockStatus::Consumed, None).await;
        track(
            &wallet,
            2,
            registration,
            AssetLockStatus::ChainLocked,
            Some([1; 16]),
        )
        .await;
        track(
            &wallet,
            3,
            AssetLockFundingType::IdentityTopUp,
            AssetLockStatus::ChainLocked,
            None,
        )
        .await;

        let (recovery, seed_reads) = recover(&wallet).await;

        assert_eq!(recovery, RegistrationRecovery::default());
        assert_eq!(seed_reads, 0);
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
            let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
            sdk.mock()
                .expect_fetch(on_chain.id(), Some(on_chain.clone()))
                .await
                .unwrap();
            let (wallet, _) = wallet_on(sdk).await;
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
}
