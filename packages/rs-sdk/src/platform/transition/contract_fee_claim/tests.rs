//! The result of a contract fee claim: which of the two claims the network executed, what a
//! holding was paid, and the second reading of a proof with the contract fetched again when
//! this client's copy is from before the contract declared its fee shares.

use super::*;
use crate::platform::transition::broadcast::StateBeforeBlockVerification;
use crate::sdk::put_test_support::{
    assert_answered_wait, expect_executed, verify_receipts_of_test_quorum, CountingSigner,
    PutFixture, StateBefore,
};
use crate::SdkBuilder;
use dash_context_provider::ContextProviderError;
use dpp::data_contract::accessors::v0::DataContractV0Setters;
use dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
use dpp::data_contract::config::fee_shares::{ContractFeeShareAllocation, ContractFeeShares};
use dpp::data_contract::{DataContract, TokenConfiguration};
use dpp::identity::IdentityV0;
use dpp::prelude::CoreBlockHeight;
use dpp::state_transition::proof_result::StateTransitionProofOutcome;
use dpp::tests::fixtures::get_data_contract_fixture;
use drive_proof_verifier::types::IdentityContractNonceFetcher;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex};

const CLAIMANT: [u8; 32] = [0x21; 32];
const OWNER: [u8; 32] = [0x33; 32];

fn id(bytes: [u8; 32]) -> Identifier {
    Identifier::from(bytes)
}

fn version() -> &'static PlatformVersion {
    PlatformVersion::latest()
}

/// A contract of `OWNER`, declaring a million fee shares of which the claimant holds 600,000
/// when `with_fee_shares`.
fn contract(with_fee_shares: bool) -> DataContract {
    let mut contract = get_data_contract_fixture(Some(id(OWNER)), 0, version().protocol_version)
        .data_contract_owned();
    contract.set_id(id([0xC0; 32]));
    if with_fee_shares {
        let fee_shares = ContractFeeShares::V0(ContractFeeSharesV0 {
            total: 1_000_000,
            locked_until: None,
            allocations: vec![
                ContractFeeShareAllocation {
                    identity: id(CLAIMANT),
                    shares: 600_000,
                    release: None,
                },
                ContractFeeShareAllocation {
                    identity: id(OWNER),
                    shares: 400_000,
                    release: None,
                },
            ],
        });
        contract.set_config(contract.config().clone().with_fee_shares(Some(fee_shares)));
        contract.set_version(2);
    }
    contract
}

fn holding(shares: u32, settled_index: u128, unclaimed: Credits) -> ContractFeeShareHolding {
    ContractFeeShareHolding {
        shares,
        settled_index,
        unclaimed,
    }
}

/// The state a claim at index 12 leaves a holding of 600,000 shares in.
fn claim_state(holding: Option<ContractFeeShareHolding>) -> ContractFeeShareClaimState {
    ContractFeeShareClaimState {
        contract_id: contract(true).id(),
        claimant_id: id(CLAIMANT),
        balance: 9_000_000,
        holding,
        pot_credits: 5_145_000,
        paid_out: 7_200_000,
        owed: 0,
        last_claim: None,
    }
}

fn whole_pot() -> StateTransitionProofResult {
    StateTransitionProofResult::VerifiedContractFeeClaim(
        contract(false).id(),
        ContractFeePot::Owner,
        ContractFeePotLastClaim {
            epoch_index: 3,
            time_ms: 1_700_000_000_000,
            claimant_id: id(OWNER),
        },
        17,
        BTreeMap::from([(id(OWNER), 4_000)]),
    )
}

fn fee_share_claim() -> StateTransitionProofResult {
    StateTransitionProofResult::VerifiedContractFeeShareClaim(claim_state(Some(holding(
        600_000, 12, 0,
    ))))
}

