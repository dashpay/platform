//! Shared lookups and execution macros for token state-transition methods on
//! [`IdentityWallet`].
//!
//! `CRITICAL` is mandatory: rs-dpp's `combined_security_level_requirement`
//! restricts any batch containing a token transition to `[SecurityLevel::CRITICAL]`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use dash_sdk::platform::contract_groups::ContractGroupMembershipsForContract;
use dash_sdk::platform::Fetch;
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

use super::super::key_selection::{
    check_signing_key, SigningScope, PLATFORM_SIGNING_KEY_TYPES, WALLET_SIGNING_KEY_TYPES,
};
use super::super::signing_key::SelectionFailure;
use super::super::{
    has_group_bound_authentication_key, token_key_after_group_fallback,
    token_key_authorized_outright, token_key_bound_to_a_covering_group, token_transfer_key,
};

const TOKEN_SIGNING_LEVELS: [SecurityLevel; 1] = [SecurityLevel::CRITICAL];

fn token_signing_purposes(action: TokenTransitionActionType) -> &'static [Purpose] {
    BatchTransitionV1::signing_key_purposes(Some(action))
}

/// Validate an explicit caller-selected key for a token `action` on `data_contract`
/// at `position` before any network request.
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

/// Tracks whether the signer confirmed key availability during [`check_token_signing_key`];
/// any earlier failure is marked `before_dispatch`.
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

/// Chain optional public note, group info, and creation options onto a token transition builder.
macro_rules! apply_token_builder_opts {
    ($builder:expr, note: $note:expr, group: $group:expr, opts: $opts:expr) => {{
        let mut builder = $builder;
        if let Some(note) = $note {
            builder = builder.with_public_note(note);
        }
        if let Some(gi) = $group {
            builder = builder.with_using_group_info(gi);
        }
        if let Some(opts) = $opts {
            builder = builder.with_state_transition_creation_options(opts);
        }
        builder
    }};
    ($builder:expr, note: $note:expr, opts: $opts:expr) => {{
        let mut builder = $builder;
        if let Some(note) = $note {
            builder = builder.with_public_note(note);
        }
        if let Some(opts) = $opts {
            builder = builder.with_state_transition_creation_options(opts);
        }
        builder
    }};
    ($builder:expr, opts: $opts:expr) => {{
        let mut builder = $builder;
        if let Some(opts) = $opts {
            builder = builder.with_state_transition_creation_options(opts);
        }
        builder
    }};
}
pub(super) use apply_token_builder_opts;

