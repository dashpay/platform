//! The ECDSA platform address types may no longer be credited (protocol version 16): a transfer
//! to a `P2pkh` or a `P2sh` output is refused without a fee, in check tx and in a block, while
//! an address of either type stays spendable as an input. Protocol version 15 still credits
//! both.

use crate::execution::validation::state_transition::state_transitions::test_helpers::{
    check_tx_errors, process_transition_and_commit, setup_address_with_balance, setup_platform,
    setup_platform_at_protocol_version, TestAddressSigner,
};
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::TempPlatform;
use assert_matches::assert_matches;
use dpp::address_funds::{AddressFundsFeeStrategyStep, PlatformAddress};
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;
use dpp::fee::Credits;
use dpp::prelude::AddressNonce;
use dpp::state_transition::address_funds_transfer_transition::methods::AddressFundsTransferTransitionMethodsV0;
use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
use dpp::state_transition::StateTransition;
use platform_version::version::PlatformVersion;

/// One Dash, in credits.
const STARTING_BALANCE: Credits = 100_000_000_000;
/// A hundredth of a Dash, in credits.
const AMOUNT: Credits = 1_000_000_000;

/// A transfer of [`AMOUNT`] from `input`, at nonce 1, to `output`, the fee taken from the
/// input.
async fn transfer(
    signer: &TestAddressSigner,
    input: PlatformAddress,
    output: PlatformAddress,
    platform_version: &PlatformVersion,
) -> StateTransition {
    AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        [(input, (1, AMOUNT))].into(),
        [(output, AMOUNT)].into(),
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
        signer,
        0,
        platform_version,
    )
    .await
    .expect("should create signed transition")
}

fn balance_and_nonce(
    platform: &TempPlatform<MockCoreRPCLike>,
    address: &PlatformAddress,
    platform_version: &PlatformVersion,
) -> Option<(AddressNonce, Credits)> {
    platform
        .drive
        .fetch_balance_and_nonce(address, None, platform_version)
        .expect("expected to read the address")
}

/// A signer holding a P2PKH and a P2SH address, and the two addresses.
fn signer_with_ecdsa_addresses() -> (TestAddressSigner, [PlatformAddress; 2]) {
    let mut signer = TestAddressSigner::new();
    let p2pkh = signer.add_p2pkh([1; 32]);
    let p2sh = signer.add_p2sh_multisig(2, &[[2; 32], [3; 32], [4; 32]]);
    (signer, [p2pkh, p2sh])
}

#[tokio::test]
async fn should_refuse_a_transfer_to_a_p2pkh_or_p2sh_output_unpaid_in_check_tx_and_in_a_block() {
    let platform_version = PlatformVersion::latest();
    let mut platform = setup_platform();
    let mut signer = TestAddressSigner::new();
    let input = signer.add_p2pkh([1; 32]);
    setup_address_with_balance(&mut platform, input, 0, STARTING_BALANCE);

    for output in [
        PlatformAddress::P2pkh([9; 20]),
        PlatformAddress::P2sh([9; 20]),
    ] {
        let transition = transfer(&signer, input, output, platform_version).await;

        assert_matches!(
            check_tx_errors(&platform, &transition).as_slice(),
            [ConsensusError::BasicError(
                BasicError::DeprecatedPlatformAddressTypeError(e)
            )] if e.address() == &output,
            "check tx refuses {output}"
        );
        assert_matches!(
            process_transition_and_commit(&platform, transition, platform_version)
                .into_execution_results()
                .as_slice(),
            [StateTransitionExecutionResult::UnpaidConsensusError(
                ConsensusError::BasicError(BasicError::DeprecatedPlatformAddressTypeError(e))
            )] if e.address() == &output,
            "a block refuses {output} without a fee"
        );

        // Nothing was charged, the nonce was not bumped and the output was not created.
        assert_eq!(
            balance_and_nonce(&platform, &input, platform_version),
            Some((0, STARTING_BALANCE))
        );
        assert_eq!(
            balance_and_nonce(&platform, &output, platform_version),
            None
        );
    }
}

#[tokio::test]
async fn should_accept_a_transfer_from_a_p2pkh_or_p2sh_input_to_a_p2pqkh_output() {
    let platform_version = PlatformVersion::latest();
    let mut platform = setup_platform();
    let (signer, inputs) = signer_with_ecdsa_addresses();

    for (seed, input) in inputs.into_iter().enumerate() {
        setup_address_with_balance(&mut platform, input, 0, STARTING_BALANCE);
        let output = PlatformAddress::P2pqkh([10 + seed as u8; 32]);
        let transition = transfer(&signer, input, output, platform_version).await;

        assert_eq!(check_tx_errors(&platform, &transition), vec![], "{input}");
        assert_matches!(
            process_transition_and_commit(&platform, transition, platform_version)
                .into_execution_results()
                .as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }],
            "{input} stays spendable"
        );
        assert_eq!(
            balance_and_nonce(&platform, &output, platform_version),
            Some((0, AMOUNT))
        );
        assert_matches!(
            balance_and_nonce(&platform, &input, platform_version),
            Some((1, balance)) if balance < STARTING_BALANCE - AMOUNT
        );
    }
}

#[tokio::test]
async fn should_accept_a_transfer_to_a_p2pkh_or_p2sh_output_protocol_version_15() {
    let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
    let mut platform = setup_platform_at_protocol_version(15);
    let mut signer = TestAddressSigner::new();
    let input = signer.add_p2pkh([1; 32]);
    setup_address_with_balance(&mut platform, input, 0, STARTING_BALANCE);

    for (nonce, output) in [
        PlatformAddress::P2pkh([9; 20]),
        PlatformAddress::P2sh([9; 20]),
    ]
    .into_iter()
    .enumerate()
    {
        let transition = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
            [(input, (nonce as AddressNonce + 1, AMOUNT))].into(),
            [(output, AMOUNT)].into(),
            vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
            &signer,
            0,
            platform_version,
        )
        .await
        .expect("should create signed transition");

        assert_eq!(check_tx_errors(&platform, &transition), vec![], "{output}");
        assert_matches!(
            process_transition_and_commit(&platform, transition, platform_version)
                .into_execution_results()
                .as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }],
            "protocol version 15 credits {output}"
        );
        assert_eq!(
            balance_and_nonce(&platform, &output, platform_version),
            Some((0, AMOUNT))
        );
    }
}
