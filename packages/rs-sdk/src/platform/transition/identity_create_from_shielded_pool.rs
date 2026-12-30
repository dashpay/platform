use super::broadcast::{BroadcastStateTransition, TypedWaitResult};
use super::put_settings::PutSettings;
use super::validation::ensure_valid_state_transition_structure;
use crate::{Error, Sdk};
use dpp::address_funds::PlatformAddress;
use dpp::shielded::OrchardBundleParams;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::state_transitions::shielded::identity_create_from_shielded_pool_transition::methods::IdentityCreateFromShieldedPoolTransitionMethodsV0;
use dpp::state_transition::state_transitions::shielded::identity_create_from_shielded_pool_transition::IdentityCreateFromShieldedPoolTransition;
use dpp::state_transition::StateTransition;
use dpp::ProtocolError;
use dpp::version::PlatformVersion;

/// Assemble and validate a signed identity creation using the same version
/// that priced the reserved notes and produced the bundle.
pub fn identity_create_from_shielded_pool_transition_at(
    public_keys: Vec<IdentityPublicKeyInCreation>,
    denomination: u64,
    send_to_address_on_creation_failure: PlatformAddress,
    bundle: OrchardBundleParams,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, Error> {
    let transition = build_transition(
        public_keys,
        denomination,
        send_to_address_on_creation_failure,
        bundle,
        platform_version,
    )?;
    ensure_valid_state_transition_structure(&transition, platform_version)?;
    Ok(transition)
}

fn build_transition(
    public_keys: Vec<IdentityPublicKeyInCreation>,
    denomination: u64,
    send_to_address_on_creation_failure: PlatformAddress,
    bundle: OrchardBundleParams,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    let OrchardBundleParams {
        actions,
        anchor,
        proof,
        binding_signature,
    } = bundle;

    IdentityCreateFromShieldedPoolTransition::try_from_bundle(
        public_keys,
        denomination,
        send_to_address_on_creation_failure,
        actions,
        anchor,
        proof,
        binding_signature,
        platform_version,
    )
}

/// Helper trait to create a brand-new Platform identity funded directly from the shielded pool.
#[async_trait::async_trait]
pub trait IdentityCreateFromShieldedPool {
    /// Build (and structurally validate) the Type-20 transition from PoP-signed keys + bundle
    /// params, **without** broadcasting it.
    ///
    /// Splitting the build off `identity_create_from_shielded_pool` lets a caller stage the
    /// broadcast and the result-wait separately (via [`BroadcastStateTransition::broadcast`] then
    /// [`BroadcastStateTransition::wait_for_response`]). That separation is what lets the wallet
    /// distinguish a *broadcast-time* rejection (notes safe to release) from a *post-broadcast*
    /// confirmation failure where the transition may well have executed on chain (notes must stay
    /// reserved) — a single `broadcast_and_wait` `Result` collapses the two and misattributes the
    /// latter, which is exactly the orphaned-identity hazard this split fixes.
    ///
    /// `public_keys` MUST already carry their per-key proof-of-possession signatures over the
    /// transition's signable bytes (the wallet/builder fills them before broadcast); the bundle's
    /// binding signature commits the derived id + denomination + full key set. No platform identity
    /// signature is involved.
    fn identity_create_from_shielded_pool_transition(
        &self,
        public_keys: Vec<IdentityPublicKeyInCreation>,
        denomination: u64,
        send_to_address_on_creation_failure: PlatformAddress,
        bundle: OrchardBundleParams,
    ) -> Result<StateTransition, Error>;

    /// Create a new identity funded by spending shielded-pool notes.
    ///
    /// The exit amount is a fixed `denomination` (a member of the versioned denomination set), and
    /// authorization is 100% the Orchard proof + per-action spend-auth signatures + binding
    /// signature (no platform identity signature). The new identity's id is derived from the spend
    /// nullifiers and is bound — together with the denomination and the full public-key set — into
    /// the Orchard sighash, so the bundle cannot be redirected.
    ///
    /// `public_keys` MUST already carry their per-key proof-of-possession signatures over the
    /// transition's signable bytes (the wallet/builder fills them before broadcast). The new
    /// identity is created holding `denomination - total_fee`.
    ///
    /// Like the other shielded spends, this **waits for proven execution** (not just relay-ACK) and
    /// returns the `StateTransitionProofResult` (a `VerifiedIdentityWithShieldedNullifiers`, or from
    /// protocol version 16 a `VerifiedCreatedIdentityWithShieldedNullifiers`, which holds the keys
    /// the create names rather than the identity's whole key set), so a
    /// caller's post-broadcast bookkeeping (e.g. the wallet marking notes spent) only runs after the
    /// transition is cryptographically proven included.
    async fn identity_create_from_shielded_pool(
        &self,
        public_keys: Vec<IdentityPublicKeyInCreation>,
        denomination: u64,
        send_to_address_on_creation_failure: PlatformAddress,
        bundle: OrchardBundleParams,
        settings: Option<PutSettings>,
    ) -> Result<StateTransitionProofResult, Error>;
}

#[async_trait::async_trait]
impl IdentityCreateFromShieldedPool for Sdk {
    fn identity_create_from_shielded_pool_transition(
        &self,
        public_keys: Vec<IdentityPublicKeyInCreation>,
        denomination: u64,
        send_to_address_on_creation_failure: PlatformAddress,
        bundle: OrchardBundleParams,
    ) -> Result<StateTransition, Error> {
        identity_create_from_shielded_pool_transition_at(
            public_keys,
            denomination,
            send_to_address_on_creation_failure,
            bundle,
            self.version(),
        )
    }

    async fn identity_create_from_shielded_pool(
        &self,
        public_keys: Vec<IdentityPublicKeyInCreation>,
        denomination: u64,
        send_to_address_on_creation_failure: PlatformAddress,
        bundle: OrchardBundleParams,
        settings: Option<PutSettings>,
    ) -> Result<StateTransitionProofResult, Error> {
        self.identity_create_from_shielded_pool_with_wait_result(
            public_keys,
            denomination,
            send_to_address_on_creation_failure,
            bundle,
            settings,
        )
        .await
        .map(|waited| waited.value)
    }
}

/// The [`IdentityCreateFromShieldedPool`] create that returns its verified result with what its
/// wait established.
#[async_trait::async_trait]
pub trait IdentityCreateFromShieldedPoolWithWaitResult: IdentityCreateFromShieldedPool {
    /// [`IdentityCreateFromShieldedPool::identity_create_from_shielded_pool`] that returns the
    /// verified result with the guarantee, the metadata, the receipt and the state before the
    /// transition's block. From protocol version 16 the result holds the keys the create names,
    /// and `state_before_block` shows those keys as absent before its block, not a whole
    /// identity. This create does not turn the keys into the identity: its caller does, with
    /// [`TypedWaitResult::created_identity_keys`] on the returned result and then
    /// [`identity_from_created_keys`], which reads the identity whole when the keys are not all
    /// of it.
    ///
    /// [`identity_from_created_keys`]: super::put_identity::identity_from_created_keys
    async fn identity_create_from_shielded_pool_with_wait_result(
        &self,
        public_keys: Vec<IdentityPublicKeyInCreation>,
        denomination: u64,
        send_to_address_on_creation_failure: PlatformAddress,
        bundle: OrchardBundleParams,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<StateTransitionProofResult>, Error>;
}

#[async_trait::async_trait]
impl IdentityCreateFromShieldedPoolWithWaitResult for Sdk {
    async fn identity_create_from_shielded_pool_with_wait_result(
        &self,
        public_keys: Vec<IdentityPublicKeyInCreation>,
        denomination: u64,
        send_to_address_on_creation_failure: PlatformAddress,
        bundle: OrchardBundleParams,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<StateTransitionProofResult>, Error> {
        // Build + structurally validate via the shared builder, then wait for proven inclusion
        // (parity with `unshield`/`shielded_transfer`/`withdraw`), so the wallet's post-broadcast
        // `finalize_pending` only runs once the spend is proven — a Platform-level rejection after
        // relay then correctly triggers the `cancel_pending` fallback. Callers that need to
        // distinguish broadcast-time from post-broadcast failures should instead drive the two
        // `BroadcastStateTransition` stages themselves off the transition returned by
        // `identity_create_from_shielded_pool_transition`.
        let state_transition = build_transition(
            public_keys,
            denomination,
            send_to_address_on_creation_failure,
            bundle,
            self.version(),
        )?;
        self.ensure_valid_state_transition(&state_transition, settings)
            .await?;
        state_transition
            .broadcast_and_wait_for_affected_state_with_wait_result::<StateTransitionProofResult>(
                self, settings,
            )
            .await
    }
}

#[cfg(all(test, feature = "mocks"))]
mod wait_result_tests {
    use super::*;
    use crate::platform::transition::put_identity::identity_from_created_keys;
    use crate::sdk::put_test_support::{
        assert_answered_wait, assert_no_identity_before, expect_executed, no_identity_before,
        verify_receipts_of_test_quorum, PutFixture,
    };
    use crate::SdkBuilder;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::{KeyType, PartialIdentity, Purpose, SecurityLevel};
    use dpp::platform_value::{BinaryData, Identifier};
    use dpp::shielded::SerializedAction;
    use dpp::state_transition::identity_create_from_shielded_pool_transition::derive_identity_id_from_actions;
    use dpp::state_transition::proof_result::StateTransitionProofOutcome;
    use dpp::state_transition::public_key_in_creation::v0::IdentityPublicKeyInCreationV0;
    use dpp::util::slh_dsa_sha2_128s;

    /// A member of the denomination set of the latest protocol version.
    const DENOMINATION: u64 = 10_000_000_000;

    fn actions() -> Vec<SerializedAction> {
        vec![SerializedAction {
            nullifier: [1; 32],
            rk: [2; 32],
            cmx: [3; 32],
            encrypted_note: vec![4; 216],
            cv_net: [5; 32],
            spend_auth_sig: [6; 64],
        }]
    }

    fn bundle() -> OrchardBundleParams {
        OrchardBundleParams {
            actions: actions(),
            anchor: [7; 32],
            proof: vec![8; 100],
            binding_signature: [9; 64],
        }
    }

    fn master_key() -> IdentityPublicKeyInCreation {
        IdentityPublicKeyInCreation::V0(IdentityPublicKeyInCreationV0 {
            id: 0,
            key_type: KeyType::SLH_DSA_SHA2_128S,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::MASTER,
            contract_bounds: None,
            read_only: false,
            data: BinaryData::new(slh_dsa_sha2_128s::public_key_from_seed(&[3; 32])),
            signature: BinaryData::new(vec![7; slh_dsa_sha2_128s::SIGNATURE_SIZE]),
        })
    }

    fn refund_address() -> PlatformAddress {
        PlatformAddress::P2pqkh([0x51; 32])
    }

    fn identity_id() -> Identifier {
        derive_identity_id_from_actions(&actions())
    }

    /// What the proof of the create holds from protocol version 16: the keys the create names
    /// at `revision`, and the nullifiers it spent. This create hands it back as it is.
    fn created(revision: u64) -> StateTransitionProofResult {
        StateTransitionProofResult::VerifiedCreatedIdentityWithShieldedNullifiers(
            PartialIdentity {
                id: identity_id(),
                loaded_public_keys: Default::default(),
                balance: Some(DENOMINATION - 1_000_000),
                revision: Some(revision),
                not_found_public_keys: Default::default(),
            },
            vec![(vec![1; 32], true)],
        )
    }

    /// An SDK that answers the create as a node that executed it does, with the result
    /// `created(revision)`.
    async fn answered_create(revision: u64) -> Sdk {
        let mut sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("a mock sdk");
        verify_receipts_of_test_quorum(&sdk);
        let transition = sdk
            .identity_create_from_shielded_pool_transition(
                vec![master_key()],
                DENOMINATION,
                refund_address(),
                bundle(),
            )
            .expect("the create is built");
        expect_executed(
            &mut sdk,
            &transition,
            StateTransitionProofOutcome::affected_state(created(revision)),
            Some(no_identity_before(identity_id())),
        )
        .await;
        sdk
    }

    /// The create's twin returns the verified result the plain method returns beside the
    /// wait's evidence. The result is the proved keys whether they stand for the whole identity
    /// (revision 0) or the identity must be read whole (revision 1): this create does not turn
    /// them into the identity, its caller does.
    #[tokio::test]
    async fn should_return_the_verified_result_of_a_shielded_create_with_its_waits_evidence() {
        for revision in [0, 1] {
            let waited = answered_create(revision)
                .await
                .identity_create_from_shielded_pool_with_wait_result(
                    vec![master_key()],
                    DENOMINATION,
                    refund_address(),
                    bundle(),
                    PutFixture::settings(),
                )
                .await
                .unwrap_or_else(|error| panic!("revision {revision}: {error:?}"));
            let plain = answered_create(revision)
                .await
                .identity_create_from_shielded_pool(
                    vec![master_key()],
                    DENOMINATION,
                    refund_address(),
                    bundle(),
                    PutFixture::settings(),
                )
                .await
                .unwrap_or_else(|error| panic!("revision {revision}: {error:?}"));

            assert_eq!(waited.value, plain, "revision {revision}");
            assert_eq!(waited.value, created(revision), "revision {revision}");
            assert_answered_wait(&waited, Some(no_identity_before(identity_id())));
            assert_no_identity_before(&waited, identity_id());
        }
    }

    /// The caller of the create turns the typed result into the identity: the keys it holds,
    /// with this result's evidence that the create executed, and then the identity they stand
    /// for, built from them at revision 0 without a read. A result of another kind holds none.
    #[tokio::test]
    async fn should_turn_the_typed_result_into_the_created_identity() {
        let sdk = answered_create(0).await;
        let waited = sdk
            .identity_create_from_shielded_pool_with_wait_result(
                vec![master_key()],
                DENOMINATION,
                refund_address(),
                bundle(),
                PutFixture::settings(),
            )
            .await
            .expect("the create is confirmed");

        let created = waited
            .created_identity_keys()
            .expect("the result holds the created keys");
        assert_eq!(created.id(), identity_id());
        // The receipt of the create's inclusion with code 0 is the evidence
        assert!(created.is_execution_proved());
        // Built from the keys: the mock answers no read
        let identity = identity_from_created_keys(&sdk, created)
            .await
            .expect("the identity is built from its keys");
        assert_eq!(identity.id(), identity_id());
        assert_eq!(identity.revision(), 0);

        let other = TypedWaitResult::from_read(
            StateTransitionProofResult::VerifiedPartialIdentity(PartialIdentity {
                id: identity_id(),
                loaded_public_keys: Default::default(),
                balance: Some(1),
                revision: Some(0),
                not_found_public_keys: Default::default(),
            }),
            Default::default(),
        );
        assert_eq!(other.created_identity_keys(), None);
    }
}
