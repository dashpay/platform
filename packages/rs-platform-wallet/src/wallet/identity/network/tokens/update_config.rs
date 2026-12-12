//! Token update-config — applies a `TokenConfigurationChangeItem` mutation to
//! a token's on-contract config, optionally refetching the updated contract.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use dash_sdk::dapi_client::CanRetry;
use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::tokens::builders::config_update::TokenConfigUpdateTransitionBuilder;
use dash_sdk::platform::tokens::transitions::ConfigUpdateResult;
use dash_sdk::platform::Fetch;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
use dpp::data_contract::{DataContract, DataContractWithSerialization, TokenContractPosition};
use dpp::group::GroupStateTransitionInfoStatus;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::IdentityWallet;

use super::helpers::{apply_token_builder_opts, check_token_signing_key, execute_token_external};

const CONFIG_UPDATE_REFRESH_ATTEMPTS: u32 = 3;
const CONFIG_UPDATE_REFRESH_DELAY: Duration = Duration::from_secs(2);

/// Outcome of a token configuration update, plus the refreshed contract when applied.
#[derive(Debug, Clone)]
pub enum TokenConfigUpdateOutcome {
    /// Group action still awaiting signatures; contract is unchanged.
    Pending,
    /// Update applied and refetched at or after the confirming block height.
    Applied {
        contract: DataContract,
        serialization: Vec<u8>,
    },
    /// Update applied, but refetch could not obtain the updated contract.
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

enum RefetchFailure {
    Lagging(String),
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
                    "the node answered from block {}, before block {confirmed_height} that confirmed the update",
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
    /// Update config with a caller-supplied signer + key.
    #[allow(clippy::too_many_arguments)]
    pub async fn token_update_config_with_signer<S: Signer<IdentityPublicKey>>(
        &self,
        data_contract: Arc<DataContract>,
        token_position: TokenContractPosition,
        identity_id: Identifier,
        config_change: TokenConfigurationChangeItem,
        signing_key: &IdentityPublicKey,
        signer: &S,
        public_note: Option<String>,
        group_info: Option<GroupStateTransitionInfoStatus>,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<ConfigUpdateResult, dash_sdk::Error> {
        self.token_update_config_with_metadata(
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
        .map(|(result, _)| result)
    }

    #[allow(clippy::too_many_arguments)]
    async fn token_update_config_with_metadata<S: Signer<IdentityPublicKey>>(
        &self,
        data_contract: Arc<DataContract>,
        token_position: TokenContractPosition,
        identity_id: Identifier,
        config_change: TokenConfigurationChangeItem,
        signing_key: &IdentityPublicKey,
        signer: &S,
        public_note: Option<String>,
        group_info: Option<GroupStateTransitionInfoStatus>,
        options: Option<StateTransitionCreationOptions>,
    ) -> Result<(ConfigUpdateResult, ResponseMetadata), dash_sdk::Error> {
        check_token_signing_key(
            signing_key,
            signer,
            &data_contract,
            token_position,
            TokenTransitionActionType::ConfigUpdate,
        )?;
        let builder = apply_token_builder_opts!(
            TokenConfigUpdateTransitionBuilder::new(
                data_contract,
                token_position,
                identity_id,
                config_change,
            ),
            note: public_note,
            group: group_info,
            opts: options
        );
        self.sdk
            .token_update_contract_token_configuration_with_metadata(builder, signing_key, signer)
            .await
    }

    /// Update config with an external signer. Contract fetched internally.
    #[allow(clippy::too_many_arguments)]
    pub async fn token_update_config_with_external_signer<S: Signer<IdentityPublicKey>>(
        &self,
        identity_id: Identifier,
        token_contract_id: Identifier,
        token_position: TokenContractPosition,
        config_change: TokenConfigurationChangeItem,
        public_note: Option<String>,
        group_info: Option<GroupStateTransitionInfoStatus>,
        signer: &S,
    ) -> Result<ConfigUpdateResult, PlatformWalletError> {
        execute_token_external!(
            self,
            contract_id: token_contract_id,
            actor_id: identity_id,
            position: token_position,
            action: TokenTransitionActionType::ConfigUpdate,
            op_name: "config update",
            signer: signer,
            refs: (config_change, public_note),
            call: |dc, signing_key, witness| self.token_update_config_with_signer(
                dc, token_position, identity_id, config_change.clone(), &signing_key, witness,
                public_note.clone(), group_info, None,
            )
        )
    }

    /// Update config with an external signer, then refetch the updated contract
    /// when the update was applied.
    #[allow(clippy::too_many_arguments)]
    pub async fn token_update_config_and_refresh_with_external_signer<
        S: Signer<IdentityPublicKey>,
    >(
        &self,
        identity_id: Identifier,
        token_contract_id: Identifier,
        token_position: TokenContractPosition,
        config_change: TokenConfigurationChangeItem,
        public_note: Option<String>,
        group_info: Option<GroupStateTransitionInfoStatus>,
        signer: &S,
    ) -> Result<TokenConfigUpdateOutcome, PlatformWalletError> {
        let data_contract = self.token_fetch_data_contract(token_contract_id).await?;
        let minimum_version = data_contract.version().saturating_add(1);
        let (result, metadata) = execute_token_external!(
            self,
            contract: data_contract,
            contract_id: token_contract_id,
            actor_id: identity_id,
            position: token_position,
            action: TokenTransitionActionType::ConfigUpdate,
            op_name: "config update",
            signer: signer,
            refs: (config_change, public_note),
            call: |dc, signing_key, witness| self.token_update_config_with_metadata(
                dc, token_position, identity_id, config_change.clone(), &signing_key, witness,
                public_note.clone(), group_info, None,
            )
        )?;

        if !config_update_applied(&result) {
            return Ok(TokenConfigUpdateOutcome::Pending);
        }

        let refreshed = refetch_at_or_after(
            metadata.height,
            minimum_version,
            CONFIG_UPDATE_REFRESH_ATTEMPTS,
            CONFIG_UPDATE_REFRESH_DELAY,
            || {
                DataContractWithSerialization::fetch_with_metadata(
                    &self.sdk,
                    token_contract_id,
                    None,
                )
            },
        )
        .await;
        Ok(match refreshed {
            Ok((contract, serialization)) => {
                self.register_contract_arc(Arc::new(contract.clone()));
                TokenConfigUpdateOutcome::Applied {
                    contract,
                    serialization,
                }
            }
            Err(reason) => TokenConfigUpdateOutcome::AppliedNotRefreshed {
                minimum_version,
                reason,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use dpp::data_contract::accessors::v0::DataContractV0Setters;
    use dpp::document::{Document, DocumentV0};
    use dpp::tests::fixtures::get_data_contract_fixture;
    use dpp::version::PlatformVersion;

    use super::*;

    fn contract_at(version: u32) -> DataContractWithSerialization {
        let mut contract =
            get_data_contract_fixture(None, 0, PlatformVersion::latest().protocol_version)
                .data_contract_owned();
        contract.set_version(version);
        (contract, vec![version as u8])
    }

    fn at(height: u64) -> ResponseMetadata {
        ResponseMetadata {
            height,
            ..Default::default()
        }
    }

    #[test]
    fn should_classify_applied_and_pending_config_updates() {
        let doc = Document::V0(DocumentV0::default());
        assert!(config_update_applied(&ConfigUpdateResult::Document(
            doc.clone()
        )));
        assert!(config_update_applied(
            &ConfigUpdateResult::GroupActionWithDocument(2, Some(doc))
        ));
        assert!(!config_update_applied(
            &ConfigUpdateResult::GroupActionWithDocument(1, None)
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn should_return_the_first_answer_from_the_confirming_block_or_later() {
        let calls = AtomicU32::new(0);
        let fetched = refetch_at_or_after(100, 3, 3, Duration::from_secs(2), || {
            let n = calls.fetch_add(1, Ordering::SeqCst);
            async move { Ok((Some(contract_at(3)), at(99 + u64::from(n)))) }
        })
        .await
        .expect("second fetch answers from block 100");
        assert_eq!(fetched.0.version(), 3);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn should_refuse_lagging_or_older_contract_and_retry_retriable_errors() {
        let calls = AtomicU32::new(0);
        let err = refetch_at_or_after(100, 3, 3, Duration::from_secs(2), || {
            calls.fetch_add(1, Ordering::SeqCst);
            async { Ok((Some(contract_at(3)), at(99))) }
        })
        .await
        .unwrap_err();
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert!(err.contains("before block 100"), "{err}");

        let err = refetch_at_or_after(100, 3, 3, Duration::from_secs(2), || async {
            Ok((Some(contract_at(2)), at(101)))
        })
        .await
        .unwrap_err();
        assert!(err.contains("older than version 3"), "{err}");

        let calls = AtomicU32::new(0);
        let err = refetch_at_or_after(100, 3, 3, Duration::from_secs(2), || {
            calls.fetch_add(1, Ordering::SeqCst);
            async { Err(dash_sdk::Error::Generic("the SDK is closed".to_string())) }
        })
        .await
        .unwrap_err();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(err.contains("the SDK is closed"), "{err}");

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
        .expect("retry succeeds");
        assert_eq!(fetched.0.version(), 3);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
