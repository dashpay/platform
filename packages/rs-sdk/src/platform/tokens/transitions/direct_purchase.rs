//! Direct token purchase operations for the Dash Platform SDK.
//!
//! This module provides functionality to purchase tokens directly at
//! previously set prices.

use crate::platform::tokens::builders::purchase::TokenDirectPurchaseTransitionBuilder;
use crate::platform::transition::broadcast::TypedWaitResult;
use crate::{Error, Sdk};
use dpp::balances::credits::TokenAmount;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::platform_value::Identifier;
use dpp::state_transition::proof_result::{
    StateTransitionProofGuarantee, StateTransitionProofResult,
};

/// Result types returned from direct token purchase operations.
///
/// This enum represents the different possible outcomes when purchasing tokens,
/// depending on the token configuration and whether it's a group action.
pub enum DirectPurchaseResult {
    /// Standard purchase result containing purchaser ID and new balance.
    TokenBalance(Identifier, TokenAmount),
    /// Purchase result with historical tracking via document storage.
    HistoricalDocument(dpp::document::Document),
    /// Group-based purchase action with optional document for history.
    GroupActionWithDocument(
        dpp::data_contract::group::GroupSumPower,
        Option<dpp::document::Document>,
    ),
}

impl Sdk {
    /// Purchases tokens directly at the configured price.
    ///
    /// This method broadcasts a direct purchase transition to buy tokens at
    /// the price set by the token owner. The purchase uses platform credits
    /// as payment. The result varies based on token configuration:
    /// - Standard tokens return the purchaser's new balance
    /// - Tokens with history tracking return documents
    /// - Group-managed tokens include group power information
    ///
    /// # Arguments
    ///
    /// * `purchase_tokens_transition_builder` - Builder containing purchase parameters including amount
    /// * `signing_key` - The identity public key for signing the transition
    /// * `signer` - Implementation of the Signer trait for cryptographic signing
    ///
    /// # Returns
    ///
    /// Returns a `Result` containing a `DirectPurchaseResult` on success, or an `Error` on failure.
    ///
    /// # Errors
    ///
    /// This function will return an error if:
    /// - The transition signing fails
    /// - Broadcasting the transition fails
    /// - The proof verification returns an unexpected result type
    /// - Insufficient credits for the purchase
    pub async fn token_purchase<S: Signer<IdentityPublicKey>>(
        &self,
        purchase_tokens_transition_builder: TokenDirectPurchaseTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<DirectPurchaseResult, Error> {
        self.token_purchase_with_wait_result(
            purchase_tokens_transition_builder,
            signing_key,
            signer,
        )
        .await
        .map(|waited| waited.value)
    }

    /// [`Sdk::token_purchase`] that returns its result with what the wait established: the
    /// guarantee, the owner's balance, the metadata, the receipt and the state before the
    /// transition's block.
    pub async fn token_purchase_with_wait_result<S: Signer<IdentityPublicKey>>(
        &self,
        purchase_tokens_transition_builder: TokenDirectPurchaseTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<TypedWaitResult<DirectPurchaseResult>, Error> {
        let platform_version = self.version();

        let put_settings = purchase_tokens_transition_builder.settings;

        // Whether this operation's proof binds execution depends on the token's
        // keeps-history configuration (and group usage), which the SDK cannot
        // know statically: accept the affected-state tag and treat no-history
        // results as height-pinned snapshots, not execution evidence.
        self
            .sign_and_wait::<StateTransitionProofResult, _, _>(
                StateTransitionProofGuarantee::AffectedState,
                put_settings,
                || {
                    purchase_tokens_transition_builder
                    .clone()
                    .sign(self, signing_key, signer, platform_version)
                },
            )
            .await?
            .try_map(|proof_result| match proof_result {
                StateTransitionProofResult::VerifiedTokenBalance(owner_id, balance) => {
                    Ok(DirectPurchaseResult::TokenBalance(owner_id, balance))
                }
                StateTransitionProofResult::VerifiedTokenActionWithDocument(doc) => {
                    Ok(DirectPurchaseResult::HistoricalDocument(doc))
                }
                StateTransitionProofResult::VerifiedTokenGroupActionWithDocument(power, doc) => {
                    Ok(DirectPurchaseResult::GroupActionWithDocument(power, doc))
                }
                _ => Err(Error::DriveProofError(
                    drive::error::proof::ProofError::UnexpectedResultProof(
                        "Expected VerifiedTokenBalance, VerifiedTokenActionWithDocument, or VerifiedTokenGroupActionWithDocument for direct purchase transition".to_string(),
                    ),
                    vec![],
                    Default::default(),
                )),
            })
    }
}
