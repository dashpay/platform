//! Wallet-level accounting of a Core transaction record: the ownership
//! predicate ([`is_owned`]), the direction rule ([`wallet_direction`]),
//! the net formula ([`wallet_accounting`]) and the fee rule ([`wallet_fee`]). The live projection
//! (`fold_same_txid_records`), the per-wallet rows handed to hosts
//! ([`record_accounting`]), the host-history backfill
//! ([`history_accounting`]) and the SQLite repair
//! (`platform-wallet-storage`'s `core_history`) all call them, so a row
//! cannot change accounting when storage repairs it; they differ only on
//! an `i64` overflow (live saturates, repair errors).
//!
//! The Swift SDK persists [`WalletAccounting`] keyed by `(txid, wallet id)`
//! through the FFI accounting callbacks and displays it; it never derives it
//! itself.
//!
//! Upstream `key-wallet` classifies each matched account on its own, and
//! its account-local views disagree for an asset lock: the funding
//! account reads a lock with no change as `Outgoing` (the OP_RETURN burn
//! is not an owned output), while the keys account holding the credit
//! keys reads it as `Internal`. From the wallet's side an asset lock
//! moves Core duffs into its own Platform credits, so only the fee
//! leaves the wallet.

use std::collections::{BTreeMap, BTreeSet};

use dashcore::blockdata::script::Instruction;
use dashcore::hashes::hash160;
use dashcore::{Address, OutPoint, PubkeyHash, ScriptBuf, Transaction, TxIn, Txid};
use key_wallet::account::AccountType;
use key_wallet::managed_account::managed_account_ref::ManagedAccountRef;
use key_wallet::managed_account::managed_core_funds_account::ManagedCoreFundsAccount;
use key_wallet::managed_account::transaction_record::{
    OutputRole, TransactionDirection, TransactionRecord,
};
use key_wallet::transaction_checking::transaction_router::{TransactionRouter, TransactionType};
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;

/// One transaction's Core accounting from one wallet's point of view: the
/// value a host persists keyed by `(txid, wallet id)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalletAccounting {
    pub txid: Txid,
    /// `Σ owned outputs − Σ owned inputs` in duffs, saturated to `i64`.
    pub net_amount: i64,
    pub direction: TransactionDirection,
    /// The transaction fee, when the wallet funded every input; otherwise
    /// the wallet cannot know it.
    pub fee: Option<u64>,
}

/// Classify a transaction from the wallet's point of view.
///
/// - `spends_ours`: at least one input spends a wallet-owned output.
/// - `has_ours`: at least one output is wallet-owned (`Received`/`Change`).
/// - `has_external`: at least one output is neither wallet-owned nor an
///   OP_RETURN burn, so value leaves the wallet.
///
/// An asset lock is `Internal` whenever nothing leaves the wallet, even
/// with no change output: its OP_RETURN value becomes the wallet's own
/// Platform credits. The case table lives in `platform-wallet-storage`
/// (`should_classify_repaired_direction_like_the_live_projection`).
pub fn wallet_direction(
    transaction_type: TransactionType,
    spends_ours: bool,
    has_ours: bool,
    has_external: bool,
) -> TransactionDirection {
    if transaction_type == TransactionType::CoinJoin {
        TransactionDirection::CoinJoin
    } else if !spends_ours {
        TransactionDirection::Incoming
    } else if !has_external && (has_ours || transaction_type == TransactionType::AssetLock) {
        TransactionDirection::Internal
    } else {
        TransactionDirection::Outgoing
    }
}

/// A funding account's outgoing/internal direction requires owned inputs.
/// Restore can retain that direction and held outputs without those inputs;
/// keys-account markers carry no Core funding evidence either way.
pub(crate) fn has_missing_accounting_inputs(record: &TransactionRecord) -> bool {
    matches!(
        record.account_type,
        AccountType::Standard { .. }
            | AccountType::CoinJoin { .. }
            | AccountType::DashpayReceivingFunds { .. }
    ) && record.input_details.is_empty()
        && matches!(
            record.direction,
            TransactionDirection::Outgoing | TransactionDirection::Internal
        )
}

fn has_accounting_evidence(record: &TransactionRecord) -> bool {
    !(record.input_details.is_empty() && record.output_details.is_empty())
        && !has_missing_accounting_inputs(record)
}

/// Recompute a record's wallet-level `net_amount` and `direction` from
/// its input and output details, saturating a net that does not fit `i64`.
///
/// A record with no details carries no accounting evidence (a keys-account
/// marker that met no funding slice), so it is left as upstream emitted
/// it. A restored funding record without its owned inputs is also left
/// alone: its held outputs prove coin ownership, not complete accounting.
pub(crate) fn apply_wallet_accounting(record: &mut TransactionRecord) {
    if !has_accounting_evidence(record) {
        return;
    }
    let (net, direction) = wallet_accounting(record);
    record.net_amount = saturating_net(net);
    record.direction = direction;
    // key-wallet leaves every record's fee unset; hosts store this one.
    record.fee = wallet_fee(record);
}

