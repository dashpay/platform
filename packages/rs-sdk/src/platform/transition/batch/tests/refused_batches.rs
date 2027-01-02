//! Batches a node refused when they arrived, against the node's own nonce rule.
//!
//! [`NodeNonce`] is the contract nonce of one identity as a node keeps it. A nonce is checked
//! with dpp's `validate_identity_contract_nonce_against_stored`, the function a node runs for
//! every item of a batch in `check_tx` and in a block, so the window of 24 is the node's. A
//! used nonce is merged as Drive merges it (`merge_identity_contract_nonce_operations_v0`). A
//! refusal on arrival is unpaid and uses no nonce; a refusal in a block is paid and uses the
//! nonce of the batch's first item; a success uses every nonce.

use super::*;
use crate::platform::transition::batch::bundle::operation;
use dpp::identity::identity_nonce::{
    validate_identity_contract_nonce_against_stored, IDENTITY_NONCE_VALUE_FILTER,
    IDENTITY_NONCE_VALUE_FILTER_MAX_BYTES, MISSING_IDENTITY_REVISIONS_FILTER,
};
use dpp::platform_value::Value;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransition;
use dpp::state_transition::batch_transition::document_base_transition::v0::DocumentBaseTransitionV0;
use dpp::state_transition::batch_transition::document_replace_transition::DocumentReplaceTransitionV0;

struct NodeNonce {
    stored: Option<u64>,
    height: u64,
}

impl NodeNonce {
    fn storing(stored: Option<u64>) -> Self {
        Self { stored, height: 42 }
    }

    /// Whether the node takes a transition with these nonces, on arrival or in a block: every
    /// one has to pass, and a failure is unpaid.
    fn accepts(&self, nonces: &[u64]) -> bool {
        nonces.iter().all(|nonce| {
            validate_identity_contract_nonce_against_stored(self.stored, *nonce, OWNER).is_valid()
        })
    }

    /// Drive's merge of one used nonce into the stored value: the tip in the low 40 bits, and
    /// above it one bit for each of the 24 nonces below the tip that is not used yet.
    fn merge(&mut self, nonce: u64) {
        let missing_bits = |missing: u64| match missing {
            0 => 0,
            missing => ((1u64 << missing) - 1) << IDENTITY_NONCE_VALUE_FILTER_MAX_BYTES,
        };
        self.stored = Some(match self.stored {
            None => missing_bits(nonce - 1) | nonce,
            Some(existing) => {
                let tip = existing & IDENTITY_NONCE_VALUE_FILTER;
                if nonce > tip {
                    let missing = nonce - tip - 1;
                    ((existing & MISSING_IDENTITY_REVISIONS_FILTER) << (missing + 1))
                        | nonce
                        | missing_bits(missing)
                } else {
                    existing & !(1u64 << (tip - nonce - 1 + IDENTITY_NONCE_VALUE_FILTER_MAX_BYTES))
                }
            }
        });
    }

    /// A block executes a transition with these nonces, all of them used. `false`, and
    /// nothing used, when the node refuses one of them.
    fn executes(&mut self, nonces: &[u64]) -> bool {
        if !self.accepts(nonces) {
            return false;
        }
        for nonce in nonces {
            self.merge(*nonce);
        }
        true
    }

    /// A block refuses a batch with these nonces for what it does, with a fee: the nonce of
    /// its first item is used. `false`, and nothing used, when the node refuses a nonce.
    fn refuses_in_a_block(&mut self, nonces: &[u64]) -> bool {
        if !self.accepts(nonces) {
            return false;
        }
        self.merge(nonces[0]);
        true
    }

    /// Have `sdk` read the nonce as it now stands, proved at the next block.
    async fn serve(&mut self, sdk: &Sdk) {
        self.height += 1;
        let mut network = sdk.clone();
        network
            .mock()
            .remove_fetch_expectation::<IdentityContractNonceFetcher, _>((OWNER, CONTRACT))
            .await;
        network
            .mock()
            .expect_fetch(
                (OWNER, CONTRACT),
                self.stored.map(IdentityContractNonceFetcher),
            )
            .await
            .unwrap();
        network.mock().set_response_height(self.height);
    }
}

