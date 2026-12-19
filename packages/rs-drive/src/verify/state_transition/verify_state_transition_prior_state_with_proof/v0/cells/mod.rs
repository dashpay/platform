//! The state before a state transition whose proof names a set of keys that can be listed, read
//! as one cell per key.
use crate::drive::address_funds::queries::CLEAR_ADDRESS_POOL_U8;
use crate::drive::balances::balance_path_vec;
use crate::drive::identity::IdentityRootStructure;
use crate::drive::shielded::paths::{
    shielded_credit_pool_nullifiers_path_vec, token_shielded_pool_nullifiers_path_vec,
    token_shielded_pool_path_vec,
};
use crate::drive::tokens::paths::token_balances_path_vec;
use crate::drive::{Drive, RootTree};
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::query::ContractLookupFn;
use crate::util::common::batch_proof::Terminal;
use crate::verify::grovedb_proof_envelope::require_supported_grovedb_proof_envelope;
use crate::verify::state_transition::verify_state_transition_was_executed_with_proof::v2::{
    amount, check_revealed_keys, incorrect,
};
use crate::verify::RootHash;
use dpp::address_funds::PlatformAddress;
use dpp::data_contract::config::v0::DataContractConfigGettersV0;
use dpp::prelude::Identifier;
use dpp::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use dpp::state_transition::data_contract_update_transition::accessors::DataContractUpdateTransitionAccessorsV0;
use dpp::state_transition::proof_result::{
    CellState, StateCell, StateKey, StateTransitionProofOutcome, StateTransitionProofResult,
    StateValue,
};
use dpp::state_transition::token_purchase_from_shielded_pool_transition::accessors::TokenPurchaseFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::accessors::TokenShieldedTransferWithShieldedFeeTransitionAccessorsV0;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::accessors::TokenUnshieldWithShieldedFeeTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use grovedb::{Element, Error as GroveError, GroveDb, PathQuery};
use grovedb_query::error::Error as QueryError;
use std::collections::{BTreeMap, BTreeSet};

#[cfg(all(test, feature = "full"))]
mod tests;

impl Drive {
    /// The kinds read as cells: the ones whose proof names keys that follow from the
    /// transition, and for some from a contract it names, whatever the state holds.
    ///
    /// The kinds left out prove a range. Creating an identity, by any of its three ways, and
    /// an identity update or a top-up from the shielded pool prove every key of the identity,
    /// which cannot be listed and has no bound. A contract that keeps history is proved as a
    /// range of its revisions.
    ///
    /// The answer is of the kind, not of the transition at hand, where a contract the
    /// transition only names decides its keys: should those turn out not to be listable, the
    /// reader answers `None`.
    ///
    /// The prover asks this too, to say which kinds it proves of a fixed set of keys.
    pub(crate) fn state_transition_prior_state_is_read_as_cells_v0(
        state_transition: &StateTransition,
    ) -> bool {
        match state_transition {
            StateTransition::DataContractCreate(create) => {
                !create.data_contract().config().keeps_history()
            }
            StateTransition::DataContractUpdate(update) => {
                !update.data_contract().config().keeps_history()
            }
            StateTransition::ContractUserModeration(_)
            | StateTransition::ContractFeeClaim(_)
            | StateTransition::IdentityKeyLimitsUpdate(_)
            | StateTransition::IdentityCreditTransferToAddresses(_)
            | StateTransition::IdentityTopUpFromAddresses(_)
            | StateTransition::AddressFundsTransfer(_)
            | StateTransition::AddressFundingFromAssetLock(_)
            | StateTransition::AddressCreditWithdrawal(_)
            | StateTransition::MasternodeVote(_)
            | StateTransition::Shield(_)
            | StateTransition::ShieldFromIdentity(_)
            | StateTransition::ShieldFromAssetLock(_)
            | StateTransition::ShieldedTransfer(_)
            | StateTransition::Unshield(_)
            | StateTransition::ShieldedWithdrawal(_)
            | StateTransition::PrivateDocumentCreateFromShieldedPool(_)
            | StateTransition::TokenShieldedTransferWithShieldedFee(_)
            | StateTransition::TokenUnshieldWithShieldedFee(_)
            | StateTransition::TokenPurchaseFromShieldedPool(_) => true,
            _ => false,
        }
    }