/// The fee `record`'s transaction paid, when the wallet funded every one of
/// its inputs; `None` otherwise, because the wallet cannot know the value of
/// an input it did not fund (a receipt, a CoinJoin mix, a payment another
/// wallet co-funded).
///
/// Run it on the wallet-level record the live projection folds from every
/// account's slice: one account's slice names only that account's inputs, so
/// a payment funded from two accounts of the wallet has a fee only once
/// folded.
pub fn wallet_fee(record: &TransactionRecord) -> Option<u64> {
    fee_of_wallet_funded(&record.transaction, &funded_inputs(record))
}

/// The value of each input of `record`'s transaction the wallet funded, one
/// per input index: a repeated detail cannot stand in for an input the
/// wallet did not fund, and a detail naming no input of the transaction is
/// dropped. Every path that reads a record's inputs goes through it, so the
/// net amount and the fee agree on what the wallet paid.
fn funded_inputs(record: &TransactionRecord) -> Vec<u64> {
    let inputs = record.transaction.input.len();
    let funded: BTreeMap<u32, u64> = record
        .input_details
        .iter()
        .filter(|detail| (detail.index as usize) < inputs)
        .map(|detail| (detail.index, detail.value))
        .collect();
    funded.into_values().collect()
}

/// What `transaction`'s inputs bring in and its outputs (OP_RETURN burns
/// included) do not pay out, given `funded`, the value of each input the
/// wallet funded. `None` unless `funded` covers every input, or when the
/// values do not add up (more paid out than brought in, or an overflow).
fn fee_of_wallet_funded(transaction: &Transaction, funded: &[u64]) -> Option<u64> {
    if funded.is_empty() || funded.len() != transaction.input.len() {
        return None;
    }
    let brought_in = funded
        .iter()
        .try_fold(0u64, |sum, value| sum.checked_add(*value))?;
    let paid_out = transaction
        .output
        .iter()
        .try_fold(0u64, |sum, output| sum.checked_add(output.value))?;
    brought_in.checked_sub(paid_out)
}

/// The wallet-level accounting `record` carries, or `None` when it carries
/// none.
///
/// A record with no input or output details is no evidence of what the
/// transaction did to the wallet: a keys-account marker, or a record the
/// load path rebuilt from persisted bytes alone (an asset lock's funding
/// transaction, a spender of its input) and re-emits when a chain lock
/// promotes it. Such a record's `net_amount` is a placeholder, so the host
/// keeps whatever accounting it already stored. Restored outgoing/internal
/// funding records may name held outputs while still lacking their inputs;
/// those outputs do not turn the incomplete funding record into a receipt.
pub fn record_accounting(record: &TransactionRecord) -> Option<WalletAccounting> {
    if !has_accounting_evidence(record) {
        return None;
    }
    let accounting = record_parts(record);
    Some(WalletAccounting {
        txid: record.txid,
        net_amount: saturating_net(accounting.net),
        direction: accounting.direction,
        fee: accounting.fee,
    })
}

/// Whether `record`'s transaction spends a coin of `wallet` that the record does not name.
///
/// The wallet signed for the input, but did not hold the coin any more when it saw the transaction:
/// a host leaves a spent coin out of a load, and the wallet then sees the spender as a new one. The
/// record counts less than the wallet paid, so a spend with change reads as a receipt of the
/// change. An own input is told from a foreign one as in [`history_accounting`].
pub(crate) fn lacks_an_owned_input(wallet: &ManagedWalletInfo, record: &TransactionRecord) -> bool {
    let named: BTreeSet<u32> = record
        .input_details
        .iter()
        .map(|detail| detail.index)
        .collect();
    (0u32..)
        .zip(&record.transaction.input)
        .filter(|(index, _)| !named.contains(index))
        .any(|(_, input)| {
            is_signed_by_owner(input, |script| {
                wallet_funds(wallet)
                    .any(|funds| ManagedAccountRef::Funds(funds).contains_script_pub_key(script))
            })
        })
}

