//! Replays every check a network's history ran through the `jsonschema` crate, and runs it
//! again with native code in its place, reporting every input whose outcome differs.
//!
//! Protocol versions 14 and earlier check a contract's document schemas at registration, and
//! each document against its type's schema, through the `jsonschema` crate. Replacing the
//! crate keeps every block's result only if the native code gives each input the outcome the
//! crate gave it. This compares what a block's results hash takes from these checks: the
//! verdict and the first error code, and, for a registration, the processing cost of the
//! validation operations it bills, under the fee schedule of its block. It replays each contract create and update, and each document a
//! batch creates, replaces or deletes by value, at the protocol version of its block:
//! - once with [`crate_reference`], which selects the crate as the shipped protocol versions
//!   do, whatever the version tables select by then;
//! - once with native code: [`registration_candidate`] for a registration,
//!   [`document_candidate`] for a document.
//!
//! The inputs are a network's history as the public explorer serves it, fetched by the
//! repository's `scripts/fetch_platform_history.py` into a directory with a subdirectory per
//! network (`transactions.jsonl`, `protocol_versions.json`), every transition up to one block
//! height, which `protocol_versions.json` records. The test is ignored, and reads the directory
//! `PLATFORM_HISTORY_CORPUS` names:
//!
//! ```text
//! PLATFORM_HISTORY_CORPUS=/path/to/corpus cargo test -p dpp --features all_features \
//!     --test legacy_schema_history -- --ignored --nocapture
//! ```
//!
//! Each contract a document names is rebuilt from the latest transition that registered or
//! updated it, without validation and at the protocol version of the document's block, as a
//! node reads it back from state, so the crate compiles the type's schema on its first
//! document, as a node's does. From protocol version 12, a contract written earlier has the
//! top-level keys meta-schema v1 does not know stripped from its document schemas, as the
//! upgrade to protocol version 12 rewrote it in state. A system contract is loaded at the
//! protocol version of the document's block.
//!
//! Each document is checked as a node checks it: with the properties a `generatedFrom`
//! property generates filled in, as the action transformer fills them, and judged as
//! consensus judges it. The rules of a type with `propertyConstraints` read totals and the
//! stored document from state, which the history does not hold, so such a type's documents
//! are judged as a client judges them, which skips a rule reading what it does not know, and
//! are tallied apart (`create, rules`, `replace, rules`). A delete by value (of an `indexOnly`
//! type) is judged on its values without `$createdAt`, as the node judges it once the delete
//! passes its own checks; one in a refused batch, which may have failed them, is tallied apart
//! (`refused delete`).
//!
//! Not replayed: a moderator's change to a document's fields, which the node also checks
//! against the type's schema; the fetch script collects no moderation transitions.
#![cfg(all(
    feature = "validation",
    feature = "state-transitions",
    feature = "system_contracts",
    feature = "json-conversion"
))]

use base64::Engine;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::codes::ErrorWithCode;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
use dpp::data_contract::document_type::accessors::DocumentTypeV2Getters;
use dpp::data_contract::document_type::methods::DocumentTypeBasicMethods;
use dpp::data_contract::document_type::property_constraints::DocumentSystemValues;
use dpp::data_contract::document_type::schema::allowed_top_level_properties::strip_unknown_properties_from_document_schema;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::validate_document::DataContractDocumentValidationMethodsV0;
use dpp::data_contract::DataContract;
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::platform_value::Value;
use dpp::prelude::Revision;
use dpp::serialization::PlatformDeserializableUntrusted;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::document_index_only_delete_transition::v0::v0_methods::DocumentIndexOnlyDeleteTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::document_transition::{
    DocumentTransition, DocumentTransitionV0Methods,
};
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::document_create_transition::v0::v0_methods::DocumentCreateTransitionV0Methods;
use dpp::state_transition::batch_transition::document_replace_transition::v0::v0_methods::DocumentReplaceTransitionV0Methods;
use dpp::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use dpp::state_transition::data_contract_update_transition::accessors::DataContractUpdateTransitionAccessorsV0;
use dpp::state_transition::{StateTransition, StateTransitionOwned};
use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
use dpp::validation::operations::ProtocolValidationOperation;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use serde::Deserialize;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};

