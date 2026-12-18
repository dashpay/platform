//! The wallet's transfer reserve against the check Drive admits a transfer with.

use std::collections::BTreeMap;

use dpp::address_funds::AddressFundsFeeStrategyStep;
use dpp::dashcore::{Network, PrivateKey};
use dpp::identity::KeyType;
use dpp::prelude::AddressNonce;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::address_funds_transfer_transition::methods::AddressFundsTransferTransitionMethodsV0;
use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
use drive_abci::platform_types::platform::PlatformRef;
use drive_abci::platform_types::platform_state::PlatformStateV0Methods;
use drive_abci::rpc::core::MockCoreRPCLike;
use drive_abci::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use simple_signer::PlatformAddressKeySigner;
use zeroize::Zeroizing;

use super::*;
use crate::wallet::platform_addresses::archive_reserve::archive_fee_of_size;

const AMOUNT: Credits = 100_000_000_000;
/// The first protocol version with transfers between Platform addresses.
const FIRST_VERSION: u32 = 11;
/// The first with `P2pqkh` addresses, from which a `P2pkh` one receives nothing.
const P2PQKH_VERSION: u32 = 16;
/// The wallet may keep back this part of what the network asks for beyond it, and no more.
/// It is not charged.
const MOST_KEPT_BEYOND_PART: Credits = 10;

fn platform() -> TempPlatform<MockCoreRPCLike> {
    TestPlatformBuilder::new()
        .with_latest_protocol_version()
        .build_with_mock_rpc()
        .set_genesis_state()
}

fn hold(platform: &TempPlatform<MockCoreRPCLike>, address: PlatformAddress, balance: Credits) {
    let version = PlatformVersion::latest();
    let mut operations = Vec::new();
    platform
        .drive
        .add_to_system_credits(balance, None, version)
        .unwrap();
    platform
        .drive
        .set_balance_to_address(
            address,
            0 as AddressNonce,
            balance,
            &mut None,
            &mut operations,
            version,
        )
        .unwrap();
    platform
        .drive
        .apply_batch_low_level_drive_operations(None, None, operations, &mut vec![], &version.drive)
        .unwrap();
}

/// What Drive's check asks the paying row of `raw` for, or its refusal.
fn required_by_the_network(
    platform: &TempPlatform<MockCoreRPCLike>,
    raw: &[u8],
    version: &PlatformVersion,
) -> Result<Credits, String> {
    let mut state = platform.state.load().as_ref().clone();
    state.set_current_protocol_version_in_consensus(version.protocol_version);
    let result = platform
        .check_tx(
            raw,
            // A first check, as for a transition a node has not seen: the type is not exported.
            0u8.try_into().unwrap(),
            &PlatformRef {
                drive: &platform.drive,
                state: &state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            },
            version,
        )
        .unwrap();
    if result.is_valid() {
        Ok(result
            .into_data()
            .unwrap()
            .fee_result
            .unwrap()
            .total_base_fee())
    } else {
        Err(format!("{:?}", result.errors))
    }
}

struct Transfer {
    raw: Vec<u8>,
    inputs: Vec<PlatformAddress>,
    outputs: Vec<PlatformAddress>,
}

/// A signed transfer of `AMOUNT` from each of `p2pkh` and `p2pqkh` inputs to `output_count`
/// new addresses, of the kind `version` lets receive.
async fn transfer(
    p2pkh: u8,
    p2pqkh: u8,
    output_count: u8,
    fee_strategy: AddressFundsFeeStrategyStep,
    version: &PlatformVersion,
) -> Transfer {
    let mut signer = PlatformAddressKeySigner::default();
    let mut inputs = BTreeMap::new();
    for seed in 1..=p2pkh {
        let key = PrivateKey::from_byte_array(&[seed; 32], Network::Testnet).unwrap();
        inputs.insert(signer.add_p2pkh_key(&key).unwrap(), (1, AMOUNT));
    }
    for seed in 1..=p2pqkh {
        let address = signer
            .add_p2pqkh_key(KeyType::ML_DSA_65, Zeroizing::new(vec![seed; 32]))
            .unwrap();
        inputs.insert(address, (1, AMOUNT));
    }
    let total = AMOUNT * inputs.len() as Credits;
    let each = total / output_count as Credits;
    let mut outputs: BTreeMap<PlatformAddress, Credits> = (0..output_count)
        .map(|byte| {
            let address = if version.protocol_version >= P2PQKH_VERSION {
                PlatformAddress::P2pqkh([byte; 32])
            } else {
                PlatformAddress::P2pkh([byte; 20])
            };
            (address, each)
        })
        .collect();
    *outputs.values_mut().next().unwrap() += total - each * output_count as Credits;
    let raw = AddressFundsTransferTransitionV0::try_from_inputs_with_signer(
        inputs.clone(),
        outputs.clone(),
        vec![fee_strategy],
        &signer,
        0,
        version,
    )
    .await
    .unwrap()
    .serialize_to_bytes()
    .unwrap();
    Transfer {
        raw,
        inputs: inputs.into_keys().collect(),
        outputs: outputs.into_keys().collect(),
    }
}

