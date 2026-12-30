//! The result of a contract fee claim: what the wait of a claim proves of the payout it made,
//! and the second reading of a proof with the contract fetched again when this client's copy
//! is from before the contract declared its fee shares.

use super::*;
use crate::platform::transition::broadcast::StateBeforeBlockVerification;
use crate::sdk::put_test_support::{
    assert_answered_wait, expect_executed, verify_receipts_of_test_quorum, CountingSigner,
    PutFixture, StateBefore, EXECUTED_AT,
};
use crate::SdkBuilder;
use dash_context_provider::ContextProviderError;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
use dpp::data_contract::config::fee_shares::{ContractFeeShareAllocation, ContractFeeShares};
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::data_contract::{DataContract, TokenConfiguration};
use dpp::identity::IdentityV0;
use dpp::prelude::CoreBlockHeight;
use dpp::state_transition::proof_result::{
    EntryState, StateEntry, StateKey, StateTransitionProofOutcome, StateValue,
};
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

/// The time of the block the claim's wait is of in these tests.
const CLAIM_BLOCK_TIME_MS: u64 = 1_700_000_600_000;

/// The metadata of the block the claim's wait is of.
fn claim_block() -> ResponseMetadata {
    ResponseMetadata {
        height: EXECUTED_AT,
        time_ms: CLAIM_BLOCK_TIME_MS,
        ..Default::default()
    }
}

/// The receipt of a claim that executed in the block [`claim_block`] names.
fn executed_receipt() -> VerifiedTransactionReceipt {
    VerifiedTransactionReceipt {
        block_height: EXECUTED_AT,
        code: 0,
        gas_used: 123,
    }
}

/// A payout of the whole pot signed by `claimant` in a block of the time `time_ms`.
fn whole_pot_payout(claimant: [u8; 32], time_ms: u64) -> ContractFeePotLastClaim {
    ContractFeePotLastClaim {
        epoch_index: 3,
        time_ms,
        claimant_id: id(claimant),
    }
}

/// The state of a shared owner pot with `last_claim` as its last payout of the whole pot and
/// `paid_out` paid to holdings.
fn shared_pot(last_claim: Option<ContractFeePotLastClaim>, paid_out: u128) -> SharedOwnerPotClaim {
    SharedOwnerPotClaim {
        state: ContractFeeShareClaimState {
            last_claim,
            paid_out,
            ..claim_state(Some(holding(600_000, 12, 0)))
        },
        payout: SharedOwnerPotPayout::NotEstablished,
    }
}

