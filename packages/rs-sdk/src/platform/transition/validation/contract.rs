use super::{
    refusal::NetworkRules,
    structure::{consensus_refusal, refusal_on_network},
    LocalValidation,
};
use crate::platform::block_info_from_metadata::block_info_from_metadata;
use crate::platform::transition::put_contract::ensure_private_document_entries_fit;
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::Fetch;
use crate::{Error, Sdk};
use dpp::block::block_info::BlockInfo;
use dpp::dashcore::Network;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::accessors::v1::{DataContractV1Getters, DataContractV1Setters};
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::validate_update::DataContractUpdateValidationMethodsV0;
use dpp::data_contract::{full_validation_is_built_in, DataContract};
use dpp::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::version::PlatformVersion;
use tracing::debug;

pub(crate) fn registration_refusal(
    create: &DataContractCreateTransition,
    platform_version: &PlatformVersion,
) -> Option<Error> {
    if !full_validation_is_built_in(platform_version) {
        return None;
    }
    // Conversion to the transition format can change the schema. Validate the
    // carried form, without guessing creation fields from a future block.
    consensus_refusal((|| {
        let contract = DataContract::try_from_platform_versioned(
            create.data_contract().clone(),
            true,
            &mut vec![],
            platform_version,
        )?;
        contract.ensure_private_document_limits(platform_version)?;
        contract.ensure_compiled_size(&mut vec![], platform_version)?;
        contract.validate_no_transient_summed_property(platform_version)?;
        contract.validate_distinct_index_properties(platform_version)?;
        contract.validate_gained_requirements(None, platform_version)
    })())
}

/// Why the network would refuse an update of the contract proved at `proved_at`.
/// A later version may follow an update still in flight, so it is left to the network.
pub fn contract_update_refusal(
    stored: &DataContract,
    updated: &DataContract,
    proved_at: &BlockInfo,
    platform_version: &PlatformVersion,
) -> Option<Error> {
    contract_update_refusal_on_network(stored, updated, proved_at, None, platform_version)
}

fn contract_update_refusal_on_network(
    stored: &DataContract,
    updated: &DataContract,
    proved_at: &BlockInfo,
    network: Option<Network>,
    platform_version: &PlatformVersion,
) -> Option<Error> {
    if !full_validation_is_built_in(platform_version)
        || updated.version() > stored.version().checked_add(1)?
    {
        return None;
    }
    consensus_refusal((|| {
        let carried = DataContractInSerializationFormat::try_from_data_contract_for_transition(
            updated,
            platform_version,
        )?;
        let mut rebuilt = DataContract::try_from_platform_versioned(
            carried,
            true,
            &mut vec![],
            platform_version,
        )?;
        rebuilt.ensure_private_document_limits(platform_version)?;
        rebuilt.validate_no_transient_summed_property(platform_version)?;
        rebuilt.validate_distinct_index_properties(platform_version)?;
        let result = stored.validate_update(&rebuilt, proved_at, platform_version)?;
        if !result.is_valid() {
            return Ok(result);
        }

        // The including block cannot precede the proof. Its fields can only
        // take as much space or more in the compiled contract.
        rebuilt.set_updated_at(Some(proved_at.time_ms));
        rebuilt.set_updated_at_epoch(Some(proved_at.epoch.index));
        rebuilt.set_updated_at_block_height(Some(proved_at.height));
        rebuilt.set_created_at(stored.created_at());
        rebuilt.set_created_at_epoch(stored.created_at_epoch());
        rebuilt.set_created_at_block_height(stored.created_at_block_height());
        rebuilt.validate_compiled_size(&mut vec![], platform_version)
    })())
    .or_else(|| {
        // Only the proved contract tells us which tokens are new. Older tokens
        // may predate the rules for a distribution interval on this network.
        refusal_on_network(network, |network| {
            consensus_refusal(stored.validate_added_tokens(updated, network, platform_version))
        })
    })
}

impl Sdk {
    /// Check a proved update against the network and the version used to build it.
    pub fn proved_contract_update_refusal(
        &self,
        stored: &DataContract,
        updated: &DataContract,
        proved_at: &BlockInfo,
        platform_version: &PlatformVersion,
    ) -> Option<Error> {
        self.network_refusal(platform_version, |version| {
            contract_update_refusal_on_network(
                stored,
                updated,
                proved_at,
                self.validation_network(),
                version,
            )
        })
    }

    /// Check a contract update against a single proved read. The SDK's private
    /// entry size rule applies independently of optional consensus checks.
    pub async fn ensure_contract_update_valid(
        &self,
        updated: &DataContract,
        settings: Option<PutSettings>,
    ) -> Result<(), Error> {
        let seen = self.last_seen_height();
        let skipped = settings.is_some_and(|s| s.local_validation == LocalValidation::Skipped);
        let private = updated
            .document_types()
            .values()
            .any(|ty| ty.private_document().is_some());
        if skipped && !private {
            return Ok(());
        }
        let (stored, metadata) =
            match DataContract::fetch_with_metadata(self, updated.id(), settings.map(Into::into))
                .await
            {
                Ok(read) => read,
                Err(error) if private => return Err(error),
                Err(error) => {
                    debug!(contract_id = %updated.id(), %error, "Update not checked locally");
                    return Ok(());
                }
            };
        // Even a lagging node can establish that a private type is unchanged.
        ensure_private_document_entries_fit(updated, stored.as_ref())?;
        let Some(stored) = stored else { return Ok(()) };
        if skipped || metadata.height < seen {
            return Ok(());
        }
        let Some(network) = PlatformVersion::get_optional(metadata.protocol_version) else {
            return Ok(());
        };
        let block = match block_info_from_metadata(&metadata) {
            Ok(block) => block,
            Err(error) => {
                debug!(contract_id = %updated.id(), %error, "Update not checked locally");
                return Ok(());
            }
        };
        self.proved_contract_update_refusal(&stored, updated, &block, network)
            .map_or(Ok(()), Err)
    }

    /// What `judge` refuses under the rules of `network`, unless this SDK's own version, which
    /// builds the transition, accepts it.
    pub fn network_refusal(
        &self,
        network: &PlatformVersion,
        judge: impl Fn(&PlatformVersion) -> Option<Error>,
    ) -> Option<Error> {
        let refusal = judge(network)?;
        let local = self.version();
        if local.protocol_version != network.protocol_version && judge(local).is_none() {
            return None;
        }
        Some(refusal)
    }
}
