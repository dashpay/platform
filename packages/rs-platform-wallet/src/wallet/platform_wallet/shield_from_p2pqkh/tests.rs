use std::assert_matches;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use dash_sdk::query_types::{AddressInfo, AddressInfos};
use dpp::address_funds::{AddressFundsFeeStrategyStep, AddressWitness};
use dpp::fee::Credits;
use dpp::identity::KeyType;
use dpp::platform_value::BinaryData;
use dpp::serialization::PlatformSerializable;
use dpp::shielded::SerializedAction;
use dpp::state_transition::shield_transition::methods::ShieldTransitionMethodsV0;
use dpp::state_transition::shield_transition::ShieldTransition;
use dpp::state_transition::state_transitions::shielded::common_validation::ENCRYPTED_NOTE_SIZE;
use dpp::state_transition::{validate_state_transition_size, StateTransition};
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use grovedb_commitment_tree::Proof;
use key_wallet::bip32::ChildIndex;
use key_wallet::{Mnemonic, Network, PlatformP2PKHAddress};

use super::*;
use crate::changeset::{
    ClientStartState, PersistenceCapabilities, PersistenceError, PlatformWalletChangeSet,
    PlatformWalletPersistence,
};
use crate::error::PaymentDelivery;
use crate::test_support::{
    pinned_mock_sdk_on_network_at, NoopTestEventHandler, P2pqkhStoringTestPersister,
    UnreachableProver,
};
use crate::wallet::platform_addresses::{
    P2pqkhAddressBook, P2pqkhAddressBranch, P2pqkhSeedSigner, DEFAULT_P2PQKH_KEY_TYPE,
};
use crate::wallet::platform_wallet::WalletId;
use crate::wallet::platform_wallet::{plan_shield_inputs, plan_shield_inputs_of_key_types};
use crate::wallet::shielded::operations::{
    shield_fee_reserve_credits, shield_fee_reserve_for_inputs, shield_size_budget_for_inputs,
};
use crate::wallet::shielded::viewing_key_bind_tests::coordinator_at;
use crate::wallet::shielded::OrchardKeySet;
use crate::PlatformWalletManager;

const DASH: Credits = 100_000_000_000;

/// The Orchard actions of a shield's outputs-only bundle.
const SHIELD_ACTIONS: usize = 2;

const MNEMONIC: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

fn seed() -> Zeroizing<[u8; 64]> {
    Mnemonic::from_phrase(MNEMONIC).unwrap().to_seed("")
}

fn p2pkh(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pkh([byte; 20])
}

fn p2pqkh(byte: u8) -> PlatformAddress {
    PlatformAddress::P2pqkh([byte; 32])
}

/// What input 0 keeps for a shield from `inputs` at the latest protocol version.
fn reserve_for(inputs: &[(PlatformAddress, Credits)]) -> Credits {
    shield_fee_reserve_for_inputs(
        inputs.iter().map(|(address, _)| *address),
        PlatformVersion::latest(),
    )
    .unwrap()
}

#[derive(Debug, Default)]
struct HostSigner {
    asked: AtomicUsize,
}

#[async_trait]
impl Signer<PlatformAddress> for HostSigner {
    async fn sign(&self, _: &PlatformAddress, _: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        Ok(vec![0; AddressWitness::P2PKH_SIGNATURE_SIZE].into())
    }

    async fn sign_create_witness(
        &self,
        address: &PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        Ok(AddressWitness::P2pkh {
            signature: self.sign(address, data).await?,
        })
    }

    fn can_sign_with(&self, address: &PlatformAddress) -> bool {
        matches!(address, PlatformAddress::P2pkh(_))
    }
}

/// The shield `signer` makes of `inputs`, with a bundle of the lengths a proved one has.
async fn signed_shield<S: Signer<PlatformAddress>>(
    inputs: &BTreeMap<PlatformAddress, Credits>,
    signer: &S,
) -> StateTransition {
    let action = SerializedAction {
        nullifier: [1; 32],
        rk: [2; 32],
        cmx: [3; 32],
        encrypted_note: vec![4; ENCRYPTED_NOTE_SIZE],
        cv_net: [5; 32],
        spend_auth_sig: [6; 64],
    };
    ShieldTransition::try_from_bundle_with_signer(
        inputs
            .iter()
            .map(|(address, credits)| (*address, (1, *credits)))
            .collect(),
        vec![action; SHIELD_ACTIONS],
        DASH,
        [7; 32],
        vec![8; Proof::expected_proof_size(SHIELD_ACTIONS)],
        [9; 64],
        vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
        signer,
        0,
        PlatformVersion::latest(),
    )
    .await
    .unwrap()
}

