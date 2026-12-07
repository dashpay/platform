//! Shared lookups for token state-transition methods on
//! [`IdentityWallet`]. All token actions need to (a) fetch the data
//! contract by id and (b) resolve the canonical AUTHENTICATION /
//! CRITICAL / ECDSA_SECP256K1 signing key on the actor identity,
//! so those steps live here rather than being copy-pasted across each
//! action file.
//!
//! `CRITICAL` is non-negotiable: rs-dpp's
//! `combined_security_level_requirement` collapses the allowed key
//! set for *any* batch containing a token transition to
//! `[SecurityLevel::CRITICAL]` only — MASTER, HIGH, and MEDIUM are
//! all rejected by Drive. See
//! `state_transitions/document/batch_transition/methods/v0/mod.rs:133-138`.

use super::super::{
    has_group_bound_authentication_key, token_key_after_group_fallback,
    token_key_authorized_outright, token_key_bound_to_a_covering_group, SIGNING_KEY_TYPES,
};
use dash_sdk::platform::contract_groups::ContractGroupMembershipsForContract;
use dash_sdk::platform::Fetch;
use std::sync::Arc;

use dpp::data_contract::{DataContract, TokenContractPosition};
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, SecurityLevel};
use dpp::prelude::Identifier;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::IdentityWallet;

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Resolve the AUTHENTICATION signing key for token state
    /// transitions — used by the `_with_external_signer` variants
    /// where the caller brings the `Signer` and we just need to pick
    /// which on-chain key id to sign with.
    ///
    /// Key selection is a fixed canonical policy: `Purpose::AUTHENTICATION`
    /// at `SecurityLevel::CRITICAL`, of a type in `SIGNING_KEY_TYPES`, without
    /// contract bounds or with bounds DPP allows for the token at
    /// `token_contract_position` of `token_contract_id`; failing those, a key
    /// bound to a contract group Platform records as holding the token or its
    /// whole contract (read, proved, only when no other key can sign and the
    /// identity has such a key).
    /// Callers that pass a `signing_key_id` over FFI are advisory —
    /// this Rust path is authoritative and Drive validates the chosen
    /// key matches what the state transition needs.
    pub(crate) async fn token_resolve_signing_key(
        &self,
        identity_id: &Identifier,
        token_contract_id: Identifier,
        token_contract_position: TokenContractPosition,
        signer: &impl Signer<IdentityPublicKey>,
    ) -> Result<IdentityPublicKey, PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        let info = wm
            .get_wallet_info(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;

        let identity = info
            .identity_manager
            .identity(identity_id)
            .map(|m| m.identity.clone())
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
        drop(wm);

        let levels = [SecurityLevel::CRITICAL];
        // A key Platform authorizes outright is chosen without asking Platform anything.
        let outright = token_key_authorized_outright(
            &identity,
            signer,
            token_contract_id,
            token_contract_position,
            &levels,
            &SIGNING_KEY_TYPES,
        );
        let chosen = match outright {
            Ok(Some(key)) => Ok(Some(key)),
            // None can sign: a key bound to a contract group may, if its group holds the token
            // or its whole contract. Platform records which, and the wallet reads it, proved,
            // before it offers such a key. A failed read refuses the operation before anything
            // is built or signed.
            // The signer is asked only about the group-bound keys then; the first step's
            // answer is kept for when none of them signs either.
            outright
                if has_group_bound_authentication_key(&identity, &levels, &SIGNING_KEY_TYPES) =>
            {
                let memberships =
                    ContractGroupMembershipsForContract::fetch(&self.sdk, token_contract_id)
                        .await
                        .map_err(|e| PlatformWalletError::Sdk(e).before_dispatch())?
                        .unwrap_or_default();
                token_key_after_group_fallback(
                    outright,
                    token_key_bound_to_a_covering_group(
                        &identity,
                        signer,
                        token_contract_id,
                        token_contract_position,
                        &memberships,
                        &levels,
                        &SIGNING_KEY_TYPES,
                    ),
                )
            }
            outright => outright,
        };
        let signing_key = chosen?
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "No signable AUTHENTICATION key at CRITICAL security level on identity {} — \
                     identities registered before this fix may need an IdentityUpdate to add a CRITICAL key, \
                     or re-registration",
                    identity_id
                ))
            })?
            .clone();

        Ok(signing_key)
    }

    /// Fetch a data contract by id from Platform.
    pub(super) async fn token_fetch_data_contract(
        &self,
        contract_id: Identifier,
    ) -> Result<Arc<DataContract>, PlatformWalletError> {
        use dash_sdk::platform::ContextProvider;

        let contract = DataContract::fetch(&self.sdk, contract_id)
            .await
            .map_err(|e| PlatformWalletError::TokenError(format!("Fetch contract failed: {}", e)))?
            .ok_or_else(|| {
                PlatformWalletError::TokenError(format!(
                    "Data contract {} not found on Platform",
                    contract_id
                ))
            })?;
        let contract = Arc::new(contract);
        // Register the fetched contract with the SDK context provider so the
        // returned-proof verification after a token state-transition broadcast
        // can resolve it. Mirrors document.rs's
        // `register_contract_for_proof_verification`, done here at the shared
        // token fetch point so every write path (mint / burn / transfer /
        // purchase / freeze / …) is covered. The mobile
        // `TrustedHttpContextProvider` never fetches contracts itself, so
        // without this the returned-proof verification fails with "unknown
        // contract" even though the token write already landed on-chain.
        if let Some(provider) = self.sdk.context_provider() {
            provider.register_data_contract(Arc::clone(&contract));
        }
        Ok(contract)
    }
}