/// The state before a claim's block as the proof verifier reads it: the claimant's holding,
/// a value or absent, among the other keys of the claim.
fn state_before(held: Option<ContractFeeShareHolding>) -> StateTransitionProofResult {
    StateTransitionProofResult::VerifiedStateEntries(vec![
        StateEntry {
            key: StateKey::IdentityCreditBalance {
                identity_id: id(CLAIMANT),
            },
            state: EntryState::Value(StateValue::Credits(1_800_000)),
        },
        // The holding of another identity, and of another contract, are not the claimant's.
        StateEntry {
            key: StateKey::FeeShareHolding {
                contract_id: contract(true).id(),
                identity_id: id(OWNER),
            },
            state: EntryState::Value(StateValue::FeeShareHolding(holding(1, 0, 999))),
        },
        StateEntry {
            key: StateKey::FeeShareHolding {
                contract_id: id([0xEE; 32]),
                identity_id: id(CLAIMANT),
            },
            state: EntryState::Value(StateValue::FeeShareHolding(holding(1, 0, 999))),
        },
        StateEntry {
            key: StateKey::FeeShareHolding {
                contract_id: contract(true).id(),
                identity_id: id(CLAIMANT),
            },
            state: match held {
                Some(held) => EntryState::Value(StateValue::FeeShareHolding(held)),
                None => EntryState::Absent,
            },
        },
    ])
}

fn before_block(state: StateTransitionProofResult) -> StateBeforeBlock {
    StateBeforeBlock {
        state,
        owner_balance: None,
        metadata: Default::default(),
        proof: Default::default(),
    }
}

#[test]
fn should_read_the_claim_the_network_executed_from_its_proof() {
    let claimed = ContractFeeClaimResult::try_from(whole_pot()).expect("expected a claim");
    let ContractFeeClaimResult::WholePot(pot) = &claimed else {
        panic!("expected the payout of a whole pot, got {claimed:?}");
    };
    assert_eq!(pot.remaining_credits, 17);
    assert_eq!(claimed.contract_id(), contract(false).id());
    assert_eq!(claimed.pot(), ContractFeePot::Owner);
    assert_eq!(claimed.balances(), BTreeMap::from([(id(OWNER), 4_000)]));

    let claimed = ContractFeeClaimResult::try_from(fee_share_claim()).expect("expected a claim");
    let ContractFeeClaimResult::FeeShareHolding(held) = &claimed else {
        panic!("expected the claim of a holding, got {claimed:?}");
    };
    // The proof of the claim's own block does not say what the claim paid.
    assert_eq!(held.claimed, None);
    assert_eq!(held.holding_left(), Some(holding(600_000, 12, 0)));
    assert_eq!(held.state.owed, 0);
    assert_eq!(claimed.contract_id(), contract(true).id());
    assert_eq!(claimed.pot(), ContractFeePot::Owner);
    assert_eq!(
        claimed.balances(),
        BTreeMap::from([(id(CLAIMANT), 9_000_000)])
    );

    let error = ContractFeeClaimResult::try_from(
        StateTransitionProofResult::VerifiedTokenBalanceAbsence(id(OWNER)),
    )
    .expect_err("expected another result to be refused");
    assert!(error.to_string().contains("expected a contract fee claim"));
}

/// A caller that asks for the payout of a whole pot is told when the claim paid a holding,
/// and is not given a payout that did not happen.
#[test]
fn should_not_read_the_claim_of_a_holding_as_the_payout_of_a_whole_pot() {
    assert!(ClaimedContractFees::try_from(whole_pot()).is_ok());
    let error = ClaimedContractFees::try_from(fee_share_claim())
        .expect_err("expected the claim of a holding to be refused");
    assert!(
        error.to_string().contains("ContractFeeClaimResult"),
        "{error}"
    );
}