fn witnesses_of(transition: &StateTransition) -> &[AddressWitness] {
    let StateTransition::Shield(ShieldTransition::V0(shield)) = transition else {
        panic!("expected a shield");
    };
    &shield.input_witnesses
}

#[tokio::test]
async fn should_budget_no_fewer_bytes_than_the_shield_its_signers_make() {
    let branch = P2pqkhAddressBranch::new(0, DEFAULT_P2PQKH_KEY_TYPE);
    let mut book = P2pqkhAddressBook::default();
    for (slot, hash) in book
        .derive_missing(&seed(), Network::Testnet, &[branch])
        .unwrap()
        .into_iter()
        .take(2)
    {
        book.insert_derived(slot, hash).unwrap();
    }
    let p2pqkh_signer = P2pqkhSeedSigner::new(&seed(), Network::Testnet, &book);
    let host = HostSigner::default();
    let signer = WithP2pqkhSigner {
        p2pqkh: &p2pqkh_signer,
        other: &host,
    };
    let inputs: BTreeMap<PlatformAddress, Credits> = book
        .records()
        .map(|record| record.address())
        .chain([p2pkh(1)])
        .map(|address| (address, DASH))
        .collect();

    let shield = signed_shield(&inputs, &signer).await;
    let signed = shield.serialize_to_bytes().unwrap().len() as u64;

    // The seed signed for its two addresses and the host for its one.
    assert_eq!(host.asked.load(Ordering::SeqCst), 1);
    assert_eq!(
        witnesses_of(&shield)
            .iter()
            .map(|witness| matches!(witness, AddressWitness::P2pqkh { .. }))
            .collect::<Vec<_>>(),
        [false, true, true]
    );
    let budget = shield_size_budget_for_inputs(
        inputs
            .keys()
            .map(|address| (*address, DEFAULT_P2PQKH_KEY_TYPE)),
    )
    .unwrap();
    assert!(budget >= signed, "{budget} < {signed}");
}

#[test]
fn should_plan_no_more_post_quantum_inputs_than_one_transition_holds() {
    let platform_version = PlatformVersion::latest();
    let candidates: Vec<(PlatformAddress, Credits)> =
        (1..=16u8).map(|index| (p2pqkh(index), DASH)).collect();
    // Sixteen are within the inputs a transition takes and beyond its bytes.
    let size = |count: usize| {
        shield_size_budget_for_inputs(
            candidates[..count]
                .iter()
                .map(|(address, _)| (*address, DEFAULT_P2PQKH_KEY_TYPE)),
        )
        .unwrap()
    };
    assert!(validate_state_transition_size(size(16), platform_version).is_err());

    let plan = plan_shield_inputs(candidates.clone(), platform_version).unwrap();
    let planned = plan.usable_candidates.len();
    assert!((2..16).contains(&planned), "{planned}");
    assert_eq!(plan.usable_candidates, candidates[..planned].to_vec());
    assert!(validate_state_transition_size(size(planned), platform_version).is_ok());
    assert!(validate_state_transition_size(size(planned + 1), platform_version).is_err());
    assert_eq!(
        plan.preflight.max_shieldable_credits,
        planned as u64 * DASH - reserve_for(&candidates[..planned])
    );

    // Classical inputs are bounded by their count alone.
    let classical: Vec<(PlatformAddress, Credits)> =
        (1..=20u8).map(|index| (p2pkh(index), DASH)).collect();
    assert_eq!(
        plan_shield_inputs(classical, platform_version)
            .unwrap()
            .usable_candidates
            .len(),
        16
    );
}

