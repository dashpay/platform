//! Shared lookups for token state-transition methods on
//! [`IdentityWallet`]. All token actions need to (a) fetch the data
//! contract by id and (b) resolve the CRITICAL signing key on the actor
//! identity, so those steps live here rather than being copy-pasted
//! across each action file.
//!
//! `CRITICAL` is non-negotiable: rs-dpp's
//! `combined_security_level_requirement` collapses the allowed key
//! set for *any* batch containing a token transition to
//! `[SecurityLevel::CRITICAL]` only — MASTER, HIGH, and MEDIUM are
//! all rejected by Drive. See
//! `state_transitions/document/batch_transition/methods/v0/mod.rs:133-138`.

use super::super::key_selection::{
    check_signing_key, SigningScope, PLATFORM_SIGNING_KEY_TYPES, WALLET_SIGNING_KEY_TYPES,
};
use super::super::signing_key::SelectionFailure;
use super::super::{
    has_group_bound_authentication_key, token_key_after_group_fallback,
    token_key_authorized_outright, token_key_bound_to_a_covering_group, token_transfer_key,
};
use dash_sdk::platform::contract_groups::ContractGroupMembershipsForContract;
use dash_sdk::platform::Fetch;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use dpp::address_funds::AddressWitness;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::{DataContract, TokenContractPosition};
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;
use dpp::state_transition::batch_transition::BatchTransitionV1;
use dpp::ProtocolError;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::IdentityWallet;

/// The security levels a token key may have: consensus takes only CRITICAL for a batch with a
/// token transition.
const TOKEN_SIGNING_LEVELS: [SecurityLevel; 1] = [SecurityLevel::CRITICAL];

/// The purposes a key may have to sign a token `action`, as consensus rules them
/// ([`BatchTransitionV1::signing_key_purposes`]): every token operation the wallet sends is a
/// batch holding that one transition, so a transfer or claim may also take a TRANSFER key.
/// AUTHENTICATION comes first.
fn token_signing_purposes(action: TokenTransitionActionType) -> &'static [Purpose] {
    BatchTransitionV1::signing_key_purposes(Some(action))
}

/// Check a key the caller chose to sign a token `action` on the token at `position` of
/// `data_contract` by the rules [`IdentityWallet::token_resolve_signing_key`] applies, except
/// that any key type Platform verifies is accepted and a group-bound key is left to Platform,
/// so a key Platform would refuse fails before any request. Contract bounds limit only an
/// AUTHENTICATION key.
pub(super) fn check_token_signing_key(
    key: &IdentityPublicKey,
    signer: &impl Signer<IdentityPublicKey>,
    data_contract: &DataContract,
    position: TokenContractPosition,
    action: TokenTransitionActionType,
) -> Result<(), dash_sdk::Error> {
    check_signing_key(
        key,
        signer,
        token_signing_purposes(action),
        &TOKEN_SIGNING_LEVELS,
        &PLATFORM_SIGNING_KEY_TYPES,
        SigningScope::Token {
            contract_id: data_contract.id(),
            position,
        },
    )
}

/// The host's signer for a managed token operation, noting when it confirms it can sign the
/// chosen key: [`check_token_signing_key`] asks it last, so a failure before that is the
/// check's refusal (a key that expired since selection, say) and nothing was sent. Each token
/// operation runs that check after its own preparation, right before the SDK call.
pub(super) struct KeyCheckWitness<'a, S> {
    signer: &'a S,
    key_checked: AtomicBool,
}

impl<'a, S> KeyCheckWitness<'a, S> {
    pub(super) fn new(signer: &'a S) -> Self {
        Self {
            signer,
            key_checked: AtomicBool::new(false),
        }
    }

    /// The failure of token `operation` as the host sees it: a refusal before dispatch until
    /// the key check passed, the SDK's own class after.
    pub(super) fn failure(
        &self,
        operation: &'static str,
        error: dash_sdk::Error,
    ) -> PlatformWalletError {
        let error = PlatformWalletError::token_operation_failed(operation, error);
        if self.key_checked.load(Ordering::Relaxed) {
            error
        } else {
            error.before_dispatch()
        }
    }
}

impl<S> std::fmt::Debug for KeyCheckWitness<'_, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeyCheckWitness")
    }
}