#[test]
fn should_tell_what_the_block_paid_a_holding_from_the_state_before_it() {
    let claimed = |after: Option<ContractFeeShareHolding>,
                   before: Option<StateTransitionProofResult>| {
        ClaimedFeeShareHolding {
            state: claim_state(after),
            claimed: None,
        }
        .with_state_before_block(before.map(before_block).as_ref())
        .claimed
    };
    let after = Some(holding(600_000, 12, 0));

    // 600,000 shares settled at 0 and claimed at index 12, the example of the claim.
    assert_eq!(
        claimed(after, Some(state_before(Some(holding(600_000, 0, 0))))),
        Some(7_200_000)
    );
    // What was unclaimed before is paid too.
    assert_eq!(
        claimed(after, Some(state_before(Some(holding(600_000, 5, 40))))),
        Some(40 + 600_000 * 7)
    );
    // A holding without shares is paid what it had unclaimed, and is gone.
    assert_eq!(
        claimed(None, Some(state_before(Some(holding(0, 9, 77))))),
        Some(77)
    );

    // Without the state before the block nothing says what was paid.
    assert_eq!(claimed(after, None), None);
    // Nor does a state that shows no holding before, or one whose shares changed since.
    assert_eq!(claimed(after, Some(state_before(None))), None);
    assert_eq!(
        claimed(after, Some(state_before(Some(holding(500_000, 0, 0))))),
        None
    );
    // A state before the block that does not answer for the holding at all.
    assert_eq!(
        claimed(
            after,
            Some(StateTransitionProofResult::VerifiedStateEntries(vec![]))
        ),
        None
    );
    assert_eq!(claimed(after, Some(whole_pot())), None);
}

/// A context provider that holds contracts and nothing else.
#[derive(Default)]
struct Contracts(Mutex<BTreeMap<Identifier, Arc<DataContract>>>);

impl Contracts {
    fn holding(contract: &DataContract) -> Arc<Self> {
        let contracts = Self::default();
        contracts.register_data_contract(Arc::new(contract.clone()));
        Arc::new(contracts)
    }
}

impl ContextProvider for Contracts {
    fn get_data_contract(
        &self,
        id: &Identifier,
        _: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        Ok(self.0.lock().expect("the lock is held").get(id).cloned())
    }

    fn register_data_contract(&self, contract: Arc<DataContract>) {
        self.0
            .lock()
            .expect("the lock is held")
            .insert(contract.id(), contract);
    }

    fn get_token_configuration(
        &self,
        _: &Identifier,
    ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
        Ok(None)
    }

    fn get_quorum_public_key(
        &self,
        _: u32,
        _: [u8; 32],
        _: u32,
    ) -> Result<[u8; 48], ContextProviderError> {
        Err(ContextProviderError::Generic("no quorum keys".to_string()))
    }

    fn get_platform_activation_height(&self) -> Result<CoreBlockHeight, ContextProviderError> {
        Ok(1)
    }
}

fn read(result: StateTransitionProofResult) -> StateTransitionResultAroundBlock {
    StateTransitionResultAroundBlock {
        outcome: StateTransitionProofOutcome::affected_state(result),
        metadata: Default::default(),
        state_before_block: StateBeforeBlockVerification::NotInResponse,
        receipt: None,
    }
}

/// How a verification with the contract a provider holds reads the proof of a claim that paid
/// a holding: as that claim with the contract that declares the fee shares, and with a contract
/// from before them as `stale` gives it, the payout of a whole pot or a refusal.
struct Reading<'a> {
    provider: &'a Contracts,
    stale: fn() -> Result<StateTransitionResultAroundBlock, Error>,
    verifications: AtomicUsize,
}

impl Reading<'_> {
    async fn verify(&self) -> Result<StateTransitionResultAroundBlock, Error> {
        self.verifications.fetch_add(1, Ordering::SeqCst);
        let declares =
            held_contract_declares_fee_shares(self.provider, &contract(true).id(), version());
        if declares {
            Ok(read(fee_share_claim()))
        } else {
            (self.stale)()
        }
    }
}

fn read_as_a_whole_pot() -> Result<StateTransitionResultAroundBlock, Error> {
    Ok(read(whole_pot()))
}

fn refused_without_a_last_claim() -> Result<StateTransitionResultAroundBlock, Error> {
    Err(Error::Proof(
        drive_proof_verifier::Error::ResponseDecodeError {
            error: "the verifier's contract is from before the fee shares".to_string(),
        },
    ))
}