#[test]
fn should_plan_fewer_inputs_of_a_key_type_with_a_larger_witness() {
    let platform_version = PlatformVersion::latest();
    let candidates: Vec<(PlatformAddress, Credits)> =
        (1..=16u8).map(|index| (p2pqkh(index), DASH)).collect();
    // The first two addresses are of the default key type and the rest of the largest one.
    let key_types: BTreeMap<PlatformAddress, KeyType> = candidates
        .iter()
        .enumerate()
        .map(|(index, (address, _))| {
            let key_type = if index < 2 {
                DEFAULT_P2PQKH_KEY_TYPE
            } else {
                KeyType::SLH_DSA_SHA2_128S
            };
            (*address, key_type)
        })
        .collect();
    let size = |count: usize| {
        shield_size_budget_for_inputs(
            candidates[..count]
                .iter()
                .map(|(address, _)| (*address, key_types[address])),
        )
        .unwrap()
    };

    let plan =
        plan_shield_inputs_of_key_types(candidates.clone(), &key_types, platform_version).unwrap();
    let planned = plan.usable_candidates.len();
    assert_eq!(plan.usable_candidates, candidates[..planned].to_vec());
    assert!(planned > 2, "{planned}");
    assert!(validate_state_transition_size(size(planned), platform_version).is_ok());
    assert!(validate_state_transition_size(size(planned + 1), platform_version).is_err());

    // Counted as the default key type, the same addresses would be planned past those bytes.
    let as_default = plan_shield_inputs(candidates.clone(), platform_version)
        .unwrap()
        .usable_candidates
        .len();
    assert!(planned < as_default, "{planned} >= {as_default}");
    assert!(validate_state_transition_size(size(as_default), platform_version).is_err());
}

type Manager = PlatformWalletManager<P2pqkhStoringTestPersister>;

/// A wallet registered from [`MNEMONIC`] on a backend that stores `P2pqkh` addresses.
async fn registered_wallet(sdk: dash_sdk::Sdk) -> (Arc<Manager>, Arc<PlatformWallet>) {
    let manager = Arc::new(PlatformWalletManager::new(
        Arc::new(sdk),
        Arc::new(P2pqkhStoringTestPersister),
        Arc::new(NoopTestEventHandler),
    ));
    let wallet = manager.seeded_wallet(Network::Testnet, &seed()).await;
    (manager, wallet)
}

/// Records `balance` as what Platform proved for the wallet's `P2pqkh` address `index`.
async fn fund_p2pqkh(wallet: &PlatformWallet, index: usize, balance: Credits) -> PlatformAddress {
    let address = wallet.platform().p2pqkh_addresses()[index].address();
    let mut proved = AddressInfos::new();
    proved.insert(
        address,
        Some(AddressInfo {
            address,
            nonce: 0,
            balance,
        }),
    );
    wallet
        .platform()
        .reconcile_address_infos(&proved, 100, "test")
        .await;
    address
}

/// Gives the `P2pkh` address `hash` of the wallet's first payment account `balance` credits,
/// as a wallet loaded from its store holds them.
async fn fund_p2pkh(wallet: &PlatformWallet, hash: [u8; 20], balance: Credits) -> PlatformAddress {
    let mut wallet_manager = wallet.wallet_manager().write().await;
    wallet_manager
        .get_wallet_info_mut(&wallet.wallet_id())
        .unwrap()
        .core_wallet
        .platform_payment_managed_account_at_index_mut(ChildIndex::new(0).unwrap())
        .unwrap()
        .set_address_credit_balance(PlatformP2PKHAddress::new(hash), balance, None);
    PlatformAddress::P2pkh(hash)
}

