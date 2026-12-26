use crate::error::query::QueryError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::query::QueryValidationResult;
use dapi_grpc::drive::v0::{GetProofsRequest, GetProofsResponse};
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive::util::grove_operations::GroveDBToUse;

impl<C> Platform<C> {
    pub(super) fn query_proofs_v0(
        &self,
        GetProofsRequest {
            state_transition: state_transition_bytes,
        }: GetProofsRequest,
        platform_state: &PlatformState,
        platform_version: &PlatformVersion,
    ) -> Result<QueryValidationResult<GetProofsResponse>, Error> {
        // The shared decoder retains the legacy proof query's unversioned
        // decoding on every shipped version. Split witnesses may be pruned.
        let decoded = StateTransition::deserialize_committed_for_proof(
            &state_transition_bytes,
            platform_version,
        );
        let state_transition = match decoded {
            Ok(state_transition) => state_transition,
            Err(e) => {
                return Ok(QueryValidationResult::new_with_error(QueryError::Protocol(
                    e,
                )))
            }
        };

        let result = self
            .drive
            .prove_state_transition(&state_transition, None, platform_version)
            .inspect_err(|e| {
                tracing::warn!(
                    state_transition_type = %state_transition.state_transition_type(),
                    error = %e,
                    "Error while proving state transition: {}",
                    e
                )
            })?;

        if !result.is_valid() {
            return Ok(QueryValidationResult::new_with_errors(
                result.errors.into_iter().map(QueryError::Proof).collect(),
            ));
        }

        let proof = result.into_data()?;

        let (grovedb_used, proof) = self.response_proof(
            platform_state,
            proof,
            GroveDBToUse::Current,
            platform_version,
        )?;

        let response = GetProofsResponse {
            proof: Some(proof),
            metadata: Some(self.response_metadata(
                platform_state,
                grovedb_used,
                platform_version,
            )?),
        };

        Ok(QueryValidationResult::new_with_data(response))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test::helpers::setup::TestPlatformBuilder;
    use dpp::serialization::PlatformSerializable;
    use dpp::state_transition::identity_credit_transfer_transition::{
        v0::IdentityCreditTransferTransitionV0, IdentityCreditTransferTransition,
    };
    use dpp::state_transition::split_form::RawStateTransition;
    use dpp::version::mocks::{v7_test::TEST_PLATFORM_V7, v8_test::TEST_PLATFORM_V8};

    #[test]
    fn should_answer_get_proofs_for_legacy_and_witness_free_split_transactions() {
        let platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();
        let st: StateTransition =
            IdentityCreditTransferTransition::from(IdentityCreditTransferTransitionV0 {
                identity_id: [1; 32].into(),
                recipient_id: [2; 32].into(),
                amount: 1_000_000,
                nonce: 1,
                signature_public_key_id: 2,
                signature: vec![1; 65].into(),
                user_fee_increase: 0,
            })
            .into();
        let split = RawStateTransition::split(&st, None, &TEST_PLATFORM_V8).unwrap();
        let legacy = st.serialize_to_bytes().unwrap();
        let query = |bytes: &[u8], version: &PlatformVersion| {
            platform
                .query_proofs(
                    GetProofsRequest {
                        state_transition: bytes.to_vec(),
                    },
                    &platform.state.load(),
                    version,
                )
                .unwrap()
        };
        for version in [PlatformVersion::get(15).unwrap(), &TEST_PLATFORM_V7] {
            assert!(!query(&split.transaction, version).is_valid());
            assert!(query(&legacy, version).is_valid());
        }
        let expected = query(&legacy, &TEST_PLATFORM_V8)
            .into_data()
            .unwrap()
            .proof
            .unwrap();
        let result = query(&split.transaction, &TEST_PLATFORM_V8);
        assert!(result.is_valid(), "{:?}", result.errors);
        assert_eq!(result.into_data().unwrap().proof.unwrap(), expected);
    }
}
