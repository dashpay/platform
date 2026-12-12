//! Shielded tip payment tests: amount parsing, unresolved transfer recovery, confirmed recipient
//! persistence, admission, source verification, and identity balance states.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use dashcore::Network;
use dpp::address_funds::{OrchardAddress, PlatformAddress};
use dpp::identity::{Identity, IdentityV0};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::serialization::{PlatformDeserializableTrusted, PlatformSerializable};
use dpp::shielded::builder::{build_shielded_transfer_transition, SpendableNote};
use dpp::shielded::SerializedAction;
use dpp::state_transition::shield_from_identity_transition::v0::ShieldFromIdentityTransitionV0;
use dpp::state_transition::shielded_transfer_transition::v0::ShieldedTransferTransitionV0;
use dpp::state_transition::shielded_transfer_transition::ShieldedTransferTransition;
use dpp::state_transition::unshield_transition::v0::UnshieldTransitionV0;
use dpp::state_transition::unshield_transition::UnshieldTransition;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use grovedb_commitment_tree::{
    ExtractedNoteCommitment, Hashable, MerkleHashOrchard, MerklePath, Note, NoteValue,
    OutgoingViewingKey, PaymentAddress, RandomSeed, Rho, NOTE_COMMITMENT_TREE_DEPTH,
};
use rusqlite::Connection;
use tempfile::TempDir;

use super::activity::compute_activity_id;
use super::activity_recorder::visible_output_cmxs;
use super::cancelled_scan_tests::encrypted_note_parts;
use super::keys::{AccountViewingKeys, OrchardKeySet};
use super::operations::shielded_actions;
use super::prover::CachedOrchardProver;
use super::store::{PendingRedrive, ShieldedNote, ShieldedStore, SubwalletId};
use super::test_kit::{note, open_file_store, redrive, test_keys, UnreachableProver};
use super::tip_payment::{
    ensure_expected_identity, ensure_recipient_unchanged, parse_shielded_tip_amount,
    pays_unresolved, recipient_change, resolve_recipient, tip_recipient_label,
    unresolved_transfer_recipients, ShieldedIdentityBalance as Bal, ShieldedTipAdmission,
    ShieldedTipRecipient, ShieldedTipRecipientChange as Chg, ShieldedTipSource as Src,
};
use super::viewing_key_bind_tests::{
    add_identity_at_slot, coordinator_at, platform_wallet_with, seed_master_key, tip_race_fixture,
    CapturingPersistence, BIND_SEED,
};
use super::{
    shielded_identity_account_index as tip_acct, FileBackedShieldedStore,
    NetworkShieldedCoordinator,
};
use crate::wallet::PlatformWallet;
use crate::{PaymentDelivery, PlatformWalletError as E};

const WALLET: [u8; 32] = [7; 32];

macro_rules! assert_err {
    ($r:expr, $p:pat $(if $g:expr)?) => {
        assert!(matches!($r, Err($p) $(if $g)?))
    };
}

