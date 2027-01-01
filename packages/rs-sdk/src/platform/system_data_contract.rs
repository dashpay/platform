//! Resolving a system data contract for the helpers built on one (DPNS, DashPay, moderation
//! charters), and any data contract the context provider should hold to verify a proof.

use crate::platform::{DataContract, Fetch, Identifier};
use crate::sdk::MetadataArrival;
use crate::sync::retry;
use crate::{Error, Sdk};
use dash_context_provider::{ContextProvider, ContextProviderError};
use dpp::version::ProtocolVersion;
use rs_dapi_client::{
    Address, ExecutionError, ExecutionResponse, ExecutionResult, IntoInner, RequestSettings,
};
use std::collections::BTreeSet;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

impl Sdk {
    /// Fails unless the network runs `initial_protocol_version` or later, the version
    /// `feature` exists from.
    ///
    /// An unpinned SDK starts mainnet and testnet at 13 and only learns a newer version from a
    /// verified response, so below `initial_protocol_version` the SDK first learns the
    /// network's version; a network still below it does not have the feature.
    pub(crate) async fn require_protocol_version(
        &self,
        initial_protocol_version: ProtocolVersion,
        feature: &str,
    ) -> Result<(), Error> {
        if self.protocol_version_number() < initial_protocol_version {
            let version = self.refresh_protocol_version().await?;
            if version < initial_protocol_version {
                return Err(Error::Generic(format!(
                    "{feature} exists from protocol version {initial_protocol_version}; the SDK \
                     runs protocol version {version}"
                )));
            }
        }
        Ok(())
    }

    /// The system data contract `contract_id`, from the context provider when it holds it at
    /// the SDK's protocol version, fetched and proved otherwise. `None` when the network has no
    /// such contract. A fetched contract is registered with the context provider, so the proof
    /// confirming a transition built against it can be verified.
    ///
    /// Registration uses the provider captured before the fetch and is skipped if a
    /// replacement is observed afterward. A concurrent [`Sdk::set_context_provider`] never
    /// redirects registration to the replacement.
    ///
    /// Limitation: a registered contract is sticky. A provider that checks its id-keyed cache
    /// first keeps returning the registered generation after a protocol upgrade (e.g. DashPay
    /// v1 registered at protocol version 13 still served at 14, without v2's fields), and the
    /// cached generation is not checked against the SDK's protocol version. If a concurrent
    /// request registers a newer contract while this fetch is pending, the provider may keep
    /// that one while this method returns the older snapshot it fetched.
    pub async fn fetch_system_data_contract(
        &self,
        contract_id: Identifier,
    ) -> Result<Option<Arc<DataContract>>, Error> {
        self.held_or_fetched_data_contract(contract_id, None).await
    }

    /// The data contract `contract_id`, from the context provider when it holds it, fetched
    /// and proved under `request_settings` otherwise, and then registered with the provider
    /// as [`Sdk::fetch_system_data_contract`] registers a system contract, with the same
    /// limitations. `None` when the network has no such contract.
    pub(crate) async fn held_or_fetched_data_contract(
        &self,
        contract_id: Identifier,
        request_settings: Option<RequestSettings>,
    ) -> Result<Option<Arc<DataContract>>, Error> {
        let provider = self.context_provider_arc();
        if let Some(contract) = provider.get_data_contract(&contract_id, self.version())? {
            return Ok(Some(contract));
        }
        let (contract, _) =
            DataContract::fetch_with_metadata(self, contract_id, request_settings).await?;
        let contract = contract.map(Arc::new);
        // Each `set_context_provider` installs a new `Arc`, so an unchanged pointer means the
        // fetch verified with `provider`.
        if let Some(contract) = &contract {
            if Arc::ptr_eq(&provider, &self.context_provider_arc()) {
                provider.register_data_contract(Arc::clone(contract));
            }
        }
        Ok(contract)
    }

