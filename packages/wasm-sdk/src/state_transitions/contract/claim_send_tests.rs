//! The claim of a fee pot between its options and its JavaScript result: the contract is
//! fetched again, the Rust SDK signs, broadcasts and waits, and what its wait proved comes
//! back as the SDK read it. The network is the Rust SDK's mock.

use super::*;
use crate::context_provider::WasmTrustedContext;
use crate::error::WasmSdkErrorKind;
use dapi_grpc::platform::v0::wait_for_state_transition_result_response::{
    wait_for_state_transition_result_response_v1::Result as WaitResult, Version,
    WaitForStateTransitionResultResponseV1,
};
use dapi_grpc::platform::v0::{
    GetDataContractRequest, Proof, ResponseMetadata, WaitForStateTransitionResultResponse,
};
use dash_sdk::dpp::data_contract::accessors::v0::DataContractV0Setters;
use dash_sdk::dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
use dash_sdk::dpp::data_contract::config::fee_shares::{
    ContractFeeShareAllocation, ContractFeeShareClaimState, ContractFeeShareHolding,
    ContractFeeShares,
};
use dash_sdk::dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dash_sdk::dpp::identity::v0::IdentityV0;
use dash_sdk::dpp::identity::{KeyType, Purpose, SecurityLevel};
use dash_sdk::dpp::state_transition::contract_fee_claim_transition::methods::ContractFeeClaimTransitionMethodsV0;
use dash_sdk::dpp::state_transition::contract_fee_claim_transition::ContractFeeClaimTransition;
use dash_sdk::dpp::state_transition::proof_result::{
    StateTransitionProofOutcome, StateTransitionProofResult,
};
use dash_sdk::dpp::state_transition::StateTransition;
use dash_sdk::dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dash_sdk::dpp::version::PlatformVersion;
use dash_sdk::platform::transition::broadcast::StateBeforeBlockVerification;
use dash_sdk::platform::Query;
use dash_sdk::{Sdk, SdkBuilder};
use drive_proof_verifier::types::IdentityContractNonceFetcher;
use secp256k1::{PublicKey, SecretKey};

const HOLDER: Identifier = Identifier::new([2; 32]);
const CONTRACT: Identifier = Identifier::new([3; 32]);
const OWNER: Identifier = Identifier::new([4; 32]);
const KEY_ID: u32 = 17;
/// The nonce the network holds for the holder and the contract: the claim signs at the next.
const STORED_NONCE: u64 = 5;

fn holder() -> (Identity, IdentitySignerWasm) {
    let secret = [43; 32];
    let key: IdentityPublicKey = IdentityPublicKeyV0 {
        id: KEY_ID,
        key_type: KeyType::ECDSA_SECP256K1,
        purpose: Purpose::AUTHENTICATION,
        security_level: SecurityLevel::CRITICAL,
        data: PublicKey::from_secret_key(&SecretKey::from_secret_bytes(secret).unwrap())
            .serialize()
            .to_vec()
            .into(),
        ..Default::default()
    }
    .into();
    let mut signer = IdentitySignerWasm::default();
    signer
        .add_identity_key(&IdentityPublicKeyWasm::from(key.clone()), secret.to_vec())
        .unwrap();
    let identity = IdentityV0 {
        id: HOLDER,
        public_keys: BTreeMap::from([(KEY_ID, key)]),
        balance: 1_000_000_000,
        revision: 1,
    };
    (identity.into(), signer)
}

/// A contract that shares its owner pot: every share is the holder's, who is not its owner.
fn contract_with_fee_shares() -> DataContract {
    let mut contract =
        load_system_data_contract(SystemDataContract::Dashpay, PlatformVersion::latest()).unwrap();
    contract.set_id(CONTRACT);
    contract.set_owner_id(OWNER);
    let fee_shares = ContractFeeShares::V0(ContractFeeSharesV0 {
        total: 1_000_000,
        locked_until: None,
        allocations: vec![ContractFeeShareAllocation {
            identity: HOLDER,
            shares: 1_000_000,
            release: None,
        }],
    });
    contract.set_config(contract.config().clone().with_fee_shares(Some(fee_shares)));
    assert!(ContractFeePot::Owner.claims_fee_share_holding(&contract));
    contract
}

/// The binding over `inner` and an empty contract cache, wired as a built SDK is: the cache is
/// the context provider of the Rust SDK, which registers with it the contract it fetches for
/// a claim.
fn binding(inner: Sdk) -> WasmSdk {
    let context = WasmTrustedContext::for_testing(vec![]);
    inner
        .set_context_provider(context.clone())
        .expect("the context provider is set");
    WasmSdk::new_for_testing(inner, Some(context))
}

/// How often `sdk` asked the network for the contract of the claim.
async fn contract_fetches(sdk: &WasmSdk) -> usize {
    let request: GetDataContractRequest = CONTRACT
        .query(&sdk.inner_sdk().query_settings())
        .expect("contract request");
    sdk.inner_sdk().clone().mock().request_count(&request).await
}