/// The system contracts a document can name.
const SYSTEM_CONTRACTS: [SystemDataContract; 10] = [
    SystemDataContract::Withdrawals,
    SystemDataContract::MasternodeRewards,
    SystemDataContract::DPNS,
    SystemDataContract::Dashpay,
    SystemDataContract::WalletUtils,
    SystemDataContract::TokenHistory,
    SystemDataContract::KeywordSearch,
    SystemDataContract::DocumentHistory,
    SystemDataContract::AppConnect,
    SystemDataContract::ModerationCharters,
];

/// The last protocol version that checks schemas and documents through the `jsonschema` crate.
const LAST_CRATE_PROTOCOL_VERSION: u32 = 14;

/// The protocol version whose upgrade rewrote every contract stored in format version 0 or 1
/// without the top-level document schema keys meta-schema v1 does not know
/// (`transition_to_version_12`).
const SCHEMA_STRIP_PROTOCOL_VERSION: u32 = 12;

/// `platform_version`, one of the protocol versions that check through the `jsonschema` crate,
/// with the choices that select the crate pinned as those shipped versions select them, so
/// that it stays the crate's reference when the version tables come to select native code.
fn crate_reference(platform_version: &PlatformVersion) -> PlatformVersion {
    let mut reference = platform_version.clone();
    let schema = &mut reference
        .dpp
        .contract_versions
        .document_type_versions
        .schema;
    schema.check_document_type_schema = 0;
    schema.validation_schema = None;
    reference.dpp.contract_versions.methods.validate_document =
        if platform_version.protocol_version < LAST_CRATE_PROTOCOL_VERSION {
            0
        } else {
            1
        };
    reference
}

/// The platform version that checks a document `platform_version` checks through the
/// `jsonschema` crate with native code instead. Today the native code of protocol version 15:
/// its document check, and its schema check at registration, which builds what that document
/// check reads.
fn document_candidate(platform_version: &PlatformVersion) -> PlatformVersion {
    let mut candidate = platform_version.clone();
    let schema = &mut candidate
        .dpp
        .contract_versions
        .document_type_versions
        .schema;
    schema.check_document_type_schema = 1;
    schema.validation_schema = Some(0);
    candidate.dpp.contract_versions.methods.validate_document = 2;
    candidate
}

/// The platform version that checks a schema at registration as `platform_version` does
/// through the `jsonschema` crate, with native code: `check_document_type_schema` 2.
fn registration_candidate(platform_version: &PlatformVersion) -> PlatformVersion {
    let mut candidate = platform_version.clone();
    candidate
        .dpp
        .contract_versions
        .document_type_versions
        .schema
        .check_document_type_schema = 2;
    candidate
}

/// Why [`registration_candidate`] does not check a schema at registration as `platform_version` does, when
/// it does not. Generation 0 of `try_from_schema` (protocol versions 1 to 8) calls the crate
/// itself rather than through `check_document_type_schema`, and the native check knows no
/// meta-schema before v3 (protocol version 14).
fn registration_not_compared(platform_version: &PlatformVersion) -> Option<&'static str> {
    let document_type_versions = &platform_version
        .dpp
        .contract_versions
        .document_type_versions;
    if document_type_versions.class_method_versions.try_from_schema == 0 {
        Some("no candidate yet")
    } else if document_type_versions.schema.document_type_schema < 3 {
        Some("no native meta-schema yet")
    } else {
        None
    }
}

/// What a check decided.
#[derive(Clone, PartialEq, Eq)]
enum Verdict {
    Valid,
    /// The code of the first consensus error.
    Refused(u32),
    /// An error that is not a consensus error: no verdict.
    Failed(String),
}

/// What a check gave an input, as far as a block's results hash holds it: the verdict, and the
/// processing cost of the validation operations a registration bills (0 for a document check,
/// which bills none). The cost, not the operations' order, is what the fee reads.
#[derive(Clone, PartialEq, Eq)]
struct Outcome {
    verdict: Verdict,
    validation_cost: Credits,
}

impl Outcome {
    fn failed(&self) -> bool {
        matches!(self.verdict, Verdict::Failed(_))
    }
}

