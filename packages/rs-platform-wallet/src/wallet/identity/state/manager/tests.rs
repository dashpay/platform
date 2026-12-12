use super::*;
use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::Identity;
use std::sync::Arc;

fn noop_persister() -> WalletPersister {
    WalletPersister::new([0u8; 32], Arc::new(NoPlatformPersistence))
}

fn create_test_identity(id: Identifier) -> Identity {
    use dpp::identity::v0::IdentityV0;
    use std::collections::BTreeMap;

    let identity_v0 = IdentityV0 {
        id,
        public_keys: BTreeMap::new(),
        balance: 0,
        revision: 0,
    };

    Identity::V0(identity_v0)
}

#[test]
fn test_add_identity_into_wallet_bucket() {
    let mut manager = IdentityManager::new();
    let wallet_id: WalletId = [9u8; 32];
    let identity_id = Identifier::from([1u8; 32]);
    let identity = create_test_identity(identity_id);
    let p = noop_persister();

    manager
        .add_identity(identity.clone(), 0, wallet_id, &p)
        .unwrap();

    assert_eq!(
        manager.wallet_identities.get(&wallet_id).map(|m| m.len()),
        Some(1)
    );
    assert!(manager.out_of_wallet_identities.is_empty());
    let managed = manager.identity(&identity_id).unwrap();
    assert_eq!(managed.identity_index, Some(0));
    assert_eq!(managed.wallet_id, Some(wallet_id));
    assert_eq!(manager.identity_index(&identity_id), Some(0));
    assert_eq!(manager.highest_registration_index(&wallet_id), Some(0));
}

#[test]
fn test_add_out_of_wallet_identity() {
    let mut manager = IdentityManager::new();
    let identity_id = Identifier::from([2u8; 32]);
    let identity = create_test_identity(identity_id);
    let p = noop_persister();

    manager.add_out_of_wallet_identity(identity, &p).unwrap();

    assert_eq!(manager.out_of_wallet_identities.len(), 1);
    assert!(manager.wallet_identities.is_empty());
    let managed = manager.identity(&identity_id).unwrap();
    assert!(managed.wallet_id.is_none());
}

#[test]
fn out_of_wallet_identity_has_no_identity_index() {
    let mut manager = IdentityManager::new();
    let identity_id = Identifier::from([0xEFu8; 32]);
    let identity = create_test_identity(identity_id);
    let p = noop_persister();

    manager.add_out_of_wallet_identity(identity, &p).unwrap();

    // The whole point of `Option<u32>` on `identity_index` — observed
    // identities have no derivation context, and the type forces every
    // signing/derivation path to handle that explicitly.
    let managed = manager.identity(&identity_id).unwrap();
    assert!(managed.identity_index.is_none());
    // The manager-level helper agrees.
    assert_eq!(manager.identity_index(&identity_id), None);
}

#[test]
fn test_remove_identity_from_wallet_bucket() {
    let mut manager = IdentityManager::new();
    let wallet_id: WalletId = [9u8; 32];
    let identity_id = Identifier::from([1u8; 32]);
    let identity = create_test_identity(identity_id);
    let p = noop_persister();

    manager.add_identity(identity, 0, wallet_id, &p).unwrap();
    let removed = manager.remove_identity(&identity_id, &p).unwrap();

    assert_eq!(removed.id(), identity_id);
    assert!(!manager.wallet_identities.contains_key(&wallet_id));
    assert_eq!(manager.identity_count(), 0);
}

#[test]
fn test_remove_identity_from_out_of_wallet_bucket() {
    let mut manager = IdentityManager::new();
    let identity_id = Identifier::from([2u8; 32]);
    let identity = create_test_identity(identity_id);
    let p = noop_persister();

    manager.add_out_of_wallet_identity(identity, &p).unwrap();
    let removed = manager.remove_identity(&identity_id, &p).unwrap();

    assert_eq!(removed.id(), identity_id);
    assert!(manager.out_of_wallet_identities.is_empty());
}

