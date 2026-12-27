//! Fetching an identity's last claim of a token's perpetual distribution.
//!
//! The proof of a last claim is read with the token's distribution type, which the context
//! provider answers from the token's configuration. So before the claim is asked for, a
//! provider that does not hold that configuration is given the token's contract, proved: the
//! caller does not have to load the contract first.

use crate::platform::fetch::fetch_proved;
use crate::platform::{Fetch, Query};
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::get_token_perpetual_distribution_last_claim_request::Version;
use dapi_grpc::platform::v0::{
    GetTokenPerpetualDistributionLastClaimRequest, Proof, ResponseMetadata,
};
use dash_context_provider::ContextProvider;
use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Getters;
use dpp::data_contract::associated_token::token_perpetual_distribution::reward_distribution_moment::RewardDistributionMoment;
use dpp::data_contract::TokenConfiguration;
use dpp::prelude::Identifier;
use dpp::tokens::contract_info::v0::TokenContractInfoV0Accessors;
use dpp::tokens::contract_info::TokenContractInfo;
use rs_dapi_client::RequestSettings;

/// Fetch an identity's last claim of a token's perpetual distribution, with a
/// [`TokenLastClaimQuery`](crate::platform::query::TokenLastClaimQuery). `None` when the
/// identity has not claimed.
///
/// When the context provider does not serve the token's configuration, the token's contract
/// info and contract are fetched and proved first, and the contract registered with the
/// provider, which then serves the configuration. The request is refused before it is sent
/// when it has no version or a token id that is not 32 bytes long, or when the token has no
/// perpetual distribution ([`Error::InvalidRequest`]); when the network has no such token or
/// contract ([`Error::MissingDependency`]); or when the provider keeps no contracts
/// ([`Error::Generic`]).
#[async_trait::async_trait]
impl Fetch for RewardDistributionMoment {
    type Query = GetTokenPerpetualDistributionLastClaimRequest;
    type Request = GetTokenPerpetualDistributionLastClaimRequest;

    async fn fetch_with_metadata_and_proof<
        Q: Query<GetTokenPerpetualDistributionLastClaimRequest>,
    >(
        sdk: &Sdk,
        query: Q,
        request_settings: Option<RequestSettings>,
    ) -> Result<(Option<Self>, ResponseMetadata, Proof), Error> {
        let request = query.query(&sdk.query_settings())?;
        let token_id = requested_token_id(&request)?;
        sdk.hold_token_configuration(token_id, request_settings)
            .await?;
        fetch_proved::<Self, Q>(sdk, query, request_settings).await
    }
}

/// The token a last claim request asks about. A request with no version, or with a token id
/// that is not 32 bytes long, is refused: its answer could not be verified. A new request
/// version must say here where its token id is.
fn requested_token_id(
    request: &GetTokenPerpetualDistributionLastClaimRequest,
) -> Result<Identifier, Error> {
    match &request.version {
        Some(Version::V0(v0)) => Identifier::from_bytes(&v0.token_id).map_err(|_| {
            Error::InvalidRequest("a last claim request's token_id must be 32 bytes".to_string())
        }),
        None => Err(Error::InvalidRequest(
            "a last claim request must have a version".to_string(),
        )),
    }
}

impl Sdk {
    /// Make the context provider serve the configuration of the token `token_id`, which the
    /// proof of a last claim is read with: its perpetual distribution's type. A provider that
    /// serves it already is left as it is.
    /// Otherwise the token's contract info is fetched and proved, and then its contract, held
    /// by the provider or fetched, proved and registered with it
    /// ([`Sdk::held_or_fetched_data_contract`]); a provider that holds a contract serves its
    /// tokens' configurations.
    ///
    /// Fails with [`Error::MissingDependency`] when the network has no such token or no
    /// contract of it; with [`Error::Generic`] when the provider does not serve the
    /// configuration even once given the contract, as a provider that keeps no contracts
    /// does; and with [`Error::InvalidRequest`] when the token has no perpetual distribution.
    /// In each case no last claim of the token could be verified.
    async fn hold_token_configuration(
        &self,
        token_id: Identifier,
        request_settings: Option<RequestSettings>,
    ) -> Result<(), Error> {
        let configuration = match self
            .context_provider_arc()
            .get_token_configuration(&token_id)?
        {
            Some(configuration) => configuration,
            None => {
                self.give_provider_token_contract(token_id, request_settings)
                    .await?
            }
        };
        if configuration
            .distribution_rules()
            .perpetual_distribution()
            .is_none()
        {
            return Err(Error::InvalidRequest(format!(
                "token {token_id} has no perpetual distribution, so it has no last claim to read"
            )));
        }
        Ok(())
    }