/// A mock SDK whose provider holds `held`, and whose network answers the fetch of the contract
/// with `fetched` when it is given one.
async fn sdk_holding(held: &DataContract, fetched: Option<DataContract>) -> (Sdk, Arc<Contracts>) {
    let mut sdk = SdkBuilder::new_mock()
        .with_version(version())
        .build()
        .expect("expected a mock sdk");
    let provider = Contracts::holding(held);
    sdk.set_context_provider(Arc::clone(&provider))
        .expect("expected the provider to be set");
    if let Some(fetched) = fetched {
        sdk.mock()
            .expect_fetch(fetched.id(), Some(fetched))
            .await
            .expect("expected the fetch to be mocked");
    }
    (sdk, provider)
}

/// The case the claim's wait closes: the update that adds the fee shares lands between this
/// client's fetch of the contract and the block that executes the claim. Read with the
/// contract from before the declaration, the proof is the payout of a whole pot when the pot
/// was paid out before, and a refusal when it never was. Both end as the claim of the holding
/// after one fetch of the contract and a second reading of the same proof.
#[tokio::test]
async fn should_read_a_claim_again_with_the_contract_fetched_once_when_its_copy_predates_the_fee_shares(
) {
    for stale in [read_as_a_whole_pot, refused_without_a_last_claim] {
        let (sdk, provider) = sdk_holding(&contract(false), Some(contract(true))).await;
        let reading = Reading {
            provider: &provider,
            stale,
            verifications: AtomicUsize::new(0),
        };
        let refetched = AtomicBool::new(false);

        let verified = verify_owner_pot_claim_wait(
            &sdk,
            contract(true).id(),
            provider.as_ref(),
            &refetched,
            || Ok(Some(true)),
            || reading.verify(),
        )
        .await
        .expect("expected the claim to be read");

        assert_eq!(verified.outcome.result(), &fee_share_claim());
        assert_eq!(reading.verifications.load(Ordering::SeqCst), 2);
        assert!(refetched.load(Ordering::SeqCst));
        // The contract fetched is the one the provider holds from here on.
        assert!(held_contract_declares_fee_shares(
            provider.as_ref(),
            &contract(true).id(),
            version()
        ));
    }
}

/// When the contract cannot be fetched again, or the fetch returns a copy that is still from
/// before the fee shares, the answer is not read: neither the payout of a whole pot nor the
/// refusal is returned, and the wait ends on the error its caller reports as unconfirmed.
#[tokio::test]
async fn should_not_read_a_claim_when_the_contract_fetched_again_does_not_help() {
    for stale in [read_as_a_whole_pot, refused_without_a_last_claim] {
        for fetched in [None, Some(contract(false))] {
            let (sdk, provider) = sdk_holding(&contract(false), fetched).await;
            let reading = Reading {
                provider: &provider,
                stale,
                verifications: AtomicUsize::new(0),
            };
            let refetched = AtomicBool::new(false);

            let error = verify_owner_pot_claim_wait(
                &sdk,
                contract(true).id(),
                provider.as_ref(),
                &refetched,
                || Ok(Some(true)),
                || reading.verify(),
            )
            .await
            .expect_err("expected the answer not to be read");

            assert!(
                matches!(error, Error::StaleDataContract { contract_id } if contract_id == contract(true).id()),
                "{error:?}"
            );
            assert!(error
                .into_unconfirmed()
                .is_state_transition_result_unconfirmed());
            // The proof was not read a second time with a contract that cannot read it.
            assert_eq!(reading.verifications.load(Ordering::SeqCst), 1);
        }
    }
}

