//! One owned, ordered input list. The SDK reserves nonces, signs and keeps
//! the signed attempt alive across ambiguous submissions and repeated waits.

use super::fallback_persistence::{persist_fallback, BeforeFallbackSendJs};
use super::wait_result::{
    BatchErrorWasm, StateTransitionWaitResultWasm, VerifiedTransactionReceiptWasm,
};
use crate::settings::PutSettingsInput;
use crate::{sdk::WasmSdk, WasmSdkError};
use dash_sdk::dpp::data_contract::accessors::v0::DataContractV0Getters;
use dash_sdk::dpp::document::DocumentV0Setters;
use dash_sdk::dpp::identity::IdentityPublicKey;
use dash_sdk::dpp::prelude::{DataContract, Identifier};
use dash_sdk::dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dash_sdk::dpp::state_transition::batch_transition::batched_transition::{
    document_transition::DocumentTransition,
    BatchedTransitionRef, ShareTransition, TokenTransition,
};
use dash_sdk::dpp::state_transition::batch_transition::document_base_transition::document_base_transition_trait::DocumentBaseTransitionAccessors;
use dash_sdk::dpp::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
use dash_sdk::dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use dash_sdk::dpp::state_transition::StateTransition;
use dash_sdk::dpp::tokens::token_payment_info::TokenPaymentInfo;
use dash_sdk::platform::transition::batch::{
    BatchBuilder, BatchError, BatchIntent, BatchItem, BatchNonceResolution, DocumentAction,
    VerifiedTransactionReceipt,
};
use dash_sdk::platform::transition::broadcast::StateTransitionWaitResult;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::{Error, Sdk};
use futures::channel::{mpsc, oneshot};
use futures::StreamExt;
use std::collections::{btree_map::Entry, BTreeMap};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::spawn_local;
use wasm_dpp2::state_transitions::batch::action_fee_agreement::DocumentActionFeeAgreementWasm;
use wasm_dpp2::state_transitions::batch::share_transition::ShareTransitionWasm;
use wasm_dpp2::state_transitions::batch::token_payment_info::TokenPaymentInfoWasm;
use wasm_dpp2::state_transitions::batch::token_transition::TokenTransitionWasm;
use wasm_dpp2::utils::{
    try_from_options, try_from_options_optional, try_from_options_optional_with,
    try_from_options_with, try_to_array, try_to_string, try_to_u64, try_to_wasm_mut,
    try_vec_to_fixed_bytes,
};
use wasm_dpp2::{
    DocumentWasm, IdentifierWasm, IdentityPublicKeyWasm, IdentitySignerWasm,
    RawStateTransitionWasm, StateTransitionWasm,
};

#[wasm_bindgen(typescript_custom_section)]
const BATCH_OPTIONS: &str = r#"
export interface BatchDocumentOptions {
    document: Document;
    tokenPaymentInfo?: TokenPaymentInfo;
    actionFeeAgreement?: DocumentActionFeeAgreement;
    signerIdentityId?: IdentifierLike;
}

/**
 * Building the batch gives the `Document` of each `documentCreate` the id it is created with:
 * the id commits to a nonce reserved then, so read `document.id` only afterwards. Give each
 * create its own `Document`: one object holds one id.
 *
 * A token transition and a fee share transition with nonce 0 request automatic nonce
 * assignment. A batch carrying a fee share transition (protocol version 16) takes a CRITICAL
 * key, and its result is the final state of the keys every item names, not evidence that an
 * item executed.
 */
export type BatchItem =
    | { type: 'token'; transition: TokenTransition }
    | { type: 'share'; transition: ShareTransition }
    | (BatchDocumentOptions & (
        | { type: 'documentCreate'; contestFund?: bigint }
        | { type: 'documentReplace' | 'documentDelete' | 'documentErase' }
        | { type: 'documentTransfer'; recipient: IdentifierLike }
        | { type: 'documentPurchase' | 'documentUpdatePrice'; price: bigint }
    ));

export interface BatchOptions {
    ownerId: IdentifierLike;
    /** Known balance in credits. Admission can require a higher reserve. */
    balance: bigint;
    identityKey: IdentityPublicKey;
    signer: IdentitySigner;
    settings?: PutSettings;
}
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "BatchOptions & { items: BatchItem[] }")]
    pub type BatchOptionsJs;
}