fn keys_of(seed: u8, acct: u32) -> AccountViewingKeys {
    test_keys(seed, acct).viewing_keys()
}
fn raw_of(seed: u8) -> [u8; 43] {
    keys_of(seed, 0).default_address.to_raw_address_bytes()
}
fn output_to(rcpt: PaymentAddress, ovk: Option<OutgoingViewingKey>) -> SerializedAction {
    let w = encrypted_note_parts(rcpt, 1_000, ovk, [0; 36]).0;
    SerializedAction {
        nullifier: w.nullifier.try_into().unwrap(),
        rk: [0; 32],
        cmx: w.cmx.try_into().unwrap(),
        encrypted_note: w.encrypted_note,
        cv_net: w.cv_net.try_into().unwrap(),
        spend_auth_sig: [0; 64],
    }
}
fn rec_of(act: u8, st: StateTransition, acts: &[SerializedAction]) -> PendingRedrive {
    let nfs = acts.iter().map(|a| a.nullifier).collect();
    redrive([act; 32], [0; 32], nfs, st.serialize_to_bytes().unwrap())
}
fn tx_rec(act: u8, actions: Vec<SerializedAction>) -> PendingRedrive {
    let v0 = ShieldedTransferTransitionV0 {
        actions: actions.clone(),
        value_balance: 0,
        anchor: [0; 32],
        proof: vec![],
        binding_signature: [0; 64],
    };
    rec_of(act, ShieldedTransferTransition::V0(v0).into(), &actions)
}
fn saved_id(acts: &[SerializedAction], payer: &AccountViewingKeys) -> [u8; 32] {
    compute_activity_id(&visible_output_cmxs(acts, payer))
}
fn pay_rec(payer: &AccountViewingKeys, rcpt: PaymentAddress) -> PendingRedrive {
    let ovk = payer.outgoing_viewing_key.clone();
    let acts = vec![
        output_to(rcpt, Some(ovk.clone())),
        output_to(payer.default_address, Some(ovk)),
    ];
    PendingRedrive {
        activity_id: saved_id(&acts, payer),
        ..tx_rec(0, acts)
    }
}
fn in_note(nf: [u8; 32]) -> ShieldedNote {
    ShieldedNote {
        cmx: nf,
        nullifier: nf,
        block_height: 1,
        ..note(0, 1_000, 0)
    }
}
fn arm_spend(s: &mut FileBackedShieldedStore, id: SubwalletId, rec: PendingRedrive) {
    for nf in &rec.nullifiers {
        s.save_note(id, &in_note(*nf)).unwrap();
        s.mark_pending(id, nf).unwrap();
    }
    s.arm_redrive(id, rec).unwrap();
}
fn open_store() -> (FileBackedShieldedStore, TempDir) {
    let dir = tempfile::tempdir().unwrap();
    (open_file_store(dir.path()), dir)
}
fn pending_rows(db: &Path) -> i64 {
    let c = Connection::open(db).unwrap();
    c.query_row("SELECT COUNT(*) FROM shielded_pending_spends", [], |r| {
        r.get(0)
    })
    .unwrap()
}
fn rcpt(id: u8, address: [u8; 43]) -> ShieldedTipRecipient {
    ShieldedTipRecipient {
        identity_id: Identifier::from([id; 32]),
        address,
    }
}

struct TipTestFx {
    w: PlatformWallet,
    seed: [u8; 64],
    id: Identifier,
    c: Arc<NetworkShieldedCoordinator>,
}

impl TipTestFx {
    async fn new(tag: &str) -> Self {
        let (w, seed, id, c) = tip_race_fixture(tag).await;
        Self { w, seed, id, c }
    }
    fn admit(&self) -> ShieldedTipAdmission {
        self.w.admit_shielded_tip().unwrap()
    }
    async fn send(
        &self,
        adm: ShieldedTipAdmission,
        src: Src,
        t: &ShieldedTipRecipient,
        exp: Option<&Identifier>,
    ) -> Result<(), E> {
        let (c, s, p) = (&self.c, &self.seed, UnreachableProver);
        self.w
            .send_shielded_tip(adm, c, s, src, "alice", t, exp, 1_000, [0; 36], p)
            .await
    }
    async fn send_res(
        &self,
        src: Src,
        a: u32,
        lbl: &str,
        t: &ShieldedTipRecipient,
        amt: u64,
    ) -> Result<(), E> {
        let (c, s, p) = (&self.c, &self.seed, UnreachableProver);
        self.w
            .send_resolved_shielded_tip(c, s, src, a, lbl, t, amt, [0; 36], p)
            .await
    }
    async fn prep(&self, id: &Identifier) {
        self.w
            .prepare_shielded_identity_address(&self.seed, id, &self.c)
            .await
            .unwrap();
    }
    async fn confirmed(&self, label: &str) -> Option<([u8; 32], [u8; 43])> {
        self.c
            .store()
            .read()
            .await
            .confirmed_tip_recipient(self.w.wallet_id(), label)
            .unwrap()
    }
    async fn bal(&self, id: &Identifier) -> Result<Bal, E> {
        self.w.shielded_identity_balance(&self.c, id).await
    }
    async fn bal_now(&self, id: &Identifier) -> Result<Bal, E> {
        self.w.shielded_identity_balance_now(&self.c, id).await
    }
    async fn src_acct(&self, source: Src) -> Result<u32, E> {
        self.w.tip_source_account(&self.seed, source).await
    }
}

