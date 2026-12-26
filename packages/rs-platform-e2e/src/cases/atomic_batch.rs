use super::documents;
use crate::{
    case,
    context::{CaseContext, WriteKind},
    fixtures::contracts::batch_notes,
    identity::TestIdentity,
    runner::{Case, Funding, Requirement},
};
use anyhow::{bail, ensure, Context, Result};
use async_trait::async_trait;
use dapi_grpc::platform::v0::{
    wait_for_state_transition_result_request::{
        Version as RequestVersion, WaitForStateTransitionResultRequestV1,
    },
    wait_for_state_transition_result_response::{
        wait_for_state_transition_result_response_v1::Result as WaitResult,
        Version as ResponseVersion,
    },
    WaitForStateTransitionResultRequest,
};
use dash_sdk::{
    drive::query::{WhereClause, WhereOperator},
    platform::{
        transition::{
            batch::{
                BatchBuilder, BatchError, BatchIntent, BatchItem, DocumentAction, EntryState,
                StateKey, StateValue, VerifiedTransactionReceipt as Receipt,
            },
            broadcast::{BroadcastStateTransition, StateTransitionWaitResult},
        },
        DocumentQuery, Fetch, FetchMany,
    },
    Error,
};
use dpp::{
    consensus::codes::ErrorWithCode,
    data_contract::accessors::v0::DataContractV0Getters,
    document::{Document, DocumentV0, DocumentV0Getters},
    identity::accessors::IdentityGettersV0,
    platform_value::Value,
    prelude::{DataContract, Identity},
    serialization::PlatformSerializable,
    state_transition::{
        proof_result::{
            StateTransitionProofGuarantee::ExecutionProved, StateTransitionProofResult,
        },
        split_form::RawStateTransition,
        StateTransition,
    },
};
use rs_dapi_client::{DapiRequestExecutor, RequestSettings};
use std::{collections::BTreeMap, sync::Arc};

pub fn cases() -> Vec<Case> {
    vec![
        Case {
            requires: &[Requirement::Faucet, Requirement::MinProtocol(16)],
            core_blocks: 1,
            funding: &[Funding::AssetLock(16_000_000)],
            ..case!(
                "documents::should_prove_a_single_item_batch_with_its_receipt",
                Full,
                ["AtomicBatch#1"],
                singleton
            )
        },
        Case {
            requires: &[Requirement::Faucet, Requirement::MinProtocol(16)],
            core_blocks: 1,
            funding: &[Funding::AssetLock(16_000_000)],
            ..case!(
                "documents::should_enforce_the_batch_cap_or_apply_a_batch_atomically",
                Full,
                ["AtomicBatch#2"],
                probe
            )
        },
    ]
}

const TAGS: [&str; 2] = ["first", "second"];
const CONFLICT: &str = "atomic-conflict";

fn properties(tag: &str) -> BTreeMap<String, Value> {
    BTreeMap::from([("tag".into(), Value::Text(tag.into()))])
}

struct Notes {
    ctx: Arc<CaseContext>,
    owner: TestIdentity,
    contract: Arc<DataContract>,
}

impl Notes {
    async fn publish(ctx: Arc<CaseContext>) -> Result<Self> {
        let owner = ctx.new_identity(16_000_000).await?;
        let fixture = batch_notes(owner.identity.id(), ctx.e2e().sdk.version())?;
        let contract = Arc::new(ctx.publish_contract(&fixture, &owner).await?);
        Ok(Self {
            ctx,
            owner,
            contract,
        })
    }