/// The txids whose transactions [`history_accounting`] needs, beyond
/// `unaccounted` itself, to resolve the inputs of `unaccounted`: every
/// prevout that is neither one of those transactions' outputs nor one of the
/// wallet's restored UTXOs. Some of them are foreign and will not be found;
/// that is expected.
pub fn funding_txids(wallet: &ManagedWalletInfo, unaccounted: &[Transaction]) -> BTreeSet<Txid> {
    let own: BTreeSet<Txid> = unaccounted.iter().map(Transaction::txid).collect();
    let utxos: BTreeSet<OutPoint> = wallet_funds(wallet)
        .flat_map(|funds| funds.utxos.keys().copied())
        .collect();
    unaccounted
        .iter()
        .flat_map(|transaction| &transaction.input)
        .map(|input| input.previous_output)
        .filter(|prevout| {
            !prevout.is_null() && !own.contains(&prevout.txid) && !utxos.contains(prevout)
        })
        .map(|prevout| prevout.txid)
        .collect()
}

/// Accounting for each of `unaccounted`, a host's stored transactions that
/// have no [`WalletAccounting`] yet, from the wallet's own view of which
/// scripts it owns. The live projection's rule, recomputed for rows a host
/// stored before it kept per-wallet accounting:
/// - an output is owned when its script belongs to one of the wallet's funds
///   accounts other than a contact's watch-only chain
///   ([`AccountType::is_contact_owned`](key_wallet::account::AccountType::is_contact_owned));
///   an address-less, provably unspendable output is `Unspendable`, as
///   key-wallet classifies it;
/// - an input is owned when its prevout is an owned output of `unaccounted`,
///   of `funding` (the stored transactions [`funding_txids`] named), or one
///   of the wallet's restored UTXOs;
/// - type, net, direction and fee follow [`record_accounting`].
///
/// A transaction that touches no owned script yields no row, like a
/// detail-less record.
///
/// An input whose prevout none of the above resolves is either someone
/// else's coin (every input of a genuine receipt) or the wallet's own coin
/// whose funding transaction the host could not supply. The two are told
/// apart by the input's redeem: when its scriptSig ends with a public key
/// whose P2PKH script the wallet owns, the wallet signed it. Such a
/// transaction gets no row and is listed in
/// [`HistoryAccounting::unresolved`] instead: reading the input as foreign
/// would turn a payment with change into an `Incoming` receipt of the
/// change. An input redeemed any other way reads as foreign; the wallet's
/// funds accounts hold only P2PKH scripts, so its own coins are always
/// redeemed with a public key.
///
/// A transaction left without a row is not yet accounted, and the host
/// shows it as such until a later backfill (or the live projection) writes
/// it. Any subset of a host's unaccounted transactions is therefore safe to
/// pass.
pub fn history_accounting(
    wallet: &ManagedWalletInfo,
    unaccounted: &[Transaction],
    funding: &[Transaction],
) -> HistoryAccounting {
    let mut owned_scripts: BTreeSet<ScriptBuf> = BTreeSet::new();
    let mut prevouts: BTreeMap<OutPoint, u64> = BTreeMap::new();
    for funds in wallet_funds(wallet) {
        owned_scripts.extend(ManagedAccountRef::Funds(funds).all_script_pubkeys());
        for (outpoint, utxo) in &funds.utxos {
            prevouts.insert(*outpoint, utxo.txout.value);
        }
    }
    for transaction in unaccounted.iter().chain(funding) {
        let txid = transaction.txid();
        for (vout, output) in transaction.output.iter().enumerate() {
            if owned_scripts.contains(&output.script_pubkey) {
                prevouts.insert(
                    OutPoint {
                        txid,
                        vout: vout as u32,
                    },
                    output.value,
                );
            }
        }
    }

    let mut accounted = HistoryAccounting::default();
    for transaction in unaccounted {
        let mut spent: Vec<u64> = Vec::new();
        let mut owned_but_unresolved = false;
        for input in &transaction.input {
            match prevouts.get(&input.previous_output) {
                Some(value) => spent.push(*value),
                None => {
                    owned_but_unresolved |=
                        is_signed_by_owner(input, |script| owned_scripts.contains(script));
                }
            }
        }
        if owned_but_unresolved {
            accounted.unresolved.push(transaction.txid());
            continue;
        }
        let owned: Vec<(usize, u64)> = transaction
            .output
            .iter()
            .enumerate()
            .filter(|(_, output)| owned_scripts.contains(&output.script_pubkey))
            .map(|(index, output)| (index, output.value))
            .collect();
        if spent.is_empty() && owned.is_empty() {
            continue;
        }
        let unspendable: BTreeSet<usize> = transaction
            .output
            .iter()
            .enumerate()
            .filter(|(_, output)| {
                Address::from_script(&output.script_pubkey, wallet.network).is_err()
                    && output.script_pubkey.is_provably_unspendable()
            })
            .map(|(index, _)| index)
            .collect();
        let accounting = accounting(
            transaction,
            TransactionRouter::classify_transaction(transaction),
            &spent,
            &owned,
            &unspendable,
        );
        accounted.rows.push(WalletAccounting {
            txid: transaction.txid(),
            net_amount: saturating_net(accounting.net),
            direction: accounting.direction,
            fee: accounting.fee,
        });
    }
    accounted
}

