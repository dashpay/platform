# Data Contracts

If you have ever built a traditional web application, you know the pattern: define a database schema, then write code that reads and writes data conforming to that schema. Dash Platform follows the same idea, but on a decentralized network. A **data contract** is the on-chain schema that defines what application data looks like, how it is indexed, and who can modify it.

Every application on Dash Platform -- whether it is DPNS (the naming service), DashPay (social payments), or your own custom dApp -- starts by registering a data contract. Once registered, users can create, update, and query *documents* that conform to that contract's schema. Think of the data contract as the `CREATE TABLE` statement and documents as the rows.

## The DataContract Enum

Like almost every core type in Platform, `DataContract` is a versioned enum. You will find its definition in `packages/rs-dpp/src/data_contract/mod.rs`:

```rust
#[derive(Debug, Clone, PartialEq, From, PlatformVersioned)]
pub enum DataContract {
    V0(DataContractV0),
    V1(DataContractV1),
}
```

This is a pattern you will see over and over: the top-level type is an enum whose variants are concrete struct versions. The `PlatformVersioned` derive macro wires it into the protocol versioning system, and the `From` derive gives you free `.into()` conversions from either variant.

The enum also provides direct-access helpers for when you know exactly which version you are dealing with:

```rust
impl DataContract {
    pub fn as_v0(&self) -> Option<&DataContractV0> { ... }
    pub fn as_v1(&self) -> Option<&DataContractV1> { ... }
    pub fn into_v0(self) -> Option<DataContractV0> { ... }
    pub fn into_v1(self) -> Option<DataContractV1> { ... }
}
```

In tests, there are convenience methods `as_latest()` and `into_latest()` that always return the most recent variant. These are gated behind `#[cfg(test)]` because production code should never assume which version is "latest" -- the protocol version determines that.

## What Lives Inside a Data Contract

The V0 struct contains the essentials. From `packages/rs-dpp/src/data_contract/v0/data_contract.rs`:

```rust
pub struct DataContractV0 {
    pub(crate) id: Identifier,
    pub(crate) version: u32,
    pub(crate) owner_id: Identifier,
    pub document_types: BTreeMap<DocumentName, DocumentType>,
    pub(crate) metadata: Option<Metadata>,
    pub(crate) config: DataContractConfig,
    pub(crate) schema_defs: Option<BTreeMap<DefinitionName, Value>>,
}
```

The key fields are:

- **`id`**: A 32-byte identifier derived from the contract creation transaction. Globally unique.
- **`version`**: A monotonically increasing counter. Every time the contract owner updates the contract, this increments.
- **`owner_id`**: The identity that created (and can update) this contract.
- **`document_types`**: A map from document type names (like `"contactRequest"` or `"domain"`) to their `DocumentType` definitions, which include the JSON Schema, indexes, and mutability rules.
- **`config`**: Contract-level configuration such as whether documents can be deleted, encryption key requirements, and so on.
- **`schema_defs`**: Shared JSON Schema `$defs` that document types can reference.

## What V1 Added

`DataContractV1` extends V0 with several important capabilities. From `packages/rs-dpp/src/data_contract/v1/data_contract.rs`:

```rust
pub struct DataContractV1 {
    // All V0 fields...
    pub id: Identifier,
    pub version: u32,
    pub owner_id: Identifier,
    pub document_types: BTreeMap<DocumentName, DocumentType>,
    pub config: DataContractConfig,
    pub schema_defs: Option<BTreeMap<DefinitionName, Value>>,

    // New in V1:
    pub created_at: Option<TimestampMillis>,
    pub updated_at: Option<TimestampMillis>,
    pub created_at_block_height: Option<BlockHeight>,
    pub updated_at_block_height: Option<BlockHeight>,
    pub created_at_epoch: Option<EpochIndex>,
    pub updated_at_epoch: Option<EpochIndex>,
    pub groups: BTreeMap<GroupContractPosition, Group>,
    pub tokens: BTreeMap<TokenContractPosition, TokenConfiguration>,
    pub keywords: Vec<String>,
    pub description: Option<String>,
}
```

The additions fall into four categories:

1. **Timestamps and block tracking** -- `created_at`, `updated_at`, `created_at_block_height`, `updated_at_block_height`, `created_at_epoch`, `updated_at_epoch`. These provide an immutable audit trail of when the contract was created and last modified.

