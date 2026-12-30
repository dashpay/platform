//! Token update-config — applies a single
//! `TokenConfigurationChangeItem` mutation to the token's on-contract
//! config. Group-gateable. The variant enum stays open-ended so this
//! entry point doesn't have to grow a new method per setting.

use crate::WalletResult;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use dash_sdk::dapi_client::CanRetry;
use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::tokens::transitions::ConfigUpdateResult;
use dash_sdk::platform::transition::broadcast::TypedWaitResult;
use dash_sdk::platform::{ContextProvider, Fetch};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::{DataContract, DataContractWithSerialization, TokenContractPosition};
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;

use super::helpers::{check_token_signing_key, KeyCheckWitness};
use super::write_step::TokenWriteStep;
use crate::broadcaster::TransactionBroadcaster;
use crate::wallet::identity::network::signing_key::SigningAttempts;
use crate::wallet::identity::network::IdentityWallet;
use crate::write_evidence::{split_typed_wait, WriteEvidence, WriteStep, Written};

const CONFIG_UPDATE_REFRESH_ATTEMPTS: u32 = 3;

const CONFIG_UPDATE_REFRESH_DELAY: Duration = Duration::from_secs(2);

/// What a token configuration update did, with the contract it produced.
#[derive(Debug, Clone)]
pub enum TokenConfigUpdateOutcome {
    /// A group action still waiting for signatures: the contract is unchanged.
    Pending,
    /// The update was applied; `contract` (with its platform serialization) is a proof-verified
    /// fetch answered at the update's confirmation height or later.
    Applied {
        contract: DataContract,
        serialization: Vec<u8>,
    },
    /// The update was applied, but no fetch returned the contract from the
    /// update's block or later.
    AppliedNotRefreshed {
        minimum_version: u32,
        reason: String,
    },
}

fn config_update_applied(result: &ConfigUpdateResult) -> bool {
    match result {
        ConfigUpdateResult::Document(_) => true,
        ConfigUpdateResult::GroupActionWithDocument(_, document) => document.is_some(),
    }
}

/// Why a contract fetch after an applied update did not return the update.
#[derive(Debug)]
enum RefetchFailure {
    /// The node answered from a block before the update's, or returned no contract or an older
    /// version: it may not have the update's block yet, so another fetch can succeed.
    Lagging(String),
    /// A failure another fetch will not fix (a closed SDK, a malformed reply).
    Terminal(String),
}

