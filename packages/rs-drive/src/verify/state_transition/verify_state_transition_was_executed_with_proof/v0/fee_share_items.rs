//! The proof of a batch of one fee share item: a transfer, the setting of a price or a
//! purchase of fee shares of a contract.

use crate::drive::balances::balance_path_vec;
use crate::drive::contract::fee_pots::types::{
    decode_fee_share_holding, decode_fee_share_offer, ContractFeeShareHolding,
    ContractFeeShareOffer,
};
use crate::drive::contract::paths::{
    contract_fee_share_holdings_path_vec, contract_fee_share_offers_path_vec,
};
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::util::common::batch_proof::fee_share_item_queries;
use crate::verify::grovedb_proof_envelope::require_supported_grovedb_proof_envelope;
use crate::verify::RootHash;
use dpp::data_contract::config::fee_shares::{
    ContractFeeShareOfferState, ContractFeeSharePurchaseState, ContractFeeShareTransferState,
};
use dpp::fee::Credits;
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::batched_transition::share_transition::{
    ShareTransition, ShareTransitionV0Methods,
};
use dpp::state_transition::batch_transition::share_purchase_transition::v0::v0_methods::SharePurchaseTransitionV0Methods;
use dpp::state_transition::batch_transition::share_transfer_transition::v0::v0_methods::ShareTransferTransitionV0Methods;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::proof_result::StateTransitionProofResult::{
    VerifiedContractFeeShareOffer, VerifiedContractFeeSharePurchase,
    VerifiedContractFeeShareTransfer,
};
use dpp::version::PlatformVersion;
use grovedb::Element;
use std::collections::BTreeMap;

fn corrupted(description: &str) -> Error {
    Error::Proof(ProofError::CorruptedProof(description.to_string()))
}

/// A key of the state: the path of its tree and the key in it.
type StateKey = (Vec<Vec<u8>>, Vec<u8>);

/// The keys the proof of a fee share item answers for, each read once: one that is missing is
/// an incomplete proof, and one that is left over is not a key of the item.
struct Answers(BTreeMap<StateKey, Option<Element>>);

impl Answers {
    fn take(&mut self, path: Vec<Vec<u8>>, key: &Identifier) -> Result<Option<Element>, Error> {
        self.0
            .remove(&(path, key.to_vec()))
            .ok_or(Error::Proof(ProofError::IncompleteProof(
                "the proof of a fee share item does not answer for every one of the item's keys",
            )))
    }

    fn holding(
        &mut self,
        contract_id: &Identifier,
        identity_id: &Identifier,
    ) -> Result<Option<ContractFeeShareHolding>, Error> {
        self.take(
            contract_fee_share_holdings_path_vec(contract_id.as_slice()),
            identity_id,
        )?
        .map(|element| {
            let Element::Item(value, _) = element else {
                return Err(corrupted("a fee share holding is not an item"));
            };
            decode_fee_share_holding(&value)
                .map_err(|_| corrupted("a fee share holding is malformed"))
        })
        .transpose()
    }

    fn offer(
        &mut self,
        contract_id: &Identifier,
        seller_id: &Identifier,
    ) -> Result<Option<ContractFeeShareOffer>, Error> {
        self.take(
            contract_fee_share_offers_path_vec(contract_id.as_slice()),
            seller_id,
        )?
        .map(|element| {
            let Element::Item(value, _) = element else {
                return Err(corrupted("a fee share offer is not an item"));
            };
            decode_fee_share_offer(&value).map_err(|_| corrupted("a fee share offer is malformed"))
        })
        .transpose()
    }

    fn balance(&mut self, identity_id: &Identifier) -> Result<Option<Credits>, Error> {
        self.take(balance_path_vec(), identity_id)?
            .map(|element| {
                let Element::SumItem(credits, _) = element else {
                    return Err(corrupted("an identity's balance is not a sum item"));
                };
                Credits::try_from(credits)
                    .map_err(|_| corrupted("an identity's balance holds a negative amount"))
            })
            .transpose()
    }
}