/// Execute a token state transition with an external signer: fetch + register the
/// contract (when not already fetched), resolve a usable CRITICAL signing key via
/// [`SigningAttempts`], wrap each attempt in [`KeyCheckWitness`], and map errors.
macro_rules! execute_token_external {
    (
        $self:expr,
        contract: $data_contract:expr,
        contract_id: $contract_id:expr,
        actor_id: $actor_id:expr,
        position: $position:expr,
        action: $action:expr,
        op_name: $op_name:expr,
        signer: $signer:expr,
        refs: ($($r:ident),* $(,)?),
        call: |$dc:ident, $signing_key:ident, $witness:ident| $call:expr
    ) => {{
        let attempts =
            &crate::wallet::identity::network::signing_key::SigningAttempts::new($signer);
        let data_contract_ref = &$data_contract;
        $(let $r = &$r;)*
        attempts
            .sign_with_a_usable_key(
                || {
                    $self.token_resolve_signing_key(
                        &$actor_id,
                        $contract_id,
                        $position,
                        attempts,
                        $action,
                    )
                },
                |$signing_key| async move {
                    let $witness =
                        &crate::wallet::identity::network::tokens::helpers::KeyCheckWitness::new(
                            attempts,
                        );
                    let $dc = std::sync::Arc::clone(data_contract_ref);
                    $call.await.map_err(|e| $witness.failure($op_name, e))
                },
            )
            .await
    }};
    (
        $self:expr,
        contract_id: $contract_id:expr,
        actor_id: $actor_id:expr,
        position: $position:expr,
        action: $action:expr,
        op_name: $op_name:expr,
        signer: $signer:expr,
        refs: ($($r:ident),* $(,)?),
        call: |$dc:ident, $signing_key:ident, $witness:ident| $call:expr
    ) => {{
        let data_contract = $self.token_fetch_data_contract($contract_id).await?;
        execute_token_external!(
            $self,
            contract: data_contract,
            contract_id: $contract_id,
            actor_id: $actor_id,
            position: $position,
            action: $action,
            op_name: $op_name,
            signer: $signer,
            refs: ($($r),*),
            call: |$dc, $signing_key, $witness| $call
        )
    }};
}
pub(super) use execute_token_external;

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Resolve the CRITICAL signing key for a token state transition:
    /// outright-authorized AUTHENTICATION key -> covering contract-group key
    /// (fetched on demand) -> TRANSFER key for lone transfer/claim, trying
    /// non-stopped key types before emergency-stopped ones.
    pub(crate) async fn token_resolve_signing_key(
        &self,
        identity_id: &Identifier,
        token_contract_id: Identifier,
        token_contract_position: TokenContractPosition,
        signer: &impl Signer<IdentityPublicKey>,
        action: TokenTransitionActionType,
    ) -> Result<IdentityPublicKey, PlatformWalletError> {
        let identity = self.clone_identity(identity_id).await?;
        let stopped = self.sdk.stopped_key_types();
        let working_key_types: Vec<KeyType> = WALLET_SIGNING_KEY_TYPES
            .into_iter()
            .filter(|key_type| !stopped.contains(*key_type))
            .collect();

        // Boxed to keep debug-build future size under test-thread stack limits.
        let mut chosen = Box::pin(self.token_signing_key_of_types(
            &identity,
            token_contract_id,
            token_contract_position,
            signer,
            action,
            &working_key_types,
        ))
        .await;

        let none_of_a_working_type = match &chosen {
            Ok(key) => key.is_none(),
            Err(failure) => !failure.could_not_find_out(),
        };
        if none_of_a_working_type && working_key_types.len() != WALLET_SIGNING_KEY_TYPES.len() {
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

    async fn token_signing_key_of_types(
        &self,
        identity: &Identity,
        token_contract_id: Identifier,
        token_contract_position: TokenContractPosition,
        signer: &impl Signer<IdentityPublicKey>,
        action: TokenTransitionActionType,
        key_types: &[KeyType],
    ) -> Result<Option<IdentityPublicKey>, PlatformWalletError> {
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
        let chosen = match chosen {
            Ok(None) if token_signing_purposes(action).contains(&Purpose::TRANSFER) => {
                token_transfer_key(identity, signer, &TOKEN_SIGNING_LEVELS, key_types)
            }
            chosen => chosen,
        };
        Ok(chosen?.cloned())
    }

    /// Fetch a data contract by id from Platform and register it with the SDK
    /// context provider for post-broadcast proof verification.
    pub(super) async fn token_fetch_data_contract(
        &self,
        contract_id: Identifier,
    ) -> Result<Arc<DataContract>, PlatformWalletError> {
        Box::pin(self.fetch_and_register_contract_with(
            contract_id,
            |e| PlatformWalletError::TokenError(format!("Fetch contract failed: {e}")),
            || {
                PlatformWalletError::TokenError(format!(
                    "Data contract {contract_id} not found on Platform"
                ))
            },
        ))
        .await
    }
}

#[cfg(test)]
mod signing_tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Mutex;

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
    use dpp::identity::KeyID;
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::version::PlatformVersion;

    use crate::error::{PaymentDelivery, SIGNER_KEY_UNAVAILABLE_PREFIX};
    use crate::test_support::doubles::ScriptedIdentitySigner;
    use crate::util::lock_unpoisoned;
    use crate::wallet::identity::network::key_selection::tests::{
        bound_key, identity, key, refused_purposes, signature_refusal_of, ScriptedClock,
    };
    use crate::wallet::identity::network::signing_key::tests::{
        assert_no_usable_key, assert_sent_once_with_the_next_key, identity as identity_with_keys,
        lock_checking_signer, sdk_stopping, wallet_with_identity, wallet_with_identity_on,
        wallet_with_signing_keys, wallet_with_signing_keys_on, DisablesAKeyWhileRefusingKey1,
        KeyFilter, MismatchedStoredKeys,
    };
    use crate::wallet::identity::network::tx_pipeline::test_helpers::make_key;
    use crate::wallet::persister::NoPlatformPersistence;
    use crate::PlatformWallet;

    use super::*;

    const TOKEN_CONTRACT: [u8; 32] = [0x31; 32];

    fn some_contract() -> Arc<DataContract> {
        Arc::new(
            load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest()).unwrap(),
        )
    }

    fn transfer_key(level: SecurityLevel) -> IdentityPublicKey {
        let mut k = key(1, level);
        k.set_purpose(Purpose::TRANSFER);
        k
    }

    async fn mutate_default_identity(wallet: &PlatformWallet, f: impl FnOnce(&mut Identity)) {
        let iw = wallet.identity();
        let mut wm = iw.wallet_manager.write().await;
        let managed = wm
            .get_wallet_info_mut(&iw.wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity_mut(&Identifier::default())
            .unwrap();
        f(&mut managed.identity);
    }

    async fn add_key_to_default_identity(wallet: &PlatformWallet, key: IdentityPublicKey) {
        mutate_default_identity(wallet, |id| {
            id.add_public_key(key);
            id.set_revision(1);
        })
        .await;
    }

    async fn wallet_with_group_bound_key(
        sdk: dash_sdk::Sdk,
        group: Identifier,
    ) -> Arc<PlatformWallet> {
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let bounds = Some(ContractBounds::ContractGroup { id: group });
        add_key_to_default_identity(&wallet, bound_key(3, SecurityLevel::CRITICAL, bounds)).await;
        wallet
    }

    fn token_contract() -> DataContract {
        DataContract::V1(DataContractV1 {
            id: Identifier::from(TOKEN_CONTRACT),
            version: 1,
            owner_id: Identifier::from([0x45; 32]),
            document_types: BTreeMap::new(),
            config: DataContractConfig::default_for_version(PlatformVersion::latest()).unwrap(),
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

    async fn token_wallet() -> Arc<PlatformWallet> {
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        let contract = token_contract();
        sdk.mock()
            .expect_fetch(contract.id(), Some(contract.clone()))
            .await
            .unwrap();
        sdk.mock()
            .expect_fetch(
                (Identifier::default(), contract.id()),
                Some(IdentityContractNonceFetcher(3)),
            )
            .await
            .unwrap();
        wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await
    }

    async fn sdk_with_contract(contract: &DataContract) -> dash_sdk::Sdk {
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(contract.id(), Some(contract.clone()))
            .await
            .unwrap();
        sdk
    }

    fn assert_key_unavailable(error: &PlatformWalletError) {
        assert!(
            matches!(
                error,
                PlatformWalletError::Sdk(dash_sdk::Error::Protocol(ProtocolError::Generic(msg)))
                    if msg.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX)
            ),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn should_validate_explicit_token_keys_for_transfer_claim_hash160_and_refusals() {
        let wallet = wallet_with_signing_keys().await;
        let iw = wallet.identity();
        let signer = KeyFilter(|_| true);
        let owner = Identifier::from([1; 32]);
        let critical = transfer_key(SecurityLevel::CRITICAL);
        let contract = some_contract();

        let transfer = iw
            .token_transfer_with_signer(
                Arc::clone(&contract),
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
            .expect("expected error");
        assert!(
            matches!(transfer, dash_sdk::Error::DapiClientError(_)),
            "{transfer:?}"
        );

        let claim = iw
            .token_claim_with_signer(
                Arc::clone(&contract),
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
            .expect("expected error");
        assert!(
            matches!(claim, dash_sdk::Error::DapiClientError(_)),
            "{claim:?}"
        );

        let high = transfer_key(SecurityLevel::HIGH);
        let bad_level = iw
            .token_transfer_with_signer(
                Arc::clone(&contract),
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
            .expect("expected error");
        assert!(matches!(
            signature_refusal_of(&bad_level),
            Some(SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                _
            ))
        ));

        async fn burn<B: TransactionBroadcaster + ?Sized, S: Signer<IdentityPublicKey>>(
            iw: &IdentityWallet<B>,
            contract: &Arc<DataContract>,
            owner: Identifier,
            signer: &S,
            k: &IdentityPublicKey,
        ) -> dash_sdk::Error {
            iw.token_burn_with_signer(
                Arc::clone(contract),
                0,
                owner,
                1,
                k,
                signer,
                None,
                None,
                None,
            )
            .await
            .err()
            .expect("expected error")
        }
        assert_eq!(
            refused_purposes(&burn(iw, &contract, owner, &signer, &critical).await),
            Some(vec![Purpose::AUTHENTICATION])
        );

        let mut hash160 = key(1, SecurityLevel::CRITICAL);
        hash160.set_key_type(KeyType::ECDSA_HASH160);
        assert!(matches!(
            burn(iw, &contract, owner, &signer, &hash160).await,
            dash_sdk::Error::DapiClientError(_)
        ));

        let err = burn(iw, &contract, owner, &signer, &key(1, SecurityLevel::HIGH)).await;
        assert!(matches!(
            signature_refusal_of(&err),
            Some(SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                _
            ))
        ));
        let doc_bound = bound_key(
            1,
            SecurityLevel::CRITICAL,
            Some(ContractBounds::SingleContractDocumentType {
                id: contract.id(),
                document_type_name: "domain".to_string(),
            }),
        );
        assert!(matches!(
            signature_refusal_of(&burn(iw, &contract, owner, &signer, &doc_bound).await),
            Some(SignatureError::ContractBoundedKeyOutOfBoundsError(_))
        ));
    }

    #[tokio::test]
    async fn should_report_no_usable_token_key_accepted_purposes_and_release_lock() {
        let id = identity_with_keys(
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            KeyType::ECDSA_SECP256K1,
        );
        let identity_id = id.id();
        let wallet = wallet_with_identity(id).await;
        let iw = wallet.identity();
        let any = KeyFilter(|_| true);

        let err = iw
            .token_resolve_signing_key(
                &identity_id,
                Identifier::default(),
                0,
                &any,
                TokenTransitionActionType::Burn,
            )
            .await
            .unwrap_err();
        assert_no_usable_key(err, identity_id, SecurityLevel::CRITICAL);

        let with_transfer = [Purpose::AUTHENTICATION, Purpose::TRANSFER];
        let auth_only = [Purpose::AUTHENTICATION];
        for (action, expected) in [
            (TokenTransitionActionType::Transfer, &with_transfer[..]),
            (TokenTransitionActionType::Claim, &with_transfer[..]),
            (TokenTransitionActionType::Burn, &auth_only[..]),
        ] {
            let err = iw
                .token_resolve_signing_key(&identity_id, Identifier::default(), 0, &any, action)
                .await
                .unwrap_err();
            assert!(
                matches!(&err, PlatformWalletError::NoUsableSigningKey { purposes, .. } if purposes.as_slice() == expected)
            );
            let msg = err.to_string();
            assert!(
                msg.contains("AUTHENTICATION")
                    && msg.contains("TRANSFER") == expected.contains(&Purpose::TRANSFER)
            );
        }

        let wallet = wallet_with_signing_keys().await;
        let err = wallet
            .identity()
            .token_resolve_signing_key(
                &Identifier::default(),
                Identifier::default(),
                0,
                &lock_checking_signer(wallet.identity()),
                TokenTransitionActionType::Burn,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("available to signer"), "{err}");
    }

    #[tokio::test]
    async fn should_resolve_group_bound_transfer_emergency_switched_and_outright_token_keys() {
        let token_cid = Identifier::from(TOKEN_CONTRACT);
        let group = Identifier::from([0x77; 32]);
        let any = KeyFilter(|_| true);

        // Unbound key avoids contract-groups read; failed groups read is NotSent
        let sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        let wallet = wallet_with_group_bound_key(sdk, group).await;
        let chosen = wallet
            .identity()
            .token_resolve_signing_key(
                &Identifier::default(),
                token_cid,
                0,
                &any,
                TokenTransitionActionType::Burn,
            )
            .await;
        assert_eq!(chosen.as_ref().ok().map(|k| k.id()), Some(1));
        let err = wallet
            .identity()
            .token_resolve_signing_key(
                &Identifier::default(),
                token_cid,
                0,
                &KeyFilter(|k| k.id() == 3),
                TokenTransitionActionType::Burn,
            )
            .await
            .unwrap_err();
        assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);

        // Outright key skips doc-type-bound and budgeted keys
        let cid = Identifier::from([0x70; 32]);
        let id = identity(vec![
            bound_key(
                1,
                SecurityLevel::CRITICAL,
                Some(ContractBounds::SingleContractDocumentType {
                    id: cid,
                    document_type_name: "note".into(),
                }),
            ),
            key(2, SecurityLevel::CRITICAL).with_limits(Some(1_000), None),
            key(3, SecurityLevel::CRITICAL),
        ]);
        assert_eq!(
            token_key_authorized_outright(
                &id,
                &any,
                cid,
                0,
                &TOKEN_SIGNING_LEVELS,
                &WALLET_SIGNING_KEY_TYPES
            )
            .unwrap()
            .map(|k| k.id()),
            Some(3)
        );

        // Prefer AUTHENTICATION over TRANSFER; error if auth key unavailable to signer
        let id = identity(vec![
            transfer_key(SecurityLevel::CRITICAL),
            key(2, SecurityLevel::CRITICAL),
        ]);
        let iid = id.id();
        let wallet = wallet_with_identity(id).await;
        assert_eq!(
            wallet
                .identity()
                .token_resolve_signing_key(
                    &iid,
                    Identifier::default(),
                    0,
                    &any,
                    TokenTransitionActionType::Transfer
                )
                .await
                .unwrap()
                .id(),
            2
        );
        let unreachable = wallet
            .identity()
            .token_resolve_signing_key(
                &iid,
                Identifier::default(),
                0,
                &KeyFilter(|k| k.purpose() == Purpose::TRANSFER),
                TokenTransitionActionType::Transfer,
            )
            .await
            .unwrap_err();
        assert_key_unavailable(&unreachable);
        assert!(unreachable.to_string().contains("Signing key 2 "));

        // Emergency switch stops ECDSA -> falls back to ML-DSA TRANSFER key for Transfer, keeps ECDSA for Burn
        let keys = || {
            identity(vec![
                key(1, SecurityLevel::CRITICAL),
                make_key(
                    2,
                    Purpose::TRANSFER,
                    SecurityLevel::CRITICAL,
                    KeyType::ML_DSA_65,
                ),
            ])
        };
        let iid = keys().id();
        let pick = |w: Arc<PlatformWallet>, action| async move {
            w.identity()
                .token_resolve_signing_key(
                    &iid,
                    Identifier::default(),
                    0,
                    &KeyFilter(|_| true),
                    action,
                )
                .await
                .unwrap()
                .id()
        };
        assert_eq!(
            pick(
                wallet_with_identity(keys()).await,
                TokenTransitionActionType::Transfer
            )
            .await,
            1
        );
        let stopped =
            wallet_with_identity_on(sdk_stopping(KeyType::ECDSA_SECP256K1).await, keys()).await;
        assert_eq!(
            pick(Arc::clone(&stopped), TokenTransitionActionType::Transfer).await,
            2
        );
        assert_eq!(pick(stopped, TokenTransitionActionType::Burn).await, 1);

        // Lone TRANSFER key allowed for Transfer/Claim, refused for Mint/Burn (both resolved & explicit)
        let id = identity_with_keys(
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
        );
        let iid = id.id();
        let wallet = wallet_with_identity(id).await;
        for action in [
            TokenTransitionActionType::Transfer,
            TokenTransitionActionType::Claim,
        ] {
            let chosen = wallet
                .identity()
                .token_resolve_signing_key(&iid, Identifier::default(), 0, &any, action)
                .await
                .unwrap();
            assert_eq!(chosen.purpose(), Purpose::TRANSFER);
            assert!(check_token_signing_key(
                &transfer_key(SecurityLevel::CRITICAL),
                &any,
                &some_contract(),
                0,
                action
            )
            .is_ok());
        }
        for action in [
            TokenTransitionActionType::Mint,
            TokenTransitionActionType::Burn,
        ] {
            let err = wallet
                .identity()
                .token_resolve_signing_key(&iid, Identifier::default(), 0, &any, action)
                .await
                .unwrap_err();
            assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
            assert_no_usable_key(err, iid, SecurityLevel::CRITICAL);
        }
        assert_eq!(
            refused_purposes(
                &check_token_signing_key(
                    &transfer_key(SecurityLevel::CRITICAL),
                    &any,
                    &some_contract(),
                    0,
                    TokenTransitionActionType::Mint
                )
                .unwrap_err()
            ),
            Some(vec![Purpose::AUTHENTICATION])
        );

        // Covering group-bound AUTH key beats TRANSFER key
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        sdk.mock()
            .expect_fetch(
                token_cid,
                Some(ContractGroupMembershipsForContract {
                    tokens: BTreeMap::from([(0, BTreeSet::from([group]))]),
                    ..Default::default()
                }),
            )
            .await
            .unwrap();
        let id = identity(vec![
            transfer_key(SecurityLevel::CRITICAL),
            bound_key(
                3,
                SecurityLevel::CRITICAL,
                Some(ContractBounds::ContractGroup { id: group }),
            ),
        ]);
        let iid = id.id();
        let wallet = wallet_with_identity_on(sdk, id).await;
        let chosen = wallet
            .identity()
            .token_resolve_signing_key(
                &iid,
                token_cid,
                0,
                &any,
                TokenTransitionActionType::Transfer,
            )
            .await
            .unwrap();
        assert_eq!(chosen.id(), 3);

        // Group-bound key offered only when group covers the token or whole contract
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
                .expect_fetch(token_cid, Some(memberships.clone()))
                .await
                .unwrap();
            let wallet = wallet_with_group_bound_key(sdk, group).await;
            let asked = Mutex::new(Vec::new());
            let signer = KeyFilter(|k| {
                lock_unpoisoned(&asked).push(k.id());
                k.id() == 3
            });
            let chosen = wallet
                .identity()
                .token_resolve_signing_key(
                    &Identifier::default(),
                    token_cid,
                    0,
                    &signer,
                    TokenTransitionActionType::Burn,
                )
                .await;
            assert_eq!(chosen.as_ref().ok().map(|k| k.id()), expected.then_some(3));
            let expected_asked: Vec<KeyID> = if expected { vec![1, 2, 3] } else { vec![1, 2] };
            assert_eq!(*lock_unpoisoned(&asked), expected_asked);
        }
    }

    #[tokio::test]
    async fn should_handle_external_signer_transfer_keys_and_post_selection_expiry() {
        let contract = some_contract();
        let id = identity_with_keys(
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
        );
        let iid = id.id();
        let wallet = wallet_with_identity_on(sdk_with_contract(&contract).await, id).await;
        let signer = KeyFilter(|_| true);

        let transfer = wallet
            .identity()
            .token_transfer_with_external_signer(
                iid,
                contract.id(),
                0,
                Identifier::from([2; 32]),
                1,
                None,
                &signer,
            )
            .await
            .err()
            .expect("expected error");
        assert!(matches!(
            transfer,
            PlatformWalletError::TokenOperationFailed {
                source: dash_sdk::Error::DapiClientError(_),
                ..
            }
        ));

        let claim = wallet
            .identity()
            .token_claim_with_external_signer(
                iid,
                contract.id(),
                0,
                TokenDistributionType::Perpetual,
                None,
                &signer,
            )
            .await
            .err()
            .expect("expected error");
        assert!(matches!(
            claim,
            PlatformWalletError::TokenOperationFailed {
                source: dash_sdk::Error::DapiClientError(_),
                ..
            }
        ));

        let burn = wallet
            .identity()
            .token_burn_with_external_signer(iid, contract.id(), 0, 1, None, None, &signer)
            .await
            .err()
            .expect("expected error");
        assert_no_usable_key(burn, iid, SecurityLevel::CRITICAL);

        // Key expiring after selection reports NotSent without signing
        const EXPIRES_AT: u64 = 1_000_000;
        let id = identity(vec![
            key(1, SecurityLevel::CRITICAL).with_limits(None, Some(EXPIRES_AT))
        ]);
        let iid = id.id();
        let wallet = wallet_with_identity_on(sdk_with_contract(&contract).await, id).await;
        let clock = ScriptedClock::install([Some(EXPIRES_AT - 1), Some(EXPIRES_AT)]);
        let fixed = ScriptedIdentitySigner::fixed();
        let err = wallet
            .identity()
            .token_transfer_with_external_signer(
                iid,
                contract.id(),
                0,
                Identifier::from([2; 32]),
                1,
                None,
                &fixed,
            )
            .await
            .err()
            .expect("expected error");
        assert!(matches!(
            err.dispatched_source(),
            PlatformWalletError::TokenOperationFailed { source, .. }
                if matches!(signature_refusal_of(source), Some(SignatureError::PublicKeyExpiredError(_)))
        ));
        assert!(matches!(
            err.consensus_error(),
            Some(ConsensusError::SignatureError(
                SignatureError::PublicKeyExpiredError(_)
            ))
        ));
        assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
        assert!(fixed.signed_key_ids().is_empty() && clock.remaining() == 0);
    }

    #[cfg(feature = "shielded")]
    #[tokio::test]
    async fn should_choose_the_shielded_deposit_signing_key_for_the_token_being_deposited() {
        use crate::wallet::shielded::OrchardKeySet;

        const SHIELDED_ACCOUNT: u32 = 0;
        let bound_to = Identifier::from(TOKEN_CONTRACT);
        let wallet = wallet_with_signing_keys().await;
        add_key_to_default_identity(
            &wallet,
            bound_key(
                3,
                SecurityLevel::CRITICAL,
                Some(ContractBounds::SingleContract { id: bound_to }),
            ),
        )
        .await;
        let keys =
            OrchardKeySet::from_seed(&[0x42; 32], key_wallet::Network::Testnet, SHIELDED_ACCOUNT)
                .unwrap()
                .viewing_keys();
        *wallet.shielded_keys.write().await = Some(BTreeMap::from([(SHIELDED_ACCOUNT, keys)]));
        let only_bound = KeyFilter(|k| k.id() == 3);

        let signing_key = wallet
            .token_pool_deposit_keys(
                SHIELDED_ACCOUNT,
                &Identifier::default(),
                &bound_to,
                0,
                TokenTransitionActionType::Shield,
                &only_bound,
            )
            .await
            .map(|(_, k)| k.id())
            .map_err(|e| e.to_string());
        assert_eq!(signing_key, Ok(3));

        let refused = wallet
            .token_pool_deposit_keys(
                SHIELDED_ACCOUNT,
                &Identifier::default(),
                &Identifier::from([0x32; 32]),
                0,
                TokenTransitionActionType::Shield,
                &only_bound,
            )
            .await
            .map(|(_, k)| k.id())
            .unwrap_err();
        assert_eq!(
            refused.payment_delivery(),
            PaymentDelivery::NotSent,
            "{refused:?}"
        );
    }

    macro_rules! assert_next_key_signs {
        ($name:literal, |$wallet:ident, $signer:ident| $op:expr) => {{
            let wallet = token_wallet().await;
            let $wallet = wallet.identity();
            let signer = MismatchedStoredKeys::new(&[1]);
            let $signer = &signer;
            let err = Box::pin($op)
                .await
                .map(drop)
                .expect_err(concat!($name, ": mock answers no broadcast"));
            assert_sent_once_with_the_next_key(&signer, &[1], 2, &($name, err));
        }};
    }

    #[tokio::test]
    async fn should_send_supply_and_control_token_operations_once_with_next_key() {
        let owner = Identifier::default();
        let other = Identifier::from([0x52; 32]);
        let cid = Identifier::from(TOKEN_CONTRACT);

        assert_next_key_signs!("burn", |w, s| w
            .token_burn_with_external_signer(owner, cid, 0, 5, None, None, s));
        assert_next_key_signs!("claim", |w, s| w.token_claim_with_external_signer(
            owner,
            cid,
            0,
            TokenDistributionType::Perpetual,
            None,
            s
        ));
        assert_next_key_signs!("destroy frozen funds", |w, s| w
            .token_destroy_frozen_funds_with_external_signer(
                owner, cid, 0, other, None, None, s
            ));
        assert_next_key_signs!("freeze", |w, s| w
            .token_freeze_with_external_signer(owner, cid, 0, other, None, None, s));
        assert_next_key_signs!("mint", |w, s| w.token_mint_with_external_signer(
            owner,
            cid,
            0,
            Some(other),
            5,
            None,
            None,
            s
        ));
        assert_next_key_signs!("pause", |w, s| w
            .token_pause_with_external_signer(owner, cid, 0, None, None, s));
        assert_next_key_signs!("resume", |w, s| w
            .token_resume_with_external_signer(owner, cid, 0, None, None, s));
    }

    #[tokio::test]
    async fn should_send_trade_transfer_and_config_token_operations_once_with_next_key() {
        let owner = Identifier::default();
        let other = Identifier::from([0x52; 32]);
        let cid = Identifier::from(TOKEN_CONTRACT);

        assert_next_key_signs!("purchase", |w, s| w
            .token_purchase_with_external_signer(owner, cid, 0, 5, 50, s));
        assert_next_key_signs!("set price", |w, s| w
            .token_set_price_with_external_signer(owner, cid, 0, 10, None, None, s));
        assert_next_key_signs!("transfer", |w, s| w
            .token_transfer_with_external_signer(owner, cid, 0, other, 5, None, s));
        assert_next_key_signs!("unfreeze", |w, s| w
            .token_unfreeze_with_external_signer(owner, cid, 0, other, None, None, s));
        assert_next_key_signs!("config update", |w, s| w
            .token_update_config_with_external_signer(
                owner,
                cid,
                0,
                TokenConfigurationChangeItem::MaxSupply(Some(1_000)),
                None,
                None,
                s
            ));
        assert_next_key_signs!("config update and refresh", |w, s| w
            .token_update_config_and_refresh_with_external_signer(
                owner,
                cid,
                0,
                TokenConfigurationChangeItem::MaxSupply(Some(1_000)),
                None,
                None,
                s
            ));
    }

    #[tokio::test]
    async fn should_handle_exhausted_group_failed_and_disabled_token_signing_keys() {
        let owner = Identifier::default();
        let cid = Identifier::from(TOKEN_CONTRACT);

        // Exhausted keys -> key unavailable
        let wallet = token_wallet().await;
        let signer = MismatchedStoredKeys::new(&[1, 2]);
        let err = wallet
            .identity()
            .token_burn_with_external_signer(owner, cid, 0, 5, None, None, &signer)
            .await
            .map(drop)
            .unwrap_err();
        assert_eq!(signer.asked(), vec![1, 2]);
        assert_key_unavailable(&err);

        // Failed groups read after passing over keys -> RefusedBeforeDispatch / NotSent
        let wallet = token_wallet().await;
        let bounds = Some(ContractBounds::ContractGroup {
            id: Identifier::from([0x77; 32]),
        });
        add_key_to_default_identity(&wallet, bound_key(3, SecurityLevel::CRITICAL, bounds)).await;
        let signer = MismatchedStoredKeys::new(&[1, 2]);
        let err = wallet
            .identity()
            .token_burn_with_external_signer(owner, cid, 0, 5, None, None, &signer)
            .await
            .map(drop)
            .unwrap_err();
        assert_eq!(signer.asked(), vec![1, 2]);
        assert!(matches!(
            err,
            PlatformWalletError::RefusedBeforeDispatch { .. }
        ));
        assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);

        // Refused key disabled while signing -> reports signer's unavailability as NotSent
        let wallet = token_wallet().await;
        mutate_default_identity(&wallet, |id| {
            id.public_keys_mut().get_mut(&2).unwrap().set_disabled_at(1)
        })
        .await;
        let signer = DisablesAKeyWhileRefusingKey1 {
            wallet: Arc::clone(&wallet),
            disables: 1,
            asked: Default::default(),
        };
        let err = wallet
            .identity()
            .token_burn_with_external_signer(owner, cid, 0, 5, None, None, &signer)
            .await
            .map(drop)
            .unwrap_err();
        assert_eq!(*lock_unpoisoned(&signer.asked), vec![1]);
        assert_key_unavailable(&err);
        assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
    }
}
