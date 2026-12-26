use crate::{
    context::{CaseContext, HarnessError, WriteKind},
    core::{
        asset_lock::AssetLockKind,
        funding::{SlotOwner, SHARED_CONTRACT_DUFFS},
    },
    fixtures::contracts::nice_documents,
    identity::TestIdentity,
    runner::Fixture,
};
use anyhow::{ensure, Result};
use dash_sdk::platform::{
    transition::{
        broadcast::{BroadcastStateTransition, TypedWaitResult},
        put_contract::PutContractWithWaitResult,
    },
    ContextProvider,
};
use dpp::{
    data_contract::accessors::v0::DataContractV0Getters,
    identity::accessors::IdentityGettersV0,
    prelude::DataContract,
    state_transition::data_contract_update_transition::{
        methods::DataContractUpdateTransitionMethodsV0, DataContractUpdateTransition,
    },
};
use std::sync::Arc;

pub(crate) fn register(provider: &dyn ContextProvider, contract: &DataContract) {
    provider.register_data_contract(Arc::new(contract.clone()));
}

impl CaseContext {
    pub async fn publish_contract(
        &self,
        contract: &DataContract,
        owner: &TestIdentity,
    ) -> Result<DataContract> {
        let sdk = &self.e2e().sdk;
        self.permit_broadcast()?;
        let result = contract
            .put_to_platform_and_wait_for_response_with_wait_result(
                sdk,
                owner.keys[1].0.clone(),
                &owner.signer,
                None,
            )
            .await?;
        self.accept_contract(contract, result, WriteKind::ContractCreate)
    }

    pub async fn update_contract(
        &self,
        contract: &DataContract,
        owner: &TestIdentity,
    ) -> Result<DataContract> {
        let sdk = &self.e2e().sdk;
        let nonce = self
            .next_contract_nonce(owner.identity.id(), contract.id())
            .await?;
        let transition = DataContractUpdateTransition::new_from_data_contract(
            contract.clone(),
            &owner.identity.clone().into_partial_identity_info(),
            1,
            nonce,
            0,
            &owner.signer,
            sdk.version(),
            None,
        )
        .await?;
        self.permit_broadcast()?;
        let result = transition
            .broadcast_and_wait_for_affected_state_with_wait_result(sdk, None)
            .await?;
        self.accept_contract(contract, result, WriteKind::ContractUpdate)
    }

    fn accept_contract(
        &self,
        contract: &DataContract,
        result: TypedWaitResult<DataContract>,
        kind: WriteKind,
    ) -> Result<DataContract> {
        self.accept(&result, kind)?;
        ensure!(
            result.value.id() == contract.id() && result.value.version() == contract.version(),
            "Unexpected contract id or version"
        );
        register(
            self.e2e().sdk.context_provider_arc().as_ref(),
            &result.value,
        );
        Ok(result.value)
    }

    pub async fn shared_documents_contract(&self) -> Result<Arc<DataContract>> {
        if !self
            .case
            .fixtures
            .contains(&Fixture::SharedDocumentsContract)
        {
            return Err(HarnessError(format!(
                "{} did not declare the shared contract",
                self.case.name
            ))
            .into());
        }
        // Cache a failed publication too. The fixture has only one funding slot.
        self.e2e()
            .shared_documents
            .get_or_init(|| async {
                self.create_shared_contract()
                    .await
                    .map(Arc::new)
                    .map_err(|e| format!("Shared contract setup failed: {e:#}"))
            })
            .await
            .clone()
            .map_err(|msg| HarnessError(msg).into())
    }

    async fn create_shared_contract(&self) -> Result<DataContract> {
        let owner = self
            .identity_for(
                SlotOwner::Fixture(Fixture::SharedDocumentsContract),
                SHARED_CONTRACT_DUFFS,
                AssetLockKind::Any,
            )
            .await?;
        // A fresh identity's first global nonce is 1. The SDK reserves it when publishing.
        let contract = nice_documents(owner.identity.id(), 1, self.e2e().sdk.version())?;
        self.publish_contract(&contract, &owner).await
    }
}
