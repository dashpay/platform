use crate::version::consensus_versions::{ConsensusEvidenceParams, ConsensusVersions};
use crate::version::dpp_versions::dpp_asset_lock_versions::v1::DPP_ASSET_LOCK_VERSIONS_V1;
use crate::version::dpp_versions::dpp_contract_versions::v7::CONTRACT_VERSIONS_V7;
use crate::version::dpp_versions::dpp_costs_versions::v1::DPP_COSTS_VERSIONS_V1;
use crate::version::dpp_versions::dpp_document_versions::v5::DOCUMENT_VERSIONS_V5;
use crate::version::dpp_versions::dpp_factory_versions::v1::DPP_FACTORY_VERSIONS_V1;
use crate::version::dpp_versions::dpp_identity_versions::v1::IDENTITY_VERSIONS_V1;
use crate::version::dpp_versions::dpp_method_versions::v4::DPP_METHOD_VERSIONS_V4;
use crate::version::dpp_versions::dpp_state_transition_conversion_versions::v2::STATE_TRANSITION_CONVERSION_VERSIONS_V2;
use crate::version::dpp_versions::dpp_state_transition_method_versions::v3::STATE_TRANSITION_METHOD_VERSIONS_V3;
use crate::version::dpp_versions::dpp_state_transition_serialization_versions::v4::STATE_TRANSITION_SERIALIZATION_VERSIONS_V4;
use crate::version::dpp_versions::dpp_state_transition_versions::v5::STATE_TRANSITION_VERSIONS_V5;
use crate::version::dpp_versions::dpp_token_versions::v3::TOKEN_VERSIONS_V3;
use crate::version::dpp_versions::dpp_validation_versions::v6::DPP_VALIDATION_VERSIONS_V6;
use crate::version::dpp_versions::dpp_voting_versions::v3::VOTING_VERSION_V3;
use crate::version::dpp_versions::DPPVersion;
use crate::version::drive_abci_versions::drive_abci_checkpoint_parameters::v1::DRIVE_ABCI_CHECKPOINT_PARAMETERS_V1;
use crate::version::drive_abci_versions::drive_abci_method_versions::v11::DRIVE_ABCI_METHOD_VERSIONS_V11;
use crate::version::drive_abci_versions::drive_abci_query_versions::v3::DRIVE_ABCI_QUERY_VERSIONS_V3;
use crate::version::drive_abci_versions::drive_abci_state_sync_versions::v1::DRIVE_ABCI_STATE_SYNC_VERSIONS_V1;
use crate::version::drive_abci_versions::drive_abci_structure_versions::v2::DRIVE_ABCI_STRUCTURE_VERSIONS_V2;
use crate::version::drive_abci_versions::drive_abci_validation_versions::v11::DRIVE_ABCI_VALIDATION_VERSIONS_V11;
use crate::version::drive_abci_versions::drive_abci_withdrawal_constants::v3::DRIVE_ABCI_WITHDRAWAL_CONSTANTS_V3;
use crate::version::drive_abci_versions::DriveAbciVersion;
use crate::version::drive_versions::v10::DRIVE_VERSION_V10;
use crate::version::fee::v4::FEE_VERSION4;
use crate::version::protocol_version::PlatformVersion;
use crate::version::system_data_contract_versions::v4::SYSTEM_DATA_CONTRACT_VERSIONS_V4;
use crate::version::system_limits::v5::SYSTEM_LIMITS_V5;
use crate::version::ProtocolVersion;

pub const PROTOCOL_VERSION_15: ProtocolVersion = 15;