    /// Run `attempt`, an attempt of a request whose answer is verified as a proof, in the SDK's
    /// retry loop ([`retry`]) under `retry_settings`, and give the context provider the data
    /// contracts the answer is verified with when it holds no copy of them.
    ///
    /// An answer that needs such a contract fails as
    /// [`ContextProviderError::DataContractsNotHeld`], and `attempt` keeps it
    /// ([`UnreadAnswer`]). Within the same attempt the contracts are then fetched and proved
    /// under `request_settings` and registered with the provider
    /// ([`Sdk::held_or_fetched_data_contract`]), and `attempt` verifies the answer it kept: no
    /// node is asked a second time. To the loop this is one attempt that ended as the answer
    /// did, so a wrong answer bans its node, and the retries and what the earlier attempts
    /// came to count as they do for any request.
    ///
    /// Two outcomes are not the loop's to weigh, and end it without touching a node:
    /// * the kept answer verifies. It was sent before the contracts were fetched, so it does
    ///   not lift a ban its node got since;
    /// * a contract cannot be had. The error is that of its own fetch, or
    ///   [`Error::MissingDependency`] when the network proves the contract absent, and no
    ///   fault of the node that answered the request.
    ///
    /// A contract fetched already for this request is not fetched again: when the provider
    /// still does not hold it, as one that keeps no contracts does not, the gap is returned,
    /// which bans no node and asks no other.
    pub(crate) async fn retry_with_data_contracts_held<T, Fut>(
        &self,
        request_settings: Option<RequestSettings>,
        retry_settings: RequestSettings,
        attempt: impl Fn(RequestSettings) -> Fut,
    ) -> Result<T, Error>
    where
        T: Send,
        Fut: Future<Output = ExecutionResult<T, Error>>,
    {
        let attempt = &attempt;
        let fetched = &Mutex::new(BTreeSet::new());
        // The outcome that is not the loop's to weigh. The gap is what the loop is given then:
        // it is not retried and bans no node.
        let settled = &Mutex::new(None);
        let settle = |outcome| {
            *settled.lock().unwrap_or_else(PoisonError::into_inner) = Some(outcome);
        };
        let attempt_with_contracts = |settings: RequestSettings| async move {
            let mut waited_for = None;
            loop {
                let gap = match (attempt(settings).await, waited_for) {
                    (Ok(response), Some(gap)) => {
                        settle(Ok(response.into_inner()));
                        return Err(gap);
                    }
                    (Err(error), _) if contracts_not_held(&error.inner).is_some() => error,
                    (result, _) => return result,
                };
                let missing: Vec<Identifier> = {
                    let mut fetched = fetched.lock().unwrap_or_else(PoisonError::into_inner);
                    contracts_not_held(&gap.inner)
                        .unwrap_or_default()
                        .iter()
                        .copied()
                        .filter(|contract_id| fetched.insert(*contract_id))
                        .collect()
                };
                if missing.is_empty() {
                    return Err(gap);
                }
                // Boxed: a wait is awaited deep inside the wallet's operations, whose stack is
                // small.
                if let Err(error) =
                    Box::pin(self.hold_data_contracts(missing, request_settings)).await
                {
                    settle(Err(error));
                    return Err(gap);
                }
                waited_for = Some(gap);
            }
        };
        let result = Box::pin(retry(
            self.address_list(),
            retry_settings,
            attempt_with_contracts,
        ))
        .await;
        let outcome = settled
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        outcome.unwrap_or_else(|| result.into_inner())
    }

    /// Fetch each of `contract_ids` the context provider does not hold and register it there
    /// ([`Sdk::held_or_fetched_data_contract`]). Fails with [`Error::MissingDependency`] when
    /// the network has no such contract.
    async fn hold_data_contracts(
        &self,
        contract_ids: Vec<Identifier>,
        request_settings: Option<RequestSettings>,
    ) -> Result<(), Error> {
        for contract_id in contract_ids {
            tracing::debug!(
                %contract_id,
                "fetching a data contract the context provider does not hold, to verify an answer"
            );
            self.held_or_fetched_data_contract(contract_id, request_settings)
                .await?
                .ok_or_else(|| {
                    Error::MissingDependency("data contract".to_string(), format!("{contract_id}"))
                })?;
        }
        Ok(())
    }
}

/// The data contracts an answer could not be verified without, when that is how it failed.
fn contracts_not_held(error: &Error) -> Option<&[Identifier]> {
    match error {
        Error::ContextProviderError(ContextProviderError::DataContractsNotHeld {
            contract_ids,
        }) => Some(contract_ids),
        _ => None,
    }
}

/// The answer a request could not verify for want of a data contract, kept so that the same
/// answer is verified once the context provider holds the contract
/// ([`Sdk::retry_with_data_contracts_held`]).
///
/// Asking again would not do. Another node may answer, and the first one would never be judged
/// for what it sent; and the answer of a wait can hold the state around the transition's block,
/// which a node that did not watch for the transition cannot give later. The answer keeps the
/// node that sent it, and is judged as fresh as it was when it arrived.
pub(crate) struct UnreadAnswer<R>(Mutex<Option<(ExecutionResponse<R>, MetadataArrival)>>);

impl<R> UnreadAnswer<R> {
    pub(crate) fn new() -> Self {
        Self(Mutex::new(None))
    }

    /// The answer kept, which is then kept no more, or the one `ask` gets, as it arrives.
    pub(crate) async fn take_or_ask(
        &self,
        sdk: &Sdk,
        ask: impl Future<Output = ExecutionResult<R, Error>>,
    ) -> Result<(ExecutionResponse<R>, MetadataArrival), ExecutionError<Error>> {
        if let Some(kept) = self.slot().take() {
            return Ok(kept);
        }
        let response = ask.await?;
        Ok((response, sdk.metadata_arrival()))
    }

