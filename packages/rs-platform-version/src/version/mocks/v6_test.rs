use crate::version::drive_versions::drive_contract_method_versions::{
    DriveContractFeePotMethodVersions, DriveContractMethodVersions,
};
use crate::version::drive_versions::drive_identity_method_versions::{
    DriveIdentityCostEstimationMethodVersions, DriveIdentityMethodVersions,
};
use crate::version::drive_versions::drive_token_method_versions::v3::DRIVE_TOKEN_METHOD_VERSIONS_V3;
use crate::version::drive_versions::{
    DriveInitializationMethodVersions, DriveMethodVersions,
    DrivePrefundedSpecializedMethodVersions, DriveVersion,
};
use crate::version::mocks::single_item::single_item;
use crate::version::mocks::TEST_PROTOCOL_VERSION_SHIFT_BYTES;
use crate::version::protocol_version::PlatformVersion;
use crate::version::system_data_contract_versions::v6::SYSTEM_DATA_CONTRACT_VERSIONS_V6;
use crate::version::v16::PLATFORM_V16;

pub const TEST_PROTOCOL_VERSION_6: u32 = (1 << TEST_PROTOCOL_VERSION_SHIFT_BYTES) + 6;

/// Single-item protocol version 16 with the token marketplace, which starts with protocol version 18
/// (`TOKEN_MARKETPLACE_INITIAL_PROTOCOL_VERSION`). No network runs this version: it exercises
/// the marketplace where no protocol version selects it. Its number is above the marketplace's
/// initial version, so genesis creates the escrow trees and registers the token market contract,
/// and a tradeable token is admitted. The slots:
/// - `create_initial_state_structure` 6: generation 5 plus the escrow trees;
/// - `DRIVE_TOKEN_METHOD_VERSIONS_V3`: `calculate_total_tokens_balance` 2 counts the escrowed
///   tokens, and the escrow methods (`order_escrow`) are active;
/// - `for_balances` 1, `for_token_balances` 1,
///   `estimated_cost_for_prefunded_specialized_balance_update` 2 and
///   `add_estimation_costs_for_contract_fee_pot_update` 1: the layers that hold an escrow are
///   described as deep as they are;
/// - `SYSTEM_DATA_CONTRACT_VERSIONS_V6`: the token market contract v1.
pub const TEST_PLATFORM_V6: PlatformVersion = PlatformVersion {
    protocol_version: TEST_PROTOCOL_VERSION_6,
    drive: DriveVersion {
        methods: DriveMethodVersions {
            initialization: DriveInitializationMethodVersions {
                create_initial_state_structure: 6,
            },
            token: DRIVE_TOKEN_METHOD_VERSIONS_V3,
            contract: DriveContractMethodVersions {
                fee_pots: DriveContractFeePotMethodVersions {
                    add_estimation_costs_for_contract_fee_pot_update: 1,
                    ..PLATFORM_V16.drive.methods.contract.fee_pots
                },
                ..PLATFORM_V16.drive.methods.contract
            },
            identity: DriveIdentityMethodVersions {
                cost_estimation: DriveIdentityCostEstimationMethodVersions {
                    for_balances: 1,
                    for_token_balances: 1,
                    ..PLATFORM_V16.drive.methods.identity.cost_estimation
                },
                ..PLATFORM_V16.drive.methods.identity
            },
            prefunded_specialized_balances: DrivePrefundedSpecializedMethodVersions {
                estimated_cost_for_prefunded_specialized_balance_update: 2,
                ..PLATFORM_V16.drive.methods.prefunded_specialized_balances
            },
            ..PLATFORM_V16.drive.methods
        },
        ..PLATFORM_V16.drive
    },
    system_data_contracts: SYSTEM_DATA_CONTRACT_VERSIONS_V6,
    ..single_item(PLATFORM_V16)
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::version::feature_initial_protocol_versions::TOKEN_MARKETPLACE_INITIAL_PROTOCOL_VERSION;

    /// The mock starts the marketplace by its number, and protocol version 16 selects none of
    /// what the mock adds.
    #[test]
    fn should_add_the_marketplace_to_protocol_version_16_only_in_the_mock() {
        let mock = &TEST_PLATFORM_V6;
        let v16 = &PLATFORM_V16;
        assert!(mock.protocol_version >= TOKEN_MARKETPLACE_INITIAL_PROTOCOL_VERSION);
        assert!(v16.protocol_version < TOKEN_MARKETPLACE_INITIAL_PROTOCOL_VERSION);

        assert_eq!(v16.drive.methods.token.calculate_total_tokens_balance, 1);
        assert!(v16.drive.methods.token.order_escrow.add_tokens.is_none());
        assert_eq!(v16.system_data_contracts.token_market, 0);
        assert_eq!(mock.drive.methods.token.calculate_total_tokens_balance, 2);
        assert_eq!(mock.system_data_contracts.token_market, 1);

        let mut expected = single_item(PLATFORM_V16);
        expected.protocol_version = mock.protocol_version;
        expected
            .drive
            .methods
            .initialization
            .create_initial_state_structure = 6;
        expected.drive.methods.token = DRIVE_TOKEN_METHOD_VERSIONS_V3;
        expected
            .drive
            .methods
            .contract
            .fee_pots
            .add_estimation_costs_for_contract_fee_pot_update = 1;
        expected.drive.methods.identity.cost_estimation.for_balances = 1;
        expected
            .drive
            .methods
            .identity
            .cost_estimation
            .for_token_balances = 1;
        expected
            .drive
            .methods
            .prefunded_specialized_balances
            .estimated_cost_for_prefunded_specialized_balance_update = 2;
        expected.system_data_contracts = SYSTEM_DATA_CONTRACT_VERSIONS_V6;
        assert_eq!(format!("{mock:?}"), format!("{expected:?}"));
    }
}
