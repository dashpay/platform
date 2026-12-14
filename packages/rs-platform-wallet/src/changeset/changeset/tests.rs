use super::*;
use key_wallet::bip32::ChildIndex;

fn contact_account(friend: u8) -> AccountType {
    AccountType::DashpayExternalAccount {
        index: ChildIndex::ZERO,
        user_identity_id: [1; 32],
        friend_identity_id: [friend; 32],
    }
}

fn pool_of(account_type: AccountType) -> AccountAddressPoolEntry {
    AccountAddressPoolEntry {
        account_type,
        pool_type: AddressPoolType::Absent,
        addresses: Vec::new(),
    }
}

/// A merged round applies what the two rounds would in sequence: a later
/// reset drops the earlier round's snapshots of that account, not
/// another account's and not its own round's, and is listed once.
#[test]
fn should_drop_earlier_pool_snapshots_of_an_account_a_later_round_resets() {
    let (replaced, other) = (contact_account(2), contact_account(3));
    let mut merged = PlatformWalletChangeSet {
        account_address_pools: vec![pool_of(replaced), pool_of(other)],
        account_pool_resets: vec![replaced],
        ..Default::default()
    };
    merged.merge(PlatformWalletChangeSet {
        account_address_pools: vec![pool_of(replaced)],
        account_pool_resets: vec![replaced],
        ..Default::default()
    });

    assert_eq!(merged.account_pool_resets, vec![replaced]);
    assert_eq!(
        merged
            .account_address_pools
            .iter()
            .map(|entry| entry.account_type)
            .collect::<Vec<_>>(),
        vec![other, replaced],
        "the earlier snapshot of the reset account is gone, the later one stays"
    );
}

/// The core changeset writes pool rows too: the addresses a gap-limit
/// extension derived and the ones a transaction marked used. A backend
/// applies them after the reset, so an earlier round's rows for the
/// reset account are dropped with its snapshots. Without that they would
/// be written back under the rebuilt account, and the derived-address
/// dedup (first seen wins per index) would even shadow the later round's
/// row at the same index.
#[test]
fn should_drop_earlier_derived_and_used_rows_of_an_account_a_later_round_resets() {
    let (replaced, other) = (contact_account(2), contact_account(3));
    let derived = |account_type, index| {
        let used = stub_marked_used(account_type, AddressPoolType::Absent, index);
        key_wallet_manager::DerivedAddress {
            account_type,
            pool_type: used.pool_type,
            derivation_index: index,
            public_key: dashcore::PublicKey::from_slice(&TEST_PUBKEY_G)
                .expect("generator point is valid"),
            address: used.info.address,
        }
    };
    let core_rows = |index| CoreChangeSet {
        addresses_derived: vec![derived(replaced, index), derived(other, index)],
        addresses_marked_used: vec![
            stub_marked_used(replaced, AddressPoolType::Absent, index),
            stub_marked_used(other, AddressPoolType::Absent, index),
        ],
        ..CoreChangeSet::default()
    };
    let mut merged = PlatformWalletChangeSet {
        core: Some(core_rows(0)),
        ..Default::default()
    };
    merged.merge(PlatformWalletChangeSet {
        core: Some(core_rows(1)),
        account_pool_resets: vec![replaced],
        ..Default::default()
    });

    let core = merged.core.expect("the core rows of both rounds");
    assert_eq!(
        core.addresses_derived
            .iter()
            .map(|derived| (derived.account_type, derived.derivation_index))
            .collect::<Vec<_>>(),
        vec![(other, 0), (replaced, 1), (other, 1)],
        "only the reset account's earlier derived row is gone"
    );
    assert_eq!(
        core.addresses_marked_used
            .iter()
            .map(|used| (used.account_type, used.info.index))
            .collect::<Vec<_>>(),
        vec![(other, 0), (replaced, 1), (other, 1)],
        "only the reset account's earlier used row is gone"
    );
}

#[test]
fn should_not_count_a_round_that_only_resets_a_pool_as_empty() {
    let round = PlatformWalletChangeSet {
        account_pool_resets: vec![contact_account(2)],
        ..Default::default()
    };
    assert!(!round.is_empty());
}

fn identity_entry_with_contested(id: Identifier, labels: &[&str]) -> IdentityEntry {
    IdentityEntry {
        id,
        balance: 0,
        revision: 0,
        identity_index: None,
        last_updated_balance_block_time: None,
        last_synced_keys_block_time: None,
        dpns_names: Vec::new(),
        contested_dpns_names: labels.iter().map(|label| (*label).to_owned()).collect(),
        status: IdentityStatus::Unknown,
        wallet_id: None,
        dashpay_profile: None,
        dashpay_payments: BTreeMap::new(),
        contact_profiles: BTreeMap::new(),
        ignored_senders: BTreeSet::new(),
    }
}

/// A later key entry without a derivation breadcrumb keeps the earlier
/// one's and takes the rest; one with a breadcrumb replaces it whole.
#[test]
fn should_keep_an_earlier_breadcrumb_when_a_later_key_entry_has_none() {
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    let id = Identifier::from([0x54; 32]);
    let entry = |disabled_at: Option<u64>, key_index: Option<u32>| IdentityKeyEntry {
        identity_id: id,
        key_id: 3,
        public_key: IdentityPublicKeyV0 {
            id: 3,
            disabled_at,
            ..Default::default()
        }
        .into(),
        public_key_hash: [3; 20],
        wallet_id: key_index.map(|_| [9; 32]),
        derivation_indices: key_index.map(|key_index| IdentityKeyDerivationIndices {
            identity_index: 0,
            key_index,
        }),
    };
    let changeset = |entry: IdentityKeyEntry| {
        let mut cs = IdentityKeysChangeSet::default();
        cs.upserts.insert((id, 3), entry);
        cs
    };

    let mut merged = changeset(entry(None, Some(3)));
    merged.merge(changeset(entry(Some(7), None)));
    assert_eq!(merged.upserts[&(id, 3)], entry(Some(7), Some(3)));

    merged.merge(changeset(entry(Some(8), Some(4))));
    assert_eq!(merged.upserts[&(id, 3)], entry(Some(8), Some(4)));

    // Nothing to keep: the later entry stands as it is.
    let mut merged = changeset(entry(None, None));
    merged.merge(changeset(entry(Some(9), None)));
    assert_eq!(merged.upserts[&(id, 3)], entry(Some(9), None));
}

