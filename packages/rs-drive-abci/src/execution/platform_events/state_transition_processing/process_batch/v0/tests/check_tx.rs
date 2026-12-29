use super::*;
use crate::execution::check_tx::CheckTxLevel::{FirstTimeCheck, Recheck};
use crate::execution::check_tx::{CheckTxInput, CheckTxLevel, CheckTxResult};
use crate::test::helpers::contract_groups::join_group;
use crate::test::helpers::fast_forward_to_block::fast_forward_to_block;
use dpp::consensus::codes::ErrorWithCode;
use dpp::contract_group::ContractGroupMember;
use dpp::serialization::PlatformDeserializableUntrusted;
use dpp::validation::ValidationResult;
use std::cell::RefCell;

thread_local! {
    pub(crate) static OMIT_POOL_READ_COST: Cell<bool> = const { Cell::new(false) };
    pub(crate) static ITEM_HEIGHTS: RefCell<Vec<u64>> = const { RefCell::new(vec![]) };
}

pub(crate) fn check(
    platform: &TempPlatform<MockCoreRPCLike>,
    raw: &[u8],
    witness: &[u8],
    level: CheckTxLevel,
    v: &PlatformVersion,
) -> Result<ValidationResult<CheckTxResult, ConsensusError>, Error> {
    let state = state_at(platform, v.protocol_version);
    let reference = PlatformRef {
        drive: &platform.drive,
        state: &state,
        config: &platform.config,
        core_rpc: &platform.core_rpc,
    };
    let pair = RawStateTransition {
        transaction: raw.to_vec(),
        witness: Some(witness.to_vec()),
    };
    platform.check_tx(CheckTxInput::Pair(&pair), level, &reference, v)
}

#[tokio::test]
async fn should_meter_contract_group_reads_equally_on_first_check_and_recheck() {
    let group = Identifier::new([61; 32]);
    let balance = 100_000_000_000;
    let f = Fixture::with_key(balance, None, None, Some(group));
    let v = version();
    join_group(
        &f.platform,
        f.contract,
        &[(group, ContractGroupMember::Token(0))],
        &v,
    );
    let raw = f.batch([1, 2], 2).await;
    let admit = |level| check(&f.platform, &raw, &[], level, &v).unwrap();
    let first = admit(FirstTimeCheck).into_data().unwrap();
    let again = admit(Recheck).into_data().unwrap();
    let estimate = first.fee_result.unwrap();
    assert_eq!(again.fee_result.as_ref(), Some(&estimate));
    assert_eq!(again.gas_wanted, first.gas_wanted);

    let short = estimate.checked_total_fee().unwrap() - 1;
    f.platform
        .drive
        .remove_from_identity_balance(
            f.owner.to_buffer(),
            balance - short,
            &BlockInfo::default(),
            true,
            None,
            &v,
        )
        .unwrap();
    let required = |level| {
        let result = admit(level);
        let [ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(error))] =
            result.errors.as_slice()
        else {
            panic!("{result:?}")
        };
        error.required_balance
    };
    assert_eq!(required(FirstTimeCheck), required(Recheck));
}

#[tokio::test]
async fn should_estimate_repeated_writes_individually_and_leave_conflicts_to_the_block() {
    let f = Fixture::new();
    let v = version();
    for amounts in [[1, 2], [50_001, 50_000]] {
        let raw = f.batch(amounts, 2).await;
        for level in [FirstTimeCheck, Recheck] {
            let result = check(&f.platform, &raw, &[], level, &v).unwrap();
            assert!(result.is_valid(), "{level:?}: {result:?}");
            assert!(result.into_data().unwrap().gas_wanted > 0);
        }
        let tx = f.platform.drive.grove.start_transaction();
        let results = f.run(&[raw], &tx, true.into(), &v).unwrap();
        if amounts == [1, 2] {
            assert!(matches!(
                results.as_slice(),
                [Outcome::SuccessfulExecution { .. }]
            ));
            assert_eq!(f.received(&tx), 3);
        } else {
            assert!(matches!(
                results.as_slice(),
                [Outcome::PaidConsensusError {
                    item_index: Some(1),
                    ..
                }]
            ));
            assert_eq!(f.received(&tx), 0);
        }
    }
}

