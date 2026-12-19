use crate::drive::contract::DataContractFetchInfo;
use crate::drive::Drive;
use crate::error::Error;
use crate::prove::prove_state_transition::ProofCreationResult;
use crate::util::common::batch_proof::merged_batch;
use dpp::identifier::Identifier;
use dpp::prelude::DataContract;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use grovedb::TransactionArg;
use platform_version::version::PlatformVersion;
use std::sync::Arc;

/// A contract as the node's contract cache holds it, lent to the query builder without a copy.
struct FetchedContract(Arc<DataContractFetchInfo>);

impl AsRef<DataContract> for FetchedContract {
    fn as_ref(&self) -> &DataContract {
        &self.0.contract
    }
}

impl Drive {
    /// The kinds whose proof this version makes of a fixed set of keys: a credit transfer's
    /// two balances, a top-up's balance and revision, a credit withdrawal's balance, those of
    /// a batch of one item (the keys the item names, which follow from the item and its
    /// contract whatever the state holds, and the balance of the batch's owner), and those of
    /// the kinds a client reads the state before as cells.
    ///
    /// Its only caller asks this together with the reader of the state before a block, which
    /// reads no kind before protocol version 16, so a node at an earlier version proves none.
    /// For the kinds read as cells the two answers are one: the reader lists the keys of the
    /// very query this prover proves, so a kind it reads is a kind with keys that can be
    /// listed.
    pub(super) fn state_transition_proof_has_fixed_keys_v0(
        state_transition: &StateTransition,
    ) -> bool {
        matches!(
            state_transition,
            StateTransition::IdentityCreditTransfer(_)
                | StateTransition::IdentityTopUp(_)
                | StateTransition::IdentityCreditWithdrawal(_)
        ) || matches!(state_transition, StateTransition::Batch(batch) if batch.transitions_len() == 1)
            || Self::state_transition_prior_state_is_read_as_cells_v0(state_transition)
    }

    pub(super) fn prove_state_transition_v0(
        &self,
        state_transition: &StateTransition,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ProofCreationResult<Vec<u8>>, Error> {
        self.prove_state_transition_internal(state_transition, transaction, false, platform_version)
    }

    /// The proof of a state transition's execution, shared by every version of
    /// `prove_state_transition`. With `carries_owner_balance` (from version 1) the
    /// proof of an owned, fee-paying transition also carries the owner's credit
    /// balance.
    pub(in crate::prove::prove_state_transition) fn prove_state_transition_internal(
        &self,
        state_transition: &StateTransition,
        transaction: TransactionArg,
        carries_owner_balance: bool,
        platform_version: &PlatformVersion,
    ) -> Result<ProofCreationResult<Vec<u8>>, Error> {
        // A multi-item batch is proved as the final state of every key its items name.
        // Protocol versions through 15 have no merged prover slot.
        if let StateTransition::Batch(batch) = state_transition {
            if let Some(batch) = merged_batch(batch, platform_version)? {
                return self.prove_batch_state_transition_v0(batch, transaction, platform_version);
            }
        }

        // The query is built where the readers of the proof build it too
        let path_query = match Drive::state_transition_execution_path_query(
            state_transition,
            &|id: &Identifier| {
                Ok(self
                    .get_contract_with_fetch_info(id.to_buffer(), false, None, platform_version)?
                    .map(FetchedContract))
            },
            carries_owner_balance,
            platform_version,
        )? {
            Ok(path_query) => path_query,
            Err(error) => return Ok(ProofCreationResult::new_with_error(error)),
        };

        let proof = self.grove_get_proved_path_query(
            &path_query,
            transaction,
            &mut vec![],
            &platform_version.drive,
        )?;

        Ok(ProofCreationResult::new_with_data(proof))
    }
}
