//! Token minting operations for the Dash Platform SDK.
//!
//! This module provides functionality to mint new tokens, increasing the
//! total supply of a token according to its configured minting rules.

use crate::platform::tokens::builders::mint::TokenMintTransitionBuilder;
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

/// Result types returned from minting token operations.
///
/// This enum represents the different possible outcomes when minting tokens,
/// depending on the token configuration and whether it's a group action.
pub enum MintResult {
    /// Standard mint result containing recipient identity and new balance.
    TokenBalance(Identifier, TokenAmount),
    /// Mint result with historical tracking via document storage.
    HistoricalDocument(Document),
    /// Group-based mint action with optional document for history.
    GroupActionWithDocument(GroupSumPower, Option<Document>),
    /// Group-based mint action with balance and status information.
    GroupActionWithBalance(GroupSumPower, GroupActionStatus, Option<TokenAmount>),
}

impl Sdk {
    /// Mints new tokens according to the token's configuration.
    ///
    /// This method broadcasts a mint transition to create new tokens and allocate
    /// them to the specified recipient. The result varies based on token configuration:
    /// - Standard tokens return the recipient's new balance
    /// - Tokens with history tracking return documents
    /// - Group-managed tokens include group power and action status
    ///
    /// # Arguments
    ///
    /// * `mint_tokens_transition_builder` - Builder containing mint parameters including amount and recipient
    /// * `signing_key` - The identity public key for signing the transition
    /// * `signer` - Implementation of the Signer trait for cryptographic signing
    ///
    /// # Returns
    ///
    /// Returns a `Result` containing a `MintResult` on success, or an `Error` on failure.
    ///
    /// # Errors
    ///
    /// This function will return an error if:
    /// - The transition signing fails
    /// - Broadcasting the transition fails
    /// - The proof verification returns an unexpected result type
    pub async fn token_mint<S: Signer<IdentityPublicKey>>(
        &self,
        mint_tokens_transition_builder: TokenMintTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<MintResult, Error> {
        self.token_mint_with_wait_result(mint_tokens_transition_builder, signing_key, signer)
            .await
            .map(|waited| waited.value)
    }

    /// [`Sdk::token_mint`] that returns its result with what the wait established: the
    /// guarantee, the owner's balance, the metadata, the receipt and the state before the
    /// transition's block.
    pub async fn token_mint_with_wait_result<S: Signer<IdentityPublicKey>>(
        &self,
        mint_tokens_transition_builder: TokenMintTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<TypedWaitResult<MintResult>, Error> {
        let platform_version = self.version();

        let put_settings = mint_tokens_transition_builder.settings;

        // Whether this operation's proof binds execution depends on the token's
        // keeps-history configuration (and group usage), which the SDK cannot
        // know statically: accept the affected-state tag and treat no-history
        // results as height-pinned snapshots, not execution evidence.
        self
            .sign_and_wait::<StateTransitionProofResult, _, _>(
                StateTransitionProofGuarantee::AffectedState,
                put_settings,
                || {
                    mint_tokens_transition_builder
                    .clone()
                    .sign(self, signing_key, signer, platform_version)
                },
            )
            .await?
            .try_map(|proof_result| match proof_result {
                StateTransitionProofResult::VerifiedTokenBalance(recipient_id_result, new_balance) => {
                    Ok(MintResult::TokenBalance(recipient_id_result, new_balance))
                }
                StateTransitionProofResult::VerifiedTokenActionWithDocument(doc) => {
                    // This means the token keeps minting history
                    Ok(MintResult::HistoricalDocument(doc))
                }
                StateTransitionProofResult::VerifiedTokenGroupActionWithDocument(power, doc) => {
                    // This means it's a group action with history
                    Ok(MintResult::GroupActionWithDocument(power, doc))
                }
                StateTransitionProofResult::VerifiedTokenGroupActionWithTokenBalance(power, status, balance) => {
                    // Group action without history
                    Ok(MintResult::GroupActionWithBalance(power, status, balance))
                }
                _ => Err(Error::DriveProofError(
                    drive::error::proof::ProofError::UnexpectedResultProof(
                        "Expected VerifiedTokenBalance, VerifiedTokenActionWithDocument, VerifiedTokenGroupActionWithDocument, or VerifiedTokenGroupActionWithTokenBalance for mint transition".to_string(),
                    ),
                    vec![],
                    Default::default(),
                )),
            })
    }
}

#[cfg(all(test, feature = "mocks"))]
mod wait_result_tests {
    use super::*;
    use crate::sdk::put_test_support::{
        assert_answered_wait, batch_item_before, expect_executed, verify_receipts_of_test_quorum,
        CountingSigner, StateBefore,
    };
    use crate::SdkBuilder;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contract::DataContract;
    use dpp::state_transition::proof_result::{
        BatchItemKind, BatchItemResult, EntryState, StateEntry, StateKey,
        StateTransitionProofOutcome, StateValue, VerifiedBatchFinalState,
    };
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::tokens::calculate_token_id;
    use dpp::version::PlatformVersion;
    use drive_proof_verifier::types::IdentityContractNonceFetcher;
    use std::sync::Arc;

    const MINTED: TokenAmount = 777;
    const BALANCE_BEFORE: TokenAmount = 1_000;

    fn issuer_id() -> Identifier {
        Identifier::new([3; 32])
    }

    fn contract() -> Arc<DataContract> {
        Arc::new(
            load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
                .expect("the contract loads"),
        )
    }

    fn signing_key() -> IdentityPublicKey {
        IdentityPublicKey::random_ecdsa_critical_level_authentication_key(
            1,
            Some(1),
            PlatformVersion::latest(),
        )
        .expect("a key")
        .0
    }

    fn mint() -> TokenMintTransitionBuilder {
        TokenMintTransitionBuilder::new(contract(), 0, issuer_id(), MINTED)
    }

    /// An SDK whose nonce cache is empty and whose issuer has used no nonce yet.
    async fn sdk() -> Sdk {
        let mut sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("a mock sdk");
        sdk.mock()
            .expect_fetch(
                (issuer_id(), contract().id()),
                Some(IdentityContractNonceFetcher(0)),
            )
            .await
            .expect("the nonce is expected");
        verify_receipts_of_test_quorum(&sdk);
        sdk
    }

    fn balance(amount: TokenAmount) -> StateTransitionProofResult {
        StateTransitionProofResult::VerifiedTokenBalance(issuer_id(), amount)
    }

    fn token_id() -> Identifier {
        Identifier::from(calculate_token_id(&contract().id().to_buffer(), 0))
    }

    /// What the proof of the state before the mint's block holds, as the reader reads a batch
    /// of one item: the issuer's token balance before the mint, and the owner's balance.
    fn balance_before() -> StateBefore {
        StateBefore::with_owner_balance(StateTransitionProofResult::VerifiedBatchFinalState(
            VerifiedBatchFinalState {
                items: vec![BatchItemResult {
                    item_index: 0,
                    kind: BatchItemKind::TokenMint,
                    entries: vec![StateEntry {
                        key: StateKey::TokenBalance {
                            token_id: token_id(),
                            identity_id: issuer_id(),
                        },
                        state: EntryState::Value(StateValue::TokenAmount(BALANCE_BEFORE)),
                    }],
                }],
                batch_entries: vec![],
            },
        ))
    }

    /// An SDK whose mint is answered as a node that executed it answers, carrying the state
    /// before the block when `with_state_before`.
    async fn answered_mint(with_state_before: bool) -> Sdk {
        let prepared = mint()
            .sign(
                &sdk().await,
                &signing_key(),
                &CountingSigner::default(),
                PlatformVersion::latest(),
            )
            .await
            .expect("the mint is signed");
        let mut sdk = sdk().await;
        expect_executed(
            &mut sdk,
            &prepared,
            StateTransitionProofOutcome::affected_state(balance(BALANCE_BEFORE + MINTED)),
            with_state_before.then(balance_before),
        )
        .await;
        sdk
    }

    fn minted_balance(result: &MintResult) -> Option<(Identifier, TokenAmount)> {
        match result {
            MintResult::TokenBalance(recipient, balance) => Some((*recipient, *balance)),
            _ => None,
        }
    }

    #[tokio::test]
    async fn should_return_the_minted_balance_with_the_state_before_its_block() {
        let waited = answered_mint(true)
            .await
            .token_mint_with_wait_result(mint(), &signing_key(), &CountingSigner::default())
            .await
            .expect("the mint is confirmed");
        let plain = answered_mint(true)
            .await
            .token_mint(mint(), &signing_key(), &CountingSigner::default())
            .await
            .expect("the mint is confirmed");

        assert_eq!(minted_balance(&waited.value), minted_balance(&plain));
        assert_eq!(
            minted_balance(&waited.value),
            Some((issuer_id(), BALANCE_BEFORE + MINTED))
        );
        assert_answered_wait(&waited, Some(balance_before()));
        // The issuer's balance before the mint's block, read through the typed result
        let item = batch_item_before(&waited);
        assert_eq!(item.kind, BatchItemKind::TokenMint);
        assert!(
            matches!(
                item.entries.as_slice(),
                [StateEntry {
                    key: StateKey::TokenBalance { identity_id, .. },
                    state: EntryState::Value(StateValue::TokenAmount(BALANCE_BEFORE)),
                }] if *identity_id == issuer_id()
            ),
            "{:?}",
            item.entries
        );
    }

    #[tokio::test]
    async fn should_report_no_state_before_the_block_of_a_mint_when_the_answer_has_none() {
        let waited = answered_mint(false)
            .await
            .token_mint_with_wait_result(mint(), &signing_key(), &CountingSigner::default())
            .await
            .expect("the mint is confirmed");

        assert_eq!(
            minted_balance(&waited.value),
            Some((issuer_id(), BALANCE_BEFORE + MINTED))
        );
        assert_answered_wait(&waited, None);
    }
}
