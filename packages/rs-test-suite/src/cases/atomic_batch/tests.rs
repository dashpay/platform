use super::*;
use crate::{
    context::offline,
    identity::{key_set, signer},
    runner::RunOptions,
};
use dash_sdk::{
    platform::transition::{
        batch::{
            BatchItemKind, BatchItemResult, BatchRefusal, StateEntry, VerifiedBatchFinalState,
        },
        broadcast::StateBeforeBlockVerification,
    },
    Error,
};
use dpp::{
    consensus::{
        codes::ErrorWithCode,
        state::document::duplicate_unique_index_error::DuplicateUniqueIndexError,
    },
    data_contract::accessors::v0::DataContractV0Getters,
    document::{Document, DocumentV0},
    prelude::Identifier,
    state_transition::proof_result::StateTransitionProofOutcome,
    version::PlatformVersion,
};
use rand::{rngs::StdRng, SeedableRng};
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
async fn should_only_take_the_cap_branch_for_a_node_answer() {
    let pv = PlatformVersion::latest();
    let context = offline(pv.protocol_version);
    let owner = Identifier::from([1; 32]);
    let contract = batch_notes(owner, pv).unwrap();
    let keys = key_set(&mut StdRng::seed_from_u64(42), pv).unwrap();
    let mut builder = BatchBuilder::new(owner, 1_000_000_000);
    let cap = context
        .sdk
        .version()
        .system_limits
        .max_transitions_in_documents_batch;
    for i in 0..=cap {
        let mut entropy = [0; 32];
        entropy[..2].copy_from_slice(&i.to_le_bytes());
        builder = builder.with_item(BatchItem::Document {
            action: DocumentAction::Create { entropy },
            document: Box::new(Document::V0(DocumentV0 {
                owner_id: owner,
                properties: properties(&i.to_string()),
                ..Default::default()
            })),
            document_type: contract.document_type_for_name("note").unwrap(),
            payment: None,
            options: Default::default(),
        });
    }
    let local = builder
        .build(&context.sdk, &keys[1].0, &signer(&keys), None)
        .await
        .err()
        .unwrap();
    let BatchError::Refused(ref detail) = local else {
        panic!("unexpected error {local:?}")
    };
    assert_eq!(detail.error.code(), 10412);
    let node = Error::from(detail.error.clone());
    assert!(admission(Err(local.into()))
        .unwrap_err()
        .to_string()
        .contains("not a node answer"));
    assert_eq!(admission(Err(node.into())).unwrap(), Cap::One);
    assert_eq!(admission(Ok(())).unwrap(), Cap::Multiple);
    assert!(admission(Err(Error::InvalidRequest("local".into()).into())).is_err());
}

const PAID: Receipt = Receipt {
    code: 40105,
    block_height: 50,
    gas_used: 7,
};

#[test]
fn should_require_matching_paid_receipt_item_and_fresh_absence() {
    check_evidence(Some(PAID), 40105, Some(1), 50).unwrap();
    for (receipt, code, index, height) in [
        (None, 40105, Some(1), 50),
        (Some(Receipt { code: 0, ..PAID }), 0, Some(1), 50),
        (
            Some(Receipt {
                code: 40106,
                ..PAID
            }),
            40106,
            Some(1),
            50,
        ),
        (Some(PAID), 40106, Some(1), 50),
        (
            Some(Receipt {
                gas_used: 0,
                ..PAID
            }),
            40105,
            Some(1),
            50,
        ),
        (Some(PAID), 40105, Some(0), 50),
        (Some(PAID), 40105, None, 50),
        (Some(PAID), 40105, Some(1), 49),
    ] {
        assert!(check_evidence(receipt, code, index, height).is_err());
    }
}

struct Fake {
    cap: u16,
    index: Option<u32>,
    receipt_reads: AtomicUsize,
}

fn raw() -> RawStateTransition {
    RawStateTransition {
        transaction: vec![1, 2, 3],
        witness: None,
    }
}

#[async_trait]
impl ConflictSource for Fake {
    async fn intent_refusal(&self) -> Result<BatchError> {
        assert_eq!(self.cap, 2);
        Ok(BatchError::Refused(Box::new(BatchRefusal {
            error: DuplicateUniqueIndexError::new(Identifier::from([0; 32]), vec!["tag".into()])
                .into(),
            item_index: self.index,
            receipt: Some(PAID),
            state_around_block: None,
        })))
    }
    async fn submit_raw(&self) -> Result<RawStateTransition> {
        assert_eq!(self.cap, 1);
        Ok(raw())
    }
    async fn hint(&self, id: [u8; 32]) -> Result<(u32, Option<u32>)> {
        assert_eq!(id, raw().id());
        Ok((40105, self.index))
    }
    async fn receipt(&self, submitted: &RawStateTransition) -> Result<Option<Receipt>> {
        assert_eq!(submitted.transaction, raw().transaction);
        let reads = self.receipt_reads.fetch_add(1, Ordering::Relaxed);
        Ok((reads > 0).then_some(PAID))
    }
    async fn absence_height(&self, minimum: u64) -> Result<u64> {
        assert_eq!(minimum, PAID.block_height);
        Ok(minimum + 1)
    }
}

fn merged(tags: [&str; 2]) -> StateTransitionWaitResult {
    let items = tags
        .into_iter()
        .enumerate()
        .map(|(i, tag)| {
            let id = Identifier::from([i as u8; 32]);
            BatchItemResult {
                item_index: i as u16,
                kind: BatchItemKind::DocumentCreate,
                entries: vec![StateEntry {
                    key: StateKey::Document {
                        contract_id: Identifier::from([1; 32]),
                        document_type: "note".into(),
                        document_id: id,
                        contested: false,
                    },
                    state: EntryState::Value(StateValue::Document(Box::new(Document::V0(
                        DocumentV0 {
                            id,
                            properties: properties(tag),
                            ..Default::default()
                        },
                    )))),
                }],
            }
        })
        .collect();
    StateTransitionWaitResult {
        outcome: StateTransitionProofOutcome::affected_state(
            StateTransitionProofResult::VerifiedBatchFinalState(VerifiedBatchFinalState {
                items,
                batch_entries: vec![],
            }),
        ),
        metadata: Default::default(),
        receipt: Some(Receipt {
            code: 0,
            block_height: 49,
            gas_used: 10,
        }),
        state_before_block: StateBeforeBlockVerification::NotInResponse,
    }
}

#[tokio::test(start_paused = true)]
async fn should_check_both_intent_and_raw_conflicts_when_the_node_admits_pairs() {
    let ctx = CaseContext::new(
        offline(PlatformVersion::latest().protocol_version),
        cases()[1],
        &RunOptions::default(),
    );
    for cap in [1, 2] {
        let source = Fake {
            cap,
            index: Some(1),
            receipt_reads: AtomicUsize::new(0),
        };
        verify_pair(&ctx, merged(TAGS), &source, cap).await.unwrap();
        assert_eq!(
            source.receipt_reads.load(Ordering::Relaxed),
            if cap == 1 { 2 } else { 0 }
        );
        let mut unproved = merged(TAGS);
        unproved.receipt = None;
        assert!(verify_pair(&ctx, unproved, &source, cap).await.is_err());
        assert!(verify_pair(&ctx, merged(["second", "first"]), &source, cap)
            .await
            .is_err());
        assert!(verify_pair(
            &ctx,
            merged(TAGS),
            &Fake {
                cap,
                index: Some(0),
                receipt_reads: AtomicUsize::new(0),
            },
            cap
        )
        .await
        .is_err());
    }
}
