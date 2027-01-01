//! Replays every check a network's history ran through the `jsonschema` crate, through the
//! crate and through Platform's own code, reporting every input whose outcome differs.
//!
//! Through protocol version 14 a contract's document schemas were checked at registration,
//! and each document against its type's schema, by the `jsonschema` crate. Platform's own code
//! decides both now, and keeps every block's result only if it gives each input the outcome
//! the crate gave it. This compares what a block's results hash takes from these checks: the
//! verdict and the first error code, and, for a registration, the processing cost of the
//! validation operations it bills, under the fee schedule of its block. It replays each
//! contract create and update, and each document a batch creates, replaces or deletes by
//! value, at the protocol version of its block:
//! - once with the crate selected (`crate_reference::select`), which runs the check as those
//!   protocol versions ran it;
//! - once without, as every build runs it.
//!
//! The inputs are a network's history as the public explorer serves it, fetched by the
//! repository's `scripts/fetch_platform_history.py` into a directory with a subdirectory per
//! network (`transactions.jsonl`, `protocol_versions.json`), every transition up to one block
//! height, which `protocol_versions.json` records. The test is ignored, and reads the directory
//! `PLATFORM_HISTORY_CORPUS` names:
//!
//! ```text
//! PLATFORM_HISTORY_CORPUS=/path/to/corpus cargo test -p dpp --features all_features \
//!     --lib legacy_schema_history -- --include-ignored --nocapture
//! ```
//!
//! Each contract a document names is rebuilt from the latest transition that registered or
//! updated it, without validation and at the protocol version of the document's block, as a
//! node reads it back from state, so the type's schema is compiled on its first document, as
//! a node compiles it. From protocol version 12, a contract written earlier has the top-level
//! keys meta-schema v1 does not know stripped from its document schemas, as the upgrade to
//! protocol version 12 rewrote it in state. A system contract is loaded at the protocol
//! version of the document's block.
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
//! A moderator's change to a document's fields is judged on the document as the history last
//! wrote it with the change made, as the node judges it but for the rules reading state
//! (`moderator change`, and `refused change` for one the network refused, which may have
//! failed a check before this one).
//!
//! What the checks decide here is also held to what the network did: no input of a transition
//! that succeeded may be refused, and a transition its nodes refused for breaking a JSON
//! Schema must hold an input refused for it here.
//!
//! Beside the comparison, the replay counts what the history holds of the three shapes
//! Platform's own code reads by a rule of its own, where the crate's outcome was not set by
//! the schema or the value ([`Shape`]): a history holding none of them holds nothing the two
//! rules could tell apart.
//!
//! In the same run it counts, per network, protocol version and status, the JSON Schema
//! keywords the history's document types hold where a validator reads them, the document types
//! the validator of protocol version 15 cannot be built of, and the verdicts the rules of that
//! version give the same registrations and documents ([`keyword_census`]).

use base64::Engine;
use crate::block::block_info::BlockInfo;
use crate::consensus::codes::ErrorWithCode;
use crate::data_contract::accessors::v0::DataContractV0Getters;
use crate::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
use crate::data_contract::document_type::accessors::{DocumentTypeV0Getters, DocumentTypeV2Getters};
use crate::data_contract::document_type::methods::DocumentTypeBasicMethods;
use crate::data_contract::document_type::property_constraints::DocumentSystemValues;
use crate::data_contract::document_type::{DocumentProperty, DocumentPropertyType};
use crate::data_contract::serialized_version::StoredContractAsDefinitions;
use crate::serialization::PlatformDeserializableWithPotentialValidationFromVersionedStructureTrusted;
use indexmap::IndexMap;
use platform_serialization::PLATFORM_BINCODE_CONFIG;
use crate::data_contract::document_type::schema::allowed_top_level_properties::strip_unknown_properties_from_document_schema;
use crate::data_contract::serialized_version::DataContractInSerializationFormat;
use crate::data_contract::validate_document::DataContractDocumentValidationMethodsV0;
use crate::data_contract::DataContract;
use crate::document::serialization_traits::DocumentPlatformConversionMethodsV0;
use crate::document::{Document, DocumentV0Getters, INITIAL_REVISION};
use crate::fee::Credits;
use crate::identifier::Identifier;
use crate::platform_value::Value;
use crate::prelude::Revision;
use crate::serialization::PlatformDeserializableUntrusted;
use crate::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use crate::state_transition::batch_transition::batched_transition::document_index_only_delete_transition::v0::v0_methods::DocumentIndexOnlyDeleteTransitionV0Methods;
use crate::state_transition::batch_transition::batched_transition::document_transition::{
    DocumentTransition, DocumentTransitionV0Methods,
};
use crate::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use crate::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
use crate::state_transition::batch_transition::document_create_transition::v0::v0_methods::DocumentCreateTransitionV0Methods;
use crate::state_transition::batch_transition::document_replace_transition::v0::v0_methods::DocumentReplaceTransitionV0Methods;
use crate::state_transition::contract_user_moderation_transition::accessors::ContractUserModerationTransitionAccessorsV0;
use crate::state_transition::contract_user_moderation_transition::ContractUserModerationAction;
use crate::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use crate::state_transition::data_contract_update_transition::accessors::DataContractUpdateTransitionAccessorsV0;
use crate::state_transition::{StateTransition, StateTransitionOwned};
use crate::system_data_contracts::{load_system_data_contract, SystemDataContract};
use crate::validation::crate_reference;
use crate::validation::operations::ProtocolValidationOperation;
use crate::validation::SimpleConsensusValidationResult;
use crate::version::PlatformVersion;
use crate::ProtocolError;
use serde::Deserialize;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};

