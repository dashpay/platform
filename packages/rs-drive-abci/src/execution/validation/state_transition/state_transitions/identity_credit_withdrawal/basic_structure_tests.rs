use crate::execution::validation::state_transition::processor::basic_structure::StateTransitionBasicStructureValidationV0;
use assert_matches::assert_matches;
use dpp::consensus::basic::BasicError;
use dpp::consensus::ConsensusError;
use dpp::dashcore::Network;
use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use dpp::version::PlatformVersion;
use dpp::withdrawal::{core_fee_in_credits, Pooling};

fn transition(amount: u64, core_fee_per_byte: u32) -> IdentityCreditWithdrawalTransition {
    IdentityCreditWithdrawalTransition::V1(IdentityCreditWithdrawalTransitionV1 {
        identity_id: Default::default(),
        amount,
        core_fee_per_byte,
        pooling: Pooling::Never,
        output_script: None,
        nonce: 0,
        user_fee_increase: 0,
        signature_public_key_id: 0,
        signature: Default::default(),
    })
}

#[test]
fn should_apply_protocol_version_14_withdrawal_floor_through_the_dispatcher() {
    let version_13 = PlatformVersion::get(13).expect("protocol version 13");
    let version_14 = PlatformVersion::get(14).expect("protocol version 14");
    let at_the_old_minimum = transition(version_13.system_limits.min_withdrawal_amount, 1);

    assert!(at_the_old_minimum
        .validate_basic_structure(Network::Testnet, version_13)
        .expect("validation")
        .is_valid());
    assert_matches!(
        at_the_old_minimum
            .validate_basic_structure(Network::Testnet, version_14)
            .expect("validation")
            .errors
            .as_slice(),
        [ConsensusError::BasicError(
            BasicError::InvalidIdentityCreditWithdrawalTransitionAmountError(_)
        )]
    );

    let above_the_fee = transition(
        version_14.system_limits.min_withdrawal_amount + core_fee_in_credits(1).expect("core fee"),
        1,
    );
    assert!(above_the_fee
        .validate_basic_structure(Network::Testnet, version_14)
        .expect("validation")
        .is_valid());
}

/// Protocol version 16 applies the largest withdrawal after the Core fee: the amount may
/// exceed `max_withdrawal_amount` by that fee and no more. Protocol version 15 holds the
/// amount itself to its limit.
#[test]
fn should_apply_protocol_version_16_withdrawal_limit_through_the_dispatcher() {
    let version_15 = PlatformVersion::get(15).expect("protocol version 15");
    let latest = PlatformVersion::latest();

    for core_fee_per_byte in [1, 6_765] {
        let core_fee = core_fee_in_credits(core_fee_per_byte).expect("core fee");
        for (platform_version, largest) in [
            (
                latest,
                latest.system_limits.max_withdrawal_amount + core_fee,
            ),
            (version_15, version_15.system_limits.max_withdrawal_amount),
        ] {
            assert!(transition(largest, core_fee_per_byte)
                .validate_basic_structure(Network::Testnet, platform_version)
                .expect("validation")
                .is_valid());
            assert_matches!(
                transition(largest + 1, core_fee_per_byte)
                    .validate_basic_structure(Network::Testnet, platform_version)
                    .expect("validation")
                    .errors
                    .as_slice(),
                [ConsensusError::BasicError(
                    BasicError::InvalidIdentityCreditWithdrawalTransitionAmountError(error)
                )] if error.max_amount() == largest
            );
        }
    }
}