#[test]
fn pure_tip_amount_label_change_and_unresolved_rules() {
    let valid = [
        ("1", 100_000_000_000),
        ("0.5", 50_000_000_000),
        ("0.00000000001", 1),
        ("2.10000000000000", 210_000_000_000),
        ("1,5", 150_000_000_000),
        (".5", 50_000_000_000),
        (" 1 ", 100_000_000_000),
        ("184467440", 18_446_744_000_000_000_000),
        ("184467440.73709551615", u64::MAX),
    ];
    for (text, credits) in valid {
        assert_eq!(
            parse_shielded_tip_amount(text).unwrap(),
            credits,
            "{text:?}"
        );
    }
    let bads = "0 0.0 . 1. -1 +1 1e3 1,000.5 1.000,5 0.000000000001 184467441 184467440.73709551616 1.2.3 \u{663}";
    for bad in ["", " ", "1 000"]
        .into_iter()
        .chain(bads.split_whitespace())
    {
        assert_err!(parse_shielded_tip_amount(bad), E::InvalidParameter(_));
    }

    assert_eq!(
        tip_recipient_label("Alice"),
        tip_recipient_label("a11ce.DASH")
    );
    assert_eq!(
        tip_recipient_label(" alice.dash "),
        tip_recipient_label("alice")
    );
    assert_ne!(tip_recipient_label("alice"), tip_recipient_label("bob"));

    let cur = rcpt(1, [4; 43]);
    assert_eq!(recipient_change(None, &cur), Chg::New);
    assert_eq!(recipient_change(Some(cur.clone()), &cur), Chg::Unchanged);
    for prev in [rcpt(2, [4; 43]), rcpt(1, [5; 43])] {
        assert_eq!(
            recipient_change(Some(prev.clone()), &cur),
            Chg::Changed { previous: prev }
        );
    }

    let unr = BTreeSet::from([[4u8; 43]]);
    let (old, new) = (rcpt(1, [4; 43]), rcpt(1, [5; 43]));
    assert!(pays_unresolved(&unr, &old, None) && !pays_unresolved(&unr, &new, None));
    assert!(pays_unresolved(&unr, &new, Some(&old)));
    assert!(!pays_unresolved(&BTreeSet::new(), &new, Some(&old)));

    let rev = rcpt(2, [4; 43]);
    assert!(ensure_recipient_unchanged(&rev, &rev).is_ok());
    let moved = ShieldedTipRecipient {
        identity_id: rev.identity_id,
        address: [5; 43],
    };
    let err = ensure_recipient_unchanged(&moved, &rev)
        .unwrap_err()
        .before_dispatch();
    assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
    assert!(matches!(err.dispatched_source(), E::InvalidIdentityData(_)));
}

