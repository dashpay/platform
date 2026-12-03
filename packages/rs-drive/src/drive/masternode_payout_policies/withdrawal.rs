use crate::query::SingleDocumentDriveQuery;
use dpp::data_contracts::withdrawals_contract::{v3::document_types::withdrawal, ID};
use dpp::document::Document;
use dpp::identifier::Identifier;
use dpp::state_transition::identity_credit_withdrawal_transition::v2::IdentityCreditWithdrawalTransitionV2;

pub(crate) fn registered_withdrawal_document_id(
    transition: &IdentityCreditWithdrawalTransitionV2,
) -> Identifier {
    Document::generate_document_id_v1(
        &ID,
        &transition.identity_id,
        withdrawal::NAME,
        &transition.policy_commitment,
        transition.nonce,
    )
}

pub(crate) fn registered_withdrawal_query(
    transition: &IdentityCreditWithdrawalTransitionV2,
) -> SingleDocumentDriveQuery {
    SingleDocumentDriveQuery::latest_not_contested(
        ID.into_buffer(),
        withdrawal::NAME.to_string(),
        false,
        registered_withdrawal_document_id(transition).into_buffer(),
    )
}
