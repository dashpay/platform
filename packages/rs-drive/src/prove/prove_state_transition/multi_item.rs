use super::ProofCreationResult;
use crate::drive::Drive;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::util::common::batch_proof::{check_wire_bounds, merged_query};
use dpp::state_transition::batch_transition::BatchTransitionV1;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;
use std::sync::Arc;

impl Drive {
    pub(super) fn prove_multi_item_batch_state_transition_v0(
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
