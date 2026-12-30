//! The proof of a claim of a contract's owner fee pot, from a producer that proves it as one
//! set of keys whatever the contract declares (generation 2 of `prove_state_transition`).

use crate::drive::balances::balance_path_vec;
use crate::drive::contract::fee_pots::types::{
    decode_fee_share_holding, decode_fee_shares_paid_out, decode_last_claim,
    ContractFeeShareHolding,
};
use crate::drive::contract::paths::{
    contract_fee_pots_path_vec, contract_fee_share_holdings_path_vec, contract_fee_shares_path_vec,
    contract_last_fee_claim_key, contract_other_path_vec, CONTRACT_FEE_SHARES_PAID_OUT_KEY,
};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::verify::grovedb_proof_envelope::require_supported_grovedb_proof_envelope;
use crate::verify::RootHash;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::config::fee_shares::accessors::v0::ContractFeeSharesV0Getters;
use dpp::data_contract::config::fee_shares::accounting::fee_shares_index;
use dpp::data_contract::config::fee_shares::{
    ContractFeeShareClaimState, ContractFeeShares, FeeSharesPaidOut,
};
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::data_contract::document_type::action_fees::{ContractFeePot, ContractFeePotLastClaim};
use dpp::fee::Credits;
use dpp::prelude::{DataContract, Identifier};
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::proof_result::StateTransitionProofResult::{
    VerifiedContractFeeClaim, VerifiedContractFeeShareClaim,
};
use dpp::version::PlatformVersion;
use grovedb::Element;
use std::collections::BTreeMap;

/// What the proof of a claim of an owner pot holds: every key of
/// [`Drive::contract_owner_pot_claim_queries`], `None` where the proof shows there is none.
#[derive(Debug)]
struct OwnerPotClaimState {
    /// The claimant's credit balance
    claimant_balance: Option<Credits>,
    /// The credits in the owner pot
    pot_credits: Option<Credits>,
    /// The last payout of the whole pot
    last_claim: Option<ContractFeePotLastClaim>,
    /// What the holders of the contract's fee shares were paid out: there exactly when the
    /// state holds fee shares of the contract
    paid_out: Option<FeeSharesPaidOut>,
    /// The claimant's holding of the contract's fee shares
    holding: Option<ContractFeeShareHolding>,
}

fn corrupted(description: String) -> Error {
    Error::Proof(ProofError::CorruptedProof(description))
}

fn credits_of(element: &Element, what: &str) -> Result<Credits, Error> {
    let Element::SumItem(credits, _) = element else {
        return Err(corrupted(format!("{what} is not a sum item")));
    };
    Credits::try_from(*credits).map_err(|_| corrupted(format!("{what} holds a negative amount")))
}

fn decoded<T>(
    element: &Element,
    what: &str,
    decode: impl Fn(&[u8]) -> Result<T, String>,
) -> Result<T, Error> {
    let Element::Item(value, _) = element else {
        return Err(corrupted(format!("{what} is not an item")));
    };
    decode(value).map_err(|description| corrupted(format!("{what} is malformed: {description}")))
}