/// A wallet's stored Core transactions that have no [`WalletAccounting`]
/// yet, as a persister hands them to the history backfill.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnaccountedHistory {
    /// The stored transactions whose body decoded.
    pub transactions: Vec<Transaction>,
    /// Stored transactions left out because their body did not decode: a
    /// stub that has not received its body yet, or corrupt bytes. While any
    /// remain the backfill is not recorded as complete, so a body that
    /// arrives later is still accounted for at a later load.
    pub undecodable: usize,
}

/// What [`history_accounting`] made of a host's unaccounted transactions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HistoryAccounting {
    /// One row per transaction it could account for.
    pub rows: Vec<WalletAccounting>,
    /// Transactions left without a row because an input spends a coin the
    /// wallet signed for but could not resolve. A later backfill retries
    /// them.
    pub unresolved: Vec<Txid>,
}

impl HistoryAccounting {
    /// Whether every transaction that touches the wallet got its row, so the
    /// backfill may be recorded as complete.
    pub fn is_complete(&self) -> bool {
        self.unresolved.is_empty()
    }
}

/// Whether the wallet signed `input`, so the coin it spends was the wallet's even when nothing
/// names that coin any more. `owns` tells whether a script belongs to the wallet's funds accounts.
fn is_signed_by_owner(input: &TxIn, owns: impl Fn(&ScriptBuf) -> bool) -> bool {
    !input.previous_output.is_null()
        && p2pkh_redeemed_script(input).is_some_and(|script| owns(&script))
}

/// The P2PKH script `input` redeems, when its scriptSig ends with a public
/// key push (`<sig> <pubkey>`, how a P2PKH output is spent). `None` for any
/// other redeem.
fn p2pkh_redeemed_script(input: &TxIn) -> Option<ScriptBuf> {
    let Instruction::PushBytes(pubkey) = input.script_sig.instructions().last()?.ok()? else {
        return None;
    };
    let pubkey = pubkey.as_bytes();
    matches!(pubkey.len(), 33 | 65)
        .then(|| ScriptBuf::new_p2pkh(&PubkeyHash::from_raw_hash(hash160::Hash::hash(pubkey))))
}

/// The wallet's funds accounts, without contacts' watch-only chains.
fn wallet_funds(wallet: &ManagedWalletInfo) -> impl Iterator<Item = &ManagedCoreFundsAccount> + '_ {
    wallet
        .accounts
        .all_accounts()
        .into_iter()
        .filter_map(|account| match account {
            ManagedAccountRef::Funds(funds)
                if !account
                    .managed_account_type()
                    .to_account_type()
                    .is_contact_owned() =>
            {
                Some(funds)
            }
            _ => None,
        })
}

/// Unreachable for real amounts (the whole supply fits i64 many times over);
/// saturate rather than panic on a corrupt record.
fn saturating_net(net: i128) -> i64 {
    i64::try_from(net).unwrap_or(if net < 0 { i64::MIN } else { i64::MAX })
}

/// Wallet-level net amount and direction of `record`, from its details.
pub fn wallet_accounting(record: &TransactionRecord) -> (i128, TransactionDirection) {
    let accounting = record_parts(record);
    (accounting.net, accounting.direction)
}

/// What [`accounting`] computes, before an `i64` policy is applied to `net`.
struct Accounting {
    net: i128,
    direction: TransactionDirection,
    fee: Option<u64>,
}

/// [`accounting`] over a record's details.
fn record_parts(record: &TransactionRecord) -> Accounting {
    let spent = funded_inputs(record);
    let owned: Vec<(usize, u64)> = record
        .output_details
        .iter()
        .filter(|d| is_owned(d.role))
        .map(|d| (d.index as usize, d.value))
        .collect();
    let unspendable: BTreeSet<usize> = record
        .output_details
        .iter()
        .filter(|d| d.role == OutputRole::Unspendable)
        .map(|d| d.index as usize)
        .collect();
    accounting(
        &record.transaction,
        record.transaction_type,
        &spent,
        &owned,
        &unspendable,
    )
}