    /// Give the context provider the contract of the token `token_id`, as
    /// [`Sdk::hold_token_configuration`] describes, and return the token's configuration the
    /// provider then serves.
    async fn give_provider_token_contract(
        &self,
        token_id: Identifier,
        request_settings: Option<RequestSettings>,
    ) -> Result<TokenConfiguration, Error> {
        let (info, _) =
            TokenContractInfo::fetch_with_metadata(self, token_id, request_settings).await?;
        let info = info
            .ok_or_else(|| Error::MissingDependency("token".to_string(), format!("{token_id}")))?;
        let contract_id = info.contract_id();
        if self
            .held_or_fetched_data_contract(contract_id, request_settings)
            .await?
            .is_none()
        {
            return Err(Error::MissingDependency(
                "data contract".to_string(),
                format!("{contract_id}, the contract of token {token_id}"),
            ));
        }
        self.context_provider_arc()
            .get_token_configuration(&token_id)?
            .ok_or_else(|| {
                Error::Generic(format!(
                    "the context provider does not serve the configuration of token {token_id} \
                     once given its contract {contract_id}, so a proof read with it cannot be \
                     verified"
                ))
            })
    }
}

#[cfg(all(test, feature = "mocks"))]
mod tests {
    use super::*;
    use crate::platform::query::TokenLastClaimQuery;
    use crate::SdkBuilder;
    use dash_context_provider::{ContextProviderError, ContractSource, SpvContextProvider};
    use dpp::dashcore::Network;
    use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
    use dpp::data_contract::accessors::v1::{DataContractV1Getters, DataContractV1Setters};
    use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
    use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
    use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::{
        TokenDistributionRulesV0Getters, TokenDistributionRulesV0Setters,
    };
    use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_function::DistributionFunction;
    use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_recipient::TokenDistributionRecipient;
    use dpp::data_contract::associated_token::token_perpetual_distribution::methods::v0::TokenPerpetualDistributionV0Accessors;
    use dpp::data_contract::associated_token::token_perpetual_distribution::reward_distribution_type::RewardDistributionType;
    use dpp::data_contract::associated_token::token_perpetual_distribution::v0::TokenPerpetualDistributionV0;
    use dpp::data_contract::associated_token::token_perpetual_distribution::TokenPerpetualDistribution;
    use dpp::data_contract::{DataContract, TokenConfiguration};
    use dpp::prelude::CoreBlockHeight;
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::tokens::contract_info::v0::TokenContractInfoV0;
    use dpp::version::PlatformVersion;
    use rs_sdk_trusted_context_provider::LocalContextResolver;
    use std::sync::Arc;

    const POSITION: u16 = 0;

    /// Every 10 blocks, 100 tokens to the contract's owner.
    fn block_based() -> RewardDistributionType {
        RewardDistributionType::BlockBasedDistribution {
            interval: 10,
            function: DistributionFunction::FixedAmount { amount: 100 },
        }
    }

    /// A contract with one token, at [`POSITION`], with a block-based perpetual distribution.
    fn token_contract() -> DataContract {
        let mut contract =
            load_system_data_contract(SystemDataContract::DPNS, PlatformVersion::latest())
                .expect("the DPNS contract loads");
        contract.set_id(Identifier::new([0x51; 32]));
        let mut configuration =
            TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
        configuration
            .distribution_rules_mut()
            .set_perpetual_distribution(Some(TokenPerpetualDistribution::V0(
                TokenPerpetualDistributionV0 {
                    distribution_type: block_based(),
                    distribution_recipient: TokenDistributionRecipient::ContractOwner,
                },
            )));
        contract.add_token(POSITION, configuration);
        contract
    }

    /// The provider a mobile SDK builds in strict SPV mode: contracts and token
    /// configurations from a local resolver, nothing registered yet.
    fn mobile_provider() -> (Arc<LocalContextResolver>, SpvContextProvider) {
        let resolver = Arc::new(LocalContextResolver::new());
        let provider = SpvContextProvider::new(
            Arc::clone(&resolver) as Arc<dyn ContractSource>,
            Network::Mainnet,
        );
        (resolver, provider)
    }

    fn last_claim_query(token_id: Identifier) -> TokenLastClaimQuery {
        TokenLastClaimQuery {
            token_id,
            identity_id: Identifier::new([0x52; 32]),
        }
    }