#[test]
fn should_model_the_nodes_nonce_window() {
    let mut node = NodeNonce::storing(None);
    // Nothing stored: the first nonce has to be below 24.
    assert!(node.accepts(&[23]) && !node.accepts(&[24]) && !node.accepts(&[0]));
    assert!(node.executes(&[3]));
    // The tip is 3: 1 and 2 are still open, 3 is used, and 27 is the last one ahead.
    assert!(node.accepts(&[1, 2, 27]));
    assert!(!node.accepts(&[3]) && !node.accepts(&[28]));
    // One bad nonce refuses the whole batch, unpaid: nothing is used.
    assert!(!node.executes(&[4, 28]));
    assert!(node.accepts(&[4]));
    // A paid refusal uses the first nonce only.
    assert!(node.refuses_in_a_block(&[1, 2]));
    assert!(!node.accepts(&[1]) && node.accepts(&[2]));
    // With the tip at 30, a nonce 24 or more behind it can never be used again.
    assert!(node.executes(&[27]) && node.executes(&[30]));
    assert!(!node.accepts(&[2]) && !node.accepts(&[6]) && node.accepts(&[7]));
}

/// A batch of up to eight items.
fn eight_item_version() -> PlatformVersion {
    let mut version = version();
    version.system_limits.max_transitions_in_documents_batch = 8;
    version
}

async fn sdk_reading(node: &mut NodeNonce) -> Sdk {
    let sdk = sdk(0).await;
    node.serve(&sdk).await;
    sdk
}

/// A signed split-form batch of `count` items on [`CONTRACT`].
async fn signed_batch<'s>(
    sdk: &'s Sdk,
    version: &'s PlatformVersion,
    count: usize,
) -> Result<BatchIntent<'s>, BatchError> {
    let (key, signer) = signer();
    let mut builder = BatchBuilder::new(OWNER, u64::MAX).with_verified_max_witness_bytes(1024);
    for _ in 0..count {
        builder = builder.with_item(mint(0, Some(OWNER)));
    }
    builder.build_at(sdk, &key, &signer, None, version).await
}

fn nonces_of(intent: &BatchIntent<'_>) -> Vec<u64> {
    let StateTransition::Batch(batch) = intent.attempts()[0].transition().transition() else {
        panic!("a batch intent signs a batch")
    };
    batch
        .transitions_iter()
        .map(|item| item.identity_contract_nonce())
        .collect()
}

/// A relay standing for nodes that refuse the batch when it arrives, unpaid, for its balance.
fn refusing(intent: &BatchIntent<'_>) -> Admission {
    Admission {
        item_index: None,
        expected: intent.attempts()[0].raw().clone(),
        calls: AtomicUsize::new(0),
        balance: AtomicUsize::new(1),
    }
}

/// Sign a batch of `count` items, have every node refuse it on arrival, and return it.
async fn refused_batch<'s>(
    sdk: &'s Sdk,
    version: &'s PlatformVersion,
    node: &NodeNonce,
    count: usize,
) -> BatchIntent<'s> {
    let (_, signer) = signer();
    let mut intent = signed_batch(sdk, version, count).await.unwrap();
    assert!(
        node.accepts(&nonces_of(&intent)),
        "the batch is refused for its balance, not for a nonce"
    );
    let relay = refusing(&intent);
    assert!(matches!(
        intent.submit(&signer, None, Some(&relay)).await,
        Err(BatchError::InsufficientBalance { .. })
    ));
    intent
}

/// The block of issue 8048: one nonce of the contract is used, and the client signs three
/// batches of eight that every node refuses on arrival, and drops them. They hold all 24
/// nonces the node takes, and nothing of this client can use the first of any of them.
#[tokio::test]
async fn should_keep_writing_to_a_contract_after_dropping_refused_batches() {
    let mut node = NodeNonce::storing(None);
    assert!(node.executes(&[1]));
    let sdk = sdk_reading(&mut node).await;
    let version = eight_item_version();

    for _ in 0..3 {
        let mut intent = refused_batch(&sdk, &version, &node, 8).await;
        intent.reconcile_nonces().await.unwrap();
        assert!(intent.may_still_execute());
    }
    // The refusals were unpaid: the node used no nonce.
    assert_eq!(node.stored, Some(1));

    // A single transition.
    let single = reserve_singleton(&sdk).await;
    assert!(
        node.executes(&[single]),
        "the node refuses nonce {single} of a single transition: its tip is 1"
    );
    node.serve(&sdk).await;

    // And a batch.
    let batch = signed_batch(&sdk, &version, 8)
        .await
        .expect("a batch is signed");
    let nonces = nonces_of(&batch);
    assert!(node.executes(&nonces), "the node refuses {nonces:?}");
}