#[test]
fn should_read_what_the_proof_of_a_claim_shows() {
    let claimed = ContractFeeClaimResult::try_from(whole_pot()).expect("expected a claim");
    let ContractFeeClaimResult::WholePot(pot) = &claimed else {
        panic!("expected the payout of a whole pot, got {claimed:?}");
    };
    assert_eq!(pot.remaining_credits, 17);
    assert_eq!(claimed.contract_id(), contract(false).id());
    assert_eq!(claimed.pot(), ContractFeePot::Owner);
    assert_eq!(claimed.balances(), BTreeMap::from([(id(OWNER), 4_000)]));

    let claimed = ContractFeeClaimResult::try_from(fee_share_claim()).expect("expected a claim");
    let ContractFeeClaimResult::SharedOwnerPot(shared) = &claimed else {
        panic!("expected the state of a shared owner pot, got {claimed:?}");
    };
    // The proof of the claim's own block does not say what payout the claim made: that
    // takes the claim's receipt.
    assert_eq!(shared.payout, SharedOwnerPotPayout::NotEstablished);
    assert_eq!(shared.holding(), Some(holding(600_000, 12, 0)));
    assert_eq!(shared.last_whole_pot_payout(), None);
    assert_eq!(shared.state.owed, 0);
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

/// A caller that asks for the payout of a whole pot is told when the proof is of a shared
/// owner pot, and is not given a payout that did not happen.
#[test]
fn should_not_read_the_state_of_a_shared_owner_pot_as_the_payout_of_a_whole_pot() {
    assert!(ClaimedContractFees::try_from(whole_pot()).is_ok());
    let error = ClaimedContractFees::try_from(fee_share_claim())
        .expect_err("expected the state of a shared owner pot to be refused");
    assert!(
        error.to_string().contains("ContractFeeClaimResult"),
        "{error}"
    );
}

/// The record of a payout of the whole pot is the claimant's own, of one block's time.
#[test]
fn should_tell_a_whole_pot_payout_by_the_claimant_at_a_block_time_from_any_other() {
    let recorded = |last_claim| {
        shared_pot(last_claim, 1).records_whole_pot_payout_by_claimant_at(CLAIM_BLOCK_TIME_MS)
    };
    assert!(recorded(Some(whole_pot_payout(
        CLAIMANT,
        CLAIM_BLOCK_TIME_MS
    ))));
    // Another identity's, an earlier block's, and none at all.
    assert!(!recorded(Some(whole_pot_payout(
        OWNER,
        CLAIM_BLOCK_TIME_MS
    ))));
    assert!(!recorded(Some(whole_pot_payout(
        CLAIMANT,
        CLAIM_BLOCK_TIME_MS - 1
    ))));
    assert!(!recorded(None));
}

/// With the receipt of a claim that executed in the proved block, the block's state says
/// which payout the claim made in every case but one.
#[test]
fn should_establish_the_payout_of_a_claim_from_its_receipt_and_the_state_of_its_block() {
    let read = |last_claim, paid_out| {
        shared_pot(last_claim, paid_out)
            .with_wait_evidence(Some(executed_receipt()), &claim_block())
    };
    let payout = |result| match result {
        ContractFeeClaimResult::SharedOwnerPot(shared) => shared.payout,
        whole => panic!("expected the state of a shared owner pot, got {whole:?}"),
    };

    // No payout of the whole pot by the claimant at the block's time: the claim paid the
    // holding. So with no payout of the whole pot at all, with one from an earlier block
    // (the stale contract case, once read again), and with another identity's.
    for last_claim in [
        None,
        Some(whole_pot_payout(CLAIMANT, CLAIM_BLOCK_TIME_MS - 60_000)),
        Some(whole_pot_payout(OWNER, CLAIM_BLOCK_TIME_MS)),
    ] {
        assert_eq!(
            payout(read(last_claim, 7_200_000)),
            SharedOwnerPotPayout::Holding,
            "{last_claim:?}"
        );
    }

    // The claimant's payout of the whole pot at the block's time, and nothing ever paid to a
    // holding: the claim was that payout, made before the update that added the fee shares
    // in the same block. It is the result of a whole pot, as a contract without fee shares
    // reads it.
    let own_payout = whole_pot_payout(CLAIMANT, CLAIM_BLOCK_TIME_MS);
    assert_eq!(
        read(Some(own_payout), 0),
        ContractFeeClaimResult::WholePot(ClaimedContractFees {
            contract_id: contract(true).id(),
            pot: ContractFeePot::Owner,
            last_claim: own_payout,
            remaining_credits: 5_145_000,
            balances: BTreeMap::from([(id(CLAIMANT), 9_000_000)]),
        })
    );

    // The same record, and holdings were paid: this claim was that payout, or it paid the
    // claimant's holding after the claimant's other transition made that payout. The block's
    // state is the same for both, so neither is asserted.
    let ambiguous = read(Some(own_payout), 1);
    let ContractFeeClaimResult::SharedOwnerPot(shared) = &ambiguous else {
        panic!("expected the state of a shared owner pot, got {ambiguous:?}");
    };
    assert_eq!(shared.payout, SharedOwnerPotPayout::WholePotOrHolding);
    assert_eq!(shared.last_whole_pot_payout(), Some(own_payout));
    assert_eq!(shared.holding(), Some(holding(600_000, 12, 0)));

    // An executed claim that left neither record is state nothing writes: nothing is made
    // of it.
    assert_eq!(payout(read(None, 0)), SharedOwnerPotPayout::NotEstablished);
}

/// Without a receipt that shows the claim executed in the proved block, the state is the
/// affected state alone, and nothing is established from it: not a payout to the holding,
/// and not a whole pot.
#[test]
fn should_establish_nothing_without_a_receipt_of_the_claim_in_the_proved_block() {
    let own_payout = Some(whole_pot_payout(CLAIMANT, CLAIM_BLOCK_TIME_MS));
    let receipts = [
        None,
        // Included and refused: the claim did not execute.
        Some(VerifiedTransactionReceipt {
            code: 41112,
            ..executed_receipt()
        }),
        // Executed in another block than the one the state is of.
        Some(VerifiedTransactionReceipt {
            block_height: EXECUTED_AT - 1,
            ..executed_receipt()
        }),
    ];
    for receipt in receipts {
        for (last_claim, paid_out) in [(None, 7_200_000), (own_payout, 0), (own_payout, 1)] {
            let result =
                shared_pot(last_claim, paid_out).with_wait_evidence(receipt, &claim_block());
            assert_eq!(
                result,
                ContractFeeClaimResult::SharedOwnerPot(shared_pot(last_claim, paid_out)),
                "{receipt:?} {last_claim:?} {paid_out}"
            );
        }
    }
}

/// The question whether a proof's state holds fee shares is asked with the tables the answer
/// is read with: an SDK pinned before protocol version 16 asks an answer signed at 16 with
/// the tables of 16, and an answer signed before 16 is not asked at all.
#[test]
fn should_ask_the_proof_with_the_tables_its_answer_is_signed_at() {
    let at = |protocol_version| {
        PlatformVersion::get(protocol_version).expect("expected a known protocol version")
    };
    let asked_at = |stored, signed_at| {
        fee_share_question_version(at(stored), signed_at).map(|version| version.protocol_version)
    };
    // The reader of the question exists from protocol version 16.
    assert_eq!(asked_at(16, 16), Some(16));
    // Pinned at 14 or 15, answered by a network at 16: asked with the tables of 16.
    assert_eq!(asked_at(14, 16), Some(16));
    assert_eq!(asked_at(15, 16), Some(16));
    // Ahead of the network: the SDK's own tables read an answer signed at an older version.
    assert_eq!(asked_at(16, 15), Some(16));
    // An answer signed before 16, read with tables from before 16: nothing to ask.
    assert_eq!(asked_at(15, 15), None);
    assert_eq!(asked_at(14, 15), None);
}

/// A context provider that holds contracts and nothing else, and can be made to fail every
/// read of one.
#[derive(Default)]
struct Contracts {
    held: Mutex<BTreeMap<Identifier, Arc<DataContract>>>,
    fails: bool,
}

impl Contracts {
    fn holding(contract: &DataContract) -> Arc<Self> {
        let contracts = Self::default();
        contracts.register_data_contract(Arc::new(contract.clone()));
        Arc::new(contracts)
    }

    /// Whether the contract held for the claimed contract's id declares fee shares.
    fn declares_fee_shares(&self) -> bool {
        self.get_data_contract(&contract(true).id(), version())
            .ok()
            .flatten()
            .is_some_and(|contract| contract.config().fee_shares().is_some())
    }
}

impl ContextProvider for Contracts {
    fn get_data_contract(
        &self,
        id: &Identifier,
        _: &PlatformVersion,
    ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
        if self.fails {
            return Err(ContextProviderError::Generic(
                "the contract store cannot be read".to_string(),
            ));
        }
        Ok(self.held.lock().expect("the lock is held").get(id).cloned())
    }

    fn register_data_contract(&self, contract: Arc<DataContract>) {
        self.held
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
        if self.provider.declares_fee_shares() {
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
        assert!(provider.declares_fee_shares());
    }
}

/// When the contract cannot be fetched again, or the fetch returns a copy that is still from
/// before the fee shares, the answer is not read: neither the payout of a whole pot nor the
/// refusal is returned, and the wait ends on the error its caller reports as unconfirmed.
#[tokio::test]
async fn should_not_read_a_claim_when_the_contract_fetched_again_does_not_help() {
    for stale in [read_as_a_whole_pot, refused_without_a_last_claim] {
        for fetched in [None, Some(contract(false))] {
            let fetched_again = fetched.is_some();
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
            // Read a second time only with a contract that was fetched again.
            assert_eq!(
                reading.verifications.load(Ordering::SeqCst),
                if fetched_again { 2 } else { 1 }
            );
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
    assert!(!provider.declares_fee_shares());
}

/// The first reading stands, and nothing is fetched, in every other case: it is already the
/// reading a contract with fee shares gives, the state proved holds none, the producer proves
/// no such state, or neither the reading nor the question of the proof succeeded.
#[tokio::test]
async fn should_keep_the_first_reading_when_it_is_not_of_a_contract_from_before_the_fee_shares() {
    type Shown = fn() -> Result<Option<bool>, drive_proof_verifier::Error>;
    type Read = fn() -> Result<StateTransitionResultAroundBlock, Error>;
    let cases: [(bool, Shown, Read); 5] = [
        // Read as a shared owner pot: the proof is not even asked.
        (
            true,
            || panic!("the proof must not be asked"),
            read_as_a_whole_pot,
        ),
        (false, || Ok(Some(false)), read_as_a_whole_pot),
        (false, || Ok(None), read_as_a_whole_pot),
        (false, || Ok(Some(false)), refused_without_a_last_claim),
        // The proof cannot be asked, and the reading failed on it too: its failure is the
        // one reported.
        (
            false,
            || Err(drive_proof_verifier::Error::NoProofInResult),
            refused_without_a_last_claim,
        ),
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

        let verified =
            verify_owner_pot_claim_wait(&sdk, contract(true).id(), &refetched, shown, || {
                reading.verify()
            })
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

/// A reading that verified as the payout of a whole pot is not confirmed by a question of the
/// proof that failed: it is held as one that may be of a contract from before the fee shares.
/// The contract is fetched again and the answer read again, and the whole pot is returned
/// only by a reading the contract fetched again does not change into a shared owner pot,
/// which is never: it ends unconfirmed instead.
#[tokio::test]
async fn should_not_take_a_failed_question_of_the_proof_as_confirming_a_whole_pot() {
    let cannot_be_asked = || Err(drive_proof_verifier::Error::NoProofInResult);

    // The contract fetched again declares the fee shares: the claim is read with it.
    let (sdk, provider) = sdk_holding(&contract(false), Some(contract(true))).await;
    let reading = Reading {
        provider: &provider,
        stale: read_as_a_whole_pot,
        verifications: AtomicUsize::new(0),
    };
    let refetched = AtomicBool::new(false);
    let verified = verify_owner_pot_claim_wait(
        &sdk,
        contract(true).id(),
        &refetched,
        cannot_be_asked,
        || reading.verify(),
    )
    .await
    .expect("expected the claim to be read");
    assert_eq!(verified.outcome.result(), &fee_share_claim());
    assert_eq!(reading.verifications.load(Ordering::SeqCst), 2);

    // The contract cannot be fetched again, or still declares none: the whole pot of the
    // first reading is not returned.
    for fetched in [None, Some(contract(false))] {
        let (sdk, provider) = sdk_holding(&contract(false), fetched).await;
        let reading = Reading {
            provider: &provider,
            stale: read_as_a_whole_pot,
            verifications: AtomicUsize::new(0),
        };
        let refetched = AtomicBool::new(false);
        let error = verify_owner_pot_claim_wait(
            &sdk,
            contract(true).id(),
            &refetched,
            cannot_be_asked,
            || reading.verify(),
        )
        .await
        .expect_err("expected the whole pot not to be returned");
        assert!(
            matches!(error, Error::StaleDataContract { .. }),
            "{error:?}"
        );
        assert!(error
            .into_unconfirmed()
            .is_state_transition_result_unconfirmed());
    }
}

/// What decides is the reading and the proof, not a look into the context provider. A
/// provider that cannot be read changes nothing for a reading that verified: the reading of
/// a shared owner pot is returned as it is, and the payout of a whole pot of a state without
/// fee shares too. Neither is replaced by a report of stale data.
#[tokio::test]
async fn should_keep_a_verified_reading_when_the_context_provider_cannot_be_read() {
    type Shown = fn() -> Result<Option<bool>, drive_proof_verifier::Error>;
    type Reads = fn() -> StateTransitionProofResult;
    let cases: [(Reads, Shown); 2] = [
        (fee_share_claim, || panic!("the proof must not be asked")),
        (whole_pot, || Ok(Some(false))),
    ];
    for (result, shown) in cases {
        let sdk = SdkBuilder::new_mock()
            .with_version(version())
            .build()
            .expect("expected a mock sdk");
        let provider = Arc::new(Contracts {
            fails: true,
            ..Default::default()
        });
        sdk.set_context_provider(Arc::clone(&provider))
            .expect("expected the provider to be set");
        assert!(provider
            .get_data_contract(&contract(true).id(), version())
            .is_err());
        let refetched = AtomicBool::new(false);
        let verifications = AtomicUsize::new(0);

        let verified =
            verify_owner_pot_claim_wait(&sdk, contract(true).id(), &refetched, shown, || async {
                verifications.fetch_add(1, Ordering::SeqCst);
                Ok(read(result()))
            })
            .await
            .expect("expected the verified reading to be kept");

        assert_eq!(verified.outcome.result(), &result());
        assert_eq!(verifications.load(Ordering::SeqCst), 1);
        assert!(!refetched.load(Ordering::SeqCst));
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

/// The claim of a holding comes back as its typed result on a contract that declares fee
/// shares: it is no longer refused before it is sent, and it is not an error after it
/// executed. Its receipt and the state of its block establish that it paid the holding. The
/// result names no amount: no proof gives one for every order of a block's transitions.
#[tokio::test]
async fn should_claim_a_fee_share_holding_and_establish_that_it_was_paid() {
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
    assert!(waited.is_execution_proved());
    let ContractFeeClaimResult::SharedOwnerPot(shared) = waited.value else {
        panic!(
            "expected the state of a shared owner pot, got {:?}",
            waited.value
        );
    };
    assert_eq!(shared.payout, SharedOwnerPotPayout::Holding);
    assert_eq!(shared.holding(), Some(holding(600_000, 12, 0)));
    assert_eq!(shared.state.balance, 9_000_000);
    assert_eq!(shared.state.owed, 0);
}

/// The state of the block a claim executed in, with a payout of the whole pot signed by the
/// claimant at that block's time: the owner claimed the whole pot and the update that adds
/// the fee shares landed later in the same block. The mocked block's time is 0.
fn shared_pot_after_an_own_whole_pot_payout(paid_out: u128) -> ContractFeeShareClaimState {
    ContractFeeShareClaimState {
        last_claim: Some(whole_pot_payout(CLAIMANT, 0)),
        paid_out,
        ..claim_state(Some(holding(600_000, 12, 0)))
    }
}

/// A claim of the whole pot, then the update that adds the fee shares, in one block: the
/// proof of that block is read with the contract that declares the shares, and nothing was
/// ever paid to a holding. The claim cannot have paid one, so it comes back as the payout of
/// the whole pot it was, not as the claim of a holding.
#[tokio::test]
async fn should_claim_a_whole_pot_when_the_fee_shares_were_added_later_in_its_block() {
    let state = shared_pot_after_an_own_whole_pot_payout(0);
    let (sdk, identity, signer) = executed_claim(
        StateTransitionProofResult::VerifiedContractFeeShareClaim(state),
        None,
    )
    .await;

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
        ContractFeeClaimResult::WholePot(ClaimedContractFees {
            contract_id: contract(true).id(),
            pot: ContractFeePot::Owner,
            last_claim: whole_pot_payout(CLAIMANT, 0),
            remaining_credits: 5_145_000,
            balances: BTreeMap::from([(id(CLAIMANT), 9_000_000)]),
        })
    );
}

/// The same block, in which a holding was paid as well: the claim was the payout of the
/// whole pot, or it paid the claimant's holding after the claimant's other transition made
/// that payout. The result asserts neither, and says so.
#[tokio::test]
async fn should_not_name_the_payout_of_a_claim_its_block_leaves_open() {
    let state = shared_pot_after_an_own_whole_pot_payout(7_200_000);
    let (sdk, identity, signer) = executed_claim(
        StateTransitionProofResult::VerifiedContractFeeShareClaim(state),
        None,
    )
    .await;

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
        ContractFeeClaimResult::SharedOwnerPot(SharedOwnerPotClaim {
            state,
            payout: SharedOwnerPotPayout::WholePotOrHolding,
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