/// The contract is fetched again once for the whole wait: a second answer that still shows
/// fee shares the contract held does not declare is not read, and nothing is fetched.
#[tokio::test]
async fn should_fetch_the_contract_again_only_once_in_a_wait() {
    let (sdk, provider) = sdk_holding(&contract(false), Some(contract(true))).await;
    let reading = Reading {
        provider: &provider,
        stale: read_as_a_whole_pot,
        verifications: AtomicUsize::new(0),
    };
    let refetched = AtomicBool::new(true);

    let error = verify_owner_pot_claim_wait(
        &sdk,
        contract(true).id(),
        provider.as_ref(),
        &refetched,
        || Ok(Some(true)),
        || reading.verify(),
    )
    .await
    .expect_err("expected the answer not to be read");

    assert!(
        matches!(error, Error::StaleDataContract { .. }),
        "{error:?}"
    );
    assert!(!held_contract_declares_fee_shares(
        provider.as_ref(),
        &contract(true).id(),
        version()
    ));
}

/// The first reading stands, and nothing is fetched, in every other case: the contract held
/// declares the fee shares, the state proved holds none, the producer proves no such state,
/// or the proof cannot be asked.
#[tokio::test]
async fn should_keep_the_first_reading_when_the_contract_held_is_not_from_before_the_fee_shares() {
    type Shown = fn() -> Result<Option<bool>, drive_proof_verifier::Error>;
    let cases: [(
        bool,
        Shown,
        fn() -> Result<StateTransitionResultAroundBlock, Error>,
    ); 5] = [
        // Held with the fee shares: the proof is not even asked.
        (
            true,
            || panic!("the proof must not be asked"),
            read_as_a_whole_pot,
        ),
        (false, || Ok(Some(false)), read_as_a_whole_pot),
        (false, || Ok(None), read_as_a_whole_pot),
        (
            false,
            || Err(drive_proof_verifier::Error::NoProofInResult),
            read_as_a_whole_pot,
        ),
        (false, || Ok(Some(false)), refused_without_a_last_claim),
    ];
    for (declares, shown, stale) in cases {
        // No fetch is mocked: one would fail.
        let (sdk, provider) = sdk_holding(&contract(declares), None).await;
        let reading = Reading {
            provider: &provider,
            stale,
            verifications: AtomicUsize::new(0),
        };
        let refetched = AtomicBool::new(false);

        let verified = verify_owner_pot_claim_wait(
            &sdk,
            contract(true).id(),
            provider.as_ref(),
            &refetched,
            shown,
            || reading.verify(),
        )
        .await;

        assert_eq!(reading.verifications.load(Ordering::SeqCst), 1);
        assert!(!refetched.load(Ordering::SeqCst));
        match (declares, verified) {
            (true, Ok(verified)) => assert_eq!(verified.outcome.result(), &fee_share_claim()),
            (false, Ok(verified)) => assert_eq!(verified.outcome.result(), &whole_pot()),
            (false, Err(error)) => assert!(matches!(error, Error::Proof(_)), "{error:?}"),
            (true, Err(error)) => panic!("unexpected {error:?}"),
        }
    }
}

#[test]
fn should_name_the_contract_of_a_claim_of_an_owner_pot_alone() {
    let claim = |pot| {
        let mut claim =
            ContractFeeClaimTransition::default_versioned(version()).expect("expected a claim");
        claim.set_data_contract_id(contract(true).id());
        claim.set_pot(pot);
        StateTransition::from(claim)
    };
    assert_eq!(
        owner_pot_claim_contract(&claim(ContractFeePot::Owner)),
        Some(contract(true).id())
    );
    assert_eq!(
        owner_pot_claim_contract(&claim(ContractFeePot::Moderators)),
        None
    );
}