/// A later entry without a breadcrumb takes the earlier one's only for
/// the same public key (data and hash) in the same wallet scope or none:
/// a replacement key under the same row id, or an entry scoped to
/// another wallet, stands as it is.
#[test]
fn should_lend_a_breadcrumb_only_to_the_same_public_key_in_the_same_scope() {
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    let id = Identifier::from([0x55; 32]);
    let entry = |byte: u8, hash: u8, wallet_id: Option<[u8; 32]>, key_index: Option<u32>| {
        IdentityKeyEntry {
            identity_id: id,
            key_id: 3,
            public_key: IdentityPublicKeyV0 {
                id: 3,
                data: vec![byte; 33].into(),
                ..Default::default()
            }
            .into(),
            public_key_hash: [hash; 20],
            wallet_id,
            derivation_indices: key_index.map(|key_index| IdentityKeyDerivationIndices {
                identity_index: 0,
                key_index,
            }),
        }
    };
    let merged = |later: IdentityKeyEntry| {
        let mut cs = IdentityKeysChangeSet::default();
        cs.upserts
            .insert((id, 3), entry(1, 1, Some([9; 32]), Some(3)));
        let mut next = IdentityKeysChangeSet::default();
        next.upserts.insert((id, 3), later);
        cs.merge(next);
        cs.upserts[&(id, 3)].clone()
    };

    for later in [entry(1, 1, None, None), entry(1, 1, Some([9; 32]), None)] {
        assert_eq!(merged(later), entry(1, 1, Some([9; 32]), Some(3)));
    }
    for later in [
        // A replacement key: other data, other hash.
        entry(2, 2, None, None),
        // The same hash over other data.
        entry(2, 1, None, None),
        // The same data with another hash.
        entry(1, 2, None, None),
        // Another wallet's scope.
        entry(1, 1, Some([8; 32]), None),
    ] {
        assert_eq!(merged(later.clone()), later);
    }
}

#[test]
fn should_merge_balance_and_watermark_under_the_same_revision_gate() {
    let id = Identifier::from([0x53; 32]);
    for revision in [6, 7, 8] {
        let mut old = identity_entry_with_contested(id, &[]);
        old.revision = 7;
        old.balance = 100;
        old.last_updated_balance_block_time = Some(BlockTime::new(10, 42, 1000));
        let mut incoming = old.clone();
        incoming.revision = revision;
        incoming.balance = 200;
        incoming.last_updated_balance_block_time = Some(BlockTime::new(20, 50, 2000));
        let expected = if revision >= 7 {
            incoming.clone()
        } else {
            old.clone()
        };
        let mut changes = IdentityChangeSet::default();
        changes.identities.insert(id, old);
        let mut later = IdentityChangeSet::default();
        later.identities.insert(id, incoming);
        changes.merge(later);
        let merged = &changes.identities[&id];
        assert_eq!(merged.balance, expected.balance);
        assert_eq!(merged.revision, expected.revision);
        assert_eq!(
            merged.last_updated_balance_block_time,
            expected.last_updated_balance_block_time
        );
    }
}

#[test]
fn test_empty_changeset() {
    let cs = PlatformWalletChangeSet::default();
    assert!(cs.is_empty());
}

/// The `shielded` slot is a field in every feature combination, so a
/// downstream crate can destructure the changeset exhaustively without
/// being able to `cfg` on *this* crate's features. Naming the field here
/// stops compiling the moment someone re-gates it — far cheaper than the
/// E0027 that re-gating inflicts on downstream destructures.
#[test]
fn shielded_slot_exists_in_every_feature_configuration() {
    let mut cs = PlatformWalletChangeSet {
        shielded: Default::default(),
        ..Default::default()
    };
    assert!(cs.is_empty());

    cs.merge(PlatformWalletChangeSet::default());
    assert!(cs.is_empty());
}

#[cfg(all(feature = "serde", not(feature = "shielded")))]
#[test]
fn feature_off_serde_omits_inert_shielded_slot() {
    let value =
        serde_json::to_value(PlatformWalletChangeSet::default()).expect("changeset serializes");

    assert!(!value
        .as_object()
        .expect("changeset serializes as an object")
        .contains_key("shielded"));
}

