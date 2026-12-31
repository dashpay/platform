//! Token transfer operations for the Dash Platform SDK.
//!
//! This module provides functionality to transfer tokens between identities
//! on the Dash Platform.

use crate::platform::tokens::builders::transfer::TokenTransferTransitionBuilder;
use crate::platform::transition::broadcast::TypedWaitResult;
use crate::{Error, Sdk};
use dpp::balances::credits::TokenAmount;
use dpp::data_contract::group::GroupSumPower;
use dpp::document::Document;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::platform_value::Identifier;
use dpp::state_transition::proof_result::{
    StateTransitionProofGuarantee, StateTransitionProofResult,
};
use std::collections::BTreeMap;

/// Result types returned from token transfer operations.
///
/// This enum represents the different possible outcomes when transferring tokens,
/// depending on the token configuration and whether it's a group action.
pub enum TransferResult {
    /// Standard transfer result containing updated balances for affected identities.
    IdentitiesBalances(BTreeMap<Identifier, TokenAmount>),
    /// Transfer result with historical tracking via document storage.
    HistoricalDocument(Document),
    /// Group-based transfer action with optional document for history.
    GroupActionWithDocument(GroupSumPower, Option<Document>),
}

impl Sdk {
    /// Transfers tokens from one identity to another.
    ///
    /// This method broadcasts a transfer transition to move tokens between identities.
    /// The result varies based on token configuration:
    /// - Standard tokens return updated balances for the affected identities
    /// - Tokens with history tracking return documents
    /// - Group-managed tokens include group power information
    ///
    /// # Arguments
    ///
    /// * `transfer_tokens_transition_builder` - Builder containing transfer parameters including recipient and amount
    /// * `signing_key` - The identity public key for signing the transition
    /// * `signer` - Implementation of the Signer trait for cryptographic signing
    ///
    /// # Returns
    ///
    /// Returns a `Result` containing a `TransferResult` on success, or an `Error` on failure.
    ///
    /// # Errors
    ///
    /// This function will return an error if:
    /// - The transition signing fails
    /// - Broadcasting the transition fails
    /// - The proof verification returns an unexpected result type
    pub async fn token_transfer<S: Signer<IdentityPublicKey>>(
        &self,
        transfer_tokens_transition_builder: TokenTransferTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<TransferResult, Error> {
        self.token_transfer_with_wait_result(
            transfer_tokens_transition_builder,
            signing_key,
            signer,
        )
        .await
        .map(|waited| waited.value)
    }

    /// [`Sdk::token_transfer`] that returns its result with what the wait established: the
    /// guarantee, the owner's balance, the metadata, the receipt and the state before the
    /// transition's block.
    pub async fn token_transfer_with_wait_result<S: Signer<IdentityPublicKey>>(
        &self,
        transfer_tokens_transition_builder: TokenTransferTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<TypedWaitResult<TransferResult>, Error> {
        let platform_version = self.version();

        let put_settings = transfer_tokens_transition_builder.settings;

        // Whether this operation's proof binds execution depends on the token's
        // keeps-history configuration (and group usage), which the SDK cannot
        // know statically: accept the affected-state tag and treat no-history
        // results as height-pinned snapshots, not execution evidence.
        self
            .sign_and_wait::<StateTransitionProofResult, _, _>(
                StateTransitionProofGuarantee::AffectedState,
                put_settings,
                || {
                    transfer_tokens_transition_builder
                    .clone()
                    .sign(self, signing_key, signer, platform_version)
                },
            )
            .await?
            .try_map(|proof_result| match proof_result {
                StateTransitionProofResult::VerifiedTokenIdentitiesBalances(balances) => {
                    Ok(TransferResult::IdentitiesBalances(balances))
                }
                StateTransitionProofResult::VerifiedTokenActionWithDocument(doc) => {
                    Ok(TransferResult::HistoricalDocument(doc))
                }
                StateTransitionProofResult::VerifiedTokenGroupActionWithDocument(power, doc) => {
                    Ok(TransferResult::GroupActionWithDocument(power, doc))
                }
                _ => Err(Error::DriveProofError(
                    drive::error::proof::ProofError::UnexpectedResultProof(
                        "Expected VerifiedTokenIdentitiesBalances, VerifiedTokenActionWithDocument, or VerifiedTokenGroupActionWithDocument for transfer transition".to_string(),
                    ),
                    vec![],
                    Default::default(),
                )),
            })
    }
}
