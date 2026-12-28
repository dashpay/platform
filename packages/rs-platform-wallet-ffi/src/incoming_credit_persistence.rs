//! Incoming credits (credit transfers to a wallet's identities) across the persistence
//! boundary: a round's rows, resume heights and gaps go out to the host, and the resume
//! heights come back on load.
//!
//! The host's part of the contract (upsert keys, durability order, removal order, hiding own
//! senders) is stated once, on
//! [`IncomingCreditChangeSet`](platform_wallet::changeset::IncomingCreditChangeSet)
//! (`rs-platform-wallet/src/changeset/incoming_credits.rs`); the callbacks below only name
//! what each one is handed.

use std::collections::BTreeMap;
use std::os::raw::c_void;
use std::slice;

use dpp::prelude::Identifier;
use platform_wallet::changeset::{IncomingCreditChangeSet, PersistenceError};

use crate::persistence::persist_callback_error;

/// One credit transfer to one of the wallet's identities. The host upserts by
/// `(wallet_id, identity_id, state_transition_hash)`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IncomingCreditRowFFI {
    /// The credited identity.
    pub identity_id: [u8; 32],
    /// SHA-256 of the serialized transition.
    pub state_transition_hash: [u8; 32],
    /// The identity the credits come from.
    pub sender_id: [u8; 32],
    pub block_height: u64,
    /// Block time in milliseconds since the Unix epoch.
    pub block_time_ms: u64,
    /// Meaningful only when `has_amount`; `0` otherwise.
    pub amount: u64,
    /// `false`: the amount is unknown, which is not zero. A row that already
    /// holds an amount keeps it.
    pub has_amount: bool,
}

/// The first block height not yet scanned for one identity of the wallet. The
/// host keeps the highest one it was handed.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IncomingCreditResumeHeightFFI {
    pub identity_id: [u8; 32],
    pub height: u64,
}

/// Heights no stream scanned for one identity of the wallet. The host upserts
/// by `(wallet_id, identity_id, to_height)` and keeps the lowest start, where
/// no start at all is the lowest.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IncomingCreditGapFFI {
    pub identity_id: [u8; 32],
    /// Meaningful only when `has_from_height`; `0` otherwise.
    pub from_height: u64,
    /// Exclusive end of the range.
    pub to_height: u64,
    /// `false`: the gap starts at the beginning of the chain, which is not the
    /// same record as one starting at height `0`.
    pub has_from_height: bool,
}

/// Store one wallet's rows, resume heights and gaps of the current round. A
/// null array has a zero count; the arrays are valid until the callback
/// returns. Non-zero fails the round.
pub type PersistIncomingCreditsFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    rows: *const IncomingCreditRowFFI,
    rows_count: usize,
    resume_heights: *const IncomingCreditResumeHeightFFI,
    resume_heights_count: usize,
    gaps: *const IncomingCreditGapFFI,
    gaps_count: usize,
) -> i32;

/// Return the resume heights stored for one wallet. The host allocates the
/// array and gets it back through [`FreeIncomingCreditResumeHeightsFn`], except
/// that a null array with a zero count is the empty answer and is not handed
/// back, and a load that returns non-zero releases what it allocated itself. An
/// unreadable store returns non-zero, never an empty array.
pub type LoadIncomingCreditResumeHeightsFn = unsafe extern "C" fn(
    context: *mut c_void,
    wallet_id: *const u8,
    out_heights: *mut *const IncomingCreditResumeHeightFFI,
    out_count: *mut usize,
) -> i32;

/// Release the non-null array a successful
/// [`LoadIncomingCreditResumeHeightsFn`] returned.
pub type FreeIncomingCreditResumeHeightsFn = unsafe extern "C" fn(
    context: *mut c_void,
    heights: *const IncomingCreditResumeHeightFFI,
    count: usize,
);

fn ptr_or_null<T>(rows: &[T]) -> *const T {
    if rows.is_empty() {
        std::ptr::null()
    } else {
        rows.as_ptr()
    }
}