impl fmt::Debug for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.verdict {
            Verdict::Valid => write!(f, "valid")?,
            Verdict::Refused(code) => write!(f, "refused {code}")?,
            Verdict::Failed(error) => write!(f, "failed: {error}")?,
        }
        if self.validation_cost > 0 {
            write!(f, ", billing {} credits", self.validation_cost)?;
        }
        Ok(())
    }
}

/// A registration of `format` with full validation at `platform_version`, its validation
/// operations costed under the fee schedule of `block_version`, the protocol version of its
/// block.
fn registration_outcome(
    format: &DataContractInSerializationFormat,
    platform_version: &PlatformVersion,
    block_version: &PlatformVersion,
) -> Outcome {
    let mut operations: Vec<ProtocolValidationOperation> = vec![];
    let result = DataContract::try_from_platform_versioned(
        format.clone(),
        true,
        &mut operations,
        platform_version,
    );
    let verdict = match result {
        Ok(_) => Verdict::Valid,
        Err(ProtocolError::ConsensusError(error)) => Verdict::Refused(error.code()),
        Err(error) => Verdict::Failed(error.to_string()),
    };
    let validation_cost = operations.iter().fold(0, |total: Credits, operation| {
        total.saturating_add(operation.processing_cost(block_version))
    });
    Outcome {
        verdict,
        validation_cost,
    }
}

fn document_outcome(result: &Result<SimpleConsensusValidationResult, ProtocolError>) -> Outcome {
    let verdict = match result {
        Ok(result) => match result.errors.first() {
            None => Verdict::Valid,
            Some(error) => Verdict::Refused(error.code()),
        },
        Err(ProtocolError::ConsensusError(error)) => Verdict::Refused(error.code()),
        Err(error) => Verdict::Failed(error.to_string()),
    };
    Outcome {
        verdict,
        validation_cost: 0,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Transaction {
    hash: String,
    /// A number or its decimal string: the explorer serves both
    block_height: serde_json::Value,
    #[serde(rename = "type")]
    kind: String,
    data: Option<String>,
    status: String,
    timestamp: Option<String>,
}

impl Transaction {
    fn height(&self) -> u64 {
        match &self.block_height {
            serde_json::Value::Number(number) => number.as_u64(),
            serde_json::Value::String(text) => text.parse().ok(),
            _ => None,
        }
        .expect("expected a block height")
    }

    /// The time of the block, when the explorer serves one that parses.
    fn block_time_ms(&self) -> Option<u64> {
        self.timestamp
            .as_deref()
            .and_then(|timestamp| chrono::DateTime::parse_from_rfc3339(timestamp).ok())
            .and_then(|time| u64::try_from(time.timestamp_millis()).ok())
    }

    /// Whether this is a contract create or update that succeeded, which every later document
    /// of the contract reads.
    fn is_contract_written(&self) -> bool {
        self.status == "SUCCESS"
            && matches!(
                self.kind.as_str(),
                "DATA_CONTRACT_CREATE" | "DATA_CONTRACT_UPDATE"
            )
    }
}

#[derive(Deserialize)]
struct ProtocolVersions {
    /// The height the transitions were fetched up to
    latest_height: u64,
    first_height: BTreeMap<String, u64>,
}

struct Network {
    name: String,
    transactions: Vec<Transaction>,
    /// The first block height of each protocol version, ascending.
    first_heights: Vec<(u64, u32)>,
}

impl Network {
    fn load(directory: &Path) -> Network {
        let name = directory
            .file_name()
            .expect("expected a network directory")
            .to_string_lossy()
            .into_owned();
        let versions: ProtocolVersions = serde_json::from_str(
            &std::fs::read_to_string(directory.join("protocol_versions.json"))
                .expect("expected protocol_versions.json"),
        )
        .expect("expected protocol versions");
        let mut first_heights: Vec<(u64, u32)> = versions
            .first_height
            .iter()
            .map(|(version, height)| (*height, version.parse().expect("expected a version")))
            .collect();
        first_heights.sort();
        let transactions: Vec<Transaction> =
            std::fs::read_to_string(directory.join("transactions.jsonl"))
                .expect("expected transactions.jsonl")
                .lines()
                .map(|line| serde_json::from_str(line).expect("expected a transaction"))
                .collect();
        // Past the height the protocol versions were found up to, a version could have begun
        // that the map does not hold
        if let Some(beyond) = transactions
            .iter()
            .find(|transaction| transaction.height() > versions.latest_height)
        {
            panic!(
                "{name}: transaction {} at height {} is past the height {} the protocol versions \
                 were found up to; fetch the history again",
                beyond.hash,
                beyond.height(),
                versions.latest_height
            );
        }
        Network {
            name,
            transactions,
            first_heights,
        }
    }

    fn protocol_version_at(&self, height: u64) -> u32 {
        self.first_heights
            .iter()
            .take_while(|(first, _)| *first <= height)
            .last()
            .map(|(_, version)| *version)
            .unwrap_or(1)
    }
}

/// One input checked both ways.
struct Check {
    network: String,
    transaction: String,
    protocol_version: u32,
    kind: &'static str,
    what: String,
    crate_outcome: Outcome,
    candidate_outcome: Outcome,
}

impl fmt::Display for Check {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} at {} ({}): {} - crate {:?}, candidate {:?}",
            self.network,
            self.transaction,
            self.protocol_version,
            self.kind,
            self.what,
            self.crate_outcome,
            self.candidate_outcome
        )
    }
}

