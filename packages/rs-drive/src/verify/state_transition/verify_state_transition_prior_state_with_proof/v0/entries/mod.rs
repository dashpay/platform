//! The state before a state transition whose proof names a set of keys that can be listed, read
//! as one entry per key.
use crate::drive::address_funds::queries::CLEAR_ADDRESS_POOL_U8;
use crate::drive::balances::balance_path_vec;
use crate::drive::contract::fee_pots::types::decode_fee_share_holding;
use crate::drive::contract::paths::contract_fee_share_holdings_path_vec;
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
    amount, incorrect, read_listed_keys,
};
use crate::verify::RootHash;
use dpp::address_funds::PlatformAddress;
use dpp::prelude::Identifier;
use dpp::state_transition::contract_fee_claim_transition::accessors::ContractFeeClaimTransitionAccessorsV0;
use dpp::state_transition::proof_result::{
    EntryState, StateEntry, StateKey, StateTransitionProofOutcome, StateTransitionProofResult,
    StateValue,
};
use dpp::state_transition::token_purchase_from_shielded_pool_transition::accessors::TokenPurchaseFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::accessors::TokenShieldedTransferWithShieldedFeeTransitionAccessorsV0;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::accessors::TokenUnshieldWithShieldedFeeTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use grovedb::{Element, Error as GroveError, PathQuery};
use grovedb_query::error::Error as QueryError;

#[cfg(all(test, feature = "full"))]
mod tests;

impl Drive {
    /// The kinds read as entries: the ones whose proof names keys that follow from the
    /// transition, and for some from a contract it names, whatever the state holds. A
    /// contract that keeps history is among them: its proof names the key `[0]` of its history
    /// subtree, which holds the latest contract, not the revisions.
    ///
    /// The kinds that create, update or top up an identity
    /// ([`Self::state_transition_proves_identity_keys`]) are among them for a producer that
    /// names the keys it proves (generation 2 of `prove_state_transition`). An older producer
    /// proves every key the identity holds, a range that cannot be listed, and the reader
    /// answers `None` for its proof.
    ///
    /// The answer is of the kind, not of the transition at hand, where a contract the
    /// transition only names decides its keys: should those turn out not to be listable, the
    /// reader answers `None`.
    ///
    /// The prover asks this too, to say which kinds it proves of a fixed set of keys.
    pub(crate) fn state_transition_prior_state_is_read_as_entries_v0(
        state_transition: &StateTransition,
    ) -> bool {
        matches!(
            state_transition,
            StateTransition::DataContractCreate(_)
                | StateTransition::DataContractUpdate(_)
                | StateTransition::ContractUserModeration(_)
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
                | StateTransition::TokenPurchaseFromShieldedPool(_)
        ) || Self::state_transition_proves_identity_keys(state_transition)
    }

