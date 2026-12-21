//! C-ABI wrapper over [`platform_wallet::changeset::history_accounting`]:
//! per-wallet accounting rows for stored transactions a host holds without
//! one (rows it stored before it kept per-wallet accounting).
//!
//! Stateless: it reads the wallet's current view of which scripts and coins
//! it owns, computes, and returns. It calls no host callback and writes
//! nothing. The host inserts a returned row only where it still has none for
//! `(wallet, txid)`: a live row from `on_persist_transaction_accounting_fn`
//! may have landed while this computed, and it is newer.

use std::ptr;
use std::slice;

use dashcore::consensus::deserialize;
use dashcore::Transaction;
use platform_wallet::changeset::history_accounting;

use crate::core_wallet_types::{vec_to_ptr, TransactionAccountingFFI};
use crate::error::{PlatformWalletFFIResult, PlatformWalletFFIResultCode};
use crate::handle::{Handle, PLATFORM_WALLET_STORAGE};
use crate::{check_ptr, unwrap_option_or_return};

/// One stored transaction body the host hands to
/// [`platform_wallet_compute_history_accounting`]. Host-owned; read only
/// during the call.
#[repr(C)]
pub struct CoreTransactionBytesFFI {
    /// Consensus-encoded transaction body.
    pub tx_bytes: *const u8,
    pub tx_bytes_len: usize,
}

/// What [`platform_wallet_compute_history_accounting`] made of a wallet's
/// unaccounted transactions. Released with
/// [`platform_wallet_history_accounting_free`].
#[repr(C)]
pub struct HistoryAccountingFFI {
    /// One row per transaction that could be accounted.
    pub rows: *mut TransactionAccountingFFI,
    pub rows_count: usize,
    /// Every unaccounted transaction that touches the wallet got its row and
    /// every supplied body decoded: the host may record its backfill as done.
    /// `false` leaves it open for the next load. A transaction spending a
    /// coin the wallet signed for but whose funding body was not supplied
    /// gets no row, never a guessed one.
    pub complete: bool,
}

/// Account a wallet's stored transactions that have no row yet.
///
/// `unaccounted` are the wallet's stored transactions without its row;
/// `funding` its other stored transactions, which resolve the coins the
/// unaccounted ones spend (any subset is safe; an unrelated one changes
/// nothing). A body that does not decode gets no row and makes the result
/// incomplete.
///
/// # Safety
/// - `unaccounted` / `funding` must point to `*_count` readable entries (or
///   be null with a zero count), each pointing to `tx_bytes_len` readable
///   bytes.
/// - `out_result` must point to writable memory for one pointer. It is
///   nulled on entry and, on success, receives an owned pointer that must be
///   released with [`platform_wallet_history_accounting_free`].
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_compute_history_accounting(
    wallet_handle: Handle,
    unaccounted: *const CoreTransactionBytesFFI,
    unaccounted_count: usize,
    funding: *const CoreTransactionBytesFFI,
    funding_count: usize,
    out_result: *mut *mut HistoryAccountingFFI,
) -> PlatformWalletFFIResult {
    check_ptr!(out_result);
    *out_result = ptr::null_mut();
    if (unaccounted.is_null() && unaccounted_count > 0) || (funding.is_null() && funding_count > 0)
    {
        return PlatformWalletFFIResult::err(
            PlatformWalletFFIResultCode::ErrorNullPointer,
            "a transaction array is null with a non-zero count",
        );
    }
    let (unaccounted, unaccounted_decoded) = decode_all(unaccounted, unaccounted_count);
    let (funding, funding_decoded) = decode_all(funding, funding_count);

    // Out of the handle table first: the wait for the wallet manager and the
    // scan must not hold the table's lock.
    let wallet = PLATFORM_WALLET_STORAGE.with_item(wallet_handle, Clone::clone);
    let wallet = unwrap_option_or_return!(wallet);
    let accounted = {
        let wm = wallet.wallet_manager().blocking_read();
        wm.get_wallet_info(&wallet.wallet_id())
            .map(|info| history_accounting(&info.core_wallet, &unaccounted, &funding))
    };
    let accounted = unwrap_option_or_return!(accounted);

    let complete = accounted.is_complete() && unaccounted_decoded && funding_decoded;
    let rows: Vec<TransactionAccountingFFI> = accounted
        .rows
        .iter()
        .map(TransactionAccountingFFI::from)
        .collect();
    *out_result = Box::into_raw(Box::new(HistoryAccountingFFI {
        rows_count: rows.len(),
        rows: vec_to_ptr(rows),
        complete,
    }));
    PlatformWalletFFIResult::ok()
}