#[derive(Default)]
struct Tally {
    checked: u64,
    diverged: u64,
}

#[derive(Default)]
struct Report {
    /// Per network, protocol version and kind of check.
    tallies: BTreeMap<(String, u32, &'static str), Tally>,
    /// The checks whose outcomes differ.
    divergences: Vec<Check>,
    /// The checks either way of which gave no verdict, not tallied.
    failures: Vec<Check>,
    /// Transitions this replay could not read, per network and reason.
    skipped: BTreeMap<(String, String), u64>,
    /// Contract creates and updates that succeeded and could not be read: the documents
    /// after them would be checked against a contract the node no longer held.
    unreadable_contract_writes: Vec<String>,
    /// The networks and protocol versions (through the crate's last) whose history holds a
    /// document written by a batch that succeeded, which the node is known to have checked.
    documents_held: BTreeSet<(String, u32)>,
    /// Those of them with such a document compared both ways.
    documents_compared: BTreeSet<(String, u32)>,
}

impl Report {
    /// Records `check`, and returns whether it compared two verdicts.
    fn record(&mut self, check: Check) -> bool {
        if check.crate_outcome.failed() || check.candidate_outcome.failed() {
            self.failures.push(check);
            return false;
        }
        let tally = self
            .tallies
            .entry((check.network.clone(), check.protocol_version, check.kind))
            .or_default();
        tally.checked += 1;
        if check.crate_outcome != check.candidate_outcome {
            tally.diverged += 1;
            self.divergences.push(check);
        }
        true
    }

    fn skip(&mut self, network: &str, reason: impl Into<String>) {
        *self
            .skipped
            .entry((network.to_owned(), reason.into()))
            .or_default() += 1;
    }

    /// Skips `transaction`, which could not be read, and remembers it if it wrote a contract.
    fn unreadable(&mut self, network: &str, transaction: &Transaction, reason: impl Into<String>) {
        self.skip(network, reason);
        if transaction.is_contract_written() {
            self.unreadable_contract_writes
                .push(format!("{network} {}", transaction.hash));
        }
    }

    /// The networks and protocol versions holding documents of batches that succeeded, none of
    /// which was compared: a comparison of a refused batch's document does not stand in for
    /// one, as the node may not have checked it.
    fn documents_unchecked(&self) -> Vec<&(String, u32)> {
        self.documents_held
            .difference(&self.documents_compared)
            .collect()
    }
}

/// A contract as its latest create or update that succeeded wrote it.
struct Registered {
    format: DataContractInSerializationFormat,
    /// The protocol version of the block that wrote it.
    protocol_version: u32,
}

/// The contracts a document can name: those history registered, as last updated, and the
/// system contracts, each built at the protocol version of the document's block, as a node
/// reads a contract from state at the protocol version it runs.
#[derive(Default)]
struct Contracts {
    registered: HashMap<Identifier, Registered>,
    /// Contracts built, per protocol version.
    built: HashMap<(Identifier, u32), DataContract>,
}

impl Contracts {
    fn register(&mut self, format: &DataContractInSerializationFormat, protocol_version: u32) {
        let id = format.id();
        self.built.retain(|(built, _), _| *built != id);
        self.registered.insert(
            id,
            Registered {
                format: format.clone(),
                protocol_version,
            },
        );
    }