impl Drive {
    /// Verifies `proof` as exactly the keys of a claim of the owner pot of `contract_id` by
    /// `claimant_id`, and reads each as what it holds or as absent. The proof must be of every
    /// one of them and of nothing else.
    fn verify_owner_pot_claim_state(
        proof: &[u8],
        contract_id: Identifier,
        claimant_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, OwnerPotClaimState), Error> {
        // A quorum signature on the root does not make a V0 envelope's item values trustworthy
        require_supported_grovedb_proof_envelope(proof, "owner fee pot claim proof")?;

        let contract = contract_id.to_buffer();
        let claimant = claimant_id.to_buffer();
        let (root_hash, entries) = Self::verify_merged_query_strict(
            proof,
            Self::contract_owner_pot_claim_queries(contract, claimant),
            platform_version,
        )?;

        // Each key once, then each field takes the key it is read from: one that is missing is
        // an incomplete proof, and one that is left over is not a key of the claim.
        let mut answers = BTreeMap::new();
        for (path, key, element) in entries {
            if answers.insert((path, key), element).is_some() {
                return Err(corrupted(
                    "the proof of a claim of an owner fee pot holds one of the claim's keys \
                     twice"
                        .to_string(),
                ));
            }
        }
        let mut answer_for = |path: Vec<Vec<u8>>, key: &[u8]| {
            answers
                .remove(&(path, key.to_vec()))
                .ok_or(Error::Proof(ProofError::IncompleteProof(
                    "the proof of a claim of an owner fee pot does not answer for every one of \
                     the claim's keys",
                )))
        };

        let state = OwnerPotClaimState {
            claimant_balance: answer_for(balance_path_vec(), &claimant)?
                .map(|element| credits_of(&element, "an identity's balance"))
                .transpose()?,
            pot_credits: answer_for(contract_fee_pots_path_vec(ContractFeePot::Owner), &contract)?
                .map(|element| credits_of(&element, "a contract's owner fee pot"))
                .transpose()?,
            last_claim: answer_for(
                contract_other_path_vec(&contract),
                contract_last_fee_claim_key(ContractFeePot::Owner),
            )?
            .map(|element| decoded(&element, "an owner fee pot's last claim", decode_last_claim))
            .transpose()?,
            paid_out: answer_for(
                contract_fee_shares_path_vec(&contract),
                CONTRACT_FEE_SHARES_PAID_OUT_KEY,
            )?
            .map(|element| {
                decoded(
                    &element,
                    "what a contract's shareholders were paid out",
                    decode_fee_shares_paid_out,
                )
            })
            .transpose()?,
            holding: answer_for(contract_fee_share_holdings_path_vec(&contract), &claimant)?
                .map(|element| decoded(&element, "a fee share holding", decode_fee_share_holding))
                .transpose()?,
        };
        if !answers.is_empty() {
            return Err(corrupted(
                "the proof of a claim of an owner fee pot holds an entry that is not one of the \
                 claim's keys"
                    .to_string(),
            ));
        }
        Ok((root_hash, state))
    }