/// Asset-lock merge is last-write-wins EXCEPT for the Consumed
/// terminal: when the wallet-event adapter's batched drain folds a
/// stale reconstruction/enrichment snapshot after (or before) the
/// live flow's consumption write, the fold must never regress
/// Consumed — while Consumed itself must still land over anything.
#[test]
fn asset_lock_merge_never_regresses_consumed() {
    use key_wallet::wallet::managed_wallet_info::asset_lock_builder::AssetLockFundingType;

    let outpoint = OutPoint {
        txid: Txid::from_byte_array([0x61; 32]),
        vout: 0,
    };
    let entry_with = |status: AssetLockStatus| AssetLockEntry {
        operation_id: None,
        shielded_recipient: None,
        identity_recipient: None,
        out_point: outpoint,
        transaction: Transaction {
            version: 3,
            lock_time: 0,
            input: vec![],
            output: vec![],
            special_transaction_payload: None,
        },
        account_index: 0,
        funding_type: AssetLockFundingType::IdentityRegistration,
        identity_index: 0,
        amount_duffs: 1,
        status,
        proof: None,
    };
    let cs_with = |status: AssetLockStatus| {
        let mut cs = AssetLockChangeSet::default();
        cs.asset_locks.insert(outpoint, entry_with(status));
        cs
    };

    let mut certified = cs_with(AssetLockStatus::Consumed);
    certified.merge(cs_with(AssetLockStatus::DrainCompleted));
    certified.merge(cs_with(AssetLockStatus::Consumed));
    certified.merge(cs_with(AssetLockStatus::Broadcast));
    let mut removal = AssetLockChangeSet::default();
    removal.removed.insert(outpoint);
    certified.merge(removal);
    assert_eq!(
        certified.asset_locks[&outpoint].status,
        AssetLockStatus::DrainCompleted
    );
    assert!(!certified.removed.contains(&outpoint));

    // Stale recovery snapshot folded AFTER the consumption write.
    let mut folded = cs_with(AssetLockStatus::Consumed);
    folded.merge(cs_with(AssetLockStatus::RecoveredFromChain));
    assert_eq!(
        folded.asset_locks[&outpoint].status,
        AssetLockStatus::Consumed,
        "a non-Consumed snapshot must not replace the Consumed terminal"
    );

    // A conflicting operation cannot replace the lifecycle.
    let mut original = cs_with(AssetLockStatus::Broadcast);
    original
        .asset_locks
        .get_mut(&outpoint)
        .unwrap()
        .operation_id = Some([42; 16]);
    let mut conflicting = cs_with(AssetLockStatus::Consumed);
    conflicting
        .asset_locks
        .get_mut(&outpoint)
        .unwrap()
        .operation_id = Some([43; 16]);
    let expected = original.clone();
    original.merge(conflicting);
    assert_eq!(original.asset_locks, expected.asset_locks);

    // The legitimate direction still lands.
    let mut folded = cs_with(AssetLockStatus::RecoveredFromChain);
    folded.merge(cs_with(AssetLockStatus::Consumed));
    assert_eq!(
        folded.asset_locks[&outpoint].status,
        AssetLockStatus::Consumed
    );

    // The recorded shielded recipient survives a later snapshot without
    // one (reconstruction, a status advance) and vetoes a conflicting one.
    let recipient = [0x71u8; SHIELDED_RECIPIENT_SIZE];
    let mut recorded = cs_with(AssetLockStatus::Broadcast);
    recorded
        .asset_locks
        .get_mut(&outpoint)
        .unwrap()
        .shielded_recipient = Some(recipient);
    recorded.merge(cs_with(AssetLockStatus::RecoveredFromChain));
    assert_eq!(
        recorded.asset_locks[&outpoint].shielded_recipient,
        Some(recipient)
    );
    assert_eq!(
        recorded.asset_locks[&outpoint].status,
        AssetLockStatus::RecoveredFromChain
    );
    let mut redirected = cs_with(AssetLockStatus::ChainLocked);
    redirected
        .asset_locks
        .get_mut(&outpoint)
        .unwrap()
        .shielded_recipient = Some([0x72; SHIELDED_RECIPIENT_SIZE]);
    let expected = recorded.clone();
    recorded.merge(redirected);
    assert_eq!(recorded.asset_locks, expected.asset_locks);

    // The recorded identity recipient of an unbound top-up behaves the
    // same: kept through a snapshot without one, a conflicting one vetoed.
    let identity = Identifier::from([0x73u8; 32]);
    let mut recorded = cs_with(AssetLockStatus::Broadcast);
    recorded
        .asset_locks
        .get_mut(&outpoint)
        .unwrap()
        .identity_recipient = Some(identity);
    recorded.merge(cs_with(AssetLockStatus::RecoveredFromChain));
    assert_eq!(
        recorded.asset_locks[&outpoint].identity_recipient,
        Some(identity)
    );
    assert_eq!(
        recorded.asset_locks[&outpoint].status,
        AssetLockStatus::RecoveredFromChain
    );
    let mut redirected = cs_with(AssetLockStatus::ChainLocked);
    redirected
        .asset_locks
        .get_mut(&outpoint)
        .unwrap()
        .identity_recipient = Some(Identifier::from([0x74u8; 32]));
    let expected = recorded.clone();
    recorded.merge(redirected);
    assert_eq!(recorded.asset_locks, expected.asset_locks);

    // Non-terminal transitions stay last-write-wins in both
    // directions (live advances overwrite RecoveredFromChain, and
    // enrichment overwrites Broadcast).
    let mut folded = cs_with(AssetLockStatus::RecoveredFromChain);
    folded.merge(cs_with(AssetLockStatus::ChainLocked));
    assert_eq!(
        folded.asset_locks[&outpoint].status,
        AssetLockStatus::ChainLocked
    );
    let mut folded = cs_with(AssetLockStatus::Broadcast);
    folded.merge(cs_with(AssetLockStatus::RecoveredFromChain));
    assert_eq!(
        folded.asset_locks[&outpoint].status,
        AssetLockStatus::RecoveredFromChain
    );

    // Tombstones obey the same terminal rule. A removal folded
    // after a Consumed entry is dropped…
    let removal = || {
        let mut cs = AssetLockChangeSet::default();
        cs.removed.insert(outpoint);
        cs
    };
    let mut folded = cs_with(AssetLockStatus::Consumed);
    folded.merge(removal());
    assert!(
        folded.removed.is_empty(),
        "a tombstone must not survive over a Consumed entry"
    );
    // …a Consumed entry folded after a tombstone clears it…
    let mut folded = removal();
    folded.merge(cs_with(AssetLockStatus::Consumed));
    assert!(folded.removed.is_empty());
    assert_eq!(
        folded.asset_locks[&outpoint].status,
        AssetLockStatus::Consumed
    );
    // …and a legitimate removal (rejected Built row, or a sweep of the
    // funding tx) still folds — taking the now-dead upsert with it, so
    // no store ever sees an upsert/tombstone pair whose outcome would
    // hinge on which it applies first.
    let mut folded = cs_with(AssetLockStatus::Built);
    folded.merge(removal());
    assert!(folded.removed.contains(&outpoint));
    assert!(
        !folded.asset_locks.contains_key(&outpoint),
        "a tombstone folding in must not leave the dead upsert beside it"
    );

    // The coalesced sweep-then-chainlocked-reinstatement fold: the
    // sweep removes the tracked entry and contributes a tombstone, then
    // the reinstating record re-inserts through reconstruction at a
    // non-Consumed status — in the SAME drain. The accepted upsert must
    // cancel the earlier tombstone (the asset-lock mirror of
    // `CoreChangeSet::merge`'s reinstated-txid retraction); otherwise
    // SQLite — upserts before removals — deletes the row it just
    // reinstated while the in-memory wallet keeps it, and the durable
    // tracked lock is gone after restart even though its funding
    // transaction survived.
    let mut folded = removal();
    folded.merge(cs_with(AssetLockStatus::RecoveredFromChain));
    assert!(
        folded.removed.is_empty(),
        "a reinstating reconstruction must cancel the folded sweep tombstone"
    );
    assert_eq!(
        folded.asset_locks[&outpoint].status,
        AssetLockStatus::RecoveredFromChain
    );
}