/// The transactions `count` entries at `entries` decode to, and whether every
/// one of them did.
///
/// # Safety
/// As [`platform_wallet_compute_history_accounting`]'s arrays.
unsafe fn decode_all(
    entries: *const CoreTransactionBytesFFI,
    count: usize,
) -> (Vec<Transaction>, bool) {
    if count == 0 {
        return (Vec::new(), true);
    }
    let mut all_decoded = true;
    let transactions = slice::from_raw_parts(entries, count)
        .iter()
        .filter_map(|entry| {
            let decoded = (!entry.tx_bytes.is_null() && entry.tx_bytes_len > 0)
                .then(|| slice::from_raw_parts(entry.tx_bytes, entry.tx_bytes_len))
                .and_then(|bytes| deserialize::<Transaction>(bytes).ok());
            all_decoded &= decoded.is_some();
            decoded
        })
        .collect();
    (transactions, all_decoded)
}

/// Release a result of [`platform_wallet_compute_history_accounting`]. Safe
/// to call with null.
///
/// # Safety
/// `result` must be null or a pointer returned by
/// [`platform_wallet_compute_history_accounting`] that has not been freed yet.
#[no_mangle]
pub unsafe extern "C" fn platform_wallet_history_accounting_free(
    result: *mut HistoryAccountingFFI,
) {
    if result.is_null() {
        return;
    }
    let result = Box::from_raw(result);
    if !result.rows.is_null() {
        drop(Vec::from_raw_parts(
            result.rows,
            result.rows_count,
            result.rows_count,
        ));
    }
}

#[cfg(test)]
mod tests {
    //! The accounting rule is tested in `platform_wallet`. These pin the C
    //! layout, the wallet lookup, decoding and ownership.
    use super::*;
    use crate::runtime::runtime;
    use dashcore::consensus::serialize;
    use dashcore::{Address, Network, OutPoint};
    use key_wallet::bip32::ChildIndex;
    use key_wallet::managed_account::address_pool::PublicKeyType;
    use key_wallet::managed_account::managed_account_ref::ManagedAccountRef;
    use platform_wallet::first_receive_address_for_mnemonic;
    use platform_wallet::test_support::core_fixtures::{foreign_address, outside, pay, spend_of};
    use platform_wallet::test_support::{
        test_platform_wallet_manager, NoopTestPersister, TEST_PLATFORM_WALLET_MNEMONIC,
    };
    use platform_wallet::PlatformWalletManager;
    use std::ptr::NonNull;
    use std::sync::Arc;

    const FUNDING: u64 = 100_000;
    const FEE: u64 = 1_000;

    /// A registered test wallet's handle (the manager must outlive it) and
    /// its first receive address.
    fn wallet() -> (
        Arc<PlatformWalletManager<NoopTestPersister>>,
        Handle,
        Address,
    ) {
        let (manager, wallet) = runtime().block_on(async {
            let (manager, wallet_id) = test_platform_wallet_manager().await;
            let wallet = manager.get_wallet(&wallet_id).await.unwrap();
            (manager, wallet)
        });
        let receive =
            first_receive_address_for_mnemonic(TEST_PLATFORM_WALLET_MNEMONIC, "", Network::Testnet)
                .unwrap();
        (manager, PLATFORM_WALLET_STORAGE.insert(wallet), receive)
    }

    /// The compressed public key behind one of the wallet's own addresses.
    fn owned_pubkey(handle: Handle, address: &Address) -> Vec<u8> {
        PLATFORM_WALLET_STORAGE
            .with_item(handle, |wallet| {
                let wm = wallet.wallet_manager().blocking_read();
                let info = wm.get_wallet_info(&wallet.wallet_id())?;
                let account = &info.core_wallet.accounts.standard_bip44_accounts[&ChildIndex::ZERO];
                match ManagedAccountRef::Funds(account)
                    .get_address_info(address)?
                    .public_key?
                {
                    PublicKeyType::ECDSA(bytes) => Some(bytes),
                    _ => None,
                }
            })
            .flatten()
            .expect("the wallet derived its receive address from an ECDSA key")
    }

    /// `tx` with input 0 redeemed the P2PKH way by `pubkey`.
    fn signed_by(mut tx: Transaction, pubkey: &[u8]) -> Transaction {
        tx.input[0].script_sig = dashcore::script::Builder::new()
            .push_slice([0x30u8; 71])
            .push_slice(<&dashcore::script::PushBytes>::try_from(pubkey).unwrap())
            .into_script();
        tx
    }

    fn entries(bodies: &[Vec<u8>]) -> Vec<CoreTransactionBytesFFI> {
        bodies
            .iter()
            .map(|body| CoreTransactionBytesFFI {
                tx_bytes: body.as_ptr(),
                tx_bytes_len: body.len(),
            })
            .collect()
    }

    /// `(rows, complete)` of a successful call, the result freed.
    fn compute(
        handle: Handle,
        unaccounted: &[Vec<u8>],
        funding: &[Vec<u8>],
    ) -> (Vec<TransactionAccountingFFI>, bool) {
        let (unaccounted, funding) = (entries(unaccounted), entries(funding));
        unsafe {
            let mut out: *mut HistoryAccountingFFI = ptr::null_mut();
            let result = platform_wallet_compute_history_accounting(
                handle,
                unaccounted.as_ptr(),
                unaccounted.len(),
                funding.as_ptr(),
                funding.len(),
                &mut out,
            );
            assert_eq!(result.code, PlatformWalletFFIResultCode::Success);
            assert!(!out.is_null());
            let rows = if (*out).rows.is_null() {
                Vec::new()
            } else {
                slice::from_raw_parts((*out).rows, (*out).rows_count).to_vec()
            };
            let complete = (*out).complete;
            platform_wallet_history_accounting_free(out);
            (rows, complete)
        }
    }