mod keyword_census;
use keyword_census::Census;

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

/// The last protocol version that checked schemas and documents through the `jsonschema`
/// crate.
const LAST_CRATE_PROTOCOL_VERSION: u32 = 14;

/// The code of the error reporting what broke a JSON Schema.
const JSON_SCHEMA_ERROR_CODE: u32 = 10101;

/// The protocol version whose upgrade rewrote every contract stored in format version 0 or 1
/// without the top-level document schema keys meta-schema v1 does not know
/// (`transition_to_version_12`).
const SCHEMA_STRIP_PROTOCOL_VERSION: u32 = 12;

/// The last protocol version whose document meta-schema (v0) left the root of a document
/// schema open to keywords it does not name.
const LAST_OPEN_ROOT_PROTOCOL_VERSION: u32 = 11;

/// A shape Platform's own code reads by a rule of its own.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Shape {
    /// A `pattern` or a `patternProperties` at the root of a document schema, through
    /// protocol version 11: the crate read those two, at the root alone, in a second regular
    /// expression dialect before it compiled them.
    RootPattern,
    /// A `dependentSchemas` anywhere in a contract's schemas: beside an
    /// `unevaluatedProperties`, this code reads several in the order written, a rule of its own.
    DependentSchemas,
    /// A list of more than 15 items holding both `0.0` and `-0.0`, in a contract's schemas or
    /// in a document: this code takes the two for different members, a rule of its own.
    BothZeros,
    /// An `unevaluatedProperties` anywhere in a contract's schemas: what the keywords beside
    /// one make of a property is read through every schema they hold.
    UnevaluatedProperties,
}

impl Shape {
    fn described(self) -> &'static str {
        match self {
            Shape::RootPattern => {
                "contract writes, to version 11, with a pattern or patternProperties at the root \
                 of a document schema"
            }
            Shape::DependentSchemas => "contract writes holding dependentSchemas",
            Shape::UnevaluatedProperties => "contract writes holding unevaluatedProperties",
            Shape::BothZeros => {
                "contract writes and documents holding a list past 15 items with both zeros"
            }
        }
    }
}

/// Whether `value` holds, at any depth, a map with the key `key`.
fn holds_key(value: &Value, key: &str) -> bool {
    match value {
        Value::Map(entries) => entries
            .iter()
            .any(|(name, member)| name.as_text() == Some(key) || holds_key(member, key)),
        Value::Array(items) => items.iter().any(|item| holds_key(item, key)),
        _ => false,
    }
}

/// Whether `value` holds, at any depth, a list of more than 15 items with both `0.0` and
/// `-0.0` among them or anywhere beneath them: two items alike but for the sign of a zero
/// they hold are told apart as the two zeros are.
fn holds_both_zeros(value: &Value) -> bool {
    match value {
        Value::Map(entries) => entries.iter().any(|(_, member)| holds_both_zeros(member)),
        Value::Array(items) => {
            let both_beneath = || {
                let mut zeros = (false, false);
                items
                    .iter()
                    .for_each(|item| zeros_beneath(item, &mut zeros));
                zeros == (true, true)
            };
            (items.len() > 15 && both_beneath()) || items.iter().any(holds_both_zeros)
        }
        _ => false,
    }
}