#[test]
fn contested_dpns_merge_replaces_canonical_snapshot_and_allows_empty() {
    let id = Identifier::from([0x51; 32]);
    let mut changes = IdentityChangeSet::default();
    changes
        .identities
        .insert(id, identity_entry_with_contested(id, &["old", "retained"]));

    let mut refreshed = IdentityChangeSet::default();
    refreshed
        .identities
        .insert(id, identity_entry_with_contested(id, &["retained", "new"]));
    changes.merge(refreshed);
    assert_eq!(
        changes.identities[&id].contested_dpns_names,
        ["retained", "new"]
    );

    let mut resolved = IdentityChangeSet::default();
    resolved
        .identities
        .insert(id, identity_entry_with_contested(id, &[]));
    changes.merge(resolved);
    assert!(changes.identities[&id].contested_dpns_names.is_empty());
}

fn identity_entry_with_names(id: Identifier, labels: &[&str]) -> IdentityEntry {
    let mut entry = identity_entry_with_contested(id, &[]);
    entry.dpns_names = labels
        .iter()
        .map(|label| DpnsNameInfo {
            label: (*label).to_owned(),
            acquired_at: None,
        })
        .collect();
    entry
}

/// DPNS names merge last-write-wins wholesale (same policy as
/// contested names): a sold/transferred name must be able to LEAVE
/// the list, including via an empty snapshot. Guards the 2026-08
/// change away from append-only-by-label, which made departure
/// impossible.
#[test]
fn dpns_names_merge_replaces_canonical_snapshot_and_allows_empty() {
    let id = Identifier::from([0x52; 32]);
    let mut changes = IdentityChangeSet::default();
    changes
        .identities
        .insert(id, identity_entry_with_names(id, &["sold", "kept"]));

    let mut refreshed = IdentityChangeSet::default();
    refreshed
        .identities
        .insert(id, identity_entry_with_names(id, &["kept", "bought"]));
    changes.merge(refreshed);
    let labels: Vec<&str> = changes.identities[&id]
        .dpns_names
        .iter()
        .map(|n| n.label.as_str())
        .collect();
    assert_eq!(labels, ["kept", "bought"]);

    let mut emptied = IdentityChangeSet::default();
    emptied
        .identities
        .insert(id, identity_entry_with_names(id, &[]));
    changes.merge(emptied);
    assert!(changes.identities[&id].dpns_names.is_empty());
}

/// Marketplace name-state rows merge LWW per document id, with
/// tombstones accumulating independently (insert-XOR-tombstone per
/// mutation round, applied inserts-then-deletes downstream).
#[test]
fn dpns_name_state_merge_is_lww_per_document_with_tombstones() {
    let doc = Identifier::from([0x61; 32]);
    let other_doc = Identifier::from([0x62; 32]);
    let identity = Identifier::from([0x63; 32]);
    let buyer = Identifier::from([0x64; 32]);
    let entry = |price: Option<Credits>, status: DpnsNameSaleStatus| DpnsNameStateEntry {
        document_id: doc,
        wallet_identity_id: identity,
        label: "Alice".into(),
        normalized_label: "a11ce".into(),
        normalized_parent_domain_name: "dash".into(),
        price,
        status,
        created_at_ms: Some(1),
        updated_at_ms: None,
        transferred_at_ms: None,
        last_synced_at_ms: 2,
    };

    let mut cs = DpnsNameStateChangeSet::default();
    assert!(cs.is_empty());
    cs.names
        .insert(doc, entry(Some(5_000), DpnsNameSaleStatus::Owned));

    let mut sold = DpnsNameStateChangeSet::default();
    sold.names
        .insert(doc, entry(None, DpnsNameSaleStatus::Sold { to: buyer }));
    sold.removed.insert(other_doc);
    cs.merge(sold);

    assert_eq!(cs.names[&doc].price, None);
    assert_eq!(
        cs.names[&doc].status,
        DpnsNameSaleStatus::Sold { to: buyer }
    );
    assert!(cs.removed.contains(&other_doc));
    assert!(!cs.is_empty());

    // Tombstone AFTER an upsert: the later remove wins and the
    // superseded upsert does not linger in `names`.
    let mut upsert_then_remove = DpnsNameStateChangeSet::default();
    upsert_then_remove
        .names
        .insert(doc, entry(Some(1), DpnsNameSaleStatus::Owned));
    let mut tombstone = DpnsNameStateChangeSet::default();
    tombstone.removed.insert(doc);
    upsert_then_remove.merge(tombstone);
    assert!(!upsert_then_remove.names.contains_key(&doc));
    assert!(upsert_then_remove.removed.contains(&doc));

    // Upsert AFTER a tombstone (a name re-acquired later): the newer
    // upsert wins and the stale tombstone is dropped. Without the
    // eviction this row would be silently deleted, because the
    // sqlite writer applies inserts before deletes.
    let mut remove_then_upsert = DpnsNameStateChangeSet::default();
    remove_then_upsert.removed.insert(doc);
    let mut reacquired = DpnsNameStateChangeSet::default();
    reacquired
        .names
        .insert(doc, entry(Some(7), DpnsNameSaleStatus::Owned));
    remove_then_upsert.merge(reacquired);
    assert!(!remove_then_upsert.removed.contains(&doc));
    assert_eq!(remove_then_upsert.names[&doc].price, Some(7));

    // Replaying the same round is idempotent.
    let mut replayed = remove_then_upsert.clone();
    replayed.merge(remove_then_upsert.clone());
    assert_eq!(replayed.names, remove_then_upsert.names);
    assert_eq!(replayed.removed, remove_then_upsert.removed);
}

