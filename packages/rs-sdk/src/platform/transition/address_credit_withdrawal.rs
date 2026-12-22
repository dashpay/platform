use std::collections::{BTreeMap, BTreeSet};

use super::address_inputs::{collect_address_infos_from_proof, fetch_inputs_with_nonce};
use super::broadcast::{BroadcastStateTransition, TypedWaitResult};
use super::put_settings::PutSettings;
use super::validation::ensure_valid_state_transition_structure;
use crate::platform::transition::address_inputs::nonce_inc;
use crate::{Error, Sdk};
use dpp::address_funds::{AddressFundsFeeStrategy, PlatformAddress};
use dpp::fee::Credits;
use dpp::identity::core_script::CoreScript;
use dpp::identity::signer::Signer;
use dpp::prelude::AddressNonce;
use dpp::state_transition::address_credit_withdrawal_transition::methods::AddressCreditWithdrawalTransitionMethodsV0;
use dpp::state_transition::address_credit_withdrawal_transition::AddressCreditWithdrawalTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::withdrawal::Pooling;
use drive_proof_verifier::types::AddressInfos;

/// Helper trait to withdraw credits from Platform addresses into a Core script.
#[async_trait::async_trait]
pub trait WithdrawAddressFunds<S: Signer<PlatformAddress>> {
    /// Withdraws address balances (nonces fetched automatically).
    #[allow(clippy::too_many_arguments)]
    async fn withdraw_address_funds(
        &self,
        inputs: BTreeMap<PlatformAddress, Credits>,
        change_output: Option<(PlatformAddress, Credits)>,
        fee_strategy: AddressFundsFeeStrategy,
        core_fee_per_byte: u32,
        pooling: Pooling,
        output_script: CoreScript,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, u64), Error>;

    /// Withdraws address balances with explicitly provided nonces.
    ///
    /// Inputs are not pre-validated client-side beyond signature preparation.
    #[allow(clippy::too_many_arguments)]
    async fn withdraw_address_funds_with_nonce(
        &self,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        change_output: Option<(PlatformAddress, Credits)>,
        fee_strategy: AddressFundsFeeStrategy,
        core_fee_per_byte: u32,
        pooling: Pooling,
        output_script: CoreScript,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, u64), Error>;
}

#[async_trait::async_trait]
impl<S: Signer<PlatformAddress>> WithdrawAddressFunds<S> for Sdk {
    async fn withdraw_address_funds(
        &self,
        inputs: BTreeMap<PlatformAddress, Credits>,
        change_output: Option<(PlatformAddress, Credits)>,
        fee_strategy: AddressFundsFeeStrategy,
        core_fee_per_byte: u32,
        pooling: Pooling,
        output_script: CoreScript,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, u64), Error> {
        self.withdraw_address_funds_with_wait_result(
            inputs,
            change_output,
            fee_strategy,
            core_fee_per_byte,
            pooling,
            output_script,
            signer,
            settings,
        )
        .await
        .map(|waited| (waited.value, waited.metadata.height))
    }

    async fn withdraw_address_funds_with_nonce(
        &self,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        change_output: Option<(PlatformAddress, Credits)>,
        fee_strategy: AddressFundsFeeStrategy,
        core_fee_per_byte: u32,
        pooling: Pooling,
        output_script: CoreScript,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, u64), Error> {
        self.withdraw_address_funds_with_nonce_with_wait_result(
            inputs,
            change_output,
            fee_strategy,
            core_fee_per_byte,
            pooling,
            output_script,
            signer,
            settings,
        )
        .await
        .map(|waited| (waited.value, waited.metadata.height))
    }
}

/// The [`WithdrawAddressFunds`] writes that return the proved address infos with what their
/// wait established. The height the plain forms return is `metadata.height`.
#[async_trait::async_trait]
pub trait WithdrawAddressFundsWithWaitResult<S: Signer<PlatformAddress>>:
    WithdrawAddressFunds<S>
{
    /// [`WithdrawAddressFunds::withdraw_address_funds`] that returns the address infos with the
    /// guarantee, the metadata, the receipt and the state before the transition's block.
    #[allow(clippy::too_many_arguments)]
    async fn withdraw_address_funds_with_wait_result(
        &self,
        inputs: BTreeMap<PlatformAddress, Credits>,
        change_output: Option<(PlatformAddress, Credits)>,
        fee_strategy: AddressFundsFeeStrategy,
        core_fee_per_byte: u32,
        pooling: Pooling,
        output_script: CoreScript,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<AddressInfos>, Error>;

    /// [`WithdrawAddressFunds::withdraw_address_funds_with_nonce`] that returns the address
    /// infos with what the wait established.
    #[allow(clippy::too_many_arguments)]
    async fn withdraw_address_funds_with_nonce_with_wait_result(
        &self,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        change_output: Option<(PlatformAddress, Credits)>,
        fee_strategy: AddressFundsFeeStrategy,
        core_fee_per_byte: u32,
        pooling: Pooling,
        output_script: CoreScript,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<AddressInfos>, Error>;
}

#[async_trait::async_trait]
impl<S: Signer<PlatformAddress>> WithdrawAddressFundsWithWaitResult<S> for Sdk {
    async fn withdraw_address_funds_with_wait_result(
        &self,
        inputs: BTreeMap<PlatformAddress, Credits>,
        change_output: Option<(PlatformAddress, Credits)>,
        fee_strategy: AddressFundsFeeStrategy,
        core_fee_per_byte: u32,
        pooling: Pooling,
        output_script: CoreScript,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<AddressInfos>, Error> {
        let inputs_with_nonce = nonce_inc(fetch_inputs_with_nonce(self, &inputs).await?);
        self.withdraw_address_funds_with_nonce_with_wait_result(
            inputs_with_nonce,
            change_output,
            fee_strategy,
            core_fee_per_byte,
            pooling,
            output_script,
            signer,
            settings,
        )
        .await
    }

    async fn withdraw_address_funds_with_nonce_with_wait_result(
        &self,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        change_output: Option<(PlatformAddress, Credits)>,
        fee_strategy: AddressFundsFeeStrategy,
        core_fee_per_byte: u32,
        pooling: Pooling,
        output_script: CoreScript,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<AddressInfos>, Error> {
        let user_fee_increase = settings
            .as_ref()
            .and_then(|settings| settings.user_fee_increase)
            .unwrap_or_default();

        let state_transition = AddressCreditWithdrawalTransition::try_from_inputs_with_signer(
            inputs.clone(),
            change_output,
            fee_strategy,
            core_fee_per_byte,
            pooling,
            output_script,
            signer,
            user_fee_increase,
            self.version(),
        )
        .await?;
        ensure_valid_state_transition_structure(&state_transition, self.version())?;

        // `metadata.height` is the proof's committed block, the height
        // pin for these absolutes (`AddressFunds::as_of_height`).
        let waited = state_transition
            .broadcast_and_wait_for_affected_state_with_wait_result::<StateTransitionProofResult>(
                self, settings,
            )
            .await?;
        waited.try_map(|st_result| match st_result {
            StateTransitionProofResult::VerifiedAddressInfos(address_infos_map) => {
                let mut expected_addresses: BTreeSet<PlatformAddress> =
                    inputs.keys().copied().collect();
                if let Some((change_address, _)) = change_output {
                    expected_addresses.insert(change_address);
                }

                collect_address_infos_from_proof(address_infos_map, &expected_addresses)
            }
            other => Err(Error::InvalidProvedResponse(format!(
                "unexpected proof result for address withdrawal: {:?}",
                other
            ))),
        })
    }
}