#[tokio::test]
async fn should_price_priority_per_transaction_byte_in_both_forms() {
    let f = Fixture::new();
    let v = version();
    let mut st = f.pair(f.transfer(1, 2).await, f.transfer(2, 3).await).await;
    let StateTransition::Batch(BatchTransition::V1(batch)) = &mut st else {
        panic!()
    };
    batch.user_fee_increase = 37;
    let legacy = signed_with(st.clone(), &f.signer, &f.key)
        .await
        .serialize_to_bytes()
        .unwrap();
    let pair = RawStateTransition::split(&sign(st, &f.signer, &f.key).await, None, &v).unwrap();
    for (tx, witness) in [
        (&legacy, &[][..]),
        (&pair.transaction, pair.witness.as_deref().unwrap()),
    ] {
        for level in [FirstTimeCheck, Recheck] {
            let result = check(&f.platform, tx, witness, level, &v).unwrap();
            assert!(result.is_valid(), "{result:?}");
            assert_eq!(result.data.unwrap().priority, 37_000_000 / tx.len() as u32);
        }
    }
}

#[tokio::test]
async fn should_refuse_an_expired_or_spent_key_on_recheck() {
    for expired in [false, true] {
        let f = Fixture::limited(
            100_000_000_000,
            Some(1_000_000_000),
            expired.then_some(2_000_000_000_000),
        );
        let v = version();
        let st = f.pair(f.transfer(1, 2).await, f.transfer(2, 3).await).await;
        let legacy = st.serialize_to_bytes().unwrap();
        let pair = RawStateTransition::split(&sign(st, &f.signer, &f.key).await, None, &v).unwrap();
        let forms = [
            (&legacy, &[][..]),
            (&pair.transaction, pair.witness.as_deref().unwrap()),
        ];
        for (tx, witness) in forms {
            let result = check(&f.platform, tx, witness, FirstTimeCheck, &v).unwrap();
            assert!(result.is_valid(), "{result:?}");
        }
        if expired {
            fast_forward_to_block(&f.platform, 2_000_000_000_000, 2, 0, 0, false);
        } else {
            f.platform
                .drive
                .deduct_from_identity_key_budget(
                    f.owner.to_buffer(),
                    f.key.id(),
                    1_000_000_000,
                    None,
                    &v,
                )
                .unwrap();
        }
        for (tx, witness) in forms {
            for level in [FirstTimeCheck, Recheck] {
                let result = check(&f.platform, tx, witness, level, &v).unwrap();
                assert!(
                    matches!(
                        (expired, result.errors.as_slice()),
                        (
                            true,
                            [ConsensusError::SignatureError(
                                SignatureError::PublicKeyExpiredError(_)
                            )]
                        ) | (
                            false,
                            [ConsensusError::SignatureError(
                                SignatureError::PublicKeyBudgetExhaustedError(_)
                            )]
                        )
                    ),
                    "{level:?} {result:?}"
                );
            }
        }
    }
}

#[tokio::test]
async fn should_judge_an_items_key_level_and_bounds_with_that_item() {
    let f = Fixture::new();
    let v = version();
    let st = f.pair(f.transfer(1, 2).await, f.transfer(2, 3).await).await;
    let legacy = st.serialize_to_bytes().unwrap();
    let pair = RawStateTransition::split(&sign(st, &f.signer, &f.key).await, None, &v).unwrap();
    let split = |level| {
        check(
            &f.platform,
            &pair.transaction,
            pair.witness.as_deref().unwrap(),
            level,
            &v,
        )
        .unwrap()
    };
    assert!(split(FirstTimeCheck).is_valid());
    f.platform
        .drive
        .disable_identity_keys(
            f.owner.to_buffer(),
            vec![f.key.id()],
            1,
            &BlockInfo::default(),
            true,
            None,
            &v,
        )
        .unwrap();
    for level in [FirstTimeCheck, Recheck] {
        let result = split(level);
        assert!(
            matches!(
                result.errors.as_slice(),
                [ConsensusError::SignatureError(
                    SignatureError::PublicKeyIsDisabledError(_)
                )]
            ),
            "{result:?}"
        );
    }
    assert!(check(&f.platform, &legacy, &[], Recheck, &v)
        .unwrap()
        .is_valid());
}