/// The deferred contact-crypto queue rides the changeset as add/clear
/// deltas: a pending enqueue OR a pending clear must mark the changeset
/// non-empty (so the persist round isn't skipped and the queue survives a
/// restart), merge extends both delta vecs, and the dedup key ignores the
/// (secret-free) payload + timestamp but distinguishes the op kind.
#[test]
fn pending_contact_crypto_queue_deltas_merge_and_dedup_key() {
    let owner = Identifier::from([0x11; 32]);
    let contact = Identifier::from([0x22; 32]);

    let receiving = PendingContactCrypto {
        owner_identity_id: owner,
        contact_id: contact,
        op: PendingContactCryptoOp::RegisterReceiving,
        enqueued_at_ms: 0,
    };
    let external = PendingContactCrypto {
        owner_identity_id: owner,
        contact_id: contact,
        op: PendingContactCryptoOp::RegisterExternal {
            encrypted_public_key: vec![1, 2, 3],
            our_decryption_key_index: 4,
            contact_encryption_key_index: 5,
        },
        enqueued_at_ms: 7,
    };

    // A pending enqueue marks the changeset non-empty.
    let mut cs = PlatformWalletChangeSet {
        pending_contact_crypto_added: vec![receiving.clone()],
        ..Default::default()
    };
    assert!(
        !cs.is_empty(),
        "a pending enqueue must mark the changeset non-empty"
    );

    // A clear-only changeset is also non-empty (the removal must persist).
    let clear_only = PlatformWalletChangeSet {
        pending_contact_crypto_cleared: vec![external.key()],
        ..Default::default()
    };
    assert!(
        !clear_only.is_empty(),
        "a pending clear must mark the changeset non-empty"
    );

    // merge extends both delta vecs.
    cs.merge(PlatformWalletChangeSet {
        pending_contact_crypto_added: vec![external.clone()],
        pending_contact_crypto_cleared: vec![receiving.key()],
        ..Default::default()
    });
    assert_eq!(cs.pending_contact_crypto_added.len(), 2);
    assert_eq!(cs.pending_contact_crypto_cleared.len(), 1);

    // Dedup key ignores the payload + timestamp but distinguishes kind.
    let external_other_payload = PendingContactCrypto {
        owner_identity_id: owner,
        contact_id: contact,
        op: PendingContactCryptoOp::RegisterExternal {
            encrypted_public_key: vec![9, 9],
            our_decryption_key_index: 4,
            contact_encryption_key_index: 5,
        },
        enqueued_at_ms: 999,
    };
    assert_eq!(
        external.key(),
        external_other_payload.key(),
        "same (owner, contact, kind) → same dedup key regardless of payload/timestamp"
    );
    assert_ne!(
        receiving.key(),
        external.key(),
        "different op kind → different dedup key"
    );
}

/// `upsert_pending_contact_crypto` keeps at most one entry per
/// `(owner, contact, kind)`: a duplicate kind replaces in place (latest
/// payload + timestamp win, no growth), while a different kind is a new
/// entry.
#[test]
fn upsert_pending_contact_crypto_dedups_by_key_latest_wins() {
    let owner = Identifier::from([1u8; 32]);
    let contact = Identifier::from([2u8; 32]);
    let mut q: Vec<PendingContactCrypto> = Vec::new();

    let recv = PendingContactCrypto {
        owner_identity_id: owner,
        contact_id: contact,
        op: PendingContactCryptoOp::RegisterReceiving,
        enqueued_at_ms: 1,
    };
    upsert_pending_contact_crypto(&mut q, recv.clone());
    upsert_pending_contact_crypto(&mut q, recv);
    assert_eq!(
        q.len(),
        1,
        "re-enqueuing the same kind must not grow the queue"
    );

    // A different kind is a separate entry.
    upsert_pending_contact_crypto(
        &mut q,
        PendingContactCrypto {
            owner_identity_id: owner,
            contact_id: contact,
            op: PendingContactCryptoOp::RegisterExternal {
                encrypted_public_key: vec![1],
                our_decryption_key_index: 0,
                contact_encryption_key_index: 0,
            },
            enqueued_at_ms: 2,
        },
    );
    assert_eq!(q.len(), 2);

    // Same key, newer payload → replaced in place (latest wins, no growth).
    upsert_pending_contact_crypto(
        &mut q,
        PendingContactCrypto {
            owner_identity_id: owner,
            contact_id: contact,
            op: PendingContactCryptoOp::RegisterExternal {
                encrypted_public_key: vec![9, 9],
                our_decryption_key_index: 0,
                contact_encryption_key_index: 0,
            },
            enqueued_at_ms: 3,
        },
    );
    assert_eq!(q.len(), 2, "replacing must not grow the queue");
    let stored = q
        .iter()
        .find(|e| e.op.kind() == PendingContactCryptoKind::RegisterExternal)
        .expect("external entry present");
    assert_eq!(stored.enqueued_at_ms, 3, "latest timestamp wins");
    match &stored.op {
        PendingContactCryptoOp::RegisterExternal {
            encrypted_public_key,
            ..
        } => assert_eq!(encrypted_public_key, &vec![9, 9], "latest payload wins"),
        _ => panic!("expected RegisterExternal"),
    }
}

#[test]
fn test_platform_address_changeset_merge() {
    let wallet_id: WalletId = [9u8; 32];
    let addr1 = PlatformP2PKHAddress::new([1u8; 20]);
    let addr2 = PlatformP2PKHAddress::new([2u8; 20]);

    let funds = |balance, nonce| AddressFunds {
        balance,
        nonce,
        as_of_height: 0,
    };
    let entry = |address_index, address, funds| PlatformAddressBalanceEntry {
        wallet_id,
        account_index: 0,
        address_index,
        address,
        funds,
    };

    let mut a = PlatformAddressChangeSet::default();
    a.addresses.push(entry(0, addr1, funds(100, 1)));

    let mut b = PlatformAddressChangeSet::default();
    b.addresses.push(entry(0, addr1, funds(200, 2)));
    b.addresses.push(entry(1, addr2, funds(50, 3)));

    a.merge(b);
    // Append-only: three entries total; apply-time "last wins" is
    // what gives `addr1 → funds(200, 2)` on replay.
    assert_eq!(a.addresses.len(), 3);
    assert_eq!(a.addresses[0], entry(0, addr1, funds(100, 1)));
    assert_eq!(a.addresses[1], entry(0, addr1, funds(200, 2)));
    assert_eq!(a.addresses[2], entry(1, addr2, funds(50, 3)));
}

