//! Pure claim planning for a selected portion of stored history.
//!
//! The wallet verifies no input scripts: like the live wallet, it trusts
//! finality. A restored spend counts as final when a stored InstantLock
//! verifies against the SPV quorums or the spend sits in a ChainLocked block;
//! any other spend is restored as an unconfirmed pending spend, as if first
//! seen in the mempool. Only a claim no transaction could ever carry, an input
//! naming an output its present funding body lacks, is rejected here.
//!
//! Known limitation: rust-dashcore has no automatic expiry of pending spends,
//! so a corrupt or forged local history row can hold coins until the spend is
//! confirmed, conflicted or abandoned.

use std::collections::{BTreeMap, BTreeSet};

use dashcore::{OutPoint, TxOut, Txid};

use crate::changeset::StoredTransaction;

/// The claim plan of stored history: impossible claims rejected, every other
/// claim retained. No input is authorized; finality alone decides what is final.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct HistoryAuthorization {
    /// Candidate transactions claiming a wallet-owned output their present
    /// funding body does not have.
    pub invalid_owner: BTreeSet<Txid>,
    /// Invalid owners and their descendants within the candidate subgraph.
    pub rejected: BTreeSet<Txid>,
    /// All surviving claimants, including transactions outside the candidate set.
    pub surviving_claimants: BTreeMap<OutPoint, BTreeSet<Txid>>,
}