#[test]
fn unresolved_transfer_recipients_and_confirmed_recipient_store_invariants() {
    let payer = keys_of(1, 0);
    let keys = BTreeMap::from([(0, payer.clone())]);
    let paid = keys_of(2, 0).default_address;
    let id = SubwalletId::new(WALLET, 0);
    let exp = BTreeSet::from([paid.to_raw_address_bytes()]);
    let unr = |s: &FileBackedShieldedStore| unresolved_transfer_recipients(s, WALLET, &keys);

    let (mut store, dir) = open_store();
    let rec = pay_rec(&payer, paid);
    let spent = rec.nullifiers[0];
    arm_spend(&mut store, id, rec);
    assert_eq!(unr(&store).unwrap(), exp);
    assert!(unresolved_transfer_recipients(&store, [9; 32], &keys)
        .unwrap()
        .is_empty());
    drop(store);
    let mut store = open_file_store(dir.path());
    assert_eq!(unr(&store).unwrap(), exp);
    store.save_note(id, &in_note(spent)).unwrap();
    assert!(store.mark_spent(id, &spent).unwrap() && unr(&store).unwrap().is_empty());

    let rec2 = pay_rec(&payer, paid);
    let rel = rec2.nullifiers[0];
    arm_spend(&mut store, id, rec2);
    assert_eq!(unr(&store).unwrap().len(), 1);
    assert!(store.clear_pending(id, &rel).unwrap() && unr(&store).unwrap().is_empty());

    let acts = vec![output_to(
        payer.default_address,
        Some(payer.outgoing_viewing_key.clone()),
    )];
    let unsh = StateTransition::Unshield(UnshieldTransition::V0(UnshieldTransitionV0 {
        output_address: PlatformAddress::P2pkh([1; 20]),
        actions: acts.clone(),
        unshielding_amount: 1,
        anchor: [0; 32],
        proof: vec![],
        binding_signature: [0; 64],
    }));
    store.arm_redrive(id, rec_of(1, unsh, &acts)).unwrap();
    let id_sh: StateTransition = ShieldFromIdentityTransitionV0 {
        identity_id: [0xB1; 32].into(),
        amount: 1_000,
        actions: vec![],
        anchor: [0; 32],
        proof: vec![],
        binding_signature: [0; 64],
        nonce: 7,
        user_fee_increase: 0,
        signature_public_key_id: 1,
        signature: BinaryData::new(vec![]),
    }
    .into();
    store.arm_redrive(id, rec_of(2, id_sh, &[])).unwrap();
    assert!(unr(&store).unwrap().is_empty());

    let intact = pay_rec(&payer, paid);
    let st = StateTransition::deserialize_from_bytes_trusted(&intact.st_bytes).unwrap();
    let mut dmg = shielded_actions(&st).to_vec();
    dmg[0].encrypted_note[136..]
        .iter_mut()
        .for_each(|b| *b ^= 0xFF);
    assert_eq!(visible_output_cmxs(&dmg, &payer), vec![dmg[1].cmx]);
    let assert_corrupt = |res: Result<BTreeSet<[u8; 43]>, E>, acct: Option<u32>| {
        assert_err!(res, E::ShieldedRecoveryCorrupted { account_index, .. } if account_index == acct);
    };
    let mut corrupt_cases = vec![
        tx_rec(1, vec![output_to(paid, None)]),
        PendingRedrive {
            st_bytes: tx_rec(0, dmg).st_bytes,
            ..intact
        },
    ];
    for (bad_st, clear_nfs) in [(true, false), (false, true), (true, true)] {
        let mut r = pay_rec(&payer, paid);
        if bad_st {
            r.st_bytes = vec![0xAB; 96];
        }
        if clear_nfs {
            r.nullifiers.clear();
        }
        corrupt_cases.push(r);
    }
    for corrupt in corrupt_cases {
        let (mut s, _d) = open_store();
        s.arm_redrive(id, corrupt).unwrap();
        assert_corrupt(unr(&s), Some(0));
    }
    let (mut s, _d) = open_store();
    s.arm_redrive(id, pay_rec(&payer, paid)).unwrap();
    let wrong = BTreeMap::from([(0, keys_of(3, 0))]);
    assert_corrupt(unresolved_transfer_recipients(&s, WALLET, &wrong), Some(0));
    let (mut s, _d) = open_store();
    let sub5 = SubwalletId::new(WALLET, 5);
    s.arm_redrive(sub5, pay_rec(&keys_of(1, 5), paid)).unwrap();
    assert_err!(
        unr(&s),
        E::ShieldedRecoveryKeysRequired {
            account_index: 5,
            ..
        }
    );

    let (mut s, dir) = open_store();
    arm_spend(&mut s, id, pay_rec(&payer, paid));
    drop(s);
    let db = dir.path().join("tree.sqlite");
    let sql = "UPDATE shielded_pending_spends SET nullifiers = x''";
    Connection::open(&db).unwrap().execute(sql, []).unwrap();
    let s = open_file_store(dir.path());
    assert!(s.has_unloaded_note_spends(WALLET));
    assert!(s.pending_redrives_for_wallet(WALLET).unwrap().is_empty());
    assert_eq!(pending_rows(&db), 1);
    assert_corrupt(unr(&s), None);

    let (mut store, dir) = open_store();
    let (first, second) = (([1u8; 32], [4u8; 43]), ([2u8; 32], [5u8; 43]));
    let get = |s: &FileBackedShieldedStore, w, l| s.confirmed_tip_recipient(w, l).unwrap();
    assert_eq!(get(&store, WALLET, "a11ce"), None);
    for (w, row) in [(WALLET, &first), ([9; 32], &second)] {
        store.confirm_tip_recipient(w, "a11ce", row).unwrap();
    }
    assert!(get(&store, WALLET, "a11ce") == Some(first) && get(&store, WALLET, "b0b").is_none());
    store
        .confirm_tip_recipient(WALLET, "a11ce", &second)
        .unwrap();
    drop(store);
    let mut store = open_file_store(dir.path());
    assert_eq!(get(&store, WALLET, "a11ce"), Some(second));
    store.purge_all_subwallets().unwrap();
    store.reset_commitment_tree().unwrap();
    assert_eq!(get(&store, WALLET, "a11ce"), Some(second));
    store.purge_wallet(WALLET).unwrap();
    assert_eq!(get(&store, WALLET, "a11ce"), None);
    assert_eq!(get(&store, [9; 32], "a11ce"), Some(second));
}