#[tokio::test]
async fn should_refuse_multi_item_batches_unpaid_before_any_writes_at_the_one_item_cap() {
    let f = Fixture::new();
    let v = PlatformVersion::latest();
    let st = f.pair(f.transfer(1, 2).await, f.transfer(2, 3).await).await;
    let legacy = st.serialize_to_bytes().unwrap();
    let split = RawStateTransition::split(&sign(st, &f.signer, &f.key).await, None, v).unwrap();
    let witnesses = [split.witness.unwrap()];
    let snapshot = |tx: &Transaction| {
        (
            f.root(tx),
            f.balance(tx),
            f.nonce(f.contract, tx),
            f.received(tx),
        )
    };
    let before = snapshot(&f.platform.drive.grove.start_transaction());
    for (raw, sidecars) in [
        (&legacy, &[][..]),
        (&split.transaction, witnesses.as_slice()),
    ] {
        for level in [FirstTimeCheck, Recheck] {
            ITEM_HEIGHTS.take();
            REWINDS.set(0);
            let witness = sidecars.first().map(Vec::as_slice).unwrap_or_default();
            let result = check(&f.platform, raw, witness, level, v).unwrap();
            assert!(
                matches!(result.errors.as_slice(), [error] if error.code() == 10412),
                "{level:?}: {result:?}"
            );
            let data = result.data.unwrap();
            assert_eq!(data.item_index, None);
            assert_eq!(data.fee_result, None);
            assert_eq!(data.gas_wanted, 0);
            assert!(ITEM_HEIGHTS.take().is_empty());
            assert_eq!(REWINDS.get(), 0);
            assert_eq!(
                snapshot(&f.platform.drive.grove.start_transaction()),
                before
            );
        }
        for phase in [
            BatchPhase::PrepareProposal(sidecars),
            BatchPhase::ProcessProposal(sidecars),
            BatchPhase::ProcessProposalWithoutWitnesses,
        ] {
            let tx = f.platform.drive.grove.start_transaction();
            let results = f.run(std::slice::from_ref(raw), &tx, phase, v).unwrap();
            assert!(
                matches!(results.as_slice(),
                [Outcome::UnpaidConsensusError(error)] if error.code() == 10412),
                "{results:?}"
            );
            assert_eq!(snapshot(&tx), before);
            assert_eq!(REWINDS.get(), 0);
        }
    }
}