/// Plan the claims of stored history without interpreting stored finality or
/// changing state: reject impossible claims and their candidate descendants,
/// keep every other claim. No signature or owner authorization is checked.
///
/// The caller selects candidates after resolving finality and supplies
/// wallet-owned prevouts; an `owned_inputs` annotation marks an input as the
/// wallet's too. A candidate input the wallet owns whose present funding body
/// lacks the named output is an invalid claim. Every other candidate survives
/// unchecked and is replayed as an unconfirmed pending spend: no signature is
/// verified, so a forged pending spend holds its coin exactly as long as any
/// unconfirmed spend would.
///
/// All identifiers are computed from transaction bodies, independently of stored
/// row keys.
pub(super) fn plan_history_authorization(
    records: &[StoredTransaction],
    candidates: &BTreeSet<Txid>,
    owned_prevouts: &BTreeMap<OutPoint, TxOut>,
) -> HistoryAuthorization {
    let records: Vec<_> = records
        .iter()
        .map(|record| (record.transaction.txid(), record))
        .collect();
    let funding: BTreeMap<_, _> = records
        .iter()
        .map(|(txid, record)| (*txid, &record.transaction))
        .collect();
    let mut result = HistoryAuthorization::default();
    let mut children: BTreeMap<Txid, BTreeSet<Txid>> = BTreeMap::new();

    for (txid, record) in &records {
        if !candidates.contains(txid) {
            continue;
        }
        for (index, input) in record.transaction.input.iter().enumerate() {
            let outpoint = input.previous_output;
            children.entry(outpoint.txid).or_default().insert(*txid);
            let owned = owned_prevouts.contains_key(&outpoint)
                || record
                    .owned_inputs
                    .iter()
                    .any(|detail| usize::try_from(detail.index) == Ok(index));
            if !owned {
                continue;
            }
            if let Some(parent) = funding.get(&outpoint.txid) {
                let present = usize::try_from(outpoint.vout)
                    .ok()
                    .is_some_and(|vout| vout < parent.output.len());
                if !present {
                    result.invalid_owner.insert(*txid);
                }
            }
        }
    }

    result.rejected = result.invalid_owner.clone();
    let mut pending = result.invalid_owner.clone();
    while let Some(parent) = pending.pop_first() {
        if let Some(descendants) = children.get(&parent) {
            for child in descendants {
                if result.rejected.insert(*child) {
                    pending.insert(*child);
                }
            }
        }
    }
    for (txid, record) in records {
        if !result.rejected.contains(&txid) {
            for input in &record.transaction.input {
                result
                    .surviving_claimants
                    .entry(input.previous_output)
                    .or_default()
                    .insert(txid);
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use dashcore::crypto::ecdsa::EcdsaSecretKey;
    use dashcore::hashes::hash160;
    use dashcore::script::{Builder, PushBytesBuf};
    use dashcore::sighash::SighashCache;
    use dashcore::{Address, Network, ScriptBuf, Transaction, TxIn};
    use key_wallet::managed_account::transaction_record::InputDetail;
    use key_wallet::transaction_checking::TransactionContext;

    fn coin(key: u8) -> TxOut {
        let key = EcdsaSecretKey::from_bytes(&[key; 32]).unwrap();
        TxOut {
            value: 100_000,
            script_pubkey: ScriptBuf::new_p2pkh(
                &hash160::Hash::hash(&key.public_key().to_compressed()).into(),
            ),
        }
    }

    fn spend(outpoint: OutPoint, key: u8) -> StoredTransaction {
        let prevout = coin(key);
        let secret = EcdsaSecretKey::from_bytes(&[key; 32]).unwrap();
        let mut transaction = Transaction {
            version: 1,
            lock_time: 0,
            input: vec![TxIn {
                previous_output: outpoint,
                ..Default::default()
            }],
            output: vec![prevout.clone()],
            special_transaction_payload: None,
        };
        let hash = SighashCache::new(&transaction)
            .legacy_signature_hash(0, &prevout.script_pubkey, 1)
            .unwrap();
        let mut signature = secret
            .sign(&hash.to_byte_array())
            .with_der(|der| der.to_vec());
        signature.push(1);
        transaction.input[0].script_sig = Builder::new()
            .push_slice(PushBytesBuf::try_from(signature).unwrap())
            .push_slice(secret.public_key().to_compressed())
            .into_script();
        StoredTransaction {
            txid: transaction.txid(),
            transaction,
            context: TransactionContext::Mempool,
            stored_net_amount: None,
            stored_direction: None,
            owned_inputs: vec![],
        }
    }

    fn outpoint(tag: u8) -> OutPoint {
        OutPoint {
            txid: Txid::from_byte_array([tag; 32]),
            vout: 0,
        }
    }

    fn annotate(record: &mut StoredTransaction, key: u8) {
        record.owned_inputs.push(InputDetail {
            index: 0,
            value: coin(key).value,
            address: Address::from_script(&coin(key).script_pubkey, Network::Testnet).unwrap(),
        });
    }

    fn candidates(records: &[StoredTransaction]) -> BTreeSet<Txid> {
        records.iter().map(|r| r.transaction.txid()).collect()
    }

    /// A spend whose wallet-owned input names an output its present funding
    /// body lacks: no transaction could ever carry the claim.
    fn impossible_spend(parent: &StoredTransaction, key: u8) -> StoredTransaction {
        let mut child = spend(
            OutPoint {
                txid: parent.transaction.txid(),
                vout: 5,
            },
            key,
        );
        annotate(&mut child, key);
        child
    }

    #[test]
    fn should_keep_unproven_spends_as_claimants_without_checking_signatures() {
        let signed = spend(outpoint(1), 7);
        // Signed by a key that does not own the coin: still a pending claim.
        let forged = spend(outpoint(2), 8);
        let mut external = spend(outpoint(3), 8);
        external.transaction.input[0].script_sig = ScriptBuf::new();
        let records = [signed.clone(), forged.clone(), external.clone()];
        let result = plan_history_authorization(
            &records,
            &candidates(&records),
            &BTreeMap::from([(outpoint(1), coin(7)), (outpoint(2), coin(7))]),
        );
        assert!(result.invalid_owner.is_empty());
        assert!(result.rejected.is_empty());
        for (input, record) in [
            (outpoint(1), &signed),
            (outpoint(2), &forged),
            (outpoint(3), &external),
        ] {
            assert_eq!(
                result.surviving_claimants[&input],
                BTreeSet::from([record.transaction.txid()])
            );
        }
    }

    #[test]
    fn should_reject_candidate_descendants_in_reverse_order_using_body_ids() {
        let parent = spend(outpoint(1), 7);
        let mut invalid = impossible_spend(&parent, 8);
        invalid.txid = outpoint(99).txid;
        let child = spend(
            OutPoint {
                txid: invalid.transaction.txid(),
                vout: 0,
            },
            8,
        );
        let grandchild = spend(
            OutPoint {
                txid: child.transaction.txid(),
                vout: 0,
            },
            8,
        );
        let records = [grandchild.clone(), child.clone(), invalid.clone(), parent];
        let selected = candidates(&[grandchild, child, invalid.clone()]);
        let result = plan_history_authorization(&records, &selected, &BTreeMap::new());
        assert_eq!(
            result.invalid_owner,
            BTreeSet::from([invalid.transaction.txid()])
        );
        assert_eq!(result.rejected, selected);
    }

    #[test]
    fn should_keep_every_surviving_claimant_including_non_candidates() {
        let parent = spend(outpoint(1), 7);
        let invalid = impossible_spend(&parent, 8);
        let final_record = spend(outpoint(2), 9);
        let pending = spend(outpoint(2), 7);
        let records = [
            invalid.clone(),
            final_record.clone(),
            pending.clone(),
            parent,
        ];
        let selected = BTreeSet::from([invalid.transaction.txid(), pending.transaction.txid()]);
        let result = plan_history_authorization(
            &records,
            &selected,
            &BTreeMap::from([(outpoint(2), coin(7))]),
        );
        assert_eq!(
            result.rejected,
            BTreeSet::from([invalid.transaction.txid()])
        );
        assert_eq!(
            result.surviving_claimants[&outpoint(2)],
            BTreeSet::from([final_record.transaction.txid(), pending.transaction.txid()])
        );
    }

    #[test]
    fn should_reject_missing_canonical_output_without_annotation_fallback() {
        let parent = spend(outpoint(1), 7);
        let child = impossible_spend(&parent, 7);
        let selected = BTreeSet::from([child.transaction.txid()]);
        let result = plan_history_authorization(&[child, parent], &selected, &BTreeMap::new());
        assert_eq!(result.invalid_owner, selected);
    }

    #[test]
    fn should_not_judge_an_input_the_wallet_does_not_own() {
        let parent = spend(outpoint(1), 7);
        let mut foreign = impossible_spend(&parent, 8);
        foreign.owned_inputs.clear();
        let selected = BTreeSet::from([foreign.transaction.txid()]);
        let result = plan_history_authorization(&[foreign, parent], &selected, &BTreeMap::new());
        assert!(result.rejected.is_empty());
    }

    #[test]
    fn should_stop_descendant_rejection_at_a_non_candidate() {
        let parent = spend(outpoint(1), 7);
        let invalid = impossible_spend(&parent, 8);
        let final_record = spend(
            OutPoint {
                txid: invalid.transaction.txid(),
                vout: 0,
            },
            8,
        );
        let child = spend(
            OutPoint {
                txid: final_record.transaction.txid(),
                vout: 0,
            },
            8,
        );
        let records = [child.clone(), final_record.clone(), invalid.clone(), parent];
        let selected = BTreeSet::from([invalid.transaction.txid(), child.transaction.txid()]);
        let result = plan_history_authorization(&records, &selected, &BTreeMap::new());
        assert_eq!(
            result.rejected,
            BTreeSet::from([invalid.transaction.txid()])
        );
        assert!(result
            .surviving_claimants
            .values()
            .any(|ids| ids.contains(&child.transaction.txid())));
        let mut reversed = records.to_vec();
        reversed.reverse();
        assert_eq!(
            result,
            plan_history_authorization(&reversed, &selected, &BTreeMap::new())
        );
    }
}