/// Hand `credits` to the host's store callback and return its code.
///
/// # Safety
/// `callback` and `context` must be the pair the host registered.
pub(crate) unsafe fn store_incoming_credits(
    callback: PersistIncomingCreditsFn,
    context: *mut c_void,
    wallet_id: &[u8; 32],
    credits: &IncomingCreditChangeSet,
) -> i32 {
    let rows: Vec<IncomingCreditRowFFI> = credits
        .entries
        .iter()
        .map(|entry| IncomingCreditRowFFI {
            identity_id: entry.identity_id.to_buffer(),
            state_transition_hash: entry.state_transition_hash,
            sender_id: entry.sender.to_buffer(),
            block_height: entry.block_height,
            block_time_ms: entry.block_time_ms,
            amount: entry.amount.unwrap_or(0),
            has_amount: entry.amount.is_some(),
        })
        .collect();
    let heights: Vec<IncomingCreditResumeHeightFFI> = credits
        .resume_heights
        .iter()
        .map(|(identity_id, &height)| IncomingCreditResumeHeightFFI {
            identity_id: identity_id.to_buffer(),
            height,
        })
        .collect();
    let gaps: Vec<IncomingCreditGapFFI> = credits
        .gaps
        .iter()
        .map(|gap| IncomingCreditGapFFI {
            identity_id: gap.identity_id.to_buffer(),
            from_height: gap.from_height.unwrap_or(0),
            to_height: gap.to_height,
            has_from_height: gap.from_height.is_some(),
        })
        .collect();
    callback(
        context,
        wallet_id.as_ptr(),
        ptr_or_null(&rows),
        rows.len(),
        ptr_or_null(&heights),
        heights.len(),
        ptr_or_null(&gaps),
        gaps.len(),
    )
}

