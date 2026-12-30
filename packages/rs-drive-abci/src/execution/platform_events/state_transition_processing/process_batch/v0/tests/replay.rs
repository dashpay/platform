use super::*;
use dpp::identity::signer::Signer;
use dpp::state_transition::split_form::{slot_message, split_signed_part};

struct BatchCase {
    owner: Identifier,
    contract: Identifier,
    token: Identifier,
    success: bool,
    last_nonce: u64,
    received: u64,
    raw: RawStateTransition,
}

#[tokio::test]
async fn should_replay_interleaved_paid_refusals_and_successes_in_one_block() {
    let v = PlatformVersion::latest();
    let mut f = Fixture::new();
    let mut rounds: [Vec<BatchCase>; 12] = Default::default();
    // Each owner reuses the refused second nonce in its next batch. The second
    // transfer of a refusal only exceeds the available supply after the first.
    for seed in 723..729 {
        let (owner, signer, key) = setup_identity(&mut f.platform, seed, 100_000_000_000);
        let (contract, token) = create_token_contract_with_owner_identity(
            &mut f.platform,
            owner.id(),
            None::<fn(&mut TokenConfiguration)>,
            None,
            None,
            None,
            v,
        );
        f.owner = owner.id();
        f.signer = signer;
        f.key = key;
        f.contract = contract.id();
        f.token = token;
        let mut nonce = 1;
        let mut received = 0;
        for (step, round) in rounds.iter_mut().enumerate() {
            let success = step % 6 == 5;
            let second = if success { 2 } else { 100_000 - received };
            let mut batch = f
                .pair(
                    f.transfer(1, nonce).await,
                    f.transfer(second, nonce + 1).await,
                )
                .await;
            let message = slot_message(&split_signed_part(&batch, v).unwrap(), 0).unwrap();
            batch.set_signature(f.signer.sign(&f.key, &message).await.unwrap());
            let raw = RawStateTransition::split(&batch, None, v).unwrap();
            nonce += if success { 2 } else { 1 };
            if success {
                received += 3;
            }
            round.push(BatchCase {
                owner: f.owner,
                contract: f.contract,
                token,
                success,
                last_nonce: nonce - 1,
                received,
                raw,
            });
        }
    }
    let mut txs = vec![];
    let mut witnesses = vec![];
    let mut expected = vec![];
    // Observe every intermediate debit and write on a single transaction.
    // Whole-block runs below must produce the same results and final root.
    let control = f.platform.drive.grove.start_transaction();
    let drive = &f.platform.drive;
    let balance = |owner: Identifier, tx: &Transaction| {
        drive
            .fetch_identity_balance(owner.to_buffer(), Some(tx), v)
            .unwrap()
            .unwrap()
    };
    let mut balances = BTreeMap::new();
    for case in rounds.into_iter().flatten() {
        let BatchCase {
            owner,
            contract,
            token,
            success,
            last_nonce,
            received,
            raw,
        } = case;
        let before = balance(owner, &control);
        let witness = raw.witness.unwrap();
        let results = f
            .run(
                std::slice::from_ref(&raw.transaction),
                &control,
                BatchPhase::ProcessProposal(std::slice::from_ref(&witness)),
                v,
            )
            .unwrap();
        let fees = match results.as_slice() {
            [Outcome::PaidConsensusError {
                item_index: Some(1),
                actual_fees,
                ..
            }] if !success => actual_fees,
            [Outcome::SuccessfulExecution { fee_result, .. }] if success => fee_result,
            _ => panic!("unexpected batch result {results:?}"),
        };
        let after = balance(owner, &control);
        assert!(before > after);
        assert_eq!(before - after, fees.checked_total_fee().unwrap());
        balances.insert(owner, after);
        assert_eq!(
            drive
                .fetch_identity_contract_nonce(
                    owner.to_buffer(),
                    contract.to_buffer(),
                    true,
                    Some(&control),
                    v
                )
                .unwrap(),
            Some(last_nonce)
        );
        for (id, amount) in [(owner, 100_000 - received), (f.recipient, received)] {
            assert_eq!(
                drive
                    .fetch_identity_token_balance(
                        token.to_buffer(),
                        id.to_buffer(),
                        Some(&control),
                        v
                    )
                    .unwrap()
                    .unwrap_or_default(),
                amount
            );
        }
        txs.push(raw.transaction);
        witnesses.push(witness);
        expected.extend(results);
    }

    let root = |tx: &Transaction| {
        drive
            .grove
            .root_hash(Some(tx), &v.drive.grove_version)
            .unwrap()
            .unwrap()
    };
    let expected_root = root(&control);
    drop(control);
    for phase in [
        BatchPhase::PrepareProposal(&witnesses),
        BatchPhase::ProcessProposal(&witnesses),
        BatchPhase::ProcessProposalWithoutWitnesses,
        BatchPhase::FinalizeBlock(&witnesses),
        BatchPhase::FinalizeBlock(&[]),
    ] {
        let tx = drive.grove.start_transaction();
        let actual = f.run(&txs, &tx, phase, v).unwrap();
        assert_eq!(actual.len(), expected.len());
        for (index, (result, wanted)) in actual.iter().zip(&expected).enumerate() {
            assert_eq!(result, wanted, "batch {index}");
        }
        assert_eq!(REWINDS.get(), 60);
        for (&owner, &credits) in &balances {
            assert_eq!(balance(owner, &tx), credits);
        }
        assert_eq!(root(&tx), expected_root);
    }
}