/// The refused batch keeps every nonce but its first, which goes to one transition at a time,
/// and the SDK never calls that nonce one it handed out from memory: a refusal of it as used
/// may mean that the batch was included after all, and then nothing is signed again.
#[tokio::test]
async fn should_lend_only_the_first_nonce_of_a_refused_batch() {
    let mut node = NodeNonce::storing(None);
    assert!(node.executes(&[1]));
    let sdk = sdk_reading(&mut node).await;
    let version = eight_item_version();
    let intent = refused_batch(&sdk, &version, &node, 8).await;
    assert!(intent.refused_on_arrival() && intent.may_still_execute());
    assert_eq!(nonces_of(&intent), (2..=9).collect::<Vec<_>>());

    // Held, it may be sent again: nothing of it is lent.
    assert_eq!(reserve_singleton(&sdk).await, 10);
    drop(intent);
    let lent = reserve_singleton(&sdk).await;
    assert_eq!(lent, 2);
    assert!(
        !sdk.nonce_cache
            .is_from_memory(OWNER, Some(CONTRACT), lent)
            .await
    );
    // The transition that took it may be on its way: the next one counts on above the batch.
    assert_eq!(reserve_singleton(&sdk).await, 11);
}

/// Whichever is included first rules the other out: here the lent nonce is. The node then
/// refuses the batch, unpaid, a proved read ends it, and the rest of its range returns.
#[tokio::test]
async fn should_end_a_refused_batch_once_its_lent_nonce_is_used() {
    let mut node = NodeNonce::storing(None);
    assert!(node.executes(&[1]));
    let sdk = sdk_reading(&mut node).await;
    let version = eight_item_version();
    let mut intent = refused_batch(&sdk, &version, &node, 8).await;
    let batch = nonces_of(&intent);
    assert_eq!(
        intent.reconcile_nonces().await.unwrap(),
        BatchNonceResolution::StillPending
    );
    drop(intent);

    let lent = reserve_singleton(&sdk).await;
    assert!(node.executes(&[lent]));
    assert!(
        !node.accepts(&batch),
        "the batch shares the used nonce, so the node refuses all of it"
    );
    node.serve(&sdk).await;

    // The seven nonces the batch never used are handed out again.
    let next = signed_batch(&sdk, &version, 7).await.unwrap();
    assert_eq!(nonces_of(&next), (3..=9).collect::<Vec<_>>());
    assert!(node.executes(&nonces_of(&next)));
}

/// The other order: the refused batch is sent again by whoever holds its bytes and a block
/// executes it. The transition that was lent its first nonce is refused by the node, unpaid,
/// so nothing is written twice, and the proof that ends the batch returns none of its nonces.
#[tokio::test]
async fn should_refuse_the_lent_nonce_once_the_refused_batch_is_included_after_all() {
    let mut node = NodeNonce::storing(None);
    assert!(node.executes(&[1]));
    let sdk = sdk_reading(&mut node).await;
    let version = eight_item_version();
    let intent = refused_batch(&sdk, &version, &node, 8).await;
    let batch = nonces_of(&intent);
    drop(intent);
    let lent = reserve_singleton(&sdk).await;
    assert_eq!(lent, batch[0]);

    assert!(node.executes(&batch));
    assert!(!node.accepts(&[lent]));
    node.serve(&sdk).await;

    let next = reserve_singleton(&sdk).await;
    assert_eq!(next, 10, "every nonce of the batch is used");
    assert!(node.executes(&[next]));
}

/// A block refuses a batch with a fee: the node uses its first nonce and no other. Nothing of
/// such a batch is ever lent, and the proof of the refusal returns the rest.
#[tokio::test]
async fn should_return_the_rest_of_a_batch_a_block_refused() {
    let mut node = NodeNonce::storing(None);
    assert!(node.executes(&[1]));
    let sdk = sdk_reading(&mut node).await;
    let version = eight_item_version();
    let (_, signer) = signer();
    let mut intent = signed_batch(&sdk, &version, 8).await.unwrap();
    let relay = refusing(&intent);
    relay.balance.store(100, Ordering::SeqCst);
    intent.submit(&signer, None, Some(&relay)).await.unwrap();
    assert!(!intent.refused_on_arrival());
    assert_eq!(reserve_singleton(&sdk).await, 10, "a node holds the batch");

    assert!(node.refuses_in_a_block(&nonces_of(&intent)));
    node.serve(&sdk).await;
    assert_eq!(
        intent.reconcile_nonces().await.unwrap(),
        BatchNonceResolution::FirstNonceConsumed
    );
    let next = signed_batch(&sdk, &version, 7).await.unwrap();
    assert_eq!(nonces_of(&next), (3..=9).collect::<Vec<_>>());
}