#[tokio::test]
async fn should_admit_multi_item_batches_only_with_both_cap_and_executor() {
    let f = Fixture::new();
    let mut capped = version();
    capped.system_limits.max_transitions_in_documents_batch = 1;
    let mut unset = version();
    unset
        .drive_abci
        .methods
        .state_transition_processing
        .process_batch = None;
    let raw = f.batch([1, 2], 2).await;
    let st = StateTransition::deserialize_from_bytes_untrusted(&raw).unwrap();
    let pair =
        RawStateTransition::split(&sign(st, &f.signer, &f.key).await, None, &version()).unwrap();
    for level in [FirstTimeCheck, Recheck] {
        for (tx, witness) in [
            (&raw, &[][..]),
            (&pair.transaction, pair.witness.as_deref().unwrap()),
        ] {
            let result = check(&f.platform, tx, witness, level, &version()).unwrap();
            assert!(result.is_valid(), "{level:?}: {result:?}");
        }
    }
    for v in [PlatformVersion::get(15).unwrap(), &capped, &unset] {
        for level in [FirstTimeCheck, Recheck] {
            ITEM_HEIGHTS.take();
            let split = check(
                &f.platform,
                &pair.transaction,
                pair.witness.as_deref().unwrap(),
                level,
                v,
            )
            .unwrap();
            assert!(!split.is_valid());
            assert_eq!(split.data.unwrap().item_index, None);
            if v.system_limits.max_transitions_in_documents_batch > 1 {
                let legacy = check(&f.platform, &raw, &[], level, v).unwrap();
                for errors in [legacy.errors, split.errors] {
                    assert!(
                        matches!(
                            errors.as_slice(),
                            [ConsensusError::BasicError(
                                BasicError::UnsupportedFeatureError(_)
                            )]
                        ),
                        "{errors:?}"
                    );
                }
            }
            assert!(ITEM_HEIGHTS.take().is_empty());
            // PV15 rechecks only previously admitted transactions. Its basic
            // count guard runs at first admission, after nonce validation.
            if v.system_limits.max_transitions_in_documents_batch == 1
                && (v.protocol_version != 15 || matches!(level, FirstTimeCheck))
            {
                let oversized = check(&f.platform, &raw, &[], level, v).unwrap();
                assert!(
                    matches!(
                        oversized.errors.as_slice(),
                        [ConsensusError::BasicError(
                            BasicError::MaxDocumentsTransitionsExceededError(_)
                        )]
                    ),
                    "{level:?} {oversized:?}"
                );
            }
        }
    }
    f.platform
        .drive
        .merge_identity_contract_nonce(
            f.owner.to_buffer(),
            f.contract.to_buffer(),
            2,
            &BlockInfo::default(),
            true,
            None,
            &mut vec![],
            &version(),
        )
        .unwrap();
    for level in [FirstTimeCheck, Recheck] {
        let old = check(
            &f.platform,
            &raw,
            &[],
            level,
            PlatformVersion::get(15).unwrap(),
        )
        .unwrap();
        assert!(
            matches!(
                old.errors.as_slice(),
                [ConsensusError::StateError(
                    StateError::InvalidIdentityNonceError(_)
                )]
            ),
            "{old:?}"
        );
        let new = check(&f.platform, &raw, &[], level, &capped).unwrap();
        assert!(
            matches!(
                new.errors.as_slice(),
                [ConsensusError::BasicError(
                    BasicError::MaxDocumentsTransitionsExceededError(_)
                )]
            ),
            "{new:?}"
        );
    }
}