fn shapes(version: &PlatformVersion) -> Vec<(u8, u8, u8)> {
    let most_inputs = version.dpp.state_transitions.max_address_inputs as u8;
    let most_outputs = version.dpp.state_transitions.max_address_outputs as u8;
    let mut shapes = Vec::new();
    for outputs in [1, 2, 8, most_outputs] {
        for p2pkh in [1, 2, 3, most_inputs] {
            shapes.push((p2pkh, 0, outputs));
        }
        if version.protocol_version >= P2PQKH_VERSION {
            for (p2pkh, p2pqkh) in [(0, 1), (0, 2), (0, 3), (1, 1), (2, 2), (0, 11), (5, 10)] {
                shapes.push((p2pkh, p2pqkh, outputs));
            }
        }
    }
    shapes
}

#[tokio::test]
async fn should_leave_what_the_network_asks_for_and_little_more() {
    for protocol_version in FIRST_VERSION..=PlatformVersion::latest().protocol_version {
        let version = PlatformVersion::get(protocol_version).unwrap();
        for (p2pkh, p2pqkh, output_count) in shapes(version) {
            let transfer = transfer(
                p2pkh,
                p2pqkh,
                output_count,
                AddressFundsFeeStrategyStep::DeductFromInput(0),
                version,
            )
            .await;
            let shape = format!(
                "version {protocol_version}: {p2pkh} P2pkh and {p2pqkh} P2pqkh inputs, \
                 {output_count} outputs, {} bytes",
                transfer.raw.len()
            );
            let Ok(()) = dpp::state_transition::validate_state_transition_size(
                transfer.raw.len() as u64,
                version,
            ) else {
                continue;
            };
            let kept = transfer_admission_reserve(&transfer.inputs, &transfer.outputs, version)
                .saturating_add(archive_fee_of_size(transfer.raw.len() as u64, version));

            // The first input pays, and holds what the wallet keeps for the fee and no more.
            // The others are emptied, or keep a balance: the oldest versions ask for less of
            // a transfer that empties them.
            for spare in [0, AMOUNT] {
                let platform = platform();
                for (index, input) in transfer.inputs.iter().enumerate() {
                    hold(
                        &platform,
                        *input,
                        AMOUNT + if index == 0 { kept } else { spare },
                    );
                }
                let required = required_by_the_network(&platform, &transfer.raw, version)
                    .unwrap_or_else(|refusal| panic!("{shape}: kept {kept}, refused: {refusal}"));
                assert!(
                    kept <= required + required / MOST_KEPT_BEYOND_PART,
                    "{shape}: kept {kept}, the network asks for {required}"
                );
            }
        }
    }
}

#[tokio::test]
async fn should_be_refused_by_the_network_with_one_credit_less_than_it_asks_for() {
    let version = PlatformVersion::latest();
    for strategy in [
        AddressFundsFeeStrategyStep::DeductFromInput(0),
        AddressFundsFeeStrategyStep::ReduceOutput(0),
    ] {
        let transfer = transfer(1, 0, 1, strategy.clone(), version).await;
        let funded = platform();
        hold(&funded, transfer.inputs[0], 2 * AMOUNT);
        let required = required_by_the_network(&funded, &transfer.raw, version).unwrap();
        // More than the minimum fee validation holds the transfer to, which is why the wallet
        // does not go by that.
        assert!(required > AddressFundsTransferTransition::estimate_min_fee(1, 1, version));

        if strategy == AddressFundsFeeStrategyStep::DeductFromInput(0) {
            let short = platform();
            hold(&short, transfer.inputs[0], AMOUNT + required - 1);
            required_by_the_network(&short, &transfer.raw, version).unwrap_err();
        }
    }
}
