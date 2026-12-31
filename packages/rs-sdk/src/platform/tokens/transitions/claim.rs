//! Token claiming operations for the Dash Platform SDK.
//!
//! This module provides functionality to claim ownership of tokens that have
//! been allocated or made available for claiming.

use crate::platform::tokens::builders::claim::TokenClaimTransitionBuilder;
use crate::platform::transition::broadcast::TypedWaitResult;
use crate::{Error, Sdk};
use dpp::data_contract::group::GroupSumPower;
use dpp::document::Document;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::state_transition::proof_result::{
    StateTransitionProofGuarantee, StateTransitionProofResult,
};

/// Result types returned from claiming token operations.
///
/// This enum represents the different possible outcomes when claiming tokens,
/// depending on whether it's a standard claim or a group action.
pub enum ClaimResult {
    /// Standard claim result containing the claim document.
    Document(Document),
    /// Group-based claim action with document and group power information.
    GroupActionWithDocument(GroupSumPower, Document),
}

impl Sdk {
    /// Claims tokens for a specific identity.
    ///
    /// This method broadcasts a claim transition to acquire ownership of tokens
    /// that have been allocated or made available for claiming. The result
    /// includes a document that records the claim details.
    ///
    /// # Arguments
    ///
    /// * `claim_tokens_transition_builder` - Builder containing claim parameters
    /// * `signing_key` - The identity public key for signing the transition
    /// * `signer` - Implementation of the Signer trait for cryptographic signing
    ///
    /// # Returns
    ///
    /// Returns a `Result` containing a `ClaimResult` on success, or an `Error` on failure.
    ///
    /// # Errors
    ///
    /// This function will return an error if:
    /// - The transition signing fails
    /// - Broadcasting the transition fails
    /// - The proof verification returns an unexpected result type
    /// - A group action result is missing the expected document
    pub async fn token_claim<S: Signer<IdentityPublicKey>>(
        &self,
        claim_tokens_transition_builder: TokenClaimTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<ClaimResult, Error> {
        self.token_claim_with_wait_result(claim_tokens_transition_builder, signing_key, signer)
            .await
            .map(|waited| waited.value)
    }

    /// [`Sdk::token_claim`] that returns its result with what the wait established: the
    /// guarantee, the owner's balance, the metadata, the receipt and the state before the
    /// transition's block.
    pub async fn token_claim_with_wait_result<S: Signer<IdentityPublicKey>>(
        &self,
        claim_tokens_transition_builder: TokenClaimTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<TypedWaitResult<ClaimResult>, Error> {
        let platform_version = self.version();

        let put_settings = claim_tokens_transition_builder.settings;

        self
            .sign_and_wait::<StateTransitionProofResult, _, _>(
                StateTransitionProofGuarantee::ExecutionProved,
                put_settings,
                || {
                    claim_tokens_transition_builder
                    .clone()
                    .sign(self, signing_key, signer, platform_version)
                },
            )
            .await?
            .try_map(|proof_result| match proof_result {
                StateTransitionProofResult::VerifiedTokenActionWithDocument(document) => {
                    Ok(ClaimResult::Document(document))
                }
                StateTransitionProofResult::VerifiedTokenGroupActionWithDocument(power, Some(document)) => {
                    Ok(ClaimResult::GroupActionWithDocument(power, document))
                }
                StateTransitionProofResult::VerifiedTokenGroupActionWithDocument(_, None) => {
                    Err(Error::DriveProofError(
                        drive::error::proof::ProofError::IncorrectProof(
                            "Expected document in group action result".to_string(),
                        ),
                        vec![],
                        Default::default(),
                    ))
                }
                _ => Err(Error::DriveProofError(
                    drive::error::proof::ProofError::UnexpectedResultProof(
                        "Expected VerifiedTokenActionWithDocument or VerifiedTokenGroupActionWithDocument for claim transition".to_string(),
                    ),
                    vec![],
                    Default::default(),
                )),
            })
    }
}