    /// The contract `id` at `platform_version`, or the reason it has none.
    fn get(
        &mut self,
        id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<&DataContract, &'static str> {
        let key = (id, platform_version.protocol_version);
        if let Entry::Vacant(vacant) = self.built.entry(key) {
            let contract = match self.registered.get(&id) {
                Some(registered) => {
                    let mut format = registered.format.clone();
                    if registered.protocol_version < SCHEMA_STRIP_PROTOCOL_VERSION
                        && platform_version.protocol_version >= SCHEMA_STRIP_PROTOCOL_VERSION
                    {
                        strip_as_the_upgrade_to_12_did(&mut format);
                    }
                    DataContract::try_from_platform_versioned(
                        format,
                        false,
                        &mut vec![],
                        platform_version,
                    )
                    .map_err(|_| "registered contract does not build")?
                }
                None => {
                    let system = SYSTEM_CONTRACTS
                        .into_iter()
                        .find(|system| system.id().to_buffer() == id.to_buffer())
                        .ok_or("document of a contract not in history")?;
                    load_system_data_contract(system, platform_version)
                        .map_err(|_| "system contract does not load")?
                }
            };
            vacant.insert(contract);
        }
        self.built.get(&key).ok_or("contract not built")
    }
}

/// The rewrite of the upgrade to protocol version 12 (Drive's
/// `strip_unknown_document_schema_properties`): a contract in format version 0 or 1 keeps only
/// the top-level document schema keys meta-schema v1 knows. A later format is left as it is.
fn strip_as_the_upgrade_to_12_did(format: &mut DataContractInSerializationFormat) {
    if let Ok(schemas) = format.document_schemas_mut() {
        for schema in schemas.values_mut() {
            strip_unknown_properties_from_document_schema(schema);
        }
    }
}

/// What a batch writes of a document, as far as its schema check reads it.
enum Written {
    Create,
    /// A replace, writing this revision.
    Replace(Revision),
    /// A delete of an `indexOnly` type's document, named by its values.
    DeleteByValue,
}

fn replay(network: &Network, report: &mut Report) {
    let mut contracts = Contracts::default();
    for transaction in &network.transactions {
        let height = transaction.height();
        let protocol_version = network.protocol_version_at(height);
        let platform_version =
            PlatformVersion::get(protocol_version).expect("expected a known protocol version");
        let Some(data) = &transaction.data else {
            report.unreadable(&network.name, transaction, "no bytes served");
            continue;
        };
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else {
            report.unreadable(&network.name, transaction, "bytes not base64");
            continue;
        };
        let state_transition = match StateTransition::deserialize_from_bytes_untrusted(&bytes) {
            Ok(state_transition) => state_transition,
            Err(error) => {
                report.unreadable(
                    &network.name,
                    transaction,
                    format!("{}: {error}", transaction.kind),
                );
                continue;
            }
        };
        let succeeded = transaction.status == "SUCCESS";
        match &state_transition {
            StateTransition::DataContractCreate(create) => registration(
                network,
                transaction,
                create.data_contract(),
                succeeded,
                platform_version,
                &mut contracts,
                report,
            ),
            StateTransition::DataContractUpdate(update) => registration(
                network,
                transaction,
                update.data_contract(),
                succeeded,
                platform_version,
                &mut contracts,
                report,
            ),
            StateTransition::Batch(batch) if protocol_version <= LAST_CRATE_PROTOCOL_VERSION => {
                let owner_id = batch.owner_id();
                let block_time_ms = transaction.block_time_ms();
                for batched in batch.transitions_iter() {
                    let BatchedTransitionRef::Document(document_transition) = batched else {
                        continue;
                    };
                    let (written, mut data) = match document_transition {
                        DocumentTransition::Create(create) => {
                            (Written::Create, create.data().clone())
                        }
                        DocumentTransition::Replace(replace) => {
                            (Written::Replace(replace.revision()), replace.data().clone())
                        }
                        DocumentTransition::IndexOnlyDelete(delete) => {
                            (Written::DeleteByValue, delete.data().clone())
                        }
                        _ => continue,
                    };
                    if succeeded {
                        report
                            .documents_held
                            .insert((network.name.clone(), protocol_version));
                    }
                    let base = document_transition.base();
                    let type_name = base.document_type_name().clone();
                    let contract = match contracts.get(base.data_contract_id(), platform_version) {
                        Ok(contract) => contract,
                        Err(reason) => {
                            report.skip(&network.name, reason);
                            continue;
                        }
                    };
                    let mut with_rules = false;
                    if let Some(document_type) =
                        contract.document_type_optional_for_name(&type_name)
                    {
                        with_rules = !document_type.property_constraints().is_empty();
                        // As the action transformer does before anything reads the data
                        if document_type
                            .fill_generated_properties(&mut data, platform_version)
                            .is_err()
                        {
                            report.skip(&network.name, "generated properties not filled");
                            continue;
                        }
                    }
                    let (kind, system) = match written {
                        // The node judges the values without `$createdAt`, with no system
                        // value known, as a client judges a document. It judges them only once
                        // the delete passes its own checks (of the type, and of `$createdAt`),
                        // so a delete in a refused batch, which may have failed one, is a
                        // comparison of what was sent, tallied apart.
                        Written::DeleteByValue => {
                            data.remove("$createdAt");
                            let kind = if succeeded {
                                "delete by value"
                            } else {
                                "refused delete"
                            };
                            (kind, DocumentSystemValues::default())
                        }
                        Written::Create | Written::Replace(_) => {
                            let replaced_revision = match written {
                                Written::Replace(revision) => Some(revision),
                                _ => None,
                            };
                            let kind = match (replaced_revision.is_none(), with_rules) {
                                (true, false) => "document create",
                                (false, false) => "document replace",
                                (true, true) => "create, rules",
                                (false, true) => "replace, rules",
                            };
                            // Property constraints read totals and the stored document from
                            // state, which the history does not hold: a type with them is
                            // judged as a client judges it, which skips a rule reading what
                            // it does not know.
                            let system = document_system_values(
                                owner_id,
                                height,
                                block_time_ms,
                                replaced_revision,
                                !with_rules,
                            );
                            (kind, system)
                        }
                    };
                    let properties = Value::from(data);
                    let crate_outcome = document_outcome(&contract.validate_document_properties(
                        &type_name,
                        properties.clone(),
                        &system,
                        &crate_reference(platform_version),
                    ));
                    // A fresh contract, so that the crate's compiled validator is not shared
                    let candidate_contract = contract.clone();
                    let candidate_outcome =
                        document_outcome(&candidate_contract.validate_document_properties(
                            &type_name,
                            properties,
                            &system,
                            &document_candidate(platform_version),
                        ));
                    let compared = report.record(Check {
                        network: network.name.clone(),
                        transaction: transaction.hash.clone(),
                        protocol_version,
                        kind,
                        what: format!("{type_name} of {}", base.data_contract_id()),
                        crate_outcome,
                        candidate_outcome,
                    });
                    if compared && succeeded {
                        report
                            .documents_compared
                            .insert((network.name.clone(), protocol_version));
                    }
                }
            }
            _ => {}
        }
    }
}

/// The system values a document written by `owner_id` at `block_height` is judged with, as far
/// as the history tells them: a create's own, or, for a replace writing `replaced_revision`,
/// that revision and the update's time and height, with the stored document and the times and
/// heights it keeps unknown. A time is unknown when the block's is (`block_time_ms` `None`),
/// and the history holds no Core height. `consensus` is set as consensus sets it (a replace,
/// and a create from protocol version 14; no document check before 14 reads it) unless the
/// document is judged as a client judges it.
fn document_system_values(
    owner_id: Identifier,
    block_height: u64,
    block_time_ms: Option<u64>,
    replaced_revision: Option<Revision>,
    consensus: bool,
) -> DocumentSystemValues {
    let block_info = BlockInfo {
        height: block_height,
        time_ms: block_time_ms.unwrap_or_default(),
        ..Default::default()
    };
    let known = match replaced_revision {
        None => DocumentSystemValues::created_in_block(owner_id, &block_info),
        Some(revision) => DocumentSystemValues {
            owner_id: Some(owner_id),
            updated_at: Some(block_info.time_ms),
            updated_at_block_height: Some(block_height),
            revision: Some(revision),
            ..Default::default()
        },
    };
    let time = |value: Option<u64>| value.filter(|_| block_time_ms.is_some());
    DocumentSystemValues {
        created_at: time(known.created_at),
        updated_at: time(known.updated_at),
        transferred_at: time(known.transferred_at),
        created_at_core_block_height: None,
        updated_at_core_block_height: None,
        transferred_at_core_block_height: None,
        consensus,
        ..known
    }
}

fn registration(
    network: &Network,
    transaction: &Transaction,
    format: &DataContractInSerializationFormat,
    succeeded: bool,
    platform_version: &PlatformVersion,
    contracts: &mut Contracts,
    report: &mut Report,
) {
    let protocol_version = platform_version.protocol_version;
    if protocol_version <= LAST_CRATE_PROTOCOL_VERSION {
        if let Some(reason) = registration_not_compared(platform_version) {
            report.skip(
                &network.name,
                format!("registration at protocol version {protocol_version}: {reason}"),
            );
        } else {
            report.record(Check {
                network: network.name.clone(),
                transaction: transaction.hash.clone(),
                protocol_version,
                kind: "registration",
                what: format!("contract {}", format.id()),
                crate_outcome: registration_outcome(
                    format,
                    &crate_reference(platform_version),
                    platform_version,
                ),
                candidate_outcome: registration_outcome(
                    format,
                    &registration_candidate(platform_version),
                    platform_version,
                ),
            });
        }
    }
    // The contract the documents naming it read
    if succeeded {
        contracts.register(format, protocol_version);
    }
}

fn corpus() -> Option<PathBuf> {
    std::env::var_os("PLATFORM_HISTORY_CORPUS").map(PathBuf::from)
}

#[test]
#[ignore = "replays a network's history: set PLATFORM_HISTORY_CORPUS"]
fn should_give_every_historical_input_the_outcome_the_jsonschema_crate_gave_it() {
    let directory = corpus().expect("expected PLATFORM_HISTORY_CORPUS");
    let mut report = Report::default();
    let mut networks: Vec<PathBuf> = std::fs::read_dir(&directory)
        .expect("expected the corpus directory")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.join("transactions.jsonl").exists())
        .collect();
    networks.sort();
    assert!(
        !networks.is_empty(),
        "expected a network directory holding transactions.jsonl in {}",
        directory.display()
    );
    for path in networks {
        let network = Network::load(&path);
        eprintln!(
            "{}: {} transactions, protocol versions from heights {:?}",
            network.name,
            network.transactions.len(),
            network.first_heights
        );
        replay(&network, &mut report);
    }