#[tokio::test]
async fn tip_admission_expected_identity_and_resolve_recipient_rules() {
    let fx = TipTestFx::new("tip_admission").await;
    let first = fx.admit();
    assert_err!(fx.w.admit_shielded_tip(), E::ShieldedTipPending);
    assert_err!(fx.w.clone().admit_shielded_tip(), E::ShieldedTipPending);
    drop(first);
    drop(fx.admit());

    let other = TipTestFx::new("tip_admission_other").await;
    let src = Src::Identity(fx.id);
    let r = fx.send(other.admit(), src, &rcpt(1, [4; 43]), None).await;
    assert_err!(r, E::InvalidParameter(_));

    let (contact, moved) = (Identifier::from([1; 32]), Identifier::from([2; 32]));
    assert!(ensure_expected_identity(None, &moved).is_ok());
    assert!(ensure_expected_identity(Some(&contact), &contact).is_ok());
    let mm = ensure_expected_identity(Some(&contact), &moved);
    assert_err!(mm, E::ShieldedTipRecipientMismatch { expected, resolved } if expected == contact && resolved == moved);

    let rev = rcpt(2, [4; 43]);
    let r = fx.send(fx.admit(), src, &rev, Some(&contact)).await;
    assert_err!(r, E::ShieldedTipRecipientMismatch { .. });
    let err = fx
        .send(fx.admit(), src, &rev, Some(&moved))
        .await
        .unwrap_err();
    assert!(matches!(err.dispatched_source(), E::Sdk(_)));
    assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);

    let addr = raw_of(2);
    let no_prof = |_| async { panic!("profile unread") };
    let r = resolve_recipient(
        "alice",
        Some(&contact),
        || async { Ok(Some(moved)) },
        no_prof,
    )
    .await;
    assert_err!(r, E::ShieldedTipRecipientMismatch { expected, resolved } if expected == contact && resolved == moved);
    let resolve = |exp, id, a| async move {
        let get_id = move || async move { Ok(id) };
        let get_addr = move |_| async move { Ok(a) };
        resolve_recipient("alice", exp, get_id, get_addr).await
    };
    let r2 = resolve(Some(&contact), Some(moved), Some(addr)).await;
    assert_err!(r2, E::ShieldedTipRecipientMismatch { .. });
    let exp_rcpt = ShieldedTipRecipient {
        identity_id: contact,
        address: addr,
    };
    for exp in [Some(&contact), None] {
        assert_eq!(
            resolve(exp, Some(contact), Some(addr)).await.unwrap(),
            exp_rcpt
        );
    }
    for (id_opt, exp) in [(Some(moved), None), (None, Some(&contact))] {
        assert_err!(resolve(exp, id_opt, None).await, E::InvalidIdentityData(_));
    }
}

