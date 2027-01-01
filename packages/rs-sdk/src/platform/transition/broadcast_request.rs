//! Broadcast and wait requests for state transitions.
use std::fmt::Debug;

use dapi_grpc::platform::v0::wait_for_state_transition_result_request::{
    Version, WaitForStateTransitionResultRequestV0, WaitForStateTransitionResultRequestV1,
};
use dapi_grpc::platform::v0::{
    BroadcastStateTransitionRequest, WaitForStateTransitionResultRequest,
};

use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{signer::Signer, IdentityPublicKey};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::split_form::{
    validate_broadcast_size, DeclaredWitnessBytes, DecodedStateTransition, RawStateTransition,
    SplitStateTransition, StateTransitionForm, StateTransitionInForm,
};
use dpp::state_transition::{
    validate_state_transition_bytes_size, GetDataContractSecurityLevelRequirementFn,
    StateTransition, StateTransitionSigningOptions,
};
use dpp::util::hash::hash_single;
use dpp::version::PlatformVersion;

use super::validation::ensure_valid_state_transition_structure;
use crate::error::Error;

/// Helpers for building requests for signed legacy transitions and raw transaction/witness pairs.
///
/// ## Example
///
/// To broadcast a [`StateTransition`] and wait for
/// Platform to confirm it, use the higher-level
/// [`BroadcastStateTransition`](super::broadcast::BroadcastStateTransition) trait, which
/// handles retries and proof verification using the submitted bytes:
///
/// ```rust,ignore
/// use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
///
/// // Assume `sdk` is a connected Sdk instance and
/// // `state_transition` is an already-constructed and signed StateTransition.
/// state_transition.broadcast_and_wait(&sdk, None).await?;
/// ```
///
/// As [`BroadcastRequestForStateTransition`] is a trait, it can be implemented for any type that represents
/// a state transition, allowing for flexibility in how state transitions are broadcasted.
pub trait BroadcastRequestForStateTransition: Send + Debug + Clone {
    /// Serializes the state transition into a [`BroadcastStateTransitionRequest`].
    ///
    /// The request is not checked against its wire limit: DAPI refuses an
    /// oversized one with an untyped `InvalidArgument`. To build a request for sending, use
    /// [`checked_broadcast_request`], which refuses it with the typed
    /// `StateTransitionMaxSizeExceededError` first.
    ///
    /// # Returns
    /// On success, the serialized request. On failure, an [`Error`].
    ///
    /// # Error Handling
    /// This method propagates any errors encountered during serialization.
    /// These are returned as [`Error`] instances.
    fn broadcast_request_for_state_transition(
        &self,
    ) -> Result<BroadcastStateTransitionRequest, Error>;

    /// Builds a proof wait request for the hash of the transaction field alone.
    fn wait_for_state_transition_result_request(
        &self,
    ) -> Result<WaitForStateTransitionResultRequest, Error>;
}

impl BroadcastRequestForStateTransition for StateTransition {
    fn broadcast_request_for_state_transition(
        &self,
    ) -> Result<BroadcastStateTransitionRequest, Error> {
        Ok(BroadcastStateTransitionRequest {
            witness: Vec::new(),
            state_transition: self.serialize_to_bytes()?,
        })
    }

    fn wait_for_state_transition_result_request(
        &self,
    ) -> Result<WaitForStateTransitionResultRequest, Error> {
        Ok(wait_request(self.transaction_id()?))
    }
}

impl BroadcastRequestForStateTransition for RawStateTransition {
    fn broadcast_request_for_state_transition(
        &self,
    ) -> Result<BroadcastStateTransitionRequest, Error> {
        let witness = self.witness.clone().unwrap_or_default();
        if (self.form() == StateTransitionForm::Split) == witness.is_empty() {
            return Err(Error::InvalidRequest(
                "a split transaction requires its witness and a legacy transaction forbids one"
                    .into(),
            ));
        }
        Ok(BroadcastStateTransitionRequest {
            state_transition: self.transaction.clone(),
            witness,
        })
    }

    fn wait_for_state_transition_result_request(
        &self,
    ) -> Result<WaitForStateTransitionResultRequest, Error> {
        Ok(wait_request(self.id()))
    }
}

/// Build the wire request without re-encoding either field. Pruned transactions
/// can still be looked up by id, but cannot be sent.
pub fn checked_raw_broadcast_request(
    raw: &RawStateTransition,
    platform_version: &PlatformVersion,
) -> Result<BroadcastStateTransitionRequest, Error> {
    let request = raw.broadcast_request_for_state_transition()?;
    validate_broadcast_size(
        &request.state_transition,
        &request.witness,
        platform_version,
    )?;
    Ok(request)
}