#[async_trait::async_trait]
impl<S: Signer<IdentityPublicKey>> Signer<IdentityPublicKey> for KeyCheckWitness<'_, S> {
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        self.signer.sign(key, data).await
    }

    async fn sign_create_witness(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        self.signer.sign_create_witness(key, data).await
    }

    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        let available = self.signer.can_sign_with(key);
        if available {
            self.key_checked.store(true, Ordering::Relaxed);
        }
        available
    }
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Resolve the signing key for token state
    /// transitions — used by the `_with_external_signer` variants
    /// where the caller brings the `Signer` and we just need to pick
    /// which on-chain key id to sign with.
    ///
    /// Key selection is a fixed canonical policy: `Purpose::AUTHENTICATION`
    /// at `SecurityLevel::CRITICAL`, of a type in `WALLET_SIGNING_KEY_TYPES`, without
    /// contract bounds or with bounds DPP allows for the token at
    /// `token_contract_position` of `token_contract_id`; failing those, a key
    /// bound to a contract group Platform records as holding the token or its
    /// whole contract (read, proved, only when no other key can sign and the
    /// identity has such a key); for a lone transfer or claim, when no AUTHENTICATION key
    /// qualifies, a CRITICAL TRANSFER key, which consensus also takes for one. No qualifying
    /// key is `NoUsableSigningKey`. The TRANSFER step runs only when neither AUTHENTICATION
    /// step has an eligible key, and an eligible key the signer cannot reach is reported as
    /// signer-unavailable.
    ///
    /// The key types an emergency switch stops (`Sdk::stopped_key_types`) are left out of
    /// all three steps first, so a key of another type signs whichever step finds it; only
    /// when no such key can sign are the steps run over every type, and the refusal of a key
    /// of a stopped type is then Platform's to give.
    /// The FFI token functions ignore the `signing_key_id` they take and
    /// call this path: the key chosen here signs, and Drive validates it.
    pub(crate) async fn token_resolve_signing_key(
        &self,
        identity_id: &Identifier,
        token_contract_id: Identifier,
        token_contract_position: TokenContractPosition,
        signer: &impl Signer<IdentityPublicKey>,
        action: TokenTransitionActionType,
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

        let stopped = self.sdk.stopped_key_types();
        let working_key_types: Vec<KeyType> = WALLET_SIGNING_KEY_TYPES
            .into_iter()
            .filter(|key_type| !stopped.contains(*key_type))
            .collect();
        // Each pass is boxed: every token operation holds this choice in its own future, and
        // two passes inline, each with the read of the contract's groups, overflow a test
        // thread's stack in a debug build.
        let mut chosen = Box::pin(self.token_signing_key_of_types(
            &identity,
            token_contract_id,
            token_contract_position,
            signer,
            action,
            &working_key_types,
        ))
        .await;
        // A read that failed ends the choice; a signer that can sign with no key of a working
        // type, or an identity without one, does not.
        let none_of_a_working_type = match &chosen {
            Ok(key) => key.is_none(),
            Err(failure) => !failure.could_not_find_out(),
        };
        // Only when a type the wallet signs with was left out: with only another type
        // stopped (BLS, say), the first pass already ran over every type.
        let left_a_type_out = working_key_types.len() != WALLET_SIGNING_KEY_TYPES.len();
        if none_of_a_working_type && left_a_type_out {
            chosen = Box::pin(self.token_signing_key_of_types(
                &identity,
                token_contract_id,
                token_contract_position,
                signer,
                action,
                &WALLET_SIGNING_KEY_TYPES,
            ))
            .await;
        }
        chosen?.ok_or_else(|| PlatformWalletError::NoUsableSigningKey {
            identity_id: *identity_id,
            purposes: token_signing_purposes(action).to_vec(),
            security_levels: TOKEN_SIGNING_LEVELS.to_vec(),
            key_types: WALLET_SIGNING_KEY_TYPES.to_vec(),
            transition: format!("a token transition of contract {token_contract_id}"),
        })
    }

    /// The three steps of [`Self::token_resolve_signing_key`] among the keys of `identity` of
    /// one of `key_types`. `Ok(None)` when no key of those types qualifies; the
    /// signer-unavailable error when keys qualify and the signer can sign with none; the
    /// refusal before dispatch when the token contract's groups could not be read.
    async fn token_signing_key_of_types(
        &self,
        identity: &Identity,
        token_contract_id: Identifier,
        token_contract_position: TokenContractPosition,
        signer: &impl Signer<IdentityPublicKey>,
        action: TokenTransitionActionType,
        key_types: &[KeyType],
    ) -> Result<Option<IdentityPublicKey>, PlatformWalletError> {
        // A key Platform authorizes outright is chosen without asking Platform anything.
        let outright = token_key_authorized_outright(
            identity,
            signer,
            token_contract_id,
            token_contract_position,
            &TOKEN_SIGNING_LEVELS,
            key_types,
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
                if has_group_bound_authentication_key(
                    identity,
                    &TOKEN_SIGNING_LEVELS,
                    key_types,
                ) =>
            {
                let memberships =
                    ContractGroupMembershipsForContract::fetch(&self.sdk, token_contract_id)
                        .await
                        .map_err(|e| PlatformWalletError::Sdk(e).before_dispatch())?
                        .unwrap_or_default();
                token_key_after_group_fallback(
                    outright,
                    token_key_bound_to_a_covering_group(
                        identity,
                        signer,
                        token_contract_id,
                        token_contract_position,
                        &memberships,
                        &TOKEN_SIGNING_LEVELS,
                        key_types,
                    ),
                )
            }
            outright => outright,
        };
        // A lone transfer or claim also takes a TRANSFER key, when no AUTHENTICATION key
        // qualifies.
        let chosen = match chosen {
            Ok(None) if token_signing_purposes(action).contains(&Purpose::TRANSFER) => {
                token_transfer_key(identity, signer, &TOKEN_SIGNING_LEVELS, key_types)
            }
            chosen => chosen,
        };
        Ok(chosen?.cloned())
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
    use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
    use crate::wallet::identity::network::key_selection::tests::{
        bound_key, key, refused_purposes, signature_refusal_of,
    };
    use crate::wallet::identity::network::signing_key::tests::{
        assert_no_usable_key, assert_sent_once_with_the_next_key, identity as identity_with_keys,
        lock_checking_signer, wallet_with_identity, wallet_with_signing_keys,
        wallet_with_signing_keys_on, KeyFilter, MismatchedStoredKeys,
    };
    use crate::wallet::persister::NoPlatformPersistence;
    use dash_sdk::query_types::IdentityContractNonceFetcher;
    use dpp::consensus::signature::SignatureError;
    use dpp::consensus::ConsensusError;
    use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
    use dpp::data_contract::associated_token::token_configuration::v1::TokenConfigurationV1;
    use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
    use dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType;
    use dpp::data_contract::config::DataContractConfig;
    use dpp::data_contract::v1::DataContractV1;
    use dpp::data_contract::TokenConfiguration;
    use dpp::data_contracts::SystemDataContract;
    use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
    use dpp::identity::identity_public_key::accessors::v0::{
        IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
    };
    use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::KeyType;
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::version::PlatformVersion;
    use dpp::ProtocolError;
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::atomic::AtomicUsize;

    /// A contract to point token operations at; the key check runs before its tokens matter.
    fn some_contract() -> Arc<DataContract> {
        Arc::new(
            load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
                .expect("bundled DPNS contract"),
        )
    }

    fn transfer_key(security_level: SecurityLevel) -> IdentityPublicKey {
        let mut key = key(1, security_level);
        key.set_purpose(Purpose::TRANSFER);
        key
    }

    #[tokio::test]
    async fn should_accept_an_explicit_transfer_key_for_a_lone_token_transfer_or_claim() {
        let wallet = wallet_with_signing_keys().await;
        let identity = wallet.identity();
        let signer = KeyFilter(|_| true);
        let owner = Identifier::from([1; 32]);
        let critical = transfer_key(SecurityLevel::CRITICAL);
        let transfer = identity
            .token_transfer_with_signer(
                some_contract(),
                0,
                owner,
                Identifier::from([2; 32]),
                1,
                &critical,
                &signer,
                None,
                None,
            )
            .await
            .err()
            .expect("the mock SDK has no answers");
        assert!(
            matches!(transfer, dash_sdk::Error::DapiClientError(_)),
            "a CRITICAL TRANSFER key may sign a token transfer, so the request goes out: \
             {transfer:?}"
        );
        let claim = identity
            .token_claim_with_signer(
                some_contract(),
                0,
                owner,
                TokenDistributionType::Perpetual,
                &critical,
                &signer,
                None,
                None,
            )
            .await
            .err()
            .expect("the mock SDK has no answers");
        assert!(
            matches!(claim, dash_sdk::Error::DapiClientError(_)),
            "a CRITICAL TRANSFER key may sign a token claim, so the request goes out: {claim:?}"
        );
        let high = transfer_key(SecurityLevel::HIGH);
        let transfer = identity
            .token_transfer_with_signer(
                some_contract(),
                0,
                owner,
                Identifier::from([2; 32]),
                1,
                &high,
                &signer,
                None,
                None,
            )
            .await
            .err()
            .expect("the key must be refused");
        assert!(
            matches!(
                signature_refusal_of(&transfer),
                Some(SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                    _
                ))
            ),
            "a TRANSFER key signs a batch only at CRITICAL: {transfer:?}"
        );
        let burn = identity
            .token_burn_with_signer(
                some_contract(),
                0,
                owner,
                1,
                &critical,
                &signer,
                None,
                None,
                None,
            )
            .await
            .err()
            .expect("the key must be refused");
        assert_eq!(
            refused_purposes(&burn),
            Some(vec![Purpose::AUTHENTICATION]),
            "only a lone transfer or claim takes a TRANSFER key: {burn:?}"
        );
    }

    #[tokio::test]
    async fn should_accept_an_explicit_token_key_of_any_type_platform_verifies() {
        let wallet = wallet_with_signing_keys().await;
        let mut hash160 = key(1, SecurityLevel::CRITICAL);
        hash160.set_key_type(KeyType::ECDSA_HASH160);
        let burn = wallet
            .identity()
            .token_burn_with_signer(
                some_contract(),
                0,
                Identifier::from([1; 32]),
                1,
                &hash160,
                &KeyFilter(|_| true),
                None,
                None,
                None,
            )
            .await
            .err()
            .expect("the mock SDK has no answers");
        assert!(
            matches!(burn, dash_sdk::Error::DapiClientError(_)),
            "Platform verifies an ECDSA_HASH160 signature, so the request goes out: {burn:?}"
        );
    }

    #[tokio::test]
    async fn should_refuse_an_explicit_token_key_before_any_network_call() {
        let wallet = wallet_with_signing_keys().await;
        let contract = some_contract();
        let burn = |signing_key: IdentityPublicKey| {
            let wallet = &wallet;
            let contract = Arc::clone(&contract);
            async move {
                wallet
                    .identity()
                    .token_burn_with_signer(
                        contract,
                        0,
                        Identifier::from([1; 32]),
                        1,
                        &signing_key,
                        &KeyFilter(|_| true),
                        None,
                        None,
                        None,
                    )
                    .await
                    .err()
                    .expect("the key must be refused")
            }
        };
        let error = burn(key(1, SecurityLevel::HIGH)).await;
        assert!(
            matches!(
                signature_refusal_of(&error),
                Some(SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                    _
                ))
            ),
            "a token transition takes only a CRITICAL key: {error:?}"
        );
        let bound_to_one_document_type = bound_key(
            1,
            SecurityLevel::CRITICAL,
            Some(ContractBounds::SingleContractDocumentType {
                id: contract.id(),
                document_type_name: "domain".to_string(),
            }),
        );
        let error = burn(bound_to_one_document_type).await;
        assert!(
            matches!(
                &error,
                dash_sdk::Error::Protocol(ProtocolError::ConsensusError(consensus))
                    if matches!(
                        consensus.as_ref(),
                        ConsensusError::SignatureError(
                            SignatureError::ContractBoundedKeyOutOfBoundsError(_)
                        )
                    )
            ),
            "a token transition needs bounds covering the whole contract: {error:?}"
        );
    }

    #[tokio::test]
    async fn should_report_no_usable_token_key_as_a_typed_error() {
        let identity = identity_with_keys(
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            KeyType::ECDSA_SECP256K1,
        );
        let identity_id = identity.id();
        let wallet = wallet_with_identity(identity).await;
        let error = wallet
            .identity()
            .token_resolve_signing_key(
                &identity_id,
                Identifier::default(),
                0,
                &KeyFilter(|_| true),
                TokenTransitionActionType::Burn,
            )
            .await
            .unwrap_err();
        assert_no_usable_key(error, identity_id, SecurityLevel::CRITICAL);
    }

    #[tokio::test]
    async fn should_report_every_accepted_purpose_when_no_token_key_is_usable() {
        let identity = identity_with_keys(
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            KeyType::ECDSA_SECP256K1,
        );
        let identity_id = identity.id();
        let wallet = wallet_with_identity(identity).await;
        let with_transfer = [Purpose::AUTHENTICATION, Purpose::TRANSFER];
        let authentication_only = [Purpose::AUTHENTICATION];
        for (action, expected) in [
            (TokenTransitionActionType::Transfer, &with_transfer[..]),
            (TokenTransitionActionType::Claim, &with_transfer[..]),
            (TokenTransitionActionType::Burn, &authentication_only[..]),
        ] {
            let error = wallet
                .identity()
                .token_resolve_signing_key(
                    &identity_id,
                    Identifier::default(),
                    0,
                    &KeyFilter(|_| true),
                    action,
                )
                .await
                .unwrap_err();
            assert!(
                matches!(
                    &error,
                    PlatformWalletError::NoUsableSigningKey { purposes, .. }
                        if purposes.as_slice() == expected
                ),
                "{action:?}: {error:?}"
            );
            let message = error.to_string();
            assert!(message.contains("AUTHENTICATION"), "{message}");
            assert_eq!(
                message.contains("TRANSFER"),
                expected.contains(&Purpose::TRANSFER),
                "{message}"
            );
        }
    }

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
                TokenTransitionActionType::Burn,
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
                TokenTransitionActionType::Burn,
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
            .token_resolve_signing_key(
                &Identifier::default(),
                Identifier::default(),
                0,
                &signer,
                TokenTransitionActionType::Burn,
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("available to signer"), "{error}");
    }

    #[test]
    fn should_sign_a_token_operation_with_a_key_that_covers_the_whole_contract() {
        use crate::wallet::identity::network::key_selection::tests::{bound_key, identity, key};
        use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
        use dpp::identity::identity_public_key::contract_bounds::ContractBounds;

        let token_contract = Identifier::from([0x70; 32]);
        let identity = identity(vec![
            bound_key(
                1,
                SecurityLevel::CRITICAL,
                Some(ContractBounds::SingleContractDocumentType {
                    id: token_contract,
                    document_type_name: "note".to_string(),
                }),
            ),
            key(2, SecurityLevel::CRITICAL).with_limits(Some(1_000), None),
            key(3, SecurityLevel::CRITICAL),
        ]);
        let chosen = token_key_authorized_outright(
            &identity,
            &KeyFilter(|_| true),
            token_contract,
            0,
            &TOKEN_SIGNING_LEVELS,
            &WALLET_SIGNING_KEY_TYPES,
        )
        .unwrap();
        assert_eq!(
            chosen.map(|key| key.id()),
            Some(3),
            "a document-type bound key cannot sign a token operation, and an unlimited key \
             is taken before a budgeted one"
        );
    }
    #[tokio::test]
    async fn should_prefer_an_authentication_key_over_a_transfer_key_for_a_lone_token_transfer() {
        use crate::wallet::identity::network::key_selection::tests::identity;

        let identity = identity(vec![
            transfer_key(SecurityLevel::CRITICAL),
            key(2, SecurityLevel::CRITICAL),
        ]);
        let identity_id = identity.id();
        let wallet = wallet_with_identity(identity).await;
        let pick = |signer: KeyFilter<fn(&IdentityPublicKey) -> bool>| {
            let wallet = &wallet;
            async move {
                wallet
                    .identity()
                    .token_resolve_signing_key(
                        &identity_id,
                        Identifier::default(),
                        0,
                        &signer,
                        TokenTransitionActionType::Transfer,
                    )
                    .await
                    .map(|key| key.id())
            }
        };
        assert_eq!(
            pick(KeyFilter(|_| true)).await.unwrap(),
            2,
            "the AUTHENTICATION key an identity already signs token operations with goes first"
        );
        let unreachable = pick(KeyFilter(|key| key.purpose() == Purpose::TRANSFER))
            .await
            .expect_err("a qualifying AUTHENTICATION key the signer cannot reach is reported");
        assert!(
            matches!(&unreachable, PlatformWalletError::Sdk(dash_sdk::Error::Protocol(
                ProtocolError::Generic(message)
            )) if message.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX)
                && message.contains("Signing key 2 ")),
            "a TRANSFER key stands in only when no AUTHENTICATION key qualifies, so an \
             identity with one keeps the outcome it had: {unreachable:?}"
        );
    }

    /// While an emergency switch stops a key type, a token operation signs with a key of
    /// another type, whichever step of the choice finds it: for a lone transfer, the TRANSFER
    /// key of a working type signs before the AUTHENTICATION key of the stopped one, which
    /// goes first otherwise. A burn takes no TRANSFER key, so the key of the stopped type is
    /// still chosen and Platform gives the refusal.
    #[tokio::test]
    async fn should_sign_a_token_operation_with_a_key_of_a_type_no_emergency_switch_stops() {
        use crate::wallet::identity::network::key_selection::tests::identity;
        use crate::wallet::identity::network::signing_key::tests::{
            sdk_stopping, wallet_with_identity_on,
        };

        let keys = || {
            identity(vec![
                key(1, SecurityLevel::CRITICAL),
                IdentityPublicKeyV0 {
                    id: 2,
                    purpose: Purpose::TRANSFER,
                    security_level: SecurityLevel::CRITICAL,
                    key_type: KeyType::ML_DSA_65,
                    data: vec![2; KeyType::ML_DSA_65.default_size()].into(),
                    ..Default::default()
                }
                .into(),
            ])
        };
        let identity_id = keys().id();
        let chosen = |wallet: Arc<crate::PlatformWallet>, action| async move {
            wallet
                .identity()
                .token_resolve_signing_key(
                    &identity_id,
                    Identifier::default(),
                    0,
                    &KeyFilter(|_| true),
                    action,
                )
                .await
                .map(|key| key.id())
        };

        let no_switch = wallet_with_identity(keys()).await;
        assert_eq!(
            chosen(no_switch, TokenTransitionActionType::Transfer)
                .await
                .unwrap(),
            1
        );

        let ecdsa_stopped =
            wallet_with_identity_on(sdk_stopping(KeyType::ECDSA_SECP256K1).await, keys()).await;
        assert_eq!(
            chosen(
                Arc::clone(&ecdsa_stopped),
                TokenTransitionActionType::Transfer
            )
            .await
            .unwrap(),
            2
        );
        assert_eq!(
            chosen(ecdsa_stopped, TokenTransitionActionType::Burn)
                .await
                .unwrap(),
            1
        );
    }

    /// Consensus takes a CRITICAL TRANSFER key for a lone token transfer or claim, and only an
    /// AUTHENTICATION key for any other token operation.
    #[tokio::test]
    async fn should_pick_a_transfer_key_for_a_token_transfer_or_claim_but_not_for_a_mint_or_burn() {
        let identity = identity_with_keys(
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
        );
        let identity_id = identity.id();
        let wallet = wallet_with_identity(identity).await;
        let pick = |action| {
            let wallet = &wallet;
            async move {
                wallet
                    .identity()
                    .token_resolve_signing_key(
                        &identity_id,
                        Identifier::default(),
                        0,
                        &KeyFilter(|_| true),
                        action,
                    )
                    .await
            }
        };
        for action in [
            TokenTransitionActionType::Transfer,
            TokenTransitionActionType::Claim,
        ] {
            let chosen = pick(action).await;
            assert_eq!(
                chosen.as_ref().ok().map(|key| key.purpose()),
                Some(Purpose::TRANSFER),
                "{action:?}: {chosen:?}"
            );
        }
        for action in [
            TokenTransitionActionType::Mint,
            TokenTransitionActionType::Burn,
        ] {
            let error = pick(action).await.unwrap_err();
            assert_eq!(error.payment_delivery(), PaymentDelivery::NotSent);
            assert_no_usable_key(error, identity_id, SecurityLevel::CRITICAL);
        }
    }

    /// A group-bound AUTHENTICATION key whose group holds the token qualifies, so it signs a
    /// lone transfer before a TRANSFER key does.
    #[tokio::test]
    async fn should_sign_a_token_transfer_with_a_covering_group_bound_key_before_a_transfer_key() {
        use crate::wallet::identity::network::key_selection::tests::identity;
        use crate::wallet::identity::network::signing_key::tests::wallet_with_identity_on;

        let token_contract_id = Identifier::from([0x31; 32]);
        let group = Identifier::from([0x77; 32]);
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        sdk.mock()
            .expect_fetch(
                token_contract_id,
                Some(ContractGroupMembershipsForContract {
                    tokens: BTreeMap::from([(0, BTreeSet::from([group]))]),
                    ..Default::default()
                }),
            )
            .await
            .unwrap();
        let identity = identity(vec![
            transfer_key(SecurityLevel::CRITICAL),
            bound_key(
                3,
                SecurityLevel::CRITICAL,
                Some(ContractBounds::ContractGroup { id: group }),
            ),
        ]);
        let identity_id = identity.id();
        let wallet = wallet_with_identity_on(sdk, identity).await;
        let chosen = wallet
            .identity()
            .token_resolve_signing_key(
                &identity_id,
                token_contract_id,
                0,
                &KeyFilter(|_| true),
                TokenTransitionActionType::Transfer,
            )
            .await;
        assert_eq!(
            chosen.as_ref().ok().map(|key| key.id()),
            Some(3),
            "{chosen:?}"
        );
    }

    /// The explicit check takes a CRITICAL TRANSFER key where the wallet's choice would: for a
    /// lone token transfer or claim, never for a mint.
    #[test]
    fn should_accept_an_explicit_transfer_key_for_a_token_transfer_or_claim_but_not_for_a_mint() {
        let contract = some_contract();
        let check = |action| {
            check_token_signing_key(
                &transfer_key(SecurityLevel::CRITICAL),
                &KeyFilter(|_| true),
                &contract,
                0,
                action,
            )
        };
        for action in [
            TokenTransitionActionType::Transfer,
            TokenTransitionActionType::Claim,
        ] {
            assert!(check(action).is_ok(), "{action:?}");
        }
        let mint = check(TokenTransitionActionType::Mint).unwrap_err();
        assert_eq!(
            refused_purposes(&mint),
            Some(vec![Purpose::AUTHENTICATION]),
            "{mint:?}"
        );
    }

    #[tokio::test]
    async fn should_sign_external_signer_token_transfers_and_claims_with_a_lone_transfer_key() {
        use crate::wallet::identity::network::signing_key::tests::wallet_with_identity_on;

        let contract = some_contract();
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(contract.id(), Some(contract.as_ref().clone()))
            .await
            .unwrap();
        let identity = identity_with_keys(
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
        );
        let identity_id = identity.id();
        let wallet = wallet_with_identity_on(sdk, identity).await;
        let signer = KeyFilter(|_| true);
        let transfer = wallet
            .identity()
            .token_transfer_with_external_signer(
                identity_id,
                contract.id(),
                0,
                Identifier::from([2; 32]),
                1,
                None,
                &signer,
            )
            .await
            .err()
            .expect("the mock SDK has no answers");
        assert!(
            matches!(
                transfer,
                PlatformWalletError::TokenOperationFailed {
                    source: dash_sdk::Error::DapiClientError(_),
                    ..
                }
            ),
            "the CRITICAL TRANSFER key signs the transfer, so the request goes out: {transfer:?}"
        );
        let claim = wallet
            .identity()
            .token_claim_with_external_signer(
                identity_id,
                contract.id(),
                0,
                TokenDistributionType::Perpetual,
                None,
                &signer,
            )
            .await
            .err()
            .expect("the mock SDK has no answers");
        assert!(
            matches!(
                claim,
                PlatformWalletError::TokenOperationFailed {
                    source: dash_sdk::Error::DapiClientError(_),
                    ..
                }
            ),
            "the CRITICAL TRANSFER key signs the claim, so the request goes out: {claim:?}"
        );
        let burn = wallet
            .identity()
            .token_burn_with_external_signer(identity_id, contract.id(), 0, 1, None, None, &signer)
            .await
            .err()
            .expect("a burn takes no TRANSFER key");
        assert_no_usable_key(burn, identity_id, SecurityLevel::CRITICAL);
    }

    /// Available for every key; counts signatures.
    #[derive(Debug, Default)]
    struct SignatureCounter(AtomicUsize);

    #[async_trait::async_trait]
    impl Signer<IdentityPublicKey> for SignatureCounter {
        async fn sign(&self, _: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(vec![0; 65].into())
        }
        async fn sign_create_witness(
            &self,
            _: &IdentityPublicKey,
            _: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            unreachable!("a token transition takes no address witness")
        }
        fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn should_report_a_managed_token_key_that_expires_after_selection_as_not_sent() {
        use crate::error::PaymentDelivery;
        use crate::wallet::identity::network::key_selection::tests::{identity, ScriptedClock};
        use crate::wallet::identity::network::signing_key::tests::wallet_with_identity_on;

        let contract = some_contract();
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(contract.id(), Some(contract.as_ref().clone()))
            .await
            .unwrap();
        const EXPIRES_AT: u64 = 1_000_000;
        let identity = identity(vec![
            key(1, SecurityLevel::CRITICAL).with_limits(None, Some(EXPIRES_AT))
        ]);
        let identity_id = identity.id();
        let wallet = wallet_with_identity_on(sdk, identity).await;
        // Selection reads the clock just before the expiry; the explicit check that follows
        // reads it at the expiry.
        let clock = ScriptedClock::install([Some(EXPIRES_AT - 1), Some(EXPIRES_AT)]);
        let signer = SignatureCounter::default();

        let error = wallet
            .identity()
            .token_transfer_with_external_signer(
                identity_id,
                contract.id(),
                0,
                Identifier::from([2; 32]),
                1,
                None,
                &signer,
            )
            .await
            .err()
            .expect("the key expired before the transfer was built");

        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::TokenOperationFailed { source, .. }
                    if matches!(
                        signature_refusal_of(source),
                        Some(SignatureError::PublicKeyExpiredError(_))
                    )
            ),
            "{error:?}"
        );
        assert!(
            matches!(
                error.consensus_error(),
                Some(ConsensusError::SignatureError(
                    SignatureError::PublicKeyExpiredError(_)
                ))
            ),
            "the host reads Platform's verdict through the wrapper: {error:?}"
        );
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{error:?}"
        );
        assert_eq!(signer.0.load(Ordering::Relaxed), 0);
        assert!(
            clock.remaining() == 0,
            "selection and the explicit check each read the clock once"
        );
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
                .token_resolve_signing_key(
                    &Identifier::default(),
                    token_contract_id,
                    0,
                    &signer,
                    TokenTransitionActionType::Burn,
                )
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
                TokenTransitionActionType::Shield,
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
                TokenTransitionActionType::Shield,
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

    /// The fetched contract has no token at the minted position: the wallet finds that out
    /// before the key check latches the witness, so nothing is built, signed or sent.
    #[tokio::test]
    async fn should_report_a_managed_mint_at_an_unknown_position_as_not_sent() {
        use crate::error::PaymentDelivery;
        use crate::wallet::identity::network::key_selection::tests::identity;
        use crate::wallet::identity::network::signing_key::tests::wallet_with_identity_on;
        use dpp::tokens::errors::TokenError;

        let contract = some_contract();
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(contract.id(), Some(contract.as_ref().clone()))
            .await
            .unwrap();
        let identity = identity(vec![key(1, SecurityLevel::CRITICAL)]);
        let identity_id = identity.id();
        let wallet = wallet_with_identity_on(sdk, identity).await;
        let signer = SignatureCounter::default();

        let error = wallet
            .identity()
            .token_mint_with_external_signer(
                identity_id,
                contract.id(),
                0,
                None,
                1,
                None,
                None,
                &signer,
            )
            .await
            .err()
            .expect("the contract has no token at position 0");

        assert!(
            matches!(
                error.dispatched_source(),
                PlatformWalletError::TokenOperationFailed {
                    source: dash_sdk::Error::Protocol(ProtocolError::Token(token_error)),
                    ..
                } if matches!(
                    **token_error,
                    TokenError::TokenNotFoundAtPositionError
                        | TokenError::TokenNotFoundOnContractVersion
                )
            ),
            "{error:?}"
        );
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{error:?}"
        );
        assert_eq!(signer.0.load(Ordering::Relaxed), 0);
    }
}