/// Notes in `zeros` whether `value` is, or holds at any depth, a `0.0`, and a `-0.0`.
fn zeros_beneath(value: &Value, zeros: &mut (bool, bool)) {
    match value {
        Value::Float(float) if *float == 0.0 => {
            if float.is_sign_negative() {
                zeros.1 = true;
            } else {
                zeros.0 = true;
            }
        }
        Value::Map(entries) => entries.iter().for_each(|(key, member)| {
            zeros_beneath(key, zeros);
            zeros_beneath(member, zeros);
        }),
        Value::Array(items) => items.iter().for_each(|item| zeros_beneath(item, zeros)),
        _ => {}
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

/// A registration of `format` with full validation at `platform_version`, the protocol version
/// of its block, through the crate or through Platform's own code, its validation operations
/// costed under that version's fee schedule.
fn registration_outcome(
    format: &DataContractInSerializationFormat,
    through_the_crate: bool,
    platform_version: &PlatformVersion,
) -> Outcome {
    let _crate = through_the_crate.then(crate_reference::select);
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
        total.saturating_add(operation.processing_cost(platform_version))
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
    /// Why the network refused it, as the explorer words it
    error: Option<String>,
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
    /// Transitions that succeeded and could not be read. The network read each, and one that
    /// wrote a contract leaves the documents after it to be checked against a contract the
    /// node no longer held.
    unreadable_though_succeeded: Vec<String>,
    /// Per network and protocol version (through the crate's last), the documents transitions
    /// that succeeded wrote, which the node is known to have checked: created, replaced,
    /// deleted by value, or changed by a moderator.
    documents_held: BTreeMap<(String, u32), u64>,
    /// How many of them were compared both ways.
    documents_compared: BTreeMap<(String, u32), u64>,
    /// Per network: the contract writes and documents read for the shapes, and how many hold
    /// each ([`Shape`]).
    read_for_shapes: BTreeMap<String, (u64, u64)>,
    shapes: BTreeMap<(String, Shape), u64>,
    /// The keywords the history's schemas hold, and what protocol version 15 makes of it.
    census: Census,
    /// The checks that refused an input of a transition that succeeded: the replay did not
    /// give it what its node did.
    refused_though_succeeded: Vec<String>,
    /// Whether an input of the transition being replayed broke a JSON Schema.
    schema_refusal: bool,
    /// Per network and protocol version, the transitions the network refused for breaking a
    /// JSON Schema, and how many of them hold an input refused for it here too.
    refused_by_the_node: BTreeMap<(String, u32), (u64, u64)>,
    /// Those that hold none.
    accepted_though_refused: Vec<String>,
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

    /// Notes an input the checks refused, if they refused it.
    fn note_refusal(
        &mut self,
        network: &str,
        transaction: &Transaction,
        kind: &str,
        what: &str,
        outcome: &Outcome,
    ) {
        let Verdict::Refused(code) = outcome.verdict else {
            return;
        };
        self.schema_refusal |= code == JSON_SCHEMA_ERROR_CODE;
        if transaction.status == "SUCCESS" {
            self.refused_though_succeeded.push(format!(
                "{network} {} ({kind}): {what}, refused {code}",
                transaction.hash
            ));
        }
    }

    /// Holds what the checks gave `transaction` to why its network refused it, once every
    /// input of it is checked.
    fn compare_with_the_node(
        &mut self,
        network: &str,
        protocol_version: u32,
        transaction: &Transaction,
    ) {
        let refused_here = std::mem::take(&mut self.schema_refusal);
        let refused_by_the_node = protocol_version <= LAST_CRATE_PROTOCOL_VERSION
            && transaction
                .error
                .as_deref()
                .is_some_and(|error| error.starts_with("JsonSchemaError"));
        if !refused_by_the_node {
            return;
        }
        let (refused, agreed) = self
            .refused_by_the_node
            .entry((network.to_owned(), protocol_version))
            .or_default();
        *refused += 1;
        *agreed += u64::from(refused_here);
        if !refused_here {
            self.accepted_though_refused.push(format!(
                "{network} {} at {protocol_version}: {}",
                transaction.hash,
                transaction.error.as_deref().unwrap_or_default()
            ));
        }
    }

    fn shape(&mut self, network: &str, shape: Shape, held: bool) {
        *self.shapes.entry((network.to_owned(), shape)).or_default() += u64::from(held);
    }

    fn skip(&mut self, network: &str, reason: impl Into<String>) {
        *self
            .skipped
            .entry((network.to_owned(), reason.into()))
            .or_default() += 1;
    }

    /// Skips `transaction`, which could not be read, and remembers it if it succeeded.
    fn unreadable(&mut self, network: &str, transaction: &Transaction, reason: impl Into<String>) {
        self.skip(network, reason);
        if transaction.status == "SUCCESS" {
            self.unreadable_though_succeeded
                .push(format!("{network} {}", transaction.hash));
        }
    }

    /// The networks and protocol versions with documents of transitions that succeeded and
    /// were not all compared, with how many there are and how many were: a comparison of a
    /// refused transition's document does not stand in for one, as the node may not have
    /// checked it.
    fn documents_unchecked(&self) -> Vec<(&(String, u32), u64, u64)> {
        self.documents_held
            .iter()
            .map(|(at, held)| (at, *held, self.documents_compared.get(at).copied()))
            .map(|(at, held, compared)| (at, held, compared.unwrap_or_default()))
            .filter(|(_, held, compared)| held != compared)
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
    let mut moderated = ModeratedDocuments::named_in(network);
    for transaction in &network.transactions {
        replay_transaction(network, transaction, &mut contracts, &mut moderated, report);
        let protocol_version = network.protocol_version_at(transaction.height());
        report.compare_with_the_node(&network.name, protocol_version, transaction);
    }
}

/// Replays every check of one transition.
fn replay_transaction(
    network: &Network,
    transaction: &Transaction,
    contracts: &mut Contracts,
    moderated: &mut ModeratedDocuments,
    report: &mut Report,
) {
    let height = transaction.height();
    let protocol_version = network.protocol_version_at(height);
    let platform_version =
        PlatformVersion::get(protocol_version).expect("expected a known protocol version");
    let Some(data) = &transaction.data else {
        report.unreadable(&network.name, transaction, "no bytes served");
        return;
    };
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) else {
        report.unreadable(&network.name, transaction, "bytes not base64");
        return;
    };
    let state_transition = match StateTransition::deserialize_from_bytes_untrusted(&bytes) {
        Ok(state_transition) => state_transition,
        Err(error) => {
            report.unreadable(
                &network.name,
                transaction,
                format!("{}: {error}", transaction.kind),
            );
            return;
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
            contracts,
            report,
        ),
        StateTransition::DataContractUpdate(update) => registration(
            network,
            transaction,
            update.data_contract(),
            succeeded,
            platform_version,
            contracts,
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
                    DocumentTransition::Create(create) => (Written::Create, create.data().clone()),
                    DocumentTransition::Replace(replace) => {
                        (Written::Replace(replace.revision()), replace.data().clone())
                    }
                    DocumentTransition::IndexOnlyDelete(delete) => {
                        (Written::DeleteByValue, delete.data().clone())
                    }
                    // Deleted, or changed in what this replay does not follow (its owner,
                    // its price)
                    _ => {
                        if succeeded {
                            moderated.forget(&document_transition.base().id());
                        }
                        continue;
                    }
                };
                report
                    .read_for_shapes
                    .entry(network.name.clone())
                    .or_default()
                    .1 += 1;
                report.shape(
                    &network.name,
                    Shape::BothZeros,
                    data.values().any(holds_both_zeros),
                );
                if succeeded {
                    *report
                        .documents_held
                        .entry((network.name.clone(), protocol_version))
                        .or_default() += 1;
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
                if let Some(document_type) = contract.document_type_optional_for_name(&type_name) {
                    with_rules = !document_type.property_constraints().is_empty();
                    // As the action transformer does before anything reads the data
                    if !matches!(
                        document_type.fill_generated_properties(&mut data, platform_version),
                        Ok(None)
                    ) {
                        report.skip(&network.name, "generated properties not filled");
                        continue;
                    }
                }
                let replaced_revision = match written {
                    Written::Replace(revision) => Some(revision),
                    _ => None,
                };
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
                if succeeded {
                    match kind {
                        "delete by value" => moderated.forget(&base.id()),
                        _ => moderated.write(
                            &base.id(),
                            Moderated {
                                owner_id,
                                properties: data.clone(),
                                revision: replaced_revision.unwrap_or(INITIAL_REVISION),
                            },
                        ),
                    }
                }
                judge(
                    network,
                    transaction,
                    contracts,
                    Judged {
                        contract_id: base.data_contract_id(),
                        type_name,
                        kind,
                        properties: Value::from(data),
                        system,
                    },
                    platform_version,
                    report,
                );
            }
        }
        StateTransition::ContractUserModeration(moderation)
            if protocol_version <= LAST_CRATE_PROTOCOL_VERSION =>
        {
            let (document_type_name, document_id, fields) = match moderation.action() {
                ContractUserModerationAction::ChangeDocumentFields {
                    document_type_name,
                    document_id,
                    fields,
                    ..
                } => (document_type_name, document_id, fields),
                ContractUserModerationAction::DeleteDocument { document_id, .. } => {
                    if succeeded {
                        moderated.forget(document_id);
                    }
                    return;
                }
                ContractUserModerationAction::RestoreDocument {
                    document_type_name,
                    document,
                } => {
                    let restored = contracts
                        .get(moderation.data_contract_id(), platform_version)
                        .ok()
                        .and_then(|contract| {
                            contract.document_type_optional_for_name(document_type_name)
                        })
                        .and_then(|document_type| {
                            Document::from_bytes(
                                document.as_slice(),
                                document_type,
                                platform_version,
                            )
                            .ok()
                        });
                    match restored {
                        Some(document) if succeeded => moderated.write(
                            &document.id(),
                            Moderated {
                                owner_id: document.owner_id(),
                                properties: document.properties().clone(),
                                revision: document.revision().unwrap_or(INITIAL_REVISION),
                            },
                        ),
                        Some(_) => {}
                        None => report.skip(&network.name, "restored document not read"),
                    }
                    return;
                }
                _ => return,
            };
            if succeeded {
                *report
                    .documents_held
                    .entry((network.name.clone(), protocol_version))
                    .or_default() += 1;
            }
            let Some(document) = moderated.change(document_id, fields, succeeded) else {
                report.skip(
                    &network.name,
                    "moderator change of a document this replay does not hold",
                );
                return;
            };
            judge(
                network,
                transaction,
                contracts,
                Judged {
                    contract_id: moderation.data_contract_id(),
                    type_name: document_type_name.clone(),
                    // Only a change that passes its own checks reaches the schema check
                    kind: if succeeded {
                        "moderator change"
                    } else {
                        "refused change"
                    },
                    properties: Value::from(document.properties),
                    // The rules a change is held to read state, so none is judged
                    system: document_system_values(
                        document.owner_id,
                        height,
                        transaction.block_time_ms(),
                        Some(document.revision),
                        false,
                    ),
                },
                platform_version,
                report,
            );
        }
        _ => {}
    }
}

/// A document as the history last wrote it.
#[derive(Clone)]
struct Moderated {
    owner_id: Identifier,
    properties: BTreeMap<String, Value>,
    revision: Revision,
}

/// The documents a moderator's change to a document's fields names, each as the history last
/// wrote it: `None` before it is written, once it is deleted, and once a transition changed it
/// in what this replay does not follow.
#[derive(Default)]
struct ModeratedDocuments(HashMap<Identifier, Option<Moderated>>);

impl ModeratedDocuments {
    /// Those `network`'s history changes, none written yet. A change this does not find is
    /// one [`Self::change`] has no document for, which the replay counts and refuses.
    fn named_in(network: &Network) -> Self {
        let named = network
            .transactions
            .iter()
            .filter(|transaction| transaction.kind == "CONTRACT_USER_MODERATION")
            .filter_map(|transaction| {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(transaction.data.as_ref()?)
                    .ok()?;
                let StateTransition::ContractUserModeration(moderation) =
                    StateTransition::deserialize_from_bytes_untrusted(&bytes).ok()?
                else {
                    return None;
                };
                match moderation.action() {
                    ContractUserModerationAction::ChangeDocumentFields { document_id, .. } => {
                        Some((*document_id, None))
                    }
                    _ => None,
                }
            });
        Self(named.collect())
    }

    /// The history wrote `document`.
    fn write(&mut self, id: &Identifier, document: Moderated) {
        if let Some(held) = self.0.get_mut(id) {
            *held = Some(document);
        }
    }

    /// The history deleted the document, or changed it in what this does not follow.
    fn forget(&mut self, id: &Identifier) {
        if let Some(held) = self.0.get_mut(id) {
            *held = None;
        }
    }

    /// The document with a moderator's change of `fields` made as the node makes it: a `null`
    /// removes a field, any other value takes its place, and the revision is the next. Kept
    /// as the document's when the change `succeeded`. `None` when it is not held.
    fn change(
        &mut self,
        id: &Identifier,
        fields: &BTreeMap<String, Value>,
        succeeded: bool,
    ) -> Option<Moderated> {
        let held = self.0.get_mut(id)?;
        let mut changed = held.clone()?;
        for (field, value) in fields {
            if value.is_null() {
                changed.properties.remove(field);
            } else {
                changed.properties.insert(field.clone(), value.clone());
            }
        }
        changed.revision += 1;
        if succeeded {
            *held = Some(changed.clone());
        }
        Some(changed)
    }
}

/// A document's properties to hold to its type's schema.
struct Judged {
    contract_id: Identifier,
    type_name: String,
    kind: &'static str,
    properties: Value,
    system: DocumentSystemValues,
}

/// Holds a document to its type's schema both ways, at the protocol version of its block, and
/// counts it.
fn judge(
    network: &Network,
    transaction: &Transaction,
    contracts: &mut Contracts,
    judged: Judged,
    platform_version: &PlatformVersion,
    report: &mut Report,
) {
    let Judged {
        contract_id,
        type_name,
        kind,
        properties,
        system,
    } = judged;
    let protocol_version = platform_version.protocol_version;
    let succeeded = transaction.status == "SUCCESS";
    let contract = match contracts.get(contract_id, platform_version) {
        Ok(contract) => contract,
        Err(reason) => {
            report.skip(&network.name, reason);
            return;
        }
    };
    report.census.document(
        &network.name,
        &transaction.hash,
        contract,
        &type_name,
        succeeded,
        &properties,
        platform_version,
    );
    let crate_outcome = {
        let _crate = crate_reference::select();
        document_outcome(&contract.validate_document_properties(
            &type_name,
            properties.clone(),
            &system,
            platform_version,
        ))
    };
    let candidate_outcome = document_outcome(&contract.validate_document_properties(
        &type_name,
        properties,
        &system,
        platform_version,
    ));
    let what = format!("{type_name} of {contract_id}");
    report.note_refusal(&network.name, transaction, kind, &what, &crate_outcome);
    let compared = report.record(Check {
        network: network.name.clone(),
        transaction: transaction.hash.clone(),
        protocol_version,
        kind,
        what,
        crate_outcome,
        candidate_outcome,
    });
    if compared && succeeded {
        *report
            .documents_compared
            .entry((network.name.clone(), protocol_version))
            .or_default() += 1;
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
        let schemas = || {
            format
                .document_schemas()
                .values()
                .chain(format.schema_defs().into_iter().flat_map(BTreeMap::values))
        };
        report
            .read_for_shapes
            .entry(network.name.clone())
            .or_default()
            .0 += 1;
        let root_patterns = protocol_version <= LAST_OPEN_ROOT_PROTOCOL_VERSION
            && format.document_schemas().values().any(|schema| {
                schema.as_map().is_some_and(|entries| {
                    entries.iter().any(|(name, _)| {
                        matches!(name.as_text(), Some("pattern" | "patternProperties"))
                    })
                })
            });
        report.shape(&network.name, Shape::RootPattern, root_patterns);
        report.shape(
            &network.name,
            Shape::DependentSchemas,
            schemas().any(|schema| holds_key(schema, "dependentSchemas")),
        );
        report.shape(
            &network.name,
            Shape::BothZeros,
            schemas().any(holds_both_zeros),
        );
        report.shape(
            &network.name,
            Shape::UnevaluatedProperties,
            schemas().any(|schema| holds_key(schema, "unevaluatedProperties")),
        );
        let crate_outcome = registration_outcome(format, true, platform_version);
        let what = format!("contract {}", format.id());
        report.note_refusal(
            &network.name,
            transaction,
            "registration",
            &what,
            &crate_outcome,
        );
        report.census.contract_write(
            &network.name,
            &transaction.hash,
            format,
            succeeded,
            &crate_outcome,
            platform_version,
        );
        report.record(Check {
            network: network.name.clone(),
            transaction: transaction.hash.clone(),
            protocol_version,
            kind: "registration",
            what,
            crate_outcome,
            candidate_outcome: registration_outcome(format, false, platform_version),
        });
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
    for (network, (contract_writes, documents)) in &report.read_for_shapes {
        eprintln!(
            "{network}: {contract_writes} contract writes and {documents} documents read for \
             the shapes Platform's own code reads by a rule of its own"
        );
    }
    for ((network, shape), count) in &report.shapes {
        eprintln!("{network}: {count} {}", shape.described());
    }
    for ((network, reason), count) in &report.skipped {
        eprintln!("skipped on {network}: {count} x {reason}");
    }
    report.census.print();
    eprintln!(
        "\n{} documents of transitions that succeeded, {} of them compared",
        report.documents_held.values().sum::<u64>(),
        report.documents_compared.values().sum::<u64>()
    );
    eprintln!(
        "{} inputs of transitions that succeeded are refused here",
        report.refused_though_succeeded.len()
    );
    for input in report.refused_though_succeeded.iter().take(50) {
        eprintln!("REFUSED THOUGH SUCCEEDED {input}");
    }
    for ((network, version), (refused, agreed)) in &report.refused_by_the_node {
        eprintln!(
            "{network} {version}: {refused} transitions its nodes refused for breaking a JSON \
             Schema, {agreed} of them refused for it here"
        );
    }
    for transaction in report.accepted_though_refused.iter().take(50) {
        eprintln!("ACCEPTED THOUGH REFUSED {transaction}");
    }
    for failure in report.failures.iter().take(200) {
        eprintln!("NO VERDICT {failure}");
    }
    for divergence in report.divergences.iter().take(200) {
        eprintln!("DIVERGED {divergence}");
    }
    assert!(
        report.unreadable_though_succeeded.is_empty(),
        "transitions that succeeded could not be read: {:?}",
        report.unreadable_though_succeeded
    );
    assert_eq!(
        report.census.not_read_whole(),
        Vec::<String>::new(),
        "the keywords of these document types are not all counted"
    );
    assert!(
        report.failures.is_empty(),
        "{} inputs got no verdict one way or both",
        report.failures.len()
    );
    assert!(
        report.documents_unchecked().is_empty(),
        "not every document of a transition that succeeded was compared (network and protocol \
         version, documents, compared): {:?}",
        report.documents_unchecked()
    );
    assert!(
        !report.tallies.is_empty(),
        "expected the history to hold an input both ways check"
    );
    assert!(
        report.refused_though_succeeded.is_empty() && report.accepted_though_refused.is_empty(),
        "the replay did not give {} inputs what their nodes did",
        report.refused_though_succeeded.len() + report.accepted_though_refused.len()
    );
    assert!(
        report.census.read_both(),
        "expected the history to hold contracts and documents"
    );
    assert!(
        report.divergences.is_empty(),
        "{} inputs diverged",
        report.divergences.len()
    );
}

/// The integer properties of `properties`, by path, each with the type it is stored as: a
/// property, a member of an object at any depth, and the elements of a typed array.
fn integer_types(
    properties: &IndexMap<String, DocumentProperty>,
    prefix: &str,
    found: &mut Vec<(String, DocumentPropertyType)>,
) {
    for (name, property) in properties {
        let path = format!("{prefix}{name}");
        match &property.property_type {
            DocumentPropertyType::Object(members) => {
                integer_types(members, &format!("{path}."), found)
            }
            DocumentPropertyType::TypedArray(array) => {
                if array.item_type.integer_type_name().is_some() {
                    found.push((format!("{path}[]"), (*array.item_type).clone()));
                }
            }
            integer if integer.integer_type_name().is_some() => found.push((path, integer.clone())),
            _ => {}
        }
    }
}

/// Every contract a network's history wrote says `"type": "integer"` and leaves the type to
/// its bounds. The rewrite of stored contracts to typed definitions, which the first block of
/// protocol version 16 runs, names each type: every contract write of the history, taken as
/// a node holds it at that block, is rewritten or kept as stored for a reason that has
/// nothing to do with its integers, and each integer property of a rewritten contract is
/// stored as the type it was.
#[test]
#[ignore = "replays a network's history: set PLATFORM_HISTORY_CORPUS"]
fn should_name_the_integer_types_of_every_historical_contract_as_it_stored_them() {
    let directory = corpus().expect("expected PLATFORM_HISTORY_CORPUS");
    let latest = PlatformVersion::latest();
    let mut networks: Vec<PathBuf> = std::fs::read_dir(&directory)
        .expect("expected the corpus directory")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.join("transactions.jsonl").exists())
        .collect();
    networks.sort();
    assert!(!networks.is_empty(), "expected a network directory");

    let mut moved: Vec<String> = Vec::new();
    for path in networks {
        let network = Network::load(&path);
        let (mut written, mut rewritten, mut with_integers, mut integers) = (0, 0, 0, 0);
        // Why a contract write is kept as stored, with how many are and how many of those
        // declare an integer
        let mut kept: BTreeMap<String, (usize, usize)> = BTreeMap::new();
        for transaction in &network.transactions {
            if !transaction.is_contract_written() {
                continue;
            }
            let Some(bytes) = transaction
                .data
                .as_ref()
                .and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok())
            else {
                continue;
            };
            let Ok(state_transition) = StateTransition::deserialize_from_bytes_untrusted(&bytes)
            else {
                continue;
            };
            let mut format = match &state_transition {
                StateTransition::DataContractCreate(create) => create.data_contract().clone(),
                StateTransition::DataContractUpdate(update) => update.data_contract().clone(),
                _ => continue,
            };
            // As the upgrade to protocol version 12 left a contract written before it
            if network.protocol_version_at(transaction.height()) < SCHEMA_STRIP_PROTOCOL_VERSION {
                strip_as_the_upgrade_to_12_did(&mut format);
            }
            written += 1;
            let stored = bincode::encode_to_vec(&format, PLATFORM_BINCODE_CONFIG)
                .expect("expected the contract to encode");
            // The contract as a node reads it before the rewrite, where it reads one
            let loaded =
                DataContract::try_from_platform_versioned(format, false, &mut vec![], latest).ok();
            let mut before = Vec::new();
            for (name, document_type) in loaded.iter().flat_map(|loaded| loaded.document_types()) {
                integer_types(document_type.properties(), &format!("{name}."), &mut before);
            }
            match DataContract::stored_bytes_as_definitions(&stored, latest)
                .expect("expected the latest protocol version to store definitions")
            {
                StoredContractAsDefinitions::Rewritten(bytes) => {
                    rewritten += 1;
                    let read_back =
                        DataContract::versioned_deserialize_trusted(&bytes, false, latest)
                            .expect("expected the rewritten contract to load");
                    let mut after = Vec::new();
                    for (name, document_type) in read_back.document_types() {
                        integer_types(document_type.properties(), &format!("{name}."), &mut after);
                    }
                    if before != after {
                        moved.push(format!("{} {}", network.name, transaction.hash));
                    }
                    integers += before.len();
                    if !before.is_empty() {
                        with_integers += 1;
                    }
                }
                StoredContractAsDefinitions::Kept(reason) => {
                    let reason: String = reason.to_string().chars().take(90).collect();
                    let entry = kept.entry(reason).or_default();
                    entry.0 += 1;
                    if !before.is_empty() {
                        entry.1 += 1;
                    }
                }
                StoredContractAsDefinitions::AlreadyDefinitions => {}
            }
        }
        eprintln!(
            "{}: {written} contract writes, {rewritten} rewritten ({with_integers} with              {integers} integer properties)",
            network.name
        );
        for (reason, (count, declaring_integers)) in &kept {
            eprintln!(
                "{}: kept as stored: {count} ({declaring_integers} declaring an integer) x                  {reason}",
                network.name
            );
        }
        assert!(rewritten > 0 && integers > 0, "{}", network.name);
        assert!(
            !kept
                .keys()
                .any(|reason| reason.contains("names no type it is stored as")),
            "{}: a contract was kept as stored for an integer type no name was found for",
            network.name
        );
    }
    assert!(
        moved.is_empty(),
        "{} contract writes store an integer property as another type once rewritten: {:?}",
        moved.len(),
        moved.iter().take(20).collect::<Vec<_>>()
    );
}