/// Protocol version 15 selects generation 0 of both dispatchers, which knows neither the
/// envelope nor a batch of several items: its decoder refuses the first, its count check the
/// second.
#[tokio::test]
async fn should_answer_envelopes_and_multi_item_batches_at_protocol_version_15_as_shipped() {
    let f = Fixture::new();
    let v = PlatformVersion::get(15).unwrap();
    assert_eq!(v.drive_abci.methods.engine.check_tx, 0);
    let processing = &v.drive_abci.methods.state_transition_processing;
    assert_eq!(processing.process_raw_state_transitions, 0);

    let envelope = |st| async {
        RawStateTransition::split(&sign(st, &f.signer, &f.key).await, None, &version()).unwrap()
    };
    let single = envelope(f.transfer(1, 2).await).await;
    let several = envelope(f.pair(f.transfer(1, 2).await, f.transfer(2, 3).await).await).await;
    for pair in [&single, &several] {
        let witness = pair.witness.as_deref().unwrap();
        for level in [FirstTimeCheck, Recheck] {
            let result = check(&f.platform, &pair.transaction, witness, level, v).unwrap();
            assert!(
                matches!(
                    result.errors.as_slice(),
                    [ConsensusError::BasicError(
                        BasicError::SerializedObjectParsingError(_)
                    )]
                ),
                "{level:?} {result:?}"
            );
            let data = result.data.unwrap();
            // The bytes never became a transition, so nothing is known of it.
            assert_eq!(data.state_transition_name, None);
            assert!(data.unique_identifiers.is_empty());
            assert_eq!(data.item_index, None);
        }
        let witnesses = [witness.to_vec()];
        for phase in [
            BatchPhase::PrepareProposal(&witnesses),
            BatchPhase::ProcessProposal(&witnesses),
            BatchPhase::ProcessProposalWithoutWitnesses,
        ] {
            let tx = f.platform.drive.grove.start_transaction();
            let before = f.root(&tx);
            let txs = std::slice::from_ref(&pair.transaction);
            let results = f.run(txs, &tx, phase, v).unwrap();
            assert!(
                matches!(
                    results.as_slice(),
                    [Outcome::UnpaidConsensusError(ConsensusError::BasicError(
                        BasicError::SerializedObjectParsingError(_)
                    ))]
                ),
                "{results:?}"
            );
            assert_eq!(f.root(&tx), before);
        }
    }

    let batch = f.batch([1, 2], 2).await;
    let result = check(&f.platform, &batch, &[], FirstTimeCheck, v).unwrap();
    assert!(
        matches!(
            result.errors.as_slice(),
            [ConsensusError::BasicError(
                BasicError::MaxDocumentsTransitionsExceededError(error)
            )] if error.max_transitions() == 1
        ),
        "{result:?}"
    );
    let data = result.data.unwrap();
    assert_eq!(data.unique_identifiers.len(), 2);
    assert_eq!(data.item_index, None);
    assert_eq!(data.fee_result, None);

    // Neither a proposer nor a validator stops at a refused batch. Generation 1 with batches
    // enabled stops a validator there.
    let txs = [batch.clone(), batch];
    for proposer in [true, false] {
        let tx = f.platform.drive.grove.start_transaction();
        let before = f.root(&tx);
        let results = f.run(&txs, &tx, proposer.into(), v).unwrap();
        assert_eq!(results.len(), 2);
        for result in &results {
            assert!(
                matches!(
                    result,
                    Outcome::UnpaidConsensusError(ConsensusError::BasicError(
                        BasicError::MaxDocumentsTransitionsExceededError(error)
                    )) if error.max_transitions() == 1
                ),
                "{results:?}"
            );
        }
        assert_eq!(f.root(&tx), before);
        assert_eq!(REWINDS.get(), 0);
    }
}

#[tokio::test]
async fn should_skip_the_ordinary_decoder_only_for_eligible_split_batches() {
    let f = Fixture::new();
    let v = version();
    let st = f.pair(f.transfer(1, 2).await, f.transfer(2, 3).await).await;
    let legacy = st.serialize_to_bytes().unwrap();
    let pair = RawStateTransition::split(&sign(st, &f.signer, &f.key).await, None, &v).unwrap();
    for level in [FirstTimeCheck, Recheck] {
        let mut broken = v.clone();
        // Any ordinary decode, even one whose result is discarded, fails here.
        broken
            .drive_abci
            .methods
            .state_transition_processing
            .decode_raw_state_transitions = 99;
        assert!(matches!(
            check(&f.platform, &legacy, &[], level, &broken),
            Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
                received: 99,
                ..
            }))
        ));
        for (tx, witness, version) in [
            (&legacy, &[][..], &v),
            (&pair.transaction, pair.witness.as_deref().unwrap(), &broken),
        ] {
            ITEM_HEIGHTS.take();
            let result = check(&f.platform, tx, witness, level, version).unwrap();
            assert!(result.is_valid(), "{level:?} {result:?}");
            assert_eq!(ITEM_HEIGHTS.take().len(), 2);
        }
    }
}

#[tokio::test]
async fn should_refuse_a_multi_item_batch_without_the_batch_balance_floor() {
    let f = Fixture::new();
    let raw = f.batch([1, 2], 2).await;
    let mut v = version();
    for floor in [0, 1, 3] {
        v.drive_abci
            .validation_and_processing
            .state_transitions
            .batch_state_transition
            .identity_minimum_balance_pre_check = floor;
        for level in [FirstTimeCheck, Recheck] {
            assert!(
                matches!(check(&f.platform, &raw, &[], level, &v), Err(Error::Execution(ExecutionError::UnknownVersionMismatch { received, .. })) if received == floor)
            );
        }
    }
}