#[tokio::test]
async fn tip_refusals_source_validation_and_unresolved_hold() {
    let fx = TipTestFx::new("tip_refusals").await;
    fx.prep(&fx.id).await;
    let id_acct = tip_acct(2).unwrap();
    let paid = rcpt(2, raw_of(3));

    assert_err!(
        fx.send_res(Src::Account(0), 0, "b0b", &paid, 0).await,
        E::InvalidParameter(_)
    );
    let r5 = fx.send_res(Src::Account(5), 5, "b0b", &paid, 1_000).await;
    assert_err!(r5, E::ShieldedKeyDerivation(_));
    assert_eq!(fx.confirmed("b0b").await, None);

    let own = rcpt(0x66, fx.w.shielded_default_address(id_acct).await.unwrap());
    let st = fx
        .send_res(Src::Identity(fx.id), id_acct, "me", &own, 1)
        .await;
    assert_err!(st, E::InvalidParameter(_));
    assert_eq!(fx.confirmed("me").await, None);
    let r = fx.send_res(Src::Account(0), 0, "me", &own, 1).await;
    assert!(!matches!(r, Ok(()) | Err(E::InvalidParameter(_))));

    let other_dir = tempfile::tempdir().unwrap();
    let oc = coordinator_at(other_dir.path());
    assert_err!(
        fx.w.review_shielded_tip(&oc, "alice", None).await,
        E::ShieldedNotBound
    );
    assert_err!(
        fx.w.shielded_identity_balance(&oc, &fx.id).await,
        E::ShieldedNotBound
    );
    assert!(fx.bal(&fx.id).await.is_ok());

    assert_eq!(fx.src_acct(Src::Identity(fx.id)).await.unwrap(), id_acct);
    let misplaced = Identifier::from([0x77; 32]);
    let pks = seed_master_key(&fx.seed, 4);
    let ident = Identity::V0(IdentityV0 {
        id: misplaced,
        public_keys: pks,
        balance: 0,
        revision: 0,
    });
    {
        let mut wm = fx.w.wallet_manager.write().await;
        let mgr = &mut wm
            .get_wallet_info_mut(&fx.w.wallet_id())
            .unwrap()
            .identity_manager;
        mgr.add_identity(ident, 3, fx.w.wallet_id(), fx.w.persister())
            .unwrap();
    }
    assert_err!(
        fx.src_acct(Src::Identity(misplaced)).await,
        E::InvalidIdentityData(_)
    );
    let ghost = Identifier::from([0x01; 32]);
    assert_err!(
        fx.src_acct(Src::Identity(ghost)).await,
        E::IdentityNotFound(_)
    );
    for held in [2, 3] {
        let a = tip_acct(held).unwrap();
        assert_err!(
            fx.src_acct(Src::Account(a)).await,
            E::InvalidIdentityData(_)
        );
    }
    for allowed in [0, tip_acct(9).unwrap()] {
        assert_eq!(fx.src_acct(Src::Account(allowed)).await.unwrap(), allowed);
    }

    let payer_sub = SubwalletId::new(fx.w.wallet_id(), id_acct);
    let gone = Src::Identity(ghost);
    let no_notes = fx.send_res(gone, id_acct, "b0b", &paid, 1_000).await;
    assert_err!(no_notes, E::ShieldedNoUnspentNotes);
    let big = ShieldedNote {
        value: 1_000_000_000_000,
        ..in_note([5; 32])
    };
    fx.c.store()
        .write()
        .await
        .save_note(payer_sub, &big)
        .unwrap();
    for source in [gone, Src::Account(id_acct)] {
        let err = fx
            .send_res(source, id_acct, "b0b", &paid, 1_000)
            .await
            .unwrap_err();
        assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
        let d = err.dispatched_source();
        match source {
            Src::Identity(_) => assert!(matches!(d, E::IdentityNotFound(_))),
            Src::Account(_) => assert!(matches!(d, E::InvalidIdentityData(_))),
        }
        let s = fx.c.store().read().await;
        assert_eq!(s.get_unspent_notes(payer_sub).unwrap().len(), 1);
        assert!(s.pending_redrives(payer_sub).unwrap().is_empty());
    }

    let payer_views = fx.w.shielded_keys.read().await.as_ref().unwrap()[&0].clone();
    let (alice, bob) = (rcpt(1, raw_of(2)), rcpt(2, raw_of(3)));
    {
        let mut s = fx.c.store().write().await;
        let a_addr = PaymentAddress::from_raw_address_bytes(&alice.address).unwrap();
        let sub0 = SubwalletId::new(fx.w.wallet_id(), 0);
        s.arm_redrive(sub0, pay_rec(&payer_views, a_addr)).unwrap();
        let row = (alice.identity_id.to_buffer(), alice.address);
        s.confirm_tip_recipient(fx.w.wallet_id(), "a11ce", &row)
            .unwrap();
    }
    for target in [&alice, &rcpt(1, bob.address)] {
        let r = fx.send_res(Src::Account(0), 0, "a11ce", target, 1).await;
        assert_err!(r, E::ShieldedTipPending);
    }
    let a_row = Some((alice.identity_id.to_buffer(), alice.address));
    assert_eq!(fx.confirmed("a11ce").await, a_row);
    let r = fx.send_res(Src::Account(0), 0, "b0b", &bob, 1).await;
    assert!(!matches!(r, Ok(()) | Err(E::ShieldedTipPending)));
    let b_row = Some((bob.identity_id.to_buffer(), bob.address));
    assert_eq!(fx.confirmed("b0b").await, b_row);
}