    eprintln!("\nnetwork          version  check               checked  diverged");
    for ((network, version, kind), tally) in &report.tallies {
        eprintln!(
            "{network:<16} {version:>7}  {kind:<18} {:>8} {:>9}",
            tally.checked, tally.diverged
        );
    }
    for ((network, reason), count) in &report.skipped {
        eprintln!("skipped on {network}: {count} x {reason}");
    }
    for failure in report.failures.iter().take(200) {
        eprintln!("NO VERDICT {failure}");
    }
    for divergence in report.divergences.iter().take(200) {
        eprintln!("DIVERGED {divergence}");
    }
    assert!(
        report.unreadable_contract_writes.is_empty(),
        "contract writes that succeeded could not be read, so the documents after them would \
         be checked against contracts the node no longer held: {:?}",
        report.unreadable_contract_writes
    );
    assert!(
        report.failures.is_empty(),
        "{} inputs got no verdict one way or both",
        report.failures.len()
    );
    assert!(
        report.documents_unchecked().is_empty(),
        "the history holds documents of batches that succeeded at these networks and protocol \
         versions, and none was compared: {:?}",
        report.documents_unchecked()
    );
    assert!(
        !report.tallies.is_empty(),
        "expected the history to hold an input both ways check"
    );
    assert!(
        report.divergences.is_empty(),
        "{} inputs diverged",
        report.divergences.len()
    );
}