    /// Reads the state of every key the proof of `state_transition` names, from a proof made
    /// before the transition executed.
    ///
    /// The keys are the ones `prove_state_transition` proves for the transition at the
    /// producer's version: the query is rebuilt here by the builder the prover uses, and its
    /// keys are listed. Each is read as a value or as absent, and the proof may hold no other
    /// key. Nothing is compared with what the transition writes.
    ///
    /// `None` when the keys cannot be listed, or are more than a query can name, or when the
    /// prover refuses the transition: nothing of the proof is read then.
    pub(super) fn verify_cells_prior_state_with_proof_v0(
        state_transition: &StateTransition,
        proof: &[u8],
        known_contracts_provider_fn: &ContractLookupFn,
        query_platform_version: &PlatformVersion,
        platform_version: &PlatformVersion,
    ) -> Result<Option<(RootHash, StateTransitionProofOutcome)>, Error> {
        let max_proof_bytes = query_platform_version.system_limits.max_batch_proof_bytes as usize;
        if proof.len() > max_proof_bytes {
            return Err(Error::Proof(ProofError::IncorrectProof(format!(
                "the proof of the state before a state transition is {} bytes, more than the \
                 {} a proof of listed keys may be",
                proof.len(),
                max_proof_bytes
            ))));
        }
        let carries_owner_balance = Self::proof_carries_owner_balance(query_platform_version)?;
        let Some((mut query, mut keys)) = Self::listed_keys_query(
            state_transition,
            known_contracts_provider_fn,
            carries_owner_balance,
            query_platform_version,
        )?
        else {
            return Ok(None);
        };
        require_supported_grovedb_proof_envelope(proof, "prior state proof")?;

        // GroveDB needs a finite limit for absence, but hitting a limit could make a prefix
        // look complete. The extra slot must never be consumed.
        query.query.limit =
            Some(u16::try_from(keys.len() + 1).map_err(|_| incorrect("too many keys"))?);
        let (root_hash, entries) = GroveDb::verify_query_with_absence_proof(
            proof,
            &query,
            &platform_version.drive.grove_version,
        )?;
        check_revealed_keys(proof, &keys, query_platform_version)?;
        let mut facts = BTreeMap::new();
        for (path, key, value) in entries {
            let terminal = (path, key);
            if !keys.remove(&terminal) {
                return Err(incorrect("unexpected or duplicate key"));
            }
            facts.insert(terminal, value);
        }
        if !keys.is_empty() {
            return Err(incorrect("missing keys"));
        }

        // The balance merged in beside the transition's own keys is its owner's, reported
        // as such and not among the cells, as for a batch
        let owner_balance =
            if carries_owner_balance && Self::proof_merges_owner_balance_after(state_transition) {
                let owner_id = state_transition
                    .owner_id()
                    .ok_or_else(|| incorrect("an owned transition names its owner"))?;
                facts
                    .remove(&(balance_path_vec(), owner_id.to_vec()))
                    .ok_or(ProofError::IncompleteProof("missing owner balance"))?
                    .as_ref()
                    .map(amount)
                    .transpose()?
            } else {
                None
            };

        let cells = facts
            .into_iter()
            .map(|(terminal, element)| {
                Self::state_cell(
                    state_transition,
                    terminal,
                    element.as_ref(),
                    platform_version,
                )
            })
            .collect::<Result<Vec<_>, Error>>()?;
        Ok(Some((
            root_hash,
            StateTransitionProofOutcome::affected_state(
                StateTransitionProofResult::VerifiedStateCells(cells),
            )
            .with_owner_balance(owner_balance),
        )))
    }

    /// The query the producer proves for `state_transition`, with the keys it names, or
    /// `None` when the prover refuses the transition or the keys cannot be listed.
    pub(super) fn listed_keys_query(
        state_transition: &StateTransition,
        known_contracts_provider_fn: &ContractLookupFn,
        carries_owner_balance: bool,
        query_platform_version: &PlatformVersion,
    ) -> Result<Option<(PathQuery, BTreeSet<Terminal>)>, Error> {
        let query = match Self::state_transition_execution_path_query(
            state_transition,
            known_contracts_provider_fn,
            carries_owner_balance,
            query_platform_version,
        ) {
            Ok(Ok(query)) => query,
            // A transition the prover refuses to prove: no node made a proof of it
            Ok(Err(_)) | Err(Error::Proof(ProofError::InvalidTransition(_))) => return Ok(None),
            // Anything else is the caller's to act on: a contract it does not know, or a
            // generation of the producer's that this build does not know
            Err(error) => return Err(error),
        };
        // The query's limit counts its keys and one more, so it can name at most this many
        let bound = usize::from(u16::MAX) - 1;
        let terminals =
            match query.terminal_keys(bound + 1, &query_platform_version.drive.grove_version) {
                Ok(terminals) => terminals,
                // Keys that cannot be listed, or more of them than a query can name: the
                // state before them is not read
                Err(GroveError::QueryError(
                    QueryError::NotSupported(_) | QueryError::RequestAmountExceeded(_),
                )) => return Ok(None),
                Err(error) => return Err(error.into()),
            };
        if terminals.is_empty() || terminals.len() > bound {
            return Ok(None);
        }
        let keys: BTreeSet<Terminal> = terminals.into_iter().collect();
        Ok(Some((query, keys)))
    }