#[test]
fn add_identity_updates_location_index() {
    let mut manager = IdentityManager::new();
    let wallet_id: WalletId = [9u8; 32];
    let identity_id = Identifier::from([1u8; 32]);
    let identity = create_test_identity(identity_id);
    let p = noop_persister();

    manager.add_identity(identity, 7, wallet_id, &p).unwrap();

    // The side-index records the bucket discriminant + inner key
    // so the lookup can hop straight to the right slot in the
    // wallet bucket.
    assert_eq!(
        manager.location_index().get(&identity_id).copied(),
        Some(IdentityLocation::InWallet {
            wallet_id,
            registration_index: 7,
        })
    );
    // Cross-check the public lookup hits the same value.
    let managed = manager.identity(&identity_id).unwrap();
    assert_eq!(managed.identity_index, Some(7));
    assert_eq!(managed.wallet_id, Some(wallet_id));
}

#[test]
fn add_out_of_wallet_identity_updates_location_index() {
    let mut manager = IdentityManager::new();
    let identity_id = Identifier::from([2u8; 32]);
    let identity = create_test_identity(identity_id);
    let p = noop_persister();

    manager.add_out_of_wallet_identity(identity, &p).unwrap();

    // Out-of-wallet entries record the `OutOfWallet` discriminant —
    // no wallet, no derivation index. The enum makes the absence
    // of those fields impossible to misread.
    assert_eq!(
        manager.location_index().get(&identity_id).copied(),
        Some(IdentityLocation::OutOfWallet)
    );
    assert!(manager.identity(&identity_id).is_some());
}

#[test]
fn remove_identity_drops_from_location_index() {
    let mut manager = IdentityManager::new();
    let wallet_id: WalletId = [9u8; 32];

    // Seed one entry in each bucket so removing one doesn't empty
    // the manager and we can be sure the surviving entry is left
    // alone.
    let wallet_owned_id = Identifier::from([1u8; 32]);
    let observed_id = Identifier::from([2u8; 32]);
    let p = noop_persister();
    manager
        .add_identity(create_test_identity(wallet_owned_id), 0, wallet_id, &p)
        .unwrap();
    manager
        .add_out_of_wallet_identity(create_test_identity(observed_id), &p)
        .unwrap();

    // Wallet-owned removal: index entry gone, lookup misses, the
    // other identity still there.
    manager.remove_identity(&wallet_owned_id, &p).unwrap();
    assert!(manager.location_index().get(&wallet_owned_id).is_none());
    assert!(manager.identity(&wallet_owned_id).is_none());
    assert!(manager.identity(&observed_id).is_some());

    // Out-of-wallet removal: same invariant on the other bucket.
    manager.remove_identity(&observed_id, &p).unwrap();
    assert!(manager.location_index().get(&observed_id).is_none());
    assert!(manager.identity(&observed_id).is_none());
    assert!(manager.location_index().is_empty());
}

#[test]
fn an_incomplete_scan_verdict_survives_a_restore() {
    use crate::changeset::{IdentityManagerStartState, IdentityScanStateEntry};

    let wallet: WalletId = [10u8; 32];
    let mut state = IdentityManagerStartState::default();
    state
        .scan_states
        .insert(wallet, IdentityScanStateEntry::incomplete(0, 5, vec![1]));

    let manager = IdentityManager::from(state);

    assert!(manager.identity_scan_is_incomplete(&wallet));
    assert_eq!(
        manager
            .identity_scan_state(&wallet)
            .expect("verdict restored")
            .failed_indices,
        vec![1]
    );
}