#[tokio::test]
async fn should_count_the_funded_p2pqkh_addresses_of_the_account() {
    let latest = PlatformVersion::latest().protocol_version;
    let (_manager, wallet) = registered_wallet(pinned_mock_sdk_on_network_at(latest)).await;
    let classical = fund_p2pkh(&wallet, [1; 20], DASH).await;

    // No `P2pqkh` address with credits: the wallet's seed is not asked for.
    assert!(!wallet.platform().shield_needs_p2pqkh_seed(0).await.unwrap());
    let classical_only = wallet.shielded_shield_preflight(0).await.unwrap();
    assert_eq!(
        wallet
            .shielded_shield_preflight_with_held_p2pqkh(0)
            .await
            .unwrap(),
        classical_only
    );
    assert_eq!(
        classical_only.max_shieldable_credits,
        DASH - reserve_for(&[(classical, DASH)])
    );

    let post_quantum = fund_p2pqkh(&wallet, 2, 3 * DASH).await;
    assert!(wallet.platform().shield_needs_p2pqkh_seed(0).await.unwrap());
    assert!(!wallet.platform().shield_needs_p2pqkh_seed(1).await.unwrap());
    let both = wallet
        .shielded_shield_preflight_with_held_p2pqkh(0)
        .await
        .unwrap();
    let reserve = reserve_for(&[(classical, DASH), (post_quantum, 3 * DASH)]);
    assert_eq!(
        both,
        ShieldedShieldPreflight {
            can_shield: true,
            account_balance_credits: 4 * DASH,
            usable_balance_credits: 4 * DASH,
            fee_reserve_credits: reserve,
            max_shieldable_credits: 4 * DASH - reserve,
            reason: None,
        }
    );
    // The call a host without the seed makes still plans from the `P2pkh` addresses alone.
    assert_eq!(
        wallet.shielded_shield_preflight(0).await.unwrap(),
        classical_only
    );

    // An address the shield's signer was not made with is not chosen.
    let unsigned = wallet
        .shielded_shield_plan_for_account(
            0,
            ShieldInputKinds::WithHeldP2pqkh,
            Some(&|address| *address != post_quantum),
        )
        .await
        .unwrap();
    assert_eq!(unsigned.preflight, classical_only);

    // The plan the shield executes signs with both signers.
    let plan = wallet
        .shielded_shield_plan_for_account(0, ShieldInputKinds::WithHeldP2pqkh, None)
        .await
        .unwrap();
    let inputs = plan.select_inputs(both.max_shieldable_credits).unwrap();
    assert_eq!(
        inputs,
        BTreeMap::from([(classical, DASH - reserve), (post_quantum, 3 * DASH)])
    );
    let p2pqkh_signer = wallet.platform().p2pqkh_signer(&seed()).await.unwrap();
    let host = HostSigner::default();
    let shield = signed_shield(
        &inputs,
        &WithP2pqkhSigner {
            p2pqkh: &p2pqkh_signer,
            other: &host,
        },
    )
    .await;
    assert_eq!(host.asked.load(Ordering::SeqCst), 1);
    assert_matches!(
        witnesses_of(&shield),
        [AddressWitness::P2pkh { .. }, AddressWitness::P2pqkh { .. }]
    );
}

#[tokio::test]
async fn should_plan_as_before_on_a_network_below_protocol_version_16() {
    let version_15 = PlatformVersion::get(15).unwrap();
    let sdk = dash_sdk::SdkBuilder::new_mock()
        .with_network(Network::Testnet)
        .with_version(version_15)
        .build()
        .unwrap();
    sdk.mock_verified_protocol_version(15).unwrap();
    let (_manager, wallet) = registered_wallet(sdk).await;
    fund_p2pkh(&wallet, [1; 20], DASH).await;
    fund_p2pkh(&wallet, [2; 20], 2 * DASH).await;
    // Credits the wallet holds for an address the network does not have yet.
    fund_p2pqkh(&wallet, 0, 5 * DASH).await;

    let reserve = shield_fee_reserve_credits(version_15).unwrap();
    let before = ShieldedShieldPreflight {
        can_shield: true,
        account_balance_credits: 3 * DASH,
        usable_balance_credits: 3 * DASH,
        fee_reserve_credits: reserve,
        max_shieldable_credits: 3 * DASH - reserve,
        reason: None,
    };
    assert_eq!(wallet.shielded_shield_preflight(0).await.unwrap(), before);
    assert_eq!(
        wallet
            .shielded_shield_preflight_with_held_p2pqkh(0)
            .await
            .unwrap(),
        before
    );
    assert!(!wallet.platform().shield_needs_p2pqkh_seed(0).await.unwrap());

    let plan = wallet
        .shielded_shield_plan_for_account(0, ShieldInputKinds::WithHeldP2pqkh, None)
        .await
        .unwrap();
    assert_eq!(
        plan.select_inputs(before.max_shieldable_credits).unwrap(),
        BTreeMap::from([(p2pkh(1), DASH - reserve), (p2pkh(2), 2 * DASH)])
    );
}

