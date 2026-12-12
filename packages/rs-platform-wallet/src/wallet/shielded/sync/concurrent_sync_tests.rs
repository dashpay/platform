use std::sync::Arc;

use dash_sdk::Sdk;
use drive_proof_verifier::types::{
    ShieldedEncryptedNote, ShieldedEncryptedNotes, ShieldedEncryptedNotesQuery,
};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use super::super::store::{InMemoryShieldedStore, ShieldedStore, SubwalletId};
use super::super::test_kit::test_keys;
use super::{sync_notes_across, NoteSyncOutcome, StoreEpoch, MAX_CONCURRENT_CHUNK_FETCHES};

async fn pool_sdk(note_count: u8) -> Arc<Sdk> {
    let mut sdk = Sdk::new_mock();
    let count = 2048
        * u32::from(
            sdk.version()
                .drive_abci
                .query
                .shielded_queries
                .max_query_chunks,
        );
    for chunk in 0..MAX_CONCURRENT_CHUNK_FETCHES as u64 {
        let notes = if chunk == 0 {
            (1..=note_count)
                .map(|i| ShieldedEncryptedNote {
                    cmx: vec![i; 32],
                    nullifier: vec![i; 32],
                    cv_net: vec![0; 32],
                    encrypted_note: vec![],
                })
                .collect()
        } else {
            vec![]
        };
        let q = ShieldedEncryptedNotesQuery {
            start_index: u64::from(count) * chunk,
            count,
        };
        sdk.mock()
            .expect_fetch(
                q,
                Some(ShieldedEncryptedNotes {
                    notes,
                    total_count: u64::from(note_count),
                }),
            )
            .await
            .unwrap();
    }
    Arc::new(sdk)
}

fn seeded_store(initial: u8, caught_up: SubwalletId) -> Arc<RwLock<InMemoryShieldedStore>> {
    let mut store = InMemoryShieldedStore::new();
    for i in 1..=initial {
        store.append_commitment(&[i; 32], true).unwrap();
    }
    store
        .set_last_synced_note_index(caught_up, u64::from(initial))
        .unwrap();
    Arc::new(RwLock::new(store))
}

#[tokio::test]
async fn should_append_commitments_once_across_concurrent_cold_and_resumed_syncs() {
    for initial in [0u8, 2] {
        let subs: Vec<_> = [1u8, 2]
            .into_iter()
            .map(|s| (SubwalletId::new([s; 32], 0), test_keys(s, 0).viewing_keys()))
            .collect();
        let (seq, conc) = (
            seeded_store(initial, subs[0].0),
            seeded_store(initial, subs[0].0),
        );
        let (ep, never) = (StoreEpoch::default(), CancellationToken::new());

        let base_sdk = pool_sdk(4).await;
        assert!(matches!(
            sync_notes_across(&base_sdk, &seq, &ep.watch(), &subs, None, None, &never)
                .await
                .unwrap(),
            NoteSyncOutcome::Completed(_)
        ));

        let (sdk1, sdk2) = (pool_sdk(4).await, pool_sdk(4).await);
        let (w1, w2) = (ep.watch(), ep.watch());
        let f1 = sync_notes_across(&sdk1, &conc, &w1, &subs, None, None, &never);
        let f2 = sync_notes_across(&sdk2, &conc, &w2, &subs, None, None, &never);
        futures::pin_mut!(f1, f2);
        let guard = conc.write().await;
        assert!(
            futures::poll!(f1.as_mut()).is_pending() && futures::poll!(f2.as_mut()).is_pending()
        );
        drop(guard);
        let (r1, r2) = tokio::join!(f1, f2);
        assert!(
            matches!(r1.unwrap(), NoteSyncOutcome::Completed(_))
                || matches!(r2.unwrap(), NoteSyncOutcome::Completed(_))
        );

        {
            let (exp, act) = (seq.read().await, conc.read().await);
            assert_eq!((exp.tree_size().unwrap(), act.tree_size().unwrap()), (4, 4));
            for (id, _) in &subs {
                assert_eq!(
                    (
                        exp.last_synced_note_index(*id).unwrap(),
                        act.last_synced_note_index(*id).unwrap()
                    ),
                    (4, 4)
                );
            }
        }

        let next_sdk = pool_sdk(5).await;
        assert!(matches!(
            sync_notes_across(&next_sdk, &conc, &ep.watch(), &subs, None, None, &never)
                .await
                .unwrap(),
            NoteSyncOutcome::Completed(_)
        ));
        let act = conc.read().await;
        assert_eq!(act.tree_size().unwrap(), 5);
        for (id, _) in &subs {
            assert_eq!(act.last_synced_note_index(*id).unwrap(), 5);
        }
    }
}