fn claim_state() -> ContractFeeShareClaimState {
    ContractFeeShareClaimState {
        contract_id: CONTRACT,
        claimant_id: HOLDER,
        balance: 1_012_345_000,
        holding: Some(ContractFeeShareHolding {
            shares: 1_000_000,
            settled_index: 12,
            unclaimed: 0,
        }),
        pot_credits: 345_000,
        paid_out: 12_000_000,
        owed: 0,
        last_claim: None,
    }
}

/// A claim of the owner pot of a contract that declares fee shares is sent: by a holder that
/// is not the contract's owner, at its next nonce. It comes back as the state of the shared
/// pot, with what the wait established about the payout. The answer of this network carries
/// no receipt, so nothing is established: the result does not say the claim paid, and names
/// no amount.
#[tokio::test]
async fn should_send_the_claim_of_a_holding_and_return_the_state_of_the_shared_pot() {
    let version = PlatformVersion::latest();
    let (identity, signer) = holder();
    let signed: StateTransition = ContractFeeClaimTransition::try_from_identity_with_signer(
        &identity,
        &KEY_ID,
        CONTRACT,
        ContractFeePot::Owner,
        STORED_NONCE + 1,
        0,
        &signer,
        version,
        None,
    )
    .await
    .expect("expected the claim to be signed");

    let mut inner = SdkBuilder::new_mock()
        .with_version(version)
        .build()
        .unwrap();
    inner
        .mock()
        .expect_fetch(CONTRACT, Some(contract_with_fee_shares()))
        .await
        .unwrap();
    inner
        .mock()
        .expect_fetch(
            (HOLDER, CONTRACT),
            Some(IdentityContractNonceFetcher(STORED_NONCE)),
        )
        .await
        .unwrap();
    let answer = WaitForStateTransitionResultResponse {
        version: Some(Version::V1(WaitForStateTransitionResultResponseV1 {
            result: Some(WaitResult::Proof(Proof::default())),
            metadata: Some(ResponseMetadata {
                height: 42,
                protocol_version: version.protocol_version,
                ..Default::default()
            }),
            state_before_block: None,
            state_after_block: None,
            transaction_receipt: None,
        })),
    };
    inner
        .mock()
        .expect_wait_with_state_before_block(
            &signed,
            answer,
            StateTransitionProofOutcome::affected_state(
                StateTransitionProofResult::VerifiedContractFeeShareClaim(claim_state()),
            ),
            StateBeforeBlockVerification::NotInResponse,
        )
        .await
        .unwrap();
    let sdk = binding(inner);
    assert!(sdk.get_cached_contract(&CONTRACT).is_none());

    let claimed = sdk
        .send_contract_fee_claim(&identity, CONTRACT, ContractFeePot::Owner, signer, None)
        .await
        .unwrap_or_else(|error| panic!("{}", error.message()));

    assert_eq!(
        claimed,
        ContractFeeClaimResult::SharedOwnerPot(SharedOwnerPotClaim {
            state: claim_state(),
            payout: SharedOwnerPotPayout::NotEstablished,
        })
    );
    // The contract was fetched once, by the Rust SDK, and the one the claim was read with is
    // the one this SDK holds from now on.
    assert_eq!(contract_fetches(&sdk).await, 1);
    let cached = sdk
        .get_cached_contract(&CONTRACT)
        .expect("expected the contract to be cached");
    assert!(ContractFeePot::Owner.claims_fee_share_holding(&cached));
}

/// A contract that does not exist ends the claim before anything is signed: the network of
/// this test answers no nonce and takes no broadcast, so a claim that went further would fail
/// in another way. Nothing was sent, and the error does not say it may have been.
#[tokio::test]
async fn should_send_no_claim_for_a_contract_that_does_not_exist() {
    let (identity, signer) = holder();
    let mut inner = SdkBuilder::new_mock()
        .with_version(PlatformVersion::latest())
        .build()
        .unwrap();
    inner
        .mock()
        .expect_fetch(CONTRACT, None as Option<DataContract>)
        .await
        .unwrap();
    let sdk = binding(inner);

    let error = sdk
        .send_contract_fee_claim(&identity, CONTRACT, ContractFeePot::Owner, signer, None)
        .await
        .expect_err("expected a contract that does not exist to end the claim");

    // Not found, as when the binding fetched the contract itself before the claim.
    assert_eq!(
        error.kind(),
        WasmSdkErrorKind::NotFound,
        "{}",
        error.message()
    );
    assert!(!error.is_result_unconfirmed(), "{}", error.message());
    assert_eq!(contract_fetches(&sdk).await, 1);
    assert!(sdk.get_cached_contract(&CONTRACT).is_none());
}
