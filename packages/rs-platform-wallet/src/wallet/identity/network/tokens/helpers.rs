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
    check_signing_key, usable_signing_key, SigningScope, PLATFORM_SIGNING_KEY_TYPES,
    WALLET_SIGNING_KEY_TYPES,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use dpp::address_funds::AddressWitness;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::{DataContract, TokenContractPosition};
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;
use dpp::state_transition::batch_transition::BatchTransitionV1;
use dpp::ProtocolError;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::IdentityWallet;

/// The security levels [`token_signing_key`] accepts: consensus takes only CRITICAL for a
/// batch with a token transition.
const TOKEN_SIGNING_LEVELS: [SecurityLevel; 1] = [SecurityLevel::CRITICAL];

/// The purposes a key may have to sign a token `action`, as consensus rules them
/// ([`BatchTransitionV1::signing_key_purposes`]): every token operation the wallet sends is a
/// batch holding that one transition, so a transfer or claim may also take a TRANSFER key.
/// AUTHENTICATION comes first.
fn token_signing_purposes(action: TokenTransitionActionType) -> &'static [Purpose] {
    BatchTransitionV1::signing_key_purposes(Some(action))
}

/// The key that signs a token `action` on the token at `position` of `token_contract_id`: a
/// CRITICAL key of one of [`WALLET_SIGNING_KEY_TYPES`] with one of the purposes
/// [`token_signing_purposes`] allows, whose bounds cover that token. A purpose is tried only
/// when no key of the ones before it qualifies, so an identity holding a qualifying
/// AUTHENTICATION key keeps the outcome it always had, the signer-unavailable error
/// included, and a TRANSFER key signs only for an identity without one. Within one purpose
/// the order is [`usable_signing_key`]'s.
///
/// `Ok(None)` means no key of any allowed purpose is eligible; `Err` means the first purpose
/// with an eligible key has none the signer reaches.
fn token_signing_key<'a>(
    identity: &'a Identity,
    token_contract_id: Identifier,
    position: TokenContractPosition,
    signer: &impl Signer<IdentityPublicKey>,
    action: TokenTransitionActionType,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    for &purpose in token_signing_purposes(action) {
        let key = usable_signing_key(
            identity,
            signer,
            purpose,
            &TOKEN_SIGNING_LEVELS,
            &WALLET_SIGNING_KEY_TYPES,
            SigningScope::Token {
                contract_id: token_contract_id,
                position,
            },
        )?;
        if key.is_some() {
            return Ok(key);
        }
    }
    Ok(None)
}