    async fn intent(&self, tags: &[&str]) -> Result<BatchIntent<'_>> {
        let sdk = &self.ctx.e2e().sdk;
        let owner = self.owner.identity.id();
        // Publication is proved, but the node serving this read can be behind it.
        let balance = self
            .ctx
            .eventually("batch owner balance", || async {
                Ok(Identity::fetch(sdk, owner).await?.map(|i| i.balance()))
            })
            .await?;
        let mut builder = BatchBuilder::new(owner, balance);
        for tag in tags {
            let entropy: [u8; 32] = rand::random();
            let document = Document::V0(DocumentV0 {
                owner_id: owner,
                id: Document::generate_document_id(
                    &self.contract.id(),
                    &owner,
                    "note",
                    &entropy,
                    0,
                    sdk.version(),
                )?,
                properties: properties(tag),
                ..Default::default()
            });
            builder = builder.with_item(BatchItem::Document {
                action: DocumentAction::Create { entropy },
                document: Box::new(document),
                document_type: self.contract.document_type_for_name("note")?,
                payment: None,
                options: Default::default(),
            });
        }
        let mut intent = builder
            .build(sdk, &self.owner.keys[1].0, &self.owner.signer, None)
            .await?;
        self.ctx.permit_broadcast()?;
        intent.submit(&self.owner.signer, None, None).await?;
        Ok(intent)
    }

    async fn pair(&self, tags: [&str; 2]) -> Result<StateTransition> {
        documents::create_batch(
            &self.ctx,
            &self.contract,
            "note",
            &self.owner,
            self.owner.identity.id(),
            tags.map(properties),
        )
        .await
    }

    async fn absent(&self, tag: &str, minimum: u64) -> Result<u64> {
        let query = DocumentQuery::new(self.contract.clone(), "note")?.with_where(WhereClause {
            field: "tag".into(),
            operator: WhereOperator::Equal,
            value: Value::Text(tag.into()),
        });
        self.ctx
            .eventually("proved absence of batch tag", || async {
                let (docs, meta) =
                    Document::fetch_many_with_metadata(&self.ctx.e2e().sdk, query.clone(), None)
                        .await?;
                if meta.height < minimum {
                    return Ok(None);
                }
                ensure!(
                    docs.values().all(Option::is_none),
                    "Found {tag} at height {}",
                    meta.height
                );
                Ok(Some(meta.height))
            })
            .await
    }
}

fn success(
    ctx: &CaseContext,
    wait: StateTransitionWaitResult,
) -> Result<StateTransitionProofResult> {
    let typed = wait.into_typed::<StateTransitionProofResult>()?;
    ctx.accept(&typed, WriteKind::DocumentCreate)?;
    let receipt = typed.receipt.context("Missing batch success receipt")?;
    ensure!(
        receipt.code == 0 && receipt.block_height > 0 && receipt.gas_used > 0,
        "Unexpected batch receipt {receipt:?}"
    );
    Ok(typed.value)
}

async fn singleton(ctx: Arc<CaseContext>) -> Result<()> {
    let notes = Notes::publish(ctx).await?;
    let mut intent = notes.intent(&["singleton"]).await?;
    let StateTransitionProofResult::VerifiedDocuments(docs) =
        success(&notes.ctx, intent.wait().await?)?
    else {
        bail!("Expected verified documents");
    };
    ensure!(
        docs.len() == 1
            && docs
                .values()
                .next()
                .and_then(Option::as_ref)
                .is_some_and(|doc| doc.properties() == &properties("singleton")),
        "Expected the singleton document"
    );
    Ok(())
}

async fn probe(ctx: Arc<CaseContext>) -> Result<()> {
    let notes = Notes::publish(ctx).await?;
    let sdk = &notes.ctx.e2e().sdk;
    let transition = notes.pair(TAGS).await?;
    notes.ctx.permit_broadcast()?;
    match admission(transition.broadcast(sdk, None).await.map_err(Into::into))? {
        Cap::One => {
            println!("Atomic batch: cap = 1");
            tracing::info!("Atomic batch: cap = 1");
            // An admission refusal has no receipt height. Bound both tag
            // proofs by a proved read of the owner after the refusal.
            let minimum = notes
                .ctx
                .eventually("batch owner after refusal", || async {
                    let (owner, meta) =
                        Identity::fetch_with_metadata(sdk, notes.owner.identity.id(), None).await?;
                    Ok(owner.map(|_| meta.height).filter(|height| *height > 0))
                })
                .await?;
            for tag in TAGS {
                notes.absent(tag, minimum).await?;
            }
        }
        Cap::Multiple => {
            println!("Atomic batch: cap > 1");
            tracing::info!("Atomic batch: cap > 1");
            let wait = transition
                .wait_for_outcome(sdk, ExecutionProved, None)
                .await?;
            verify_pair(
                &notes.ctx,
                wait,
                &notes,
                sdk.version()
                    .system_limits
                    .max_transitions_in_documents_batch,
            )
            .await?;
        }
    }
    Ok(())
}

#[async_trait]
impl ConflictSource for Notes {
    async fn intent_refusal(&self) -> Result<BatchError> {
        // Admission must succeed. Only a refusal from the wait is a candidate.
        let mut intent = self.intent(&[CONFLICT, CONFLICT]).await?;
        intent
            .wait()
            .await
            .err()
            .context("Conflicting pair succeeded")
    }

    async fn submit_raw(&self) -> Result<RawStateTransition> {
        let pair = self.pair([CONFLICT, CONFLICT]).await?;
        let raw = RawStateTransition {
            transaction: pair.serialize_to_bytes()?,
            witness: None,
        };
        self.ctx.permit_broadcast()?;
        raw.broadcast(&self.ctx.e2e().sdk, None).await?;
        Ok(raw)
    }

