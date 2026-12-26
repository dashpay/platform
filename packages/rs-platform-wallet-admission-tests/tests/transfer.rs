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

use dpp::address_funds::PlatformAddress;
use dpp::fee::Credits;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::state_transition::validate_state_transition_size;
use dpp::version::PlatformVersion;
use platform_wallet::wallet::platform_addresses::admission_reserve::transfer_fee_reserve;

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
    outputs: BTreeMap<PlatformAddress, Credits>,
}

impl Transfer {
    /// What the wallet keeps where the fee of this transfer is taken.
    fn kept(&self, version: &PlatformVersion) -> Credits {
        transfer_fee_reserve(
            &self.inputs,
            self.outputs.keys(),
            self.raw.len() as u64,
            version,
        )
    }
}

/// The private key of a `P2pqkh` address of `key_type`.
fn post_quantum_key(key_type: KeyType, seed: u8) -> Zeroizing<Vec<u8>> {
    let mut key = vec![seed; 32];
    if key_type == KeyType::ML_DSA_65_ECDSA_P384 {
        key.extend_from_slice(&[0; 16]);
        key.extend_from_slice(&[seed; 32]);
    }
    Zeroizing::new(key)
}

/// The key types a `P2pqkh` address may have.
const P2PQKH_KEY_TYPES: [KeyType; 3] = [
    KeyType::ML_DSA_65,
    KeyType::ML_DSA_65_ECDSA_P384,
    KeyType::SLH_DSA_SHA2_128S,
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Recipient {
    P2pkh,
    P2pqkh,
    P2pqsh,
}

/// A signed transfer from `p2pkh` inputs and one `P2pqkh` input for each of `p2pqkh`, all
/// holding `AMOUNT`, to `output_count` new addresses. The first output takes `first_output`
/// and the others share the rest.
async fn transfer(
    p2pkh: u8,
    p2pqkh: &[KeyType],
    (recipient, output_count): (Recipient, u8),
    first_output: Option<Credits>,
    fee_strategy: AddressFundsFeeStrategyStep,
    version: &PlatformVersion,
) -> Transfer {
    let mut signer = PlatformAddressKeySigner::default();
    let mut inputs = BTreeMap::new();
    for seed in 1..=p2pkh {
        let key = PrivateKey::from_byte_array(&[seed; 32], Network::Testnet).unwrap();
        inputs.insert(signer.add_p2pkh_key(&key).unwrap(), (1, AMOUNT));
    }
    for (seed, key_type) in p2pqkh.iter().enumerate() {
        let address = signer
            .add_p2pqkh_key(*key_type, post_quantum_key(*key_type, seed as u8 + 1))
            .unwrap();
        inputs.insert(address, (1, AMOUNT));
    }
    let total = AMOUNT * inputs.len() as Credits;
    let addresses: Vec<PlatformAddress> = (0..output_count)
        .map(|byte| match recipient {
            Recipient::P2pkh => PlatformAddress::P2pkh([byte; 20]),
            Recipient::P2pqkh => PlatformAddress::P2pqkh([byte; 32]),
            Recipient::P2pqsh => PlatformAddress::P2pqsh([byte; 32]),
        })
        .collect();
    let first = first_output.unwrap_or(total / output_count as Credits);
    let others = output_count.saturating_sub(1) as Credits;
    let mut outputs: BTreeMap<PlatformAddress, Credits> = addresses
        .iter()
        .map(|address| (*address, (total - first).checked_div(others).unwrap_or(0)))
        .collect();
    outputs.insert(addresses[0], first);
    let shared: Credits = outputs.values().sum();
    if let Some(last) = addresses.last().filter(|_| others > 0) {
        *outputs.get_mut(last).unwrap() += total - shared;
    }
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
        outputs,
    }
}

/// The inputs and recipients of the transfers `version` has: from one input to the most a
/// transfer may spend, of every key type, to one recipient and to the most it may pay.
fn shapes(version: &PlatformVersion) -> Vec<(u8, Vec<KeyType>, (Recipient, u8))> {
    let most_inputs = version.dpp.state_transitions.max_address_inputs as u8;
    let most_outputs = version.dpp.state_transitions.max_address_outputs as u8;
    let mut shapes = Vec::new();
    if version.protocol_version < P2PQKH_VERSION {
        for outputs in [1, 2, 8, most_outputs] {
            for p2pkh in [1, 2, 3, most_inputs] {
                shapes.push((p2pkh, vec![], (Recipient::P2pkh, outputs)));
            }
        }
        return shapes;
    }
    for outputs in [1, 8, most_outputs] {
        let recipients = (Recipient::P2pqkh, outputs);
        for p2pkh in [1, 2, most_inputs] {
            shapes.push((p2pkh, vec![], recipients));
        }
        for key_type in P2PQKH_KEY_TYPES {
            for (p2pkh, p2pqkh) in [(0, 1), (1, 1), (0, 2)] {
                shapes.push((p2pkh, vec![key_type; p2pqkh], recipients));
            }
        }
        // Many of the largest: all of them fit a transition.
        for key_type in [KeyType::ML_DSA_65, KeyType::ML_DSA_65_ECDSA_P384] {
            shapes.push((0, vec![key_type; 11], recipients));
            shapes.push((4, vec![key_type; 10], recipients));
        }
        if outputs == 1 {
            shapes.push((0, vec![KeyType::ML_DSA_65; 12], recipients));
            shapes.push((0, vec![KeyType::SLH_DSA_SHA2_128S; 8], recipients));
        }
        shapes.push((1, P2PQKH_KEY_TYPES.to_vec(), recipients));
    }
    for outputs in [1, most_outputs] {
        shapes.push((1, vec![], (Recipient::P2pqsh, outputs)));
        shapes.push((0, vec![KeyType::ML_DSA_65], (Recipient::P2pqsh, outputs)));
    }
    shapes
}