/// [`crate_reference`] selects what the shipped protocol versions select today: until those
/// tables select native code, a difference here is a mistake in the pins.
#[test]
fn should_pin_the_crate_reference_to_what_the_shipped_protocol_versions_select() {
    for protocol_version in 1..=LAST_CRATE_PROTOCOL_VERSION {
        let Ok(platform_version) = PlatformVersion::get(protocol_version) else {
            continue;
        };
        let reference = crate_reference(platform_version);
        let pinned = |version: &PlatformVersion| {
            let schema = &version.dpp.contract_versions.document_type_versions.schema;
            (
                schema.check_document_type_schema,
                schema.validation_schema,
                version.dpp.contract_versions.methods.validate_document,
            )
        };
        assert_eq!(
            pinned(&reference),
            pinned(platform_version),
            "protocol version {protocol_version}"
        );
    }
}

/// A replace the replay judges as a client is judged with what its transition tells: its own
/// revision, which a rule reading `$revision` is held to, and no stored document, so a rule
/// reading `$old.` is skipped rather than judged against a document taken as absent.
#[test]
fn should_judge_a_replace_by_its_own_revision_and_skip_what_reads_the_stored_document() {
    let platform_version = PlatformVersion::get(14).expect("expected protocol version 14");
    let contract = DataContract::from_json(
        serde_json::json!({
            "$formatVersion": "1",
            "id": "2oguNdqiNnwzo9AjXspmJj4TWCnfyEYpntynPv1QtArR",
            "ownerId": "2b994p95akyNFKtkDnDvBRUotDbkH54MHwGbhQLr5gcU",
            "version": 1,
            "documentSchemas": {
                "item": {
                    "type": "object",
                    "documentsMutable": true,
                    "properties": {
                        "price": { "type": "integer", "minimum": 0, "position": 0 }
                    },
                    "required": ["price"],
                    "propertyConstraints": {
                        "atMostTwoRevisions": { "lessThanOrEqual": ["$revision", 2] },
                        "neverCheaper": {
                            "greaterThanOrEqual": ["price", { "ifAbsent": ["$old.price", 10] }]
                        }
                    },
                    "additionalProperties": false
                }
            }
        }),
        true,
        platform_version,
    )
    .expect("expected the contract to parse at protocol version 14");
    let owner_id = Identifier::from([1; 32]);
    let properties = Value::from(BTreeMap::from([("price".to_string(), Value::U64(5))]));
    let judged = |replaced_revision| {
        document_outcome(&contract.validate_document_properties(
            "item",
            properties.clone(),
            &document_system_values(owner_id, 10, Some(1_000), replaced_revision, false),
            platform_version,
        ))
        .verdict
    };

    // The stored price is unknown, so `neverCheaper` is skipped rather than read as absent
    assert!(matches!(judged(Some(2)), Verdict::Valid));
    // Revision 3 is the replace's own, which `atMostTwoRevisions` refuses
    assert!(matches!(judged(Some(3)), Verdict::Refused(_)));
    // A create has no stored document, which is known: `neverCheaper` reads 10 in place of the
    // stored price and refuses 5
    assert!(matches!(judged(None), Verdict::Refused(_)));
}

/// A block time the history does not tell is left unknown rather than taken as zero.
#[test]
fn should_leave_the_times_unknown_when_the_block_time_is() {
    let owner_id = Identifier::from([1; 32]);
    for replaced_revision in [None, Some(2)] {
        let system = document_system_values(owner_id, 10, None, replaced_revision, false);
        assert_eq!(
            (system.created_at, system.updated_at, system.transferred_at),
            (None, None, None)
        );
        assert_eq!(system.updated_at_block_height, Some(10));
    }
    let created = document_system_values(owner_id, 10, Some(1_000), None, false);
    assert_eq!(created.created_at, Some(1_000));
}