    /// The cell of one proved key. A key whose meaning follows from where it is stored is
    /// named and its value decoded; any other is given as its path and key, with the bytes of
    /// the item it holds.
    fn state_cell(
        state_transition: &StateTransition,
        (path, key): Terminal,
        element: Option<&Element>,
        platform_version: &PlatformVersion,
    ) -> Result<StateCell, Error> {
        let state_key = Self::state_key(state_transition, path, key)?;
        let state = match element {
            None => CellState::Absent,
            Some(element) => match (&state_key, element) {
                (StateKey::IdentityCreditBalance { .. }, element) => {
                    CellState::Value(StateValue::Credits(amount(element)?))
                }
                (StateKey::TokenBalance { .. } | StateKey::TokenPoolState { .. }, element) => {
                    CellState::Value(StateValue::TokenAmount(amount(element)?))
                }
                (StateKey::IdentityRevision { .. }, Element::Item(bytes, _)) => {
                    CellState::Value(StateValue::Revision(u64::from_be_bytes(
                        bytes
                            .as_slice()
                            .try_into()
                            .map_err(|_| incorrect("invalid identity revision"))?,
                    )))
                }
                (StateKey::AddressBalance { .. }, Element::ItemWithSumItem(nonce, balance, _)) => {
                    CellState::Value(StateValue::AddressFunds {
                        nonce: u32::from_be_bytes(
                            nonce
                                .as_slice()
                                .try_into()
                                .map_err(|_| incorrect("invalid address nonce"))?,
                        ),
                        balance: u64::try_from(*balance)
                            .map_err(|_| incorrect("negative address balance"))?,
                    })
                }
                (_, Element::Item(bytes, _)) => {
                    CellState::Value(StateValue::RawBytes(bytes.clone()))
                }
                // An element this reader has no value for is given whole, as GroveDB stores it
                (_, element) => CellState::Other(
                    element
                        .serialize(&platform_version.drive.grove_version)
                        .map_err(|e| Error::GroveDB(Box::new(e.into())))?,
                ),
            },
        };
        Ok(StateCell {
            key: state_key,
            state,
        })
    }

    /// The key a proved path and key stand for, by where they are stored.
    fn state_key(
        state_transition: &StateTransition,
        path: Vec<Vec<u8>>,
        key: Vec<u8>,
    ) -> Result<StateKey, Error> {
        if path == balance_path_vec() {
            return Ok(StateKey::IdentityCreditBalance {
                identity_id: Identifier::from_bytes(&key)?,
            });
        }
        if path == shielded_credit_pool_nullifiers_path_vec() {
            if let Ok(nullifier) = <[u8; 32]>::try_from(key.as_slice()) {
                return Ok(StateKey::CreditPoolNullifier { nullifier });
            }
        }
        if let [root, second] = path.as_slice() {
            if root.as_slice() == [RootTree::Identities as u8]
                && key == [IdentityRootStructure::IdentityTreeRevision as u8]
            {
                return Ok(StateKey::IdentityRevision {
                    identity_id: Identifier::from_bytes(second)?,
                });
            }
            if root.as_slice() == [RootTree::AddressBalances as u8]
                && second.as_slice() == [CLEAR_ADDRESS_POOL_U8]
            {
                if let Ok(address) = PlatformAddress::from_bytes(&key) {
                    return Ok(StateKey::AddressBalance { address });
                }
            }
        }
        // A token's keys are stored under its id, which the transition names
        let token_id = match state_transition {
            StateTransition::TokenShieldedTransferWithShieldedFee(st) => Some(st.token_id()),
            StateTransition::TokenUnshieldWithShieldedFee(st) => Some(st.token_id()),
            StateTransition::TokenPurchaseFromShieldedPool(st) => Some(st.token_id()),
            _ => None,
        };
        if let Some(token_id) = token_id {
            let id = token_id.to_buffer();
            if path == token_balances_path_vec(id) {
                return Ok(StateKey::TokenBalance {
                    token_id,
                    identity_id: Identifier::from_bytes(&key)?,
                });
            }
            if path == token_shielded_pool_path_vec(id) {
                return Ok(StateKey::TokenPoolState { token_id });
            }
            if path == token_shielded_pool_nullifiers_path_vec(id) {
                if let Ok(nullifier) = <[u8; 32]>::try_from(key.as_slice()) {
                    return Ok(StateKey::TokenPoolNullifier {
                        token_id,
                        nullifier,
                    });
                }
            }
        }
        Ok(StateKey::Other { path, key })
    }
}
