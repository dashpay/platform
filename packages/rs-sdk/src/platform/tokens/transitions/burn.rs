//! Token burning operations for the Dash Platform SDK.
//!
//! This module provides functionality to permanently remove tokens from
//! circulation by burning them.

use crate::platform::tokens::builders::burn::TokenBurnTransitionBuilder;
use crate::platform::transition::broadcast::TypedWaitResult;
use crate::{Error, Sdk};
use dpp::balances::credits::TokenAmount;
use dpp::data_contract::group::GroupSumPower;
use dpp::document::Document;
use dpp::group::group_action_status::GroupActionStatus;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::platform_value::Identifier;
use dpp::state_transition::proof_result::{
    StateTransitionProofGuarantee, StateTransitionProofResult,
};

/// Result types returned from burning token operations.
///
/// This enum represents the different possible outcomes when burning tokens,
/// depending on the token configuration and whether it's a group action.
pub enum BurnResult {
    /// Standard burn result containing owner ID and remaining balance.
    TokenBalance(Identifier, TokenAmount),
    /// Burn result with historical tracking via document storage.
    HistoricalDocument(Document),
    /// Group-based burn action with optional document for history.
    GroupActionWithDocument(GroupSumPower, Option<Document>),
    /// Group-based burn action with status and an optional proposer balance.
    /// Non-proposer co-signers receive no token balance, including for closed actions.
    /// `None` means no balance was supplied, not zero.
    GroupActionWithBalance(GroupSumPower, GroupActionStatus, Option<TokenAmount>),
}

impl Sdk {
    /// Burns tokens to permanently remove them from circulation.
    ///
    /// This method broadcasts a burn transition to destroy a specified amount
    /// of tokens. The result varies based on token configuration:
    /// - Standard tokens return the owner's remaining balance
    /// - Tokens with history tracking return documents
    /// - Group-managed tokens include group power and action status
    ///
    /// # Arguments
    ///
    /// * `burn_tokens_transition_builder` - Builder containing burn parameters including amount
    /// * `signing_key` - The identity public key for signing the transition
    /// * `signer` - Implementation of the Signer trait for cryptographic signing
    ///
    /// # Returns
    ///
    /// Returns a `Result` containing a `BurnResult` on success, or an `Error` on failure.
    ///
    /// # Errors
    ///
    /// This function will return an error if:
    /// - The transition signing fails
    /// - Broadcasting the transition fails
    /// - The proof verification returns an unexpected result type
    /// - Insufficient token balance for burning
    pub async fn token_burn<S: Signer<IdentityPublicKey>>(
        &self,
        burn_tokens_transition_builder: TokenBurnTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<BurnResult, Error> {
        self.token_burn_with_wait_result(burn_tokens_transition_builder, signing_key, signer)
            .await
            .map(|waited| waited.value)
    }

    /// [`Sdk::token_burn`] that returns its result with what the wait established: the
    /// guarantee, the owner's balance, the metadata, the receipt and the state before the
    /// transition's block.
    pub async fn token_burn_with_wait_result<S: Signer<IdentityPublicKey>>(
        &self,
        burn_tokens_transition_builder: TokenBurnTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<TypedWaitResult<BurnResult>, Error> {
        let platform_version = self.version();

        let put_settings = burn_tokens_transition_builder.settings;

        // Whether this operation's proof binds execution depends on the token's
        // keeps-history configuration (and group usage), which the SDK cannot
        // know statically: accept the affected-state tag and treat no-history
        // results as height-pinned snapshots, not execution evidence.
        self.sign_and_wait::<StateTransitionProofResult, _, _>(
            StateTransitionProofGuarantee::AffectedState,
            put_settings,
            || {
                burn_tokens_transition_builder.clone().sign(
                    self,
                    signing_key,
                    signer,
                    platform_version,
                )
            },
        )
        .await?
        .try_map(BurnResult::from_proof_result)
    }
}

impl BurnResult {
    fn from_proof_result(proof_result: StateTransitionProofResult) -> Result<Self, Error> {
        match proof_result {
            StateTransitionProofResult::VerifiedTokenBalance(owner_id, remaining_balance) => {
                Ok(BurnResult::TokenBalance(owner_id, remaining_balance))
            }
            StateTransitionProofResult::VerifiedTokenActionWithDocument(doc) => {
                // This means the token keeps burning history
                Ok(BurnResult::HistoricalDocument(doc))
            }
            StateTransitionProofResult::VerifiedTokenGroupActionWithDocument(power, doc) => {
                // This means it's a group action with history
                Ok(BurnResult::GroupActionWithDocument(power, doc))
            }
            StateTransitionProofResult::VerifiedTokenGroupActionWithTokenBalance(power, status, balance) => {
                // Group action without history
                Ok(BurnResult::GroupActionWithBalance(power, status, balance))
            }
            _ => Err(Error::DriveProofError(
                drive::error::proof::ProofError::UnexpectedResultProof(
                    "Expected VerifiedTokenBalance, VerifiedTokenActionWithDocument, VerifiedTokenGroupActionWithDocument, or VerifiedTokenGroupActionWithTokenBalance for burn transition".to_string(),
                ),
                vec![],
                Default::default(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_forward_group_burn_status_without_a_cosigner_balance() {
        for status in [
            GroupActionStatus::ActionActive,
            GroupActionStatus::ActionClosed,
        ] {
            let result = BurnResult::from_proof_result(
                StateTransitionProofResult::VerifiedTokenGroupActionWithTokenBalance(
                    8, status, None,
                ),
            )
            .expect("convert verified co-signer result");
            assert!(
                matches!(result, BurnResult::GroupActionWithBalance(8, actual, None) if actual == status)
            );
        }
    }

    #[test]
    fn should_forward_proposer_group_burn_balance_including_zero() {
        for balance in [7, 0] {
            let result = BurnResult::from_proof_result(
                StateTransitionProofResult::VerifiedTokenGroupActionWithTokenBalance(
                    3,
                    GroupActionStatus::ActionClosed,
                    Some(balance),
                ),
            )
            .expect("convert verified proposer result");
            assert!(
                matches!(result, BurnResult::GroupActionWithBalance(3, GroupActionStatus::ActionClosed, Some(actual)) if actual == balance)
            );
        }
    }
}
