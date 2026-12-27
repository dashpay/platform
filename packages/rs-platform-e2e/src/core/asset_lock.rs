use super::utxo::Utxo;
use anyhow::{ensure, Result};
use dpp::{
    dashcore::{
        ecdsa,
        script::Builder,
        sighash::SighashCache,
        transaction::{special_transaction::asset_lock::AssetLockPayload, TransactionPayload},
        Address, EcdsaSighashType, Network, PrivateKey, ScriptBuf, Transaction, TxIn, TxOut,
    },
    prelude::AssetLockProof,
};
use std::slice;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetLockKind {
    Any,
    Instant,
    Chain,
}

pub struct AssetLock {
    pub proof: AssetLockProof,
    pub one_time_key: PrivateKey,
    pub transaction: Transaction,
}

pub(super) fn signed(
    inputs: &[Utxo],
    output: Vec<TxOut>,
    payload: Option<TransactionPayload>,
    key: &PrivateKey,
    network: Network,
) -> Result<Transaction> {
    let pubkey = key.public_key();
    let script = Address::p2pkh(&pubkey, network).script_pubkey();
    let mut tx = Transaction {
        version: if payload.is_some() { 3 } else { 2 },
        lock_time: 0,
        input: inputs
            .iter()
            .map(|u| TxIn {
                previous_output: u.outpoint,
                script_sig: ScriptBuf::new(),
                sequence: u32::MAX,
                witness: Default::default(),
            })
            .collect(),
        output,
        special_transaction_payload: payload,
    };
    for (index, coin) in inputs.iter().enumerate() {
        ensure!(
            coin.script_pubkey == script,
            "Unexpected input script for {}",
            coin.outpoint
        );
        let hash = SighashCache::new(&tx).legacy_signature_hash(
            index,
            &script,
            EcdsaSighashType::All.to_u32(),
        )?;
        let signature = key.inner.sign(&hash.to_byte_array());
        tx.input[index].script_sig = Builder::new()
            .push_slice(ecdsa::Signature::sighash_all(signature.into()).serialize())
            .push_key(&pubkey)
            .into_script();
    }
    Ok(tx)
}

pub fn build_asset_lock(
    input: &Utxo,
    faucet_key: &PrivateKey,
    amount_duffs: u64,
    one_time_key: &PrivateKey,
    network: Network,
) -> Result<Transaction> {
    ensure!(
        input.value.checked_sub(amount_duffs) == Some(2_000),
        "Wrong asset lock slot value"
    );
    let burn = TxOut {
        value: amount_duffs,
        script_pubkey: ScriptBuf::new_op_return(&[]),
    };
    let payload = AssetLockPayload {
        version: AssetLockPayload::CURRENT_VERSION,
        credit_outputs: vec![TxOut {
            value: amount_duffs,
            script_pubkey: Address::p2pkh(&one_time_key.public_key(), network).script_pubkey(),
        }],
    };
    signed(
        slice::from_ref(input),
        vec![burn],
        Some(TransactionPayload::AssetLockPayloadType(payload)),
        faucet_key,
        network,
    )
}