/// A node may hold a batch from the moment a send of it starts, and for good once one may
/// have been admitted: its first nonce is lent no more, also after its intent is dropped.
#[tokio::test]
async fn should_lend_nothing_of_a_batch_a_node_may_hold() {
    let mut node = NodeNonce::storing(None);
    assert!(node.executes(&[1]));
    let sdk = sdk_reading(&mut node).await;
    let version = eight_item_version();
    let (_, signer) = signer();

    // Signed and not sent yet: about to be.
    let mut intent = signed_batch(&sdk, &version, 2).await.unwrap();
    assert!(!intent.refused_on_arrival());
    assert_eq!(reserve_singleton(&sdk).await, 4);

    // Refused on arrival, then sent again and taken.
    let relay = refusing(&intent);
    assert!(intent.submit(&signer, None, Some(&relay)).await.is_err());
    assert!(intent.refused_on_arrival());
    relay.balance.store(100, Ordering::SeqCst);
    intent.submit(&signer, None, Some(&relay)).await.unwrap();
    assert!(!intent.refused_on_arrival());
    assert_eq!(reserve_singleton(&sdk).await, 5);
    drop(intent);
    assert_eq!(reserve_singleton(&sdk).await, 6);

    // The batch is included: the node takes it, since nothing else was signed over its nonces.
    assert!(node.executes(&[2, 3]));
}

/// A batch signed and dropped before any send is held by no node either: without the loan
/// each one would keep its nonces for as long as the process runs.
#[tokio::test]
async fn should_lend_the_first_nonce_of_a_batch_dropped_unsent() {
    let mut node = NodeNonce::storing(None);
    assert!(node.executes(&[1]));
    let sdk = sdk_reading(&mut node).await;
    let version = eight_item_version();
    let unsent = signed_batch(&sdk, &version, 8).await.unwrap();
    assert_eq!(nonces_of(&unsent), (2..=9).collect::<Vec<_>>());
    drop(unsent);

    // A new batch starts at the first nonce of the dropped one and may run on into its rest:
    // sharing the first nonce rules the dropped one out.
    let next = signed_batch(&sdk, &version, 8).await.unwrap();
    assert_eq!(nonces_of(&next), (2..=9).collect::<Vec<_>>());
    // Signed, it holds them as any batch that is about to be sent does.
    assert_eq!(reserve_singleton(&sdk).await, 10);
}

/// A batch on two contracts, refused on arrival. Another client's write uses its first nonce
/// on the second contract: the node refuses the batch for that nonce, so it is over, though
/// its first nonce on the first contract is unused, and both ranges return.
#[tokio::test]
async fn should_end_a_refused_batch_by_its_first_nonce_on_a_later_contract() {
    let mut node = NodeNonce::storing(Some(1));
    let sdk = sdk_reading(&mut node).await;
    let version = eight_item_version();
    let (key, signer) = signer();
    let BatchItem::Token(mut other) = mint(0, Some(OWNER)) else {
        unreachable!()
    };
    other.base_mut().set_data_contract_id(OTHER);
    other
        .base_mut()
        .set_token_id(calculate_token_id(OTHER.as_bytes(), 0).into());
    let mut intent = BatchBuilder::new(OWNER, u64::MAX)
        .with_verified_max_witness_bytes(1024)
        .with_item(BatchItem::Token(other))
        .with_item(mint(0, Some(OWNER)))
        .build_at(&sdk, &key, &signer, None, &version)
        .await
        .unwrap();
    assert_eq!(
        nonces_of(&intent),
        vec![1, 2],
        "first on OTHER, then on CONTRACT"
    );
    let relay = refusing(&intent);
    assert!(intent.submit(&signer, None, Some(&relay)).await.is_err());
    assert_eq!(
        intent.reconcile_nonces().await.unwrap(),
        BatchNonceResolution::StillPending
    );

    assert!(node.executes(&[2]));
    node.serve(&sdk).await;
    assert_eq!(
        intent.reconcile_nonces().await.unwrap(),
        BatchNonceResolution::FirstNonceConsumed
    );
    let next = sdk
        .nonce_cache
        .reserve_range(&sdk, pair(OTHER), 1)
        .await
        .unwrap();
    assert_eq!(next.nonces, 1..=1);
}

