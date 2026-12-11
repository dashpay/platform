use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::validation::state_transition::common::validate_large_withdrawal_total_credits::v0::validate_large_withdrawal_total_credits_v0;
use dpp::prelude::ConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use drive::grovedb::TransactionArg;
use drive::state_transition_action::StateTransitionAction;

mod v0;

/// Holds a withdrawal that reserves more than the Core-anchored withdrawal limit always admits
/// to the total credits Platform must hold for it
/// (`dpp::withdrawal::large_withdrawal_requirement`), and refuses it with
/// `LargeWithdrawalTotalCreditsTooLowError` while Platform holds less.
///
/// It judges the action a withdrawal transition was transformed into, on the identity, the
/// address and the shielded path alike: the amount is the one its withdrawal document
/// reserves for Core. Any other result is returned as it came: one with errors, one without
/// an action, and the action of a transition that is not a withdrawal.
///
/// The refusal carries no action, so it is not charged: check tx gives it, a proposer leaves
/// the withdrawal out and a block holding it is rejected. Platform's total credits are read
/// only for a withdrawal above that amount; the read is one item and is not billed.
///
/// Not active before protocol version 16, whose largest withdrawal is the first above what
/// the Core-anchored limit always admits: every result is returned as it came.
///
/// # Parameters
/// - `action_result`: what the withdrawal transition's transformer returned.
/// - `drive`: Drive, read for Platform's total credits.
/// - `transaction`: the block's transaction; in check tx `None`, the committed state.
/// - `platform_version`: the platform version.
pub(in crate::execution::validation::state_transition) fn validate_large_withdrawal_total_credits(
    action_result: ConsensusValidationResult<StateTransitionAction>,
    drive: &Drive,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<ConsensusValidationResult<StateTransitionAction>, Error> {
    match platform_version
        .drive_abci
        .validation_and_processing
        .validate_large_withdrawal_total_credits
    {
        None => Ok(action_result),
        Some(0) => validate_large_withdrawal_total_credits_v0(
            action_result,
            drive,
            transaction,
            platform_version,
        ),
        Some(version) => Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
            method: "validate_large_withdrawal_total_credits".to_string(),
            known_versions: vec![0],
            received: version,
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
    use assert_matches::assert_matches;
    use dpp::consensus::state::state_error::StateError;
    use dpp::consensus::ConsensusError;
    use dpp::dash_to_credits;
    use dpp::document::{Document, DocumentV0};
    use dpp::fee::Credits;
    use dpp::identity::core_script::CoreScript;
    use dpp::platform_value::{Identifier, Value};
    use dpp::system_data_contracts::withdrawals_contract::v1::document_types::withdrawal;
    use dpp::withdrawal::Pooling;
    use drive::state_transition_action::address_funds::address_credit_withdrawal::v0::AddressCreditWithdrawalTransitionActionV0;
    use drive::state_transition_action::address_funds::address_credit_withdrawal::AddressCreditWithdrawalTransitionAction;
    use drive::state_transition_action::identity::identity_credit_withdrawal::v0::IdentityCreditWithdrawalTransitionActionV0;
    use drive::state_transition_action::identity::identity_credit_withdrawal::IdentityCreditWithdrawalTransitionAction;
    use drive::state_transition_action::shielded::shielded_withdrawal::v0::ShieldedWithdrawalTransitionActionV0;
    use drive::state_transition_action::shielded::shielded_withdrawal::ShieldedWithdrawalTransitionAction;
    use drive::state_transition_action::system::bump_identity_nonce_action::{
        BumpIdentityNonceAction, BumpIdentityNonceActionV0,
    };
    use std::collections::BTreeMap;

    /// A platform that holds `total_credits`.
    fn platform_holding(total_credits: Credits) -> TempPlatform<MockCoreRPCLike> {
        let platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_initial_state_structure();
        platform
            .drive
            .add_to_system_credits(total_credits, None, PlatformVersion::latest())
            .expect("expected to add to system credits");
        platform
    }

    /// A withdrawal document that reserves `amount`.
    fn withdrawal_document(amount: Credits) -> Document {
        Document::V0(DocumentV0 {
            properties: BTreeMap::from([(
                withdrawal::properties::AMOUNT.to_string(),
                Value::U64(amount),
            )]),
            ..Default::default()
        })
    }

    fn identity_withdrawal(amount: Credits) -> StateTransitionAction {
        StateTransitionAction::IdentityCreditWithdrawalAction(
            IdentityCreditWithdrawalTransitionAction::V0(
                IdentityCreditWithdrawalTransitionActionV0 {
                    identity_id: Identifier::default(),
                    nonce: 1,
                    prepared_withdrawal_document: withdrawal_document(amount),
                    amount,
                    user_fee_increase: 0,
                },
            ),
        )
    }

    fn address_withdrawal(amount: Credits) -> StateTransitionAction {
        StateTransitionAction::AddressCreditWithdrawal(AddressCreditWithdrawalTransitionAction::V0(
            AddressCreditWithdrawalTransitionActionV0 {
                inputs_with_remaining_balance: BTreeMap::new(),
                input_public_keys_to_store: BTreeMap::new(),
                output: None,
                fee_strategy: vec![],
                user_fee_increase: 0,
                prepared_withdrawal_document: withdrawal_document(amount),
                amount,
            },
        ))
    }

    fn shielded_withdrawal(amount: Credits) -> StateTransitionAction {
        StateTransitionAction::ShieldedWithdrawalAction(ShieldedWithdrawalTransitionAction::V0(
            ShieldedWithdrawalTransitionActionV0 {
                amount,
                notes: vec![],
                anchor: [0; 32],
                core_fee_per_byte: 1,
                pooling: Pooling::Never,
                output_script: CoreScript::new_p2pkh([5; 20]),
                fee_amount: 0,
                current_total_balance: 0,
                prepared_withdrawal_document: withdrawal_document(amount),
            },
        ))
    }

    fn withdrawals(amount: Credits) -> [StateTransitionAction; 3] {
        [
            identity_withdrawal(amount),
            address_withdrawal(amount),
            shielded_withdrawal(amount),
        ]
    }

    fn validate(
        action: StateTransitionAction,
        platform: &TempPlatform<MockCoreRPCLike>,
        platform_version: &PlatformVersion,
    ) -> ConsensusValidationResult<StateTransitionAction> {
        validate_large_withdrawal_total_credits(
            ConsensusValidationResult::new_with_data(action),
            &platform.drive,
            None,
            platform_version,
        )
        .expect("expected a validation result")
    }

    /// One credit short of 50,000 Dash refuses a withdrawal above 1500 Dash on all three
    /// paths, without an action, so without a fee; at 50,000 Dash it is accepted.
    #[test]
    fn should_refuse_a_withdrawal_above_1500_dash_until_platform_holds_50000_dash() {
        let platform_version = PlatformVersion::latest();
        let platform = platform_holding(dash_to_credits!(50000) - 1);

        for amount in [dash_to_credits!(1500) + 1, dash_to_credits!(4000)] {
            for action in withdrawals(amount) {
                let result = validate(action, &platform, platform_version);
                assert!(result.data.is_none());
                assert_matches!(
                    result.errors.as_slice(),
                    [ConsensusError::StateError(
                        StateError::LargeWithdrawalTotalCreditsTooLowError(error)
                    )] if error.amount() == amount
                        && error.largest_unconditional_amount() == dash_to_credits!(1500)
                        && error.total_credits() == dash_to_credits!(50000) - 1
                        && error.min_total_credits() == dash_to_credits!(50000)
                );
            }
        }

        platform
            .drive
            .add_to_system_credits(1, None, platform_version)
            .expect("expected to add to system credits");

        for action in withdrawals(dash_to_credits!(4000)) {
            let result = validate(action, &platform, platform_version);
            assert!(result.is_valid_with_data());
        }
    }

    /// A withdrawal of 1500 Dash or less is accepted whatever Platform holds.
    #[test]
    fn should_accept_a_withdrawal_of_1500_dash_whatever_platform_holds() {
        let platform_version = PlatformVersion::latest();
        let platform = platform_holding(0);

        for amount in [1, dash_to_credits!(1500)] {
            for action in withdrawals(amount) {
                assert!(validate(action, &platform, platform_version).is_valid_with_data());
            }
        }
    }

    /// Up to protocol version 15 no withdrawal is held to Platform's total credits.
    #[test]
    fn should_hold_no_withdrawal_to_the_total_credits_at_protocol_version_15() {
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        let platform = platform_holding(0);

        for action in withdrawals(dash_to_credits!(4000)) {
            assert!(validate(action, &platform, version_15).is_valid_with_data());
        }
    }

    /// The total credits are read inside the block's transaction: the withdrawals accepted
    /// earlier in the block are out of them.
    #[test]
    fn should_read_the_total_credits_of_the_transaction() {
        let platform_version = PlatformVersion::latest();
        let platform = platform_holding(dash_to_credits!(50000));
        let transaction = platform.drive.grove.start_transaction();
        platform
            .drive
            .remove_from_system_credits(1, Some(&transaction), platform_version)
            .expect("expected to remove from system credits");

        let result = validate_large_withdrawal_total_credits(
            ConsensusValidationResult::new_with_data(identity_withdrawal(dash_to_credits!(4000))),
            &platform.drive,
            Some(&transaction),
            platform_version,
        )
        .expect("expected a validation result");

        assert_matches!(
            result.errors.as_slice(),
            [ConsensusError::StateError(
                StateError::LargeWithdrawalTotalCreditsTooLowError(_)
            )]
        );
    }

    /// What is not the valid action of a withdrawal is returned as it came, with nothing read.
    #[test]
    fn should_return_any_other_result_as_it_came() {
        let platform_version = PlatformVersion::latest();
        let platform = platform_holding(0);

        // The action of another transition.
        let bump = StateTransitionAction::BumpIdentityNonceAction(BumpIdentityNonceAction::V0(
            BumpIdentityNonceActionV0 {
                identity_id: Identifier::default(),
                identity_nonce: 1,
                user_fee_increase: 0,
            },
        ));
        let result = validate(bump, &platform, platform_version);
        assert_matches!(
            result.data,
            Some(StateTransitionAction::BumpIdentityNonceAction(_))
        );
        assert!(result.is_valid());

        // A withdrawal that already carries an error keeps it, and only it.
        let refused = ConsensusValidationResult::new_with_data_and_errors(
            identity_withdrawal(dash_to_credits!(4000)),
            vec![ConsensusError::DefaultError],
        );
        let result = validate_large_withdrawal_total_credits(
            refused,
            &platform.drive,
            None,
            platform_version,
        )
        .expect("expected a validation result");
        assert_matches!(result.errors.as_slice(), [ConsensusError::DefaultError]);
        assert!(result.data.is_some());

        // No action.
        let result = validate_large_withdrawal_total_credits(
            ConsensusValidationResult::new(),
            &platform.drive,
            None,
            platform_version,
        )
        .expect("expected a validation result");
        assert!(result.data.is_none());
        assert!(result.is_valid());
    }
}