/// A replace the replay judges as a client is judged with what its transition tells: its own
/// revision, which a rule reading `$revision` is held to, and no stored document, so a rule
/// reading `$old.` is skipped rather than judged against a document taken as absent.
/// A contract of the history as a node of the latest protocol version holds it once its
/// first block has run: read back from the typed definitions it is rewritten to, or `None`
/// where the rewrite keeps it as it is stored.
fn rewritten_as_definitions(
    stored: &DataContract,
    platform_version: &PlatformVersion,
) -> Option<DataContract> {
    let bytes = stored.serialize_to_storage_bytes(platform_version).ok()?;
    match DataContract::stored_bytes_as_definitions(&bytes, platform_version).ok()? {
        StoredContractAsDefinitions::Rewritten(rewritten) => {
            DataContract::versioned_deserialize_trusted(&rewritten, false, platform_version).ok()
        }
        _ => None,
    }
}

/// The latest protocol version checks a document's properties as the platform values they
/// are, where it converted them to JSON and checked that. Every document a network's
/// history wrote, created, replaced or deleted by its values, in a batch that succeeded or
/// not, gets from the two the same result: the same verdict and, refused, the same error.
/// Each is checked against its contract as the latest protocol version holds it, read from
/// its stored schemas and read back from the definitions it is rewritten to.
#[test]
#[ignore = "replays a network's history: set PLATFORM_HISTORY_CORPUS"]
fn should_check_every_historical_document_as_platform_values_as_through_json() {
    let directory = corpus().expect("expected PLATFORM_HISTORY_CORPUS");
    let latest = PlatformVersion::latest();
    let mut networks: Vec<PathBuf> = std::fs::read_dir(&directory)
        .expect("expected the corpus directory")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.join("transactions.jsonl").exists())
        .collect();
    networks.sort();
    assert!(!networks.is_empty(), "expected a network directory");

    let mut divergences: Vec<String> = Vec::new();
    for path in networks {
        let network = Network::load(&path);
        let mut contracts = Contracts::default();
        // Each contract rewritten to definitions, built once for the documents that name it
        let mut rewritten: HashMap<Identifier, Option<DataContract>> = HashMap::new();
        // Documents compared, how many of them were refused and how many got no verdict
        // either way (a rule reading a total only consensus reads), by the form of the
        // contract
        let mut compared: BTreeMap<&str, (usize, usize, usize)> = BTreeMap::new();
        let mut skipped: BTreeMap<&str, usize> = BTreeMap::new();
        for transaction in &network.transactions {
            let height = transaction.height();
            // A contract write that succeeded and cannot be read would leave the documents
            // after it compared against the contract before it
            let unread = |what: &str| {
                assert!(
                    !transaction.is_contract_written(),
                    "{} {}: a contract write that succeeded {what}",
                    network.name,
                    transaction.hash
                );
            };
            let Some(bytes) = transaction
                .data
                .as_ref()
                .and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok())
            else {
                unread("has no bytes that decode");
                continue;
            };
            let Ok(state_transition) = StateTransition::deserialize_from_bytes_untrusted(&bytes)
            else {
                unread("does not read as a state transition");
                continue;
            };
            let succeeded = transaction.status == "SUCCESS";
            let batch = match &state_transition {
                StateTransition::DataContractCreate(create) if succeeded => {
                    rewritten.remove(&create.data_contract().id());
                    contracts.register(create.data_contract(), network.protocol_version_at(height));
                    continue;
                }
                StateTransition::DataContractUpdate(update) if succeeded => {
                    rewritten.remove(&update.data_contract().id());
                    contracts.register(update.data_contract(), network.protocol_version_at(height));
                    continue;
                }
                StateTransition::Batch(batch) => batch,
                _ => continue,
            };
            let owner_id = batch.owner_id();
            let block_time_ms = transaction.block_time_ms();
            for batched in batch.transitions_iter() {
                let BatchedTransitionRef::Document(document_transition) = batched else {
                    continue;
                };
                let (written, data) = match document_transition {
                    DocumentTransition::Create(create) => (Written::Create, create.data().clone()),
                    DocumentTransition::Replace(replace) => {
                        (Written::Replace(replace.revision()), replace.data().clone())
                    }
                    DocumentTransition::IndexOnlyDelete(delete) => {
                        (Written::DeleteByValue, delete.data().clone())
                    }
                    _ => continue,
                };
                let base = document_transition.base();
                let type_name = base.document_type_name().clone();
                let contract_id = base.data_contract_id();
                let stored = match contracts.get(contract_id, latest) {
                    Ok(contract) => contract,
                    Err(reason) => {
                        *skipped.entry(reason).or_default() += 1;
                        continue;
                    }
                };
                let as_definitions = rewritten
                    .entry(contract_id)
                    .or_insert_with(|| rewritten_as_definitions(stored, latest))
                    .as_ref();
                // A system contract is held as definitions already, and has no other form
                for contract in [Some(stored), as_definitions].into_iter().flatten() {
                    let form = if contract.is_held_as_definitions() {
                        "held as definitions"
                    } else {
                        "held as schemas"
                    };
                    let mut data = data.clone();
                    let mut with_rules = false;
                    if let Some(document_type) =
                        contract.document_type_optional_for_name(&type_name)
                    {
                        with_rules = !document_type.property_constraints().is_empty();
                        if !matches!(
                            document_type.fill_generated_properties(&mut data, latest),
                            Ok(None)
                        ) {
                            *skipped
                                .entry("generated properties not filled")
                                .or_default() += 1;
                            continue;
                        }
                    }
                    let system = match written {
                        Written::DeleteByValue => {
                            data.remove("$createdAt");
                            DocumentSystemValues::default()
                        }
                        Written::Create => document_system_values(
                            owner_id,
                            height,
                            block_time_ms,
                            None,
                            !with_rules,
                        ),
                        Written::Replace(revision) => document_system_values(
                            owner_id,
                            height,
                            block_time_ms,
                            Some(revision),
                            !with_rules,
                        ),
                    };
                    let properties = Value::from(data);
                    let through_json = contract.validate_document_properties_through_json(
                        &type_name,
                        properties.clone(),
                        &system,
                        latest,
                    );
                    let as_values = contract
                        .validate_document_properties(&type_name, properties, &system, latest);
                    let expected = format!("{through_json:?}");
                    if format!("{as_values:?}") != expected {
                        divergences.push(format!(
                            "{} {} {type_name} {form}: through JSON {expected}, as values \
                             {as_values:?}",
                            network.name, transaction.hash
                        ));
                    }
                    let tally = compared.entry(form).or_default();
                    tally.0 += 1;
                    match &through_json {
                        Ok(result) => tally.1 += usize::from(!result.is_valid()),
                        Err(_) => tally.2 += 1,
                    }
                }
            }
        }
        for (form, (documents, refused, no_verdict)) in &compared {
            eprintln!(
                "{}: {documents} documents compared against their contract {form}: {refused} \
                 refused, {no_verdict} with no verdict either way",
                network.name
            );
        }
        for (reason, count) in &skipped {
            eprintln!("skipped on {}: {count} x {reason}", network.name);
        }
        assert!(
            compared.values().all(|(documents, _, _)| *documents > 0) && compared.len() == 2,
            "expected documents compared in both forms on {}: {compared:?}",
            network.name
        );
    }
    for divergence in divergences.iter().take(50) {
        eprintln!("DIVERGED {divergence}");
    }
    assert!(
        divergences.is_empty(),
        "{} documents diverged",
        divergences.len()
    );
}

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