#[test]
fn a_complete_scan_verdict_permits_the_warm_shortcut() {
    use crate::changeset::{IdentityManagerStartState, IdentityScanStateEntry};

    let wallet: WalletId = [10u8; 32];
    let mut state = IdentityManagerStartState::default();
    state
        .scan_states
        .insert(wallet, IdentityScanStateEntry::completed(0, 6));

    let manager = IdentityManager::from(state);

    assert!(!manager.identity_scan_is_incomplete(&wallet));
}

#[test]
fn an_unknown_scan_verdict_does_not_force_a_rescan() {
    let manager = IdentityManager::new();

    assert!(!manager.identity_scan_is_incomplete(&[42u8; 32]));
    assert!(manager.identity_scan_state(&[42u8; 32]).is_none());
}

#[test]
fn a_clean_rescan_clears_an_earlier_partial_verdict() {
    use crate::changeset::IdentityScanStateEntry;

    let wallet: WalletId = [10u8; 32];
    let mut manager = IdentityManager::new();

    manager.record_identity_scan(wallet, IdentityScanStateEntry::incomplete(0, 5, vec![1]));
    assert!(manager.identity_scan_is_incomplete(&wallet));

    // Clearing takes coverage: this rescan walked index 1 and answered it.
    manager.record_identity_scan(wallet, IdentityScanStateEntry::completed(0, 6));
    assert!(!manager.identity_scan_is_incomplete(&wallet));
}

#[test]
fn a_clean_suffix_scan_cannot_erase_an_unresolved_index() {
    use crate::changeset::IdentityScanStateEntry;

    let wallet: WalletId = [10u8; 32];
    let mut manager = IdentityManager::new();

    // Identities at 0 and 2, index 1 never answered.
    manager.record_identity_scan(wallet, IdentityScanStateEntry::incomplete(0, 3, vec![1]));
    assert!(manager.identity_scan_is_incomplete(&wallet));

    // A later default scan resumes at 3 and answers 3..9 cleanly.
    let recorded = manager.record_identity_scan(wallet, IdentityScanStateEntry::completed(3, 9));

    assert!(manager.identity_scan_is_incomplete(&wallet));
    assert_eq!(recorded.failed_indices, vec![1]);
    assert_eq!(
        manager
            .identity_scan_state(&wallet)
            .expect("verdict on record"),
        &recorded
    );

    // And a scan that DOES cover it hands the shortcut back — without
    // this the assertion above would pass against a verdict stuck on
    // incomplete forever.
    manager.record_identity_scan(wallet, IdentityScanStateEntry::completed(0, 9));
    assert!(!manager.identity_scan_is_incomplete(&wallet));
}

#[test]
fn an_abandoned_scan_is_not_cleared_by_a_suffix_scan() {
    use crate::changeset::IdentityScanStateEntry;

    let wallet: WalletId = [10u8; 32];
    let mut manager = IdentityManager::new();

    // What the startup budget records when discovery is dropped mid-await.
    manager.record_identity_scan(wallet, IdentityScanStateEntry::incomplete(0, 0, Vec::new()));
    assert!(manager.identity_scan_is_incomplete(&wallet));

    manager.record_identity_scan(wallet, IdentityScanStateEntry::completed(3, 9));
    assert!(manager.identity_scan_is_incomplete(&wallet));

    manager.record_identity_scan(wallet, IdentityScanStateEntry::completed(0, 9));
    assert!(!manager.identity_scan_is_incomplete(&wallet));
}