2. **Groups** -- `BTreeMap<GroupContractPosition, Group>`. Groups enable multiparty governance. Each group has a set of member identities with associated voting power and a required power threshold for actions.

3. **Tokens** -- `BTreeMap<TokenContractPosition, TokenConfiguration>`. Contracts can now define and manage tokens with configurable supply limits, minting/burning rules, and governance controls.

4. **Searchability** -- `keywords` and `description` make contracts discoverable through the platform's `search` system contract.

## The Versioned Accessors Pattern

Here is where it gets interesting. You do not access data contract fields directly in most code. Instead, you go through *accessor traits*. These live in `packages/rs-dpp/src/data_contract/accessors/`.

The V0 getter trait, defined in `accessors/v0/mod.rs`:

```rust
pub trait DataContractV0Getters {
    fn id(&self) -> Identifier;
    fn id_ref(&self) -> &Identifier;
    fn version(&self) -> u32;
    fn owner_id(&self) -> Identifier;
    fn document_type_for_name(&self, name: &str)
        -> Result<DocumentTypeRef<'_>, DataContractError>;
    fn document_types(&self) -> &BTreeMap<DocumentName, DocumentType>;
    fn config(&self) -> &DataContractConfig;
    // ... and more
}

pub trait DataContractV0Setters {
    fn set_id(&mut self, id: Identifier);
    fn set_version(&mut self, version: u32);
    fn increment_version(&mut self);
    fn set_owner_id(&mut self, owner_id: Identifier);
    fn set_config(&mut self, config: DataContractConfig);
}
```

`set_config` assigns the config alone. The document types are compiled from the config too (`sizedIntegerTypes` sizes integer properties, and the contract defaults fill in what a type does not declare), so a client that edits a contract's config calls `DataContract::set_config_and_rebuild_document_types` instead, which rebuilds them from the new config in the same step or leaves the contract unchanged.

And the V1 getter trait extends V0, defined in `accessors/v1/mod.rs`:

```rust
pub trait DataContractV1Getters: DataContractV0Getters {
    fn groups(&self) -> &BTreeMap<GroupContractPosition, Group>;
    fn tokens(&self) -> &BTreeMap<TokenContractPosition, TokenConfiguration>;
    fn created_at(&self) -> Option<TimestampMillis>;
    fn updated_at(&self) -> Option<TimestampMillis>;
    fn keywords(&self) -> &Vec<String>;
    fn description(&self) -> Option<&String>;
    // ... and more
}
```

Notice that `DataContractV1Getters` has a supertrait bound on `DataContractV0Getters`. This means anything that implements V1 getters automatically has V0 getters too. You can use both interchangeably.

## How the Enum Dispatches

The magic happens in `packages/rs-dpp/src/data_contract/accessors/mod.rs`, where the top-level `DataContract` enum implements both traits by dispatching to the inner variant:

```rust
impl DataContractV0Getters for DataContract {
    fn id(&self) -> Identifier {
        match self {
            DataContract::V0(v0) => v0.id(),
            DataContract::V1(v1) => v1.id(),
        }
    }

    fn version(&self) -> u32 {
        match self {
            DataContract::V0(v0) => v0.version(),
            DataContract::V1(v1) => v1.version(),
        }
    }
    // ... every method follows this pattern
}
```

For V1-only fields, the implementation gracefully handles V0 contracts:

```rust
impl DataContractV1Getters for DataContract {
    fn groups(&self) -> &BTreeMap<GroupContractPosition, Group> {
        match self {
            DataContract::V0(_) => &EMPTY_GROUPS,  // static empty map
            DataContract::V1(v1) => &v1.groups,
        }
    }

    fn tokens(&self) -> &BTreeMap<TokenContractPosition, TokenConfiguration> {
        match self {
            DataContract::V0(_) => &EMPTY_TOKENS,  // static empty map
            DataContract::V1(v1) => &v1.tokens,
        }
    }

    fn created_at(&self) -> Option<TimestampMillis> {
        match self {
            DataContract::V0(_) => None,
            DataContract::V1(v1) => v1.created_at,
        }
    }
}
```

This is a deliberate design choice. When code asks a V0 contract for its groups, it gets an empty map rather than an error. When it asks for a timestamp, it gets `None`. The calling code does not need to know or care which version it is working with -- it just checks whether the `Option` has a value or whether the map is empty.