/// Introduced as the activation gate for the consensus changes of the 4.3
/// line. Functionally identical to v14 at introduction: the same component
/// version structs, no behavior change. Each change that needs this gate
/// lands in its own follow-up and bumps the component table it consumes here;
/// keeping v15 == v14 until then lets mixed-version validators agree.
///
/// v15 hosts these consensus changes:
///
/// 1. **Chain locks signed by quorums Platform does not hold yet**: a block
///    proposal's chain lock is checked against the chain lock quorums Platform
///    fetched at its last committed core height. When a quorum was mined after
///    that height, inside the same DKG interval, or when the signing height
///    lies between the two stored quorum sets after a jump of the core height,
///    the chain lock is signed by quorums Platform does not hold, and
///    `verify_chain_lock_locally` 0 rejected it although it was valid, failing
///    rounds until Core produced a chain lock Platform could verify or one
///    signed past the DKG interval. `verify_chain_lock_locally` 1
///    (`DRIVE_ABCI_METHOD_VERSIONS_V11`) rejects locally only when Platform
///    holds exactly the quorums active at the signing height, using Dash Core's
///    DKG mining schedule (`core_chain_lock.dkg_mining_schedules`), and leaves
///    the other chain locks to Core. `verify_chain_lock_through_core` 1 has
///    Core's `verifychainlock` check the signature of every chain lock left to
///    Core before `submitchainlock`, which skips that check for a height Core
///    already has a chain lock at or above, and reports a failure as Core's
///    verdict. So v15 accepts valid chain locks that v14 rejected, and rejects
///    forged ones that v14 left to `submitchainlock`'s early return. Protocol
///    v14 and earlier
///    keep `verify_chain_lock_locally` 0 and `verify_chain_lock_through_core` 0,
///    so the blocks committed under them replay with the same verdicts.
///
/// 2. **Proofs of possession of the keys an identity update adds**: the
///    identity's signature over an identity update does not cover the
///    signatures of the keys it adds. The identity update
///    `advanced_structure` 1 (`DRIVE_ABCI_VALIDATION_VERSIONS_V11`) refuses,
///    without a fee and without using the identity's nonce, an update whose
///    added key's proof of possession does not verify (a key whose public key
///    data does not decode fails it too), where 0 charged it; a revision
///    mismatch is still charged. Protocol v14 and
///    earlier keep `advanced_structure` 0, so the blocks committed under them
///    replay with the same results. check_tx verifies these proofs at every
///    protocol version, which decides mempool admission only.
///
/// 3. **DPNS v3 checks a name's create with keywords**:
///    `SYSTEM_DATA_CONTRACT_VERSIONS_V4` selects DPNS contract v3, loaded at
///    genesis (which still inserts the `dash` top-level domain). Its `domain`
///    generates `normalizedLabel` and `normalizedParentDomainName` with
///    `sys.stringTransformations.homographSafeASCII` (a value sent that differs
///    is `DocumentPropertyNotGeneratedError`, 10424). Its `creatorRefersTo` finds
///    the creator's own `preorder` of the name, through `findBy` `$ownerId` and
///    `nameHash` (the sha256d of the normalized label, `"."` and the normalized
///    parent), from an earlier block (`minimumAgeBlocks: 1`), and deletes it
///    (`consume`, beside the `where` entry `$ownerId`); not found is 40120, too
///    young 40142. Its `chooseFirst` refuses the create while another identity
///    holds an unexpired preorder of the name from an earlier block that holds,
///    at `ownerNameHash`, the sha256d of its own owner's id and the name
///    (`ReferencedDocumentPrecededError`, 40149), and the found preorder must
///    hold that hash with the creator's id (else 40120). So a preorder copied
///    from a pending one counts for nobody, and an identity that learns a name
///    from a pending reveal and preorders it itself comes after the revealer.
///    A create that opens or joins the contest for a contested name reads no
///    other preorders (note 48): the contest decides between the contenders,
///    and the create still needs its own valid preorder.
///    A preorder carries no salt: it holds both hashes, is unique per owner and
///    name (`ownerAndNameHash` over `$ownerId` and `nameHash`, replacing
///    `saltedHash`), is indexed by `nameHash` and creation height
///    (`nameHashAndHeight`) and lives an hour (`ttl` 3600, so it refunds nothing
///    when consumed). A name holds at most 1,000 preorders, the most a
///    `chooseFirst` reads (`max_choose_first_candidates`): the preorder's
///    `atMostAThousandPerName` rule counts them through a countable `nameHash`
///    index (note 4), so a reveal of a name outside a contest always reads every
///    preorder before its own and no copy can hide an older valid one; a preorder
///    past it is refused (10422), for a contested name too. The `domain` keeps `preorderSalt` declared, transient and
///    no longer required, so domains written under v1 and v2 decode. The rule
///    `recordsIdentityIsOwner` (`$transferredAt` equal to `$createdAt` implies
///    `records.identity` equal to `$ownerId`) holds a new name's identity record
///    to its owner (10422); a transfer or a purchase in a later block no longer
///    reads it, and one in the block that created the name is refused. The
///    `domain` keeps `canBeDeleted: true`; its property positions, transient
///    list and stored encoding are v2's. A name's owner gives it up two ways.
///    A delete frees the name for anybody; `delete_domain_data_trigger` 0,
///    which data trigger bindings 3 bind in place of the reject, reads the
///    stored name (billed) and refuses a contested one, which can only be
///    tombstoned. A create of the new `tombstone` type deletes the creator's
///    own `domain` of that name with it (a `refersTo` with `consume` on its
///    `normalizedLabel`) and nobody can replace, delete or transfer a
///    tombstone; the `domain` rule `nameIsNotTombstoned` counts the
///    tombstones of a name through the tombstone's countable index and
///    refuses a create of it, one opening a contest included (10422). The
///    type's description says a tombstoned name may later be brought back and
///    redistributed through a direct or indirect will of the DAO; nothing
///    does so at this version. `transition_to_version_15` re-stores
///    DPNS through `Drive::apply_contract_rebuilding_document_types`: every
///    preorder made before the upgrade is deleted, unrefunded, and the
///    `preorder` type is rebuilt as a contract update creates a type it adds,
///    the layout a chain born at this version has.
///    `DRIVE_ABCI_VALIDATION_VERSIONS_V11` selects `create_domain_data_trigger`
///    2, which keeps only the parent domain checks: a top-level domain only by
///    the contract owner, the parent present, no subdomains under a name, and
///    the parent's subdomain rule. The `domain` Replace reject is never
///    reached, as `documentsMutable: false` refuses a replace first (10404);
///    bindings 3 (note 24) replace the Delete reject with the delete trigger
///    above. `transition_to_version_15` lays the `tombstone` type out as a
///    contract update creates a type it adds.
///
/// 4. **`countOf` and `sumOf` match byte array keys**: `CONTRACT_VERSIONS_V7`
///    selects `parse_property_constraints` 1, whose grammar binds a filter key
///    to a byte array property of the document written (or deleted), `{
///    "nameHash": "nameHash" }`, and reads that property as a byte array, and
///    whose registration check admits a byte array key of the counted type bound
///    to a byte array property (never a constant, `$ownerId` or `$id`). The count
///    or sum tree holds the key as `serialize_value_for_key` writes it, so
///    consensus reads the total as it reads any other. `parse_property_constraints`
///    0 (protocol version 14) reads such a binding as an integer and refuses it.
///    The same generation lets a filter match a key by any element of a typed
///    array of the document, `{ "tag": { "in": "tags" } }`: the total is over the
///    documents whose key is one of the list's distinct elements, read as one
///    total per element and added up, 0 for a list left out. It counts as the
///    array's `maxItems` toward `max_property_constraint_aggregates`, and is
///    refused in a total of the rule's own type. Generation 0 refuses the object
///    as no value a filter takes.
///
/// 5. **Tradeable tokens, decoded and not yet admitted**: `TokenTradeMode::Tradeable` lets a
///    token's holders list it and make offers for it. This version decodes the mode and admits
///    no token that has it: a contract whose token is tradeable, and a `TokenConfigUpdate` that
///    makes a token tradeable, are refused unpaid as not active (`StateTransitionNotActiveError`,
///    10603) below `TOKEN_MARKETPLACE_INITIAL_PROTOCOL_VERSION` (18), the refusal
///    software older than this version gives by failing to decode the mode. The transitions
///    that place and fill orders come with protocol version 18, and the stored form of the mode
///    is not final before them, so no contract stores it under this version. The rules a
///    tradeable token is held to are in place for the version that admits one: it must be
///    transferable (`NonTransferableTokenTradeableError`, 10281), which contract create and
///    update refuse unpaid, and the batch `advanced_structure` 2
///    (`DRIVE_ABCI_VALIDATION_VERSIONS_V11`) checks the trade mode an update proposes against the
///    contract the action carries, charged, so check_tx refuses the update too. Protocol v14 and
///    earlier keep the batch `advanced_structure` 1.
///
/// 6. **Documents checked natively**: `CONTRACT_VERSIONS_V7` selects
///    `validate_document` 2, which checks a document against its type's typed
///    validation schema (`document_type::schema::validation_schema`, built by
///    `validation_schema` 0) instead of its schema as JSON Schema, reaching the same verdicts and error codes but for
///    two rules of its own, and reporting an `enum` violation in a bounded form. First, in a `uniqueItems` list, `0.0` and `-0.0` are
///    one value however long the list. Second, a `format: regex` value is
///    checked for its syntax alone: whether it parses as a regular expression,
///    not whether it compiles, since no consensus path uses the value as a
///    pattern. This accepts a value that parses but that the engine does not
///    compile, and one that names a Unicode property the engine holds no
///    character class for; a value that is not valid regular-expression syntax
///    is still refused. A schema's `pattern` is checked for its syntax when
///    the validation schema is built, and compiled the first time a value
///    reaches it. A type registered through protocol v14 can hold a pattern
///    that parses but does not compile only where a `$ref` alone reaches it,
///    in a value no registration check read as a schema: a string reaching it
///    is refused with a `format` violation naming it as a `regex`, as protocol
///    v14 refuses it, and a `contains` element reaching it matches nothing.
///    Protocol v14 refused every value reaching the schema holding such a
///    pattern; a value that is not a string, which no pattern applies to, is
///    now checked against the rest of that schema alone.
///    An `enum` violation lists the leading allowed values that fit
///    `max_enum_violation_listed_values` and `max_enum_violation_listed_bytes`
///    (`SYSTEM_LIMITS_V5`), none an array or an object, and counts the others,
///    where protocol v14 lists every allowed value; its keyword, paths and code
///    are unchanged, and an `enum` of a few short values reads as before.
///    Once the schema check passes, a byte array or identifier written as a
///    list holding a member that is not a byte (`Value::U8`), such as a 64-bit
///    integer, is refused with a `JsonSchemaError` (`byteArray`) naming the
///    member: the JSON form the schema check reads does not tell an integer's
///    type, and the document serializer reads only bytes. Protocol v14 passes
///    such a document to the serializer, which fails with an internal error.
///    A batch failing it, or a moderator's field change, is refused unpaid
///    (batch `advanced_structure` 2, contract user moderation
///    `transform_into_action` 1), so blocks are as before: a proposer drops the
///    transition and validators reject a block holding it; what changes is the
///    error check_tx returns.
///    A document type whose schema the validation
///    schema does not represent has its documents refused
///    (`InvalidContractStructure`): no document is held to a schema as JSON
///    Schema. Protocol v14 and earlier keep `validate_document` 1.
///
/// 7. **Schemas checked natively at registration**: `CONTRACT_VERSIONS_V7`
///    selects `check_document_type_schema` 1: full validation checks a
///    document type's schema with the rules of document meta-schema v3 in
///    written out in code instead of the meta-schema as JSON Schema, refusing
///    with the same `JsonSchemaError`. It holds an index property name to 255
///    bytes, where the meta-schema admitted 256 characters, treats `0.0` and
///    `-0.0` as one value in a list that must be unique, such as an `enum`'s
///    members, however long the list, as the document check of note 6 does,
///    refuses a document type schema, or the contract's `$defs`, naming a key
///    twice in any object it holds, at its root or below it, as sent, whose
///    first entry the parser may read where every check reads the last
///    (`InvalidContractStructure`), and refuses an update of a contract stored
///    with one, which no JSON could have written (`DocumentTypeUpdateError`,
///    or `DataContractUpdateActionNotAllowedError` when its `$defs` hold it,
///    `validate_update` 2 of `CONTRACT_VERSIONS_V7`),
///    refuses a contested index whose contest its index values do not decide
///    (`InvalidContractStructure`, note 19) or that is keyed by a property path or a
///    system property (`InvalidContractStructure`, note 21),
///    and refuses a document type the typed validation schema does not represent
///    (`InvalidContractStructure`), so every type registered from this version
///    has its documents checked natively (note 6), and compiles every
///    `pattern` of the type, one only a `$ref` reaches included, refusing one
///    that does not compile under the `regex` crate's default size limit
///    (`InvalidContractStructure`). It also selects
///    `validate_max_depth` 2, the depth and cycle check run at registration and
///    update, which reads a `$ref` pointer by RFC 6901, as the validators do,
///    where generation 1 read it as a `.`-separated path: so a `$ref` the two
///    readings resolve differently, through a key holding a `.`, a `~0`/`~1`
///    escape or a percent escape, is refused here
///    (`DataContractMaxDepthExceedError` or `InvalidJsonSchemaRefError`), the
///    check now seeing the schema the validators walk; a `$ref` pointer holding
///    none of those resolves and is measured as before. It also holds an array
///    to the maximum depth as it does a map, where generation 1 checked only
///    maps, so a schema whose array nesting alone exceeds the maximum depth,
///    such as a deeply nested `const` or `enum` value, is now refused at
///    registration and update (`DataContractMaxDepthExceedError`). The parser
///    is generation 4 at protocol v15 (note 41) and 3 at v14; loading a stored
///    contract runs no schema check.
///    Protocol v14 and earlier keep `check_document_type_schema` 0 and
///    `validate_max_depth` 1.
///
/// 8. **Contracts stored compiled**: `CONTRACT_VERSIONS_V7` selects
///    `contract_storage_serialization_version` 2: Drive stores a contract it creates or
///    updates in format version 2, its schemas with each document type compiled
///    (`DocumentTypeInSerializationFormat` 0), and reads such a contract back without parsing
///    its schemas, so it keeps the meaning it was compiled with. State transitions, unproved
///    query responses and JSON keep format version 1 (`contract_serialization_version`), and
///    a transition carrying format version 2 is refused while decoding at every version. The
///    65,000-byte cap still applies to the contract's format version 1 bytes; the compiled
///    bytes, about 1.8 times as many, are paid by the byte, and a contract read pays its
///    larger size. `DRIVE_VERSION_V10` selects `apply_contract_with_serialization` 1, which
///    writes nothing when a contract's format version 1 bytes match the stored one's.
///    Contracts stored before this version stay in their format until their next write, a
///    contract update or a token configuration update, which re-stores them compiled: its
///    sender pays the growth, for a token configuration update the group member whose action
///    closes it, not the owner. A chain started at this version stores every system contract
///    compiled at genesis, while a chain upgraded to it keeps them in the format they were
///    stored in, so a transition reading one pays more on the first. A proof of a contract
///    stored compiled carries the compiled bytes, about 1.8 times as large, and clients need a
///    decoder that reads format version 2 to verify it. A contract compiled takes at most
///    `max_compiled_contract_size` (1 MiB): registration and update refuse a contract over
///    it, and a token configuration update one it would take over it
///    (`DataContractCompiledMaxSizeExceededError`, 10282). check_tx and recheck, which run
///    no state validation, hold a contract update to it through
///    `DRIVE_ABCI_VALIDATION_VERSIONS_V11`'s `transform_into_action` 1, with the contract's
///    time fields at their widest: a bound on what a block measures.
///    Measuring the compiled bytes builds each type's validation schema, which
///    checks every `pattern`'s syntax and compiles none (note 6).
///    Protocol v14 and earlier keep format version 1 (0 before v9) and
///    `apply_contract_with_serialization` 0.
///
/// 9. **Token configuration updates on read-only contracts**: a token's configuration is part
///    of its contract, so a performed `TokenConfigUpdate` stores the contract again, which Drive
///    refuses for a read-only contract. No validation step looked at the flag, so such an update
///    passed validation and check_tx and failed only when its block was executed, which leaves
///    it out of the block. The batch `advanced_structure` 2
///    (`DRIVE_ABCI_VALIDATION_VERSIONS_V11`) refuses an update of a token on a read-only
///    contract, performed or a group member's vote, with `DataContractIsReadonlyError` (40001),
///    charged, so check_tx refuses it too. Protocol v14 and earlier keep the batch
///    `advanced_structure` 1.
///
/// 10. **Yes/no vote polls**: a second kind of masternode vote poll, which asks
///     "should this happen?" and passes on a supermajority of yes over yes plus
///     no with a minimum of voting power cast. A poll is identified by its purpose
///     (a decision proposal's document id): its id is derived from the purpose
///     alone, a vote names the poll by that id, and the rule is kept in the poll's
///     stored info. A minimum given as a share of the network's voting power
///     leaves PoSe-banned masternodes out of the total. A masternode vote naming a
///     yes/no poll is active from this version (`StateTransition::active_version_range`);
///     the polls live under the votes tree's decisions branch, which genesis
///     (`create_initial_state_structure` 4 behind
///     `>= YES_NO_VOTE_POLL_INITIAL_PROTOCOL_VERSION`, 15) and
///     `transition_to_version_15` create. Masternode vote `transform_into_action`
///     1 (`DRIVE_ABCI_VALIDATION_VERSIONS_V11`) looks up the previous answer, and
///     `DRIVE_VERSION_V10` registers and sweeps the votes. Opening a yes/no poll
///     (`Drive::open_yes_no_vote_poll`; every `yes_no` drive method is `Some(0)`) is active
///     from this version, for an end date from `min_yes_no_vote_poll_duration_ms` (one week)
///     to `max_yes_no_vote_poll_duration_ms` (four weeks) after the opening block
///     (`YesNoVotePoll::end_date_window`), and its end date entry goes through
///     `add_vote_poll_end_date_query_operations` 1, which adds only the entry when
///     the batch already queues the end date's tree with other storage flags.
///     Every other yes/no method is active from this version too and `None`
///     (not active) in every earlier table: the poll's id and rules (`VOTING_VERSION_V3`),
///     the end-of-block tally, record and clean-up (`DRIVE_ABCI_METHOD_VERSIONS_V11`
///     voting), removing finished polls from the end date index
///     (`remove_vote_poll_end_date_query_operations`) and the proof verifiers
///     (`DRIVE_VERIFY_METHOD_VERSIONS_V4`).
///     A poll's pass threshold is at least `min_yes_no_vote_poll_supermajority_percent` (50,
///     a simple majority) of yes plus no. Decision proposals (note 12) open the polls.
///
/// 11. **A consume deletes what its lookup read**: document reference validation 1
///     (`DRIVE_ABCI_VALIDATION_VERSIONS_V11`) keeps the commitment that the `refersTo` lookup of
///     a reference declaring `consume` finds in the `ConsumedDocument`; every lookup reads as
///     document reference validation 0's does, except the `chooseFirst` scan a contested create
///     skips (note 48). The create
///     conversion 1 (`DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V5`, which `DRIVE_VERSION_V10`
///     selects) deletes the document from it
///     (`Drive::force_delete_read_document_for_contract_operations`, the force delete's
///     operations less its read), where conversion 0 deletes it by id and bills a second read.
///     A consume costs one document read fewer. What that read cost depends on where the
///     commitment sits in its tree, so the drop differs from create to create (10,660 credits
///     for the DPNS v3 name create the tests pin). Storage fees and refunds are unchanged.
///     Protocol v14 and earlier keep document reference validation 0 and the create
///     conversion 0.
///
/// 12. **Decision proposals**: the decision proposals system contract
///     (`SystemDataContract::DecisionProposals`, `SYSTEM_DATA_CONTRACT_VERSIONS_V4`'s
///     `decision_proposals` 1) is registered at genesis from this version (`create_genesis_state`
///     1, `>= 15`) and inserted by `transition_to_version_15`. Creating its `proposal` opens a
///     yes/no poll (note 10) whose purpose is the proposal and whose rule the proposal states:
///     the create states the decision proposal fund (`FEE_VERSION4`'s
///     `decision_proposal_fund_required_amount`, 0.5 Dash) as its prefunded voting balance,
///     under the name `proposal`. Document create structure validation 2
///     (`DRIVE_ABCI_VALIDATION_VERSIONS_V11`) refuses any other fund, a rule outside the limits
///     (`DecisionProposalVotePoll::from_proposal`, `VOTING_VERSION_V3`'s
///     `decision_proposal_vote_poll`) and an end date outside one to four weeks after the block,
///     so check_tx refuses what a block would; the create conversion 1 reads the poll from the
///     proposal,
///     moves the fund from the proposer to the poll's prefunded balance and opens the poll
///     (`DriveOperation::VotePollOperation`, which estimates the opening's costs too, as
///     check_tx's fee estimate converts a create no state validation has seen). Signaling
///     only: nothing acts on a result. A proposal's rule never changes (`immutable`); its
///     owner may edit its title, description and url for `min(1 day, run / 5)` after creating
///     it (conditional `immutable` entries), and every version is kept (`documentsKeepHistory`).
///     Protocol v14 and earlier have no such contract.
///
/// 13. **Private document types**: `CONTRACT_VERSIONS_V7` selects `parse_private_document` 0:
///     a document type may declare `private` (`{ "entrySize": n }`), which the native schema
///     check of note 7 admits where that version is set, and meta-schema v3 refuses. Its
///     documents are fixed-size encrypted entries, which the chain never reads. Every parse
///     holds such a type to the keywords a private type may declare (no index, history,
///     transfer, trade, cost, rule or reference; documents neither mutable nor deletable; no
///     system field; no elected moderation), and registration holds `entrySize` to
///     `max_private_document_entry_size`, 4096 bytes in `SYSTEM_LIMITS_V5`; check tx and recheck,
///     which parse a contract without validating it, hold a contract create or update to the
///     same cap after the parse, with the same error (data contract create and update
///     `transform_into_action` 0, edited in place: no type is private before). The compiled
///     stored form of note 8 records the declaration. A contract update cannot add, remove or
///     change it (`DocumentTypeUpdateError`), and, as for every type (note 49), may only add
///     properties after the existing ones, at the end of the type and of each object, since its
///     immutable entries are read with the type as it is now (`DocumentTypeUpdateError` too). No reference may name a private type: a
///     `findBy`, an `inList` list, a `countOf` or a `sumOf` naming one of the same contract is
///     refused by the contract parse (`InvalidContractStructure`), and every other reference,
///     to a type of the same contract or another, by contract registration
///     (`ReferencedDocumentTypePrivateError`, 40150). A Batch refuses every document
///     transition on a private type (`DocumentTypePrivateError`, 10425) as soon as it
///     resolves the type, before the contract moderation gate. Protocol v14 and earlier keep
///     `parse_private_document` `None`: their parse ignores the keyword, registration refuses
///     it from protocol version 12 on (meta-schemas v1 to v3 close the doctype level), and no
///     stored contract carries it (the protocol version 12 migration stripped unknown
///     doctype-level keys from the contracts admitted under meta-schema v0).
///     Drive keeps a private type's entries in a GroveDB private document store at the
///     type's key `[0]`, created with the contract or the update adding the type, in place
///     of the primary-key tree (`insert_empty_private_document_store_operation` 0,
///     `DRIVE_DOCUMENT_METHOD_VERSIONS_V5`, `None` before); each stored entry is the client's behind a 16-byte header.
///     The store's chunk power is the largest keeping a compacted chunk near
///     `private_document_store_target_chunk_bytes` (1 MiB), bounded by
///     `private_document_store_min_chunk_power` and `private_document_store_max_chunk_power`
///     (4 and 11), all in `SYSTEM_LIMITS_V5`; it is committed into the store. Document
///     queries refuse a private type; `getPrivateDocumentEntries` reads and proves a page of
///     its store, from a position to the end of the chunk holding it, with the chunk power the
///     store committed (`fetch_private_document_entries` and `prove_private_document_entries`
///     `Some(0)` in `DRIVE_DOCUMENT_METHOD_VERSIONS_V5`, `verify_private_document_entries`
///     `Some(0)` in `DRIVE_VERIFY_METHOD_VERSIONS_V4`, `None` before).
///
/// 14. **A batch's fee estimate no longer depends on the order of its operations**:
///     `apply_drive_operations` 2 (`DRIVE_VERSION_V10`) resolves an estimated batch's layer
///     descriptions once the whole batch is lowered (`EstimatedLayers::resolve`). Each layer a
///     batch's writes describe more than one way, the nested estimators of one operation
///     included, is described by the costliest of them (`costliest_layer`): the deepest depth any
///     of them has, and at that depth the nodes GroveDB's `average_case_merk_propagate` prices
///     dearest, each description priced at that depth (so the kept description may pair one
///     write's nodes with another's depth), among the descriptions of subtrees when a write
///     describes the layer as holding subtrees, then a fixed tie-break. The root is also kept at
///     the level of the deepest root key the batch writes under, as the root's shape records it,
///     as some estimators name a shallower one (the credit shielded pool's level 3 for
///     `ShieldedBalances` and the contract groups' level 3 for `ContractGroups`, both at level 4;
///     the identity nonce's and revision's level 0 for `Identities` at level 1).
///
///     Generation 1 priced every layer with the description written last, so the order mattered:
///     an identity contract nonce update (the root at level 1) built after a prefunded
///     specialized balance write (the root at level 3) lowered the estimate of both, and a token
///     mint, whose balance estimator describes the root at level 2 after its supply estimator
///     described it at level 3, was priced below its supply's description. Two estimators write
///     a layer only when nothing described it yet (the contract fee pot's root, at level 3, and
///     the contract other tree's contract root): generation 1 kept the earlier description, so
///     an action fee's pot write, which comes after the transition's own operations, was priced
///     at the level 1 its identity balance write gave the root. The estimate rises for a batch
///     whose priced description was not the costliest: an ordinary document transition (the
///     root at the nonce's level 1, not the document's 0), a document transition paying an
///     action fee (the root at the pot's level 3, not 1), a token mint, and a transition writing
///     to the credit shielded pool (the root at level 4, not 3; token pools sit under `Tokens`).
///
///     Four estimators describe their layers as they are from this version:
///     `remove_reference_for_index_level_for_contract_operations` 2 describes an index's entries
///     for a value (its `[0]` layer) as references, as the insert does, where 1 described them as
///     subtrees, so a create consuming a document of its own type under the same index value
///     was priced with the cheaper description; under a summable index it describes them, and
///     the reference it deletes, as references with sum items, as
///     `add_reference_for_index_level_for_contract_operations` 1 describes the entries an insert
///     adds to, where 0 described plain references. GroveDB prices a reference with a sum item
///     10 bytes dearer per node, so a document create or delete under summable indexes is
///     estimated 138,600 credits higher per summable index whose entries it writes (the entries
///     layer's 33 estimated nodes, at 420 credits a byte), and a delete 200 more for reading the
///     deleted reference: the tip jar fixture's tip, under three summable indexes, from
///     28,499,880 to 28,915,680 to create and from 27,754,220 to 28,170,620 to delete.
///     `stateless_delete_of_non_tree_for_costs` 1 gives each height of a delete's climb the
///     layer GroveDB deletes in there, where 0 gave the one above it. And
///     `for_total_system_credits_update` 1 describes `Misc` with its expirations and token
///     supplies trees beside the credits item, where 0 described the credits item alone, which
///     generation 1 could not price after a token mint in the same batch. GroveDB prices
///     `Misc`'s subtree nodes cheaper than the credits item's, so this one estimate falls:
///     every batch that adds to or removes from the total system credits (an asset lock
///     funding, a withdrawal, a move between an identity and the shielded pool) is estimated
///     7,980 credits lower (19 replaced bytes at 420 credits a byte), still above what it
///     costs. A lone addition of 5 credits is estimated at 332,800 at protocol v14 and 324,820
///     here, and costs 265,200 at both.
///
///     The estimate is consensus: `validate_fees_of_event` checks a payer's balance against it,
///     decides whether a gas sponsor or the signer pays (a strict sponsorship is refused), checks
///     a budgeted signing key's remaining budget against its user fee increase (refusing the
///     transition, unpaid, with `IdentityPublicKeyBudgetExceededError`), and checks a shield's
///     pool fee and a shielded spend's denomination against it; check_tx reports it as
///     `gas_wanted`. A raised estimate can so refuse what protocol v14 admitted, and the lower
///     system credits estimate admit what it refused near a balance or budget threshold. The fee a
///     transition pays is unchanged, as applying a batch is generation 1's. Protocol v14 keeps
///     `apply_drive_operations` 1 and the estimators' earlier versions, and protocol v13 and
///     earlier keep `apply_drive_operations` 0; neither resolves an estimate.
///
/// 15. **A token's decimals, generated**: `CONTRACT_VERSIONS_V7` selects
///     `apply_generated_from` 1, which admits the `generatedFrom` function
///     `sys.tokens.decimals` on an integer property admitting 0 to 255: the
///     decimals of the token an identifier property names, read from the
///     token's contract. It is the first function that reads state, so its
///     value is generated when a document is created and kept after, unless a
///     replace names another token: the document create and replace
///     transformers write a left-out value, or check a sent one, from state or
///     from the stored document (`generate_state_read_properties`), billing the
///     reads, and refuse a token that does not exist
///     (`ReferencedEntityNotFoundError`) or a sent value other than the one
///     generated or kept (`DocumentPropertyNotGeneratedError`). Registration
///     refuses it on an indexOnly type and in a contested index; clients leave
///     the property out, and a proof verifier takes it from the proved
///     document. Those call sites were extended in place and are inert before
///     this version, where no type declares such a function. Protocol v14 and
///     earlier keep `apply_generated_from` 0.
///
/// 16. **Zero consensus evidence budget**: consensus parameter update 2 installs
///     the complete evidence policy at activation, including a zero byte budget.
///     Protocol v14 and earlier retain their existing evidence limits.
///
/// 17. **No token marketplace yet**: the token marketplace starts with protocol version 18
///     (`TOKEN_MARKETPLACE_INITIAL_PROTOCOL_VERSION`), and nothing of it is part of this version.
///     Its escrow trees are not created (`create_initial_state_structure` stays at 4 and
///     `transition_to_version_15` inserts none), the token conservation check does not read an
///     escrow (`calculate_total_tokens_balance` stays at 1), the escrow methods (`order_escrow`)
///     are `None`, the token market contract does not exist (`token_market: 0`, registered
///     neither at genesis nor by the upgrade, and absent from the system contract cache), and
///     no tradeable token is admitted (note 5). Protocol version 16 selects none of it either
///     (v16 note 1). The data trigger `bindings` 3
///     (`DRIVE_ABCI_VALIDATION_VERSIONS_V11`), which this version selects for DashPay (note
///     24), also list the rejects of a replace or a delete of a token market order: they match
///     the token market contract's id only, so nothing reaches them before that contract exists.
///
/// 18. **Core fork activations recorded in state**: `update_core_info` 1
///     (`DRIVE_ABCI_METHOD_VERSIONS_V11`) asks Core, in a block that moves the chain locked
///     Core height, whether Dash Core's V24 is active at that height: the coinbase of that
///     Core block has payload version 4 or higher, which Core requires exactly while V24 is
///     active. The first block that sees it active stores the height in `Misc`
///     (`CORE_FORK_V24_ACTIVATION_KEY`, a big endian `u32` written once, through
///     `DRIVE_VERSION_V10`'s `platform_system` methods), where the app hash covers it, and
///     `update_core_info` does not ask Core about V24 again. The masternode list's operator
///     key normalization reads the record too (`update_masternode_list` 2, note 32), where
///     `update_state_masternode_list` v0 and v1 ask Core at the block's chain locked height
///     when Core re-reports an operator key unchanged or re-encoded. A chain born at this
///     version asks at init chain, at the genesis core height. A block that keeps the chain
///     locked height asks nothing, so a chain upgraded to this version records V24 at its
///     first block that moves the height to one where V24 is active. The recorded height is
///     the chain locked height at which Platform first observed V24 active, not Core's
///     activation height, and it can trail that height without bound: on a chain where V24
///     was active long before the upgrade, it is the chain locked height of that first block.
///     A Core error or a coinbase without a payload fails the block, as other Core errors in
///     `update_core_info` do. Protocol v14 and earlier keep `update_core_info` 0, which
///     neither asks nor records.
///
/// 19. **A contest is decided by its index values**: a document joins its type's contest
///     when every `fieldMatches` entry matches it, and two documents with the same index
///     values share one unique index entry. A `fieldMatches` field outside the index, or a
///     match telling `""` from `"\0"` (which share an index key) on a string that may be
///     empty, lets a document outside the contest take the index values of one in it, and
///     the award at the end of the contest then finds the entry taken. Registration under
///     `check_document_type_schema` 1 (note 7) refuses such a contest
///     (`Index::contest_is_decided_by_index_values`, `InvalidContractStructure`),
///     and document create state validation 3 (`DRIVE_ABCI_VALIDATION_VERSIONS_V11`)
///     refuses a create outside the contest of a type registered earlier with one while a
///     contest for the same index keys is live (`DuplicateUniqueIndexError`), reading the
///     poll at its path, which encodes the values as index keys, so a create of `"\0"` finds
///     the contest of `""`. Only such a type pays that lookup, and not for a document
///     with an empty index key (a missing value, or an empty byte array), whose unique index
///     entry Drive keeps per document (`unique_index_entry_is_shared`), nor for an index
///     holding a system property (`$ownerId`), whose poll no create can address. A contract
///     registered earlier with such a contest keeps it, but an update, which carries the
///     whole contract, is refused like a registration. Protocol v14 and earlier keep
///     `check_document_type_schema` 0 and document create state validation 2.
///
/// 20. **Asset unlocks with a stable txid once Core's V24 is active**:
///     `build_untied_withdrawal_transactions_from_documents` 1
///     (`DRIVE_ABCI_METHOD_VERSIONS_V11`) gives a withdrawal it pools asset unlock payload
///     version 2 once Platform has recorded Dash Core's V24 as active (note 18), read in the
///     block's transaction, and the withdrawal's whole amount is not below Core's dust
///     threshold for its output script (`core_dust_relay_fee_per_kb`); otherwise version 1.
///     The txid of a version 2 asset unlock leaves out the requested height, quorum hash and
///     signature, so a withdrawal re-signed after it expires keeps its txid and Core can
///     InstantSend-lock it before it is mined. The version is kept in the untied transaction
///     bytes the queue stores, so withdrawals pooled before the switch stay version 1 when
///     they are re-signed, and a dust withdrawal, the only kind the expiry step marks FAILED,
///     is never version 2. Pooling does not ask Core: a withdrawal pooled in the block that
///     records V24 is already version 2, and until a block records it, the first that moves
///     the chain locked height to one where V24 is active, withdrawals stay version 1, which
///     Core always accepts. Protocol v14 and earlier keep
///     `build_untied_withdrawal_transactions_from_documents` 0, which emits version 1.
///
/// 21. **A contest is keyed by top-level properties**: a contested create keys its vote poll
///     by looking each index property up by name among the document's top-level properties
///     (`Index::extract_values`), where a property path (`records.identity`) or a system
///     property (`$ownerId`) is never found, so the poll holds a null value and Drive fails
///     every contested create of the type without storing it: the contest can never start.
///     Registration under `check_document_type_schema` 1 (note 7) refuses a contested index
///     holding one (`Index::contest_is_keyed_by_top_level_properties`,
///     `InvalidContractStructure`). A contract registered earlier with one keeps it, but an
///     update is refused like a registration. Protocol v14 and earlier keep
///     `check_document_type_schema` 0.
///
/// 22. **A masternode that returns to a voting address keeps its vote**: each voting address
///     a masternode uses has its own voter identity, and a vote must be signed by the key of
///     the identity for the masternode's current address. When the address changes,
///     `update_voter_identity` disables the key of the identity it leaves and, when the
///     identity for the new address already exists because the masternode used that address
///     before, re-enables a key. Version 0 re-enabled it on the identity it had just disabled,
///     so the returning key stayed disabled, every vote of the masternode was refused
///     (`PublicKeyIsDisabledError`), and the key of the address it left stayed enabled,
///     though it cannot vote for the masternode. Version 1 (`DRIVE_ABCI_METHOD_VERSIONS_V11`)
///     re-enables the key of the returning identity. It applies to voting address changes from
///     this protocol version on and repairs nothing at activation: a masternode whose returning
///     key version 0 left disabled cannot vote until its voting address changes again, and
///     that change leaves the key of the identity it moves to enabled, as for any other
///     masternode. Protocol v14 and earlier keep `update_voter_identity` 0.
///
/// 23. **An identity create's identity id is checked in basic structure**: the identity create
///     `basic_structure` 1 (`DRIVE_ABCI_VALIDATION_VERSIONS_V11`) refuses, without a fee, an
///     identity id other than the one the asset lock's outpoint derives, before the asset lock
///     proof is verified; `advanced_structure` 2 drops that check, which advanced structure 1
///     made after the asset lock proof, and still charges its double SHA-256, so fees do not
///     change. Only the error a block reports for a transition with a wrong identity id and an
///     asset lock that is spent or whose proof does not verify changes; an asset lock proof
///     whose structure is invalid is still refused first, for its structure. Such a transition
///     is refused unpaid either way. Protocol v14 and earlier keep `basic_structure` 0 and
///     `advanced_structure` 0 or 1.
///
/// 24. **DashPay v3 states what its data triggers checked and its ciphertexts' shape, and adds
///     private contact requests**:
///     `SYSTEM_DATA_CONTRACT_VERSIONS_V4` selects DashPay contract v3, loaded at
///     genesis and re-stored by `transition_to_version_15` (`apply_contract`, as the
///     upgrade to v2 did). A `contactRequest`'s `toUserId` refers to an identity
///     (`refersTo`, a missing one is `ReferencedEntityNotFoundError`, 40120) other than
///     the writer (`distinctFrom` `$ownerId`, `DocumentPropertyNotDistinctError`,
///     10419); `encryptedPublicKey` and `encryptedAccountLabel` declare
///     `ecdh-secp256k1-aes256-cbc` between the `senderKeyIndex` and `recipientKeyIndex`
///     keys (`encryptedFor`), so each must be an IV plus whole AES blocks
///     (`InvalidEncryptedPropertyShapeError`, 10420), a check new at this version
///     (protocol v14 accepts any account label of 48 to 80 bytes), and both key indexes
///     gain the u32 `maximum` that requires. A `profile`'s rules `corePaymentAddressType` and
///     `platformPaymentAddressType` hold the first byte of each DIP-33 payment
///     address to 0x00 or 0x01 (`byteAt`, `DocumentPropertyConstraintViolatedError`,
///     10422), and the two address descriptions name the rules instead of the data
///     trigger. Every property is stored as v2 stores it (DashPay keeps sized integer
///     types off, so the key indexes stay i64), so documents written under v1 and v2
///     read back unchanged. The data trigger `bindings` 3 (`DRIVE_ABCI_VALIDATION_VERSIONS_V11`,
///     which also list the token market order rejects, note 17) drop the DashPay contact request create and
///     profile create and replace triggers, which made the identity, writer and type byte
///     checks and refused with `DataTriggerConditionError` (40500). Protocol v14 keeps
///     DashPay v2 and bindings 2, and earlier versions the contract and bindings they had.
///     DashPay v3 also gives a `contactRequest` one property, the optional
///     `encryptedShieldedAddress`, last in position: the sender's shielded payment address
///     for this contact (43 bytes) under the same `encryptedFor` as `encryptedPublicKey`.
///     Consensus accepts 64 or 80 bytes, an IV plus three or four AES blocks, and refuses
///     every other length from 64 to 80 (`InvalidEncryptedPropertyShapeError`, 10420).
///     A 43-byte address encrypts to 64 bytes, which wallets write; they keep 80 for a
///     later encoding, a convention consensus does not check. A contact request stored
///     under v1 or v2 ends before the property and reads back without it.
///     DashPay v3 also declares `privateContactRequest`, a private type (note 13) of 589-byte
///     entries whose properties describe a contact request only its recipient can read:
///     `accountReference`, the DIP-15 compact `extendedPublicKey` (69 bytes), and the optional
///     `accountLabel` (at most 63 bytes), `autoAcceptProof` (38 to 102) and `shieldedAddress`
///     (43). At their largest they encode to 290 bytes, which with the private document
///     envelope's 299 fill an entry. Genesis creates its store as a contract insert does, and
///     `transition_to_version_15` as a contract update adding a private type does (note 13);
///     only note 25's transition appends to it.
///
/// 25. **Private document entries**: a new state transition,
///     `PrivateDocumentCreateFromShieldedPool` (type 29), appends entries to the store of a
///     private document type (note 13), paying a fixed fee from the credit shielded pool: an
///     Orchard spend bundle whose value balance is exactly the fee, with no identity and no
///     platform signature. Its sighash binds the contract, the type name and every entry
///     (`private_document_create_from_shielded_pool_extra_sighash_data`, led by the type byte
///     29). Basic structure 0 refuses, unpaid, a transition carrying no entry or more than
///     `max_private_document_entries_per_transition` (16 in `SYSTEM_LIMITS_V5`,
///     `InvalidPrivateDocumentEntryCountError`, 10426), an entry that is empty, over
///     `max_private_document_entry_size` or not the first entry's size
///     (`InvalidPrivateDocumentEntrySizeError`, 10427), and two entries that are the same bytes
///     (`DuplicatePrivateDocumentEntryError`, 10428). The value balance must equal
///     `compute_private_document_create_from_shielded_pool_fee`: the bundle's shielded fee
///     plus, per entry, its bytes and 32 overhead bytes at the storage rate and a flat
///     10,000,000 credits (`FEE_PRIVATE_DOCUMENT_VERSION1` in `FEE_VERSION4`). After the pool
///     checks a shielded transfer makes, the transform refuses, unpaid, a contract that does not
///     exist, a type it does not have (`InvalidDocumentTypeError`), a type that is not private
///     (`DocumentTypeNotPrivateError`, 40151) and entries of another size than the type's
///     `entrySize` (`PrivateDocumentEntrySizeMismatchError`, 40152). Execution records the
///     nullifiers and the change notes, lowers the pool by the fee and appends each entry
///     behind Drive's 16-byte header (`append_private_document_entries_operations` `Some(0)` in
///     `DRIVE_DOCUMENT_METHOD_VERSIONS_V5`, `None` before). The proof of execution proves the
///     spent nullifiers. The transition is not active before this version
///     (`PRIVATE_DOCUMENT_CREATE_FROM_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION`), as software that
///     predates it cannot decode one: `validate_shielded_proof` 1 (and 2, note 47) and
///     `validate_minimum_shielded_fee` 0, which protocol v14 selects too, gain an arm for it
///     that is unreachable there.
///
/// 26. **GroveDB V5**: `DRIVE_VERSION_V10` selects `GROVE_V5` (protocol v14 keeps `GROVE_V4`,
///     which GroveDB 6.1.1 shipped). Its private-document gates differ from V4, and protocol v15 needs
///     each: a private document store's entries are read and proved by position range, which
///     `getPrivateDocumentEntries` (note 13) is built on (`private_document_store.get_range`
///     and `range_proof` 1); creating a store is estimated as it is applied, its existence check
///     and the hashes deriving its empty root included (`merk_insert_element` 1 in the average
///     and worst case estimators), so a contract create or update adding a private type is
///     estimated no lower than it costs; and a batch may carry the same keyless append more
///     than once (`apply_batch.keyless_append_repeats` 1), which the batch consistency check
///     Drive runs for estimates and partial batches used to refuse. `GROVE_V5` selects `merge` 2,
///     `per_instance_query_offsets` 1, `element.path_query_push` 2, and
///     `proof.count_offset_reference_empty_tree_rows` 1: branch-local count pages, raw
///     parent-tree echoes and faithful merged queries share one ordinary proof.
///     Private document types and their store exist only from this version, so the
///     first two reach no earlier state; a batch repeating a keyless append arises nowhere in
///     Platform (notes are unique, and note 25 refuses identical entries).
///
/// 27. **Refunds at the storing epoch's rate**: `calculate_fee` 1 (`DRIVE_VERSION_V10`) prices
///     the bytes a storage refund returns at the storage rate of the fee schedule of the
///     protocol version that ran the epoch that stored them, read from that epoch's tree,
///     where the epoch's first block records its protocol version. Bytes stored in the block's
///     own epoch are priced at the block's rate. Generation 0 priced every refund at the
///     block's rate. Every schedule so far has the same storage rate, so no refund changes. A
///     removal from an earlier epoch pays once per such epoch for reading its record, the only
///     fee this changes; generation 0 reads nothing.
///
/// 28. **Storage handover**: when a batch updating documents names a new owner on a stored
///     element, the owner it names owns the element afterwards at any size (`DRIVE_VERSION_V10`,
///     `DRIVE_GROVE_METHOD_VERSIONS_V2`). A transfer or a purchase keeps the stored bytes and
///     moves them to the new owner, the references of the indexes it leaves unchanged included
///     (`update_document_for_contract_operations` 2). A gas sponsor who pays is named as the
///     owner of what the batch writes (`execute_event` 2), and when the old or new owner is
///     the owner of a contract whose document type the batch updates offers sponsorship, the
///     old owner is refunded for the whole element and the payer charged for all of it, so a
///     document's owner cannot keep storage the sponsor paid for. A poll's end date entries
///     name whoever the document's flags name
///     (`add_contested_document_for_contract_operations` 2). A moderator's document field
///     change hands the document to nobody: it is written in the name of whoever the stored
///     document's flags name (contract user moderation `transform_into_action` 1,
///     `DRIVE_ABCI_VALIDATION_VERSIONS_V11`), so the moderator pays for the bytes the change
///     adds and a document a sponsor paid for stays the sponsor's.
///
/// 29. **A document that may be contested is looked up and verified**: a single document query
///     in its "maybe contested" status looks among the documents of its type and in the
///     contest's area at once. `verify_proof_keep_serialized` 1
///     (`DRIVE_VERIFY_METHOD_VERSIONS_V4`) verifies its proof against the merged query and
///     answers with the document from whichever place holds it. Generation 0 asked for the
///     absent keys by name, which needs an overall limit the merged query does not have, and
///     so refused every such query. The query states both branch caps itself
///     (`single_document_path_query` 1, `DRIVE_DOCUMENT_METHOD_VERSIONS_V5`), as the merge of
///     `GROVE_V5` (note 26) no longer derives one above a subquery. The ordinary branch follows
///     the current-revision pointer in the composite history layout (note 35). No state
///     transition is proved in this status, so block execution and its proofs are unchanged.
///
/// 30. **A chain asset lock proof is not held to the input cap**: the asset lock transaction
///     an instant proof embeds, with its InstantSend lock, may carry at most
///     `max_asset_lock_transaction_inputs` (100) inputs, so that the proof fits a state
///     transition. `validate_asset_lock_transaction_structure` 0 checked the cap, and Drive
///     runs it on the transaction it fetches from Core for a chain proof too, though a chain
///     proof carries only an outpoint and a height: a mined asset lock of more than 100
///     inputs, which no instant proof may carry either, could not be redeemed at all
///     (`IdentityAssetLockTransactionTooManyInputsError`, 10534). `STATE_TRANSITION_VERSIONS_V5`
///     selects `validate_asset_lock_transaction_structure` 1, which drops the cap, and
///     `validate_instant_asset_lock_proof_structure` 1, which checks it after the instant
///     lock's txid and before the transaction's structure, where 0 reached it, so an instant
///     proof gets the verdict and the error it got before. Both refusals are unpaid. Protocol
///     v14 and earlier keep both at 0, so the blocks committed under them replay with the same
///     verdicts.
///
/// 31. **A single document is looked up at a block time**: in a document type that keeps
///     history, `single_document_path_query` 1 (`DRIVE_DOCUMENT_METHOD_VERSIONS_V5`) selects
///     the newest retained revision at or before the requested time, clamped to `i64::MAX`.
///     With composite history (note 35), it walks time-and-revision keys descending, taking
///     the highest revision at equal times. Before the first retained revision it returns
///     absence. Migrated histories retain the last write at each old timestamp. The legacy
///     layout instead excludes the latest-version pointer below its time keys.
///     `verify_proof_keep_serialized` 1 (`DRIVE_VERIFY_METHOD_VERSIONS_V4`) verifies the whole
///     query or a subset against that same bound. Generation 0 cannot verify a timed lookup.
///     A document with history that may be contested is refused at a block time: a contest's
///     area keeps no history. Explicitly contested queries ignore the time, as do all queries
///     of types without history. These are single-document Rust and wasm-drive-verify reads;
///     documents queries with a block time still refuse history types after activation.
///     No state transition is proved at a block time, so execution proofs are unchanged.
///
/// 32. **Operator payouts follow Dash Core**: `update_masternode_list` 2
///     (`DRIVE_ABCI_METHOD_VERSIONS_V11`) keeps the operator payout of an updated masternode's
///     Core diff, where earlier versions took operator payouts only from full masternode states,
///     so a payout set or changed after Platform first listed a masternode never reached it.
///     Core empties the payout on every operator key change and prints a payout only when it
///     differs between the diff's two Core heights, so for a key change printed without one the
///     payout is read from Core's state of that masternode at the block's chain locked height
///     (`protx info`, one call for each operator key change or revocation of a listed
///     masternode that the diff prints without a payout): the new operator no longer inherits the previous operator's payout key, nor
///     starts without the one it set. A Core error fails the block. An operator key Core only
///     re-encodes is still the stored key, and whether Core's V24 is active is read from the
///     Core fork record (note 18) instead of asked of Core. A diff that does not print the PoSe
///     revived height keeps the stored one. `update_operator_identity` 1 reconciles every
///     TRANSFER key of the operator identity it updates with the payout: the payout's key is
///     kept, re-enabled or added, and every other enabled TRANSFER key disabled, with no
///     fallback to an earlier operator's key, so the same payout applied twice changes nothing
///     the second time. A key change never touches the TRANSFER keys of an identity that already
///     exists, whatever the payout: the identity a masternode leaves keeps them, and so does an
///     identity it switches back to, until that identity's next payout change. Each step of
///     `update_operator_identity` 1 touches only its own kind of key, and a key whose hash
///     another key of the identity has is added like any other: `DRIVE_VERSION_V10`'s
///     `add_new_keys_to_masternode_identity` 1 adds it without a second non-unique key hash
///     reference where version 0 failed the block. To fix what earlier versions left, the first
///     block of this version (`transition_to_version_15`) reads Dash Core's full masternode list
///     at the last committed chain locked core height, the height Platform's list is at then.
///     Where a stored operator payout differs from Core's, it stores Core's, and it reconciles
///     the TRANSFER keys of every masternode's current operator identity with Core's payout
///     through `update_operator_identity` 1. A Core error, or a Core list whose masternodes are
///     not Platform's, fails that block. Protocol v14 and earlier keep
///     `update_masternode_list` 0 or 1, `update_operator_identity` 0 and
///     `add_new_keys_to_masternode_identity` 0.
///
/// 33. **A reference whose target the document names**: `CONTRACT_VERSIONS_V7` selects
///     `apply_property_reference` 1: a `permanentDocument` or `moderatedDocument` `refersTo`
///     on an identifier property may read its `contractId` and its `documentType` from the
///     referring document, each written `"$self.<property>"` for a top-level property of
///     it (an identifier and a string), with `documentTypeRequirements`: up to
///     `max_document_type_requirement_slots` (4, `SYSTEM_LIMITS_V5`, backfilled) named
///     slots, each a top-level property the named type must have (`name`: `"$any"`, a
///     property name, or `"$self.<a string property of the referring document>"`;
///     `type`; `maxBytes`; `distinctFrom`, one or several other slots it is filled by a
///     different property than; `when`, a condition on what the named type says of the
///     property), and `require`, `anyOf` / `allOf` over slot names, every slot when absent.
///     `type` may list both kinds, `["permanentDocument", "moderatedDocument"]`: the named
///     type is then either, and the reference is checked as one of the kind the type is (a
///     moderated reference into a moderated type, a permanent one into any other). A
///     slot's `when` is written like a `propertyConstraints` condition (`equal`,
///     `notEqual`, `in`, `notIn`, `contains`, `not`, `anyOf`, `allOf`, `ifThen`,
///     `ifThenElse`) over `$kind` (the kind of the named type), `$property` (the name of the
///     property tried for the slot), `$moderatorAbilities.deleteKeepsFields` and
///     `$moderatorAbilities.changeFields` (the type's lists) and `{ "const": <string> }`,
///     of at most `max_document_type_requirement_condition_nodes` conditions (16,
///     `SYSTEM_LIMITS_V5`, backfilled), each string an `in` or a `notIn` lists counted,
///     none longer than `max_document_type_requirement_condition_text_length` (256,
///     backfilled); a property it does not hold for does not fill the slot. Judging the
///     named type is billed before it is judged, `requirement_credits_per_comparison`
///     (100, added in place to `FEE_DOCUMENT_REFERENCE_VERSION1`, which nothing read for
///     it before) for each property a slot tries and each node of its `when` for it.
///     `documentTypeRequirements` takes a `when` of its own, the same condition judged
///     once for the named type as a whole, reading no `$property`; a `when` may also look
///     into `$electedAbilities` (the abilities the type's contract gives its elected
///     moderation team on the type) and test with `present` or `absent` whether the type
///     declares `moderatorAbilities.deleteWithin` or `moderatorAbilities.deleteSettled`,
///     or whether that rule sets `approversPredateDocument`. The native schema check of
///     note 7 admits the keys and meta-schema v3 refuses them. It parses to `DocumentPropertyReferenceTarget::DynamicDocument`,
///     appended. Such a declaration carries nothing else (no `contractId`, `documentType`,
///     `findBy`, `where`, `inList`, `consume` or `constraints`), is no operand of a reference
///     expression, sits on no typed array's elements and in no `ownerRefersTo` or
///     `creatorRefersTo`, and no rule, derived index property or chained query reads through
///     it, each of which resolves the referenced type from the schema. Registration checks
///     the declaration and the properties it reads alone, none of which a moderator may be
///     given to write (`moderatorAbilities.changeFields`). `document_reference_validation` 1
///     (`DRIVE_ABCI_VALIDATION_VERSIONS_V11`) checks the target when a document is written:
///     the document names a contract and a document type (`ReferencedEntityNotFoundError`,
///     40120, when it does not), they exist (`ReferencedDocumentTypeNotFoundError`, 40121),
///     the type is not private (`ReferencedDocumentTypePrivateError`, 40150) and not
///     indexOnly (`ReferencedDocumentTypeIndexOnlyError`, 40146), meets the
///     requirements (`ReferencedDocumentTypeRequirementNotMetError`, 40153, new) and is of
///     the declared kind (40122, 40143, 40144), and the document exists (40120) or, for a
///     moderated one a replace keeps, was removed on the record. A replace checks the
///     reference again when its value or a property it reads the target from changed.
///     The decision proposals contract's `multipleChoiceProposal` type uses it for a
///     description hosted on Platform: a moderated document, of a contract declaring elected
///     moderation, whose text a moderator's removal takes away (a proposal may give a url
///     instead, or both). Protocol v14 and earlier keep
///     `apply_property_reference` 0, which does not read the keys, and
///     `document_reference_validation` 0, which no dynamic reference reaches.
///     Version 1 takes this reading only for a declaration version 0 cannot read at all (a
///     reference to a document whose `contractId` is written `"$self."`, or a `type` listing
///     kinds), so a contract stored before 15 with `"$self."` keys on any other declaration
///     is read as version 0 read it; registration refuses those keys there.
///
/// 34. **A key with a budget or an expiry signs no data contract**: a budget counts what the
///     transitions a key signs take from its identity, and an expiry ends its signing, while a
///     data contract commits its owner beyond the transition that sets it up or changes it.
///     `validate_state_transition_identity_signed` 2 (`DRIVE_ABCI_VALIDATION_VERSIONS_V11`)
///     refuses, unpaid, a `DataContractCreate` and a `DataContractUpdate` signed by a key that
///     carries a budget or an expiry
///     (`PublicKeyWithLimitsCannotSignDataContractTransitionError`, 20018). Protocol v14 keeps
///     `validate_state_transition_identity_signed` 1, so the blocks committed under it replay
///     with the same results.
///
/// 35. **Composite document history**: retained revisions move to per-type history trees,
///     primary entries reference the current revision, and matching queries and verifiers
///     authenticate history pages. The first block crossing into v15 migrates existing
///     history after the operator-payout reconciliation (note 32) and all other activation
///     events in the same transaction. Keep-history index references shrink from 44 to
///     42 bytes by targeting the primary pointer, lowering their reference-size estimates.
///     The migration copies each retained revision unchanged, reading only its id and
///     revision from the fields ahead of its properties (`DOCUMENT_VERSIONS_V5`
///     `id_and_revision_from_bytes` 0), and applies its writes in batches of about
///     `max_history_migration_batch_operations` operations.
///
/// 36. **An insert writes no entry in an expired time range bucket**: a document's entries
///     under a time range index with a `ttl` live in the buckets its timestamp falls in, and a
///     bucket is dropped once it expires. An update already left a document out of a bucket
///     that had expired; an insert did not, because a created document's timestamp is the
///     block's. The winner of a contest is inserted when the contest ends, with the
///     `$createdAt` it was submitted with, so its buckets may have expired by then.
///     `add_indices_for_top_index_level_for_contract_operations` 3
///     (`DRIVE_DOCUMENT_METHOD_VERSIONS_V5`) writes it no entry in a bucket that has expired
///     at the block time, so an expired bucket is never written again after its drop. Its
///     estimates keep every bucket, as generation 2's do. Protocol v14 keeps
///     `add_indices_for_top_index_level_for_contract_operations` 2, which writes every bucket.
///
/// 37. **A contest among documents**: `CONTRACT_VERSIONS_V7` selects
///     `parse_contested_documents_resolution` 0: a contested index may declare
///     `"resolution": 2` (`ContestedIndexResolution::MasternodeVoteOnDocuments`), which the
///     native schema check of note 7 admits and meta-schema v3 refuses. Masternodes vote for
///     a contender, abstain or lock, as under resolution 0, but each document entered for the
///     index values is a contender of its own: the contest keeps it under its document id
///     where the other resolutions keep it under its owner's id, so an identity may enter
///     several (no `DocumentContestIdentityAlreadyContestantError`), a vote towards a
///     contender names the document id, and the stored result names the winning document.
///     The winner is stored under the owner its document names. The methods that write, check
///     and award a contender read the resolution of the contested index, which no contract
///     registered before this version can declare, so the generations protocol v14 and
///     earlier select behave as they did. The decision proposals contract's `choice` type
///     uses it for the choices of a multiple choice proposal. Protocol v14 and earlier keep
///     `parse_contested_documents_resolution` `None` and refuse the value.
///
///
/// 38. **Removing the contested resource votes of a masternode that left the list**:
///     `remove_all_votes_given_by_identities` 1 (`DRIVE_VOTE_METHOD_VERSIONS_V4`, note 10)
///     removes every contested resource vote reference of the masternode, and deletes the
///     vote a reference points at while that vote is stored, once when two references point
///     at it. Generation 0 deletes at the path of every reference. Protocol v14 and earlier
///     keep generation 0.
///
/// 39. **The contenders of one contest name one poll**: a contest is stored at the path of
///     its index keys, and its poll is named by an id hashed from its index values.
///     `canonical_contested_index_values` 1 (`CONTRACT_VERSIONS_V7`) writes every index
///     value of a contested create the one way its property's type keys it: an integer in
///     any integer form as the type's own integer, a date as a `u64`, an integer or a float
///     of a float property as a float, bytes in any form as bytes (none as a missing
///     value), `"\0"` as the empty string, and an identifier as generation 0 writes it. It
///     is the value a query of the contest decodes from the key. Generation 0 writes only
///     identifiers one way, so two contenders sending an integer as `U64(5)` and `U8(5)`
///     name two polls of one contest. A masternode vote names its poll as sent, at every
///     version, and is refused unless a prefunded balance is held under that poll
///     (`PrefundedSpecializedBalanceNotFoundError`, 40401), so a voter sends the values as
///     the contest query returns them. A contest under way keeps the poll it was opened
///     under, which names its prefunded balance and its end date: a contender joining a
///     contest opened in an earlier epoch reads the protocol version that epoch ran
///     (`fetch_contest_opening_protocol_version` 0, `DRIVE_VOTE_METHOD_VERSIONS_V4`, `None`
///     before) and writes its index values as that version does, so a contest opened at
///     protocol version 14 is named as generation 0 names it until it ends. The read is
///     billed, and made only for a create whose values this version does not write as sent.
///     Document create advanced structure validation 2
///     (`DRIVE_ABCI_VALIDATION_VERSIONS_V11`) compares the poll a create
///     names with the one its document type expects by contract, document type and index
///     name, where generation 1, which protocol v14 keeps, compares them whole. Protocol
///     v14 keeps generation 0 of `canonical_contested_index_values`.
///
/// 40. **A multiple choice proposal pays a processing fee**: a `multipleChoiceProposal` of
///     the decision proposals contract opens no poll (its first choice does, note 37), so
///     its create prefunds no votes. `FEE_VERSION4` charges it
///     `multiple_choice_proposal_processing_fee` (0.2 Dash, in `VoteResolutionFundFees`)
///     instead: the execution event of a document batch adds it to the batch's processing
///     fee once for each such proposal the batch creates, read off the transitions as state
///     validation left them, so a create that is refused pays its gas alone. It goes to the
///     processing fee pools with the rest of the processing fee, the create does not state
///     it, and a payer whose balance does not cover it is refused
///     (`IdentityInsufficientBalanceError`). The batch minimum-balance pre-check asks for it too,
///     added after the user fee increase as the block adds it, so such a payer is refused before
///     the create is transformed. The fee schedules of protocol v14 and earlier carry 0, and the
///     contract does not exist there, so nothing is charged.
///
/// 41. **Retained-history lifecycle**: a deletable history document loses its current
///     pointer and index entries on delete, retaining its revisions and a lifecycle record.
///     Converting several history deletes of one type in one batch inserts its lifecycle
///     container once.
///     An erasable type admits bounded erase transitions, newest revisions first; the first
///     chunk requires the current owner's authorization and continuations finish the same
///     erasure. Terminal erasure removes the record and retained history without a receipt.
///     History V1 authenticates deleted and erasing states. Timed single-document reads
///     authenticate the lifecycle beside the history: a deletion is absent from its original
///     deletion time, and an erasing or erased document is absent at every requested time.
///     Parser 4 admits `canBeErased` with meta-schema 3; compiled type storage keeps generation
///     0 and its existing non-lifecycle bytes. Protocols through 14 retain their handlers,
///     limits and wire bounds, and cannot admit an erase. Check tx, which validates no state
///     of an unsponsored batch, holds its signer to the work each erase's refunds cause for
///     other identities, which the block bills (`DRIVE_ABCI_VALIDATION_VERSIONS_V11`
///     `document_erase_transition_refund_recipient_reservation` 0). An erase sizes the revisions it may
///     remove with `max_size` 1 (`CONTRACT_VERSIONS_V7`), which counts a string of 16384 or
///     more characters without `maxBytes` as `u16::MAX` bytes where generation 0 fails on the
///     overflow.
/// 42. **A contract's patterns are bounded**: `CONTRACT_VERSIONS_V7` selects
///     `validate_schema_patterns` 0. Contract registration and update refuse a contract whose
///     document schemas and `$defs` hold more than 32 patterns
///     (`max_contract_schema_patterns`: every string under a `pattern` key and every
///     `regexPattern` of a contested index, one in `$defs` counted once for each document
///     type), patterns of more than 4 KiB together, one in `$defs` counted once for each
///     document type (`max_contract_schema_pattern_bytes`), a pattern longer than 256 bytes
///     (`max_schema_pattern_bytes`), or one matching case-insensitively whose classes fold more
///     than 4096 code points as its syntax tree shows
///     (`max_schema_pattern_case_folded_code_points`), all read before anything compiles one,
///     and then a pattern that does not compile within 128 KiB
///     (`max_schema_pattern_compiled_size`). Translating a pattern takes time in proportion to
///     its length and to the code points its case-insensitive classes span, which the compiled
///     size does not show. Every pattern is
///     compiled when a contract is parsed and again for the validator its documents are
///     checked with, under a limit of 5 or 10 MiB each and in any number, so one 20 KiB
///     contract cost a node tens of seconds to check and over a gigabyte to keep. The balance
///     pre-check estimates the registration fee before that, and its estimate parsed every
///     index, compiling the field matches of a contested one: `registration_cost` 3 bills an
///     index by the keys it declares instead, the same fee for every contract that registers.
///     The numbers are in every system limits table: `check_tx` holds a contract to them
///     before the balance pre-check at every protocol version, as mempool policy where
///     consensus has no such rule, and there also keeps a schema declaring `format: regex` out
///     of the mempool, whose values the document check there compiles. Protocol v14 selects no
///     `validate_schema_patterns` and `registration_cost` 2, so a block accepts there what it
///     accepted before, and a contract registered earlier is not checked again when it is
///     read.
///
/// 43. **One signature form where the key is recovered**: an ECDSA signature checked by
///     recovering its public key and comparing the key's HASH160 (an identity-signed
///     transition's ECDSA_HASH160 key, masternode votes included; a P2PKH address witness;
///     the one-time key of an asset lock funding an identity create, a top-up, an address
///     funding or a shield) stays valid with S replaced by `n - S` and the recovery id's
///     parity flipped, and with its header rewritten from that of a compressed key
///     (`31 + id`) to that of an uncompressed one (`27 + id`), so a third party could change
///     a transition's hash. `verify_hash_signature` 1 (`STATE_TRANSITION_METHOD_VERSIONS_V3`)
///     refuses a signature whose S is in the upper half of the curve order or whose header
///     does not name a compressed key, with the error each path gives a signature that does
///     not verify, unpaid as before. Signing produces low-S signatures under the compressed
///     key's header, so no honest signer is affected. The checks that verify against a
///     public key already refuse high-S. Protocol v14 and earlier keep
///     `verify_hash_signature` 0, so the blocks committed under them replay with the same
///     results.
///
/// 44. **Tenderdash consensus version 2**: the activation block's consensus parameter update
///     raises Tenderdash's `consensus_version` from 1 to 2, which turns on proposer liveness
///     and round skipping: the proposer of a round waiting for transactions sends signed
///     heartbeats, and validators that stop hearing them hand the round to the next proposer
///     with a round skip certificate. The heartbeat and silence timeouts take Tenderdash's
///     defaults (1 s and 5 s). Only Tenderdash 2.0 and later follows such a chain. The
///     emergency updates of consensus parameter update 2 force at least version 1 instead of
///     exactly 1, so they never undo this. Protocol v14 and earlier keep version 1.
///
/// 45. **A contest whose winner cannot be awarded is left open**: `check_for_ended_vote_polls`
///     2 (`DRIVE_ABCI_METHOD_VERSIONS_V11`) ends a contest as generation 1 does, except when its
///     winner cannot be awarded its document: a contender with the highest tally holds a document
///     that does not decode with the contest's document type, or the winner's document cannot be
///     written as one created outside a contest is: another document holds a value of one of its
///     unique indexes or its id (a deleted document's retained revisions hold its id too), or its
///     type sums a property whose schema does not keep its values within
///     `max_contested_summed_value_magnitude`, which only a type registered before protocol
///     version 14 can do, or the document does not hold, at its top level and as an `i64`, the
///     value of every property its type sums: a contender's document is stored without its
///     transient values, and a type registered before protocol version 15 may sum a transient
///     property (before 14, one named by a dotted path). No other contender is awarded in its
///     place. The contest is left open:
///     nothing of it is awarded, recorded or cleaned up, so its contenders, their documents, its
///     votes and its prefunded balance stay, and it moves from its end date to
///     `VOTE_POLLS_LEFT_OPEN_END_DATE`, which no block time reaches, where a later protocol
///     version finds it. Masternode vote state validation 2 (`DRIVE_ABCI_VALIDATION_VERSIONS_V11`)
///     refuses a vote on a contest listed there, as on a finished one
///     (`VotePollNotAvailableForVotingError`, with the started status its record keeps), so no
///     vote on it is cast or changed after its end. The lock tally is compared before any document
///     is decoded, so a contest the lock wins is locked whatever its contenders hold. The clean-up
///     of a contest that ends finds a contender's document by the id its reference names
///     (`remove_contested_resource_vote_poll_documents_operations` 2,
///     `DRIVE_VOTE_METHOD_VERSIONS_V4`), where 1 decoded every contender's document to read its
///     id; it reads the contenders the tally returned, which from protocol v14 are all of them
///     (`max_contenders_per_contest` is below `maximum_contenders_to_consider`). Generation 1 of
///     `check_for_ended_vote_polls` returns an error for an undecodable contender or a refused
///     award, and clean-up 1 for an undecodable contender. Protocol v14 keeps both generations 1.
///
/// 46. **A write is held to what its type's sums hold**: a sum holds an `i64`, and each node
///     of a sum tree holds the sum of its own branch, so GroveDB refuses to apply a document
///     write that takes one past it. Registration and update now refuse a summed property
///     whose values may pass ±2^27 (`SYSTEM_LIMITS_V5.max_summed_value_magnitude_without_type_total`,
///     `None` before) unless it declares a `minimum` of at least 0 on a type that keeps the
///     total of the property over all its documents (`documentsSummable` or
///     `documentsAverageable`); a type no transition creates documents of
///     (`creationRestrictionMode` 2) is left alone. Values within ±2^27 keep every sum in
///     range short of 2^36 documents. With values that are never negative no sum of the type
///     holds more than the type's total times the entries one document adds to a summed
///     index, so document create state validation 3 and replace state validation 2 read that
///     total (`fetch_document_type_sum` `Some(0)`) and refuse a create outside a contest, or
///     a replace raising the property, that would take it past `i64::MAX` over those
///     entries, as a paid `DocumentSumOverflowError` (40154). Contract user moderation
///     `transform_into_action` 1 holds a moderator's restore of a removed document to the
///     same total, as a create; a moderator's field change never writes a summed property,
///     which is required where a field moderators write is not. A contract registered earlier
///     keeps the types it has: one that keeps a total is held to it, and one that does not
///     is written as before. Protocol v14 and earlier register any bounds and read no total.
///     Registration and update also refuse a document type summing a property it lists as
///     transient (`validate_no_transient_summed_property` 0, `CONTRACT_VERSIONS_V7`), on the
///     contract they would store once it is parsed, so a contract stored earlier still parses,
///     and decodes with a document: a transient value is never stored, and the type's sums read
///     the stored value of each document. A create on such a type, contested or not, which a
///     contract registered earlier may hold, is refused with the same paid error before it
///     reaches Drive.
///
/// 47. **The token bundle of a token pool transition paid from the credit pool binds its fee
///     bundle**: `TokenShieldedTransferWithShieldedFee`, `TokenUnshieldWithShieldedFee` and
///     `TokenPurchaseFromShieldedPool` carry a token bundle and a credit pool fee bundle. The fee
///     bundle's sighash binds a digest of the token bundle's actions; from this version the
///     token bundle's sighash also binds the fee bundle's Orchard commitment, appended after its
///     own layout (`token_pool_paid_fee_binding` `Some(0)` in `DPP_METHOD_VERSIONS_V4`), so
///     neither bundle can be paired with a bundle of different effects. `validate_shielded_proof`
///     2 (`DRIVE_ABCI_VALIDATION_VERSIONS_V11`) rebuilds the fee bundle first and verifies the
///     token bundle over that preimage as a constant of its generation; a transition signed for
///     protocol v14 is refused unpaid.
///     Protocol v14 keeps `validate_shielded_proof` 1 and the unbound preimage.
///
/// 48. **A contest decides between its contenders**: document reference validation 1
///     (`DRIVE_ABCI_VALIDATION_VERSIONS_V11`) holds no create that opens or joins a contest (one
///     stating the contest's fund) to the order of a `chooseFirst` the contest decides: the type's
///     contest is decided by its index values, the commitment's `validWhen` (as the `findBy`
///     function) reads exactly the properties of the contested index, `by` is
///     `$createdAtBlockHeight` ascending alone and the reference declares `minimumAgeBlocks`, so
///     the order would only rank the contest's would-be contenders by how early they committed. A
///     commitment to more than those values (an answer beside a name) or to fewer, or an order the
///     contract ranks commitments by (a priority each holds, the newest first, or a last `$id`
///     deciding within a block), keeps the order, which then decides what the contest does not.
///     Outside a contest the order gives a name to its first committer, so one who learns it from a
///     pending reveal cannot overtake a delayed one; a contested name is decided by the masternode
///     vote, and held to the order a rival's reveal would be refused while any other identity holds
///     a valid preorder older than the rival's. Renewing preorders cannot keep a rival's landed
///     preorder behind it, a renewed one being younger, but holding preorders older than any a
///     rival makes delays the rival's reveal until they expire, leaving it little of its own
///     preorder's hour, or of the join window, to reveal in. Filling the per-name cap is another
///     matter: it stops new preorders of the name. The create's own commitment is still found and
///     must be valid and within its `ttl`; `minimumAgeBlocks` and `consume` apply as declared, so a
///     committer who learns the name from a pending reveal reveals at least a block after its
///     preorder lands and is a later contender unless that reveal is delayed. No other commitment
///     is read or billed, and the contest decides between the contenders (with no votes or a tie,
///     the earliest, as at protocol version 14). On testnet, devnet and regtest a contest admits
///     joiners for 45 minutes, less than a DPNS preorder's hour, so a preorder revealed late can
///     miss a contest a rival opened; mainnet's window is a week. Create state validation 2 hands
///     the dispatcher whether the create states a fund; replace state validation 1 hands it
///     `false`. Check tx reserves the competitor scan's budget for such a create as for any other
///     (`choose_first_reservation` 1, note 50). DPNS v3 (note 3) meets every condition, its preorders
///     committing to the normalized label and parent its contest is over and ranked by creation
///     height, so a contested name is open to every identity holding its own valid preorder; the
///     per-name preorder cap still holds for every name, since a preorder holds only the name's
///     hash, so about a thousand identities renewing preorders hourly can keep new preorders of a
///     contested name out, and the masternodes can lock it. Protocol v14 and earlier keep document
///     reference validation 0, which holds every create to `chooseFirst`.
///
/// 49. **An object's members follow the update rules of the type's own properties**:
///     document type `validate_update` 2 (`DPP_VALIDATION_VERSIONS_V6`) holds every object of
///     every document type a contract has, private ones included, at every depth and through
///     `$ref`, to what the type's own properties are held to.
///     - An object's members keep their order (the schema's map order, in which they are stored
///       at every protocol version) and their requiredness as the type parses it, including
///       whether they are required from a contract version (`requiredSince`, which gives them a
///       presence byte), and members are added only after them.
///     - A member added to an object the type already has is optional, or required with
///       `requiredSince` equal to the version the update creates. It is optional under a property
///       listed in `immutable`, inside an object declaring a whole-object `const` or `enum`, and
///       in a type whose moderators change fields.
///     - A member the update adds is required exactly when a `required` list names it.
///     - An object's `required` loses no name, gains only members the same update adds (or one
///       the type already requires through a dotted name, which repairs that requirement), and
///       does not grow past the object's `maxProperties`; nor does the type's own.
///     - No `required` list gains a dotted name, or loses one no other list still requires,
///       including the type's own list, those of the objects the update adds, and entries
///       written at any depth beside a `$ref`, but for a list written for a member the type
///       parses as anything but an object, which names nothing (`DocumentTypeUpdateError`,
///       `DataContractInvalidRequiredFieldsUpdateError`). A member the type requires only through
///       a dotted name may be added to its object's own `required`, after which the dotted name
///       may go.
///     - Everything a contract gains holds `required` lists a document can meet
///       (`DataContract::validate_gained_requirements` 0, `CONTRACT_VERSIONS_V7`, run by contract
///       `validate_update` 2, and on the parsed contract by contract create
///       `transform_into_action` 1 in check_tx and contract create state validation 2 in a block,
///       after its reads of the state, both `DRIVE_ABCI_VALIDATION_VERSIONS_V11`;
///       `DataContractInvalidRequiredFieldsUpdateError`, paid). That covers every object a
///       document type of a new contract reaches, every object of a type an update adds, and
///       every object an update adds to a type it has, through a `$ref` the type keeps too.
///       Each list the validator reads for such an object, in every schema it applies (the
///       object as written, the definition its `$ref` points at, the entry written for it
///       beside an enclosing `$ref`), names only members of the object as parsed, none a schema
///       written with `additionalProperties: false` leaves out, no dotted name, and no more
///       members than the least `maxProperties` of those schemas. A type's own list, the system
///       timestamps aside, names only its declared properties, no more than its `maxProperties`.
///       Each member of such a type is required exactly when a list names it, so the parser's
///       reading of `meta_y` as naming `meta.y` is refused. A `required` written for a member
///       parsed as anything but an object is left alone, as it names no member the type parses.
///       An entry written beside a `$ref` a type keeps may not be added for a member documents
///       stored before hold.
///     - Through a `$ref` members are added only as optional: the `required` beside a `$ref`
///       stays as it is, and a definition's own lists are not read for storage and stay fixed,
///       as do the lists below a `$ref`.
///
///     Positions (an object's members are stored in map order at every protocol version, and no
///     parse reads a member's position):
///     - Contract create basic structure 3 (`DRIVE_ABCI_VALIDATION_VERSIONS_V11`) and contract
///       `validate_update` 2 require every object a contract gains (at registration, or an
///       object, document type or `$defs` definition an update adds) to list its members at
///       consecutive integer positions in map order, an object starting at any position, as DPNS
///       `records` does at 1 (`InvalidContractStructure`). For every such object the stored
///       order is then its position order.
///     - A `$ref` a contract gains points into its `$defs` (`#/$defs/...`), at a schema whose
///       objects, and those its own `$ref`s reach, are listed the same way
///       (`InvalidContractStructure`). A `$ref` the contract keeps is judged through the schema
///       it points at, as an object the contract has. A schema the contract gains reached
///       deeper than the parse admits, or a `$ref` it gains reaching the schema it is written
///       in, that the document type parser can not follow or follows to no property schema (a
///       map with a `type`), or that is not text, is refused
///       (`InvalidContractStructure`): the parse refuses each in a document type, and no
///       document type could read what it reaches in a token-only contract. What a contract
///       keeps is never refused for its depth: a pair a kept `$ref` points at is walked once,
///       on its own from a queue, so a cycle or a chain of any length a token-only contract
///       stored earlier in `$defs` no parse reads neither deepens the walk nor depends on the
///       path that reaches it, and a schema it stored deeper than the parse admits stays only
///       as it was. A kept `$ref` stored pointing at nothing reaches a schema the contract
///       gains once an update writes one there, held to the same rules.
///     - An object a contract has keeps the order of its members, and a member it gains comes
///       after them at its next free position. The first check that finds a breach reports it:
///       the walk of each document type (`DocumentTypeUpdateError`, or
///       `InvalidContractStructure` for members a gained `$ref` reaches that are not at
///       consecutive positions), then the walk of each `$defs` definition against the stored one
///       (`DataContractUpdateActionNotAllowedError`). An object a
///       contract registered earlier keeps its order and its positions, gaps and repeats
///       included, and stays updatable; when a stored position reads as no integer, the members
///       an update adds follow one another from any position.
///
///     `CONTRACT_VERSIONS_V7` selects `apply_required_since` 1, which admits `requiredSince` on a
///     member its object's `required` (or, at registration, the `required` beside its `$ref`)
///     names, stored with a presence byte at every contract version, and
///     `validate_schema_compatibility` 2, which leaves the objects' `required` lists out of the
///     JSON-schema diff for `validate_update` 2 to judge. The `requiredSince` bound every
///     contract parse checks (no annotation past the contract's version) walks object members.
///     Protocol v14 keeps `validate_update` 1, `apply_required_since` 0,
///     `validate_schema_compatibility` 1, `try_from_schema` 3, which reads no nested position,
///     and contract create basic structure 2.
///
/// 50. **A `chooseFirst` competitor's hash is billed by its blocks**: document reference
///     validation 1 (`DRIVE_ABCI_VALIDATION_VERSIONS_V11`) bills the competitors query up to the
///     scan's budget (`choose_first_credits_per_candidate` times `max_choose_first_candidates`)
///     and each competitor's `validWhen` hash in full, by the blocks it hashes, past the budget
///     too: a `validWhen` preimage of any size costs what it hashes. Check tx reserves, for a
///     create whose state it does not validate, that hash for each competitor the scan may read
///     on top of generation 0's reservation (`choose_first_reservation` 1), so a signer the block
///     charges for the hashes is one check tx admitted. Protocol v14 keeps document reference
///     validation 0, whose scan bills hashes within its budget, and `choose_first_reservation` 0.
///
/// 51. **A cached contract is read only at the protocol version that parsed it**: a contract is
///     parsed under the protocol version of its reader, and this version parses some stored
///     contracts differently from version 14 (a type whose sums it keeps in 128 bits,
///     `SYSTEM_LIMITS_V5.max_summed_value_magnitude_in_64_bit_sums`). A query reads committed
///     state at the protocol version of the platform state it loaded, which on the first block
///     of a version, and for a query that loaded it just before, is the previous one, and it
///     caches what it parsed. `get_contract_with_fetch_info` 1 (`DRIVE_VERSION_V10`) serves a
///     cached contract only to a reader at the protocol version that parsed it, and bills a
///     cache hit its cost priced under the reader's version rather than a fee stored on the
///     entry, so a block reads and bills every contract as a node with an empty cache does.
///     Protocol v14 and earlier keep `get_contract_with_fetch_info` 0, which serves a cached
///     contract whatever version parsed it, as their blocks were executed.
///
/// 52. **Typed-array elements encode to at least one byte**: `try_from_schema` 4
///     (`CONTRACT_VERSIONS_V7`), under full validation (registration and update), refuses any
///     typed-array property whose element is a fixed-size byte array pinned to zero bytes
///     (`minItems: 0, maxItems: 0`), whose encoding writes neither a length prefix nor payload
///     bytes and would otherwise let a two-byte count decode into `maxItems` separate values.
///     Contracts already registered at protocol version 14 keep loading when `full_validation` is
///     false; protocol v14 keeps `try_from_schema` 3 unchanged.
pub const PLATFORM_V15: PlatformVersion = PlatformVersion {
    protocol_version: PROTOCOL_VERSION_15,
    drive: DRIVE_VERSION_V10, // changed: get_contract_with_fetch_info 1 serves a cached contract only to a reader at the protocol version that parsed it (note 51); calculate_fee 1 prices a refund at the storing epoch's rate (note 27); apply_contract_with_serialization 1 writes nothing for a contract whose format version 1 bytes match the stored one's (note 8); vote method versions v4: register_identity_vote 1 registers a yes/no vote, remove_all_votes_given_by_identities 1 also removes the yes/no votes of a masternode that left the list, every yes_no method and remove_vote_poll_end_date_query_operations Some(0) make yes/no polls active, add_vote_poll_end_date_query_operations 1 adds only the entry when the batch already queues the end date's tree with other storage flags, and verify methods v4 make the yes/no proof verifiers active (note 10) and verify_private_document_entries Some(0) a page of a private type's store (note 13); state transition method versions v5: document_create_transition 1 deletes a consumed document from what its lookup read (note 11); document method versions v5: insert_empty_private_document_store_operation Some(0) creates a private document type's store, and fetch_private_document_entries and prove_private_document_entries Some(0) read and prove a page of it (note 13); apply_drive_operations 2 resolves a batch's estimate, remove_reference_for_index_level_for_contract_operations 2, add_reference_for_index_level_for_contract_operations 1, stateless_delete_of_non_tree_for_costs 1 and for_total_system_credits_update 1 describe their layers as they are (note 14); fetch_core_fork_activation_height and store_core_fork_activation_height Some(0) keep the Core fork activations (note 18); document method versions v5: append_private_document_entries_operations Some(0) appends a private document create's entries (note 25); grove_version GROVE_V5 (note 26); verify methods v4: verify_proof_keep_serialized 1 verifies a document that may be contested (note 29); document method versions v5: single_document_path_query 1 selects the latest retained revision at or before a block time, and verify_proof_keep_serialized 1 verifies it (note 31); retained-history writers, readers, estimates and verifiers select the per-type revision layout (note 35); add_new_keys_to_masternode_identity 1 adds a masternode key whose hash the identity already holds a reference for (note 32); document method versions v5: insert.add_document_for_contract_operations 2, delete.delete_document_for_contract_operations 1, delete.remove_document_from_primary_storage 1 and its estimate 1, query.fetch_document_lifecycle Some(0), and the erase/lifecycle estimate and erase_refund_recipient_cost selectors Some(0); batch_operations.convert_drive_operations_to_grove_operations 2; state transition method versions v5: document_delete_transition 1 and document_erase_transition Some(0); verify methods v4: single_document.verify_proof 1 extend retained history (note 41); document method versions v5: add_indices_for_top_index_level_for_contract_operations 3 writes no entry in an expired time range bucket (note 36); document method versions v5: query.fetch_document_type_sum Some(0) reads the total a document type keeps of its summed property (note 46); vote method versions v4: remove_contested_resource_vote_poll_documents_operations 2 finds a contender's document by its reference (note 45)
    drive_abci: DriveAbciVersion {
        structs: DRIVE_ABCI_STRUCTURE_VERSIONS_V2,
        methods: DRIVE_ABCI_METHOD_VERSIONS_V11, // changed: perform_events_on_first_block_of_protocol_change 3 migrates retained history after operator-payout reconciliation and other activation work (note 35); the yes/no poll's tally, record, clean-up and finish hook are Some(0) (note 10); verify_chain_lock_locally 1 rejects a chain lock locally only when Platform holds the quorums active at its signing height, and verify_chain_lock_through_core 1 has Core's verifychainlock check the others before submitchainlock; consensus_params_update 2 installs the full evidence policy (note 16) and never lowers the Tenderdash consensus version on an emergency update (note 44); update_core_info 1 records the chain locked height at which Core's V24 is first seen active (note 18); build_untied_withdrawal_transactions_from_documents 1 emits asset unlock payload version 2 once V24 is recorded as active (note 20); update_voter_identity 1 re-enables the voter key of the address a masternode returns to (note 22); update_masternode_list 2 and update_operator_identity 1 make operator payouts and the operator identities' TRANSFER keys follow Core's diffs (note 32); check_for_ended_vote_polls 2 leaves open a contest whose winner's document does not decode or cannot be written (note 45)
        validation_and_processing: DRIVE_ABCI_VALIDATION_VERSIONS_V11, // changed: contract create basic_structure 3 holds a new contract's objects to consecutive member positions in map order, and contract create transform_into_action 1 (check_tx) and state 2 (a block) refuse a new contract with a required list no document can meet (note 49); identity update advanced_structure 1 refuses unpaid an identity update whose added key's proof of possession does not verify (note 2); create_domain_data_trigger 2 (note 3); contract update transform_into_action 1 holds an update to the compiled size cap in check_tx (note 8); batch advanced_structure 2 refuses a token config update on a read-only contract (note 9); masternode vote transform_into_action 1 looks up a masternode's previous answer on a yes/no poll (note 10); document_reference_validation 1 keeps what a consumed commitment's lookup read (note 11) and holds no create opening or joining a contest to a chooseFirst the contest decides (note 48); document_reference_validation 1 bills each chooseFirst competitor's hash in full and choose_first_reservation 1 reserves it in check tx (note 50); document create structure_validation 2 holds a decision proposal to its fund, rule and end date (note 12); data trigger bindings 3 drop the DashPay bindings (note 24) and bind the DPNS domain delete trigger, which refuses the delete of a contested name alone (note 3); document create state_validation 3 keeps a create outside a contest off the values of a live one its index values do not decide (note 19); identity create basic_structure 1 checks the identity id before the asset lock proof and advanced_structure 2 no longer does (note 23); contract user moderation transform_into_action 1 writes a moderator's field change in the name of whoever holds the document's storage (note 28); validate_state_transition_identity_signed 2 refuses a contract create or update signed by a key with a budget or an expiry (note 34); batch_state_transition.document_delete_transition_structure_validation 2 and document_erase_transition_structure_validation/document_erase_transition_state_validation Some(0) admit the lifecycle and document_erase_transition_refund_recipient_reservation Some(0) has check tx reserve an erase's refund work (note 41); document create state_validation 3 and document replace state_validation 2 hold a write to the total its type keeps of its summed property, and contract user moderation transform_into_action 1 a moderator's restore (note 46); masternode vote state 2 refuses a vote on a contest its end left open (note 45); validate_shielded_proof 2 verifies the token bundle of a token pool transition paid from the credit pool over its fee bundle's commitment (note 47)
        withdrawal_constants: DRIVE_ABCI_WITHDRAWAL_CONSTANTS_V3,
        query: DRIVE_ABCI_QUERY_VERSIONS_V3, // changed: getDocumentHistory accepts V1 only
        checkpoints: DRIVE_ABCI_CHECKPOINT_PARAMETERS_V1,
        state_sync: DRIVE_ABCI_STATE_SYNC_VERSIONS_V1,
    },
    dpp: DPPVersion {
        costs: DPP_COSTS_VERSIONS_V1,
        validation: DPP_VALIDATION_VERSIONS_V6, // changed: document type update 2 preserves erasure constraints (note 41) and holds every object to its existing members (note 49)
        state_transition_serialization_versions: STATE_TRANSITION_SERIALIZATION_VERSIONS_V4, // changed: document erase bounds Some(0) admit the appended kind (note 41)
        state_transition_conversion_versions: STATE_TRANSITION_CONVERSION_VERSIONS_V2,
        state_transition_method_versions: STATE_TRANSITION_METHOD_VERSIONS_V3, // changed: verify_hash_signature 1 refuses a high-S signature and an uncompressed-key header where the key is recovered (note 43)
        state_transitions: STATE_TRANSITION_VERSIONS_V5, // changed: validate_asset_lock_transaction_structure 1 drops the input cap and validate_instant_asset_lock_proof_structure 1 applies it to instant proofs only, so a chain proof redeems a lock of more than 100 inputs (note 30)
        contract_versions: CONTRACT_VERSIONS_V7, // changed: parse_property_constraints 1 lets countOf and sumOf match byte array keys (note 4); validate_document 2 checks documents natively (note 6); check_document_type_schema 1 checks schemas natively at registration and validate_update 2 refuses an update of a contract stored with a schema naming a key twice (note 7); contract_storage_serialization_version 2 stores contracts compiled (note 8); parse_private_document 0 parses private document types (note 13); apply_generated_from 1 admits sys.tokens.decimals (note 15); try_from_schema 4 parses lifecycle flags (note 41); max_size 1 holds a string bound past u16::MAX bytes there for the erase (note 41); validate_schema_patterns 0 bounds the patterns of a contract and registration_cost 3 estimates its fee without compiling one (note 42); apply_required_since 1 admits requiredSince on an object's member and validate_schema_compatibility 2 leaves the objects' required lists to validate_update 2 (note 49)
        document_versions: DOCUMENT_VERSIONS_V5, // changed: id_and_revision_from_bytes 0 reads a retained revision's id and revision without its properties (note 35)
        identity_versions: IDENTITY_VERSIONS_V1,
        voting_versions: VOTING_VERSION_V3, // changed: the yes/no poll's stored info, id, parameter rules and decision rules are active (note 10), and the decision proposal's poll (note 12)
        token_versions: TOKEN_VERSIONS_V3,
        asset_lock_versions: DPP_ASSET_LOCK_VERSIONS_V1,
        methods: DPP_METHOD_VERSIONS_V4, // changed: token_pool_paid_fee_binding Some(0) binds the fee bundle's commitment into the token bundle of the identity-less token pool transitions (note 47)
        factory_versions: DPP_FACTORY_VERSIONS_V1,
    },
    system_data_contracts: SYSTEM_DATA_CONTRACT_VERSIONS_V4, // changed: DPNS v3 checks a name's create with keywords (note 3); the decision proposals contract (note 12); DashPay v3 states what its data triggers checked (note 24)
    fee_version: FEE_VERSION4, // changed: decision proposals prefund their poll with 0.5 Dash (note 12); a private document entry pays its storage and 10,000,000 credits (note 25); a multiple choice proposal pays a 0.2 Dash processing fee on create (note 40)
    system_limits: SYSTEM_LIMITS_V5, // changed: max_compiled_contract_size caps a contract stored compiled at 1 MiB (note 8); max_private_document_entry_size caps a private type's entries at 4096 bytes, and the private document store limits size its store (note 13); max_private_document_entries_per_transition caps a private document create at 16 entries (note 25); max_document_revisions_erased_per_transition caps an erase at 100 revisions (note 41); max_enum_violation_listed_values and max_enum_violation_listed_bytes list at most 16 of a document enum violation's allowed values, in at most 256 bytes (note 6); max_summed_value_magnitude_without_type_total holds a summed property past ±2^27 to values that are never negative on a type keeping its total (note 46); max_history_migration_batch_operations batches the move of retained document histories
    consensus: ConsensusVersions {
        segregated_witness_active: false,
        max_witness_bytes: 0,
        witness_retention: 0,
        tenderdash_consensus_version: 2, // changed: Tenderdash proposer liveness and round skipping (note 44)
        block: None,
        evidence: Some(ConsensusEvidenceParams {
            max_bytes: 0,
            max_age_num_blocks: 100_000,
            max_age_duration_seconds: 172_800,
        }),
    },
};