struct DocumentInput {
    action: DocumentAction,
    document: DocumentWasm,
    /// The caller's `Document` object that `document` was read from.
    source: JsValue,
    payment: Option<TokenPaymentInfo>,
    options: StateTransitionCreationOptions,
}

enum ItemInput {
    Document(Box<DocumentInput>),
    Token(Box<TokenTransition>),
    Share(Box<ShareTransition>),
}

impl ItemInput {
    fn read(item: &JsValue, settings: PutSettings) -> Result<Self, WasmSdkError> {
        let kind = try_from_options_with(item, "type", |v| try_to_string(v, "type"))?;
        if kind == "token" {
            return Ok(Self::Token(Box::new(
                try_from_options::<TokenTransitionWasm>(item, "transition")?.into(),
            )));
        }
        if kind == "share" {
            return Ok(Self::Share(Box::new(
                try_from_options::<ShareTransitionWasm>(item, "transition")?.into(),
            )));
        }
        let (source, document) = try_from_options_with(item, "document", |value| {
            DocumentWasm::try_from(value).map(|document| (value.clone(), document))
        })?;
        let price = || try_from_options_with(item, "price", |v| try_to_u64(v, "price"));
        let action = match kind.as_str() {
            "documentCreate" => DocumentAction::Create {
                entropy: try_vec_to_fixed_bytes(
                    document.entropy().ok_or_else(|| {
                        WasmSdkError::invalid_argument("Missing document entropy")
                    })?,
                    "entropy",
                )?,
            },
            "documentReplace" => DocumentAction::Replace,
            "documentDelete" => DocumentAction::Delete,
            "documentErase" => DocumentAction::Erase,
            "documentTransfer" => DocumentAction::Transfer {
                recipient: try_from_options::<IdentifierWasm>(item, "recipient")?.into(),
            },
            "documentPurchase" => DocumentAction::Purchase { price: price()? },
            "documentUpdatePrice" => DocumentAction::UpdatePrice { price: price()? },
            _ => {
                return Err(WasmSdkError::invalid_argument(format!(
                    "Unknown batch item type: {kind}"
                )))
            }
        };
        let options = StateTransitionCreationOptions {
            action_fee_agreement: try_from_options_optional::<DocumentActionFeeAgreementWasm>(
                item,
                "actionFeeAgreement",
            )?
            .map(Into::into),
            signer_identity_id: try_from_options_optional::<IdentifierWasm>(
                item,
                "signerIdentityId",
            )?
            .map(Into::into),
            contest_fund: try_from_options_optional_with(item, "contestFund", |v| {
                try_to_u64(v, "contestFund")
            })?,
            ..settings
                .state_transition_creation_options
                .unwrap_or_default()
        };
        let payment = try_from_options_optional::<TokenPaymentInfoWasm>(item, "tokenPaymentInfo")?
            .map(Into::into);
        Ok(Self::Document(Box::new(DocumentInput {
            action,
            document,
            source,
            payment,
            options,
        })))
    }

    fn source_document(&self) -> Option<JsValue> {
        match self {
            Self::Document(doc) => Some(doc.source.clone()),
            Self::Token(_) | Self::Share(_) => None,
        }
    }

    fn into_item(
        self,
        contracts: &BTreeMap<Identifier, DataContract>,
    ) -> Result<BatchItem<'_>, BatchErrorWasm> {
        match self {
            Self::Token(token) => Ok(BatchItem::Token(*token)),
            Self::Share(share) => Ok(BatchItem::Share(*share)),
            Self::Document(doc) => {
                let id: Identifier = doc.document.data_contract_id().into();
                let contract = contracts.get(&id).ok_or_else(|| {
                    BatchError::from(Error::InvalidRequest("Missing document contract".into()))
                })?;
                let document_type = contract
                    .document_type_for_name(&doc.document.document_type_name())
                    .map_err(|e| BatchError::from(Error::InvalidRequest(e.to_string())))?;
                Ok(BatchItem::Document {
                    action: doc.action,
                    document: Box::new(doc.document.into()),
                    document_type,
                    payment: doc.payment,
                    options: doc.options,
                })
            }
        }
    }
}

struct Input {
    owner: Identifier,
    balance: u64,
    key: IdentityPublicKey,
    signer: IdentitySignerWasm,
    items: Vec<ItemInput>,
    settings: PutSettings,
}

