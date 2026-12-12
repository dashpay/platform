//! DashPay invitation create + claim flows (DIP-13 sub-feature 3').

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

use dash_sdk::platform::dashpay::InvitationError;
pub use dash_sdk::platform::dashpay::{
    InvitationClaimStatus, MAX_INVITATION_DUFFS, MAX_INVITATION_TTL_SECS, MIN_INVITATION_DUFFS,
};
use dash_sdk::platform::transition::put_settings::PutSettings;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::prelude::{AssetLockProof, Identifier};
use key_wallet::bip32::{ChildNumber, DerivationPath};
use key_wallet::signer::ExtendedPubKeySigner;
use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;
use zeroize::Zeroize;

use crate::changeset::{
    InvitationChangeSet, InvitationEntry, InvitationStatus, PersistenceCapabilities,
    PlatformWalletChangeSet,
};
use crate::error::PlatformWalletError;
use crate::wallet::identity::crypto::{encode_invitation_uri, InviterInfo, ParsedInvitation};
use crate::wallet::identity::network::contact_requests::ContactCryptoProvider;
use crate::wallet::identity::state::manager::NewIdentityKeyOrigin;
use crate::wallet::persister::NotDurable;

use super::*;

/// A freshly-created invitation: the shareable link plus tracking metadata for reclaim.
pub struct Invitation {
    /// `dashpay://invite?…` link containing the bearer voucher key (never log or persist).
    pub uri: String,
    /// Funding asset lock outpoint.
    pub out_point: dashcore::OutPoint,
    /// Amount locked (duffs).
    pub amount_duffs: u64,
    /// Advisory expiry (unix seconds).
    pub expiry_unix: u32,
}

impl std::fmt::Debug for Invitation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Invitation")
            .field("uri", &"<redacted>")
            .field("out_point", &self.out_point)
            .field("amount_duffs", &self.amount_duffs)
            .field("expiry_unix", &self.expiry_unix)
            .finish()
    }
}

fn funding_index_from_path(path: &DerivationPath) -> Option<u32> {
    match path.as_ref().last().copied() {
        Some(ChildNumber::Hardened(index)) | Some(ChildNumber::Normal(index)) => Some(index.get()),
        _ => None,
    }
}

impl IdentityWallet {
    /// Durably record an already-funded inviter voucher row, retrying once if another flush took
    /// and dropped/unsettled the buffered entry.
    fn record_funded_invitation(&self, entry: InvitationEntry) -> Result<(), PlatformWalletError> {
        let mut inv_cs = InvitationChangeSet::default();
        inv_cs.invitations.insert(entry.out_point, entry);
        let record = || PlatformWalletChangeSet {
            invitations: Some(inv_cs.clone()),
            ..Default::default()
        };
        let recorded = match self.persister.store_durably(record()) {
            Err(NotDurable::Lost | NotDurable::OtherFlushUnsettled) => {
                self.persister.store_durably(record())
            }
            recorded => recorded,
        };
        recorded.map_err(|e| {
            PlatformWalletError::AssetLockTransaction(format!(
                "the invitation voucher is funded but its record could not be \
                 persisted (it would be missing from Sent invitations and \
                 unreclaimable): {e}"
            ))
        })
    }

