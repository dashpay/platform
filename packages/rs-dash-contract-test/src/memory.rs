//! A host that keeps the state of one contract in memory.

use crate::query;
use dash_contract_build::Package;
use dash_sdk_contract::context::Context;
use dash_sdk_contract::error::Result as ContractResult;
use dash_sdk_contract::host::native::with_host;
use dash_sdk_contract::value::ContractType;
use dashvm::abi::codec::encode;
use dashvm::abi::context::{Amount, Asset, Block, Caller, Context as CallContext, Right};
use dashvm::abi::host::{
    Bls12381Operation, ContractCall, HashFunction, HostRequest, HostResponse, JobRequest, Payment,
    Recipient,
};
use dashvm::abi::manifest::{Manifest, Method};
use dashvm::abi::value::{Document, Value};
use dashvm::abi::{Bucket, Id, MAIN_BUCKET};
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::property_constraints::DocumentSystemValues;
use dpp::data_contract::validate_document::DataContractDocumentValidationMethodsV0;
use dpp::prelude::{DataContract, Identifier};
use dpp::smart_contract::refusal::ContractRequestRefusal;
use dpp::smart_contract::value::from_contract_value;
use dpp::util::bls12_381::{compute, MAX_DOMAIN_BYTES};
use dpp::util::hash::hash_single;
use dpp::version::PlatformVersion;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use thiserror::Error;