#[tokio::test]
async fn bind_protects_accounts_with_unresolved_or_damaged_spend_records() {
    let paid = keys_of(2, 0).default_address;
    let fx = TipTestFx::new("tip_bind_drop").await;
    fx.w.bind_shielded(&fx.seed, &[0, 1], &fx.c).await.unwrap();
    let payer = fx.w.shielded_keys.read().await.as_ref().unwrap()[&1].clone();
    let payer_id = SubwalletId::new(fx.w.wallet_id(), 1);
    let rec = pay_rec(&payer, paid);
    let spent = rec.nullifiers[0];
    arm_spend(&mut *fx.c.store().write().await, payer_id, rec);
    let r = fx.w.bind_shielded(&fx.seed, &[0], &fx.c).await;
    assert_err!(
        r,
        E::ShieldedRecoveryKeysRequired {
            account_index: 1,
            ..
        }
    );
    let keys = fx.w.shielded_keys.read().await.clone().unwrap();
    let s = fx.c.store().read().await;
    let ur = unresolved_transfer_recipients(&s, fx.w.wallet_id(), &keys).unwrap();
    drop(s);
    assert_eq!(ur, BTreeSet::from([paid.to_raw_address_bytes()]));
    let mut s = fx.c.store().write().await;
    assert!(s.clear_pending(payer_id, &spent).unwrap());
    drop(s);
    fx.w.bind_shielded(&fx.seed, &[0], &fx.c).await.unwrap();

    let seeded_wallet = |corrupt: bool| async move {
        let w = platform_wallet_with(Arc::new(CapturingPersistence::default())).await;
        let dir = tempfile::tempdir().unwrap();
        let ks = OrchardKeySet::from_seed(&BIND_SEED, Network::Testnet, 1).unwrap();
        let sub1 = SubwalletId::new(w.wallet_id(), 1);
        arm_spend(
            &mut open_file_store(dir.path()),
            sub1,
            pay_rec(&ks.viewing_keys(), paid),
        );
        if corrupt {
            let db = dir.path().join("tree.sqlite");
            let conn = Connection::open(&db).unwrap();
            conn.execute("UPDATE shielded_pending_spends SET anchor = x'00'", [])
                .unwrap();
        }
        (w, coordinator_at(dir.path()), dir)
    };

    let (w2, c2, _d2) = seeded_wallet(false).await;
    let r2 = w2.bind_shielded(&BIND_SEED, &[0], &c2).await;
    assert_err!(
        r2,
        E::ShieldedRecoveryKeysRequired {
            account_index: 1,
            ..
        }
    );
    w2.bind_shielded(&BIND_SEED, &[0, 1], &c2).await.unwrap();

    let (w3, c3, dir3) = seeded_wallet(true).await;
    assert!(c3
        .store()
        .read()
        .await
        .has_unloaded_note_spends(w3.wallet_id()));
    w3.bind_shielded(&BIND_SEED, &[0, 1], &c3).await.unwrap();
    let r3 = w3.bind_shielded(&BIND_SEED, &[0], &c3).await;
    assert_err!(
        r3,
        E::ShieldedRecoveryCorrupted {
            account_index: None,
            ..
        }
    );
    let rows = pending_rows(&dir3.path().join("tree.sqlite"));
    assert_eq!((rows, w3.shielded_account_indices().await), (1, vec![0, 1]));
}