impl Input {
    fn read(options: &JsValue) -> Result<Self, WasmSdkError> {
        let settings = try_from_options_optional::<PutSettingsInput>(options, "settings")?
            .map(Into::into)
            .unwrap_or_default();
        let items = try_from_options_with(options, "items", |v| try_to_array(v, "items"))?
            .iter()
            .map(|item| ItemInput::read(&item, settings))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            owner: try_from_options::<IdentifierWasm>(options, "ownerId")?.into(),
            balance: try_from_options_with(options, "balance", |v| try_to_u64(v, "balance"))?,
            key: IdentityPublicKeyWasm::try_from_options(options, "identityKey")?.into(),
            signer: IdentitySignerWasm::try_from_options(options, "signer")?,
            items,
            settings,
        })
    }

    async fn build<'a>(
        self,
        sdk: &'a Sdk,
        contracts: &BTreeMap<Identifier, DataContract>,
    ) -> Result<(BatchIntent<'a>, IdentitySignerWasm), BatchErrorWasm> {
        let mut builder = BatchBuilder::new(self.owner, self.balance).with_settings(self.settings);
        for item in self.items {
            builder = builder.with_item(item.into_item(contracts)?);
        }
        let intent = builder
            .build(sdk, &self.key, &self.signer, None)
            .await
            .map_err(BatchErrorWasm::from)?;
        Ok((intent, self.signer))
    }
}

/// A new document's id can commit to the identity contract nonce of its create, which is
/// reserved only while the batch is built. Give the caller's `Document` of each create the id
/// it was signed with, as `new DocumentCreateTransition(...)` does. `documents` holds one entry
/// per batch item, in wire order.
fn write_created_ids(
    transition: &StateTransitionWasm,
    documents: &[Option<JsValue>],
) -> Result<(), WasmSdkError> {
    let StateTransition::Batch(batch) = StateTransition::from(transition) else {
        return Err(WasmSdkError::generic("Signed batch is not a batch"));
    };
    for (item, document) in batch.transitions_iter().zip(documents) {
        let (BatchedTransitionRef::Document(DocumentTransition::Create(create)), Some(document)) =
            (item, document)
        else {
            continue;
        };
        // A caller that freed its `Document` during the build has no id left to read.
        if let Ok(mut document) = try_to_wasm_mut::<DocumentWasm>(document, "Document") {
            document.inner_mut().set_id(create.base().id());
        }
    }
    Ok(())
}

fn missing_attempt() -> BatchError {
    Error::InvalidRequest("Missing signed batch attempt".into()).into()
}

type Reply<T> = oneshot::Sender<Result<T, BatchError>>;

enum Command {
    Submit(Reply<()>),
    SubmitWithPersistence(BeforeFallbackSendJs, oneshot::Sender<Result<(), JsValue>>),
    Attempts(Reply<Vec<RawStateTransitionWasm>>),
    Wait(Reply<StateTransitionWaitResult>),
    Resolve(Reply<Option<VerifiedTransactionReceipt>>),
    Reconcile(Reply<BatchNonceResolution>),
}

/// Retain this handle after a timeout or an unproved refusal. Reusing it sends
/// the original signed bytes. Call free() when finished to release the signer.
#[wasm_bindgen(js_name = BatchIntent)]
pub struct BatchIntentWasm {
    sdk: WasmSdk,
    transition: StateTransitionWasm,
    commands: mpsc::UnboundedSender<Command>,
}

impl BatchIntentWasm {
    async fn request<T>(
        &self,
        command: impl FnOnce(Reply<T>) -> Command,
    ) -> Result<T, BatchErrorWasm> {
        let closed = || {
            BatchErrorWasm::from(BatchError::from(Error::InvalidRequest(
                "Batch intent closed".into(),
            )))
        };
        let (tx, rx) = oneshot::channel();
        self.commands
            .unbounded_send(command(tx))
            .map_err(|_| closed())?;
        rx.await.map_err(|_| closed())?.map_err(Into::into)
    }
}

#[wasm_bindgen(js_class = BatchIntent)]
impl BatchIntentWasm {
    /// A copy for inspection. Changes to it cannot alter the retained submission. From protocol
    /// version 16 its signature travels beside it, and it does not give the id the network knows
    /// the batch by: `id()` of the last of `attempts()` does.
    #[wasm_bindgen(getter)]
    pub fn transition(&self) -> StateTransitionWasm {
        self.transition.clone()
    }

    pub async fn submit(&self) -> Result<(), BatchErrorWasm> {
        self.request(Command::Submit).await
    }