/// Why the host does not do what it is asked for. It ends the call.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum Refusal {
    /// The host refuses the request, for a reason the network has too.
    #[error("{0}")]
    Request(#[from] ContractRequestRefusal),
    /// Platform's rules for documents do not allow the write.
    #[error("{0}")]
    Write(String),
    /// Only a `Sandbox` can answer this.
    #[error("the host in memory does not know about this: {0}")]
    Unknown(&'static str),
}

/// Everything a call may read and change, open to the test.
#[derive(Clone, Debug)]
pub struct MemoryHost {
    /// What the next call learns about itself. Its deposits and rights are those of one call.
    pub context: CallContext,
    /// The documents, by type.
    pub documents: BTreeMap<String, BTreeMap<Id, Document>>,
    /// What the buckets of the contract hold.
    pub buckets: BTreeMap<(Bucket, Asset), u64>,
    /// What the identities hold.
    pub balances: BTreeMap<(Id, Asset), u64>,
    /// Whose units of which token are frozen, by the token and the identity.
    pub frozen_tokens: BTreeSet<(Id, Id)>,
    /// The tokens that are paused.
    pub paused_tokens: BTreeSet<Id>,
    /// Who holds which role of the contract.
    pub roles: BTreeSet<(String, Id)>,
    /// The scheduled jobs. A test runs them itself.
    pub jobs: BTreeMap<Id, JobRequest>,
    /// Whether the contract has frozen itself.
    pub frozen: bool,
    /// The manifest the contract approved for its next version.
    pub approved_update: Option<Id>,
    /// The messages the contract published, in order.
    pub messages: Vec<Vec<u8>>,
    answers: BTreeMap<(Id, String), Vec<u8>>,
    contract: Option<DataContract>,
    manifest: Option<Manifest>,
    created: u64,
}

impl Default for MemoryHost {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryHost {
    /// The identity that owns the contract, until the test changes it.
    pub const OWNER: Id = [0x0e; 32];
    /// The id of the contract, until the test changes it.
    pub const CONTRACT: Id = [0xc0; 32];

    /// A host without documents, called by the owner of the contract. It takes any document, and
    /// grants what the contract asks for whether it declared so or not.
    pub fn new() -> Self {
        Self {
            context: CallContext {
                signer: Some(Self::OWNER),
                caller: Caller::Identity(Self::OWNER),
                contract_id: Self::CONTRACT,
                contract_owner_id: Self::OWNER,
                version: 1,
                method: String::new(),
                block: Block {
                    height: 1,
                    time_ms: 1_800_000_000_000,
                    core_height: 1,
                    epoch: 0,
                },
                deposits: vec![],
                deposit_bucket: MAIN_BUCKET.to_string(),
                rights: vec![],
            },
            documents: BTreeMap::new(),
            buckets: BTreeMap::new(),
            balances: BTreeMap::new(),
            frozen_tokens: BTreeSet::new(),
            paused_tokens: BTreeSet::new(),
            roles: BTreeSet::new(),
            jobs: BTreeMap::new(),
            frozen: false,
            approved_update: None,
            messages: vec![],
            answers: BTreeMap::new(),
            contract: None,
            manifest: None,
            created: 0,
        }
    }

    /// A host that holds the documents to the schemas of a package, and the code to the
    /// capabilities.
    pub fn for_package(package: &Package) -> Self {
        let contract = package
            .new_contract(Identifier::new(Self::OWNER), 1, PlatformVersion::latest())
            .expect("expected the data contract of a package to be valid");
        let mut host = Self::new();
        host.context.contract_id = contract.id().to_buffer();
        host.contract = Some(contract);
        host.manifest = Some(package.manifest.clone());
        host
    }

    /// Has an identity sign and make the next calls.
    pub fn call_as(&mut self, identity: Id) {
        self.context.signer = Some(identity);
        self.context.caller = Caller::Identity(identity);
    }

    /// Deposits something with the next call. Nobody has to hold it.
    pub fn deposit(&mut self, amount: Amount) {
        self.context.deposits.push(amount);
    }

    /// Decides what a method of another contract returns.
    pub fn answer_call(&mut self, contract: Id, method: &str, returned: impl ContractType) {
        let returned = encode(&returned.into_value()).expect("expected a value to encode");
        self.answers
            .insert((contract, method.to_string()), returned);
    }

    /// Calls functions of a contract as ordinary functions. If they return an error, what they
    /// changed is undone, as the network does.
    pub fn serve<T>(
        &mut self,
        call: impl FnOnce(&mut Context) -> ContractResult<T>,
    ) -> ContractResult<T> {
        let state = Rc::new(RefCell::new(self.begin_call(None)));
        let host = state.clone();
        let result = with_host(
            move |request| {
                host.borrow_mut()
                    .answer(request.clone())
                    .unwrap_or_else(|refusal| panic!("refused {request:?}: {refusal}"))
            },
            || call(&mut Context::with_facts(self.context.clone())),
        );
        self.end_call(result.is_ok().then(|| state.borrow().clone()));
        result
    }

    /// The state a call starts with: its deposits are in the bucket they go to.
    pub(crate) fn begin_call(&self, method: Option<&Method>) -> Self {
        let mut state = self.clone();
        if let Some(method) = method {
            state.context.method = method.name.clone();
            state.context.deposit_bucket = method.deposits.bucket.clone();
        }
        for Amount { asset, amount } in &self.context.deposits {
            let bucket = state.context.deposit_bucket.clone();
            *state.buckets.entry((bucket, asset.clone())).or_default() += amount;
        }
        state
    }

    /// Takes over what a call left, unless it failed. What it was given is not there for the
    /// next one.
    pub(crate) fn end_call(&mut self, state: Option<Self>) {
        let mut context = self.context.clone();
        context.deposits.clear();
        context.rights.clear();
        if let Some(state) = state {
            *self = state;
        }
        self.context = context;
    }

    /// Answers one request.
    pub fn answer(&mut self, request: HostRequest) -> Result<HostResponse, Refusal> {
        let declared = self
            .manifest
            .as_ref()
            .is_none_or(|manifest| request.is_declared_by(manifest));
        if !declared {
            return Err(ContractRequestRefusal::Undeclared.into());
        }
        match request {
            HostRequest::Context => Ok(HostResponse::Context(self.context.clone())),
            HostRequest::CallModule { .. } => Err(Refusal::Unknown(
                "a call between modules, which only the built modules make",
            )),
            HostRequest::CallContract(call) => self.call_contract(call),
            HostRequest::GetDocument {
                contract_id,
                document_type,
                id,
            } => {
                self.require_own(contract_id)?;
                let document = self.documents_of(&document_type)?.get(&id).cloned();
                Ok(HostResponse::Document(document))
            }
            HostRequest::QueryDocuments(query) => {
                self.require_own(query.contract_id)?;
                if query.window.is_some() {
                    return Err(Refusal::Unknown("the windows of an index"));
                }
                let documents = self.documents_of(&query.document_type)?;
                Ok(query::answer(documents.values(), &query)?)
            }
            HostRequest::CreateDocument {
                document_type,
                properties,
                storage_payer: _,
            } => {
                let time_ms = self.context.block.time_ms;
                let document = Document {
                    id: self.next_id(b"document"),
                    owner_id: self.context.contract_id,
                    revision: Some(1),
                    created_at: Some(time_ms),
                    updated_at: Some(time_ms),
                    properties,
                };
                let id = document.id;
                self.write(&document_type, document)?;
                Ok(HostResponse::Id(id))
            }
            HostRequest::ReplaceDocument {
                document_type,
                id,
                revision,
                properties,
                storage_payer: _,
            } => {
                let mut document = self.own_document(&document_type, id)?;
                if revision.is_some() && revision != document.revision {
                    return Err(Refusal::Write(format!(
                        "the document of type {document_type} was changed since it was read"
                    )));
                }
                document.properties = properties;
                self.write(&document_type, self.changed(document))?;
                Ok(HostResponse::Done)
            }
            HostRequest::DeleteDocument { document_type, id } => {
                self.own_document(&document_type, id)?;
                if let Some(documents) = self.documents.get_mut(&document_type) {
                    documents.remove(&id);
                }
                Ok(HostResponse::Done)
            }
            HostRequest::TransferDocument {
                document_type,
                id,
                recipient,
                storage_payer: _,
            } => {
                let mut document = self.own_document(&document_type, id)?;
                document.owner_id = recipient;
                self.write(&document_type, self.changed(document))?;
                Ok(HostResponse::Done)
            }
            HostRequest::BucketBalance {
                contract_id,
                bucket,
                asset,
            } => {
                self.require_own(contract_id)?;
                let balance = self.buckets.get(&(bucket, asset)).copied();
                Ok(HostResponse::Balance(balance.unwrap_or(0)))
            }
            HostRequest::IdentityBalance { identity_id, asset } => {
                let balance = self.balances.get(&(identity_id, asset)).copied();
                Ok(HostResponse::Balance(balance.unwrap_or(0)))
            }
            HostRequest::Pay {
                bucket,
                asset,
                payments,
            } => {
                for Payment { recipient, amount } in payments {
                    self.pay((bucket.clone(), asset.clone()), recipient, amount)?;
                }
                Ok(HostResponse::Done)
            }
            HostRequest::Pull { bucket, amount } => self.pull(bucket, amount),
            HostRequest::HoldsRole {
                contract_id,
                role,
                identity_id,
            } => {
                self.require_own(contract_id)?;
                let holds = self.roles.contains(&(role, identity_id));
                Ok(HostResponse::Flag(holds))
            }
            HostRequest::ScheduleJob(job) => {
                let id = self.next_id(b"job");
                self.jobs.insert(id, job);
                Ok(HostResponse::Id(id))
            }
            HostRequest::CancelJob { job_id } => {
                let existed = self.jobs.remove(&job_id).is_some();
                Ok(HostResponse::Flag(existed))
            }
            HostRequest::Hash { function, data } => Ok(HostResponse::Id(match function {
                HashFunction::Sha256 => hash_single(data),
                HashFunction::Blake3 => *blake3::hash(&data).as_bytes(),
            })),
            HostRequest::Bls12381(operation) => {
                if let Bls12381Operation::HashToG2 { domain, .. } = &operation {
                    if domain.len() > MAX_DOMAIN_BYTES {
                        return Err(ContractRequestRefusal::TooLong.into());
                    }
                }
                compute(operation).map_err(|_| ContractRequestRefusal::InvalidPoint.into())
            }
            HostRequest::PublishMessage { message } => {
                let limits = &PlatformVersion::latest().system_limits.smart_contracts;
                let limits = limits.as_ref().expect("expected the limits").call;
                if message.len() > limits.max_published_message_bytes as usize {
                    return Err(ContractRequestRefusal::TooLong.into());
                }
                if self.messages.len() >= usize::from(limits.max_published_messages) {
                    return Err(ContractRequestRefusal::TooManyWrites.into());
                }
                self.messages.push(message);
                Ok(HostResponse::Done)
            }
            HostRequest::SetFrozen { frozen } => {
                self.frozen = frozen;
                Ok(HostResponse::Done)
            }
            HostRequest::ApproveUpdate { manifest_hash } => {
                self.approved_update = manifest_hash;
                Ok(HostResponse::Done)
            }
            HostRequest::TokenFrozen {
                token_id,
                identity_id,
            } => Ok(HostResponse::Flag(
                self.frozen_tokens.contains(&(token_id, identity_id)),
            )),
            HostRequest::TokenPaused { token_id } => {
                Ok(HostResponse::Flag(self.paused_tokens.contains(&token_id)))
            }
            HostRequest::IssueToken { .. } | HostRequest::TokenSupply { .. } => {
                Err(Refusal::Unknown("tokens of the contract"))
            }
            HostRequest::DeleteReceipt { .. } => Err(Refusal::Unknown("receipts")),
            HostRequest::RequestRandomness { .. } | HostRequest::GetRandomness { .. } => {
                Err(ContractRequestRefusal::Unavailable.into())
            }
        }
    }

    fn call_contract(&mut self, call: ContractCall) -> Result<HostResponse, Refusal> {
        for Amount { asset, amount } in call.deposits {
            withdraw(&mut self.buckets, (call.bucket.clone(), asset), amount)?;
        }
        self.answers
            .get(&(call.contract_id, call.method))
            .cloned()
            .map(HostResponse::Returned)
            .ok_or(Refusal::Unknown(
                "a call to another contract whose answer the test did not set",
            ))
    }

    fn pay(
        &mut self,
        (bucket, asset): (Bucket, Asset),
        recipient: Recipient,
        amount: u64,
    ) -> Result<(), Refusal> {
        withdraw(&mut self.buckets, (bucket, asset.clone()), amount)?;
        match recipient {
            Recipient::Identity(id) => {
                *self.balances.entry((id, asset)).or_default() += amount;
            }
            Recipient::Contract {
                contract_id,
                bucket,
            } if contract_id == self.context.contract_id => {
                *self.buckets.entry((bucket, asset)).or_default() += amount;
            }
            // What another contract holds is not known here.
            Recipient::Contract { .. } => {}
        }
        Ok(())
    }

    fn pull(&mut self, bucket: Bucket, amount: Amount) -> Result<HostResponse, Refusal> {
        let signer = self.context.signer.ok_or(ContractRequestRefusal::NoRight)?;
        let Amount { asset, amount } = amount;
        let right = self
            .context
            .rights
            .iter_mut()
            .map(|Right::Pull(right)| right)
            .find(|right| right.asset == asset && right.amount >= amount)
            .ok_or(ContractRequestRefusal::NoRight)?;
        right.amount -= amount;
        withdraw(&mut self.balances, (signer, asset.clone()), amount)?;
        *self.buckets.entry((bucket, asset)).or_default() += amount;
        Ok(HostResponse::Done)
    }

    fn require_own(&self, contract_id: Option<Id>) -> Result<(), Refusal> {
        match contract_id {
            Some(id) if id != self.context.contract_id => {
                Err(Refusal::Unknown("the state of another contract"))
            }
            _ => Ok(()),
        }
    }

    fn documents_of(&mut self, document_type: &str) -> Result<&BTreeMap<Id, Document>, Refusal> {
        let known = self
            .contract
            .as_ref()
            .is_none_or(|contract| contract.document_types().contains_key(document_type));
        if !known {
            return Err(ContractRequestRefusal::UnknownDocumentType.into());
        }
        Ok(self.documents.entry(document_type.to_string()).or_default())
    }

    fn own_document(&mut self, document_type: &str, id: Id) -> Result<Document, Refusal> {
        let own_id = self.context.contract_id;
        let document = self
            .documents_of(document_type)?
            .get(&id)
            .ok_or(ContractRequestRefusal::UnknownDocument)?;
        if document.owner_id != own_id {
            return Err(ContractRequestRefusal::NotOwned.into());
        }
        Ok(document.clone())
    }

    fn changed(&self, mut document: Document) -> Document {
        document.revision = document.revision.map(|revision| revision + 1);
        document.updated_at = Some(self.context.block.time_ms);
        document
    }

    fn write(&mut self, document_type: &str, document: Document) -> Result<(), Refusal> {
        self.documents_of(document_type)?;
        if let Some(contract) = &self.contract {
            let stored = self.documents.get(document_type);
            check_schema(contract, document_type, &document)?;
            check_unique(contract, document_type, &document, stored)?;
        }
        self.documents
            .entry(document_type.to_string())
            .or_default()
            .insert(document.id, document);
        Ok(())
    }

    fn next_id(&mut self, domain: &[u8]) -> Id {
        self.created += 1;
        hash_single(
            [
                domain,
                &self.context.contract_id,
                &self.created.to_be_bytes(),
            ]
            .concat(),
        )
    }
}

fn withdraw<K: Ord>(holders: &mut BTreeMap<K, u64>, holder: K, amount: u64) -> Result<(), Refusal> {
    let left = holders
        .get(&holder)
        .and_then(|balance| balance.checked_sub(amount))
        .ok_or(ContractRequestRefusal::BalanceTooLow)?;
    holders.insert(holder, left);
    Ok(())
}

fn check_schema(
    contract: &DataContract,
    document_type: &str,
    document: &Document,
) -> Result<(), Refusal> {
    let system = DocumentSystemValues {
        created_at: document.created_at,
        updated_at: document.updated_at,
        ..DocumentSystemValues::owned_by(Identifier::new(document.owner_id))
    };
    let result = contract
        .validate_document_properties(
            document_type,
            from_contract_value(Value::Map(document.properties.clone())),
            &system,
            PlatformVersion::latest(),
        )
        .expect("expected to validate the properties of a document");
    match result.errors.first() {
        Some(error) => Err(Refusal::Write(error.to_string())),
        None => Ok(()),
    }
}

/// No two documents have the same values in a unique index. One without a value is not in it.
fn check_unique(
    contract: &DataContract,
    document_type: &str,
    document: &Document,
    stored: Option<&BTreeMap<Id, Document>>,
) -> Result<(), Refusal> {
    let schema = contract
        .document_type_for_name(document_type)
        .expect("expected the document type");
    for index in schema.indexes().values().filter(|index| index.unique) {
        let key = |document: &Document| -> Vec<Value> {
            index
                .properties
                .iter()
                .map(|property| query::property(document, &property.name))
                .collect()
        };
        let new = key(document);
        let taken = stored
            .into_iter()
            .flatten()
            .any(|(id, stored)| *id != document.id && query::same(&key(stored), &new));
        if taken && !new.contains(&Value::Null) {
            return Err(Refusal::Write(format!(
                "another document of type {document_type} has the same values in the unique index {}",
                index.name
            )));
        }
    }
    Ok(())
}
