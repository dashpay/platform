use crate::drive::contract::fee_pots::types::{
    decode_fee_share_holding, decode_fee_shares_paid_out, ContractFeeShareHoldingState,
};
use crate::drive::contract::paths::{
    contract_fee_pots_path_vec, contract_fee_share_holdings_path_vec, contract_fee_shares_path_vec,
    CONTRACT_FEE_SHARES_PAID_OUT_KEY,
};
use crate::drive::Drive;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::verify::grovedb_proof_envelope::require_supported_grovedb_proof_envelope;
use crate::verify::RootHash;
use dpp::balances::credits::Credits;
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use grovedb::{Element, GroveDb};

impl Drive {
    pub(super) fn verify_contract_fee_share_holding_state_v0(
        proof: &[u8],
        contract_id: Identifier,
        identity_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, ContractFeeShareHoldingState), Error> {
        // A quorum signature on the root does not make a V0 envelope's item values
        // trustworthy, and a caller of this verifier may not have checked the envelope
        require_supported_grovedb_proof_envelope(proof, "fee share holding state proof")?;
        let corrupted = |description: String| {
            Error::Proof(ProofError::CorruptedProof(format!(
                "contract fee share holding proof is malformed: {description}"
            )))
        };
        let path_query = Self::contract_fee_share_holding_state_query(
            contract_id.to_buffer(),
            identity_id.to_buffer(),
            &platform_version.drive.grove_version,
        )?;
        let (root_hash, proved_key_values) =
            GroveDb::verify_query(proof, &path_query, &platform_version.drive.grove_version)?;

        let holdings_path = contract_fee_share_holdings_path_vec(contract_id.as_slice());
        let fee_shares_path = contract_fee_shares_path_vec(contract_id.as_slice());
        let owner_pots_path = contract_fee_pots_path_vec(ContractFeePot::Owner);

        let mut state = ContractFeeShareHoldingState {
            contract_id,
            holding: None,
            pot_credits: 0,
            paid_out: None,
        };
        for (path, key, element) in proved_key_values {
            let Some(element) = element else {
                continue;
            };
            match element {
                // `[64, contract id, 2, 80, H] -> identity id`
                Element::Item(value, _)
                    if path == holdings_path && key.as_slice() == identity_id.as_slice() =>
                {
                    state.holding = Some(decode_fee_share_holding(&value).map_err(corrupted)?);
                }
                // `[64, contract id, 2, 80] -> P`
                Element::Item(value, _)
                    if path == fee_shares_path
                        && key.as_slice() == CONTRACT_FEE_SHARES_PAID_OUT_KEY =>
                {
                    state.paid_out = Some(decode_fee_shares_paid_out(&value).map_err(corrupted)?);
                }
                // `[40, 64] -> contract id`
                Element::SumItem(credits, _)
                    if path == owner_pots_path && key.as_slice() == contract_id.as_slice() =>
                {
                    state.pot_credits = Credits::try_from(credits)
                        .map_err(|_| corrupted("the owner pot is negative".to_string()))?;
                }
                _ => {
                    return Err(corrupted(
                        "it holds an entry other than the holding, the owner pot and what was \
                         paid out"
                            .to_string(),
                    ));
                }
            }
        }
        // What was paid out is written with the first holdings and never removed.
        if state.holding.is_some() && state.paid_out.is_none() {
            return Err(corrupted(
                "it shows a holding of a contract that never recorded what was paid out"
                    .to_string(),
            ));
        }

        Ok((root_hash, state))
    }
}