/// The same items signed again after the refused batch was dropped are the same bytes. The new
/// intent takes over the attempts kept of the earlier one, sends the fallback among them, and
/// takes none of another batch.
#[tokio::test]
async fn should_take_over_the_attempts_of_the_same_batch_only() {
    let mut node = NodeNonce::storing(Some(1));
    let sdk = sdk_reading(&mut node).await;
    let version = eight_item_version();
    let (key, signer) = signer();
    let earlier = refused_batch(&sdk, &version, &node, 2).await;
    let id = earlier.attempts()[0].id();
    drop(earlier);
    // The legacy form of the same batch, as a fallback signs it.
    let twin = sdk_reading(&mut NodeNonce::storing(Some(1))).await;
    let legacy = async |recipients: &[Identifier]| {
        let mut builder = BatchBuilder::new(OWNER, u64::MAX);
        for recipient in recipients {
            builder = builder.with_item(mint(0, Some(*recipient)));
        }
        let intent = builder.build_at(&twin, &key, &signer, None, &version).await;
        intent.unwrap().attempts()[0].raw().clone()
    };
    let fallback = legacy(&[OWNER, OWNER]).await;

    let mut again = signed_batch(&sdk, &version, 2).await.unwrap();
    assert_eq!(again.attempts()[0].id(), id);
    let kept = [again.attempts()[0].raw().clone(), fallback.clone()];
    // Another number of items, and the same number over the same nonces for someone else.
    for other in [legacy(&[OWNER; 3]).await, legacy(&[OWNER, OTHER]).await] {
        let mixed = [fallback.clone(), other];
        assert!(again.adopt_attempts(&mixed).is_err());
        assert_eq!(again.attempts().len(), 1, "nothing is taken over");
    }
    again.adopt_attempts(&kept).unwrap();
    again.adopt_attempts(&kept).unwrap();
    let ids: Vec<_> = again.attempts().iter().map(|a| a.id()).collect();
    assert_eq!(ids, [id, fallback.id()]);
}

/// The split attempt is refused for its witness, and the submit is cancelled while the caller
/// keeps the fallback: nothing of that call is with a node. The batch is lent like any other
/// refused one, after the next refusal and after a drop alone.
#[tokio::test]
async fn should_not_count_a_submit_cancelled_before_the_fallback_was_sent() {
    for refused_again in [true, false] {
        let sdk = sdk_reading(&mut NodeNonce::storing(Some(1))).await;
        let version = eight_item_version();
        let (_, signer) = signer();
        let mut intent = signed_batch(&sdk, &version, 2).await.unwrap();
        let TransportError::Grpc(status) = match witness_refusal(false).inner {
            DapiClientError::Transport(error) => error,
            error => panic!("{error:?}"),
        };
        let relay = StatusRelay(status);
        let keep = |_: &BatchAttempt| std::future::pending::<Result<(), BatchError>>();
        let submit = intent.submit_with_before_fallback_send(&signer, None, Some(&relay), keep);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), submit)
                .await
                .is_err(),
            "cancelled while the fallback is kept"
        );
        assert_eq!(intent.attempts().len(), 2);
        if refused_again {
            let refuse = |_: &BatchAttempt| {
                std::future::ready(Err(BatchError::from(Error::Generic("not kept".into()))))
            };
            intent
                .submit_with_before_fallback_send(&signer, None, Some(&relay), refuse)
                .await
                .unwrap_err();
            assert!(intent.refused_on_arrival());
        }
        drop(intent);
        assert_eq!(reserve_singleton(&sdk).await, 2);
    }
}

/// Two replacements that store different bytes are not one batch, though their values compare
/// as equal numbers.
#[test]
fn should_tell_apart_operations_platform_stores_differently() {
    let replacing = |number: f64| BatchTransitionV1 {
        owner_id: OWNER,
        transitions: vec![BatchedTransition::Document(DocumentTransition::Replace(
            DocumentReplaceTransitionV0 {
                base: DocumentBaseTransitionV0 {
                    id: Identifier::new([9; 32]),
                    identity_contract_nonce: 2,
                    document_type_name: "reading".into(),
                    data_contract_id: CONTRACT,
                }
                .into(),
                revision: 2,
                data: [("number".to_string(), Value::Float(number))].into(),
            }
            .into(),
        ))],
        ..Default::default()
    };
    assert_eq!(replacing(0.0), replacing(-0.0), "equal as values");
    assert_ne!(
        operation(&replacing(0.0)).unwrap(),
        operation(&replacing(-0.0)).unwrap()
    );
    let signed = BatchTransitionV1 {
        signature: vec![1; 65].into(),
        ..replacing(0.0)
    };
    assert_eq!(
        operation(&signed).unwrap(),
        operation(&replacing(0.0)).unwrap()
    );
}