    /// Keep `response` when `error` says that only data contracts the context provider does not
    /// hold kept it from being verified. `address` sent it after `retries` requests that
    /// failed, and it arrived at `arrival`.
    pub(crate) fn keep_if_unread(
        &self,
        error: &Error,
        address: &Address,
        retries: usize,
        response: &R,
        arrival: MetadataArrival,
    ) where
        R: Clone,
    {
        if contracts_not_held(error).is_some() {
            *self.slot() = Some((
                ExecutionResponse {
                    inner: response.clone(),
                    address: address.clone(),
                    retries,
                },
                arrival,
            ));
        }
    }

    fn slot(&self) -> MutexGuard<'_, Option<(ExecutionResponse<R>, MetadataArrival)>> {
        // Nothing panics while the lock is held, and an answer is whole or absent.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::platform::DataContract;
    use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
    use dpp::identity::SecurityLevel;
    use dpp::platform_value::Value;
    use dpp::version::{PlatformVersion, TryFromPlatformVersioned};
    #[cfg(feature = "mocks")]
    use {
        crate::SdkBuilder,
        dash_context_provider::{ContextProvider, ContextProviderError},
        dpp::data_contract::accessors::v0::DataContractV0Getters,
        dpp::data_contract::TokenConfiguration,
        dpp::prelude::{CoreBlockHeight, Identifier},
        dpp::system_data_contracts::{load_system_data_contract, SystemDataContract},
        std::sync::{Arc, Mutex},
    };

    /// `contract` with its `document_type_name` type requiring a `level` key to sign: a contract
    /// an upgrade could store in place of the one the SDK bundles.
    pub(crate) fn with_document_security_level(
        contract: DataContract,
        document_type_name: &str,
        level: SecurityLevel,
    ) -> DataContract {
        let platform_version = PlatformVersion::latest();
        let mut format = DataContractInSerializationFormat::try_from_platform_versioned(
            contract,
            platform_version,
        )
        .expect("the serialization format")
        .into_schema_form();
        format
            .document_schemas_mut()
            .expect("the schema form")
            .get_mut(document_type_name)
            .expect("the document type's schema")
            .set_value("signatureSecurityLevelRequirement", Value::U8(level as u8))
            .expect("the schema is a map");
        DataContract::try_from_platform_versioned(format, true, &mut vec![], platform_version)
            .expect("a valid contract")
    }

    /// A provider that records the contracts registered with it and, the first time it is
    /// asked for a contract, runs `on_lookup`: the hook that swaps the SDK's provider while
    /// a fetch is in flight.
    #[cfg(feature = "mocks")]
    #[derive(Default)]
    struct Recording {
        registered: Mutex<Vec<Arc<DataContract>>>,
        on_lookup: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    #[cfg(feature = "mocks")]
    impl ContextProvider for Recording {
        fn get_data_contract(
            &self,
            _id: &Identifier,
            _platform_version: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            if let Some(hook) = self.on_lookup.lock().expect("hook lock").take() {
                hook();
            }
            Ok(None)
        }

        fn get_token_configuration(
            &self,
            _token_id: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            Ok(None)
        }

        fn get_quorum_public_key(
            &self,
            _quorum_type: u32,
            _quorum_hash: [u8; 32],
            _core_chain_locked_height: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            Err(ContextProviderError::InvalidQuorum(
                "no quorum in this test".to_string(),
            ))
        }

        fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
            Ok(1)
        }

        fn register_data_contract(&self, contract: Arc<DataContract>) {
            self.registered.lock().expect("the lock").push(contract);
        }
    }

    /// A provider set with `Sdk::set_context_provider` while a system contract fetch is in
    /// flight receives nothing it did not verify itself, and the provider the fetch started
    /// with, no longer installed, is not written to either.
    #[cfg(feature = "mocks")]
    #[tokio::test]
    async fn should_register_a_fetched_contract_only_with_the_provider_still_installed() {
        let started_with = Arc::new(Recording::default());
        let mut sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .with_context_provider(Arc::clone(&started_with))
            .build()
            .expect("the mock SDK builds");
        let replacement = Arc::new(Recording::default());
        let setter = sdk.clone();
        let installed = Arc::clone(&replacement);
        *started_with.on_lookup.lock().expect("hook lock") = Some(Box::new(move || {
            setter
                .set_context_provider(installed)
                .expect("the replacement states no requirements");
        }));
        let stored = load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
            .expect("the DPNS contract loads");
        sdk.mock()
            .expect_fetch(stored.id(), Some(stored.clone()))
            .await
            .expect("the DPNS fetch is expected");

        let fetched = sdk
            .fetch_system_data_contract(stored.id())
            .await
            .expect("the fetch succeeds")
            .expect("the contract exists");

        assert_eq!(fetched.id(), stored.id());
        assert!(
            replacement.registered.lock().expect("the lock").is_empty(),
            "the replacement did not verify the fetched contract"
        );
        assert!(
            started_with.registered.lock().expect("the lock").is_empty(),
            "the provider the fetch started with is no longer installed"
        );
    }
}