    /// Persist the legacy attempt before sending it. Retry this method after
    /// a callback failure to persist the same bytes. Finish the callback before
    /// awaiting another operation on this batch intent.
    #[wasm_bindgen(js_name = submitWithBeforeFallbackSend)]
    pub async fn submit_with_before_fallback_send(
        &self,
        #[wasm_bindgen(js_name = beforeFallbackSend)] before_fallback_send: BeforeFallbackSendJs,
    ) -> Result<(), JsValue> {
        let closed = || WasmSdkError::generic("Batch intent closed");
        let (tx, rx) = oneshot::channel();
        self.commands
            .unbounded_send(Command::SubmitWithPersistence(before_fallback_send, tx))
            .map_err(|_| closed())?;
        rx.await.map_err(|_| closed())?
    }

    /// Copies of the signed pairs retained by Rust, in signing order. The last one is the one
    /// `submit` sends, and its `id()` is the id the network knows the batch by.
    pub async fn attempts(&self) -> Result<Vec<RawStateTransitionWasm>, BatchErrorWasm> {
        self.request(Command::Attempts).await
    }

    /// Wait again on the same signed bytes. A singleton keeps its original proof type.
    pub async fn wait(&self) -> Result<StateTransitionWaitResultWasm, JsValue> {
        self.sdk
            .prepare_state_transition_context(&(&self.transition).into())
            .await?;
        Ok(self.request(Command::Wait).await?.try_into()?)
    }

    #[wasm_bindgen(js_name = resolveByHash)]
    pub async fn resolve_by_hash(
        &self,
    ) -> Result<Option<VerifiedTransactionReceiptWasm>, BatchErrorWasm> {
        Ok(self.request(Command::Resolve).await?.map(Into::into))
    }

    /// Settle the batch's reserved nonces against proved state, and say what is now proved.
    /// `'stillPending'`: no proof ends the batch, so it keeps every nonce and nothing went
    /// back, whatever a node answered. `'included'`: a proved block holds the batch, which
    /// executed or was refused with a fee: the receipt of `wait()` or `resolveByHash()` says
    /// which. `'firstNonceConsumed'`: a first nonce of the batch is proved used, so it can not
    /// be included from now on. That does not say that it never was: the batch may itself have
    /// used the nonce, so call `resolveByHash()`. A missing receipt proves nothing: sign its
    /// items again only once it is known that the batch did not execute. In the last
    /// two the nonces proved usable went back to the SDK.
    #[wasm_bindgen(
        js_name = reconcileNonces,
        unchecked_return_type = "'stillPending' | 'included' | 'firstNonceConsumed'"
    )]
    pub async fn reconcile_nonces(&self) -> Result<String, BatchErrorWasm> {
        let resolution = match self.request(Command::Reconcile).await? {
            BatchNonceResolution::StillPending => "stillPending",
            BatchNonceResolution::Included => "included",
            BatchNonceResolution::FirstNonceConsumed => "firstNonceConsumed",
        };
        Ok(resolution.to_string())
    }
}