    /// A receipt and a spend of it, as the host stored them.
    fn receipt_and_spend(receive: &Address) -> (Transaction, Transaction) {
        let receipt = spend_of(&[outside(7)], vec![pay(FUNDING, receive)]);
        let spend = spend_of(
            &[OutPoint::new(receipt.txid(), 0)],
            vec![pay(FUNDING - FEE, &foreign_address(9))],
        );
        (receipt, spend)
    }

    #[test]
    fn should_compute_rows_for_unaccounted_history_from_the_wallets_view() {
        let (_manager, handle, receive) = wallet();
        let (receipt, spend) = receipt_and_spend(&receive);

        let (rows, complete) = compute(handle, &[serialize(&spend)], &[serialize(&receipt)]);

        assert!(complete);
        assert_eq!(
            rows,
            vec![TransactionAccountingFFI {
                txid: spend.txid().to_byte_array(),
                net_amount: -(FUNDING as i64),
                direction: crate::core_wallet_types::PLATFORM_WALLET_TRANSACTION_DIRECTION_OUTGOING,
                fee: FEE,
                has_fee: true,
            }],
            "only the unaccounted spend gets a row, its coin resolved from `funding`"
        );
        PLATFORM_WALLET_STORAGE.remove(handle);
    }

    #[test]
    fn should_withhold_an_unresolvable_wallet_spend_and_report_incomplete() {
        let (_manager, handle, receive) = wallet();
        let (_, spend) = receipt_and_spend(&receive);
        let spend = signed_by(spend, &owned_pubkey(handle, &receive));

        let (rows, complete) = compute(handle, &[serialize(&spend)], &[]);

        assert!(rows.is_empty(), "no row rather than a guessed receipt");
        assert!(!complete);
        PLATFORM_WALLET_STORAGE.remove(handle);
    }

    #[test]
    fn should_report_incomplete_when_a_supplied_body_does_not_decode() {
        let (_manager, handle, receive) = wallet();
        let (receipt, _) = receipt_and_spend(&receive);
        let garbage = vec![0xFFu8; 3];

        let (rows, complete) = compute(handle, &[serialize(&receipt), garbage.clone()], &[]);
        assert_eq!(rows.len(), 1, "the decodable receipt still gets its row");
        assert_eq!(rows[0].net_amount, FUNDING as i64);
        assert!(!complete, "an undecodable unaccounted body keeps it open");

        let (rows, complete) = compute(handle, &[serialize(&receipt)], &[garbage, Vec::new()]);
        assert_eq!(rows.len(), 1);
        assert!(!complete, "an undecodable funding body keeps it open");
        PLATFORM_WALLET_STORAGE.remove(handle);
    }

    #[test]
    fn should_refuse_bad_arguments_and_unknown_wallets_leaving_no_result() {
        let (manager, handle, receive) = wallet();
        let (receipt, _) = receipt_and_spend(&receive);
        let body = serialize(&receipt);
        let call = |handle: Handle,
                    unaccounted: *const CoreTransactionBytesFFI,
                    count: usize|
         -> PlatformWalletFFIResultCode {
            unsafe {
                let mut out: *mut HistoryAccountingFFI = NonNull::dangling().as_ptr();
                let result = platform_wallet_compute_history_accounting(
                    handle,
                    unaccounted,
                    count,
                    ptr::null(),
                    0,
                    &mut out,
                );
                assert!(out.is_null(), "a failed call leaves no result");
                result.code
            }
        };
        let one = entries(std::slice::from_ref(&body));

        assert_eq!(
            call(handle, ptr::null(), 1),
            PlatformWalletFFIResultCode::ErrorNullPointer
        );
        assert_eq!(
            call(Handle::MAX, one.as_ptr(), 1),
            PlatformWalletFFIResultCode::NotFound
        );
        let result = unsafe {
            platform_wallet_compute_history_accounting(
                handle,
                one.as_ptr(),
                1,
                ptr::null(),
                0,
                ptr::null_mut(),
            )
        };
        assert_eq!(result.code, PlatformWalletFFIResultCode::ErrorNullPointer);

        // A handle kept past the wallet's removal fails the same way.
        runtime().block_on(async {
            let wallet_id = PLATFORM_WALLET_STORAGE
                .with_item(handle, |w| w.wallet_id())
                .unwrap();
            manager.remove_wallet(&wallet_id).await.unwrap();
        });
        assert_eq!(
            call(handle, one.as_ptr(), 1),
            PlatformWalletFFIResultCode::NotFound
        );
        PLATFORM_WALLET_STORAGE.remove(handle);

        unsafe { platform_wallet_history_accounting_free(ptr::null_mut()) };
    }
}