/// The sync cursor of the later changeset stands, part by part, also when a part is
/// lower than the earlier one or zero: a zero timestamp says a scan is owed, and a
/// store that merged it away would never write it. A part the later changeset does not
/// carry keeps the earlier one.
#[test]
fn should_let_the_later_sync_cursor_stand_part_by_part() {
    let cursor = |height, timestamp, recent_block| PlatformAddressChangeSet {
        sync_height: height,
        sync_timestamp: timestamp,
        last_known_recent_block: recent_block,
        ..Default::default()
    };
    let parts = |changeset: &PlatformAddressChangeSet| {
        (
            changeset.sync_height,
            changeset.sync_timestamp,
            changeset.last_known_recent_block,
        )
    };

    let mut merged = cursor(Some(1101), Some(1_700_000_100), Some(1100));
    merged.merge(cursor(Some(1001), Some(0), Some(0)));
    assert_eq!(parts(&merged), (Some(1001), Some(0), Some(0)));

    merged.merge(cursor(None, Some(1_700_000_200), None));
    assert_eq!(parts(&merged), (Some(1001), Some(1_700_000_200), Some(0)));

    merged.merge(PlatformAddressChangeSet::default());
    assert_eq!(parts(&merged), (Some(1001), Some(1_700_000_200), Some(0)));
}

#[test]
fn test_token_balance_changeset_merge() {
    let identity_a = Identifier::from([1u8; 32]);
    let identity_b = Identifier::from([2u8; 32]);
    let token_x = Identifier::from([10u8; 32]);
    let token_y = Identifier::from([11u8; 32]);

    let mut a = TokenBalanceChangeSet::default();
    a.balances.insert((identity_a, token_x), 100);
    a.removed_balances.insert((identity_a, token_y));

    let mut b = TokenBalanceChangeSet::default();
    // Same identity/token — last-write-wins on balances.
    b.balances.insert((identity_a, token_x), 200);
    // New identity.
    b.balances.insert((identity_b, token_x), 50);
    // Tombstone propagates as set union.
    b.removed_balances.insert((identity_b, token_y));

    a.merge(b);

    assert_eq!(a.balances.get(&(identity_a, token_x)), Some(&200));
    assert_eq!(a.balances.get(&(identity_b, token_x)), Some(&50));
    assert!(a.removed_balances.contains(&(identity_a, token_y)));
    assert!(a.removed_balances.contains(&(identity_b, token_y)));
}

fn ignore_key() -> (Identifier, Identifier) {
    (Identifier::from([0xAA; 32]), Identifier::from([0xBB; 32]))
}

/// ignore → un-ignore for the same key resolves to exactly "un-ignored":
/// the newer un-ignore cancels the older ignore, so the key lands in
/// `unignored` only and never in `ignored`. Without cancellation the key
/// would sit in both sets and apply (inserts before removes) would drop
/// the block.
#[test]
fn contact_merge_ignore_then_unignore_last_write_wins() {
    let key = ignore_key();

    let mut base = ContactChangeSet {
        ignored: BTreeSet::from([key]),
        ..Default::default()
    };
    let newer = ContactChangeSet {
        unignored: BTreeSet::from([key]),
        ..Default::default()
    };

    base.merge(newer);

    assert!(
        !base.ignored.contains(&key),
        "the newer un-ignore must clear the older ignore"
    );
    assert!(base.unignored.contains(&key), "the key ends up un-ignored");
    assert_eq!(base.ignored.len(), 0);
    assert_eq!(base.unignored.len(), 1);
}

/// un-ignore → re-ignore for the same key resolves to exactly "ignored":
/// the newer ignore cancels the older un-ignore (the F4 case — a
/// transient-flush re-merge of an un-ignore followed by a re-ignore must
/// keep the sender blocked).
#[test]
fn contact_merge_unignore_then_ignore_last_write_wins() {
    let key = ignore_key();

    let mut base = ContactChangeSet {
        unignored: BTreeSet::from([key]),
        ..Default::default()
    };
    let newer = ContactChangeSet {
        ignored: BTreeSet::from([key]),
        ..Default::default()
    };

    base.merge(newer);

    assert!(
        base.ignored.contains(&key),
        "the newer re-ignore must win over the older un-ignore"
    );
    assert!(
        !base.unignored.contains(&key),
        "the newer re-ignore must clear the older un-ignore"
    );
    assert_eq!(base.ignored.len(), 1);
    assert_eq!(base.unignored.len(), 0);
}

/// Cancellation is per key: an un-ignore of one sender must not disturb a
/// separate sender's ignore carried in the same merge.
#[test]
fn contact_merge_ignore_cancellation_is_per_key() {
    let blocked = (Identifier::from([1u8; 32]), Identifier::from([2u8; 32]));
    let unblocked = (Identifier::from([1u8; 32]), Identifier::from([3u8; 32]));

    let mut base = ContactChangeSet {
        ignored: BTreeSet::from([blocked, unblocked]),
        ..Default::default()
    };
    let newer = ContactChangeSet {
        unignored: BTreeSet::from([unblocked]),
        ..Default::default()
    };

    base.merge(newer);

    assert!(
        base.ignored.contains(&blocked),
        "untouched sender stays ignored"
    );
    assert!(!base.ignored.contains(&unblocked));
    assert!(base.unignored.contains(&unblocked));
}

fn sent_key() -> SentContactRequestKey {
    SentContactRequestKey {
        owner_id: Identifier::from([1u8; 32]),
        recipient_id: Identifier::from([2u8; 32]),
    }
}

fn sent_entry() -> ContactRequestEntry {
    ContactRequestEntry {
        request: ContactRequest::new(
            Identifier::from([1u8; 32]),
            Identifier::from([2u8; 32]),
            0,
            0,
            0,
            vec![0u8; 96],
            100_000,
            0,
        ),
    }
}

/// remove-sent → re-send for the same key resolves to exactly "sent": the
/// newer insert cancels the older tombstone, so the re-send survives apply
/// (which runs inserts before removes).
#[test]
fn contact_merge_remove_sent_then_resend_last_write_wins() {
    let key = sent_key();

    let mut base = ContactChangeSet {
        removed_sent: BTreeSet::from([key]),
        ..Default::default()
    };
    let mut newer = ContactChangeSet::default();
    newer.sent_requests.insert(key, sent_entry());

    base.merge(newer);

    assert!(
        base.sent_requests.contains_key(&key),
        "the newer re-send must win over the older tombstone"
    );
    assert!(
        !base.removed_sent.contains(&key),
        "the newer re-send must clear the older tombstone"
    );
}