    /// The kinds whose proof is of an identity's keys: creating an identity, by any of its
    /// three ways, an identity update and a top-up from the shielded pool. Generations 0 and
    /// 1 of `prove_state_transition` prove every key the identity holds for them, generation
    /// 2 the keys the transition names.
    pub(crate) fn state_transition_proves_identity_keys(
        state_transition: &StateTransition,
    ) -> bool {
        matches!(
            state_transition,
            StateTransition::IdentityCreate(_)
                | StateTransition::IdentityCreateFromAddresses(_)
                | StateTransition::IdentityCreateFromShieldedPool(_)
                | StateTransition::IdentityUpdate(_)
                | StateTransition::IdentityTopUpFromShieldedPool(_)
        )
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
    pub(super) fn verify_entries_prior_state_with_proof_v0(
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
        let Some((mut query, terminals)) = Self::listed_keys_query(
            state_transition,
            known_contracts_provider_fn,
            carries_owner_balance,
            Self::proof_names_identity_keys(query_platform_version)?,
            query_platform_version,
        )?
        else {
            return Ok(None);
        };
        require_supported_grovedb_proof_envelope(proof, "prior state proof")?;

        let (root_hash, mut facts) = read_listed_keys(
            proof,
            &mut query,
            terminals.iter().cloned().collect(),
            query_platform_version,
            platform_version,
        )?;

        // The balance merged in beside the transition's own keys is its owner's, reported
        // as such and not among the entries, as for a batch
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

        // In the order the query lists the keys, each once
        let mut entries = Vec::with_capacity(facts.len());
        for terminal in terminals {
            let Some(element) = facts.remove(&terminal) else {
                continue;
            };
            entries.push(Self::state_entry(
                state_transition,
                terminal,
                element.as_ref(),
                platform_version,
            )?);
        }
        Ok(Some((
            root_hash,
            StateTransitionProofOutcome::affected_state(
                StateTransitionProofResult::VerifiedStateEntries(entries),
            )
            .with_owner_balance(owner_balance),
        )))
    }

    /// The query the producer proves for `state_transition`, with the keys it names, or
    /// `None` when the prover refuses the transition or the keys cannot be listed. The keys
    /// are in the order the query lists them.
    pub(super) fn listed_keys_query(
        state_transition: &StateTransition,
        known_contracts_provider_fn: &ContractLookupFn,
        carries_owner_balance: bool,
        names_identity_keys: bool,
        query_platform_version: &PlatformVersion,
    ) -> Result<Option<(PathQuery, Vec<Terminal>)>, Error> {
        let query = match Self::state_transition_execution_path_query(
            state_transition,
            known_contracts_provider_fn,
            carries_owner_balance,
            names_identity_keys,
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
        Ok(Some((query, terminals)))
    }

    /// The entry of one proved key. A key whose meaning follows from where it is stored is
    /// named and its value decoded, and a value of another shape than that key holds is
    /// refused. Any other key is given as its path and key, with the bytes of the item it
    /// holds.
    fn state_entry(
        state_transition: &StateTransition,
        (path, key): Terminal,
        element: Option<&Element>,
        platform_version: &PlatformVersion,
    ) -> Result<StateEntry, Error> {
        let state_key = Self::state_key(state_transition, path, key)?;
        let state = match element {
            None => EntryState::Absent,
            Some(element) => match (&state_key, element) {
                (StateKey::IdentityCreditBalance { .. }, element) => {
                    EntryState::Value(StateValue::Credits(amount(element)?))
                }
                (StateKey::TokenBalance { .. } | StateKey::TokenPoolState { .. }, element) => {
                    EntryState::Value(StateValue::TokenAmount(amount(element)?))
                }
                (StateKey::IdentityRevision { .. }, Element::Item(bytes, _)) => {
                    EntryState::Value(StateValue::Revision(u64::from_be_bytes(
                        bytes
                            .as_slice()
                            .try_into()
                            .map_err(|_| incorrect("invalid identity revision"))?,
                    )))
                }
                (StateKey::IdentityRevision { .. }, _) => {
                    return Err(incorrect("expected an item for an identity revision"))
                }
                (StateKey::AddressBalance { .. }, Element::ItemWithSumItem(nonce, balance, _)) => {
                    EntryState::Value(StateValue::AddressFunds {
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
                (StateKey::AddressBalance { .. }, _) => {
                    return Err(incorrect("expected an item with a sum for address funds"))
                }
                // A spent nullifier is stored as an item
                (
                    StateKey::CreditPoolNullifier { .. } | StateKey::TokenPoolNullifier { .. },
                    Element::Item(bytes, _),
                ) => EntryState::Value(StateValue::RawBytes(bytes.clone())),
                (StateKey::CreditPoolNullifier { .. } | StateKey::TokenPoolNullifier { .. }, _) => {
                    return Err(incorrect("expected an item for a nullifier"))
                }
                (StateKey::FeeShareHolding { .. }, Element::Item(bytes, _)) => {
                    EntryState::Value(StateValue::FeeShareHolding(
                        decode_fee_share_holding(bytes)
                            .map_err(|_| incorrect("malformed fee share holding"))?,
                    ))
                }
                (StateKey::FeeShareHolding { .. }, _) => {
                    return Err(incorrect("expected an item for a fee share holding"))
                }
                (_, Element::Item(bytes, _)) => {
                    EntryState::Value(StateValue::RawBytes(bytes.clone()))
                }
                // An element this reader has no value for is given whole, as GroveDB stores it
                (_, element) => EntryState::Other(
                    element
                        .serialize(&platform_version.drive.grove_version)
                        .map_err(|e| Error::GroveDB(Box::new(e.into())))?,
                ),
            },
        };
        Ok(StateEntry {
            key: state_key,
            state,
        })
    }

    /// The key a proved path and key stand for, by where they are stored. A key stored where
    /// a named kind is kept, and that is not one of that kind, is refused.
    fn state_key(
        state_transition: &StateTransition,
        path: Vec<Vec<u8>>,
        key: Vec<u8>,
    ) -> Result<StateKey, Error> {
        let nullifier = |key: &[u8]| {
            <[u8; 32]>::try_from(key).map_err(|_| incorrect("invalid nullifier length"))
        };
        if path == balance_path_vec() {
            return Ok(StateKey::IdentityCreditBalance {
                identity_id: Identifier::from_bytes(&key)?,
            });
        }
        if path == shielded_credit_pool_nullifiers_path_vec() {
            return Ok(StateKey::CreditPoolNullifier {
                nullifier: nullifier(&key)?,
            });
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
                return Ok(StateKey::AddressBalance {
                    address: PlatformAddress::from_bytes(&key)
                        .map_err(|_| incorrect("invalid platform address"))?,
                });
            }
        }
        // A token's keys are stored under its id, which the transition names
        let token_id = match state_transition {
            StateTransition::TokenShieldedTransferWithShieldedFee(st) => Some(st.token_id()),
            StateTransition::TokenUnshieldWithShieldedFee(st) => Some(st.token_id()),
            StateTransition::TokenPurchaseFromShieldedPool(st) => Some(st.token_id()),
            _ => None,
        };
        // The holding a claim of a contract's owner fee pot names: the claimant's, of the
        // contract's fee shares. It is given as a holding, so that a client tells what the
        // claim's block paid from the holding before it and the one after it.
        if let StateTransition::ContractFeeClaim(claim) = state_transition {
            let contract_id = claim.data_contract_id();
            if path == contract_fee_share_holdings_path_vec(contract_id.as_slice()) {
                return Ok(StateKey::FeeShareHolding {
                    contract_id,
                    identity_id: Identifier::from_bytes(&key)?,
                });
            }
        }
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
                return Ok(StateKey::TokenPoolNullifier {
                    token_id,
                    nullifier: nullifier(&key)?,
                });
            }
        }
        Ok(StateKey::Other { path, key })
    }
}
