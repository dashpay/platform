use crate::drive::masternode_payout_policies::codec::decode_policy;
use crate::drive::masternode_payout_policies::paths::{enrollment_query, policy_query};
use crate::drive::Drive;
use crate::error::{proof::ProofError, Error};
use crate::verify::RootHash;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use dpp::withdrawal::payout_policy::PayoutPolicy;
use grovedb::{Element, GroveDb, VerifyOptions};

impl Drive {
    pub(super) fn verify_masternode_payout_policy_v0(
        owner: &Identifier,
        proof: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, Option<PayoutPolicy>), Error> {
        let grove_version = &platform_version.drive.grove_version;
        let present = policy_query(owner);
        if let Ok((root, values)) =
            GroveDb::verify_query_with_absence_proof(proof, &present, grove_version)
        {
            if let [(_, _, Some(Element::Item(bytes, _)))] = values.as_slice() {
                let policy = decode_policy(bytes).map_err(ProofError::CorruptedProof)?;
                return Ok((root, Some(policy)));
            }
        }

        // Only proof that the owner tree is absent can establish non-enrollment.
        let absent = enrollment_query(owner);
        let (root, values) = GroveDb::verify_query_with_options(
            proof,
            &absent,
            VerifyOptions {
                absence_proofs_for_non_existing_searched_keys: true,
                verify_proof_succinctness: true,
                // An empty owner tree still proves enrollment, even if its policy is missing.
                include_empty_trees_in_result: true,
            },
            grove_version,
        )?;
        if let [(_, _, None)] = values.as_slice() {
            Ok((root, None))
        } else {
            Err(Error::Proof(ProofError::IncorrectProof(
                "payout proof must contain a policy or prove the enrollment absent".to_string(),
            )))
        }
    }
}