#[tokio::test]
async fn should_refuse_the_seed_of_another_wallet_before_anything_is_planned() {
    let (_manager, wallet) = registered_wallet(dash_sdk::Sdk::new_mock()).await;
    fund_p2pqkh(&wallet, 0, 5 * DASH).await;
    let directory = std::env::temp_dir().join(format!(
        "shield_from_p2pqkh_{}_{}",
        std::process::id(),
        hex::encode(&wallet.wallet_id()[..4])
    ));
    let coordinator = coordinator_at(&directory);
    let host = HostSigner::default();

    let foreign = wallet
        .shielded_shield_from_account_with_p2pqkh_seed(
            &coordinator,
            0,
            0,
            DASH,
            Some(Zeroizing::new([7; 64])),
            &host,
            UnreachableProver,
        )
        .await
        .unwrap_err();
    assert_eq!(foreign.payment_delivery(), PaymentDelivery::NotSent);
    assert!(
        format!("{foreign:?}").contains("SeedMismatch"),
        "{foreign:?}"
    );

    // With no seed, and with the wallet's own, the shield goes on to its admission, where a
    // wallet without shielded keys is refused as on the call that takes no seed.
    for own_seed in [None, Some(seed())] {
        assert_matches!(
            wallet
                .shielded_shield_from_account_with_p2pqkh_seed(
                    &coordinator,
                    0,
                    0,
                    DASH,
                    own_seed,
                    &host,
                    UnreachableProver,
                )
                .await,
            Err(PlatformWalletError::ShieldedNotBound)
        );
    }
    assert_matches!(
        wallet
            .shielded_shield_from_account_to_recipient_with_p2pqkh_seed(
                &coordinator,
                0,
                0,
                &[0xFF; 43],
                DASH,
                [0; 36],
                Some(seed()),
                &host,
                UnreachableProver,
            )
            .await,
        Err(PlatformWalletError::RefusedBeforeDispatch { source })
            if matches!(*source, PlatformWalletError::ShieldedBuildError(_))
    );
    assert_eq!(host.asked.load(Ordering::SeqCst), 0);
    let _ = std::fs::remove_dir_all(directory);
}

/// Stores nothing, and declares what a wallet needs of its store to hold `P2pqkh` addresses
/// and to bind shielded keys.
struct ShieldBindingTestPersister;

impl PlatformWalletPersistence for ShieldBindingTestPersister {
    fn store(&self, _: WalletId, _: PlatformWalletChangeSet) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
        Ok(())
    }

    fn load(&self) -> Result<ClientStartState, PersistenceError> {
        Ok(ClientStartState::default())
    }

    fn persistence_capabilities(&self) -> PersistenceCapabilities {
        PersistenceCapabilities::PLATFORM_P2PQKH_ADDRESSES
            .union(PersistenceCapabilities::SHIELDED_FVK_RESTART)
    }
}

/// A wallet with its shielded keys bound on a coordinator, one `P2pkh` address holding 1 DASH,
/// and the fee reserve its preflight shows for that.
async fn bound_wallet_shown_a_fee(
    tag: &str,
) -> (
    Arc<PlatformWalletManager<ShieldBindingTestPersister>>,
    Arc<PlatformWallet>,
    Arc<NetworkShieldedCoordinator>,
    std::path::PathBuf,
    Credits,
) {
    let latest = PlatformVersion::latest().protocol_version;
    let manager = Arc::new(PlatformWalletManager::new(
        Arc::new(pinned_mock_sdk_on_network_at(latest)),
        Arc::new(ShieldBindingTestPersister),
        Arc::new(NoopTestEventHandler),
    ));
    let wallet = manager.seeded_wallet(Network::Testnet, &seed()).await;
    let directory = std::env::temp_dir().join(format!(
        "shield_fee_limit_{tag}_{}_{}",
        std::process::id(),
        hex::encode(&wallet.wallet_id()[..4])
    ));
    let coordinator = coordinator_at(&directory);
    wallet
        .bind_shielded(&seed()[..], &[0], &coordinator)
        .await
        .unwrap();
    fund_p2pkh(&wallet, [1; 20], DASH).await;
    let shown = wallet
        .shielded_shield_preflight_with_held_p2pqkh(0)
        .await
        .unwrap()
        .fee_reserve_credits;
    (manager, wallet, coordinator, directory, shown)
}