#[cfg(test)]
mod signing_tests {
    use super::*;
    use crate::error::PaymentDelivery;
    use crate::wallet::identity::network::signing_key::tests::{
        assert_sent_once_with_the_next_key, lock_checking_signer, wallet_with_signing_keys,
        wallet_with_signing_keys_on, KeyFilter, MismatchedStoredKeys,
    };
    use crate::wallet::persister::NoPlatformPersistence;
    use dash_sdk::query_types::IdentityContractNonceFetcher;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
    use dpp::data_contract::associated_token::token_configuration::v1::TokenConfigurationV1;
    use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
    use dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType;
    use dpp::data_contract::config::DataContractConfig;
    use dpp::data_contract::v1::DataContractV1;
    use dpp::data_contract::TokenConfiguration;
    use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{KeyType, Purpose};
    use dpp::version::PlatformVersion;
    use std::collections::{BTreeMap, BTreeSet};

    /// A wallet on `sdk` whose identity holds, besides its unbound CRITICAL keys 1 and 2, key
    /// 3: a CRITICAL key bound to the contract group `group`.
    async fn wallet_with_group_bound_key(
        sdk: dash_sdk::Sdk,
        group: Identifier,
    ) -> Arc<crate::PlatformWallet> {
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        {
            let identity_wallet = wallet.identity();
            let mut wm = identity_wallet.wallet_manager.write().await;
            let managed = wm
                .get_wallet_info_mut(&identity_wallet.wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity_mut(&Identifier::default())
                .unwrap();
            managed.identity.add_public_key(
                IdentityPublicKeyV0 {
                    id: 3,
                    purpose: Purpose::AUTHENTICATION,
                    security_level: SecurityLevel::CRITICAL,
                    key_type: KeyType::ECDSA_SECP256K1,
                    data: vec![3; KeyType::ECDSA_SECP256K1.default_size()].into(),
                    contract_bounds: Some(ContractBounds::ContractGroup { id: group }),
                    ..Default::default()
                }
                .into(),
            );
            managed.identity.set_revision(1);
        }
        wallet
    }

    /// A signable unbound key is chosen without reading the token contract's groups, though
    /// the identity also has a group-bound key: the mock SDK expects no read, so one would
    /// fail the choice.
    #[tokio::test]
    async fn should_choose_an_unbound_key_without_reading_the_contract_groups() {
        let sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        let wallet = wallet_with_group_bound_key(sdk, Identifier::from([0x77; 32])).await;
        let chosen = wallet
            .identity()
            .token_resolve_signing_key(
                &Identifier::default(),
                Identifier::from([0x31; 32]),
                0,
                &KeyFilter(|_: &IdentityPublicKey| true),
            )
            .await;
        assert_eq!(
            chosen.as_ref().ok().map(|key| key.id()),
            Some(1),
            "{chosen:?}"
        );
    }

    /// When only the group-bound key can sign and reading the contract groups fails, nothing
    /// was built or signed, and the error says so: the operation was not sent.
    #[tokio::test]
    async fn should_report_a_failed_contract_groups_read_as_not_sent() {
        let sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        let wallet = wallet_with_group_bound_key(sdk, Identifier::from([0x77; 32])).await;
        let error = wallet
            .identity()
            .token_resolve_signing_key(
                &Identifier::default(),
                Identifier::from([0x31; 32]),
                0,
                &KeyFilter(|key: &IdentityPublicKey| key.id() == 3),
            )
            .await
            .unwrap_err();
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn should_check_token_key_availability_outside_wallet_lock() {
        let wallet = wallet_with_signing_keys().await;
        let signer = lock_checking_signer(wallet.identity());
        let error = wallet
            .identity()
            .token_resolve_signing_key(&Identifier::default(), Identifier::default(), 0, &signer)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("available to signer"), "{error}");
    }

    /// A key bound to a contract group signs a token operation only when Platform records that
    /// group as holding the token (or its whole contract): the memberships are read, proved,
    /// and a group-bound key of another group is not offered.
    #[tokio::test]
    async fn should_offer_a_group_bound_key_only_when_its_group_holds_the_token() {
        let token_contract_id = Identifier::from([0x31; 32]);
        let group = Identifier::from([0x77; 32]);
        let other_group = Identifier::from([0x78; 32]);
        for (memberships, expected) in [
            (
                ContractGroupMembershipsForContract {
                    tokens: BTreeMap::from([(0, BTreeSet::from([group]))]),
                    ..Default::default()
                },
                true,
            ),
            (
                ContractGroupMembershipsForContract {
                    contract: BTreeSet::from([group]),
                    ..Default::default()
                },
                true,
            ),
            (
                ContractGroupMembershipsForContract {
                    contract: BTreeSet::from([other_group]),
                    tokens: BTreeMap::from([(1, BTreeSet::from([group]))]),
                    ..Default::default()
                },
                false,
            ),
        ] {
            let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
            sdk.mock()
                .expect_fetch(token_contract_id, Some(memberships.clone()))
                .await
                .unwrap();
            let wallet = wallet_with_group_bound_key(sdk, group).await;
            // The signer holds only the group-bound key, and records what it is asked about.
            let asked = std::sync::Mutex::new(Vec::new());
            let signer = KeyFilter(|key: &IdentityPublicKey| {
                asked.lock().unwrap().push(key.id());
                key.id() == 3
            });
            let chosen = wallet
                .identity()
                .token_resolve_signing_key(&Identifier::default(), token_contract_id, 0, &signer)
                .await;
            assert_eq!(
                chosen.as_ref().ok().map(|key| key.id()),
                expected.then_some(3),
                "{memberships:?}: {chosen:?}"
            );
            // Each key once: the unbound keys 1 and 2, then the group-bound key only when its
            // group covers the token.
            let expected_asked: Vec<dpp::identity::KeyID> =
                if expected { vec![1, 2, 3] } else { vec![1, 2] };
            assert_eq!(*asked.lock().unwrap(), expected_asked, "{memberships:?}");
        }
    }

    /// The key a deposit into a token's shielded pool is signed with is chosen for the token
    /// being deposited (`PlatformWallet::token_pool_deposit_keys`). The signer holds only a key
    /// bound to one contract: that key signs a deposit of that contract's token, and no key
    /// signs a deposit of another contract's token, which is refused before anything is built.
    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_choose_the_shielded_deposit_signing_key_for_the_token_being_deposited() {
        use crate::wallet::shielded::OrchardKeySet;

        const SHIELDED_ACCOUNT: u32 = 0;
        let bound_to = Identifier::from(TOKEN_CONTRACT);
        let wallet = wallet_with_signing_keys().await;
        {
            let identity_wallet = wallet.identity();
            let mut wm = identity_wallet.wallet_manager.write().await;
            let managed = wm
                .get_wallet_info_mut(&identity_wallet.wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity_mut(&Identifier::default())
                .unwrap();
            managed.identity.add_public_key(
                IdentityPublicKeyV0 {
                    id: 3,
                    purpose: Purpose::AUTHENTICATION,
                    security_level: SecurityLevel::CRITICAL,
                    key_type: KeyType::ECDSA_SECP256K1,
                    data: vec![3; KeyType::ECDSA_SECP256K1.default_size()].into(),
                    contract_bounds: Some(ContractBounds::SingleContract { id: bound_to }),
                    ..Default::default()
                }
                .into(),
            );
            managed.identity.set_revision(1);
        }
        let keys =
            OrchardKeySet::from_seed(&[0x42; 32], key_wallet::Network::Testnet, SHIELDED_ACCOUNT)
                .unwrap()
                .viewing_keys();
        *wallet.shielded_keys.write().await = Some(BTreeMap::from([(SHIELDED_ACCOUNT, keys)]));
        let only_the_bound_key = KeyFilter(|key: &IdentityPublicKey| key.id() == 3);

        let signing_key = wallet
            .token_pool_deposit_keys(
                SHIELDED_ACCOUNT,
                &Identifier::default(),
                &bound_to,
                0,
                &only_the_bound_key,
            )
            .await
            .map(|(_, signing_key)| signing_key.id())
            .map_err(|error| error.to_string());
        assert_eq!(signing_key, Ok(3));

        let refused = wallet
            .token_pool_deposit_keys(
                SHIELDED_ACCOUNT,
                &Identifier::default(),
                &Identifier::from([0x32; 32]),
                0,
                &only_the_bound_key,
            )
            .await
            .map(|(_, signing_key)| signing_key.id())
            .expect_err("a key bound to another contract does not sign");
        assert_eq!(
            refused.payment_delivery(),
            PaymentDelivery::NotSent,
            "{refused:?}"
        );
    }

    const TOKEN_CONTRACT: [u8; 32] = [0x31; 32];

    /// A contract holding one token at position 0.
    fn token_contract() -> DataContract {
        DataContract::V1(DataContractV1 {
            id: Identifier::from(TOKEN_CONTRACT),
            version: 1,
            owner_id: Identifier::from([0x45; 32]),
            document_types: BTreeMap::new(),
            config: DataContractConfig::default_for_version(PlatformVersion::latest())
                .expect("a contract config"),
            schema_defs: None,
            created_at: None,
            updated_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            created_at_epoch: None,
            updated_at_epoch: None,
            groups: BTreeMap::new(),
            tokens: BTreeMap::from([(
                0,
                TokenConfiguration::V1(TokenConfigurationV1::from_v0(
                    TokenConfigurationV0::default_most_restrictive(),
                    false,
                )),
            )]),
            keywords: vec![],
            description: None,
        })
    }

    /// A wallet whose identity holds the unbound CRITICAL keys 1 and 2, on a mock SDK that
    /// answers the read of [`token_contract`] and of the identity's nonce for it. It answers
    /// no broadcast.
    async fn token_wallet() -> Arc<crate::PlatformWallet> {
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        let contract = token_contract();
        sdk.mock()
            .expect_fetch(contract.id(), Some(contract.clone()))
            .await
            .expect("expects the contract read");
        sdk.mock()
            .expect_fetch(
                (Identifier::default(), contract.id()),
                Some(IdentityContractNonceFetcher(3)),
            )
            .await
            .expect("expects the nonce read");
        wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await
    }

    /// Every token operation that chooses its key passes over a key whose stored private key
    /// is not the key's and signs with the next one. Nothing is sent with the first key, and
    /// one state transition is sent with the second: see
    /// [`assert_sent_once_with_the_next_key`].
    #[tokio::test]
    async fn should_send_each_token_operation_once_signed_with_the_next_key() {
        let owner = Identifier::default();
        let other = Identifier::from([0x52; 32]);
        let contract_id = Identifier::from(TOKEN_CONTRACT);

        macro_rules! assert_next_key_signs {
            ($name:literal, |$wallet:ident, $signer:ident| $operation:expr) => {{
                let wallet = token_wallet().await;
                let $wallet = wallet.identity();
                let signer = MismatchedStoredKeys::new(&[1]);
                let $signer = &signer;
                let error = $operation
                    .await
                    .map(drop)
                    .expect_err(concat!($name, ": the mock answers no broadcast"));
                assert_sent_once_with_the_next_key(&signer, &[1], 2, &($name, error));
            }};
        }

        assert_next_key_signs!("burn", |wallet, signer| wallet
            .token_burn_with_external_signer(owner, contract_id, 0, 5, None, None, signer));
        assert_next_key_signs!("claim", |wallet, signer| wallet
            .token_claim_with_external_signer(
                owner,
                contract_id,
                0,
                TokenDistributionType::Perpetual,
                None,
                signer
            ));
        assert_next_key_signs!("destroy frozen funds", |wallet, signer| wallet
            .token_destroy_frozen_funds_with_external_signer(
                owner,
                contract_id,
                0,
                other,
                None,
                None,
                signer
            ));
        assert_next_key_signs!("freeze", |wallet, signer| wallet
            .token_freeze_with_external_signer(
                owner,
                contract_id,
                0,
                other,
                None,
                None,
                signer
            ));
        assert_next_key_signs!("mint", |wallet, signer| wallet
            .token_mint_with_external_signer(
                owner,
                contract_id,
                0,
                Some(other),
                5,
                None,
                None,
                signer
            ));
        assert_next_key_signs!("pause", |wallet, signer| wallet
            .token_pause_with_external_signer(owner, contract_id, 0, None, None, signer));
        assert_next_key_signs!("purchase", |wallet, signer| wallet
            .token_purchase_with_external_signer(owner, contract_id, 0, 5, 50, signer));
        assert_next_key_signs!("resume", |wallet, signer| wallet
            .token_resume_with_external_signer(owner, contract_id, 0, None, None, signer));
        assert_next_key_signs!("set price", |wallet, signer| wallet
            .token_set_price_with_external_signer(
                owner,
                contract_id,
                0,
                10,
                None,
                None,
                signer
            ));
        assert_next_key_signs!("transfer", |wallet, signer| wallet
            .token_transfer_with_external_signer(
                owner,
                contract_id,
                0,
                other,
                5,
                None,
                signer
            ));
        assert_next_key_signs!("unfreeze", |wallet, signer| wallet
            .token_unfreeze_with_external_signer(
                owner,
                contract_id,
                0,
                other,
                None,
                None,
                signer
            ));
        assert_next_key_signs!("config update", |wallet, signer| wallet
            .token_update_config_with_external_signer(
                owner,
                contract_id,
                0,
                TokenConfigurationChangeItem::MaxSupply(Some(1_000)),
                None,
                None,
                signer
            ));
        assert_next_key_signs!("config update and refresh", |wallet, signer| wallet
            .token_update_config_and_refresh_with_external_signer(
                owner,
                contract_id,
                0,
                TokenConfigurationChangeItem::MaxSupply(Some(1_000)),
                None,
                None,
                signer
            ));
    }

    /// When the stored private key of every eligible key is not the key's, the operation ends
    /// in the signer's key-unavailable error after asking each key once, and sends nothing.
    #[tokio::test]
    async fn should_end_a_token_operation_unavailable_when_no_key_signs() {
        let wallet = token_wallet().await;
        let signer = MismatchedStoredKeys::new(&[1, 2]);
        let error = wallet
            .identity()
            .token_burn_with_external_signer(
                Identifier::default(),
                Identifier::from(TOKEN_CONTRACT),
                0,
                5,
                None,
                None,
                &signer,
            )
            .await
            .map(drop)
            .unwrap_err();
        assert_eq!(signer.asked(), vec![1, 2]);
        assert!(
            matches!(
                &error,
                PlatformWalletError::Sdk(dash_sdk::Error::Protocol(
                    dpp::ProtocolError::Generic(message)
                )) if message.starts_with(crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX)
            ),
            "{error:?}"
        );
    }

    /// When the keys Platform authorizes outright are all passed over and judging the
    /// group-bound key needs the token contract's groups, a failed read of them is what ends
    /// the operation: not sent, and not reported as a missing key.
    #[tokio::test]
    async fn should_end_a_token_operation_on_a_failed_groups_read_after_passing_keys_over() {
        // The mock answers the contract and the nonce, and no read of the groups.
        let wallet = token_wallet().await;
        {
            let identity_wallet = wallet.identity();
            let mut wm = identity_wallet.wallet_manager.write().await;
            wm.get_wallet_info_mut(&identity_wallet.wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity_mut(&Identifier::default())
                .unwrap()
                .identity
                .add_public_key(
                    IdentityPublicKeyV0 {
                        id: 3,
                        purpose: Purpose::AUTHENTICATION,
                        security_level: SecurityLevel::CRITICAL,
                        key_type: KeyType::ECDSA_SECP256K1,
                        data: vec![3; KeyType::ECDSA_SECP256K1.default_size()].into(),
                        contract_bounds: Some(ContractBounds::ContractGroup {
                            id: Identifier::from([0x77; 32]),
                        }),
                        ..Default::default()
                    }
                    .into(),
                );
        }
        let signer = MismatchedStoredKeys::new(&[1, 2]);
        let error = wallet
            .identity()
            .token_burn_with_external_signer(
                Identifier::default(),
                Identifier::from(TOKEN_CONTRACT),
                0,
                5,
                None,
                None,
                &signer,
            )
            .await
            .map(drop)
            .unwrap_err();
        assert_eq!(signer.asked(), vec![1, 2]);
        assert!(
            matches!(error, PlatformWalletError::RefusedBeforeDispatch { .. }),
            "{error:?}"
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    }

    /// The only eligible key is disabled while the host refuses it, so the next selection
    /// finds no eligible key at all. The operation still ends with the signer's own report
    /// (not sent, key unavailable), not with the selection's "no key" refusal.
    #[tokio::test]
    async fn should_end_with_the_signers_report_when_the_refused_key_stops_being_eligible() {
        use crate::wallet::identity::network::signing_key::tests::DisablesAKeyWhileRefusingKey1;
        use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;

        let wallet = token_wallet().await;
        {
            let identity_wallet = wallet.identity();
            let mut wm = identity_wallet.wallet_manager.write().await;
            wm.get_wallet_info_mut(&identity_wallet.wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity_mut(&Identifier::default())
                .unwrap()
                .identity
                .public_keys_mut()
                .get_mut(&2)
                .unwrap()
                .set_disabled_at(1);
        }
        let signer = DisablesAKeyWhileRefusingKey1 {
            wallet: Arc::clone(&wallet),
            disables: 1,
            asked: Default::default(),
        };
        let error = wallet
            .identity()
            .token_burn_with_external_signer(
                Identifier::default(),
                Identifier::from(TOKEN_CONTRACT),
                0,
                5,
                None,
                None,
                &signer,
            )
            .await
            .map(drop)
            .unwrap_err();
        assert_eq!(*signer.asked.lock().unwrap(), vec![1]);
        assert!(
            matches!(
                &error,
                PlatformWalletError::Sdk(dash_sdk::Error::Protocol(
                    dpp::ProtocolError::Generic(message)
                )) if message.starts_with(crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX)
            ),
            "{error:?}"
        );
        assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
    }
}