/// Decode the signed bytes for state proof verification and local delivery checks, and keep the
/// form they were signed for. What is sent, waited for and named by its id stays `raw`.
/// A missing sidecar cannot be used to reconstruct a pending submission.
pub fn decode_submission(
    raw: &RawStateTransition,
    platform_version: &PlatformVersion,
) -> Result<StateTransitionInForm, Error> {
    let transition = match raw.decode(None, platform_version)? {
        DecodedStateTransition::Legacy(transition) => transition,
        DecodedStateTransition::Split(SplitStateTransition::V0(split)) if split.witness_present => {
            split.transition
        }
        DecodedStateTransition::Split(_) => {
            return Err(Error::InvalidRequest("missing transition witness".into()))
        }
    };
    Ok(StateTransitionInForm::new(transition, raw.form()))
}

/// Maximum witness bytes for signing, or zero to select legacy. A verified
/// network limit supersedes the default only when the codec is available.
pub fn witness_limit(verified: Option<u64>, platform_version: &PlatformVersion) -> u64 {
    if platform_version
        .dpp
        .state_transition_serialization_versions
        .split_form
        .is_none()
    {
        return 0;
    }
    verified.unwrap_or_else(|| {
        if platform_version.consensus.segregated_witness_active {
            u64::try_from(platform_version.consensus.max_witness_bytes).unwrap_or_default()
        } else {
            0
        }
    })
}

/// Sign a transition with one identity signature and no other authorizations.
/// For documents and shielded bundles use BatchBuilder with its contract and
/// bundle signers. Keep the returned bytes for every retry and proof wait.
/// A verified limit overrides the network default. Zero selects legacy.
pub async fn sign_identity_transition<S: Signer<IdentityPublicKey>>(
    mut transition: StateTransition,
    key: &IdentityPublicKey,
    signer: &S,
    verified_max_witness_bytes: Option<u64>,
    platform_version: &PlatformVersion,
) -> Result<RawStateTransition, Error> {
    let limit = witness_limit(verified_max_witness_bytes, platform_version);
    if limit == 0 {
        return sign_legacy_identity_transition(transition, key, signer, platform_version).await;
    }
    // A single identity signature is the only slot this helper authorizes.
    let declared = DeclaredWitnessBytes {
        has_identity_key_slot: true,
        ..Default::default()
    }
    .total(Some(key.key_type()))?;
    if declared > limit {
        return Err(Error::InvalidRequest(
            "transition exceeds the verified block witness limit".into(),
        ));
    }
    let requirement = None::<GetDataContractSecurityLevelRequirementFn>;
    transition
        .sign_external_split(
            key,
            signer,
            requirement,
            StateTransitionSigningOptions::default(),
            platform_version,
        )
        .await?;
    ensure_valid_state_transition_structure(&transition, platform_version)?;
    let raw = RawStateTransition::split(&transition, Some(key.key_type()), platform_version)?;
    if raw
        .witness
        .as_ref()
        .is_some_and(|bytes| bytes.len() as u64 > limit)
    {
        return Err(Error::InvalidRequest(
            "transition exceeds the verified block witness limit".into(),
        ));
    }
    checked_raw_broadcast_request(&raw, platform_version)?;
    Ok(raw)
}

pub(super) async fn sign_legacy_identity_transition<S: Signer<IdentityPublicKey>>(
    mut transition: StateTransition,
    key: &IdentityPublicKey,
    signer: &S,
    platform_version: &PlatformVersion,
) -> Result<RawStateTransition, Error> {
    transition
        .sign_external(
            key,
            signer,
            None::<GetDataContractSecurityLevelRequirementFn>,
        )
        .await?;
    ensure_valid_state_transition_structure(&transition, platform_version)?;
    Ok(RawStateTransition {
        transaction: checked_broadcast_request(&transition, platform_version)?.state_transition,
        witness: None,
    })
}

/// The legacy broadcast request for `transition`, refused with the typed
/// `StateTransitionMaxSizeExceededError` if the transition is over
/// its wire limit ([`validate_state_transition_bytes_size`]): DAPI
/// would refuse it with an untyped `InvalidArgument`. Use this when submitting
/// a legacy transition through the DAPI client directly.
pub fn checked_broadcast_request(
    transition: &StateTransition,
    platform_version: &PlatformVersion,
) -> Result<BroadcastStateTransitionRequest, Error> {
    let request = transition.broadcast_request_for_state_transition()?;
    validate_state_transition_bytes_size(&request.state_transition, platform_version)?;
    Ok(request)
}