/// The resume heights the host stores for `wallet_id`. Every failure is an
/// error, never an empty map: read as one, it would start the stream over and
/// lose what was not scanned. Of two heights for one identity the lower is
/// kept, which only costs a replay.
///
/// # Safety
/// `load`, `free` and `context` must be what the host registered.
pub(crate) unsafe fn load_incoming_credit_resume_heights(
    load: LoadIncomingCreditResumeHeightsFn,
    free: FreeIncomingCreditResumeHeightsFn,
    context: *mut c_void,
    wallet_id: &[u8; 32],
) -> Result<BTreeMap<Identifier, u64>, PersistenceError> {
    let mut heights_ptr: *const IncomingCreditResumeHeightFFI = std::ptr::null();
    let mut count: usize = 0;
    let rc = load(context, wallet_id.as_ptr(), &mut heights_ptr, &mut count);
    if rc != 0 {
        return Err(persist_callback_error(
            rc,
            format!("on_load_incoming_credit_resume_heights_fn returned error code {rc}"),
        ));
    }
    if heights_ptr.is_null() {
        if count != 0 {
            return Err(PersistenceError::backend(
                "on_load_incoming_credit_resume_heights_fn returned a count with no buffer",
            ));
        }
        return Ok(BTreeMap::new());
    }
    let mut heights = BTreeMap::new();
    for row in slice::from_raw_parts(heights_ptr, count) {
        let kept = heights
            .entry(Identifier::from(row.identity_id))
            .or_insert(row.height);
        *kept = row.height.min(*kept);
    }
    free(context, heights_ptr, count);
    Ok(heights)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity_persistence::IdentityEntryFFI;
    use crate::persistence::{
        FFIPersister, PersistenceCallbacks, PersistenceExtensionCallbacks,
        PLATFORM_WALLET_PERSIST_RC_TRANSIENT,
    };
    use crate::wallet_restore_types::WalletRestoreEntryFFI;
    use platform_wallet::changeset::{
        IdentityChangeSet, IncomingCreditEntry, IncomingCreditGap, PersistenceErrorKind,
        PlatformWalletChangeSet, PlatformWalletPersistence,
    };
    use std::sync::Mutex;

    const WALLET: [u8; 32] = [42; 32];

    /// The host behind the callbacks: what it was handed and what it answers.
    #[derive(Default)]
    struct Host {
        events: Mutex<Vec<&'static str>>,
        rows: Mutex<Vec<IncomingCreditRowFFI>>,
        heights: Mutex<Vec<IncomingCreditResumeHeightFFI>>,
        gaps: Mutex<Vec<IncomingCreditGapFFI>>,
        store_rc: i32,
        load_rc: i32,
        stored_heights: Vec<IncomingCreditResumeHeightFFI>,
        /// Answer a count with no buffer.
        no_buffer: bool,
    }

    impl Host {
        fn event(&self, event: &'static str) {
            self.events.lock().unwrap().push(event);
        }

        fn events(&self) -> Vec<&'static str> {
            std::mem::take(&mut *self.events.lock().unwrap())
        }
    }

    unsafe fn host<'a>(context: *mut c_void) -> &'a Host {
        &*(context as *const Host)
    }

    unsafe extern "C" fn begin(context: *mut c_void, _: *const u8) -> i32 {
        host(context).event("begin");
        0
    }

    unsafe extern "C" fn end(context: *mut c_void, _: *const u8, success: bool) -> i32 {
        host(context).event(if success { "commit" } else { "rollback" });
        0
    }

    unsafe extern "C" fn identities(
        context: *mut c_void,
        _: *const u8,
        _: *const IdentityEntryFFI,
        _: usize,
        _: *const [u8; 32],
        _: usize,
    ) -> i32 {
        host(context).event("identities");
        0
    }

    unsafe extern "C" fn persist(
        context: *mut c_void,
        wallet_id: *const u8,
        rows: *const IncomingCreditRowFFI,
        rows_count: usize,
        heights: *const IncomingCreditResumeHeightFFI,
        heights_count: usize,
        gaps: *const IncomingCreditGapFFI,
        gaps_count: usize,
    ) -> i32 {
        let host = host(context);
        host.event("incoming_credits");
        assert_eq!(slice::from_raw_parts(wallet_id, 32), WALLET);
        if rows_count > 0 {
            *host.rows.lock().unwrap() = slice::from_raw_parts(rows, rows_count).to_vec();
        } else {
            assert!(rows.is_null());
        }
        if heights_count > 0 {
            *host.heights.lock().unwrap() = slice::from_raw_parts(heights, heights_count).to_vec();
        } else {
            assert!(heights.is_null());
        }
        if gaps_count > 0 {
            *host.gaps.lock().unwrap() = slice::from_raw_parts(gaps, gaps_count).to_vec();
        } else {
            assert!(gaps.is_null());
        }
        host.store_rc
    }

    unsafe extern "C" fn load(
        context: *mut c_void,
        wallet_id: *const u8,
        out_heights: *mut *const IncomingCreditResumeHeightFFI,
        out_count: *mut usize,
    ) -> i32 {
        let host = host(context);
        host.event("load");
        assert_eq!(slice::from_raw_parts(wallet_id, 32), WALLET);
        if host.no_buffer {
            *out_count = 1;
        } else if !host.stored_heights.is_empty() {
            *out_heights = host.stored_heights.as_ptr();
            *out_count = host.stored_heights.len();
        }
        host.load_rc
    }

    unsafe extern "C" fn free(
        context: *mut c_void,
        _: *const IncomingCreditResumeHeightFFI,
        _: usize,
    ) {
        host(context).event("free");
    }

    unsafe extern "C" fn one_wallet(
        _: *mut c_void,
        entries: *mut *const WalletRestoreEntryFFI,
        count: *mut usize,
    ) -> i32 {
        *entries = Box::into_raw(Box::new(WalletRestoreEntryFFI {
            wallet_id: WALLET,
            ..Default::default()
        }));
        *count = 1;
        0
    }

    unsafe extern "C" fn free_wallet(
        _: *mut c_void,
        entries: *const WalletRestoreEntryFFI,
        _: usize,
    ) {
        drop(Box::from_raw(entries.cast_mut()));
    }

    fn vtable(host: &Host) -> PersistenceCallbacks {
        PersistenceCallbacks {
            context: host as *const Host as *mut c_void,
            on_changeset_begin_fn: Some(begin),
            on_changeset_end_fn: Some(end),
            on_persist_identities_fn: Some(identities),
            on_load_wallet_list_fn: Some(one_wallet),
            on_load_wallet_list_free_fn: Some(free_wallet),
            ..Default::default()
        }
    }

    fn slots() -> PersistenceExtensionCallbacks {
        PersistenceExtensionCallbacks {
            persist_incoming_credits: Some(persist),
            load_incoming_credit_resume_heights: Some(load),
            load_incoming_credit_resume_heights_free: Some(free),
            ..Default::default()
        }
    }

    fn persister(
        callbacks: PersistenceCallbacks,
        slots: PersistenceExtensionCallbacks,
    ) -> FFIPersister {
        FFIPersister::new_with_persistence_capabilities_and_extensions(
            callbacks,
            Default::default(),
            slots,
        )
    }

    fn id(byte: u8) -> Identifier {
        Identifier::from([byte; 32])
    }

    fn row(hash: u8, amount: Option<u64>) -> IncomingCreditEntry {
        IncomingCreditEntry {
            identity_id: id(1),
            state_transition_hash: [hash; 32],
            block_height: u64::MAX,
            block_time_ms: 7,
            sender: id(9),
            amount,
        }
    }

    fn round(credits: IncomingCreditChangeSet) -> PlatformWalletChangeSet {
        PlatformWalletChangeSet {
            identities: Some(IdentityChangeSet {
                removed: [id(3)].into(),
                ..Default::default()
            }),
            incoming_credits: Some(credits),
            ..Default::default()
        }
    }

    #[test]
    fn should_hand_a_round_to_the_host_after_the_identities() {
        let host = Host::default();
        let mut credits = IncomingCreditChangeSet::default();
        credits.record(row(2, Some(500)));
        credits.raise_resume_height(id(1), 20);
        persister(vtable(&host), slots())
            .store(WALLET, round(credits))
            .expect("round succeeds");

        assert_eq!(
            host.events(),
            ["begin", "identities", "incoming_credits", "commit"]
        );
        assert_eq!(
            *host.rows.lock().unwrap(),
            [IncomingCreditRowFFI {
                identity_id: [1; 32],
                state_transition_hash: [2; 32],
                sender_id: [9; 32],
                block_height: u64::MAX,
                block_time_ms: 7,
                amount: 500,
                has_amount: true,
            }]
        );
        assert_eq!(
            *host.heights.lock().unwrap(),
            [IncomingCreditResumeHeightFFI {
                identity_id: [1; 32],
                height: 20,
            }]
        );
        assert!(host.gaps.lock().unwrap().is_empty());
    }

    #[test]
    fn should_hand_an_unknown_amount_as_absent_and_not_as_zero() {
        let host = Host::default();
        let mut credits = IncomingCreditChangeSet::default();
        credits.record(row(1, None));
        credits.record(row(2, Some(0)));
        persister(vtable(&host), slots())
            .store(WALLET, round(credits))
            .expect("round succeeds");

        let amounts: Vec<_> = host
            .rows
            .lock()
            .unwrap()
            .iter()
            .map(|row| (row.has_amount, row.amount))
            .collect();
        assert_eq!(amounts, [(false, 0), (true, 0)]);
    }

    #[test]
    fn should_tell_a_gap_from_the_start_of_the_chain_from_one_at_height_zero() {
        let host = Host::default();
        let mut credits = IncomingCreditChangeSet::default();
        for (from_height, to_height) in [(None, 10), (Some(0), 11)] {
            credits.record_gap(IncomingCreditGap {
                identity_id: id(1),
                from_height,
                to_height,
            });
        }
        persister(vtable(&host), slots())
            .store(WALLET, round(credits))
            .expect("round succeeds");

        let gaps: Vec<_> = host
            .gaps
            .lock()
            .unwrap()
            .iter()
            .map(|gap| (gap.has_from_height, gap.from_height, gap.to_height))
            .collect();
        assert_eq!(gaps, [(false, 0, 10), (true, 0, 11)]);
    }

    #[test]
    fn should_roll_the_round_back_when_the_host_cannot_store_the_credits() {
        for (store_rc, kind) in [
            (1, PersistenceErrorKind::Fatal),
            // No declared `ATOMIC_CHANGESETS`: a retry is not offered.
            (
                PLATFORM_WALLET_PERSIST_RC_TRANSIENT,
                PersistenceErrorKind::Fatal,
            ),
        ] {
            let host = Host {
                store_rc,
                ..Default::default()
            };
            let mut credits = IncomingCreditChangeSet::default();
            credits.raise_resume_height(id(1), 20);
            let error = persister(vtable(&host), slots())
                .store(WALLET, round(credits))
                .expect_err("round fails");

            assert!(
                matches!(error, PersistenceError::Backend { kind: reported, .. } if reported == kind),
                "{error:?}"
            );
            assert_eq!(
                host.events(),
                ["begin", "identities", "incoming_credits", "rollback"]
            );
        }
    }

    #[test]
    fn should_not_call_the_store_slot_on_a_round_without_credits() {
        let host = Host::default();
        persister(vtable(&host), slots())
            .store(WALLET, round(IncomingCreditChangeSet::default()))
            .expect("round succeeds");
        assert_eq!(host.events(), ["begin", "identities", "commit"]);
    }

    #[test]
    fn should_load_the_resume_heights_on_every_load_keeping_the_lower_of_two() {
        let height = |identity, height| IncomingCreditResumeHeightFFI {
            identity_id: [identity; 32],
            height,
        };
        let host = Host {
            stored_heights: vec![height(1, 30), height(1, 20), height(1, 25), height(2, 40)],
            ..Default::default()
        };
        let persister = persister(vtable(&host), slots());
        for _ in 0..2 {
            let state = persister.load().expect("load succeeds");
            assert_eq!(
                state.incoming_credit_resume_heights,
                BTreeMap::from([(WALLET, BTreeMap::from([(id(1), 20), (id(2), 40)]))])
            );
            assert_eq!(host.events(), ["load", "free"]);
        }
    }

    #[test]
    fn should_load_no_heights_from_an_empty_answer() {
        let host = Host::default();
        let state = persister(vtable(&host), slots())
            .load()
            .expect("load succeeds");
        assert!(state.incoming_credit_resume_heights.is_empty());
        assert_eq!(host.events(), ["load"]);
    }

    #[test]
    fn should_fail_the_load_when_the_heights_cannot_be_read() {
        for (load_rc, no_buffer) in [(1, false), (0, true)] {
            let host = Host {
                load_rc,
                no_buffer,
                ..Default::default()
            };
            assert!(persister(vtable(&host), slots()).load().is_err());
            assert_eq!(host.events(), ["load"]);
        }
    }

    #[test]
    fn should_fail_the_load_on_a_half_wired_load_pair_even_without_a_wallet_list() {
        let host = Host::default();
        for half in [
            PersistenceExtensionCallbacks {
                load_incoming_credit_resume_heights: None,
                ..slots()
            },
            PersistenceExtensionCallbacks {
                load_incoming_credit_resume_heights_free: None,
                ..slots()
            },
        ] {
            let no_wallet_list = PersistenceCallbacks {
                on_load_wallet_list_fn: None,
                ..vtable(&host)
            };
            assert!(persister(vtable(&host), half).load().is_err());
            assert!(persister(no_wallet_list, half).load().is_err());
        }
    }

    #[test]
    fn should_claim_to_store_incoming_credits_only_when_fully_wired() {
        let host = Host::default();
        assert!(persister(vtable(&host), slots()).stores_incoming_credits());

        for partial in [
            PersistenceExtensionCallbacks {
                persist_incoming_credits: None,
                ..slots()
            },
            PersistenceExtensionCallbacks {
                load_incoming_credit_resume_heights: None,
                ..slots()
            },
            PersistenceExtensionCallbacks {
                load_incoming_credit_resume_heights_free: None,
                ..slots()
            },
        ] {
            assert!(!persister(vtable(&host), partial).stores_incoming_credits());
        }
        for incomplete in [
            PersistenceCallbacks {
                on_changeset_begin_fn: None,
                ..vtable(&host)
            },
            PersistenceCallbacks {
                on_changeset_end_fn: None,
                ..vtable(&host)
            },
            PersistenceCallbacks {
                on_persist_identities_fn: None,
                ..vtable(&host)
            },
            PersistenceCallbacks {
                on_load_wallet_list_fn: None,
                ..vtable(&host)
            },
            PersistenceCallbacks {
                on_load_wallet_list_free_fn: None,
                ..vtable(&host)
            },
        ] {
            assert!(!persister(incomplete, slots()).stores_incoming_credits());
        }
    }

    /// The layouts a host compiles against.
    #[test]
    fn should_keep_the_ffi_struct_layouts() {
        use std::mem::{offset_of, size_of};

        assert_eq!(size_of::<IncomingCreditRowFFI>(), 128);
        assert_eq!(offset_of!(IncomingCreditRowFFI, state_transition_hash), 32);
        assert_eq!(offset_of!(IncomingCreditRowFFI, sender_id), 64);
        assert_eq!(offset_of!(IncomingCreditRowFFI, block_height), 96);
        assert_eq!(offset_of!(IncomingCreditRowFFI, block_time_ms), 104);
        assert_eq!(offset_of!(IncomingCreditRowFFI, amount), 112);
        assert_eq!(offset_of!(IncomingCreditRowFFI, has_amount), 120);
        assert_eq!(size_of::<IncomingCreditResumeHeightFFI>(), 40);
        assert_eq!(offset_of!(IncomingCreditResumeHeightFFI, height), 32);
        assert_eq!(size_of::<IncomingCreditGapFFI>(), 56);
        assert_eq!(offset_of!(IncomingCreditGapFFI, from_height), 32);
        assert_eq!(offset_of!(IncomingCreditGapFFI, to_height), 40);
        assert_eq!(offset_of!(IncomingCreditGapFFI, has_from_height), 48);
    }
}