#[wasm_bindgen]
impl WasmSdk {
    /// Prepare and sign one atomic batch. No witness relay or Orchard signer
    /// is supplied by this SDK. Rust selects the form and checks the fee floor.
    /// On success the `Document` of each create holds the id it was signed with.
    #[wasm_bindgen(js_name = buildBatch)]
    pub async fn build_batch(&self, options: BatchOptionsJs) -> Result<BatchIntentWasm, JsValue> {
        let input = Input::read(&options)?;
        let mut contracts = BTreeMap::new();
        for item in &input.items {
            if let ItemInput::Document(doc) = item {
                let id = doc.document.data_contract_id().into();
                if let Entry::Vacant(entry) = contracts.entry(id) {
                    entry.insert(self.get_or_fetch_contract(id).await?);
                }
            }
        }
        let documents: Vec<_> = input.items.iter().map(ItemInput::source_document).collect();
        // The Rust intent borrows its SDK. Keep both in one local future so
        // JS can wait again without leaking the SDK or rebuilding the intent.
        let sdk = self.inner_sdk().clone();
        let (ready, signed) = oneshot::channel();
        let (commands, mut requests) = mpsc::unbounded();
        spawn_local(async move {
            let (mut intent, signer) = match input.build(&sdk, &contracts).await {
                Ok(pair) => pair,
                Err(e) => {
                    let _ = ready.send(Err(JsValue::from(e)));
                    return;
                }
            };
            drop(contracts);
            let Some(attempt) = intent.attempts().last() else {
                let _ = ready.send(Err(BatchErrorWasm::from(missing_attempt()).into()));
                return;
            };
            if ready.send(Ok(attempt.transition().clone().into())).is_err() {
                return;
            }
            while let Some(command) = requests.next().await {
                match command {
                    Command::Submit(reply) => {
                        let _ = reply.send(intent.submit(&signer, None, None).await);
                    }
                    Command::SubmitWithPersistence(callback, reply) => {
                        let mut failure = None;
                        let result = intent
                            .submit_with_before_fallback_send(&signer, None, None, |attempt| {
                                let attempt = attempt.raw().clone().into();
                                let failure = &mut failure;
                                async move {
                                    persist_fallback(callback.unchecked_into(), attempt, failure)
                                        .await
                                        .map_err(BatchError::Sdk)
                                }
                            })
                            .await;
                        let result = match failure {
                            Some(error) => Err(error.into()),
                            None => result.map_err(|error| BatchErrorWasm::from(error).into()),
                        };
                        let _ = reply.send(result);
                    }
                    Command::Attempts(reply) => {
                        let attempts = intent
                            .attempts()
                            .iter()
                            .map(|attempt| attempt.raw().clone().into())
                            .collect();
                        let _ = reply.send(Ok(attempts));
                    }
                    Command::Wait(reply) => {
                        let _ = reply.send(intent.wait().await);
                    }
                    Command::Resolve(reply) => {
                        let _ = reply.send(intent.resolve_by_hash().await);
                    }
                    Command::Reconcile(reply) => {
                        let _ = reply.send(intent.reconcile_nonces().await);
                    }
                }
            }
        });
        let transition = signed
            .await
            .map_err(|_| WasmSdkError::generic("Batch builder closed"))??;
        write_created_ids(&transition, &documents)?;
        Ok(BatchIntentWasm {
            sdk: self.clone(),
            transition,
            commands,
        })
    }
}

#[cfg(all(test, target_arch = "wasm32", feature = "dashpay-contract"))]
mod document_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use dash_sdk::dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dash_sdk::dpp::identity::SecurityLevel;
    use dash_sdk::dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
    use dash_sdk::dpp::state_transition::batch_transition::token_mint_transition::TokenMintTransitionV0;
    use dash_sdk::dpp::tokens::calculate_token_id;
    use dash_sdk::SdkBuilder;
    use drive_proof_verifier::types::IdentityContractNonceFetcher;

    #[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
    #[cfg_attr(not(target_arch = "wasm32"), tokio::test)]
    async fn should_fail_locally_below_the_floor_and_never_split_a_batch() {
        let mut sdk = SdkBuilder::new_mock().build().unwrap();
        let owner = Identifier::new([2; 32]);
        let contract = Identifier::new([3; 32]);
        // Only nonce discovery has a transport expectation. No signing key
        // or broadcast mock exists for either an individual or a batch send.
        sdk.mock()
            .expect_fetch((owner, contract), Some(IdentityContractNonceFetcher(0)))
            .await
            .unwrap();
        sdk.mock().set_response_height(42);
        // The active count limit admits one item. Larger lists fail earlier.
        let items = vec![ItemInput::Token(Box::new(TokenTransition::Mint(
            TokenMintTransitionV0 {
                base: TokenBaseTransitionV0 {
                    identity_contract_nonce: 0,
                    token_contract_position: 0,
                    data_contract_id: contract,
                    token_id: calculate_token_id(contract.as_bytes(), 0).into(),
                    using_group_info: None,
                }
                .into(),
                issued_to_identity_id: Some(owner),
                amount: 100,
                public_note: None,
            }
            .into(),
        )))];
        let input = Input {
            owner,
            items,
            balance: 1,
            key: IdentityPublicKeyV0 {
                security_level: SecurityLevel::CRITICAL,
                ..Default::default()
            }
            .into(),
            signer: IdentitySignerWasm::default(),
            settings: PutSettings::default(),
        };
        let error = input.build(&sdk, &BTreeMap::new()).await.err().unwrap();
        assert_eq!(error.kind(), "InsufficientBalance", "{}", error.message());
        assert_eq!(error.found(), Some(1));
        assert!(error.required().unwrap() > 1);
    }
}