#[test]
fn an_abandoned_gap_survives_an_incomplete_suffix_scan() {
    use crate::changeset::IdentityScanStateEntry;

    let wallet: WalletId = [10u8; 32];
    let mut manager = IdentityManager::new();

    // What the startup budget records when discovery is dropped
    // mid-await: no coverage, no named index, the gap could be anywhere.
    manager.record_identity_scan(wallet, IdentityScanStateEntry::incomplete(0, 0, Vec::new()));
    assert!(manager.identity_scan_is_incomplete(&wallet));

    // A suffix scan resumes at 3 and leaves index 4 unanswered. It says
    // nothing about the indices below it, so the abandoned gap has to ride
    // along — even though this fold now has a name of its own to carry.
    manager.record_identity_scan(wallet, IdentityScanStateEntry::incomplete(3, 5, vec![4]));
    assert!(manager.identity_scan_is_incomplete(&wallet));

    // The next suffix scan covers index 4 and answers it. The named gap is
    // legitimately gone; the unlocated one below index 3 is not.
    manager.record_identity_scan(wallet, IdentityScanStateEntry::completed(4, 6));
    assert!(manager.identity_scan_is_incomplete(&wallet));

    // And a scan that DOES start at the bottom hands the shortcut back —
    // without this the assertion above would pass against a verdict stuck
    // on incomplete forever.
    manager.record_identity_scan(wallet, IdentityScanStateEntry::completed(0, 9));
    assert!(!manager.identity_scan_is_incomplete(&wallet));
}

#[test]
fn an_abandoned_gap_survives_an_incomplete_scan_from_index_zero() {
    use crate::changeset::IdentityScanStateEntry;

    let wallet: WalletId = [11u8; 32];
    let mut manager = IdentityManager::new();

    // Discovery dropped mid-await: no coverage, no named index, the gap
    // could be anywhere.
    manager.record_identity_scan(wallet, IdentityScanStateEntry::incomplete(0, 0, Vec::new()));
    assert!(manager.identity_scan_is_incomplete(&wallet));

    // A rescan does start at the bottom, but is cut off at index 2 with
    // index 1 unanswered. It covered 0..2 and nothing above, so the
    // abandoned gap is exactly as unlocated as it was.
    let recorded =
        manager.record_identity_scan(wallet, IdentityScanStateEntry::incomplete(0, 2, vec![1]));
    assert!(recorded.unlocated_gap);
    assert!(manager.identity_scan_is_incomplete(&wallet));

    // A suffix scan answers index 1. That named gap is legitimately gone —
    // the unlocated one is not, and the failed list going empty must not
    // be read as it having been covered.
    manager.record_identity_scan(wallet, IdentityScanStateEntry::completed(1, 3));
    assert!(manager.identity_scan_is_incomplete(&wallet));

    // A scan that starts at the bottom AND finishes clean does supersede
    // it — without this the assertion above would pass against a verdict
    // stuck on incomplete forever.
    manager.record_identity_scan(wallet, IdentityScanStateEntry::completed(0, 9));
    assert!(!manager.identity_scan_is_incomplete(&wallet));
}

#[test]
fn from_start_state_rebuilds_location_index() {
    use crate::changeset::IdentityManagerStartState;
    use crate::wallet::identity::state::managed_identity::ManagedIdentity;

    let wallet_a: WalletId = [10u8; 32];
    let wallet_b: WalletId = [11u8; 32];

    let owned_a0 = Identifier::from([0xA0u8; 32]);
    let owned_a3 = Identifier::from([0xA3u8; 32]);
    let owned_b1 = Identifier::from([0xB1u8; 32]);
    let observed = Identifier::from([0xC0u8; 32]);

    let mk_owned = |id: Identifier, idx: u32, wid: WalletId| {
        let mut m = ManagedIdentity::new(create_test_identity(id), idx);
        m.wallet_id = Some(wid);
        m
    };
    let mk_observed = |id: Identifier| ManagedIdentity::new_out_of_wallet(create_test_identity(id));

    let mut start = IdentityManagerStartState::default();
    start
        .out_of_wallet_identities
        .insert(observed, mk_observed(observed));
    start.wallet_identities.insert(wallet_a, {
        let mut inner = std::collections::BTreeMap::new();
        inner.insert(0u32, mk_owned(owned_a0, 0, wallet_a));
        inner.insert(3u32, mk_owned(owned_a3, 3, wallet_a));
        inner
    });
    start.wallet_identities.insert(wallet_b, {
        let mut inner = std::collections::BTreeMap::new();
        inner.insert(1u32, mk_owned(owned_b1, 1, wallet_b));
        inner
    });

    let manager: IdentityManager = start.into();

    // Each entry in the buckets has a matching side-index row…
    assert_eq!(
        manager.location_index().get(&owned_a0).copied(),
        Some(IdentityLocation::InWallet {
            wallet_id: wallet_a,
            registration_index: 0,
        })
    );
    assert_eq!(
        manager.location_index().get(&owned_a3).copied(),
        Some(IdentityLocation::InWallet {
            wallet_id: wallet_a,
            registration_index: 3,
        })
    );
    assert_eq!(
        manager.location_index().get(&owned_b1).copied(),
        Some(IdentityLocation::InWallet {
            wallet_id: wallet_b,
            registration_index: 1,
        })
    );
    assert_eq!(
        manager.location_index().get(&observed).copied(),
        Some(IdentityLocation::OutOfWallet)
    );
    // …and lookups round-trip through the index into the right bucket.
    assert!(manager.identity(&owned_a0).is_some());
    assert!(manager.identity(&owned_a3).is_some());
    assert!(manager.identity(&owned_b1).is_some());
    assert!(manager.identity(&observed).is_some());
    assert_eq!(manager.identity_count(), 4);
}

