use super::address_inputs::{collect_address_infos_from_proof, AddressInputs};
use super::put_settings::PutSettings;
use super::validation::PlaceholderSigner;
use crate::platform::transition::broadcast::{BroadcastStateTransition, TypedWaitResult};
use crate::{Error, Sdk};
use dpp::address_funds::{AddressFundsFeeStrategy, PlatformAddress};
use dpp::errors::consensus::basic::state_transition::TransitionNoOutputsError;
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::prelude::AddressNonce;
use dpp::state_transition::address_funds_transfer_transition::methods::AddressFundsTransferTransitionMethodsV0;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive_proof_verifier::types::AddressInfos;
use std::collections::{BTreeMap, BTreeSet};

/// Helper trait to transfer funds directly between Platform addresses.
#[async_trait::async_trait]
pub trait TransferAddressFunds<S: Signer<PlatformAddress>> {
    /// Broadcast address funds transfer (nonces looked up automatically) and return refreshed balances.
    async fn transfer_address_funds(
        &self,
        inputs: BTreeMap<PlatformAddress, Credits>,
        outputs: BTreeMap<PlatformAddress, Credits>,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, u64), Error>;

    /// Broadcast address funds transfer with explicitly provided address nonces.
    ///
    /// Drive checks the supplied nonces and balances against its state.
    async fn transfer_address_funds_with_nonce(
        &self,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        outputs: BTreeMap<PlatformAddress, Credits>,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, u64), Error>;
}

#[async_trait::async_trait]
impl<S: Signer<PlatformAddress>> TransferAddressFunds<S> for Sdk {
    async fn transfer_address_funds(
        &self,
        inputs: BTreeMap<PlatformAddress, Credits>,
        outputs: BTreeMap<PlatformAddress, Credits>,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, u64), Error> {
        self.transfer_address_funds_with_wait_result(
            inputs,
            outputs,
            fee_strategy,
            signer,
            settings,
        )
        .await
        .map(|waited| (waited.value, waited.metadata.height))
    }