/// Check a key the caller chose to sign a token `action` on the token at `position` of
/// `data_contract` by the rules [`token_signing_key`] applies, except that any key type
/// Platform verifies is accepted, so a key Platform would refuse fails before any request.
/// Contract bounds limit only an AUTHENTICATION key.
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
/// check's refusal (a key that expired since selection, say) and nothing was sent.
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
    /// Key selection is a fixed canonical policy:
    /// a purpose `action` allows × `SecurityLevel::CRITICAL` × `WALLET_SIGNING_KEY_TYPES`,
    /// bounds covering `token_contract_id` (see `token_signing_key`).
    /// Callers that pass a `signing_key_id` over FFI are advisory —
    /// this Rust path is authoritative and Drive validates the chosen
    /// key matches what the state transition needs.
    pub(super) async fn token_resolve_signing_key(
        &self,
        identity_id: &Identifier,
        token_contract_id: Identifier,
        token_position: TokenContractPosition,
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

        let signing_key =
            token_signing_key(&identity, token_contract_id, token_position, signer, action)?
                .ok_or_else(|| PlatformWalletError::NoUsableSigningKey {
                    identity_id: *identity_id,
                    purposes: token_signing_purposes(action).to_vec(),
                    security_levels: TOKEN_SIGNING_LEVELS.to_vec(),
                    key_types: WALLET_SIGNING_KEY_TYPES.to_vec(),
                    transition: format!("a token transition of contract {token_contract_id}"),
                })?
                .clone();

        Ok(signing_key)
    }

    /// Fetch a data contract by id from Platform.
    pub(super) async fn token_fetch_data_contract(
        &self,
        contract_id: Identifier,
    ) -> Result<Arc<DataContract>, PlatformWalletError> {
        use dash_sdk::platform::{ContextProvider, Fetch};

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
    use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
    use crate::wallet::identity::network::key_selection::tests::{
        bound_key, key, refused_purposes, signature_refusal_of,
    };
    use crate::wallet::identity::network::signing_key::tests::{
        assert_no_usable_key, identity as identity_with_keys, lock_checking_signer,
        wallet_with_identity, wallet_with_signing_keys, KeyFilter,
    };
    use dpp::consensus::signature::SignatureError;
    use dpp::consensus::ConsensusError;
    use dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType;
    use dpp::data_contracts::SystemDataContract;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::accessors::v0::{
        IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
    };
    use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
    use dpp::identity::KeyType;
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::version::PlatformVersion;
    use dpp::ProtocolError;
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
        let chosen = token_signing_key(
            &identity,
            token_contract,
            0,
            &KeyFilter(|_| true),
            TokenTransitionActionType::Burn,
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
    async fn should_sign_a_lone_token_transfer_or_claim_with_a_transfer_key_when_no_authentication_key_qualifies(
    ) {
        let identity = identity_with_keys(
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
        );
        let identity_id = identity.id();
        let wallet = wallet_with_identity(identity).await;
        let chosen = wallet
            .identity()
            .token_resolve_signing_key(
                &identity_id,
                Identifier::default(),
                0,
                &KeyFilter(|_| true),
                TokenTransitionActionType::Transfer,
            )
            .await
            .expect("consensus takes a CRITICAL TRANSFER key for a lone transfer or claim");
        assert_eq!(chosen.purpose(), Purpose::TRANSFER);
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

    #[test]
    fn should_prefer_an_authentication_key_over_a_transfer_key_for_a_lone_token_transfer() {
        use crate::wallet::identity::network::key_selection::tests::identity;

        let identity = identity(vec![
            transfer_key(SecurityLevel::CRITICAL),
            key(2, SecurityLevel::CRITICAL),
        ]);
        let pick = |signer: &KeyFilter<fn(&IdentityPublicKey) -> bool>| {
            token_signing_key(
                &identity,
                Identifier::default(),
                0,
                signer,
                TokenTransitionActionType::Transfer,
            )
            .map(|key| key.map(|key| key.id()))
        };
        assert_eq!(
            pick(&KeyFilter(|_| true)).unwrap(),
            Some(2),
            "the AUTHENTICATION key an identity already signs token operations with goes first"
        );
        let unreachable = pick(&KeyFilter(|key| key.purpose() == Purpose::TRANSFER))
            .expect_err("a qualifying AUTHENTICATION key the signer cannot reach is reported");
        assert!(
            matches!(&unreachable, dash_sdk::Error::Protocol(ProtocolError::Generic(message))
                if message.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX)
                    && message.contains("Signing key 2 ")),
            "a TRANSFER key stands in only when no AUTHENTICATION key qualifies, so an \
             identity with one keeps the outcome it had: {unreachable:?}"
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

    fn wall_clock_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64
    }

    /// Available for every key once the wall clock reaches `expires_at`; counts signatures.
    #[derive(Debug)]
    struct AvailableAfterExpiry {
        expires_at: u64,
        signatures: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl Signer<IdentityPublicKey> for AvailableAfterExpiry {
        async fn sign(&self, _: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
            self.signatures.fetch_add(1, Ordering::Relaxed);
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
            while wall_clock_ms() < self.expires_at {
                std::hint::spin_loop();
            }
            true
        }
    }

    #[tokio::test]
    async fn should_report_a_managed_token_key_that_expires_after_selection_as_not_sent() {
        use crate::error::PaymentDelivery;
        use crate::wallet::identity::network::key_selection::tests::identity;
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
        let identity = identity(vec![key(1, SecurityLevel::CRITICAL)]);
        let identity_id = identity.id();
        let wallet = wallet_with_identity_on(sdk, identity).await;
        // Set once the wallet is built, so selection still reads the key as unexpired.
        let expires_at = wall_clock_ms() + 500;
        wallet
            .identity()
            .wallet_manager
            .write()
            .await
            .get_wallet_info_mut(&wallet.wallet_id())
            .unwrap()
            .identity_manager
            .identity_mut(&identity_id)
            .unwrap()
            .identity
            .add_public_key(key(1, SecurityLevel::CRITICAL).with_limits(None, Some(expires_at)));
        // Selection reads the clock, then waits in the signer past the expiry; the explicit
        // check that follows finds the key expired.
        let signer = AvailableAfterExpiry {
            expires_at,
            signatures: AtomicUsize::new(0),
        };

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
        assert_eq!(signer.signatures.load(Ordering::Relaxed), 0);
    }
}