/// send → remove-sent for the same key resolves to exactly "removed": the
/// newer tombstone cancels the older insert.
#[test]
fn contact_merge_send_then_remove_sent_last_write_wins() {
    let key = sent_key();

    let mut base = ContactChangeSet::default();
    base.sent_requests.insert(key, sent_entry());
    let newer = ContactChangeSet {
        removed_sent: BTreeSet::from([key]),
        ..Default::default()
    };

    base.merge(newer);

    assert!(
        !base.sent_requests.contains_key(&key),
        "the newer tombstone must clear the older insert"
    );
    assert!(base.removed_sent.contains(&key));
}

/// Same last-write-wins reconciliation for the incoming pair
/// (`incoming_requests` vs `removed_incoming`).
#[test]
fn contact_merge_incoming_insert_vs_tombstone_last_write_wins() {
    let key = ReceivedContactRequestKey {
        owner_id: Identifier::from([2u8; 32]),
        sender_id: Identifier::from([1u8; 32]),
    };
    let entry = ContactRequestEntry {
        request: ContactRequest::new(
            Identifier::from([1u8; 32]),
            Identifier::from([2u8; 32]),
            0,
            0,
            0,
            vec![0u8; 96],
            100_000,
            0,
        ),
    };

    // tombstone then re-insert → insert wins.
    let mut base = ContactChangeSet {
        removed_incoming: BTreeSet::from([key]),
        ..Default::default()
    };
    let mut newer = ContactChangeSet::default();
    newer.incoming_requests.insert(key, entry.clone());
    base.merge(newer);
    assert!(base.incoming_requests.contains_key(&key));
    assert!(!base.removed_incoming.contains(&key));

    // insert then tombstone → tombstone wins.
    let mut base = ContactChangeSet::default();
    base.incoming_requests.insert(key, entry);
    let newer = ContactChangeSet {
        removed_incoming: BTreeSet::from([key]),
        ..Default::default()
    };
    base.merge(newer);
    assert!(!base.incoming_requests.contains_key(&key));
    assert!(base.removed_incoming.contains(&key));
}

#[test]
fn test_take_empty_changeset() {
    let mut cs = PlatformWalletChangeSet::default();
    assert!(cs.take().is_none());
}

#[test]
fn test_take_non_empty_changeset() {
    let mut cs = PlatformWalletChangeSet {
        asset_locks: Some(AssetLockChangeSet {
            asset_locks: {
                let mut m = BTreeMap::new();
                m.insert(
                    OutPoint::default(),
                    AssetLockEntry {
                        operation_id: None,
                        shielded_recipient: None,
                        identity_recipient: None,
                        out_point: OutPoint::default(),
                        transaction: Transaction {
                            version: 3,
                            lock_time: 0,
                            input: vec![],
                            output: vec![],
                            special_transaction_payload: None,
                        },
                        account_index: 0,
                        funding_type: AssetLockFundingType::IdentityRegistration,
                        identity_index: 0,
                        amount_duffs: 1000,
                        status: AssetLockStatus::Built,
                        proof: None,
                    },
                );
                m
            },
            removed: Default::default(),
        }),
        ..Default::default()
    };
    let taken = cs.take();
    assert!(taken.is_some());
    assert!(cs.is_empty());
}

/// Compressed encoding of the secp256k1 generator point — a
/// well-known valid public key for stubbing `AddressInfo`s.
const TEST_PUBKEY_G: [u8; 33] = [
    0x02, 0x79, 0xbe, 0x66, 0x7e, 0xf9, 0xdc, 0xbb, 0xac, 0x55, 0xa0, 0x62, 0x95, 0xce, 0x87, 0x0b,
    0x07, 0x02, 0x9b, 0xfc, 0xdb, 0x2d, 0xce, 0x28, 0xd9, 0x59, 0xf2, 0x81, 0x5b, 0x16, 0xf8, 0x17,
    0x98,
];

/// Stub a marked-used entry at `(account_type, pool_type, index)`.
/// Tests only exercise the dedup key, not address↔pubkey
/// consistency.
fn stub_marked_used(
    account_type: AccountType,
    pool_type: AddressPoolType,
    index: u32,
) -> key_wallet::transaction_checking::DerivedAddressInfo {
    use key_wallet::bip32::{ChildNumber, DerivationPath};
    use key_wallet::managed_account::address_pool::{AddressInfo, AddressState, PublicKeyType};

    let pubkey = dashcore::PublicKey::from_slice(&TEST_PUBKEY_G).expect("generator point is valid");
    let address = dashcore::Address::p2pkh(&pubkey, Network::Testnet);
    let path = DerivationPath::from(vec![
        ChildNumber::Normal(ChildIndex::ZERO),
        ChildNumber::Normal(ChildIndex::new(index).expect("valid child number")),
    ]);
    key_wallet::transaction_checking::DerivedAddressInfo {
        account_type,
        pool_type,
        info: AddressInfo {
            address,
            public_key: Some(PublicKeyType::ECDSA(TEST_PUBKEY_G.to_vec())),
            index,
            path,
            state: AddressState::Used,
        },
    }
}

fn bip44_account_0() -> AccountType {
    AccountType::Standard {
        index: ChildIndex::ZERO,
        standard_account_type: key_wallet::account::StandardAccountType::BIP44Account,
    }
}

/// A marked-used delta (or a highest-used watermark) alone must
/// mark the core changeset non-empty, or the event adapter drops
/// the persist round and the used flip never reaches any store —
/// the exact bug this delta exists to fix.
#[test]
fn marked_used_and_highest_used_mark_core_changeset_non_empty() {
    let mut cs = CoreChangeSet::default();
    assert!(cs.is_empty());
    cs.addresses_marked_used = vec![stub_marked_used(
        bip44_account_0(),
        AddressPoolType::External,
        0,
    )];
    assert!(!cs.is_empty(), "marked-used delta must be persisted");

    let mut cs = CoreChangeSet::default();
    cs.account_highest_used.insert(
        bip44_account_0(),
        HighestUsedIndexes {
            external: Some(0),
            internal: None,
        },
    );
    assert!(!cs.is_empty(), "highest-used watermark must be persisted");
}