impl Drive {
    /// Verifies the proof of a batch of the one fee share item `share`, signed by `owner_id`,
    /// and reads it as the affected state.
    ///
    /// The proof is verified once, as exactly the keys of the item
    /// (`fee_share_item_queries`) and, with `carries_owner_balance`, the signer's credit
    /// balance, which a producer proves beside every batch: it must be of every one of them
    /// and of nothing else. The keys follow from the item and its signer alone, so the same
    /// keys are read whatever the contract the verifier holds declares. Each key is read as
    /// what it holds or as absent: a sender or a seller left with no shares and nothing
    /// unclaimed has no holding, an offer bought up or withdrawn is gone.
    ///
    /// Nothing is compared with what the item writes: a later item or block changes the same
    /// keys again, so only the affected state is authenticated.
    ///
    /// The third value is the signer's credit balance, read in the same pass: `Some` with
    /// `carries_owner_balance`, so that the caller does not verify the proof again for it.
    pub(super) fn verify_fee_share_item(
        proof: &[u8],
        share: &ShareTransition,
        owner_id: Identifier,
        carries_owner_balance: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, StateTransitionProofResult, Option<Credits>), Error> {
        match platform_version
            .drive
            .methods
            .verify
            .state_transition
            .verify_fee_share_item
        {
            Some(0) => Self::verify_fee_share_item_v0(
                proof,
                share,
                owner_id,
                carries_owner_balance,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "verify_fee_share_item".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "verify_fee_share_item".to_string(),
                known_versions: vec![0],
            })),
        }
    }

    fn verify_fee_share_item_v0(
        proof: &[u8],
        share: &ShareTransition,
        owner_id: Identifier,
        carries_owner_balance: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, StateTransitionProofResult, Option<Credits>), Error> {
        // A quorum signature on the root does not make a V0 envelope's item values trustworthy
        require_supported_grovedb_proof_envelope(proof, "fee share item proof")?;

        let contract_id = share.data_contract_id();
        let mut queries = fee_share_item_queries(share, owner_id);
        if carries_owner_balance {
            queries.push(Self::identity_balance_query(&owner_id.to_buffer()));
        }
        let (root_hash, entries) =
            Self::verify_merged_query_strict(proof, queries, platform_version)?;
        let mut answers = Answers(BTreeMap::new());
        for (path, key, element) in entries {
            if answers.0.insert((path, key), element).is_some() {
                return Err(corrupted(
                    "the proof of a fee share item holds one of the item's keys twice",
                ));
            }
        }

        // Every identity that can sign a batch has a balance.
        let missing_owner_balance = || {
            Error::Proof(ProofError::IncorrectProof(format!(
                "proof did not contain the balance of {}, the signer of a fee share item of \
                 contract {}",
                owner_id, contract_id
            )))
        };
        let mut owner_balance = None;
        let result = match share {
            ShareTransition::Transfer(transfer) => {
                let recipient_id = transfer.recipient_id();
                VerifiedContractFeeShareTransfer(ContractFeeShareTransferState {
                    contract_id,
                    sender_id: owner_id,
                    sender_holding: answers.holding(&contract_id, &owner_id)?,
                    sender_offer: answers.offer(&contract_id, &owner_id)?,
                    recipient_id,
                    recipient_holding: answers.holding(&contract_id, &recipient_id)?,
                })
            }
            ShareTransition::SetPrice(_) => {
                VerifiedContractFeeShareOffer(ContractFeeShareOfferState {
                    contract_id,
                    seller_id: owner_id,
                    offer: answers.offer(&contract_id, &owner_id)?,
                })
            }
            ShareTransition::Purchase(purchase) => {
                let seller_id = purchase.seller_id();
                // The buyer's balance is one of the purchase's own keys, whatever the
                // producer proves beside a batch.
                let buyer_balance = answers
                    .balance(&owner_id)?
                    .ok_or_else(missing_owner_balance)?;
                owner_balance = Some(buyer_balance);
                VerifiedContractFeeSharePurchase(ContractFeeSharePurchaseState {
                    contract_id,
                    buyer_id: owner_id,
                    buyer_holding: answers.holding(&contract_id, &owner_id)?,
                    buyer_balance,
                    seller_id,
                    seller_holding: answers.holding(&contract_id, &seller_id)?,
                    seller_offer: answers.offer(&contract_id, &seller_id)?,
                    seller_balance: answers.balance(&seller_id)?,
                })
            }
        };
        // The signer's balance beside a transfer or the setting of a price. A purchase has
        // taken it above.
        if carries_owner_balance && owner_balance.is_none() {
            owner_balance = Some(
                answers
                    .balance(&owner_id)?
                    .ok_or_else(missing_owner_balance)?,
            );
        }
        if !answers.0.is_empty() {
            return Err(corrupted(
                "the proof of a fee share item holds an entry that is not one of the item's keys",
            ));
        }
        Ok((
            root_hash,
            result,
            owner_balance.filter(|_| carries_owner_balance),
        ))
    }
}
