use super::ProofCreationResult;
use crate::drive::Drive;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::util::common::batch_proof::{check_wire_bounds, merged_batch, merged_query};
use dpp::state_transition::batch_transition::BatchTransitionV1;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;
use std::sync::Arc;

impl Drive {
    /// Whether the merged prover of `platform_version` is the one that proves
    /// `state_transition`: a batch of several items in the wire form that carries them, at
    /// a version whose tables select that prover and take that many items in a batch.
    ///
    /// A batch it takes is proved of at most `max_batch_proof_keys` keys, which
    /// `check_wire_bounds` counts before a contract is looked up or the state read, or it is
    /// refused: either way the work is bounded whatever the state holds.
    pub(super) fn state_transition_is_proved_merged(
        state_transition: &StateTransition,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        match state_transition {
            StateTransition::Batch(batch) => Ok(merged_batch(batch, platform_version)?.is_some()),
            _ => Ok(false),
        }
    }

    pub(super) fn prove_batch_state_transition_v0(
        &self,
        batch: &BatchTransitionV1,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ProofCreationResult<Vec<u8>>, Error> {
        if let Err(error) = check_wire_bounds(batch, 0, platform_version) {
            return Ok(ProofCreationResult::new_with_error(error));
        }
        let plan = match merged_query(
            batch,
            &|id| {
                Ok(self
                    .get_contract_with_fetch_info(
                        id.to_buffer(),
                        false,
                        transaction,
                        platform_version,
                    )?
                    .map(|info| Arc::new(info.contract.clone())))
            },
            platform_version,
        ) {
            Err(Error::Proof(error)) => return Ok(ProofCreationResult::new_with_error(error)),
            result => result?,
        };
        // The encoded length is only known after proving. Never truncate a proof.
        let proof = self.grove_get_proved_path_query(
            &plan.query,
            transaction,
            &mut vec![],
            &platform_version.drive,
        )?;
        if proof.len() > platform_version.system_limits.max_batch_proof_bytes as usize {
            return Ok(ProofCreationResult::new_with_error(
                ProofError::InvalidTransition("merged batch proof exceeds the byte limit".into()),
            ));
        }
        Ok(ProofCreationResult::new_with_data(proof))
    }
}