/// The exact request and id shared by dispatch, retries, and proof verification.
pub(crate) struct TransitionSubmission<'a> {
    pub(super) transition: &'a StateTransition,
    request: BroadcastStateTransitionRequest,
    id: [u8; 32],
}

impl<'a> TransitionSubmission<'a> {
    pub(crate) fn from_request(
        transition: &'a StateTransition,
        request: BroadcastStateTransitionRequest,
    ) -> Self {
        let id = hash_single(&request.state_transition);
        Self {
            transition,
            request,
            id,
        }
    }

    pub(super) fn for_legacy_wait(transition: &'a StateTransition) -> Result<Self, Error> {
        let request = transition.broadcast_request_for_state_transition()?;
        Ok(Self::from_request(transition, request))
    }

    pub(super) fn request(&self) -> &BroadcastStateTransitionRequest {
        &self.request
    }

    pub(super) fn id(&self) -> [u8; 32] {
        self.id
    }

    /// The version 1 wait, which a node serves from protocol version 16 for every kind of
    /// state transition, with the receipt of the transaction's inclusion. With
    /// `prove_state_before_block` it also asks for the proof of the transition's keys at the
    /// block before the one that executed it. Only the mock and the tests build it from a
    /// submission; the SDK's own waits build it from the wait policy.
    #[cfg(any(test, feature = "mocks"))]
    pub(super) fn wait_request_v1(
        &self,
        prove_state_before_block: bool,
    ) -> WaitForStateTransitionResultRequest {
        wait_request_v1(self.id, prove_state_before_block)
    }
}

/// The version 1 wait for the transaction `id` names.
pub(super) fn wait_request_v1(
    id: [u8; 32],
    prove_state_before_block: bool,
) -> WaitForStateTransitionResultRequest {
    WaitForStateTransitionResultRequest {
        version: Some(Version::V1(WaitForStateTransitionResultRequestV1 {
            state_transition_hash: id.to_vec(),
            prove: true,
            request_user_balance: false,
            prove_state_before_block,
        })),
    }
}

/// The version 0 wait for the transaction `id` names.
pub(super) fn wait_request(id: [u8; 32]) -> WaitForStateTransitionResultRequest {
    WaitForStateTransitionResultRequest {
        version: Some(Version::V0(WaitForStateTransitionResultRequestV0 {
            state_transition_hash: id.to_vec(),
            prove: true,
            // A proof of an owned, fee-paying transition carries the owner's balance itself.
            request_user_balance: false,
            // The SDK waits with version 0 only below protocol version 16, where no node
            // proves the state before a block, so it does not ask for it. A node sends that
            // state only beside the receipt that proves the transition is in the block, and
            // `wait_with_verifier` refuses an answer that carries the state without the receipt.
            prove_state_before_block: false,
        })),
    }
}

#[cfg(test)]
mod tests {
    use dpp::consensus::basic::BasicError;
    use dpp::consensus::ConsensusError;
    #[cfg(feature = "mocks")]
    use dpp::data_contract::document_type::definition::DocumentTypeDefinition;
    #[cfg(feature = "mocks")]
    use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
    #[cfg(feature = "mocks")]
    use dpp::platform_value::platform_value;
    use dpp::platform_value::BinaryData;
    use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
    #[cfg(feature = "mocks")]
    use dpp::state_transition::data_contract_create_transition::{
        DataContractCreateTransition, DataContractCreateTransitionV0,
    };
    use dpp::state_transition::identity_topup_transition::v0::IdentityTopUpTransitionV0;
    use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
    use dpp::state_transition::STATE_TRANSITION_MAX_ENCODED_BYTES;
    #[cfg(feature = "mocks")]
    use dpp::tests::fixtures::get_data_contract_fixture;
    use dpp::ProtocolError;

    use super::*;