async fn refetch_at_or_after<F, Fut>(
    confirmed_height: u64,
    minimum_version: u32,
    attempts: u32,
    delay: Duration,
    mut fetch: F,
) -> Result<DataContractWithSerialization, String>
where
    F: FnMut() -> Fut,
    Fut: Future<
        Output = Result<(Option<DataContractWithSerialization>, ResponseMetadata), dash_sdk::Error>,
    >,
{
    let mut last = String::from("no fetch was made");
    for attempt in 0..attempts {
        if attempt > 0 {
            tokio::time::sleep(delay).await;
        }
        let failure = match fetch().await {
            Ok((_, metadata)) if metadata.height < confirmed_height => {
                RefetchFailure::Lagging(format!(
                    "the node answered from block {}, before block {confirmed_height} that \
                     confirmed the update",
                    metadata.height
                ))
            }
            Ok((Some((contract, serialization)), _)) if contract.version() >= minimum_version => {
                return Ok((contract, serialization));
            }
            Ok((Some((contract, _)), _)) => RefetchFailure::Lagging(format!(
                "the node returned contract version {}, older than version {minimum_version}",
                contract.version()
            )),
            Ok((None, _)) => {
                RefetchFailure::Lagging("the node did not return the contract".to_string())
            }
            Err(e) if e.can_retry() => RefetchFailure::Lagging(e.to_string()),
            Err(e) => RefetchFailure::Terminal(e.to_string()),
        };
        match failure {
            RefetchFailure::Lagging(reason) => last = reason,
            RefetchFailure::Terminal(reason) => return Err(reason),
        }
    }
    Err(last)
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Update config with a caller-supplied signer + key. Returns the update's result with
    /// what the wait for it established ([`WriteStep::TokenConfigUpdate`]).
    #[allow(clippy::too_many_arguments)]
    pub async fn token_update_config_with_signer<S: Signer<IdentityPublicKey>>(
        &self,
        data_contract: Arc<DataContract>,
        token_position: TokenContractPosition,
        identity_id: Identifier,
        config_change: dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem,
        signing_key: &IdentityPublicKey,
        signer: &S,
        public_note: Option<String>,
        group_info: Option<dpp::group::GroupStateTransitionInfoStatus>,
        options: Option<
            dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions,
        >,
    ) -> Result<Written<ConfigUpdateResult>, dash_sdk::Error> {
        self.token_update_config_waited(
            data_contract,
            token_position,
            identity_id,
            config_change,
            signing_key,
            signer,
            public_note,
            group_info,
            options,
        )
        .await
        .map(|(step, waited)| Written::waited(step, waited))
    }

    /// The update of [`Self::token_update_config_with_signer`], returning the step of its
    /// transition and what its wait answered whole.
    #[allow(clippy::too_many_arguments)]
    async fn token_update_config_waited<S: Signer<IdentityPublicKey>>(
        &self,
        data_contract: Arc<DataContract>,
        token_position: TokenContractPosition,
        identity_id: Identifier,
        config_change: dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem,
        signing_key: &IdentityPublicKey,
        signer: &S,
        public_note: Option<String>,
        group_info: Option<dpp::group::GroupStateTransitionInfoStatus>,
        options: Option<
            dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions,
        >,
    ) -> Result<(WriteStep, TypedWaitResult<ConfigUpdateResult>), dash_sdk::Error> {
        use dash_sdk::platform::tokens::builders::config_update::TokenConfigUpdateTransitionBuilder;

        check_token_signing_key(
            signing_key,
            signer,
            &data_contract,
            token_position,
            TokenTransitionActionType::ConfigUpdate,
        )?;

        let mut builder = TokenConfigUpdateTransitionBuilder::new(
            data_contract,
            token_position,
            identity_id,
            config_change,
        );

        if let Some(note) = public_note {
            builder = builder.with_public_note(note);
        }
        if let Some(gi) = group_info {
            builder = builder.with_using_group_info(gi);
        }
        if let Some(opts) = options {
            builder = builder.with_state_transition_creation_options(opts);
        }

        let step = builder.step();
        let result = self
            .core
            .sdk
            .token_update_contract_token_configuration_with_wait_result(
                builder,
                signing_key,
                signer,
            )
            .await;
        self.refresh_balance_after_operation(&identity_id, result.is_ok())
            .await;
        result.map(|waited| (step, waited))
    }

    /// Update config with an external signer. Returns the update's result with what the wait
    /// for it established ([`WriteStep::TokenConfigUpdate`]).
    #[allow(clippy::too_many_arguments)]
    pub async fn token_update_config_with_external_signer<S: Signer<IdentityPublicKey>>(
        &self,
        identity_id: Identifier,
        token_contract_id: Identifier,
        token_position: TokenContractPosition,
        config_change: dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem,
        public_note: Option<String>,
        group_info: Option<dpp::group::GroupStateTransitionInfoStatus>,
        signer: &S,
    ) -> WalletResult<Written<ConfigUpdateResult>> {
        let data_contract = self.token_fetch_data_contract(token_contract_id).await?;
        let signer = &SigningAttempts::new(signer);
        let (data_contract, config_change, public_note, group_info) =
            (&data_contract, &config_change, &public_note, &group_info);
        signer
            .sign_with_a_usable_key(
                || {
                    self.token_resolve_signing_key(
                        &identity_id,
                        token_contract_id,
                        token_position,
                        signer,
                        TokenTransitionActionType::ConfigUpdate,
                    )
                },
                |signing_key| async move {
                    let signer = &KeyCheckWitness::new(signer);
                    self.token_update_config_with_signer(
                        Arc::clone(data_contract),
                        token_position,
                        identity_id,
                        config_change.clone(),
                        &signing_key,
                        signer,
                        public_note.clone(),
                        *group_info,
                        None,
                    )
                    .await
                    .map_err(|e| signer.failure("config update", e))
                },
            )
            .await
    }

    /// Update config with an external signer, then report what the update
    /// did and, when it was applied, the contract it produced.
    ///
    /// The evidence is what the wait for the update established
    /// ([`WriteStep::TokenConfigUpdate`]), whatever the outcome: the fetch of the contract
    /// afterwards is a read, and adds nothing to it.
    #[allow(clippy::too_many_arguments)]
    pub async fn token_update_config_and_refresh_with_external_signer<
        S: Signer<IdentityPublicKey>,
    >(
        &self,
        identity_id: Identifier,
        token_contract_id: Identifier,
        token_position: TokenContractPosition,
        config_change: dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem,
        public_note: Option<String>,
        group_info: Option<dpp::group::GroupStateTransitionInfoStatus>,
        signer: &S,
    ) -> WalletResult<Written<TokenConfigUpdateOutcome>> {
        let data_contract = self.token_fetch_data_contract(token_contract_id).await?;
        let minimum_version = data_contract.version().saturating_add(1);
        let signer = &SigningAttempts::new(signer);
        let (data_contract, config_change, public_note, group_info) =
            (&data_contract, &config_change, &public_note, &group_info);
        let (step, waited) = signer
            .sign_with_a_usable_key(
                || {
                    self.token_resolve_signing_key(
                        &identity_id,
                        token_contract_id,
                        token_position,
                        signer,
                        TokenTransitionActionType::ConfigUpdate,
                    )
                },
                |signing_key| async move {
                    let signer = &KeyCheckWitness::new(signer);
                    self.token_update_config_waited(
                        Arc::clone(data_contract),
                        token_position,
                        identity_id,
                        config_change.clone(),
                        &signing_key,
                        signer,
                        public_note.clone(),
                        *group_info,
                        None,
                    )
                    .await
                    .map_err(|e| signer.failure("config update", e))
                },
            )
            .await?;

        Ok(self
            .settle_config_update(token_contract_id, minimum_version, step, waited)
            .await)
    }

    /// What a configuration update whose wait answered `waited` did, with what that wait
    /// established, as `step`: when the update was applied, the contract at
    /// `minimum_version` or later is fetched and registered for proof verification.
    async fn settle_config_update(
        &self,
        token_contract_id: Identifier,
        minimum_version: u32,
        step: WriteStep,
        waited: TypedWaitResult<ConfigUpdateResult>,
    ) -> Written<TokenConfigUpdateOutcome> {
        let (result, wait) = split_typed_wait(waited);
        let outcome = if config_update_applied(&result) {
            self.refreshed_after_config_update(
                token_contract_id,
                minimum_version,
                wait.metadata.height,
            )
            .await
        } else {
            TokenConfigUpdateOutcome::Pending
        };
        Written {
            value: outcome,
            evidence: WriteEvidence::waited(step, wait),
        }
    }

    async fn refreshed_after_config_update(
        &self,
        token_contract_id: Identifier,
        minimum_version: u32,
        confirmed_height: u64,
    ) -> TokenConfigUpdateOutcome {
        let refreshed = refetch_at_or_after(
            confirmed_height,
            minimum_version,
            CONFIG_UPDATE_REFRESH_ATTEMPTS,
            CONFIG_UPDATE_REFRESH_DELAY,
            || {
                DataContractWithSerialization::fetch_with_metadata(
                    &self.core.sdk,
                    token_contract_id,
                    None,
                )
            },
        )
        .await;
        match refreshed {
            Ok((contract, serialization)) => {
                if let Some(provider) = self.core.sdk.context_provider() {
                    provider.register_data_contract(Arc::new(contract.clone()));
                }
                TokenConfigUpdateOutcome::Applied {
                    contract,
                    serialization,
                }
            }
            Err(reason) => TokenConfigUpdateOutcome::AppliedNotRefreshed {
                minimum_version,
                reason,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::signing::wallet_with_signing_keys;
    use crate::write_evidence::test_waits::full_wait;
    use dpp::data_contract::accessors::v0::DataContractV0Setters;
    use dpp::document::{Document, DocumentV0};
    use dpp::tests::fixtures::get_data_contract_fixture;
    use dpp::version::PlatformVersion;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn contract_at(version: u32) -> DataContractWithSerialization {
        let mut contract =
            get_data_contract_fixture(None, 0, PlatformVersion::latest().protocol_version)
                .data_contract_owned();
        contract.set_version(version);
        (contract, vec![version as u8])
    }

    #[test]
    fn should_treat_a_plain_update_and_a_closed_group_action_as_applied() {
        let document = Document::V0(DocumentV0::default());
        assert!(config_update_applied(&ConfigUpdateResult::Document(
            document.clone()
        )));
        assert!(config_update_applied(
            &ConfigUpdateResult::GroupActionWithDocument(2, Some(document))
        ));
    }

    #[test]
    fn should_treat_an_open_group_action_as_pending() {
        assert!(!config_update_applied(
            &ConfigUpdateResult::GroupActionWithDocument(1, None)
        ));
    }

    /// What the update's wait established reaches the caller whole. A group action still open
    /// changed nothing, so no contract is fetched after it.
    #[tokio::test]
    async fn should_return_the_evidence_of_a_config_updates_wait_beside_its_outcome() {
        let wallet = wallet_with_signing_keys().await;

        let written = wallet
            .identity()
            .settle_config_update(
                Identifier::from([7; 32]),
                3,
                WriteStep::TokenConfigUpdate,
                full_wait(ConfigUpdateResult::GroupActionWithDocument(1, None)),
            )
            .await;

        assert!(matches!(written.value, TokenConfigUpdateOutcome::Pending));
        assert_eq!(
            written.evidence,
            WriteEvidence::waited(WriteStep::TokenConfigUpdate, full_wait(()))
        );
    }

    fn at(height: u64) -> ResponseMetadata {
        ResponseMetadata {
            height,
            ..Default::default()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_return_the_first_answer_from_the_confirming_block_or_later() {
        let calls = AtomicU32::new(0);
        let fetched = refetch_at_or_after(100, 3, 3, Duration::from_secs(2), || {
            let n = calls.fetch_add(1, Ordering::SeqCst);
            async move { Ok((Some(contract_at(3)), at(99 + u64::from(n)))) }
        })
        .await
        .expect("the second fetch answers from block 100");
        assert_eq!(fetched.0.version(), 3);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn should_refuse_a_newer_revision_proved_before_the_update() {
        let calls = AtomicU32::new(0);
        let failure = refetch_at_or_after(100, 3, 3, Duration::from_secs(2), || {
            calls.fetch_add(1, Ordering::SeqCst);
            async { Ok((Some(contract_at(3)), at(99))) }
        })
        .await
        .unwrap_err();
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert!(failure.contains("before block 100"), "{failure}");
    }

    #[tokio::test(start_paused = true)]
    async fn should_refuse_an_older_version_even_from_a_later_block() {
        let failure = refetch_at_or_after(100, 3, 3, Duration::from_secs(2), || async {
            Ok((Some(contract_at(2)), at(101)))
        })
        .await
        .unwrap_err();
        assert!(failure.contains("older than version 3"), "{failure}");
    }

    #[tokio::test(start_paused = true)]
    async fn should_stop_at_once_on_an_error_another_fetch_cannot_fix() {
        let calls = AtomicU32::new(0);
        let failure = refetch_at_or_after(100, 3, 3, Duration::from_secs(2), || {
            calls.fetch_add(1, Ordering::SeqCst);
            async { Err(dash_sdk::Error::Generic("the SDK is closed".to_string())) }
        })
        .await
        .unwrap_err();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(failure.contains("the SDK is closed"), "{failure}");
    }

    #[tokio::test(start_paused = true)]
    async fn should_try_again_after_a_retriable_error() {
        let calls = AtomicU32::new(0);
        let fetched = refetch_at_or_after(100, 3, 3, Duration::from_secs(2), || {
            let n = calls.fetch_add(1, Ordering::SeqCst);
            async move {
                if n == 0 {
                    Err(dash_sdk::Error::TimeoutReached(
                        Duration::from_secs(1),
                        "first try".to_string(),
                    ))
                } else {
                    Ok((Some(contract_at(3)), at(100)))
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(fetched.0.version(), 3);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
