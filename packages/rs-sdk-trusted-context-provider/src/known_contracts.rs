//! The rules of the known-contract caches the local resolver and the verified
//! provider keep.

use std::collections::HashMap;
use std::sync::Arc;

use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::TokenConfiguration;
use dpp::prelude::{DataContract, Identifier};

/// Hold `contract` under its id, unless the contract held there has a higher version. A
/// registration that waited on its fetch, or a hydration from a cache saved earlier, must not
/// put an older contract back over one another operation promoted meanwhile: a page that
/// operation verified against the newer one would be checked against the older one next. An
/// equal version replaces the held body.
pub(crate) fn hold_unless_newer_held(
    known: &mut HashMap<Identifier, Arc<DataContract>>,
    contract: Arc<DataContract>,
) {
    let id = contract.id();
    if known
        .get(&id)
        .is_some_and(|held| held.version() > contract.version())
    {
        return;
    }
    known.insert(id, contract);
}

/// The configuration of the token `token_id` in the held contract that defines it, if one
/// does. A token's id is derived from its contract's id and its position there, so at most
/// one contract defines it, and the configuration is the one of the version held: the SDK
/// registers the contract of a token whose proof it reads with that token's configuration.
pub(crate) fn held_token_configuration(
    known: &HashMap<Identifier, Arc<DataContract>>,
    token_id: &Identifier,
) -> Option<TokenConfiguration> {
    known.values().find_map(|contract| {
        contract
            .tokens()
            .iter()
            .find_map(|(position, configuration)| {
                (contract.token_id(*position).as_ref() == Some(token_id))
                    .then(|| configuration.clone())
            })
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use dash_context_provider::ContractSource;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contract::accessors::v1::{DataContractV1Getters, DataContractV1Setters};
    use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
    use dpp::data_contract::config::DataContractConfig;
    use dpp::data_contract::v1::DataContractV1;
    use dpp::data_contract::TokenConfiguration;
    use dpp::prelude::{DataContract, Identifier};
    use dpp::version::PlatformVersion;

    use crate::LocalContextResolver;

    /// A contract with no document type and one token, at position 1.
    fn token_contract(configuration: TokenConfiguration) -> DataContract {
        let mut contract = DataContract::V1(DataContractV1 {
            id: Identifier::from([0x41; 32]),
            version: 1,
            owner_id: Identifier::from([0x42; 32]),
            document_types: BTreeMap::new(),
            config: DataContractConfig::default_for_version(PlatformVersion::latest())
                .expect("a default config"),
            schema_defs: None,
            created_at: None,
            updated_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            created_at_epoch: None,
            updated_at_epoch: None,
            groups: BTreeMap::new(),
            tokens: BTreeMap::new(),
            keywords: vec![],
            description: None,
        });
        contract.add_token(1, configuration);
        contract
    }

    /// The trusted, adaptive and SPV providers of the mobile SDKs read token configurations
    /// from the resolver. The SDK gives them the contract of a token whose last claim it
    /// reads, so a contract registered with the resolver answers for its tokens, and a
    /// contract preloaded into it too.
    #[test]
    fn should_serve_the_token_configuration_of_a_registered_contract() {
        let configuration =
            TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
        let contract = token_contract(configuration.clone());
        let token_id = contract.token_id(1).expect("the token's id");

        let resolver = LocalContextResolver::new();
        assert!(resolver.token_configuration(&token_id).is_none());
        resolver.register_data_contract(Arc::new(contract.clone()));
        assert_eq!(
            resolver.token_configuration(&token_id),
            Some(configuration.clone())
        );
        assert_eq!(
            ContractSource::get_token_configuration(&resolver, &token_id).expect("a lookup"),
            Some(configuration.clone())
        );
        assert!(
            resolver.token_configuration(&contract.id()).is_none(),
            "only the token's own id answers"
        );

        let preloaded = LocalContextResolver::new();
        preloaded.add_known_contracts(vec![contract]);
        assert_eq!(
            preloaded.token_configuration(&token_id),
            Some(configuration)
        );
    }
}