/// The net formula, direction rule and fee over a transaction's owned
/// inputs (`spent` values) and owned outputs (`(index, value)`);
/// `unspendable` outputs leave nothing the wallet could lose, like an
/// OP_RETURN. The fee is known only when every input is an owned one.
fn accounting(
    transaction: &Transaction,
    transaction_type: TransactionType,
    spent: &[u64],
    owned: &[(usize, u64)],
    unspendable: &BTreeSet<usize>,
) -> Accounting {
    let received: i128 = owned.iter().map(|(_, value)| i128::from(*value)).sum();
    let paid: i128 = spent.iter().map(|value| i128::from(*value)).sum();
    // Indexed once so the per-output check below stays linear.
    let accounted: BTreeSet<usize> = owned
        .iter()
        .map(|(index, _)| *index)
        .chain(unspendable.iter().copied())
        .collect();
    let has_external = transaction
        .output
        .iter()
        .enumerate()
        .any(|(index, output)| !output.script_pubkey.is_op_return() && !accounted.contains(&index));
    let direction = wallet_direction(
        transaction_type,
        !spent.is_empty(),
        !owned.is_empty(),
        has_external,
    );
    let fee = fee_of_wallet_funded(transaction, spent);
    Accounting {
        net: received - paid,
        direction,
        fee,
    }
}

/// Whether an output with this role belongs to the wallet.
pub fn is_owned(role: OutputRole) -> bool {
    matches!(role, OutputRole::Received | OutputRole::Change)
}