/// A moderator's change is judged on the document as it stands at that change: with the
/// changes before it that succeeded, and on none once the document is deleted.
#[test]
fn should_change_a_moderated_document_as_the_history_last_wrote_it() {
    let (id, other) = (Identifier::from([1; 32]), Identifier::from([2; 32]));
    let mut documents = ModeratedDocuments(HashMap::from([(id, None)]));
    let fields = |fields: &[(&str, Value)]| -> BTreeMap<String, Value> {
        fields
            .iter()
            .map(|(name, value)| (name.to_string(), value.clone()))
            .collect()
    };
    let hidden = fields(&[("hidden", Value::Bool(true))]);
    let written = Moderated {
        owner_id: other,
        properties: fields(&[("text", Value::U64(1)), ("note", Value::U64(2))]),
        revision: 3,
    };

    // Not written yet
    assert!(documents.change(&id, &hidden, true).is_none());

    documents.write(&id, written.clone());
    // A document no change names is not kept
    documents.write(&other, written);
    assert!(documents.change(&other, &hidden, true).is_none());

    // A refused change is judged, and leaves the document as it was
    let refused = documents.change(&id, &hidden, false).expect("held");
    assert_eq!(refused.revision, 4);
    let changed = documents
        .change(&id, &fields(&[("note", Value::Null)]), true)
        .expect("held");
    assert_eq!(changed.revision, 4);
    assert_eq!(changed.properties, fields(&[("text", Value::U64(1))]));
    let changed_again = documents.change(&id, &hidden, true).expect("held");
    assert_eq!(changed_again.revision, 5);
    assert_eq!(changed_again.owner_id, other);
    assert_eq!(
        changed_again.properties,
        fields(&[("text", Value::U64(1)), ("hidden", Value::Bool(true))])
    );

    documents.forget(&id);
    assert!(documents.change(&id, &hidden, true).is_none());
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

/// A list past 15 items is counted for both zeros where they lie beneath its items, at any
/// depth, as well as where they are items of it; a shorter list is not.
#[test]
fn should_count_a_long_list_holding_both_zeros_beneath_its_items() {
    let filler = || (0..14).map(Value::U64);
    let long =
        |first: Value, second: Value| Value::Array(filler().chain([first, second]).collect());
    let within = |zero: f64| {
        Value::Map(vec![(
            Value::Text("a".to_string()),
            Value::Array(vec![Value::Float(zero)]),
        )])
    };
    assert!(holds_both_zeros(&long(
        Value::Float(0.0),
        Value::Float(-0.0)
    )));
    assert!(holds_both_zeros(&long(within(0.0), within(-0.0))));
    assert!(holds_both_zeros(&long(Value::Float(0.0), within(-0.0))));
    assert!(!holds_both_zeros(&long(within(0.0), within(0.0))));
    assert!(!holds_both_zeros(&long(Value::Float(-0.0), Value::U64(0))));
    // Not past 15 items
    let short = Value::Array(vec![within(0.0), within(-0.0)]);
    assert!(!holds_both_zeros(&short));
    // A long list held deeper
    let deeper = Value::Map(vec![(
        Value::Text("b".to_string()),
        Value::Array(vec![long(within(0.0), within(-0.0))]),
    )]);
    assert!(holds_both_zeros(&deeper));
}