    /// The distribution type the provider reads the last claim with.
    fn served_distribution_type(
        provider: &dyn ContextProvider,
        token_id: &Identifier,
    ) -> Option<RewardDistributionType> {
        provider
            .get_token_configuration(token_id)
            .expect("a lookup")
            .and_then(|configuration| {
                configuration
                    .distribution_rules()
                    .perpetual_distribution()
                    .map(|perpetual| perpetual.distribution_type().clone())
            })
    }

    /// A provider that has never seen the token's contract, as the mobile SDKs' providers had
    /// not, is given it before the claim is read, so the claim's proof can be read with the
    /// token's distribution type. Without that, every last claim failed to verify.
    #[tokio::test]
    async fn should_give_the_provider_the_token_contract_before_reading_the_last_claim() {
        let contract = token_contract();
        let token_id = contract.token_id(POSITION).expect("the token's id");
        let (resolver, provider) = mobile_provider();
        let mut sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .with_context_provider(provider)
            .build()
            .expect("the mock SDK builds");
        let info = TokenContractInfo::V0(TokenContractInfoV0 {
            contract_id: contract.id(),
            token_contract_position: POSITION,
        });
        let claim = RewardDistributionMoment::BlockBasedMoment(815_010);
        sdk.mock()
            .expect_fetch(token_id, Some(info))
            .await
            .expect("the contract info fetch is expected")
            .expect_fetch(contract.id(), Some(contract.clone()))
            .await
            .expect("the contract fetch is expected")
            .expect_fetch(last_claim_query(token_id), Some(claim))
            .await
            .expect("the last claim fetch is expected");

        let fetched = RewardDistributionMoment::fetch(&sdk, last_claim_query(token_id))
            .await
            .expect("the last claim is read");

        assert_eq!(fetched, Some(claim));
        assert!(
            resolver.get_known_contract(&contract.id()).is_some(),
            "the token's contract is registered with the provider"
        );
        assert_eq!(
            served_distribution_type(sdk.context_provider_arc().as_ref(), &token_id),
            Some(block_based())
        );
    }

    /// No claim yet is an answer, not a failure.
    #[tokio::test]
    async fn should_read_no_claim_as_none() {
        let contract = token_contract();
        let token_id = contract.token_id(POSITION).expect("the token's id");
        let (resolver, provider) = mobile_provider();
        resolver.add_known_contract(contract);
        let mut sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .with_context_provider(provider)
            .build()
            .expect("the mock SDK builds");
        sdk.mock()
            .expect_fetch::<RewardDistributionMoment, _>(last_claim_query(token_id), None)
            .await
            .expect("the last claim fetch is expected");

        assert_eq!(
            RewardDistributionMoment::fetch(&sdk, last_claim_query(token_id))
                .await
                .expect("the answer is read"),
            None
        );
    }

    /// A provider that serves the configuration already is asked nothing more: the mock
    /// expects no contract info or contract fetch, and would refuse one.
    #[tokio::test]
    async fn should_fetch_nothing_more_when_the_provider_serves_the_configuration() {
        let contract = token_contract();
        let token_id = contract.token_id(POSITION).expect("the token's id");
        let (resolver, provider) = mobile_provider();
        resolver.add_known_contract(contract);
        let mut sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .with_context_provider(provider)
            .build()
            .expect("the mock SDK builds");
        let claim = RewardDistributionMoment::BlockBasedMoment(42);
        sdk.mock()
            .expect_fetch(last_claim_query(token_id), Some(claim))
            .await
            .expect("the last claim fetch is expected");

        assert_eq!(
            RewardDistributionMoment::fetch(&sdk, last_claim_query(token_id))
                .await
                .expect("the last claim is read"),
            Some(claim)
        );
    }

    /// A token the network does not have is refused as missing, before the claim is asked.
    #[tokio::test]
    async fn should_refuse_a_token_the_network_does_not_have() {
        let token_id = Identifier::new([0x53; 32]);
        let (_, provider) = mobile_provider();
        let mut sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .with_context_provider(provider)
            .build()
            .expect("the mock SDK builds");
        sdk.mock()
            .expect_fetch::<TokenContractInfo, _>(token_id, None)
            .await
            .expect("the contract info fetch is expected");

        let error = RewardDistributionMoment::fetch(&sdk, last_claim_query(token_id))
            .await
            .expect_err("no token, no claim to verify");
        assert!(
            matches!(&error, Error::MissingDependency(what, id) if what == "token" && *id == format!("{token_id}")),
            "unexpected error: {error:?}"
        );
    }