## Serialization Strategy

Data contracts use a two-step serialization approach. They are first converted to a `DataContractInSerializationFormat` (a common intermediate representation), then serialized to bytes using bincode with big-endian encoding:

```rust
impl PlatformSerializableWithPlatformVersion for DataContract {
    fn serialize_to_bytes_with_platform_version(
        &self,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<u8>, ProtocolError> {
        let serialization_format: DataContractInSerializationFormat =
            self.try_into_platform_versioned(platform_version)?;
        let config = PLATFORM_BINCODE_CONFIG;
        bincode::encode_to_vec(serialization_format, config)
            .map_err(|e| PlatformSerializationError(
                format!("unable to serialize DataContract: {}", e)
            ))
    }
}
```

This intermediate format is important because serialization versions and code structure versions are independent. A contract serialized as V1 ten years ago must still be deserializable, even if the code structures have evolved to V5 by then. The serialization format acts as the bridge.

There is also `versioned_limit_deserialize`, which imposes a size limit and always performs full validation -- this is used for data coming from untrusted sources (anything not from Drive's own storage).

## The Typed Definition of a Document Type

An author writes a document type as a document schema, a JSON object. `DocumentTypeDefinition` (`packages/rs-dpp/src/data_contract/document_type/definition/`) holds the same declaration with one typed field per keyword, and nothing a node derives from it:

```rust
let definition = DocumentTypeDefinition::try_from_schema(&schema, platform_version)?;
let bytes = definition.serialize_to_bytes()?;
let schema_again = definition.to_schema(platform_version)?;
```

- **Reading a schema is a translation, not a registration.** `try_from_schema` holds a schema to the shape of the grammar: every keyword it knows, each with a value of the kind the keyword takes. A keyword the grammar does not have, a value of another kind and a key named twice in one object are refused. Whether the document type the keywords describe is one a network admits is decided elsewhere.
- **It says what the author wrote.** Every map of names keeps its order, a property keeps its `position`, and a keyword left out stays left out. `to_schema` writes the schema back, keyword for keyword. The property type shorthands (`"type": "identifier"`, `"type": "bytes"` with a `size`) are the one exception: they are written out as the byte arrays they stand for.
- **Its bytes are compact and safe to decode.** Each group of keywords is written as the keywords present, behind a mask saying which they are, so a keyword left out takes one bit. A name is never written twice and nesting is bounded, so bytes from anyone can be decoded.
- **A contract's `$defs` have the same form**: `SchemaDefinitions`.
- **It grows by appending, not by generations.** The grammar is some ninety types that hold one another, so a new keyword in a `V1` would mean a copy of every type between it and the document type, and a second set of types for the rules to check. A keyword added later is an optional keyword at the end of its group instead, where it takes the next bit of the mask (every group writes a mask, one with no optional keyword too), and a name, a code or a variant goes at the end of its type: bytes written before it existed decode as they did. Three things follow:
  - Nothing moves. A keyword keeps its position and the type of its value for good and is never removed; one no longer wanted is refused in new contracts from a protocol version on, and still decodes. A test (`definition/v0/layout.rs`) pins all 408 positions.
  - A keyword added after the first protocol version that carries definitions says the version it is available from. Below that version a node refuses it exactly as a node built before the keyword existed does, as bytes that do not decode, because both builds validate the same blocks until the version is in force. No keyword has been added yet, so no code checks this yet: the first one added brings the check.
  - The generation the form carries (`DocumentTypeDefinition::V0`) is kept for what appending can not do: a keyword whose value changes shape, a group grown past the 64 optional keywords its mask has bits for, another layout of the bytes.

From protocol version 16 a document type can be built from its definition (`DocumentType::try_from_definition`), and registration judges the definition itself:

- **A definition is checked as a definition.** The grammar already rules out an unknown keyword and a value of the wrong kind, so the check (`try_from_schema/typed_schema_check`) holds what the grammar leaves free: the text of a name or a path, the range of a number, the length of a list, two entries that must differ, a keyword that needs another. Each rule is one the schema check makes of the schema the definition writes back to, so a definition is refused exactly when that schema is. The refusal is `InvalidDocumentTypeDefinitionError` (10284), which says where in the definition the rule is broken, in the keywords the author wrote (`properties.title.maxLength`).
- **One rule is the definition's own: a `$ref` names one of the contract's definitions, `#/$defs/<name>`.** A schema's `$ref` is a pointer into its JSON and may lead anywhere in it. A definition is not JSON, so any other pointer is refused. Every `$ref` of the document types registered on mainnet and testnet has this form.
- **The validator of its documents is built from the definition**, and is the one built of the schema it writes back to.
- **Its size is billed in bytes.** Registration records the bytes the definition and the contract's definitions encode to, at the rate a schema pays for each value it holds.

### What a contract transition carries

From protocol version 16 a contract create or update transition carries the contract in format version 3 (`DataContractInSerializationFormat::V3`). That format holds each document type as its `DocumentTypeDefinition` and the contract's `$defs` as `SchemaDefinitions`, in place of JSON schemas. Every other field is the one format version 1 holds.

- **A transition carrying schemas is refused from protocol version 16.** Formats 0 and 1 are not active from that version. A create or update carrying one is refused as not active, without charge, in `check_tx` and in a block. Before protocol version 16 the reverse holds: a transition carrying format version 3 is refused the same way.
- **A contract registered or updated from protocol version 16 is stored as its definitions alone.** Drive stores it in format version 3 itself, the format the transition carried it in, with the time fields the node sets. State holds what was declared and nothing derived from it: no JSON schema and no compiled document type. The document types are built from the definitions when the contract is read, by a node from its state and by a client from a proof; what is built is at most a cache of the reader, never part of state. A document type built from a definition holds no schema in memory either: the node validates documents, checks updates and reads another contract's declarations from the definitions.
- **A stored contract is built by the reading protocol version.** A contract stored as definitions has its document types built from them by the build the reading protocol version selects (`create_document_types_from_definitions`, `try_from_definition`), so a change to how a definition is built is a new generation, and a protocol version that selects it reads every stored contract with it: such a change needs the care a migration needs.
- **A client checks the signature on a proof before it builds a contract from it.** A proof says what state holds only once its root is the one the network signed. Drive's verifiers named `_bytes` (`Drive::verify_contract_bytes`, `verify_contract_return_serialization_bytes`, `verify_contracts_bytes`, `verify_contract_history_bytes`, `verify_contracts_by_range_bytes`) check the proof against the root it computes to and give that root with the contract's bytes, not read (`ProvedContractBytes`). The client proof verifier (`rs-drive-proof-verifier`) checks the signature on the root and builds the contract after, so it builds nothing from a proof the network did not sign. For the proof of a contract create or update it reads the root alone first (`Drive::verify_state_transition_proof_root_before_contract_build`), checks the signature, and verifies the proof after. Drive's verifiers that return a `DataContract` build it before they return, so before their caller can check the root: they stay for a caller that checks the root elsewhere, as `wasm-drive-verify` does, which hands the root to its caller.
- **A proof of a contract stored as definitions is bounded before and while it is built.** A verifier that returns a contract decodes it before the proof is checked against a signed root, so the bytes may be anyone's, and a contract built after the signature is read with the same bounds. What a build makes of definitions is not bounded by their length: a definition shared through `$defs` is built into every document type that refers to it. It holds a format version 3 contract to `max_serialized_size`, refuses one unread where the verifying protocol version is before 16, which stores none, and runs the depth, `$ref` cycle and reference walk of registration on the decoded definitions before it builds a document type from them. The walk holds a document type to reaching each of the contract's definitions once, so no definition is built into one document type twice and one document type builds no more properties than the definitions declare. It visits the contract's definitions once for each document type, so it costs the number of document types times the size of the definitions, both within `max_serialized_size`. It then builds the document types one at a time (`DataContract::try_from_unauthenticated_stored_format`), adding a lower bound of what each compiles to, and stops after the first document type that takes the sum over `max_compiled_contract_size`, which no stored contract's document types reach. Both are bounds on what is built, counted as properties and as stored bytes; neither is a measure of the memory the build uses. It refuses an index of more than the 10 properties registration admits before building anything, since a document type's index structure is as deep as its longest index, and it compiles no pattern of a contested index, leaving each to its first match. A contract in state passed the walk and the caps when it was registered, so an honest proof decodes.
- **`check_tx` stops building a contract once it compiles past the cap.** A block builds a create's or an update's contract whole and then holds it to `max_compiled_contract_size`. `check_tx` builds it without validation (`DataContract::try_from_carried_format_for_mempool`), adding a lower bound of what each document type compiles to, and stops after the first that takes the sum past the cap, refusing the contract with `DataContractCompiledMaxSizeExceededError` (10282) whose size is that lower bound: the contract compiles to at least that many bytes. The bound counts what document types' properties are stored as, so a contract whose compiled size is mostly indexes, rules or validation schemas is built whole and refused by the exact check, as before. A contract over `max_serialized_size` too gets 10282 from `check_tx` where the build stops early, and 10285 where it does not, which is what a block gives it. Where blocks hold no contract to a compiled size, `check_tx` builds the contract whole, and a reader of stored bytes counts a contract of schemas against no cap: one stored before protocol version 15 was held to none. From protocol version 16, a contract whose document types expand past `max_expanded_definitions_size` is refused before this build begins (see below).
- **A contract is stored in the form it is held in.** A contract update carries definitions, so the updated contract is stored as them. A contract read back holding its schemas, one the rewrite below kept, keeps them and format version 2 when it is stored again without an update, as a token configuration update stores it. Nothing but the rewrite reads a schema as a definition to store a contract.
- **The first block of protocol version 16 rewrites the contracts already in state.** Every contract stored with its schemas is rewritten to its definitions (`Drive::rewrite_contracts_as_definitions`). Of a contract keeping its history, the latest revision is rewritten, which is the contract a node and a client read; the revisions before it stay in the bytes they are stored in, so the block's work grows with the number of contracts and not with the revisions they keep. No block reads an earlier revision: the history query serves it with its schemas, as before this version, and its proof carries the stored bytes. The block reads the system contracts first and then every other contract in the order of its id, and stops once the contracts it has read count for 64 MiB of stored bytes (`max_contract_bytes_read_by_definitions_rewrite`), each counted as its stored size and at least 2,048 bytes: at most 32,768 contracts. The contracts after that stay as they are stored and are stored as definitions when they are next updated. DPP decides what one stored contract is rewritten to (`DataContract::stored_bytes_as_definitions`). It is rewritten only where its definitions give a node, and a client reading a proof, the contract its stored bytes give: each document type compiles to the same stored form, every other field is equal, and both stored size caps hold. Any other contract stays in the bytes it is stored in and is read from its schemas as before, so nothing a stored contract holds fails the block. A rewritten contract keeps its storage flags, and no fee is charged or refunded for the difference in bytes: definitions take about half the bytes of the schemas they replace, and one byte more for a contract that declares next to nothing (no document type and empty `$defs`). The reference to the latest revision of a contract keeping its history is written again as it is stored, so that it follows the rewritten revision. On the contracts mainnet and testnet held on 4 December 2026, every contract is rewritten.
- **A system contract is held as its definitions from protocol version 16.** `load_system_data_contract` builds it from its JSON schemas, under the rules of registration, and from protocol version 16 rebuilds it from the definitions they read as, as a node reads it back from state. Genesis and protocol upgrades then store it as a transition's contract is stored, and a chain born at protocol version 16 stores every contract as a chain upgraded to it does.
- **A client is given a contract in the form it is held in.** From protocol version 16 the bytes of a contract held as definitions are its definitions (`contract_client_serialization_version`, `DataContract::serialize_to_bytes_with_platform_version`): the bytes a node stores and a proof carries. A query answered without a proof gives them, and a node writes no schema back to answer. Read back, the contract is held as definitions. A contract held as schemas is given in format version 1, as before. A client that reads such bytes without validation builds the contract with the bounded build a proof is read with. Reading them takes DPP's `json-conversion` feature: a build without it reads a contract of definitions only where it declares no document type and no `$defs`, and refuses any other as not supported, where before protocol version 16 it read every answer, which held schemas. It does not take `validation`: a build without that feature reads the contract without the rules of registration, bounded, where it asks `versioned_deserialize_untrusted` or `versioned_deserialize_with_bytes_len_untrusted` for no validation, or reopens it (`DataContract::reopen_untrusted`, `reopen_with_bytes_len_untrusted`). For a contract of definitions, full validation means the same in every build: asked for it, those two readers and `versioned_limit_deserialize_untrusted`, which always validates, read the contract under the rules of registration, and refuse it as not supported in a build without `validation`, which has none of them for definitions. A contract of JSON schemas (format versions 0 to 2) is read in such a build with the checks it has, fewer than the rules of registration, as it always was. A caller that holds a contract a node stored or answered with, and wants it read with whatever checks its build has, reopens it. Reopening differs from asking for full validation for one format in one build: a contract of definitions in a build without `validation` is read without validation, bounded, where full validation refuses it. A contract of JSON schemas is reopened with the checks the build has, so one whose key requirement is bound to a document type it does not have is still refused, and in a build with `validation` every contract is reopened under the rules of registration. An extended document reads its contract so, and so do the verifiers of `wasm-drive-verify`. Client code that asks a document type for its schema (`schema()`, `document_schemas()`), or a contract for its JSON or value form, gets the schema the definition writes back to, written the first time it is asked for. That schema says the same as the one the author wrote, but its keywords may come in another order. `DataContract::hash` hashes the bytes a client is given, so it follows the form too: the same contract at the same version hashes otherwise held as definitions than held as schemas, and a contract rewritten at the activation of protocol version 16 hashes otherwise than it did before. It is not an identifier of what a contract declares. Compare ids and versions, or use `declares_the_same_as`.
- **Two contracts are compared by what they declare.** A contract held as definitions (one fetched with a proof from a version 16 node) is not equal to the same contract held as schemas (one built from JSON). `DataContract::declares_the_same_as` compares the two, each document type and the `$defs` in the form it is held in: a contract can hold one document type as a schema beside others held as definitions, as a client that replaces one schema of a contract it fetched does. A document type built from a schema keeps the constraints of a typed array's elements (`minimum`, `maximum`, `enum`) as the values the schema holds, which may be signed integers where a definition holds the same numbers unsigned: of a type held as a schema and one held as a definition, those are compared as the numbers they are. It reads a schema as a definition, so it exists with the `json-conversion` feature only.
- **A client does not write definitions by hand.** The Rust constructors translate: `DataContractCreateTransition::new_from_data_contract`, `DataContractUpdateTransition::new_from_data_contract` and `DataContractInSerializationFormat::try_from_data_contract_for_transition` read each schema as a definition at the protocol version given, and carry schemas before protocol version 16. The JavaScript SDKs build their transitions through these. To translate one schema, call `DocumentTypeDefinition::try_from_schema`.
- **A schema that does not read as a definition cannot be registered or updated from protocol version 16.** The constructors refuse it, and no transition can carry it. These are schemas earlier protocol versions register and a definition does not hold:
  - a value the schema check takes for its shape and reads no further, held to the grammar by a definition: in an entry of `$defs` no property refers to, or in a keyword beside a `$ref` (any string as a `format`, a length written with a fraction);
  - a key registration passes over in a `contains`, or in the schema of a system property such as `$createdAt`;
  - a `contains` inside a `contains`, or a list inside a list of literals, nested deeper than 128 levels;
  - what only the meta-schemas before protocol version 15 admitted, such as a `contains` of `true`.

  A definition also reads schemas registration refuses. Among them, a `$ref` that does not name one of the contract's definitions (`#/$defs/<name>`) reads, and registration refuses it.

A test over the contract corpus (`packages/rs-dpp/tests/contract_corpus.rs`) holds every document type registered on mainnet and testnet to reading as a definition that writes back its schema.

**A contract is held to the size Drive stores a contract at.** Drive holds a stored contract without compiled document types to `max_serialized_size` (65,000 bytes), and for a contract held as definitions those are the bytes it is stored as from protocol version 16, format version 3. Registration and update refuse a contract over it with `DataContractMaxSerializedSizeExceededError` (10285), measured as Drive measures it. Through protocol version 15 a create or update transition is at most 20,480 bytes and carries the whole contract, so neither reaches the cap by itself. From protocol version 16 a transition takes up to 65,535 bytes and can carry a contract a little over the cap: `check_tx` refuses such a create with that error, and a block refuses it with a fee. A token configuration update changes a stored contract without carrying it, and is held to the same cap: on the definitions of a contract stored as definitions, and on the format version 1 bytes of one stored with its schemas. The compiled size has its own cap, `max_compiled_contract_size` (1 MiB), and error (10282). It holds every contract from protocol version 15, in whichever form it is stored: the stored bytes of a contract stored compiled (format version 2), and for a contract stored as its definitions the stored bytes plus the bytes its document types compile to, which are compiled to be measured and stored nowhere. That is the size the contract would be stored at with its compiled document types beside its definitions. A definition shared through `$defs` is stored once and built into every document type that refers to it, so a contract of a few thousand stored bytes can build to megabytes, and this cap, not the first, bounds what a contract builds to. The size check is charged per byte of that size, and Drive refuses a contract over either cap with the same measure (`DataContract::serialize_to_storage_bytes_with_capped_sizes`). `check_tx` measures it with all six time fields at their widest, since it cannot know the ones a block gives the contract.

**What a contract's document types expand to is capped before anything is built (protocol version 16).** The compiled size is measured once a contract is built. Before that, the typed definitions of a contract's document types are held to `max_expanded_definitions_size` (262,144 bytes), each `$ref` counted at the size the definition it names expands to, itself with each `$ref` it holds counted the same way: about what the document types would encode to were every reference written out in place. A reference counts where the build follows it, in a property's own `$ref` and in the schemas it holds (`items`, `contains`, its members); the same text in an example or another literal counts as its bytes alone. Each definition is measured once, so the measure costs the contract's own size. Contract create and update refuse a contract over it with `DataContractExpandedDefinitionsSizeExceededError` (10286) before building any document type, and `check_tx` refuses it with the same error before its parse; since `check_tx` refuses it from the transition alone, a block holding it is refused unpaid. The two caps measure different things, and both hold: a contract of 40 document types referring to a definition of 8 objects of 100 integers expands to 257,600 bytes, within this cap, and compiles to about 1.4 MB, which the compiled size cap refuses. No contract registered on mainnet or testnet expands to more than 15,464 bytes.

## Evolving a Contract: Adding Required Fields

Contract updates are deliberately conservative: existing documents must stay valid and their stored bytes must stay readable, so most schema changes that would break either are rejected. Historically that froze the `required` set of a document type in both directions — requiredness is baked into the document wire format (required properties serialize raw, optional ones carry a presence flag), so changing it would desynchronize every stored document's bytes from the schema used to read them.

From protocol v14, an update **may add a brand-new required property** by annotating it with `requiredSince` equal to the contract version the update creates:

```json
"properties": {
  "newField": { "type": "string", "maxLength": 63, "position": 4, "requiredSince": 3 }
},
"required": ["existingField", "newField"]
```

The rules, enforced by consensus (`DataContractInvalidRequiredFieldsUpdateError`, code 10276, on violation):

- The annotation must name **exactly the new contract version** — requiredness can be neither pre-scheduled for a future version nor backdated.
- Only **brand-new properties** can become required. Promoting an existing (optional) property is still rejected, as is removing anything from `required` or touching an existing `requiredSince` annotation.
- On contract **creation**, `requiredSince` may only be `1`.
- Annotations sit on **top-level properties** listed in `required`. From protocol version 15 they may also sit on an object's member listed in its object's `required` (see [requiredSince](../contract-keywords/required-since.md#members-of-an-object)).

What happens to data:

- **Existing documents are grandfathered.** Each document carries a *contract version stamp* recording the contract version its bytes conform to (see [Document Serialization](../serialization/document-serialization.md)); a document stamped below a property's `requiredSince` may omit that property and still reads, transfers, and deletes normally.
- **New writes are held to the new schema.** Creates must supply the property; replaces re-supply full content, so replacing a grandfathered document requires the new property and re-stamps the document at the current version — lazy migration, one document at a time.
- **Indexes are unaffected** because index additions on update remain banned — a newly added required field cannot be indexed retroactively (there is no backfill).

## Rules and Guidelines

**Do:**
- Always access fields through the accessor traits (`DataContractV0Getters`, `DataContractV1Getters`), not by pattern-matching on the enum variant.
- Handle V1-only fields being `None` or empty when the contract might be V0.
- Use `document_type_for_name()` to retrieve document types -- it returns a proper error if the name does not exist.

**Do not:**
- Use `as_v0()` / `as_v1()` in production code unless you genuinely need version-specific behavior. The trait accessors are the right abstraction.
- Assume `into_latest()` exists outside of tests -- it is `#[cfg(test)]` only.
- Forget that serialization versions persist forever. If you add a new field, old serialized contracts will not have it, and your deserialization must handle that gracefully.
- Mutate a contract's `id` after creation -- it is derived from the creation transaction and must remain stable.