#[tokio::test]
async fn identity_balance_states_and_builder_transfer_recipient_roundtrip() {
    let fx = TipTestFx::new("tip_balance_states").await;
    let missing = Identifier::from([0x01; 32]);
    assert_err!(fx.bal(&missing).await, E::IdentityNotFound(_));
    assert_err!(fx.bal_now(&missing).await, E::IdentityNotFound(_));
    assert_eq!(fx.bal(&fx.id).await.unwrap(), Bal::Unverified);

    fx.prep(&fx.id).await;
    let acct = tip_acct(2).unwrap();
    assert_eq!(
        fx.bal(&fx.id).await.unwrap(),
        Bal::Unavailable { account: acct }
    );

    let scan = fx.c.store().write().await;
    assert_err!(fx.bal_now(&fx.id).await, E::ShieldedBalanceBusy);
    let mut waiting = Box::pin(fx.bal(&fx.id));
    assert!(futures::poll!(&mut waiting).is_pending());
    let adm = fx.c.try_admit_clear().unwrap();
    assert!(fx.c.clear_in_progress());
    drop(scan);
    let busy = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .unwrap();
    assert_err!(busy, E::ShieldedBalanceBusy);
    drop(adm);
    assert!(!fx.c.clear_in_progress());
    assert_eq!(
        fx.bal(&fx.id).await.unwrap(),
        Bal::Unavailable { account: acct }
    );

    let other = add_identity_at_slot(&fx.w, &fx.seed, 0x67, 3).await;
    fx.prep(&other).await;
    {
        let mut s = fx.c.store().write().await;
        for idx in fx.w.shielded_account_indices().await {
            let sub = SubwalletId::new(fx.w.wallet_id(), idx);
            s.set_last_synced_note_index(sub, 0).unwrap();
        }
        let n = ShieldedNote {
            cmx: [1; 32],
            nullifier: [1; 32],
            block_height: 1,
            ..note(1, 4_200, 1)
        };
        s.save_note(SubwalletId::new(fx.w.wallet_id(), acct), &n)
            .unwrap();
    }
    assert_eq!(
        fx.bal(&fx.id).await.unwrap(),
        Bal::Available {
            account: acct,
            credits: 4_200
        }
    );
    let acct3 = tip_acct(3).unwrap();
    assert_eq!(
        fx.bal(&other).await.unwrap(),
        Bal::Available {
            account: acct3,
            credits: 0
        }
    );
    fx.c.try_admit_clear().unwrap().clear().await.unwrap();
    assert!(!fx.c.clear_in_progress());
    assert_eq!(fx.bal(&fx.id).await.unwrap(), Bal::Unverified);

    let keyset = test_keys(1, 0);
    let payer = keyset.viewing_keys();
    let paid = keys_of(2, 0).default_address;
    let to_addr =
        |a: &PaymentAddress| OrchardAddress::from_raw_bytes(&a.to_raw_address_bytes()).unwrap();
    let rho = Option::from(Rho::from_bytes(&[0u8; 32])).unwrap();
    let rseed = Option::from(RandomSeed::from_bytes([1u8; 32], &rho)).unwrap();
    let val = NoteValue::from_raw(12_000_000_000);
    let n = Note::from_parts(payer.default_address, val, rho, rseed)
        .into_option()
        .unwrap();
    let mp = MerklePath::from_parts(
        0,
        [MerkleHashOrchard::empty_leaf(); NOTE_COMMITMENT_TREE_DEPTH],
    );
    let anchor = mp.root(ExtractedNoteCommitment::from(n.commitment()));
    let prover = CachedOrchardProver::new();
    let sp = vec![SpendableNote {
        note: n,
        merkle_path: mp,
    }];
    let (st, _) = build_shielded_transfer_transition(
        sp,
        &to_addr(&paid),
        1_000,
        &to_addr(&payer.default_address),
        &keyset.full_viewing_key,
        &keyset.spend_auth_key,
        anchor,
        &&prover,
        [0u8; 36],
        PlatformVersion::latest(),
    )
    .unwrap();
    let acts = shielded_actions(&st).to_vec();
    assert_eq!(visible_output_cmxs(&acts, &payer).len(), 2);
    let (mut store, dir) = open_store();
    let rec = PendingRedrive {
        activity_id: saved_id(&acts, &payer),
        ..rec_of(0, st, &acts)
    };
    store.arm_redrive(SubwalletId::new(WALLET, 0), rec).unwrap();
    drop(store);
    let keys = BTreeMap::from([(0, payer)]);
    let got = unresolved_transfer_recipients(&open_file_store(dir.path()), WALLET, &keys).unwrap();
    assert_eq!(got, BTreeSet::from([paid.to_raw_address_bytes()]));
}