#[cfg(test)]
mod wallet_fee_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::changeset::changeset::fold_same_txid_records;
    use crate::test_support::core_fixtures::{
        block, foreign_address, outside, owned_pubkey, pay, records_of, signed_by, spend_of,
        wallet_with_receive_address,
    };
    use dashcore::transaction::special_transaction::asset_lock::AssetLockPayload;
    use dashcore::transaction::special_transaction::TransactionPayload;
    use dashcore::{Network, TxOut};
    use key_wallet::account::{Account, AccountType, StandardAccountType};
    use key_wallet::bip32::ChildIndex;
    use key_wallet::managed_account::transaction_record::InputDetail;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Wallet;

    const FUNDING: u64 = 100_000;
    const PAID: u64 = 30_000;
    const CHANGE: u64 = 69_000;
    const FEE: u64 = FUNDING - PAID - CHANGE;
    /// A CoinJoin denomination (0.001 DASH + fee).
    const DENOMINATION: u64 = 100_001;

    /// A payment from outside into the wallet, then `spend` of that coin,
    /// both seen by the live projection. Returns the wallet as it stands
    /// afterwards, the live rows, and the two transactions.
    async fn live(
        spend: impl FnOnce(OutPoint, &Address) -> Transaction,
    ) -> (
        ManagedWalletInfo,
        Vec<WalletAccounting>,
        Transaction,
        Transaction,
    ) {
        let (mut wallet, mut info, receive) = wallet_with_receive_address();
        let xpub = wallet.accounts.standard_bip44_accounts[&ChildIndex::ZERO].account_xpub;
        let change = info
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .next_change_address(Some(&xpub))
            .unwrap();
        let funding = spend_of(&[outside(7)], vec![pay(FUNDING, &receive)]);
        let spend = spend(OutPoint::new(funding.txid(), 0), &change);
        let mut rows = Vec::new();
        for (tx, height) in [(&funding, 100), (&spend, 101)] {
            let mut records = records_of(&mut info, &mut wallet, tx, block(height)).await;
            fold_same_txid_records(&mut records);
            rows.extend(records.iter().filter_map(record_accounting));
        }
        (info, rows, funding, spend)
    }

    fn payment_with_change(coin: OutPoint, change: &Address) -> Transaction {
        spend_of(
            &[coin],
            vec![pay(PAID, &foreign_address(9)), pay(CHANGE, change)],
        )
    }

    /// The backfill must write exactly what the live projection emitted for
    /// the same transactions: amount, direction AND fee.
    async fn assert_backfill_matches_live(
        spend: impl FnOnce(OutPoint, &Address) -> Transaction,
    ) -> Vec<WalletAccounting> {
        let (info, live, funding, spend) = live(spend).await;
        assert_eq!(live.len(), 2, "the live projection accounts for both");
        let backfilled = history_accounting(&info, &[funding, spend], &[]).rows;
        assert_eq!(backfilled, live);
        backfilled
    }

    #[tokio::test]
    async fn should_backfill_a_payment_with_change_exactly_like_the_live_projection() {
        let rows = assert_backfill_matches_live(payment_with_change).await;

        assert_eq!(rows[0].net_amount, FUNDING as i64);
        assert_eq!(rows[0].fee, None, "a foreign input hides the fee");
        assert_eq!(rows[1].net_amount, CHANGE as i64 - FUNDING as i64);
        assert_eq!(rows[1].direction, TransactionDirection::Outgoing);
        assert_eq!(rows[1].fee, Some(FEE), "the wallet funded every input");
    }

    /// An asset lock with no change: the OP_RETURN burn becomes the wallet's
    /// own Platform credits, so it is `Internal`, and the Core net is the
    /// whole coin.
    #[tokio::test]
    async fn should_backfill_a_no_change_asset_lock_exactly_like_the_live_projection() {
        let credit = FUNDING - FEE;
        let rows = assert_backfill_matches_live(|coin, _| {
            let mut lock = spend_of(
                &[coin],
                vec![TxOut {
                    value: credit,
                    script_pubkey: ScriptBuf::new_op_return(&[]),
                }],
            );
            lock.version = 3;
            lock.special_transaction_payload =
                Some(TransactionPayload::AssetLockPayloadType(AssetLockPayload {
                    version: 1,
                    credit_outputs: vec![pay(credit, &foreign_address(5))],
                }));
            lock
        })
        .await;

        assert_eq!(rows[1].net_amount, -(FUNDING as i64));
        assert_eq!(rows[1].direction, TransactionDirection::Internal);
        assert_eq!(rows[1].fee, Some(FEE));
    }

    /// An address-less, provably unspendable output that is not an OP_RETURN
    /// takes nothing out of the wallet either: a self-transfer stays
    /// `Internal`, as key-wallet's `Unspendable` role makes it live.
    #[tokio::test]
    async fn should_backfill_an_unspendable_output_exactly_like_the_live_projection() {
        let rows = assert_backfill_matches_live(|coin, change| {
            spend_of(
                &[coin],
                vec![
                    pay(CHANGE, change),
                    TxOut {
                        value: 0,
                        // OP_VERIF: an illegal opcode, so provably unspendable.
                        script_pubkey: ScriptBuf::from_bytes(vec![0x65]),
                    },
                ],
            )
        })
        .await;

        assert_eq!(rows[1].direction, TransactionDirection::Internal);
    }

    #[tokio::test]
    async fn should_backfill_a_coinjoin_exactly_like_the_live_projection() {
        let rows = assert_backfill_matches_live(|coin, change| {
            spend_of(
                &[coin, outside(1), outside(2)],
                vec![
                    pay(DENOMINATION, change),
                    pay(DENOMINATION, &foreign_address(3)),
                    pay(DENOMINATION, &foreign_address(4)),
                ],
            )
        })
        .await;

        assert_eq!(rows[1].direction, TransactionDirection::CoinJoin);
        assert_eq!(rows[1].fee, None, "other participants funded inputs");
    }

    /// A spend's coin resolves from a funding transaction passed in
    /// `funding`; only `unaccounted` transactions get a row.
    #[tokio::test]
    async fn should_resolve_inputs_from_funding_transactions_and_answer_only_unaccounted() {
        let (info, live, funding, spend) = live(payment_with_change).await;

        let backfilled = history_accounting(&info, std::slice::from_ref(&spend), &[funding]).rows;

        assert_eq!(backfilled, vec![live[1]]);
    }

    /// A spend whose funding transaction the host no longer has still
    /// resolves while its coin is a restored UTXO.
    #[tokio::test]
    async fn should_resolve_an_input_from_a_restored_utxo_alone() {
        let (mut wallet, mut info, receive) = wallet_with_receive_address();
        let funding = spend_of(&[outside(7)], vec![pay(FUNDING, &receive)]);
        records_of(&mut info, &mut wallet, &funding, block(100)).await;
        let spend = spend_of(
            &[OutPoint::new(funding.txid(), 0)],
            vec![pay(FUNDING - FEE, &foreign_address(9))],
        );

        let rows = history_accounting(&info, std::slice::from_ref(&spend), &[]).rows;

        assert_eq!(
            rows,
            vec![WalletAccounting {
                txid: spend.txid(),
                net_amount: -(FUNDING as i64),
                direction: TransactionDirection::Outgoing,
                fee: Some(FEE),
            }]
        );
    }

    /// The manager fetches only prevouts nothing else resolves: not the
    /// unaccounted transactions' own outputs, not restored UTXOs, not a
    /// coinbase's null prevout.
    #[tokio::test]
    async fn should_name_only_the_funding_transactions_nothing_else_resolves() {
        let (mut wallet, mut info, receive) = wallet_with_receive_address();
        let utxo_funding = spend_of(&[outside(7)], vec![pay(FUNDING, &receive)]);
        records_of(&mut info, &mut wallet, &utxo_funding, block(100)).await;
        let chained = spend_of(&[outside(8)], vec![pay(FUNDING, &foreign_address(1))]);
        let spend = spend_of(
            &[
                OutPoint::new(utxo_funding.txid(), 0),
                OutPoint::new(chained.txid(), 0),
                outside(6),
                OutPoint::null(),
            ],
            vec![pay(1, &foreign_address(2))],
        );

        let needed = funding_txids(&info, &[chained.clone(), spend]);

        assert_eq!(
            needed,
            BTreeSet::from([outside(6).txid, outside(8).txid]),
            "`chained` is itself unaccounted and the UTXO is restored"
        );
    }

    #[tokio::test]
    async fn should_yield_no_row_for_a_transaction_touching_no_owned_script() {
        let (info, _, _, _) = live(payment_with_change).await;
        let unrelated = spend_of(&[outside(3)], vec![pay(5_000, &foreign_address(4))]);

        assert_eq!(
            history_accounting(&info, &[unrelated], &[]),
            HistoryAccounting::default()
        );
    }

    /// An output on a contact's watch-only chain is the contact's money,
    /// not the wallet's: paying it is outgoing, the same rule the live
    /// projection applies by dropping the contact account's slice.
    #[tokio::test]
    async fn should_not_count_a_contacts_watch_only_output_as_owned() {
        let (_, mut info, receive) = wallet_with_receive_address();
        let contact_wallet =
            Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::Default).unwrap();
        let contact_xpub =
            contact_wallet.accounts.standard_bip44_accounts[&ChildIndex::ZERO].account_xpub;
        let account = Account::new(
            None,
            AccountType::DashpayExternalAccount {
                index: ChildIndex::ZERO,
                user_identity_id: [1; 32],
                friend_identity_id: [2; 32],
            },
            contact_xpub,
            Network::Testnet,
        )
        .unwrap();
        let contact_account =
            ManagedCoreFundsAccount::from_account(&account).expect("managed contact account");
        let contact_address = ManagedAccountRef::Funds(&contact_account)
            .all_addresses()
            .into_iter()
            .next()
            .expect("the contact chain derives addresses");
        info.accounts
            .insert_funds_bearing_account(contact_account)
            .unwrap();
        let funding = spend_of(&[outside(7)], vec![pay(FUNDING, &receive)]);
        let to_contact = spend_of(
            &[OutPoint::new(funding.txid(), 0)],
            vec![pay(FUNDING - FEE, &contact_address)],
        );

        let rows = history_accounting(&info, std::slice::from_ref(&to_contact), &[funding]).rows;

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].net_amount, -(FUNDING as i64));
        assert_eq!(rows[0].direction, TransactionDirection::Outgoing);
    }

    /// A spend signed by the wallet's own key whose coin the host no longer
    /// holds (funding transaction gone, no longer a UTXO) cannot be accounted:
    /// reading the input as foreign would turn a payment with change into
    /// an `Incoming` receipt of the change. It gets no row and is reported
    /// unresolved, and accounts normally once the funding body is passed.
    #[test]
    fn should_withhold_the_row_of_a_spend_whose_owned_input_cannot_be_resolved() {
        let (wallet, mut info, receive) = wallet_with_receive_address();
        let xpub = wallet.accounts.standard_bip44_accounts[&ChildIndex::ZERO].account_xpub;
        let change = info
            .accounts
            .standard_bip44_accounts
            .get_mut(&ChildIndex::ZERO)
            .unwrap()
            .next_change_address(Some(&xpub))
            .unwrap();
        let funding = spend_of(&[outside(7)], vec![pay(FUNDING, &receive)]);
        let spend = signed_by(
            payment_with_change(OutPoint::new(funding.txid(), 0), &change),
            0,
            &owned_pubkey(&info, &receive),
        );

        let missing = history_accounting(&info, std::slice::from_ref(&spend), &[]);
        assert_eq!(
            missing,
            HistoryAccounting {
                rows: Vec::new(),
                unresolved: vec![spend.txid()],
            }
        );
        assert!(!missing.is_complete());

        let filled = history_accounting(&info, std::slice::from_ref(&spend), &[funding]);
        assert_eq!(
            filled.rows,
            vec![WalletAccounting {
                txid: spend.txid(),
                net_amount: CHANGE as i64 - FUNDING as i64,
                direction: TransactionDirection::Outgoing,
                fee: Some(FEE),
            }]
        );
        assert!(filled.is_complete());
    }

    /// A genuine receipt's inputs are someone else's and never resolve; that
    /// must not hold back its row.
    #[test]
    fn should_still_account_a_receipt_whose_foreign_inputs_cannot_be_resolved() {
        let (_, info, receive) = wallet_with_receive_address();
        let mut foreign_key = vec![0x02];
        foreign_key.extend([7u8; 32]);
        let receipt = signed_by(
            spend_of(&[outside(7)], vec![pay(FUNDING, &receive)]),
            0,
            &foreign_key,
        );

        let accounted = history_accounting(&info, std::slice::from_ref(&receipt), &[]);

        assert_eq!(
            accounted,
            HistoryAccounting {
                rows: vec![WalletAccounting {
                    txid: receipt.txid(),
                    net_amount: FUNDING as i64,
                    direction: TransactionDirection::Incoming,
                    fee: None,
                }],
                unresolved: Vec::new(),
            }
        );
    }

    /// A record lacks an input when the wallet signed for one it does not name, whether it names
    /// others or not. An input of someone else is no gap.
    #[test]
    fn should_tell_an_own_input_a_record_does_not_name_from_a_foreign_one() {
        let (_, info, receive) = wallet_with_receive_address();
        let own_key = owned_pubkey(&info, &receive);
        let foreign_key = [&[0x02][..], &[7u8; 32]].concat();
        let spend = spend_of(&[outside(1), outside(2)], vec![pay(CHANGE, &receive)]);
        let record = |keys: [&[u8]; 2], named: &[u32]| {
            let transaction = signed_by(signed_by(spend.clone(), 0, keys[0]), 1, keys[1]);
            let inputs = named.iter().map(|&index| InputDetail {
                index,
                value: FUNDING,
                address: receive.clone(),
            });
            TransactionRecord::new(
                transaction,
                AccountType::Standard {
                    index: ChildIndex::ZERO,
                    standard_account_type: StandardAccountType::BIP44Account,
                },
                block(10),
                TransactionType::Standard,
                TransactionDirection::Incoming,
                inputs.collect(),
                Vec::new(),
                0,
            )
        };
        let own: &[u8] = &own_key;
        for (keys, named, lacks) in [
            ([own, own], &[][..], true),
            ([own, own], &[0][..], true),
            ([own, own], &[0, 1][..], false),
            ([own, &foreign_key], &[0][..], false),
            ([&foreign_key, own], &[][..], true),
            ([&foreign_key, &foreign_key], &[][..], false),
        ] {
            assert_eq!(
                lacks_an_owned_input(&info, &record(keys, named)),
                lacks,
                "own inputs {:?}, named {named:?}",
                keys.map(|key| key == own)
            );
        }
    }

    #[test]
    fn should_keep_stored_accounting_when_restored_change_is_folded() {
        use key_wallet::managed_account::transaction_record::OutputDetail;

        let tx = spend_of(&[outside(1)], vec![pay(5_000, &foreign_address(2))]);
        let restored = TransactionRecord::new(
            tx,
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            block(10),
            TransactionType::AssetLock,
            TransactionDirection::Internal,
            Vec::new(),
            vec![OutputDetail {
                index: 0,
                role: OutputRole::Change,
                address: Some(foreign_address(2)),
                value: 5_000,
            }],
            0,
        );
        let mut receiving_slice = restored.clone();
        receiving_slice.account_type = AccountType::Standard {
            index: ChildIndex::new_const(1),
            standard_account_type: StandardAccountType::BIP44Account,
        };
        receiving_slice.direction = TransactionDirection::Incoming;
        receiving_slice.net_amount = 5_000;
        receiving_slice.output_details[0].role = OutputRole::Received;
        let mut restored_without_change = restored.clone();
        restored_without_change.output_details.clear();
        for mut records in [
            vec![restored.clone()],
            vec![restored.clone(), receiving_slice.clone()],
            vec![receiving_slice.clone(), restored.clone()],
            vec![receiving_slice.clone(), restored_without_change],
        ] {
            fold_same_txid_records(&mut records);
            assert_eq!(records.len(), 1);
            assert_eq!(
                record_accounting(&records[0]),
                None,
                "a funding record missing its inputs cannot turn held change into income"
            );
            assert_eq!(records[0].output_details.len(), 1);
            assert!(is_owned(records[0].output_details[0].role));
        }

        // A keys-only asset-lock marker says nothing about who funded it.
        // It must not suppress a genuine receipt from another wallet.
        let mut keys_marker = restored;
        keys_marker.account_type = AccountType::IdentityRegistration;
        keys_marker.output_details.clear();
        for mut records in [
            vec![keys_marker.clone(), receiving_slice.clone()],
            vec![receiving_slice, keys_marker],
        ] {
            fold_same_txid_records(&mut records);
            let accounting = record_accounting(&records[0]).expect("receipt accounting");
            assert_eq!(accounting.direction, TransactionDirection::Incoming);
            assert_eq!(accounting.net_amount, 5_000);
        }
    }

    /// A record rebuilt at load from bytes alone (an asset lock's funding
    /// transaction) is re-emitted on chain-lock promotion with a placeholder
    /// net of 0: it must reach the host as "no accounting", not as 0.
    #[test]
    fn should_report_no_accounting_for_a_record_without_details() {
        let tx = spend_of(&[outside(1)], vec![pay(5_000, &foreign_address(2))]);
        let record = TransactionRecord::new(
            tx,
            AccountType::Standard {
                index: ChildIndex::ZERO,
                standard_account_type: StandardAccountType::BIP44Account,
            },
            block(10),
            TransactionType::AssetLock,
            TransactionDirection::Internal,
            Vec::new(),
            Vec::new(),
            0,
        );

        assert_eq!(record_accounting(&record), None);
    }
}