    /// Whether the state `proof`, the proof of a claim of the owner pot of `contract_id` by
    /// `claimant_id`, is of holds fee shares of the contract: what the shareholders were paid
    /// out is there, which the fee shares tree is created with and never loses.
    ///
    /// A client asks this of a proof before it reads it with a contract that declares no fee
    /// shares. When the state holds them, that contract is from before the declaration and
    /// cannot say what the claim paid: the client fetches the contract again and reads the
    /// same proof with it. The keys of the proof follow from the claim alone, so this needs
    /// no contract.
    ///
    /// # Parameters
    ///
    /// * `proof`: The proof of the claim.
    /// * `contract_id`: The contract whose owner pot is claimed.
    /// * `claimant_id`: The identity that signed the claim.
    /// * `query_platform_version`: The version of the node that made the proof.
    /// * `platform_version`: The caller's version, which selects the generation.
    ///
    /// # Returns
    ///
    /// * `Ok(None)` when the producer proves the claim of an owner pot as the pot and the
    ///   balances of its recipients, as every producer before protocol version 16 does: such a
    ///   state holds no fee shares, and its proof is not of these keys.
    /// * `Ok(Some((RootHash, bool)))` with the root hash of the proof and whether its state
    ///   holds fee shares. The root hash is not checked against a signature here: the answer
    ///   says which contract to read the proof with, and the reading authenticates it.
    /// * `Err(Error)` when the version is unknown or not active, or the proof is not one of
    ///   exactly the keys of this claim.
    pub fn verify_owner_pot_claim_shows_fee_shares(
        proof: &[u8],
        contract_id: Identifier,
        claimant_id: Identifier,
        query_platform_version: &PlatformVersion,
        platform_version: &PlatformVersion,
    ) -> Result<Option<(RootHash, bool)>, Error> {
        match platform_version
            .drive
            .methods
            .verify
            .state_transition
            .verify_owner_pot_claim_shows_fee_shares
        {
            Some(0) => {
                if !Self::proof_of_owner_pot_claim_covers_fee_shares(query_platform_version)? {
                    return Ok(None);
                }
                let (root_hash, state) = Self::verify_owner_pot_claim_state(
                    proof,
                    contract_id,
                    claimant_id,
                    platform_version,
                )?;
                Ok(Some((root_hash, state.paid_out.is_some())))
            }
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "verify_owner_pot_claim_shows_fee_shares".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "verify_owner_pot_claim_shows_fee_shares".to_string(),
                known_versions: vec![0],
            })),
        }
    }

    /// Verifies the proof of a claim of the owner pot of `contract` by `claimant_id`, from a
    /// producer that proves the keys of [`Drive::contract_owner_pot_claim_queries`], and reads
    /// it as the affected state.
    ///
    /// The keys are the same whatever `contract` declares, so the proof verifies with any
    /// revision of the contract. What it is read as follows from the contract and from the
    /// state the proof is of:
    ///
    /// * `contract` declares fee shares and the state holds them (what was paid out is there,
    ///   which the fee shares tree is created with): the claim of a holding,
    ///   `VerifiedContractFeeShareClaim`, with what the holding is owed in that state by dpp's
    ///   accounting. Nothing is required of that amount: a claim leaves it at 0, and a fee
    ///   that reaches the pot later in the same block, or in a later one, raises it again, so
    ///   it tells an executed claim from one that did not execute in neither direction.
    /// * Otherwise, the payout of the whole pot, `VerifiedContractFeeClaim`, as a producer
    ///   before fee shares proves it, and refused as there when the pot has no last claim. That
    ///   is a contract that declares none, and also a state from before the contract declared
    ///   them, where every claim was of the whole pot, and a caller whose contract is from
    ///   before the declaration, which cannot say how many shares there are: the claim an
    ///   owner made in the block whose update added the fee shares is read so.
    pub(super) fn verify_owner_pot_claim_v0(
        proof: &[u8],
        contract: &DataContract,
        claimant_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, StateTransitionProofResult), Error> {
        let contract_id = contract.id();
        let pot = ContractFeePot::Owner;
        let (root_hash, state) =
            Self::verify_owner_pot_claim_state(proof, contract_id, claimant_id, platform_version)?;
        // Every identity that can sign a claim has a balance.
        let balance = state
            .claimant_balance
            .ok_or(Error::Proof(ProofError::IncorrectProof(format!(
                "proof did not contain the balance of {}, the claimant of the {} fee pot of contract {}",
                claimant_id, pot, contract_id
            ))))?;
        // A pot nothing was ever paid into does not exist yet.
        let pot_credits = state.pot_credits.unwrap_or_default();

        if let (Some(fee_shares), Some(paid_out)) = (contract.config().fee_shares(), state.paid_out)
        {
            let owed =
                Self::owed_to_holding(fee_shares, pot_credits, paid_out, state.holding.as_ref())
                    .map_err(|description| {
                        corrupted(format!(
                            "the fee shares of contract {} cannot be accounted for identity {}: {}",
                            contract_id, claimant_id, description
                        ))
                    })?;
            return Ok((
                root_hash,
                VerifiedContractFeeShareClaim(ContractFeeShareClaimState {
                    contract_id,
                    claimant_id,
                    balance,
                    holding: state.holding,
                    pot_credits,
                    paid_out,
                    owed,
                    last_claim: state.last_claim,
                }),
            ));
        }

        // A pot that was never claimed has no last claim: the claim did not execute. A later
        // claim leaves its own and verifies just the same, so this only authenticates the
        // affected state. The last claim names its claimant and its block time, which tell
        // the caller whether it is this claim.
        let last_claim = state.last_claim.ok_or_else(|| {
            Error::Proof(ProofError::IncorrectProof(
                if state.paid_out.is_some() {
                    format!(
                        "proof of state transition execution shows fee shares of contract {} that the contract known to the verifier does not declare, and no payout of the whole {} fee pot: the verifier's contract is from before the fee shares",
                        contract_id, pot
                    )
                } else {
                    format!(
                        "proof of state transition execution does not show a claim of the {} fee pot of contract {}",
                        pot, contract_id
                    )
                },
            ))
        })?;
        Ok((
            root_hash,
            VerifiedContractFeeClaim(
                contract_id,
                pot,
                last_claim,
                pot_credits,
                BTreeMap::from([(claimant_id, balance)]),
            ),
        ))
    }

    /// What `holding` is owed out of a pot of `pot_credits` after `paid_out` was paid out, for
    /// the shares `fee_shares` declares: 0 without a holding.
    fn owed_to_holding(
        fee_shares: &ContractFeeShares,
        pot_credits: Credits,
        paid_out: FeeSharesPaidOut,
        holding: Option<&ContractFeeShareHolding>,
    ) -> Result<Credits, String> {
        let index = fee_shares_index(pot_credits, paid_out, fee_shares.total())
            .map_err(|error| error.to_string())?;
        holding.map_or(Ok(0), |holding| {
            holding.owed_at(index).map_err(|error| error.to_string())
        })
    }
}