/// Merge dedups marked-used entries on `(account_type, pool_type,
/// index)` — same discipline as `addresses_derived` — and keeps
/// distinct indices / pools apart.
#[test]
fn merge_dedups_marked_used_entries() {
    let acct = bip44_account_0();
    let mut cs = CoreChangeSet {
        addresses_marked_used: vec![stub_marked_used(acct, AddressPoolType::External, 5)],
        ..CoreChangeSet::default()
    };
    cs.merge(CoreChangeSet {
        addresses_marked_used: vec![
            // duplicate of the existing entry — dropped
            stub_marked_used(acct, AddressPoolType::External, 5),
            // same index, different pool — kept
            stub_marked_used(acct, AddressPoolType::Internal, 5),
            // same pool, different index — kept
            stub_marked_used(acct, AddressPoolType::External, 6),
        ],
        ..CoreChangeSet::default()
    });
    assert_eq!(cs.addresses_marked_used.len(), 3);
}

/// The rewind marker composes associatively: however a backend groups
/// rounds into accumulations, a rewind replaces what precedes it, an
/// advance after a rewind raises it and keeps it a rewind, and a round
/// that carries only a backfill record changes no cursor. The earlier
/// version inferred "rewind" from a record and a cursor riding one round,
/// which grouping could manufacture (dashpay/platform#4302 review).
#[test]
fn the_rewind_marker_composes_associatively() {
    use crate::changeset::DashPayBackfillRecord;

    fn advance(h: u32) -> PlatformWalletChangeSet {
        PlatformWalletChangeSet {
            core: Some(CoreChangeSet {
                synced_height: Some(h),
                ..CoreChangeSet::default()
            }),
            ..PlatformWalletChangeSet::default()
        }
    }
    fn rewind(h: u32) -> PlatformWalletChangeSet {
        PlatformWalletChangeSet {
            core: Some(CoreChangeSet {
                synced_height: Some(h),
                synced_height_is_rewind: true,
                ..CoreChangeSet::default()
            }),
            dashpay_backfill: Some(DashPayBackfillRecord::default()),
            ..PlatformWalletChangeSet::default()
        }
    }
    // A changeset carrying the flag but no height, as an external
    // constructor could build one: the flag is meaningless there.
    fn heightless(flag: bool) -> PlatformWalletChangeSet {
        PlatformWalletChangeSet {
            core: Some(CoreChangeSet {
                synced_height: None,
                synced_height_is_rewind: flag,
                ..CoreChangeSet::default()
            }),
            ..PlatformWalletChangeSet::default()
        }
    }
    fn record_only() -> PlatformWalletChangeSet {
        PlatformWalletChangeSet {
            dashpay_backfill: Some(DashPayBackfillRecord::default()),
            ..PlatformWalletChangeSet::default()
        }
    }
    fn fold(parts: Vec<PlatformWalletChangeSet>) -> PlatformWalletChangeSet {
        let mut acc = PlatformWalletChangeSet::default();
        for part in parts {
            acc.merge(part);
        }
        acc
    }
    fn cursor(cs: &PlatformWalletChangeSet) -> (Option<u32>, bool) {
        cs.core.as_ref().map_or((None, false), |core| {
            (core.synced_height, core.synced_height_is_rewind)
        })
    }
    // Both parenthesizations of every triple.
    type Case = (
        &'static str,
        fn() -> Vec<PlatformWalletChangeSet>,
        (Option<u32>, bool),
    );
    let cases: Vec<Case> = vec![
        (
            "advance, lower advance, record-only",
            || vec![advance(1_000), advance(100), record_only()],
            (Some(1_000), false),
        ),
        (
            "advance, rewind, later advance",
            || vec![advance(1_000), rewind(100), advance(150)],
            (Some(150), true),
        ),
        (
            "rewind, advance, rewind",
            || vec![rewind(500), advance(900), rewind(200)],
            (Some(200), true),
        ),
        (
            "advance, advance, rewind",
            || vec![advance(1_000), advance(1_200), rewind(100)],
            (Some(100), true),
        ),
        (
            "advance, heightless flagged, lower advance",
            || vec![advance(1_000), heightless(true), advance(100)],
            (Some(1_000), false),
        ),
        (
            "advance, heightless unflagged, lower advance",
            || vec![advance(1_000), heightless(false), advance(100)],
            (Some(1_000), false),
        ),
        (
            "rewind, heightless flagged, advance",
            || vec![rewind(500), heightless(true), advance(900)],
            (Some(900), true),
        ),
    ];
    for (name, parts, expected) in cases {
        let [a, b, c]: [PlatformWalletChangeSet; 3] = parts().try_into().ok().unwrap();
        let left = fold(vec![fold(vec![a, b]), c]);
        let [a, b, c]: [PlatformWalletChangeSet; 3] = parts().try_into().ok().unwrap();
        let right = fold(vec![a, fold(vec![b, c])]);
        assert_eq!(cursor(&left), expected, "{name}: (A·B)·C");
        assert_eq!(cursor(&right), expected, "{name}: A·(B·C)");
    }
}

/// Highest-used watermarks merge monotonic-max per account per
/// pool slot: a later batch can only advance a slot, and `None`
/// never erases a prior `Some`.
#[test]
fn merge_highest_used_is_monotonic_max_per_slot() {
    let acct = bip44_account_0();
    let mut cs = CoreChangeSet::default();
    cs.account_highest_used.insert(
        acct,
        HighestUsedIndexes {
            external: Some(5),
            internal: None,
        },
    );
    cs.merge(CoreChangeSet {
        account_highest_used: {
            let mut m = BTreeMap::new();
            m.insert(
                acct,
                HighestUsedIndexes {
                    external: Some(2), // lower — must not regress
                    internal: Some(1), // fills the empty slot
                },
            );
            m
        },
        ..CoreChangeSet::default()
    });
    let merged = cs.account_highest_used[&acct];
    assert_eq!(merged.external, Some(5));
    assert_eq!(merged.internal, Some(1));
}
