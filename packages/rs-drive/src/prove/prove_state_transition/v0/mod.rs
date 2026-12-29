use crate::drive::contract::DataContractFetchInfo;
use crate::drive::Drive;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::prove::prove_state_transition::ProofCreationResult;
use crate::util::common::batch_proof::merged_batch;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::document::serialization_traits::DocumentPlatformConversionMethodsV0;
use dpp::document::Document;
use dpp::identifier::Identifier;
use dpp::prelude::DataContract;
use dpp::state_transition::contract_user_moderation_transition::accessors::ContractUserModerationTransitionAccessorsV0;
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
    /// The kinds whose proof this version makes of a fixed set of keys: the ones a client
    /// reads the state before, since reading it means listing the keys of the very query this
    /// prover proves. A credit transfer's two balances, a top-up's balance and revision, a
    /// credit withdrawal's balance, the keys the items of a batch name with the balance of its
    /// owner, and the keys of the kinds read as entries.
    ///
    /// The answer is the reader's own, so the two cannot drift apart, but for a batch of
    /// several items. The reader reads one, and this prover does not prove it: the merged
    /// prover does, where a version has one
    /// ([`Self::state_transition_proof_has_fixed_keys`] says where).
    ///
    /// Its only caller asks this together with the reader of the state before a block, which
    /// reads no kind before protocol version 16, so a node at an earlier version proves none.
    pub(super) fn state_transition_proof_has_fixed_keys_v0(
        state_transition: &StateTransition,
    ) -> bool {
        // Generations 0 and 1, which protocol versions through 15 select, ask this too. The
        // answer is the one it was for every state transition: the reader used to refuse a
        // batch of several items itself, and that batch is refused here in its place
        Self::state_transition_prior_state_is_readable_v0(state_transition)
            && !Self::state_transition_may_have_merged_proof(state_transition)
    }

    pub(super) fn prove_state_transition_v0(
        &self,
        state_transition: &StateTransition,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ProofCreationResult<Vec<u8>>, Error> {
        // The last `false`: a claim of an owner fee pot is proved as it always was here, as
        // the pot, its last claim and the recipients' balances. Only version 2 proves the
        // one set of keys that covers fee shares.
        self.prove_state_transition_internal(
            state_transition,
            transaction,
            false,
            false,
            false,
            platform_version,
        )
    }

    /// The proof of a state transition's execution, shared by every version of
    /// `prove_state_transition`. With `carries_owner_balance` (from version 1) the
    /// proof of an owned, fee-paying transition also carries the owner's credit
    /// balance. With `names_identity_keys` (from version 2) the proof of a transition that
    /// creates, updates or tops up an identity names the keys the transition names, in place
    /// of every key the identity holds. With `owner_pot_claim_covers_fee_shares` (from version
    /// 2 too) the proof of a claim of a contract's owner fee pot is of one set of keys,
    /// whatever the contract declares (`Drive::contract_owner_pot_claim_queries`).
    pub(in crate::prove::prove_state_transition) fn prove_state_transition_internal(
        &self,
        state_transition: &StateTransition,
        transaction: TransactionArg,
        carries_owner_balance: bool,
        names_identity_keys: bool,
        owner_pot_claim_covers_fee_shares: bool,
        platform_version: &PlatformVersion,
    ) -> Result<ProofCreationResult<Vec<u8>>, Error> {
        // A multi-item batch is proved as the final state of every key its items name.
        // Protocol versions through 15 have no merged prover slot.
        if let StateTransition::Batch(batch) = state_transition {
            if let Some(batch) = merged_batch(batch, platform_version)? {
                return self.prove_batch_state_transition_v0(batch, transaction, platform_version);
            }
        }

        // A restore is proved when its contract is known and its document decodes under the
        // contract's type, as before the query moved: the query itself needs only the id in
        // the document's header
        if let StateTransition::ContractUserModeration(moderation) = state_transition {
            if let Some((document_type_name, document_bytes)) =
                moderation.action().restored_document()
            {
                let contract_id = moderation.data_contract_id();
                let Some(contract) = self.get_contract_with_fetch_info(
                    contract_id.to_buffer(),
                    false,
                    None,
                    platform_version,
                )?
                else {
                    return Err(Error::Proof(ProofError::UnknownContract(format!(
                        "unknown contract with id {} in contract moderation proving",
                        contract_id
                    ))));
                };
                let document_type = contract
                    .contract
                    .document_type_for_name(document_type_name)?;
                Document::from_bytes(document_bytes, document_type, platform_version)?;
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
            names_identity_keys,
            owner_pot_claim_covers_fee_shares,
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