    async fn hint(&self, id: [u8; 32]) -> Result<(u32, Option<u32>)> {
        let request = WaitForStateTransitionResultRequest {
            version: Some(RequestVersion::V1(WaitForStateTransitionResultRequestV1 {
                state_transition_hash: id.to_vec(),
                prove: true,
                ..Default::default()
            })),
        };
        let response = self
            .ctx
            .e2e()
            .sdk
            .execute(request, RequestSettings::default())
            .await?
            .inner;
        let Some(ResponseVersion::V1(wait)) = response.version else {
            bail!("Expected Wait V1")
        };
        let Some(WaitResult::Error(error)) = wait.result else {
            bail!("Expected a conflicting pair refusal")
        };
        Ok((error.code, error.item_index))
    }

    async fn receipt(&self, raw: &RawStateTransition) -> Result<Option<Receipt>> {
        Ok(self
            .ctx
            .e2e()
            .sdk
            .verified_transition_receipt(raw, None)
            .await?)
    }

    async fn absence_height(&self, minimum: u64) -> Result<u64> {
        self.absent(CONFLICT, minimum).await
    }
}

#[derive(Debug, PartialEq)]
enum Cap {
    One,
    Multiple,
}

// Only a direct broadcast can select the active cap. BatchBuilder can return
// the same consensus code before it has contacted a node.
fn admission(result: Result<()>) -> Result<Cap> {
    match result {
        Ok(()) => Ok(Cap::Multiple),
        Err(error) => {
            let Some(cause) = error
                .downcast_ref::<Error>()
                .and_then(Error::consensus_error)
            else {
                return Err(error.context("not a node answer"));
            };
            if cause.code() != 10412 {
                return Err(error);
            }
            Ok(Cap::One)
        }
    }
}

#[async_trait]
trait ConflictSource: Sync {
    async fn intent_refusal(&self) -> Result<BatchError>;
    async fn submit_raw(&self) -> Result<RawStateTransition>;
    async fn hint(&self, id: [u8; 32]) -> Result<(u32, Option<u32>)>;
    async fn receipt(&self, raw: &RawStateTransition) -> Result<Option<Receipt>>;
    async fn absence_height(&self, minimum: u64) -> Result<u64>;
}

async fn verify_pair(
    ctx: &CaseContext,
    wait: StateTransitionWaitResult,
    source: &impl ConflictSource,
    client_cap: u16,
) -> Result<()> {
    let StateTransitionProofResult::VerifiedBatchFinalState(state) = success(ctx, wait)? else {
        bail!("Expected merged batch state");
    };
    ensure!(state.items.len() == 2, "Expected two items");
    for (index, item) in state.items.iter().enumerate() {
        ensure!(
            usize::from(item.item_index) == index,
            "Out-of-order item {}",
            item.item_index
        );
        let entry = item
            .entries
            .iter()
            .find(|entry| matches!(entry.key, StateKey::Document { .. }))
            .context("Missing document entry")?;
        let EntryState::Value(StateValue::Document(doc)) = &entry.state else {
            bail!("Document absent for item {index}");
        };
        ensure!(
            doc.properties() == &properties(TAGS[index]),
            "Unexpected tag at {index}"
        );
    }

    let (receipt, code, index) = if client_cap > 1 {
        let error = source.intent_refusal().await?;
        let BatchError::Refused(refusal) = error else {
            return Err(error.into());
        };
        (refusal.receipt, refusal.error.code(), refusal.item_index)
    } else {
        let raw = source.submit_raw().await?;
        let (code, index) = source.hint(raw.id()).await?;
        // The wait event can arrive before the status index catches up.
        let receipt = ctx
            .eventually("receipt of the conflicting pair", || source.receipt(&raw))
            .await?;
        (Some(receipt), code, index)
    };
    let minimum = receipt
        .context("Missing paid refusal receipt")?
        .block_height;
    let height = source.absence_height(minimum).await?;
    check_evidence(receipt, code, index, height)
}

fn check_evidence(
    receipt: Option<Receipt>,
    code: u32,
    index: Option<u32>,
    height: u64,
) -> Result<()> {
    let receipt = receipt.context("Missing paid refusal receipt")?;
    ensure!(
        receipt.code == 40105 && receipt.gas_used > 0 && receipt.block_height > 0,
        "Unexpected refusal receipt {receipt:?}"
    );
    ensure!(
        code == receipt.code && index == Some(1),
        "Node-reported code {code}, item {index:?} for {receipt:?}"
    );
    ensure!(
        height >= receipt.block_height,
        "Absence at {height} predates {receipt:?}"
    );
    Ok(())
}

#[cfg(test)]
mod tests;