#[tokio::test]
async fn should_refuse_a_shield_above_its_fee_limit_without_signing() {
    let (_manager, wallet, coordinator, directory, shown) = bound_wallet_shown_a_fee("above").await;
    // Credits arrive on a `P2pqkh` address after the fee was shown: its witness raises the
    // reserve of the shield the wallet would now make.
    fund_p2pqkh(&wallet, 0, 3 * DASH).await;
    let now = wallet
        .shielded_shield_preflight_with_held_p2pqkh(0)
        .await
        .unwrap()
        .fee_reserve_credits;
    assert!(now > shown);
    let host = HostSigner::default();
    let recipient = OrchardKeySet::from_seed(&[0x24; 32], Network::Testnet, 0)
        .unwrap()
        .default_address
        .to_raw_address_bytes();

    let into_own_pool = wallet
        .shielded_shield_from_account_with_p2pqkh_seed_within_fee_limit(
            &coordinator,
            0,
            0,
            DASH / 2,
            Some(shown),
            Some(seed()),
            &host,
            UnreachableProver,
        )
        .await
        .unwrap_err();
    assert_matches!(
        into_own_pool,
        PlatformWalletError::AddressFeeAboveLimit { fee_credits, max_fee_credits }
            if fee_credits == now && max_fee_credits == shown
    );
    assert_eq!(into_own_pool.payment_delivery(), PaymentDelivery::NotSent);

    // The classical shield plans from the `P2pkh` address alone, which keeps the fee shown: a
    // limit one credit below it is refused the same way.
    let classical = wallet
        .shielded_shield_from_account_within_fee_limit(
            &coordinator,
            0,
            0,
            DASH / 2,
            Some(shown - 1),
            &host,
            UnreachableProver,
        )
        .await
        .unwrap_err();
    assert_matches!(
        classical,
        PlatformWalletError::AddressFeeAboveLimit { fee_credits, max_fee_credits }
            if fee_credits == shown && max_fee_credits == shown - 1
    );
    assert_eq!(classical.payment_delivery(), PaymentDelivery::NotSent);

    // To a third party's address, with and without the seed.
    assert_matches!(
        wallet
            .shielded_shield_from_account_to_recipient_with_p2pqkh_seed_within_fee_limit(
                &coordinator,
                0,
                0,
                &recipient,
                DASH / 2,
                [0; 36],
                Some(shown),
                Some(seed()),
                &host,
                UnreachableProver,
            )
            .await,
        Err(PlatformWalletError::AddressFeeAboveLimit { fee_credits, .. }) if fee_credits == now
    );
    assert_matches!(
        wallet
            .shielded_shield_from_account_to_recipient_within_fee_limit(
                &coordinator,
                0,
                0,
                &recipient,
                DASH / 2,
                [0; 36],
                Some(shown - 1),
                &host,
                UnreachableProver,
            )
            .await,
        Err(PlatformWalletError::AddressFeeAboveLimit { fee_credits, .. }) if fee_credits == shown
    );
    assert_eq!(host.asked.load(Ordering::SeqCst), 0);
    let _ = std::fs::remove_dir_all(directory);
}

#[tokio::test]
async fn should_pass_a_shield_at_its_fee_limit_and_leave_one_with_no_limit_unchanged() {
    let (_manager, wallet, coordinator, directory, shown) = bound_wallet_shown_a_fee("at").await;
    let host = HostSigner::default();

    // Past the limit the shield goes on to read its inputs' nonces from Platform, which this
    // mock SDK does not answer: the same refusal with the limit met and with none given.
    let mut outcomes = Vec::new();
    for max_fee_credits in [Some(shown), Some(Credits::MAX), None] {
        let error = wallet
            .shielded_shield_from_account_with_p2pqkh_seed_within_fee_limit(
                &coordinator,
                0,
                0,
                DASH / 2,
                max_fee_credits,
                Some(seed()),
                &host,
                UnreachableProver,
            )
            .await
            .unwrap_err();
        assert!(
            !matches!(error, PlatformWalletError::AddressFeeAboveLimit { .. }),
            "{error:?}"
        );
        outcomes.push(error.to_string());
    }
    let without_limit = wallet
        .shielded_shield_from_account_with_p2pqkh_seed(
            &coordinator,
            0,
            0,
            DASH / 2,
            Some(seed()),
            &host,
            UnreachableProver,
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        without_limit.contains("fetch input nonces"),
        "{without_limit}"
    );
    for outcome in outcomes {
        assert_eq!(outcome, without_limit);
    }
    let _ = std::fs::remove_dir_all(directory);
}