#[tokio::test]
async fn should_leave_what_the_network_asks_for_and_little_more() {
    // One platform for every shape: the check changes nothing in it, and each shape sets the
    // balance of every address it spends before it is checked.
    let platform = platform();
    for protocol_version in FIRST_VERSION..=PlatformVersion::latest().protocol_version {
        let version = PlatformVersion::get(protocol_version).unwrap();
        let mut too_large = Vec::new();
        for (p2pkh, p2pqkh, recipients) in shapes(version) {
            let transfer = transfer(
                p2pkh,
                &p2pqkh,
                recipients,
                None,
                AddressFundsFeeStrategyStep::DeductFromInput(0),
                version,
            )
            .await;
            let shape = format!(
                "version {protocol_version}: {p2pkh} P2pkh and {p2pqkh:?} inputs, \
                 {recipients:?} outputs, {} bytes",
                transfer.raw.len()
            );
            if validate_state_transition_size(transfer.raw.len() as u64, version).is_err() {
                too_large.push(shape);
                continue;
            }
            let kept = transfer.kept(version);

            // The first input pays, and holds what the wallet keeps for the fee and no more.
            // The others are emptied, or keep a balance: the oldest versions ask for less of
            // a transfer that empties them.
            for spare in [0, AMOUNT] {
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
        // Every shape fits a transition today. One that stops fitting is no longer held to
        // the check, and that is to be seen here and not passed over.
        assert!(
            too_large.is_empty(),
            "shapes too large for a transition were not checked:\n{}",
            too_large.join("\n")
        );
    }
}

/// The network's own boundary, under both strategies the wallet selects inputs for, with and
/// without the archive fee: what it asks for is admitted, and one credit less is not.
#[tokio::test]
async fn should_be_refused_by_the_network_with_one_credit_less_than_it_asks_for() {
    for protocol_version in [
        P2PQKH_VERSION - 1,
        PlatformVersion::latest().protocol_version,
    ] {
        let version = PlatformVersion::get(protocol_version).unwrap();
        let recipients = if protocol_version < P2PQKH_VERSION {
            (Recipient::P2pkh, 2)
        } else {
            (Recipient::P2pqkh, 2)
        };
        let deduct = AddressFundsFeeStrategyStep::DeductFromInput(0);
        let paid_by_the_input = transfer(1, &[], recipients, None, deduct, version).await;
        let funded = platform();
        hold(&funded, paid_by_the_input.inputs[0], 2 * AMOUNT);
        let required = required_by_the_network(&funded, &paid_by_the_input.raw, version).unwrap();
        // More than the minimum fee validation holds the transfer to, which is why the wallet
        // does not go by that.
        assert!(required > AddressFundsTransferTransition::estimate_min_fee(1, 2, version));
        assert!(paid_by_the_input.kept(version) >= required);

        for (left, admitted) in [(required, true), (required - 1, false)] {
            let platform = platform();
            hold(&platform, paid_by_the_input.inputs[0], AMOUNT + left);
            let answer = required_by_the_network(&platform, &paid_by_the_input.raw, version);
            assert_eq!(answer.is_ok(), admitted, "an input left {left}: {answer:?}");
        }

        // Output 0 pays: the input is emptied, and output 0 holds what is asked for. A smaller
        // amount can take fewer bytes, which the archive fee goes by, so what is asked for is
        // read from a transfer whose output 0 already holds about that.
        let reduce = AddressFundsFeeStrategyStep::ReduceOutput(0);
        let paid_by_output = |first: Credits| {
            let reduce = reduce.clone();
            async move {
                let transfer = transfer(1, &[], recipients, Some(first), reduce, version).await;
                let emptied = self::platform();
                hold(&emptied, transfer.inputs[0], AMOUNT);
                required_by_the_network(&emptied, &transfer.raw, version)
            }
        };
        let required = paid_by_output(required).await.unwrap();
        assert_eq!(paid_by_output(required).await, Ok(required));
        paid_by_output(required - 1).await.unwrap_err();
    }
}