    /// A provider that keeps no contracts cannot serve the configuration even once given the
    /// contract, and the read is refused with that reason before the claim is asked.
    #[tokio::test]
    async fn should_refuse_when_the_provider_keeps_no_contracts() {
        struct KeepsNothing;

        impl ContextProvider for KeepsNothing {
            fn get_data_contract(
                &self,
                _id: &Identifier,
                _platform_version: &PlatformVersion,
            ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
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

            fn get_platform_activation_height(
                &self,
            ) -> Result<CoreBlockHeight, ContextProviderError> {
                Ok(1)
            }
        }

        let contract = token_contract();
        let token_id = contract.token_id(POSITION).expect("the token's id");
        let mut sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .with_context_provider(KeepsNothing)
            .build()
            .expect("the mock SDK builds");
        sdk.mock()
            .expect_fetch(
                token_id,
                Some(TokenContractInfo::V0(TokenContractInfoV0 {
                    contract_id: contract.id(),
                    token_contract_position: POSITION,
                })),
            )
            .await
            .expect("the contract info fetch is expected")
            .expect_fetch(contract.id(), Some(contract.clone()))
            .await
            .expect("the contract fetch is expected");

        let error = RewardDistributionMoment::fetch(&sdk, last_claim_query(token_id))
            .await
            .expect_err("the claim cannot be verified");
        assert!(
            matches!(&error, Error::Generic(message) if message.contains("does not serve the configuration")),
            "unexpected error: {error:?}"
        );
    }

    /// A token whose contract the network does not have is refused as missing, before the
    /// claim is asked: the mock expects no last claim request, and would answer one with a
    /// different error.
    #[tokio::test]
    async fn should_refuse_a_token_whose_contract_the_network_does_not_have() {
        let contract = token_contract();
        let token_id = contract.token_id(POSITION).expect("the token's id");
        let (resolver, provider) = mobile_provider();
        let mut sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .with_context_provider(provider)
            .build()
            .expect("the mock SDK builds");
        sdk.mock()
            .expect_fetch(
                token_id,
                Some(TokenContractInfo::V0(TokenContractInfoV0 {
                    contract_id: contract.id(),
                    token_contract_position: POSITION,
                })),
            )
            .await
            .expect("the contract info fetch is expected")
            .expect_fetch::<DataContract, _>(contract.id(), None)
            .await
            .expect("the contract fetch is expected");

        let error = RewardDistributionMoment::fetch(&sdk, last_claim_query(token_id))
            .await
            .expect_err("no contract, no claim to verify");
        assert!(
            matches!(&error, Error::MissingDependency(what, _) if what == "data contract"),
            "unexpected error: {error:?}"
        );
        assert!(resolver.get_known_contract(&contract.id()).is_none());
    }

    /// A token with no perpetual distribution has no last claim the verifier could read, so
    /// the request is refused as invalid, not sent and retried as a proof failure.
    #[tokio::test]
    async fn should_refuse_a_token_without_a_perpetual_distribution() {
        let mut contract = token_contract();
        contract.add_token(
            POSITION,
            TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive()),
        );
        let token_id = contract.token_id(POSITION).expect("the token's id");
        let (resolver, provider) = mobile_provider();
        resolver.add_known_contract(contract);
        let sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .with_context_provider(provider)
            .build()
            .expect("the mock SDK builds");

        let error = RewardDistributionMoment::fetch(&sdk, last_claim_query(token_id))
            .await
            .expect_err("no perpetual distribution, no claim to read");
        assert!(
            matches!(&error, Error::InvalidRequest(message) if message.contains("no perpetual distribution")),
            "unexpected error: {error:?}"
        );
    }

    /// A request built by hand with no version or a short token id is refused before it is
    /// sent, not answered with a verifier error.
    #[tokio::test]
    async fn should_refuse_a_malformed_request_before_sending_it() {
        use dapi_grpc::platform::v0::get_token_perpetual_distribution_last_claim_request::GetTokenPerpetualDistributionLastClaimRequestV0;

        let (_, provider) = mobile_provider();
        let sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .with_context_provider(provider)
            .build()
            .expect("the mock SDK builds");
        let short_id = GetTokenPerpetualDistributionLastClaimRequest {
            version: Some(Version::V0(
                GetTokenPerpetualDistributionLastClaimRequestV0 {
                    token_id: vec![7; 31],
                    contract_info: None,
                    identity_id: vec![8; 32],
                    prove: true,
                },
            )),
        };
        let no_version = GetTokenPerpetualDistributionLastClaimRequest { version: None };

        for request in [short_id, no_version] {
            let error = RewardDistributionMoment::fetch(&sdk, request)
                .await
                .expect_err("a malformed request is refused");
            assert!(
                matches!(&error, Error::InvalidRequest(_)),
                "unexpected error: {error:?}"
            );
        }
    }
}