    /// Create a DashPay invitation: validate bounds & persistence capabilities, broadcast the
    /// voucher asset lock, durably record it, wait for IS proof, and encode the link.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_invitation<AS, CP>(
        &self,
        amount_duffs: u64,
        funding_account_index: u32,
        inviter: Option<InviterInfo>,
        expiry_unix: u32,
        created_at_secs: u32,
        asset_lock_signer: &AS,
        crypto_provider: &CP,
    ) -> Result<Invitation, PlatformWalletError>
    where
        AS: ExtendedPubKeySigner + Send + Sync,
        CP: ContactCryptoProvider + Send + Sync,
    {
        if amount_duffs < MIN_INVITATION_DUFFS {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "invitation amount {amount_duffs} is below the minimum {MIN_INVITATION_DUFFS} \
                 duffs; a smaller voucher cannot fund identity registration, so the invitation \
                 could be neither claimed nor reclaimed"
            )));
        }
        if amount_duffs > MAX_INVITATION_DUFFS {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "invitation amount {amount_duffs} exceeds the cap {MAX_INVITATION_DUFFS} duffs"
            )));
        }
        if expiry_unix == 0 {
            return Err(PlatformWalletError::InvalidIdentityData(
                "invitation expiry_unix must be set (non-zero)".to_string(),
            ));
        }

        let capabilities = self.persister.persistence_capabilities();
        let required = PersistenceCapabilities::INVITATION_CREATION;
        if !capabilities.contains(required) {
            let missing = capabilities.missing(required);
            return Err(PlatformWalletError::Persistence(format!(
                "invitation creation requires persistence capabilities {:?} \
                     (missing mask 0x{:x}): an incomplete backend could re-export \
                     the same bearer voucher key after a restart",
                missing.names(),
                missing.bits(),
            )));
        }

        let (path, out_point) = self
            .asset_locks
            .broadcast_funded_asset_lock(
                amount_duffs,
                funding_account_index,
                AssetLockFundingType::IdentityInvitation,
                0,
                asset_lock_signer,
            )
            .await
            .map_err(PlatformWalletError::without_held_lock)?;

        let uri = self
            .funded_invitation_uri(
                &path,
                out_point,
                amount_duffs,
                expiry_unix,
                created_at_secs,
                inviter.as_ref(),
                funding_account_index,
                crypto_provider,
            )
            .await?;

        Ok(Invitation {
            uri,
            out_point,
            amount_duffs,
            expiry_unix,
        })
    }

    /// Post-broadcast half of [`Self::create_invitation`]: durably record the voucher, wait for
    /// InstantSend finality, export and scrub the voucher key, and encode the URI.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn funded_invitation_uri<CP>(
        &self,
        path: &DerivationPath,
        out_point: dashcore::OutPoint,
        amount_duffs: u64,
        expiry_unix: u32,
        created_at_secs: u32,
        inviter: Option<&InviterInfo>,
        funding_account_index: u32,
        crypto_provider: &CP,
    ) -> Result<String, PlatformWalletError>
    where
        CP: ContactCryptoProvider + Send + Sync,
    {
        let recorded = AtomicBool::new(false);
        self.asset_locks
            .with_funded_lock(Some(out_point), async {
                if let Some(funding_index) = funding_index_from_path(path) {
                    self.record_funded_invitation(InvitationEntry {
                        out_point,
                        funding_index,
                        amount_duffs,
                        expiry_unix,
                        created_at_secs,
                        has_inviter: inviter.is_some(),
                        status: InvitationStatus::Created,
                    })?;
                    recorded.store(true, Ordering::Release);
                } else {
                    tracing::warn!(
                        "invitation funding path has no u32 index tail; \
                         skipping the local invitation record"
                    );
                }

                let proof = self
                    .asset_locks
                    .wait_for_funded_asset_lock_proof(&out_point, funding_account_index)
                    .await?;

                if !matches!(proof, AssetLockProof::Instant(_)) {
                    return Err(PlatformWalletError::AssetLockTransaction(
                        "InstantSend lock did not confirm in time (a ChainLock proof was \
                         produced), so no invitation link can be made from it; the funded \
                         voucher lock stays tracked — reclaim it rather than funding a new \
                         invitation"
                            .to_string(),
                    ));
                }

                let mut voucher_key = crypto_provider.export_invitation_private_key(path).await?;
                let uri_result =
                    encode_invitation_uri(&voucher_key, self.sdk.network, &proof, inviter);
                voucher_key.zeroize();
                Ok(uri_result?)
            })
            .await
            .map_err(|error| match recorded.load(Ordering::Acquire) {
                true => error,
                false => error.without_held_lock(),
            })
    }

    /// Return the identity ID this invitation would create without claiming it.
    pub async fn invitation_prospective_identity_id(
        &self,
        invitation: &ParsedInvitation,
    ) -> Result<Identifier, PlatformWalletError> {
        Ok(self
            .sdk
            .invitation_prospective_identity_id(invitation)
            .await?)
    }

    /// Return the value and claim status of an invitation.
    pub async fn invitation_claim_status(
        &self,
        invitation: &ParsedInvitation,
    ) -> Result<InvitationClaimStatus, PlatformWalletError> {
        Ok(self.sdk.invitation_claim_status(invitation).await?)
    }

    /// [`Self::invitation_claim_status`] plus whether this wallet holds the claimed identity in a
    /// registration slot (`Some(true)`), unclaimed (`Some(false)`), or unknown (`None`).
    pub async fn invitation_claim_status_for_identity(
        &self,
        invitation: &ParsedInvitation,
    ) -> Result<(InvitationClaimStatus, Option<bool>), PlatformWalletError> {
        let status = self.invitation_claim_status(invitation).await?;
        let claimed_by_this_wallet = self.invitation_claimed_by_this_wallet(&status).await;
        Ok((status, claimed_by_this_wallet))
    }

    async fn invitation_claimed_by_this_wallet(
        &self,
        status: &InvitationClaimStatus,
    ) -> Option<bool> {
        if !status.already_claimed {
            return Some(false);
        }
        self.holds_identity(&status.prospective_identity_id)
            .await
            .then_some(true)
    }

    async fn claim_refusal(&self, error: InvitationError) -> PlatformWalletError {
        let preflight = matches!(
            error,
            InvitationError::AlreadyClaimed {
                after_broadcast: false,
                ..
            }
        );
        let refusal = match error {
            InvitationError::AlreadyClaimed { identity_id, .. }
                if self.holds_identity(&identity_id).await =>
            {
                PlatformWalletError::InvitationClaimedByThisWallet { identity_id }
            }
            error => error.into(),
        };
        let refusal = match refusal {
            PlatformWalletError::InvitationClaimedByThisWallet { .. }
                if !self.is_current_generation().await =>
            {
                PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id))
            }
            refusal => refusal,
        };
        if preflight {
            refusal.before_dispatch()
        } else {
            refusal
        }
    }

    async fn is_current_generation(&self) -> bool {
        let wm = self.wallet_manager.read().await;
        self.current_wallet_and_info(&wm).is_some()
    }

    async fn holds_identity(&self, identity_id: &Identifier) -> bool {
        let wm = self.wallet_manager.read().await;
        self.current_wallet_and_info(&wm).is_some_and(|(_, info)| {
            let manager = &info.identity_manager;
            manager.identity_index(identity_id).is_some()
                && manager
                    .managed_identity(identity_id)
                    .is_some_and(|managed| managed.wallet_id == Some(self.wallet_id))
        })
    }

    /// Claim a DashPay invitation via the SDK and record the newly registered identity locally.
    pub async fn claim_invitation<S>(
        &self,
        invitation: ParsedInvitation,
        identity_index: u32,
        keys_map: BTreeMap<u32, IdentityPublicKey>,
        identity_signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Identity, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let identity = match self
            .sdk
            .claim_invitation(invitation, keys_map, identity_signer, settings)
            .await
        {
            Ok(identity) => identity,
            Err(error) => return Err(self.claim_refusal(error).await),
        };

        {
            let mut wm = self.wallet_manager.write().await;
            match self.current_wallet_info_mut(&mut wm) {
                Ok(info) => info.identity_manager.record_new_identity(
                    identity.clone(),
                    identity_index,
                    self.wallet_id,
                    NewIdentityKeyOrigin::derived_at_key_id(),
                    "claim_invitation",
                    &self.persister,
                ),
                Err(_) => {
                    tracing::warn!(
                        identity_id = %identity.id(),
                        "claim_invitation: identity registered on Platform but this wallet \
                         was removed or replaced while it ran; skipping local persistence"
                    );
                }
            }
        }

        Ok(identity)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use dash_sdk::SdkBuilder;
    use key_wallet::bip32::ChildIndex;
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Network;
    use zeroize::Zeroizing;

    use super::*;
    use crate::changeset::PlatformWalletPersistence;
    use crate::events::PlatformEventHandler;
    use crate::test_support::doubles::NoopEventHandler;
    use crate::{PlatformWallet, PlatformWalletManager};

    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";

    fn test_seed() -> Zeroizing<[u8; 64]> {
        Mnemonic::from_phrase(TEST_MNEMONIC)
            .expect("valid mnemonic")
            .to_seed("")
    }

    async fn wallet_on<P: PlatformWalletPersistence + 'static>(
        persistence: Arc<P>,
    ) -> (Arc<PlatformWalletManager<P>>, Arc<PlatformWallet>) {
        let sdk = Arc::new(SdkBuilder::new_mock().build().expect("mock sdk"));
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(PlatformWalletManager::new(sdk, persistence, handler));
        let wallet = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &test_seed(),
                WalletAccountCreationOptions::None,
                Some(0),
            )
            .await
            .expect("wallet creation");
        (manager, wallet)
    }

    #[test]
    fn funding_index_extraction_handles_all_tail_shapes() {
        let h = |n| ChildNumber::Hardened(ChildIndex::new_const(n));
        let n = |n| ChildNumber::Normal(ChildIndex::new_const(n));
        assert_eq!(
            funding_index_from_path(&DerivationPath::from(vec![h(9), n(1), h(5), h(3), n(42)])),
            Some(42)
        );
        assert_eq!(
            funding_index_from_path(&DerivationPath::from(vec![h(9), h(3), h(7)])),
            Some(7)
        );
        assert_eq!(
            funding_index_from_path(&DerivationPath::from(vec![
                n(3),
                ChildNumber::Normal256([0u8; 32])
            ])),
            None
        );
        assert_eq!(
            funding_index_from_path(&DerivationPath::from(Vec::<ChildNumber>::new())),
            None
        );
    }

    mod claimant {
        use super::{test_seed, wallet_on};
        use crate::wallet::identity::network::identity_handle::{
            derive_ecdsa_identity_auth_keypair_from_master, MASTER_KEY_INDEX,
        };
        use crate::wallet::identity::network::IdentityWallet;
        use crate::wallet::persister::NoPlatformPersistence;
        use crate::{PaymentDelivery, PlatformWalletError, PlatformWalletManager};
        use dash_sdk::platform::dashpay::{InvitationClaimStatus, InvitationError};
        use dpp::identity::accessors::IdentityGettersV0;
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::identity::v0::IdentityV0;
        use dpp::identity::{Identity, KeyType, Purpose, SecurityLevel};
        use dpp::platform_value::BinaryData;
        use dpp::prelude::Identifier;
        use key_wallet::bip32::ExtendedPrivKey;
        use key_wallet::wallet::initialization::WalletAccountCreationOptions;
        use key_wallet::Network;
        use std::collections::BTreeMap;
        use std::sync::Arc;

        async fn wallet_in_manager() -> (
            Arc<PlatformWalletManager<NoPlatformPersistence>>,
            IdentityWallet,
        ) {
            let (m, w) = wallet_on(Arc::new(NoPlatformPersistence)).await;
            (m, w.identity().clone())
        }

        fn claimed_at(identity_index: u32) -> Identity {
            let master = ExtendedPrivKey::new_master(Network::Testnet, &test_seed()[..]).unwrap();
            let pk = derive_ecdsa_identity_auth_keypair_from_master(
                &master,
                Network::Testnet,
                identity_index,
                MASTER_KEY_INDEX,
            )
            .unwrap()
            .public_key;
            let k = IdentityPublicKeyV0 {
                id: 0,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::MASTER,
                key_type: KeyType::ECDSA_SECP256K1,
                data: BinaryData::new(pk.to_vec()),
                ..Default::default()
            }
            .into();
            IdentityV0 {
                id: Identifier::new([1; 32]),
                public_keys: BTreeMap::from([(0, k)]),
                balance: 0,
                revision: 0,
            }
            .into()
        }

        fn status(
            prospective_identity_id: Identifier,
            already_claimed: bool,
        ) -> InvitationClaimStatus {
            InvitationClaimStatus {
                prospective_identity_id,
                amount_duffs: 0,
                is_instant: false,
                is_chain_locked: true,
                already_claimed,
            }
        }

        async fn record(wallet: &IdentityWallet, identity: &Identity, identity_index: u32) {
            wallet
                .write_wallet_info(|info| {
                    info.identity_manager
                        .add_identity(
                            identity.clone(),
                            identity_index,
                            wallet.wallet_id,
                            &wallet.persister,
                        )
                        .unwrap();
                    info.identity_manager
                        .managed_identity_mut(&identity.id())
                        .unwrap()
                        .wallet_id = Some(wallet.wallet_id);
                })
                .await
                .unwrap();
        }

        #[tokio::test]
        async fn should_classify_claimant_ownership_delivery_and_stale_handles() {
            let (_, wallet) = wallet_in_manager().await;
            let unrecorded = claimed_at(0).id();
            assert_eq!(
                wallet
                    .invitation_claimed_by_this_wallet(&status(unrecorded, false))
                    .await,
                Some(false)
            );
            assert_eq!(
                wallet
                    .invitation_claimed_by_this_wallet(&status(unrecorded, true))
                    .await,
                None
            );
            assert!(
                matches!(wallet.claim_refusal(InvitationError::AlreadyClaimed { identity_id: unrecorded, after_broadcast: true }).await, PlatformWalletError::InvitationAlreadyClaimed { identity_id } if identity_id == unrecorded)
            );

            let (_, wallet) = wallet_in_manager().await;
            let (ours, theirs) = (claimed_at(2), Identifier::new([9; 32]));
            record(&wallet, &ours, 2).await;
            assert_eq!(
                wallet
                    .invitation_claimed_by_this_wallet(&status(ours.id(), true))
                    .await,
                Some(true)
            );
            assert!(
                matches!(wallet.claim_refusal(InvitationError::AlreadyClaimed { identity_id: ours.id(), after_broadcast: true }).await, PlatformWalletError::InvitationClaimedByThisWallet { identity_id } if identity_id == ours.id())
            );
            assert_eq!(
                wallet
                    .invitation_claimed_by_this_wallet(&status(theirs, true))
                    .await,
                None
            );
            assert!(
                matches!(wallet.claim_refusal(InvitationError::AlreadyClaimed { identity_id: theirs, after_broadcast: true }).await, PlatformWalletError::InvitationAlreadyClaimed { identity_id } if identity_id == theirs)
            );

            for identity_id in [ours.id(), theirs] {
                let pre = wallet
                    .claim_refusal(InvitationError::AlreadyClaimed {
                        identity_id,
                        after_broadcast: false,
                    })
                    .await;
                assert_eq!(pre.payment_delivery(), PaymentDelivery::NotSent);
                assert!(
                    !pre.is_retryable()
                        && matches!(
                            pre.dispatched_source(),
                            PlatformWalletError::InvitationClaimedByThisWallet { .. }
                                | PlatformWalletError::InvitationAlreadyClaimed { .. }
                        )
                );
                let post = wallet
                    .claim_refusal(InvitationError::AlreadyClaimed {
                        identity_id,
                        after_broadcast: true,
                    })
                    .await;
                assert!(
                    post.payment_delivery() == PaymentDelivery::MaybeSent && !post.is_retryable()
                );
            }

            // Observed-only identity is not this wallet's claim
            let (_, wallet) = wallet_in_manager().await;
            let observed = claimed_at(2);
            wallet
                .write_wallet_info(|info| {
                    info.identity_manager
                        .add_out_of_wallet_identity(observed.clone(), &wallet.persister)
                        .unwrap();
                    info.identity_manager
                        .managed_identity_mut(&observed.id())
                        .unwrap()
                        .wallet_id = Some(wallet.wallet_id);
                })
                .await
                .unwrap();
            assert_eq!(
                wallet
                    .invitation_claimed_by_this_wallet(&status(observed.id(), true))
                    .await,
                None
            );
            assert!(
                matches!(wallet.claim_refusal(InvitationError::AlreadyClaimed { identity_id: observed.id(), after_broadcast: true }).await, PlatformWalletError::InvitationAlreadyClaimed { identity_id } if identity_id == observed.id())
            );

            // Stale handle cannot read replacement wallet's recorded identity
            let (manager, old) = wallet_in_manager().await;
            manager.remove_wallet(&old.wallet_id).await.unwrap();
            let replacement = manager
                .create_wallet_from_seed_bytes(
                    Network::Testnet,
                    &test_seed(),
                    WalletAccountCreationOptions::None,
                    Some(0),
                )
                .await
                .unwrap()
                .identity()
                .clone();
            assert_eq!(replacement.wallet_id, old.wallet_id);
            record(&replacement, &ours, 2).await;
            assert!(
                matches!(old.claim_refusal(InvitationError::AlreadyClaimed { identity_id: ours.id(), after_broadcast: true }).await, PlatformWalletError::InvitationAlreadyClaimed { identity_id } if identity_id == ours.id())
            );
            assert_eq!(
                old.invitation_claimed_by_this_wallet(&status(ours.id(), true))
                    .await,
                None
            );
            assert!(
                matches!(replacement.claim_refusal(InvitationError::AlreadyClaimed { identity_id: ours.id(), after_broadcast: true }).await, PlatformWalletError::InvitationClaimedByThisWallet { identity_id } if identity_id == ours.id())
            );
            assert_eq!(
                replacement
                    .invitation_claimed_by_this_wallet(&status(ours.id(), true))
                    .await,
                Some(true)
            );
        }
    }

    mod durability_gate {
        use super::{test_seed, wallet_on};
        use crate::wallet::identity::network::contact_requests::SeedCryptoProvider;
        use crate::wallet::persister::NoPlatformPersistence;
        use crate::PlatformWalletError;
        use dashcore::crypto::ecdsa::{EcdsaPublicKey, EcdsaSignature};
        use key_wallet::bip32::{DerivationPath, ExtendedPubKey};
        use key_wallet::signer::{ExtendedPubKeySigner, Signer, SignerMethod};
        use key_wallet::Network;
        use std::sync::Arc;

        struct UnreachableSigner;

        #[async_trait::async_trait]
        impl Signer for UnreachableSigner {
            type Error = String;
            fn supported_methods(&self) -> &[SignerMethod] {
                &[SignerMethod::Digest]
            }
            async fn sign_ecdsa(
                &self,
                _: &key_wallet::DerivationPath,
                _: [u8; 32],
            ) -> Result<(EcdsaSignature, EcdsaPublicKey), Self::Error> {
                unreachable!("durability gate fires before signing")
            }
            async fn public_key(
                &self,
                _: &key_wallet::DerivationPath,
            ) -> Result<EcdsaPublicKey, Self::Error> {
                unreachable!("durability gate fires before derivation")
            }
        }

        #[async_trait::async_trait]
        impl ExtendedPubKeySigner for UnreachableSigner {
            async fn extended_public_key(
                &self,
                _: &DerivationPath,
            ) -> Result<ExtendedPubKey, Self::Error> {
                unreachable!("durability gate fires before derivation")
            }
        }

        #[tokio::test]
        async fn create_invitation_requires_durable_persistence() {
            let (_m, wallet) = wallet_on(Arc::new(NoPlatformPersistence)).await;
            let err = wallet
                .identity()
                .create_invitation(
                    1_000_000,
                    0,
                    None,
                    1,
                    1,
                    &UnreachableSigner,
                    &SeedCryptoProvider::from_seed(*test_seed(), Network::Testnet),
                )
                .await
                .unwrap_err();
            assert!(
                matches!(err, PlatformWalletError::Persistence(_))
                    && err.to_string().contains("persistence capabilities"),
                "{err:?}"
            );
        }
    }

    mod funded_record {
        use super::wallet_on;
        use crate::changeset::{
            ClientStartState, InvitationEntry, InvitationStatus, PersistenceError,
            PersistenceErrorKind, PlatformWalletChangeSet, PlatformWalletPersistence,
        };
        use crate::util::lock_unpoisoned;
        use crate::wallet::persister::WalletPersister;
        use crate::wallet::platform_wallet::WalletId;
        use crate::PlatformWalletError;
        use dashcore::{OutPoint, Txid};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{mpsc, Arc, Mutex};
        use std::time::Duration;

        #[derive(Default)]
        struct BufferingPersistence {
            buffered: Mutex<Vec<PlatformWalletChangeSet>>,
            durable: Mutex<Vec<PlatformWalletChangeSet>>,
            overtaken_by: Mutex<Vec<WalletPersister>>,
            overtaking_puts_back: AtomicBool,
            overtaking: AtomicBool,
        }

        fn invitations_in(durable: &Mutex<Vec<PlatformWalletChangeSet>>) -> Vec<OutPoint> {
            lock_unpoisoned(durable)
                .iter()
                .filter_map(|cs| cs.invitations.as_ref())
                .flat_map(|i| i.invitations.keys().copied())
                .collect()
        }

        impl PlatformWalletPersistence for BufferingPersistence {
            fn store(
                &self,
                _: WalletId,
                cs: PlatformWalletChangeSet,
            ) -> Result<(), PersistenceError> {
                lock_unpoisoned(&self.buffered).push(cs);
                Ok(())
            }
            fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
                let puts_back = self.overtaking_puts_back.load(Ordering::SeqCst);
                if self.overtaking.load(Ordering::SeqCst) {
                    return Err(if puts_back {
                        PersistenceError::backend_with_kind(
                            PersistenceErrorKind::Transient,
                            "disk busy",
                        )
                    } else {
                        PersistenceError::backend("database corrupt")
                    });
                }
                if let Some(persister) = lock_unpoisoned(&self.overtaken_by).pop() {
                    let taken = std::mem::take(&mut *lock_unpoisoned(&self.buffered));
                    self.overtaking.store(true, Ordering::SeqCst);
                    let overtook = persister.flush();
                    self.overtaking.store(false, Ordering::SeqCst);
                    assert!(overtook.is_err_and(|e| e.is_transient() == puts_back));
                    if puts_back {
                        lock_unpoisoned(&self.buffered).extend(taken);
                    }
                    return Ok(());
                }
                let flushed = std::mem::take(&mut *lock_unpoisoned(&self.buffered));
                lock_unpoisoned(&self.durable).extend(flushed);
                Ok(())
            }
            fn load(&self) -> Result<ClientStartState, PersistenceError> {
                Ok(Default::default())
            }
        }

        struct HeldByAnotherFlush {
            buffered: Mutex<Vec<PlatformWalletChangeSet>>,
            durable: Mutex<Vec<PlatformWalletChangeSet>>,
            next_flush_holds: AtomicBool,
            holding: AtomicBool,
            handed_over: AtomicBool,
            entered: Mutex<mpsc::Sender<()>>,
            stored: (Mutex<mpsc::Sender<()>>, Mutex<mpsc::Receiver<()>>),
            taken: (Mutex<mpsc::Sender<()>>, Mutex<mpsc::Receiver<()>>),
            release: Mutex<mpsc::Receiver<()>>,
        }

        impl HeldByAnotherFlush {
            fn new() -> (Arc<Self>, mpsc::Receiver<()>, mpsc::Sender<()>) {
                let (
                    (entered, has_entered),
                    (stored, is_stored),
                    (taken, is_taken),
                    (release, released),
                ) = (
                    mpsc::channel(),
                    mpsc::channel(),
                    mpsc::channel(),
                    mpsc::channel(),
                );
                let backend = Arc::new(Self {
                    buffered: Mutex::default(),
                    durable: Mutex::default(),
                    next_flush_holds: AtomicBool::new(false),
                    holding: AtomicBool::new(false),
                    handed_over: AtomicBool::new(false),
                    entered: Mutex::new(entered),
                    stored: (Mutex::new(stored), Mutex::new(is_stored)),
                    taken: (Mutex::new(taken), Mutex::new(is_taken)),
                    release: Mutex::new(released),
                });
                (backend, has_entered, release)
            }
        }

        impl PlatformWalletPersistence for HeldByAnotherFlush {
            fn store(
                &self,
                _: WalletId,
                cs: PlatformWalletChangeSet,
            ) -> Result<(), PersistenceError> {
                lock_unpoisoned(&self.buffered).push(cs);
                if self.holding.load(Ordering::SeqCst)
                    && !self.handed_over.swap(true, Ordering::SeqCst)
                {
                    lock_unpoisoned(&self.stored.0).send(()).unwrap();
                    lock_unpoisoned(&self.taken.1)
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap();
                }
                Ok(())
            }
            fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
                if self.next_flush_holds.swap(false, Ordering::SeqCst) {
                    self.holding.store(true, Ordering::SeqCst);
                    lock_unpoisoned(&self.entered).send(()).unwrap();
                    lock_unpoisoned(&self.stored.1)
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap();
                    let taken = std::mem::take(&mut *lock_unpoisoned(&self.buffered));
                    lock_unpoisoned(&self.taken.0).send(()).unwrap();
                    lock_unpoisoned(&self.release)
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap();
                    drop(taken);
                    self.holding.store(false, Ordering::SeqCst);
                    return Err(PersistenceError::backend("database corrupt"));
                }
                if self.holding.load(Ordering::SeqCst) {
                    return Err(PersistenceError::backend_with_kind(
                        PersistenceErrorKind::Transient,
                        "disk busy",
                    ));
                }
                let flushed = std::mem::take(&mut *lock_unpoisoned(&self.buffered));
                lock_unpoisoned(&self.durable).extend(flushed);
                Ok(())
            }
            fn load(&self) -> Result<ClientStartState, PersistenceError> {
                Ok(Default::default())
            }
        }

        fn funded_voucher() -> InvitationEntry {
            InvitationEntry {
                out_point: OutPoint::new(Txid::from_byte_array([7; 32]), 0),
                funding_index: 0,
                amount_duffs: 1_000_000,
                expiry_unix: 1,
                created_at_secs: 1,
                has_inviter: false,
                status: InvitationStatus::Created,
            }
        }

        #[tokio::test]
        async fn should_handle_overtaken_and_concurrently_held_funded_invitation_flushes() {
            let voucher = funded_voucher();

            // 1. Overtaking flush dropped record once -> retried and committed
            let p1 = Arc::new(BufferingPersistence::default());
            let (_m1, w1) = wallet_on(Arc::clone(&p1)).await;
            lock_unpoisoned(&p1.overtaken_by).push(w1.identity().persister.clone());
            w1.identity()
                .record_funded_invitation(voucher.clone())
                .unwrap();
            assert!(
                lock_unpoisoned(&p1.overtaken_by).is_empty()
                    && invitations_in(&p1.durable) == vec![voucher.out_point]
            );

            // 2. Overtaking flush put record back (transient) -> retried and committed
            let p2 = Arc::new(BufferingPersistence::default());
            let (_m2, w2) = wallet_on(Arc::clone(&p2)).await;
            p2.overtaking_puts_back.store(true, Ordering::SeqCst);
            lock_unpoisoned(&p2.overtaken_by).push(w2.identity().persister.clone());
            w2.identity()
                .record_funded_invitation(voucher.clone())
                .unwrap();
            let on_disk = invitations_in(&p2.durable);
            assert!(
                lock_unpoisoned(&p2.overtaken_by).is_empty()
                    && !on_disk.is_empty()
                    && on_disk.iter().all(|op| *op == voucher.out_point)
            );

            // 3. Overtaking flush dropped record twice -> reported unrecorded
            let p3 = Arc::new(BufferingPersistence::default());
            let (_m3, w3) = wallet_on(Arc::clone(&p3)).await;
            let persister = w3.identity().persister.clone();
            lock_unpoisoned(&p3.overtaken_by).extend([persister.clone(), persister]);
            let unrec = w3.identity().record_funded_invitation(voucher.clone());
            assert!(
                matches!(&unrec, Err(PlatformWalletError::AssetLockTransaction(m)) if m.contains("funded but its record could not be persisted")),
                "{unrec:?}"
            );
            assert!(
                lock_unpoisoned(&p3.overtaken_by).is_empty()
                    && invitations_in(&p3.durable).is_empty()
            );

            // 4. Flush failed while another flush held the record -> re-stored so next flush commits
            let (p4, has_entered, release) = HeldByAnotherFlush::new();
            let (_m4, w4) = wallet_on(Arc::clone(&p4)).await;
            let iw = w4.identity();
            p4.next_flush_holds.store(true, Ordering::SeqCst);
            let other = {
                let p = iw.persister.clone();
                std::thread::spawn(move || p.flush())
            };
            has_entered.recv_timeout(Duration::from_secs(10)).unwrap();
            let unrec = iw.record_funded_invitation(voucher.clone());
            release.send(()).unwrap();
            assert!(other.join().unwrap().is_err_and(|e| !e.is_transient()));
            assert!(
                matches!(&unrec, Err(PlatformWalletError::AssetLockTransaction(m)) if m.contains("funded but its record could not be persisted")),
                "{unrec:?}"
            );
            assert!(invitations_in(&p4.durable).is_empty());
            iw.persister.flush().unwrap();
            assert_eq!(invitations_in(&p4.durable), vec![voucher.out_point]);
        }
    }
}