    async fn transfer_address_funds_with_nonce(
        &self,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        outputs: BTreeMap<PlatformAddress, Credits>,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(AddressInfos, u64), Error> {
        self.transfer_address_funds_with_nonce_with_wait_result(
            inputs,
            outputs,
            fee_strategy,
            signer,
            settings,
        )
        .await
        .map(|waited| (waited.value, waited.metadata.height))
    }
}

/// The [`TransferAddressFunds`] writes that return the proved address infos with what their
/// wait established. The height the plain forms return is `metadata.height`.
#[async_trait::async_trait]
pub trait TransferAddressFundsWithWaitResult<S: Signer<PlatformAddress>>:
    TransferAddressFunds<S>
{
    /// [`TransferAddressFunds::transfer_address_funds`] that returns the address infos with the
    /// guarantee, the metadata, the receipt and the state before the transition's block.
    async fn transfer_address_funds_with_wait_result(
        &self,
        inputs: BTreeMap<PlatformAddress, Credits>,
        outputs: BTreeMap<PlatformAddress, Credits>,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<AddressInfos>, Error>;

    /// [`TransferAddressFunds::transfer_address_funds_with_nonce`] that returns the address
    /// infos with what the wait established.
    async fn transfer_address_funds_with_nonce_with_wait_result(
        &self,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        outputs: BTreeMap<PlatformAddress, Credits>,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<AddressInfos>, Error>;
}

#[async_trait::async_trait]
impl<S: Signer<PlatformAddress>> TransferAddressFundsWithWaitResult<S> for Sdk {
    async fn transfer_address_funds_with_wait_result(
        &self,
        inputs: BTreeMap<PlatformAddress, Credits>,
        outputs: BTreeMap<PlatformAddress, Credits>,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<AddressInfos>, Error> {
        transfer(
            self,
            AddressInputs::Fetch(inputs),
            outputs,
            fee_strategy,
            signer,
            settings,
        )
        .await
    }

    async fn transfer_address_funds_with_nonce_with_wait_result(
        &self,
        inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        outputs: BTreeMap<PlatformAddress, Credits>,
        fee_strategy: AddressFundsFeeStrategy,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<AddressInfos>, Error> {
        transfer(
            self,
            AddressInputs::Provided(inputs),
            outputs,
            fee_strategy,
            signer,
            settings,
        )
        .await
    }
}

async fn transfer(
    sdk: &Sdk,
    inputs: AddressInputs,
    outputs: BTreeMap<PlatformAddress, Credits>,
    fee_strategy: AddressFundsFeeStrategy,
    signer: &impl Signer<PlatformAddress>,
    settings: Option<PutSettings>,
) -> Result<TypedWaitResult<AddressInfos>, Error> {
    if outputs.is_empty() {
        return Err(TransitionNoOutputsError::new().into());
    }
    let placeholder = PlaceholderSigner(signer);
    sdk.ensure_valid_before_signing(
        settings,
        |version| {
            build(
                inputs.for_validation(),
                outputs.clone(),
                fee_strategy.clone(),
                &placeholder,
                settings,
                version,
            )
        },
        sdk.version(),
    )
    .await?;
    let inputs = inputs.resolve(sdk).await?;
    let expected_addresses: BTreeSet<PlatformAddress> =
        inputs.keys().chain(outputs.keys()).copied().collect();

    let state_transition = build(
        inputs,
        outputs,
        fee_strategy,
        signer,
        settings,
        sdk.version(),
    )
    .await?;
    sdk.ensure_valid_state_transition(&state_transition, settings)
        .await?;

    // `metadata.height` is the proof's committed block, the height
    // pin for these absolutes (`AddressFunds::as_of_height`).
    let waited = state_transition
        .broadcast_and_wait_for_affected_state_with_wait_result::<StateTransitionProofResult>(
            sdk, settings,
        )
        .await?;
    waited.try_map(|st_result| match st_result {
        StateTransitionProofResult::VerifiedAddressInfos(address_infos_map) => {
            collect_address_infos_from_proof(address_infos_map, &expected_addresses)
        }
        other => Err(Error::InvalidProvedResponse(format!(
            "address info proof was expected for {:?}, but received {:?}",
            state_transition, other
        ))),
    })
}

async fn build(
    inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    outputs: BTreeMap<PlatformAddress, Credits>,
    fee_strategy: AddressFundsFeeStrategy,
    signer: &impl Signer<PlatformAddress>,
    settings: Option<PutSettings>,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, Error> {
    let user_fee_increase = settings
        .and_then(|s| s.user_fee_increase)
        .unwrap_or_default();
    Ok(AddressFundsTransferTransition::try_from_inputs_with_signer(
        inputs,
        outputs,
        fee_strategy,
        signer,
        user_fee_increase,
        platform_version,
    )
    .await?)
}

#[cfg(all(test, feature = "mocks"))]
mod wait_result_tests {
    use super::*;
    use crate::sdk::put_test_support::{
        assert_answered_wait, entries_before, expect_executed, verify_receipts_of_test_quorum,
        FixedAddressWitnesses, PutFixture, StateBefore,
    };
    use crate::SdkBuilder;
    use dpp::address_funds::AddressFundsFeeStrategyStep;
    use dpp::state_transition::proof_result::{
        EntryState, StateEntry, StateKey, StateTransitionProofOutcome, StateValue,
    };
    use dpp::version::PlatformVersion;

    /// What the input address holds before the transfer.
    const INPUT: Credits = 1_000_000_000;
    /// What the input spends and the output receives.
    const SENT: Credits = 500_000_000;
    /// What the input address holds after the transfer and its fee.
    const INPUT_AFTER: Credits = 499_000_000;

    fn from() -> PlatformAddress {
        PlatformAddress::P2pkh([0x11; 20])
    }

    /// From protocol version 16 a new output is a post-quantum address.
    fn to() -> PlatformAddress {
        PlatformAddress::P2pqkh([0x22; 32])
    }

    fn inputs() -> BTreeMap<PlatformAddress, (AddressNonce, Credits)> {
        BTreeMap::from([(from(), (1, SENT))])
    }

    fn outputs() -> BTreeMap<PlatformAddress, Credits> {
        BTreeMap::from([(to(), SENT)])
    }

    fn fee_strategy() -> AddressFundsFeeStrategy {
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)]
    }

    fn address_infos(
        from_balance: Credits,
        to: Option<(AddressNonce, Credits)>,
    ) -> StateTransitionProofResult {
        StateTransitionProofResult::VerifiedAddressInfos(BTreeMap::from([
            (from(), Some((1, from_balance))),
            (self::to(), to),
        ]))
    }

    /// What the proof of the state before the transfer's block holds, as the reader reads an
    /// address transfer's keys: the input's funds before it spent them, and the output, which
    /// did not exist; no owner's balance is read beside them.
    fn funds_before() -> StateBefore {
        StateBefore::of(StateTransitionProofResult::VerifiedStateEntries(vec![
            StateEntry {
                key: StateKey::AddressBalance { address: from() },
                state: EntryState::Value(StateValue::AddressFunds {
                    nonce: 0,
                    balance: INPUT,
                }),
            },
            StateEntry {
                key: StateKey::AddressBalance { address: to() },
                state: EntryState::Absent,
            },
        ]))
    }

    /// An SDK whose transfer is answered as a node that executed it answers, carrying the
    /// state before the block when `with_state_before`.
    async fn answered_transfer(with_state_before: bool) -> Sdk {
        let prepared = AddressFundsTransferTransition::try_from_inputs_with_signer(
            inputs(),
            outputs(),
            fee_strategy(),
            &FixedAddressWitnesses,
            0,
            PlatformVersion::latest(),
        )
        .await
        .expect("the transfer is signed");
        let mut sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .expect("a mock sdk");
        verify_receipts_of_test_quorum(&sdk);
        expect_executed(
            &mut sdk,
            &prepared,
            StateTransitionProofOutcome::affected_state(address_infos(
                INPUT_AFTER,
                Some((0, SENT)),
            )),
            with_state_before.then(funds_before),
        )
        .await;
        sdk
    }

    async fn transfer_with_wait_result(sdk: &Sdk) -> TypedWaitResult<AddressInfos> {
        sdk.transfer_address_funds_with_nonce_with_wait_result(
            inputs(),
            outputs(),
            fee_strategy(),
            &FixedAddressWitnesses,
            PutFixture::settings(),
        )
        .await
        .expect("the transfer is confirmed")
    }

    #[tokio::test]
    async fn should_return_the_address_infos_with_the_state_before_the_transfers_block() {
        let waited = transfer_with_wait_result(&answered_transfer(true).await).await;
        let (plain, height) = answered_transfer(true)
            .await
            .transfer_address_funds_with_nonce(
                inputs(),
                outputs(),
                fee_strategy(),
                &FixedAddressWitnesses,
                PutFixture::settings(),
            )
            .await
            .expect("the transfer is confirmed");

        assert_eq!(waited.value, plain);
        assert_eq!(waited.metadata.height, height);
        assert_eq!(waited.value.len(), 2);
        assert_answered_wait(&waited, Some(funds_before()));
        // Both addresses before the transfer's block, read through the typed result
        assert!(
            matches!(
                entries_before(&waited),
                [
                    StateEntry {
                        key: StateKey::AddressBalance { address: spent },
                        state: EntryState::Value(StateValue::AddressFunds {
                            nonce: 0,
                            balance: INPUT,
                        }),
                    },
                    StateEntry {
                        key: StateKey::AddressBalance { address: received },
                        state: EntryState::Absent,
                    },
                ] if *spent == from() && *received == to()
            ),
            "{:?}",
            entries_before(&waited)
        );
    }

    #[tokio::test]
    async fn should_report_no_state_before_the_block_of_an_address_transfer_without_one() {
        let waited = transfer_with_wait_result(&answered_transfer(false).await).await;

        assert_eq!(waited.value.len(), 2);
        assert_answered_wait(&waited, None);
    }
}