/// A holder with a CRITICAL authentication key, and a mock network that answers its claim of
/// the owner pot of the contract as a node that executed it, with `outcome` and the state
/// before the block when given.
async fn executed_claim(
    outcome: StateTransitionProofResult,
    before: Option<StateTransitionProofResult>,
) -> (Sdk, Identity, CountingSigner) {
    let contract = contract(true);
    let key =
        IdentityPublicKey::random_ecdsa_critical_level_authentication_key(1, Some(1), version())
            .expect("expected a key")
            .0;
    let identity = Identity::V0(IdentityV0 {
        id: id(CLAIMANT),
        public_keys: BTreeMap::from([(key.id(), key.clone())]),
        balance: 1_800_000,
        revision: 0,
    });
    let signer = CountingSigner::default();
    let mut sdk = SdkBuilder::new_mock()
        .with_version(version())
        .build()
        .expect("expected a mock sdk");
    verify_receipts_of_test_quorum(&sdk);
    sdk.mock()
        .expect_fetch(contract.id(), Some(contract.clone()))
        .await
        .expect("expected the contract fetch to be mocked")
        .expect_fetch(
            (identity.id(), contract.id()),
            Some(IdentityContractNonceFetcher(0)),
        )
        .await
        .expect("expected the nonce fetch to be mocked");
    let transition = ContractFeeClaimTransition::try_from_identity_with_signer(
        &identity,
        &key.id(),
        contract.id(),
        ContractFeePot::Owner,
        1,
        0,
        &signer,
        version(),
        None,
    )
    .await
    .expect("expected the claim to be signed");
    expect_executed(
        &mut sdk,
        &transition,
        StateTransitionProofOutcome::affected_state(outcome),
        before.map(StateBefore::of),
    )
    .await;
    (sdk, identity, signer)
}

/// The claim of a holding comes back as its typed result, with what the block paid and the
/// holding left, on a contract that declares fee shares: it is no longer refused before it is
/// sent, and it is not an error after it executed.
#[tokio::test]
async fn should_claim_a_fee_share_holding_and_tell_what_it_was_paid() {
    let before = state_before(Some(holding(600_000, 0, 0)));
    let (sdk, identity, signer) = executed_claim(fee_share_claim(), Some(before)).await;

    let waited = identity
        .claim_contract_fees_with_wait_result(
            &sdk,
            contract(true).id(),
            ContractFeePot::Owner,
            None,
            signer,
            PutFixture::settings(),
        )
        .await
        .expect("expected the claim to be read");

    assert_answered_wait(
        &waited,
        Some(StateBefore::of(state_before(Some(holding(600_000, 0, 0))))),
    );
    let ContractFeeClaimResult::FeeShareHolding(claimed) = waited.value else {
        panic!("expected the claim of a holding, got {:?}", waited.value);
    };
    assert_eq!(claimed.claimed, Some(7_200_000));
    assert_eq!(claimed.holding_left(), Some(holding(600_000, 12, 0)));
    assert_eq!(claimed.state.balance, 9_000_000);
    assert_eq!(claimed.state.owed, 0);
}

/// An answer without the state before the block still gives the holding left: what was paid
/// is then not known, and is not made up.
#[tokio::test]
async fn should_claim_a_fee_share_holding_without_the_state_before_its_block() {
    let (sdk, identity, signer) = executed_claim(fee_share_claim(), None).await;

    let claimed = identity
        .claim_contract_fees(
            &sdk,
            contract(true).id(),
            ContractFeePot::Owner,
            None,
            signer,
            PutFixture::settings(),
        )
        .await
        .expect("expected the claim to be read");

    assert_eq!(
        claimed,
        ContractFeeClaimResult::FeeShareHolding(ClaimedFeeShareHolding {
            state: claim_state(Some(holding(600_000, 12, 0))),
            claimed: None,
        })
    );
}

/// The payout of a whole pot is read as before.
#[tokio::test]
async fn should_claim_a_whole_pot_as_before() {
    let (sdk, identity, signer) = executed_claim(whole_pot(), None).await;

    let (claimed, metadata) = identity
        .claim_contract_fees_with_metadata(
            &sdk,
            contract(true).id(),
            ContractFeePot::Owner,
            None,
            signer,
            PutFixture::settings(),
        )
        .await
        .expect("expected the claim to be read");

    let ContractFeeClaimResult::WholePot(claimed) = claimed else {
        panic!("expected the payout of a whole pot, got {claimed:?}");
    };
    assert_eq!(claimed.remaining_credits, 17);
    assert!(metadata.height > 0);
}