    #[cfg(feature = "mocks")]
    #[test]
    fn should_allow_a_large_contract_create_only_from_protocol_version_16() {
        let version = PlatformVersion::latest();
        let fixture = get_data_contract_fixture(None, 1, version.protocol_version);
        let create = |length| {
            let mut data_contract =
                DataContractInSerializationFormat::try_from_data_contract_for_transition(
                    fixture.data_contract(),
                    version,
                )
                .unwrap();
            let DataContractInSerializationFormat::V3(contract) = &mut data_contract else {
                panic!("expected typed definitions")
            };
            let comment = "x".repeat(length);
            contract.document_definitions.insert(
                "padding".into(),
                DocumentTypeDefinition::try_from_schema(
                    &platform_value!({
                        "type":"object", "additionalProperties":false,
                        "properties":{"p":{"type":"string", "position":0, "$comment":comment}}
                    }),
                    version,
                )
                .unwrap(),
            );
            StateTransition::DataContractCreate(DataContractCreateTransition::V0(
                DataContractCreateTransitionV0 {
                    data_contract,
                    identity_nonce: 1,
                    user_fee_increase: 0,
                    signature_public_key_id: 0,
                    signature: BinaryData::new(vec![0; 65]),
                },
            ))
        };
        let overhead = create(100_000).serialize_to_bytes().unwrap().len() - 100_000;
        let create = create(100_000 - overhead);
        let size = checked_broadcast_request(&create, version)
            .unwrap()
            .state_transition
            .len();
        assert_eq!(size, 100_000);
        let err =
            checked_broadcast_request(&create, PlatformVersion::get(15).unwrap()).unwrap_err();
        assert!(is_size_exceeded(&err, |actual| actual == size as u64));
    }

    #[test]
    fn should_refuse_a_large_batch_with_the_typed_size_error() {
        let batch = StateTransition::Batch(BatchTransition::V1(BatchTransitionV1 {
            signature: BinaryData::new(vec![0; 66_000]),
            ..Default::default()
        }));
        let err = checked_broadcast_request(&batch, PlatformVersion::latest()).unwrap_err();
        assert!(is_size_exceeded(&err, |actual| actual
            == batch.serialize_to_bytes().unwrap().len() as u64));
    }

    fn max_size() -> usize {
        PlatformVersion::latest()
            .system_limits
            .max_state_transition_size as usize
    }

    fn is_size_exceeded(error: &Error, actual_size_bytes: impl Fn(u64) -> bool) -> bool {
        matches!(
            error,
            Error::Protocol(ProtocolError::ConsensusError(e)) if matches!(
                e.as_ref(),
                ConsensusError::BasicError(BasicError::StateTransitionMaxSizeExceededError(e))
                    if actual_size_bytes(e.actual_size_bytes())
            )
        )
    }

    /// An identity top-up of exactly `size_bytes` serialized bytes, padded
    /// through its signature.
    fn top_up_of_size(size_bytes: usize) -> StateTransition {
        let mut v0 = IdentityTopUpTransitionV0::default();
        let base = StateTransition::IdentityTopUp(IdentityTopUpTransition::V0(v0.clone()))
            .serialize_to_bytes()
            .expect("serializes")
            .len();
        // The signature's varint length prefix grows from 1 to 3 bytes once
        // the signature is 251 bytes or longer, and to 5 bytes from 65,536.
        let padding = size_bytes - base;
        let signature_len = if padding - 2 <= usize::from(u16::MAX) {
            padding - 2
        } else {
            padding - 4
        };
        v0.signature = BinaryData::new(vec![0u8; signature_len]);
        let transition = StateTransition::IdentityTopUp(IdentityTopUpTransition::V0(v0));
        assert_eq!(
            transition.serialize_to_bytes().expect("serializes").len(),
            size_bytes
        );
        transition
    }

    #[test]
    fn should_build_the_request_for_a_transition_at_max_state_transition_size() {
        let request =
            checked_broadcast_request(&top_up_of_size(max_size()), PlatformVersion::latest())
                .expect("a transition at the limit is accepted");

        assert_eq!(request.state_transition.len(), max_size());
    }

    #[test]
    fn should_refuse_an_oversized_transition_with_the_typed_size_error() {
        let error =
            checked_broadcast_request(&top_up_of_size(max_size() + 1), PlatformVersion::latest())
                .expect_err("one byte over the limit is refused");

        assert!(
            is_size_exceeded(&error, |actual| actual == max_size() as u64 + 1),
            "unexpected error: {error:?}"
        );
    }

    /// A transition past `STATE_TRANSITION_MAX_ENCODED_BYTES` (an IS proof
    /// over a funding tx of ~500 inputs) still encodes, so it gets the same
    /// typed size error with its real length.
    #[test]
    fn should_refuse_a_transition_past_the_encoded_bytes_budget_with_the_typed_size_error() {
        let transition = StateTransition::IdentityTopUp(IdentityTopUpTransition::V0(
            IdentityTopUpTransitionV0 {
                signature: BinaryData::new(vec![0u8; STATE_TRANSITION_MAX_ENCODED_BYTES]),
                ..Default::default()
            },
        ));

        let error = checked_broadcast_request(&transition, PlatformVersion::latest())
            .expect_err("an oversized transition is refused");

        assert!(
            is_size_exceeded(&error, |actual| actual
                > STATE_TRANSITION_MAX_ENCODED_BYTES as u64),
            "unexpected error: {error:?}"
        );
    }
}