#[test]
fn lookup_by_id_finds_in_either_bucket() {
    let mut manager = IdentityManager::new();
    let wallet_id: WalletId = [42u8; 32];
    let owned = Identifier::from([1u8; 32]);
    let observed = Identifier::from([2u8; 32]);
    let p = noop_persister();

    manager
        .add_identity(create_test_identity(owned), 5, wallet_id, &p)
        .unwrap();
    manager
        .add_out_of_wallet_identity(create_test_identity(observed), &p)
        .unwrap();

    // Wallet-owned hits the wallet bucket and pulls back the right
    // denormalized fields.
    let owned_managed = manager.identity(&owned).unwrap();
    assert_eq!(owned_managed.wallet_id, Some(wallet_id));
    assert_eq!(owned_managed.identity_index, Some(5));
    assert_eq!(owned_managed.identity.id(), owned);

    // Out-of-wallet hits the other bucket — no wallet attached.
    let observed_managed = manager.identity(&observed).unwrap();
    assert!(observed_managed.wallet_id.is_none());
    assert_eq!(observed_managed.identity.id(), observed);

    // Wallet-scoped accessors are the signing/ownership boundary: they
    // include the owned identity and categorically exclude an observed
    // contact or an identity queried under another wallet id.
    assert!(manager.wallet_identity(&wallet_id, &owned).is_some());
    assert!(manager.wallet_identity(&wallet_id, &observed).is_none());
    assert!(manager.wallet_identity(&[43u8; 32], &owned).is_none());
    assert_eq!(manager.wallet_identity_ids(&wallet_id), vec![owned]);
    assert!(manager.wallet_identity_mut(&wallet_id, &observed).is_none());

    // Unknown ids miss cleanly.
    let unknown = Identifier::from([0xFFu8; 32]);
    assert!(manager.identity(&unknown).is_none());
}

#[test]
fn test_highest_registration_index_advances() {
    let mut manager = IdentityManager::new();
    let wallet_id: WalletId = [7u8; 32];
    let p = noop_persister();

    manager
        .add_identity(
            create_test_identity(Identifier::from([1u8; 32])),
            0,
            wallet_id,
            &p,
        )
        .unwrap();
    manager
        .add_identity(
            create_test_identity(Identifier::from([2u8; 32])),
            5,
            wallet_id,
            &p,
        )
        .unwrap();
    manager
        .add_identity(
            create_test_identity(Identifier::from([3u8; 32])),
            3,
            wallet_id,
            &p,
        )
        .unwrap();

    assert_eq!(manager.highest_registration_index(&wallet_id), Some(5));
}
