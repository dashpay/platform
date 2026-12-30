pub mod v1;
pub mod v2;
pub mod v3;
pub mod v4;
pub mod v5;
pub mod v6;
pub mod v7;
pub mod v8;

/// One pause tier of an emergency switch: the share of the evonodes that fires it, as a
/// fraction, and how long the gated feature is paused when it fires.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EmergencySwitchPauseTier {
    /// The numerator of the share of the evonodes that fires the tier.
    pub share_numerator: u32,
    /// The denominator of the share of the evonodes that fires the tier.
    pub share_denominator: u32,
    /// How long the feature is paused when the tier fires, in milliseconds of block time.
    pub pause_duration_ms: u64,
}

#[derive(Clone, Debug, Default)]
pub struct SystemLimits {
    /// Most TRANSFER keys a withdrawal without an output script may choose from.
    /// Generation 1 of `fetch_withdrawal_destination_key` reads one more to detect overflow.
    /// Earlier versions use a fixed window and leave this unset.
    pub max_transfer_keys_read_for_withdrawal: Option<u16>,
    /// Maximum retained revisions removed by one erase, read by
    /// `erase_document_for_contract_operations` 0; absent before lifecycle activation.
    pub max_document_revisions_erased_per_transition: Option<u16>,
    /// Most allowed values a document's `enum` violation lists in its parameters and its
    /// message, the first the schema writes; the others are counted, not listed. Read by the
    /// native document validator (`validation_schema` 0, which `validate_document` 2 of
    /// protocol version 15 runs). `None` in the earlier tables, whose document validation
    /// never reaches it.
    pub max_enum_violation_listed_values: Option<u16>,
    /// Most bytes the JSON of the allowed values a document's `enum` violation lists takes
    /// together; listing stops before the first value that would go past it, or that is an
    /// array or an object. Read with `max_enum_violation_listed_values`, and `None` where it
    /// is.
    pub max_enum_violation_listed_bytes: Option<u16>,
    /// Maximum ordered note page read by the CREDIT nullifier activation migration.
    pub credit_pool_nullifier_backfill_page_size: u16,
    /// Maximum insert operations per batch in the CREDIT nullifier activation migration.
    pub credit_pool_nullifier_backfill_batch_size: u16,
    pub estimated_contract_max_serialized_size: u16,
    pub max_field_value_size: u32,
    /// The most bytes one value of a document may take, in place of `max_field_value_size`,
    /// on a document type an elected moderation team can delete any document of at any time
    /// (`ElectedModerators::moderates_large_document_values` and the type's own moderator
    /// abilities, read by `validate_document` 3), except a value a deletion keeps public,
    /// which stays at `max_field_value_size`: 64,000 from
    /// `SYSTEM_LIMITS_V6` (protocol version 16), `None` in the earlier tables. Read by
    /// `validate_document` 3, which no earlier version selects.
    pub max_elected_moderated_field_value_size: Option<u32>,
    /// Maximum number of nested map/array containers in document properties.
    ///
    /// `None` preserves the behavior of protocol versions that predate this limit.
    pub max_document_value_depth: Option<u16>,
    /// Maximum `maxItems` a typed array document property (`type: "array"` with an `items`
    /// element schema) may declare, enforced when a contract is registered or updated (every
    /// parse requires `maxItems`; full validation refuses one above this). The bound keeps an
    /// array's worst-case encoded size, which fee estimation charges by, small. Read by
    /// document type parser generation 3 (protocol version 14), the only generation that
    /// parses typed arrays, and never reached before.
    pub max_typed_array_items: u16,
    /// Maximum bytes of an index property name: 255, the longest key GroveDB stores. Read by
    /// the native schema check of registration (`check_document_type_schema` 1, protocol
    /// version 15), which refuses a longer name; the document meta-schema checked before it
    /// admitted 256 characters. Never reached before protocol version 15.
    pub max_index_property_name_bytes: u16,
    /// Most patterns the document schemas and `$defs` of one contract may hold: every string
    /// under a `pattern` key, and every `regexPattern` of a contested index's `fieldMatches`,
    /// one in `$defs` counted once for each document type.
    /// Each is compiled when the contract is parsed and again for the validator its documents
    /// are checked with, so this, `max_schema_pattern_compiled_size` and the pattern length and
    /// case-folding bounds below bound the work compiling one contract's patterns takes every
    /// node. Read by `DataContract::validate_schema_patterns`
    /// 0, which contract registration and update run under full validation from protocol
    /// version 15 and never before; `check_tx` holds a contract to the same bound at every
    /// protocol version, as mempool policy where consensus has no such rule.
    pub max_contract_schema_patterns: u16,
    /// The `regex` size limit, in bytes, every such pattern must compile within. Read with
    /// `max_contract_schema_patterns`.
    pub max_schema_pattern_compiled_size: u32,
    /// Most bytes one such pattern may take as written. Read with
    /// `max_contract_schema_patterns`, before any pattern is compiled.
    pub max_schema_pattern_bytes: u16,
    /// Most bytes the patterns of one contract may take together as written, one in `$defs`
    /// counted once for each document type, as the schema check reads every definition for
    /// each type it checks. Compiling a pattern takes time in proportion to its length as well
    /// as to its compiled size, so this bounds the time compiling a contract's patterns takes.
    /// Read with `max_contract_schema_patterns`, before any pattern is compiled.
    pub max_contract_schema_pattern_bytes: u32,
    /// Most code points translating one such pattern may case-fold, as
    /// `validate_schema_patterns` 0 estimates them from the pattern's syntax (an estimate, not
    /// an exact count: the walk it bounds stays within a small multiple of it): under
    /// case-insensitive matching the `regex` crate walks every code point of a class before it
    /// compiles the pattern, a walk the compiled size does not reflect. Read with
    /// `max_contract_schema_patterns`, before any pattern is compiled.
    pub max_schema_pattern_case_folded_code_points: u32,
    /// Maximum bytes of a contract stored compiled (format version 2, its document types
    /// compiled beside its schemas): 1 MiB from `SYSTEM_LIMITS_V5` (protocol version 15),
    /// `None` in the earlier tables, which store no contract compiled. The format transitions
    /// carry is capped by `max_serialized_size`, but compiling turns a contract into more
    /// bytes than its schemas take. Contract registration and update refuse a contract over
    /// it, and a token configuration update one it would take over it
    /// (`DataContractCompiledMaxSizeExceededError`); Drive refuses to store one, and proof
    /// verification refuses a compiled contract over it.
    ///
    /// From protocol version 16 a contract held as typed definitions is stored as them alone
    /// (format version 3) and is held to the same cap, on its stored bytes plus the bytes its
    /// compiled document types encode to, which are measured and stored nowhere
    /// (`validate_compiled_size` 1, and Drive): a definition shared through `$defs` is stored
    /// once and built into every document type that refers to it. Proof verification stops
    /// building such a contract once its document types provably compile to more.
    pub max_compiled_contract_size: Option<u32>,
    /// Most bytes the typed definitions of a contract's document types may expand to, every
    /// `$ref` to one of the contract's definitions counted at the size that definition expands
    /// to (`expanded_definitions_size`): 262,144 from `SYSTEM_LIMITS_V6` (protocol version 16),
    /// `None` in the earlier tables, which build no document type from a definition. A
    /// definition shared through `$defs` is written once and built into every document type
    /// that refers to it, so a contract within `max_serialized_size` can be built into far
    /// more: registration and update refuse a contract over it before anything is built
    /// (`DataContractExpandedDefinitionsSizeExceededError`), and so does a mempool.
    pub max_expanded_definitions_size: Option<u32>,
    /// Most bytes an entry of a private document type may take (`private.entrySize`, protocol
    /// version 15): 4096 in `SYSTEM_LIMITS_V5`, 16,384 from `SYSTEM_LIMITS_V6`, `None` in the
    /// earlier tables, which admit no private document type. A private create transition's
    /// basic structure holds every entry to it as well. Read by both generations of `parse_private_document`
    /// (`apply_private_document`) under full validation: registration refuses a larger
    /// `entrySize`; a contract read back from state passed it. Drive stores each entry with a 16-byte header of its own, which
    /// this does not count.
    pub max_private_document_entry_size: Option<u32>,
    /// The bytes a compacted chunk of a private document store is kept near (protocol version
    /// 15): 1 MiB from `SYSTEM_LIMITS_V5`, `None` in the earlier tables, which admit no private
    /// document type. Read with the two chunk power bounds below by Drive's
    /// `insert_empty_private_document_store_operation` 0 when a contract creates a private
    /// type's store; the chunk power it picks is committed into the store, so a store keeps the
    /// rule of the protocol version that created it.
    pub private_document_store_target_chunk_bytes: Option<u32>,
    /// The smallest chunk power a private document store takes, whatever its entry size: 4 from
    /// `SYSTEM_LIMITS_V5`, `None` before. Read with `private_document_store_target_chunk_bytes`.
    pub private_document_store_min_chunk_power: Option<u8>,
    /// The largest chunk power a private document store takes, whatever its entry size: 11 from
    /// `SYSTEM_LIMITS_V5`, `None` before. Read with `private_document_store_target_chunk_bytes`.
    /// At most 15: a page of a store reads up to a whole chunk, and a page reads at most
    /// u16::MAX entries (Drive's `should_keep_a_whole_chunk_within_one_page`).
    pub private_document_store_max_chunk_power: Option<u8>,
    /// Most entries one `PrivateDocumentCreateFromShieldedPool` transition may append to a
    /// private document type's store (protocol version 15): 16 from `SYSTEM_LIMITS_V5`, `None`
    /// in the earlier tables, which refuse the transition before validating it. Read by the
    /// transition's basic structure 0.
    pub max_private_document_entries_per_transition: Option<u16>,
    /// Most targets one `PrivateDocumentCreateFromShieldedPool` of version 1 may name (protocol
    /// version 16): 4 from `SYSTEM_LIMITS_V6`, `None` in the earlier tables, where the
    /// transition appends to one store and names none. A target is a bucket of a private
    /// document type of a contract, and each costs a node a contract read and a store read
    /// before the transition is paid for, so the number is kept small: a key exchange and the
    /// first document under it take two. Read by the transition's basic structure 0.
    pub max_private_document_targets_per_transition: Option<u16>,
    /// Most buckets a private document type may declare (`private.buckets`, protocol version
    /// 16): 256 from `SYSTEM_LIMITS_V6`, `None` in the earlier tables, where a private type has
    /// one store. A bucket is a store of its own under the type, at the one-byte key of its
    /// index, so 256 is also the most the layout takes. Read by `try_from_definition` (0 and 1)
    /// under full validation: registration refuses a type declaring more; a contract read back
    /// from state passed it.
    pub max_private_document_buckets: Option<u16>,
    /// Most stores the private document types of one contract may hold together, the sum of
    /// their buckets (protocol version 16): 1024 from `SYSTEM_LIMITS_V6`, `None` in the
    /// earlier tables, where each private type has one store. A contract registration or
    /// update creates one store for each bucket, and its fee is estimated from them before
    /// the balance is compared with it, so this bounds what admitting a contract builds. An
    /// update cannot change a private type, so holding the whole contract to it bounds each
    /// update too. Read by `DataContract::ensure_private_document_limits`, which both a
    /// contract create's and an update's transforms run after the parse, in check tx and in a
    /// block alike.
    pub max_private_document_stores_per_contract: Option<u16>,
    /// Maximum number of references one document of a document type may carry, counted at
    /// contract registration or update from the type's `refersTo` declarations: one for each
    /// property that declares one (an identifier, or a key id carrying a key reference), one
    /// for the type's `ownerRefersTo`, and `maxItems` for each typed array whose identifier
    /// elements declare one. Every reference is checked against state when the
    /// document is created or replaced, each check a billed read, so this bounds the reads one
    /// document write can cause; without it a type could declare many typed arrays of
    /// `max_typed_array_items` references each. Refused under full validation only, like
    /// `max_typed_array_items`. Read by document type parser generation 3 (protocol version
    /// 14), the only generation that parses `refersTo`, and never reached before.
    pub max_references_per_document: u16,
    /// Maximum number of operands one `anyOf` or `allOf` list of a `refersTo` reference
    /// expression may hold (it holds at least two). Every leaf may be read for each value the
    /// declaration covers when the document is written, and each counts against
    /// `max_references_per_document`; this keeps one list from spending the whole budget on
    /// alternatives. Refused under full validation only, like `max_typed_array_items`. Read by
    /// document type parser generation 3 (protocol version 14), the only generation that parses
    /// `refersTo`, and never reached before.
    pub max_reference_operands: u16,
    /// Maximum number of `anyOf` / `allOf` combinators on any path from a `refersTo` reference
    /// expression to one of its leaves (a flat `anyOf` is 1). Refused under full validation
    /// only, like `max_reference_operands`. Must stay at most
    /// `dpp`'s `MAX_REFERENCE_EXPRESSION_DECODE_DEPTH` (16), the nesting a decoder of a
    /// consensus error carrying the declaration accepts; a test there holds every version to
    /// it. Read by document type parser generation 3 (protocol version 14) and never reached
    /// before. Also read by the contract-wide permission checks (`validate_permissions` 0,
    /// protocol version 16), which refuse a shared role (`config.roles`)
    /// nested deeper, under full validation only, as the references are; a role is read and
    /// decoded up to `dpp`'s `MAX_ROLE_EXPRESSION_DECODE_DEPTH` (16) in every validation mode.
    pub max_reference_expression_depth: u16,
    /// Maximum number of slots the `documentTypeRequirements` of a `refersTo` naming its
    /// target through the referring document (`"$self.<property>"`) may declare (it holds
    /// at least one). Every write that checks such a reference looks for properties of the
    /// referenced document type to fill them with, a search that stays small only while
    /// the slots are few. Refused on every parse. Read by `apply_property_reference` 1
    /// (protocol version 15), the only version that parses such a reference, and never
    /// reached before.
    pub max_document_type_requirement_slots: u16,
    /// Maximum number of conditions the `when` of one `documentTypeRequirements` slot may be
    /// made of, `anyOf`, `allOf`, `not`, `ifThen` and `ifThenElse` counted with the
    /// comparisons under them, and each string an `in` or a `notIn` lists counted too. Every write that checks the reference judges the condition
    /// against each property of the referenced document type that could fill the slot. It
    /// also bounds how deep conditions nest, which a decoder holds to
    /// `MAX_SLOT_CONDITION_DECODE_DEPTH` (a test keeps this limit within it). Refused on
    /// every parse. Read by `apply_property_reference` 1 (protocol version 15), the only
    /// version that parses such a reference, and never reached before.
    pub max_document_type_requirement_condition_nodes: u16,
    /// Maximum number of characters of a string the `when` of a `documentTypeRequirements`
    /// slot is written with: a `{ "const": ... }` and each string an `in` or a `notIn`
    /// lists. They are compared with property names and property paths, which are no
    /// longer. With `max_document_type_requirement_condition_nodes`, which counts each
    /// listed string, it bounds what one `when` adds to a stored contract. Refused on
    /// every parse and by the native schema check. Read by `apply_property_reference` 1
    /// and `check_document_type_schema` 1 (protocol version 15) only.
    pub max_document_type_requirement_condition_text_length: u16,
    /// Maximum number of named rules one document type's `propertyConstraints` may
    /// declare. Every rule is evaluated on each create and replace of a document of the
    /// type, so this and `max_property_constraint_nodes` are what bound the arithmetic one
    /// document write causes, and `max_property_constraint_aggregates` the state it reads. Refused under full validation only,
    /// like `max_typed_array_items`. Read by document type parser generation 3 (protocol
    /// version 14), the only generation that parses `propertyConstraints`, and never
    /// reached before.
    pub max_property_constraints: u16,
    /// Maximum number of nodes in one `propertyConstraints` rule: every comparison, every
    /// `in` and each value it lists (a `notIn` costing what its `in` costs), every
    /// `contains`, `startsWith`, `endsWith`, `present` or `absent`, every `anyOf`, `allOf`,
    /// `not`, `ifThen` or `ifThenElse`, every arithmetic operator (`min`, `max` and `abs`
    /// included) and every operand: an integer value, a `const`, a property, a size
    /// (`length`, `byteLength`, `count`) or a system time or height. An `ifAbsent` operand
    /// is one node, the default it gives included, and a `countPresent` one plus one for
    /// each property it tests.
    /// Refused under full validation only, like `max_property_constraints`. Read by document
    /// type parser generation 3 (protocol version 14) and never reached before.
    pub max_property_constraint_nodes: u16,
    /// Maximum number of distinct `countOf` and `sumOf` totals the `propertyConstraints`
    /// rules of one document type read. Each is a billed read of a count or sum tree on
    /// every create or replace of a document of the type, and on a transfer, a purchase or
    /// a price update judged against a rule reading it, so this bounds the state one
    /// document write reads for its rules. A total two rules read alike counts once. Refused under full validation
    /// only, like `max_property_constraints`. Read by document type parser generation 3
    /// (protocol version 14) and never reached before.
    pub max_property_constraint_aggregates: u16,
    /// Maximum number of named rules one document type's `permissions` may declare. Every
    /// rule granting an action may be evaluated on each document action of the type, so
    /// this and `max_property_constraint_nodes` bound the evaluation one action causes.
    /// Refused under full validation only, by `validate_permissions` 0 (parser generation
    /// 5, protocol version 16); no earlier version reads it.
    pub max_permission_rules_per_document_type: u16,
    /// Maximum number of shared roles a contract may declare in `config.roles`. Refused
    /// under full validation only, by `validate_permissions` 0 (protocol version 16); no
    /// earlier version reads it.
    pub max_contract_roles: u16,
    /// The longest chain of roles a role may be closed through, the role closed directly by
    /// the contract owner counting as 1: a role whose closedness needs a longer chain, or a
    /// cycle, is open. Read by `validate_permissions` 0 (protocol version 16); no earlier
    /// version reads it.
    pub max_role_delegation_depth: u16,
    /// The most steps the contract-wide checks of a contract's roles may take: one per leaf of
    /// a role on every pass over it (reading it, checking it against its source, judging it
    /// with each type naming it, classifying it), and, classifying it open, closed, or closed
    /// relative to a scope, one per role and subject judged, a remembered answer included, one
    /// per property a leaf reads of its source and per generated property looked at to find
    /// them, and one per rule of the source each time its rules are read. A contract over it is
    /// refused. The classifier judges a leaf once, and once more for each scope key every leaf
    /// open globally reads, so a contract takes a small multiple of its leaves; this bounds the
    /// work of every validator for one whose leaves, rules and subjects multiply.
    /// Read by `validate_permissions` 0 (protocol version 16); no earlier version reads it.
    pub max_role_classification_steps: u32,
    /// General wire limit in bytes, checked before decoding. Every transition is held to
    /// 20,480 through protocol version 15. From version 16 the general limit is 65,535.
    pub max_state_transition_size: u64,
    /// Wire limit for a data contract create or update. Equal to the general limit through
    /// protocol version 15, then 112,000 to fit the contract, group fields and signature.
    /// Tenderdash's unversioned `max-tx-bytes` must accommodate both limits.
    pub max_contract_state_transition_size: u64,
    /// Optional per-transition witness limit, counted inside the transition size limit.
    pub max_witness_size: Option<u64>,
    /// Maximum number of batched transitions (document and token transitions counted together)
    /// one batch state transition may carry.
    ///
    /// Through protocol version 15 the cap is one. From protocol version 16 V1 admits
    /// up to ten items, and `process_batch` applies each item separately in wire order
    /// within a single atomic trial. V0 still admits one. The distinction matters because
    /// `BatchTransitionAction::into_high_level_drive_operations` flattens every transition of a
    /// batch into one `Vec<DriveOperation>`, and `apply_drive_operations` turns that vector into
    /// a single GroveDB batch. Within one such batch the ordinary document Add/Update/Delete
    /// conversions are blind to each other: the check that decides whether an index group tree
    /// has become empty and should be removed sees committed state plus only the operations of
    /// its own conversion.
    ///
    /// Two deletes flattened together can each see the other's document and leave an
    /// empty group that still ranks at zero. The ignored cases in Drive's
    /// `batched_group_drain` exercise that shared write path directly. In an atomic batch
    /// the second delete sees the first through the transaction instead. The same ordering
    /// protects counter moves, pool balances and aggregate reads across items.
    ///
    /// Other write paths have their own rules:
    ///
    /// * `Drive::update_contract_keywords_operations` puts N document deletes and M adds in one
    ///   batch over a single shared index group. Up to protocol version 15 the deletes are
    ///   blind. Every batch it actually emits there refills the group it empties, but only
    ///   because its caller skips it outright when the new keyword set is empty, and that skip
    ///   is a shield, not a fix. Called directly with an empty set it does strand the group,
    ///   and the skip leaves the old keyword documents in place, so a contract that clears its
    ///   keywords keeps being found under them. Both halves are pinned by tests; see the call
    ///   site in `update_contract_v1`. From protocol version 16 the deletes know the rest of
    ///   the batch, and an empty set deletes the documents and their group.
    /// * `DocumentOperationType::MultipleDocumentOperationsForSameContractDocumentType` threads
    ///   the accumulated operations through, so document operations in *that* variant do see
    ///   their siblings — which is why the withdrawal paths batch many documents safely. It is
    ///   not a drop-in for batch transitions: it carries no delete variant.
    /// * A batch asks for the random draws of all its creates, each of up to
    ///   `max_random_draw_work_per_document`. Check tx and every block refuse a batch that asks
    ///   for more than `max_random_draw_work_per_block`, which would never fit a block.
    pub max_transitions_in_documents_batch: u16,
    /// Maximum paid multi-item batch rewinds per block, read by
    /// `process_batch` when set to `Some(0)`.
    pub max_paid_rewinds_per_block: Option<u16>,
    /// Maximum distinct terminal keys of a merged batch proof, including the signer.
    pub max_batch_proof_keys: u16,
    /// Maximum encoded GroveDB bytes of a merged batch proof.
    pub max_batch_proof_bytes: u32,
    pub withdrawal_transactions_per_block_limit: u16,
    /// How many queued withdrawals one block reads for pooling, in the queue's order, read by
    /// `pool_withdrawals_into_transactions_queue` 3, which passes over a withdrawal that does
    /// not fit the withdrawal limits and pools the ones behind it, up to
    /// `withdrawal_transactions_per_block_limit`. It has to exceed that limit by at least as
    /// many withdrawals as can never fit at once, or they would hide the ones behind them for
    /// good. The daily limit is never below what one withdrawal may reserve
    /// (`daily_withdrawal_limit` 3; on a chain younger than a day it is the flat limit of
    /// version 1, and a withdrawal above that waits only for the first day-old total), so
    /// only the Core-anchored limit can stay below a withdrawal. Such a withdrawal is larger than `core_credit_pool_unlock_limit_percent` of
    /// Core's credit pool, which backs every queued withdrawal, so fewer than 100 divided by
    /// the percent of them exist at once (6 at 15%). A withdrawal that does not fit only what
    /// is left of a window can fill the rest of what is read; it fits when the window has
    /// passed. `None` for the protocol versions whose pooling stops at the first withdrawal
    /// that does not fit and reads `withdrawal_transactions_per_block_limit` of them.
    pub withdrawal_pooling_candidates_per_block_limit: Option<u16>,
    pub retry_signing_expired_withdrawal_documents_per_block_limit: u16,
    /// Largest withdrawal (in credits), shared by the identity, address and shielded
    /// withdrawal paths: 500 Dash up to protocol version 15, 4000 Dash from `SYSTEM_LIMITS_V6`
    /// (protocol version 16). Up to protocol version 15 it limits the amount a withdrawal
    /// reserves for Core, which from protocol version 14 includes the Core fee, so the output
    /// is below it. From protocol version 16 it limits the output: a withdrawal may reserve it
    /// plus its Core fee (`max_withdrawal_amount_with_core_fee` `Some(0)`, read through
    /// `dpp::withdrawal::max_withdrawal_amount_with_core_fee`).
    ///
    /// Up to protocol version 15 neither withdrawal limit is ever below one withdrawal: the
    /// daily limit by `daily_withdrawal_limit` 2, the Core-anchored limit by its floor
    /// (`core_credit_pool_unlock_limit_floor`). From protocol version 16 the Core-anchored
    /// limit can be, because that floor may not follow it above Core's own: a withdrawal
    /// larger than `core_credit_pool_unlock_limit_percent` of Core's credit pool waits until
    /// the pool has grown, and `pool_withdrawals_into_transactions_queue` 3 pools the
    /// withdrawals behind it meanwhile.
    pub max_withdrawal_amount: u64,
    /// Daily withdrawal limit as a percentage of the total credits Platform held a day ago.
    /// From protocol version 14 Platform pools at most this share of the total credits recorded
    /// at the latest block at least 24 hours before the current one into asset unlock
    /// transactions per 24 hours (`daily_withdrawal_limit` method version 2; the history is
    /// kept by `record_total_credits_history_for_withdrawals`). `None` for the protocol versions
    /// that predate the rule: method version 0 derived the limit from the current total, method
    /// version 1 applied a flat 2000 Dash. Method version 3 (protocol version 16) reads it the
    /// same way, with a floor of what one withdrawal may reserve at the highest Core fee rate.
    /// Versioned: see `daily_withdrawal_limit_percent` in each `SYSTEM_LIMITS_V*`.
    pub daily_withdrawal_limit_percent: Option<u8>,
    /// Allowed drop of Core's credit pool per window, as a percentage of its balance at the
    /// window start, in the Core-anchored withdrawal limit of protocol version 14, read by
    /// `core_credit_pool_unlock_limit` method version 0. Platform pools a withdrawal only while
    /// it also fits this limit, a stricter copy of Core v24's own unlock rule (20%, at least
    /// 2000 Dash), so it does not pool more than Core will mine. `None` for the protocol
    /// versions that predate the Core-anchored limit.
    pub core_credit_pool_unlock_limit_percent: Option<u8>,
    /// Smallest allowed drop (in credits) of Core's credit pool per window in the Core-anchored
    /// withdrawal limit, applied when `core_credit_pool_unlock_limit_percent` of the window start
    /// balance is less; read by `core_credit_pool_unlock_limit` method version 0. Below Core
    /// v24's own 2000 Dash floor, so small pools keep a margin too, and at least
    /// `max_withdrawal_amount` wherever pooling stops at the first queued withdrawal that does
    /// not fit (`pool_withdrawals_into_transactions_queue` 2, protocol versions 14 and 15), so
    /// a queued withdrawal always fits eventually there. From protocol version 16 the largest
    /// withdrawal is above it, and above what Core's own floor could follow; version 3 of the
    /// pooling passes over a withdrawal that does not fit instead. `None` for the protocol
    /// versions that predate the Core-anchored limit.
    pub core_credit_pool_unlock_limit_floor: Option<u64>,
    /// The total credits (in credits) Platform must hold for a large withdrawal to be accepted:
    /// one that reserves more than `core_credit_pool_unlock_limit_floor`, the amount the
    /// Core-anchored limit admits whatever Core's credit pool holds. Read through
    /// `dpp::withdrawal::min_total_credits_for_withdrawal` by
    /// `validate_large_withdrawal_total_credits` in drive-abci, on the identity, the address
    /// and the shielded path alike. 50,000 Dash from `SYSTEM_LIMITS_V6` (protocol version 16),
    /// where the largest withdrawal rises above that floor: `core_credit_pool_unlock_limit_percent`
    /// (15) of it is 7500 Dash, so the largest withdrawal (4000 Dash) still fits the
    /// Core-anchored limit after the pool has lost 23,333 Dash more. A smaller withdrawal is
    /// accepted whatever Platform holds. `None` for the protocol versions whose largest
    /// withdrawal is not above the floor.
    pub large_withdrawal_min_total_credits: Option<u64>,
    /// Core's credit pool window on mainnet, testnet and devnets (`CreditPoolPeriodBlocks` in
    /// Dash Core's chain parameters): how many Core blocks before an asset unlock's block lies
    /// the balance Core v24 measures the unlock limit from. The Core-anchored withdrawal limit
    /// reads its window starts this far back, up to Core's asset unlock validity
    /// (`withdrawal_constants.core_expiration_blocks`) later, so the window must be at least
    /// that long, and recorded balances older than it are pruned. Read through
    /// `core_credit_pool_window_blocks` in dpp. `None` for the protocol versions that predate
    /// the Core-anchored limit.
    pub core_credit_pool_window_blocks: Option<u32>,
    /// Core's credit pool window on regtest, which Dash Core shortens; see
    /// `core_credit_pool_window_blocks`. `None` for the protocol versions that predate the
    /// Core-anchored limit.
    pub regtest_core_credit_pool_window_blocks: Option<u32>,
    /// Minimum net amount (in credits) a withdrawal may send to Core, shared by the
    /// transparent (identity + address) and shielded withdrawal paths. The dust floor that
    /// keeps Core from rejecting the resulting `TxOut`. Versioned: see `min_withdrawal_amount`
    /// in each `SYSTEM_LIMITS_V*`.
    pub min_withdrawal_amount: u64,
    /// Core's dust relay fee rate in duffs per kilobyte, from which the per-output dust
    /// threshold Core's mempool enforces is derived (Core's `GetDustThreshold`: the fee at
    /// this rate of the serialized output plus the input that would spend it, 546 duffs for
    /// a P2PKH output at the default 3000 duffs/kB). From protocol version 14 an expired
    /// withdrawal whose whole amount is below the threshold of its output script is marked
    /// FAILED instead of being re-signed forever (`rebroadcast_expired_withdrawal_documents`
    /// method version 2). From protocol version 15 a withdrawal whose whole amount is below
    /// that threshold also keeps asset unlock payload version 1 when it is pooled
    /// (`build_untied_withdrawal_transactions_from_documents` method version 1), so FAILED only
    /// ever ends a version 1 withdrawal. `None` for the protocol versions that predate the rule.
    pub core_dust_relay_fee_per_kb: Option<u64>,
    /// Maximum Core transaction fee rate, in duffs per byte, accepted for a withdrawal.
    /// `None` preserves the behavior of protocol versions that predate this limit.
    pub max_core_fee_per_byte: Option<u32>,
    /// Maximum number of members a change-control `Group` declared inside a data contract may
    /// have (the groups token change-control rules delegate to). Not to be confused with
    /// contract groups, the identity-owned sets of contracts below.
    pub max_group_member_count: u16,
    /// Maximum number of contract group memberships one data contract create transition may
    /// declare. Contract groups exist from protocol version 14; earlier versions never reach
    /// the check.
    pub max_contract_group_memberships_per_contract: u16,
    /// Maximum number of admins a contract group may name besides its owner.
    pub max_contract_group_admins: u16,
    /// Maximum length, in characters, of a contract group name.
    pub max_contract_group_name_length: u16,
    /// Maximum length, in characters, of a contract group description.
    pub max_contract_group_description_length: u16,
    /// Most keywords a data contract may have. Read by `DataContract::validate_keywords`, which
    /// contract create (`validate_basic_structure` 0) and contract update (`validate_update` 0
    /// and later) run, like the two limits on a keyword's length below.
    pub max_contract_keywords: u16,
    /// Least bytes of UTF-8 a data contract keyword takes.
    pub min_contract_keyword_length: u16,
    /// Most bytes of UTF-8 a data contract keyword takes.
    pub max_contract_keyword_length: u16,
    /// Least length of a data contract description, counted in characters at contract update
    /// (`validate_update` 0 and later) and, from protocol version 16, at contract create, which
    /// counts bytes of UTF-8 before (`DataContract::validate_new_contract_description`). Read by
    /// `DataContract::validate_description`, which both run and which is given the measure.
    pub min_contract_description_length: u16,
    /// Most length of a data contract description, counted as `min_contract_description_length`
    /// is.
    pub max_contract_description_length: u16,
    /// Least credits an identity credit transfer to another identity moves. Read by the
    /// transition's `validate_basic_structure` 0.
    pub min_identity_credit_transfer_amount: u64,
    /// Most keys one identity update may disable. Read by the transition's
    /// `validate_basic_structure` 0.
    pub max_keys_disabled_per_identity_update: u16,
    /// Maximum number of moderator identities a moderated data contract may name
    /// (`DataContractConfigV2::moderation`); the owner counts when it is named, and moderates
    /// without being named. Contract moderation exists from protocol
    /// version 14; read by the contract's `validate_moderation_config` v0 and never reached
    /// before.
    pub max_contract_moderators: u16,
    /// Latest block time, in milliseconds, a contract suspension may run until: 2^53 - 1, the
    /// largest integer JSON and JavaScript numbers hold exactly, which is how `until` travels
    /// to clients. Read by the `ContractUserModeration` basic structure validation v0
    /// (protocol version 14) and never reached before.
    pub max_contract_suspension_until: u64,
    /// Maximum length, in bytes of UTF-8, of the text of the reason a ban, a suspension, a
    /// warning or a moderator's document deletion carries (`ContractModerationReason::text`). Read by the `ContractUserModeration` basic
    /// structure validation v0 (protocol version 14) and never reached before.
    pub max_contract_moderation_reason_length: u16,
    /// The largest fixed minimum voting power a yes/no vote poll may require, read by
    /// `YesNoVotePoll::validate_parameters` (protocol version 15).
    pub max_yes_no_vote_poll_minimum_voting_power: u32,
    /// The largest share of the total voting power, in percent, a yes/no vote poll's minimum may
    /// require, read by `YesNoVotePoll::validate_parameters` (protocol version 15).
    pub max_yes_no_vote_poll_minimum_voting_power_percent_of_total: u8,
    /// The longest a yes/no vote poll may run, in milliseconds from the block that opens it to
    /// its end date: four weeks, the longest election window a contract may declare. Read by
    /// `Drive::open_yes_no_vote_poll` (protocol version 15).
    pub max_yes_no_vote_poll_duration_ms: u64,
    /// The shortest a yes/no vote poll may run, in milliseconds from the block that opens it to
    /// its end date: one week, so masternode operators have time to see a poll before it
    /// closes. Read by `YesNoVotePoll::end_date_window` (protocol version 15), which the
    /// decision proposal create validation and the poll opener share.
    pub min_yes_no_vote_poll_duration_ms: u64,
    /// The smallest pass threshold a yes/no vote poll may set, in percent: a poll passes when
    /// yes is more than `supermajority_numerator / supermajority_denominator` of yes plus no,
    /// and that fraction may not be below this. 50 is a simple majority, so a poll cannot pass
    /// with fewer yes than no. Read by `YesNoVotePoll::validate_parameters` (protocol version
    /// 15).
    pub min_yes_no_vote_poll_supermajority_percent: u8,
    /// The voting power a regular masternode's yes/no vote carries, and what it adds to the
    /// masternode list total a share minimum is measured against. Read by masternode vote
    /// `transform_into_action` v1 and `check_for_ended_vote_polls` v1 (protocol version 15).
    pub yes_no_vote_poll_masternode_vote_strength: u8,
    /// The voting power an evonode's yes/no vote carries, and what it adds to the masternode
    /// list total a share minimum is measured against. Read by masternode vote
    /// `transform_into_action` v1 and `check_for_ended_vote_polls` v1 (protocol version 15).
    pub yes_no_vote_poll_evonode_vote_strength: u8,
    /// The shares of the evonodes that pause the feature an emergency switch gates, in rising
    /// order, each with how long it pauses. A tier fires once per switch: the first block in
    /// which the flipped share reaches it. Read by `EmergencySwitchStatus::advance` 0 (protocol
    /// version 16); no switch exists before that, so nothing reads it there.
    pub emergency_switch_pause_tiers: [EmergencySwitchPauseTier; 3],
    /// The share of the evonodes that turns the feature an emergency switch gates off for good,
    /// as a fraction. Read by `EmergencySwitchStatus::advance` 0 (protocol version 16).
    pub emergency_switch_off_share_numerator: u32,
    /// The denominator of the share that turns a gated feature off.
    pub emergency_switch_off_share_denominator: u32,
    /// How many times an evonode may change its flip of one emergency switch, its first flip
    /// included: the votes are free, so this bounds them. Read by masternode vote
    /// `transform_into_action` 2 (protocol version 16).
    pub max_emergency_switch_flip_changes_per_evonode: u16,
    /// Maximum number of warnings one identity may carry on a contract's warning list at a
    /// time: a warn that would exceed it is refused until the warnings are cleared. Read by
    /// the `ContractUserModeration` state validation v0 (protocol version 14) and never
    /// reached before.
    pub max_contract_warnings_per_identity: u16,
    /// Maximum number of documents a contract moderation reason may cite
    /// (`ContractModerationReason::documents`). Read by the reason's validation (protocol
    /// version 14) and never reached before.
    pub max_contract_moderation_reason_documents: u16,
    /// Shortest join window and vote window, in seconds, an elected moderation team
    /// declaration (`ContractModerators::Elected`) may set on mainnet: one day. Every other
    /// network has no floor, a window of 0 included, so test elections resolve at once. Read
    /// by the contract's `validate_moderation_config` v0 (protocol version 14) and never
    /// reached before.
    pub min_mainnet_contract_moderation_election_window_seconds: u32,
    /// Longest join window and vote window, in seconds, such a declaration may set: four
    /// weeks.
    pub max_contract_moderation_election_window_seconds: u32,
    /// Shortest challenge cool-down, in seconds, such a declaration may set: two weeks. The
    /// cool-down is how long a seated team is safe from a challenge after a seat change.
    pub min_contract_moderation_challenge_cool_down_seconds: u32,
    /// Longest challenge cool-down, in seconds, such a declaration may set: three years.
    pub max_contract_moderation_challenge_cool_down_seconds: u32,
    /// How long after a moderator's deletion of a document, in milliseconds of block time,
    /// the contract's moderators may restore it (`ContractUserModeration`'s `RestoreDocument`
    /// action): a week. Read by the `ContractUserModeration` state validation v0 (protocol
    /// version 14) and never reached before.
    pub contract_document_restore_window_ms: u64,
    /// Most members an elected moderation declaration may let a seated team's leader add
    /// after the election (`maxAddedModerators`). Read by the declaration's validation
    /// (protocol version 14) and never reached before.
    pub max_contract_moderation_added_moderators: u16,
    /// Most members a moderation charter elects beside its leader: the `maxItems` of the
    /// moderation charters contract's `electedCharter.members`, which must stay equal to it.
    /// With the leader and the members an elected declaration lets the leader add
    /// (`maxAddedModerators`), it bounds how many members of a seated team a document type's
    /// `moderatorAbilities.deleteSettled` may require to approve the deletion of a settled
    /// document. Refused under full validation only, so a stored contract stays readable if it
    /// ever shrinks. Read by the document type parser (protocol version 14) and never reached
    /// before.
    pub max_moderation_charter_elected_members: u16,
    /// Most contenders one contested document resource vote poll accepts: a document that
    /// would add one more is refused. The end of a poll tallies, and cleans up, every
    /// contender in one block, so this bounds that work; `maximum_contenders_to_consider`
    /// must stay at least this where it is read. Read by the contested document create
    /// state validation v2 (protocol version 14) and never reached before.
    pub max_contenders_per_contest: u16,
    // This the max redemption cycles we can process if we don't use a constant distribution
    // For a constant perpetual distribution this is very cheap since it's just a multiplication
    // For other distributions we much calculate at each cycle the rewards, so we don't want to
    // do this that much
    pub max_token_redemption_cycles: u32,
    /// Most finalized epochs one `EvonodesByParticipation` perpetual distribution claim reads
    /// to weigh the claimant's participation, unless one cycle of the distribution spans more
    /// epochs, in which case the claim reads that one whole cycle. The claim pays only through
    /// the last whole cycle it read, so an evonode further behind is paid over several claims.
    /// Read by `evonode_participation_rewards` v1 (protocol version 14); 100 in every table,
    /// the bound the read was held to before (`drive_abci.query.max_returned_elements`), which
    /// v0 keeps reading.
    pub max_evonode_reward_claim_epochs: u16,
    pub max_shielded_transition_actions: u16,
    /// Bytes the Halo 2 proof and the action itself add to a serialized shielded transition
    /// for each Orchard action. Measured on the serialized transitions: every extra action of
    /// a spend or `ShieldFromAssetLock` transition adds exactly this much (2 actions 8,189 B,
    /// 3 actions 10,870 B, 6 actions 18,913 B for a transfer). Read only by the client-side
    /// bounds in `dpp::shielded::max_actions_per_transition`, never by consensus: 2,681 in
    /// every table.
    pub shielded_action_wire_size: u64,
    /// Bytes of a serialized shielded transition that do not depend on its action count: the
    /// proof base, the anchor, the binding signature and the transition's own fields. Measured
    /// for 2 actions: transfer 2,827 B, unshield 2,848 B, withdrawal with a P2PKH script
    /// 2,855 B, identity top-up 2,859 B, `ShieldFromAssetLock` 2,932 B (6 actions: 19,018 B).
    /// The value is the largest of these rounded up, so it holds for every kind and leaves
    /// room for a longer Core script. Read only by the client-side bounds in
    /// `dpp::shielded::max_actions_per_transition`, never by consensus: 3,000 in every table.
    pub shielded_transition_fixed_wire_size: u64,
    /// Highest `minimumPoolNotesForOutgoing` a token's configuration may set. The threshold
    /// refuses outflows from the token's shielded pool while the pool holds fewer notes, so
    /// without an upper bound an issuer could set one no pool ever reaches and strand every
    /// holder's shielded balance, irreversibly on a readonly contract. Read by the token
    /// configuration validation of contract create and update and by `TokenConfigUpdate`
    /// (protocol version 14), which never reach it before.
    pub max_token_pool_notes_for_outgoing: u64,
    /// Maximum overlap factor (`range / step`) a `timeRange` index transform
    /// may declare, enforced at contract registration.
    ///
    /// The overlap factor is the number of buckets that contain any given
    /// timestamp — i.e. the write amplification of the index: every document
    /// insert, delete, and (on a bucket-set change) update fans out into that
    /// many index entries. The bound of 24 covers the natural worst case, a
    /// day-long window sliding hourly, without letting a contract buy a
    /// 256-entry fan-out per document.
    ///
    /// `None` preserves the behavior of protocol versions that predate
    /// time-range indexes (nothing to bound: the `timeRange` keyword does not
    /// parse there).
    pub max_time_range_overlap_factor: Option<u64>,
    /// Maximum time-to-live (in seconds) a `timeRange` index transform may
    /// declare, enforced at contract registration.
    ///
    /// The cap is what makes the TTL fee model safe: entries under a TTL'd
    /// index bill their bytes as processing (the ephemeral-bytes rate)
    /// instead of storage, and a flat rate is only an honest price while
    /// the lifetime it covers is bounded. One week in V4.
    /// See `book/src/drive/time-range-ttl.md`.
    ///
    /// `None` preserves the behavior of protocol versions that predate the
    /// `ttl` key (nothing to bound: the key does not parse there).
    pub max_time_range_ttl_seconds: Option<u64>,
    /// Minimum per-write drainage budget for a TTL'd time-range grid.
    /// Drive raises this floor to twice the maximum trees one document
    /// can create in the grid's merged index structure, times its overlap
    /// factor. This gives cleanup capacity above the tree creation rate,
    /// including shared grids and deep suffixes. Each drop is O(1).
    /// `None` disables cleanup inside writes: on versions predating the `ttl` key, and
    /// from protocol version 16, where the block end removes expired windows instead
    /// (`max_time_range_ttl_drops_per_block`).
    pub min_time_range_ttl_drop_operations_per_write: Option<u16>,
    /// The most work the block end spends on the expired windows of `timeRange` indexes
    /// with a `ttl`, after the block's state transitions (`drain_expired_time_range_windows`
    /// v0, protocol version 16): each tree it drops counts 1, and so does each entry of
    /// the queue of windows it removes. What is left waits for the next block, oldest
    /// first. Every tree and entry created from protocol version 16 prepaid its removal
    /// (`FeeTimeRangeTtlVersion`). A drain also takes the expired trees of its grid made
    /// before that version, which prepaid nothing, so the limit bounds that unpaid work
    /// too, and with it a block's time.
    ///
    /// `None` on protocol versions where the event does not run: those predating the `ttl`
    /// key, and 14 and 15, which remove expired windows inside writes.
    pub max_time_range_ttl_drops_per_block: Option<u16>,
    /// What takes the place of `max_time_range_ttl_drops_per_block` in a block whose oldest expired
    /// window is late by more than `late_time_range_ttl_window_ms`. It is more than all that blocks
    /// can create on the average, so what is late is caught up with. `None` before protocol
    /// version 18, whose blocks all drop equally many.
    pub max_time_range_ttl_drops_per_late_block: Option<u16>,
    /// How long after its time an expired window is late, see
    /// `max_time_range_ttl_drops_per_late_block`.
    pub late_time_range_ttl_window_ms: Option<u64>,
    /// How many contracts the end of a block loads at most for entries of the queue of time range
    /// windows that do not say how long their grid keeps its windows, which only those from before
    /// protocol version 18 lack. The entries of further contracts wait for the next block. Read by
    /// `drain_due_time_range_windows` 1; `None` before protocol version 18, where every entry loads
    /// its contract.
    pub max_time_range_ttl_contract_loads_per_block: Option<u16>,
    /// The most trees and entries of the queue of windows that one state transition may create under
    /// `timeRange` indexes with a `ttl`, by what its document types allow. No single document can
    /// create more, so this only keeps a batch from creating many times as much. `None` before
    /// protocol version 18.
    pub max_expiring_trees_per_transition: Option<u32>,
    /// The most of those trees and entries that a state transition may create to run in every block
    /// which has room for a long one. One that creates more runs only in each fourth of these blocks,
    /// so that late blocks can remove as much as comes. `None` before protocol version 18.
    pub max_expiring_trees_in_each_long_turn: Option<u32>,
    /// Minimum time to live, in seconds, a document type may declare with its `ttl`
    /// keyword, enforced when a contract is registered or updated (full validation only,
    /// like `max_document_ttl_seconds`). A document the cleanup deletes before its writer
    /// has fetched the proof of its create would fail that proof's verification (it proves
    /// the document present); the floor keeps every document well past that point. Read by
    /// document type parser generation 3 (protocol version 14).
    ///
    /// `None` preserves the behavior of protocol versions that predate the keyword.
    pub min_document_ttl_seconds: Option<u32>,
    /// Maximum time to live, in seconds, a document type may declare with its `ttl`
    /// keyword, enforced when a contract is registered or updated (full validation only,
    /// like `max_typed_array_items`). Documents of a type with a `ttl` are deleted by the
    /// platform once `$createdAt + ttl` has passed; the cap bounds how long the flagless,
    /// prepaid storage of such a document can live, which is what the per-period price of
    /// the fee schedule's `document_ttl` group is calibrated for. Read by document type
    /// parser generation 3 (protocol version 14), the only generation that parses `ttl`.
    ///
    /// `None` preserves the behavior of protocol versions that predate the keyword
    /// (nothing to bound: it does not parse there).
    pub max_document_ttl_seconds: Option<u32>,
    /// Maximum number of expired documents the platform deletes in one block, after the
    /// block's state transitions (`expire_documents` v0). Expirations beyond it wait for
    /// the next block, oldest first. Bounds the unbilled work the cleanup adds to a block.
    ///
    /// 0 on protocol versions that predate document expiry, where the event does not run
    /// (`expire_documents` is `None` in their method tables).
    pub max_document_expirations_per_block: u16,
    /// The most work the document expiry cleanup does in one block, beside
    /// `max_document_expirations_per_block`: each deleted document weighs 1 plus the weighted
    /// index levels of its type (every index counts its properties, times the overlapping
    /// windows of a `timeRange` or `integerRange` index, an index naming a typed array its
    /// levels from the array on once per element `maxItems` allows), the measure its prepaid
    /// deletion fee is sized by. From protocol version 18 on it weighs only the levels that it can
    /// have with its own values.
    /// The cleanup stops before a document that would pass it, except the block's first, so
    /// the backlog always drains.
    ///
    /// From protocol version 18 on it is also the most that the documents of one state transition
    /// that expire may weigh together, if there are several.
    ///
    /// 0 on protocol versions that predate document expiry, where the event does not run.
    pub max_document_expiration_weight_per_block: u32,
    /// The most that one document of a type with a `ttl` may weigh when a block deletes it, counted as
    /// `max_document_expiration_weight_per_block` does and with all the index levels that its type
    /// allows. Enforced when a contract is registered, and for the types that an update adds. A type
    /// that a contract has already keeps its indexes and its `ttl`, and may weigh more.
    ///
    /// `None` before protocol version 18.
    pub max_document_expiration_weight_per_document: Option<u32>,
    /// The largest magnitude a summed property may admit on a document type with a
    /// contested index, enforced when a contract is registered or updated (full validation
    /// only, like `max_document_ttl_seconds`): the property's schema must declare a
    /// `maximum` of at most this and a `minimum` of at least its negation. The end of a
    /// contest writes the winner's document into the type's sums with no transition to
    /// refuse, so the values must be small enough that the sums stay in `i64`: with every
    /// value this small, a sum of fewer than 2^36 documents does. Read by document type
    /// parser generation 3 (protocol version 14).
    ///
    /// `None` preserves the behavior of protocol versions whose parsers do not read it.
    pub max_contested_summed_value_magnitude: Option<u64>,
    /// The largest magnitude a summed property whose values may be negative may admit on a
    /// document type with a `ttl`, enforced when a contract is registered or updated (full
    /// validation only, like `max_document_ttl_seconds`): unless the property's schema
    /// declares a `minimum` of at least 0, it must declare a `maximum` of at most this and a
    /// `minimum` of at least its negation. The platform deletes expired documents at the end
    /// of a block with no transition to refuse, and removing a negative value raises every
    /// sum it was in, so the values must be small enough that the sums stay in `i64`: with
    /// every value this small, a sum of fewer than 2^36 documents does. Removing values that
    /// are never negative only lowers sums. Read by document type parser generation 3
    /// (protocol version 14).
    ///
    /// `None` preserves the behavior of protocol versions whose parsers do not read it.
    pub max_expiring_signed_summed_value_magnitude: Option<u64>,
    /// The largest magnitude a summed property may admit on a document type that keeps no
    /// total a write can be checked against, enforced when a contract is registered or updated
    /// (full validation only, like `max_contested_summed_value_magnitude`): unless the
    /// property's schema declares a `maximum` of at most this and a `minimum` of at least its
    /// negation, it must declare a `minimum` of at least 0 and the type must keep the total of
    /// the property over all its documents (`documentsSummable` or `documentsAverageable`).
    /// With every value this small, a sum of fewer than 2^36 documents stays in `i64`. With
    /// values that are never negative, no sum of the type exceeds the type's total times the
    /// entries one document adds to an index, so state validation holds every sum in `i64` by
    /// reading that one total before a create or a replace. Read by the document type parser
    /// from generation 3 on and by the document create and replace state validation of
    /// protocol version 15.
    ///
    /// `None` preserves the behavior of protocol versions that do not read it.
    pub max_summed_value_magnitude_without_type_total: Option<u64>,
    /// The largest magnitude a summed property may declare for its document type to keep its
    /// sums in 64 bits. A type whose summed property declares a `maximum` of at most this and a
    /// `minimum` of at least its negation keeps every sum in the trees with an `i64` total,
    /// where a sum of fewer than 2^36 documents cannot leave the range. Any other summed
    /// property, one that declares no bound included, has its type keep every sum in the trees
    /// with an `i128` total, which no number of `i64` values can leave. Read by the document
    /// type parser from generation 3 on, which records the outcome on the type
    /// (`DocumentTypeV2Getters::uses_big_sums`) and on its index levels
    /// (`IndexLevelTypeInfo::big_sums`).
    ///
    /// `None` keeps every sum in 64 bits, as the protocol versions that do not read it do.
    pub max_summed_value_magnitude_in_64_bit_sums: Option<u64>,
    /// The highest `maxItems` a typed array may declare when an index keys the document by
    /// its elements, enforced when a contract is registered or updated (full validation only,
    /// like `max_typed_array_items`). Each distinct element is one index entry, so this is the
    /// write amplification one index takes from the array. Read by document type parser
    /// generation 3 (protocol version 14).
    ///
    /// `None` preserves the behavior of protocol versions whose parsers refuse an index on a
    /// typed array.
    pub max_indexed_array_items: Option<u16>,
    /// The highest `maxItems` of an indexed typed array when the same index also groups
    /// documents into `timeRange` or `integerRange` windows: the document is entered once per
    /// window and element, so the array is held lower than `max_indexed_array_items`. Same
    /// enforcement and generation as `max_indexed_array_items`.
    ///
    /// `None` preserves the behavior of protocol versions whose parsers refuse an index on a
    /// typed array.
    pub max_windowed_indexed_array_items: Option<u16>,
    /// The most index entries one document of a type with an indexed typed array can write
    /// across all of the type's indexes: an index counts 1, times the windows of a
    /// `timeRange` or `integerRange` grid, times the `maxItems` of its typed array. Enforced
    /// when a contract is registered or updated (full validation only), on document types with
    /// an indexed typed array: a type without one writes at most 10 indexes of 24 windows, 240
    /// entries. Same generation as `max_indexed_array_items`.
    ///
    /// `None` preserves the behavior of protocol versions whose parsers refuse an index on a
    /// typed array.
    pub max_index_entries_per_document: Option<u16>,
    /// The most documents a create reads for a `refersTo` `chooseFirst`, the competitors of
    /// the commitment its `findBy` found: the documents of the referenced type holding the found
    /// commitment's value at `among`, read in the order its `by` lists through the type's index
    /// over that property and the ordered properties, in one query, as far as the found
    /// commitment. The create is refused at the first valid one before the found commitment,
    /// and stands when none of the first this many is one, so documents that are no valid
    /// competitor can make a create cost more, never refuse it. `findBy` finds through a
    /// unique index over the referenced type's `$ownerId` and `among`, so each of them is
    /// another identity's, and ordering this many before a valid commitment takes this many
    /// identities. Read by
    /// document reference validation 0 (protocol version 14); the earlier tables carry the
    /// same number, which nothing reads there.
    pub max_choose_first_candidates: u16,
    /// How many key moves the rewrite of unsigned integer index value keys on the first block
    /// of protocol version 14 (`Drive::rekey_unsigned_integer_index_values`) gathers into one
    /// GroveDB batch, across trees and contracts, and how many keys it reads in one page: one
    /// batch per moved key, or per tree with moved keys, would propagate to the root once per
    /// key or tree. Two values that trade keys always move in the same batch, so a batch can
    /// hold one move more, and a batch is applied early when a tree is to move its own keys
    /// while it holds moves below them. Part of what that block writes, since the batch
    /// boundaries shape the Merk trees holding the moved keys.
    ///
    /// `None` in the tables of protocol versions that never run the rewrite.
    pub max_rekey_batch_moves: Option<u32>,
    /// How many GroveDB operations the move of retained document histories to the composite-key
    /// layout on the first block of protocol version 15
    /// (`Drive::migrate_document_history_storage`) gathers before it applies them, across
    /// documents, types and contracts: one batch per document would propagate to the root once
    /// per document. A document's operations are never split, so a batch holds at most one
    /// document's operations more. Part of what that block writes, since the batch boundaries
    /// shape the Merk trees the documents' keys are deleted from and inserted into.
    ///
    /// It also bounds the block's stack: a batch deletes the keys of up to about a sixth of
    /// this many documents from a type's primary-key tree, and Merk's batch delete recurses
    /// about once per key it removes from a tree. 500 operations stay under 512 KiB of stack
    /// for a type of 32,000 documents; 10,000 need more than 2 MiB.
    ///
    /// `None` in the tables of protocol versions before 15, which never run the migration; every
    /// table from protocol version 15 on sets it.
    pub max_history_migration_batch_operations: Option<u32>,
    /// Most keys a `P2pqsh` platform address may be the hash of: a witness that spends from
    /// one lists every key of the set, and one listing more is refused. Read by
    /// `AddressKeySet::new` from protocol version 16; `None` in the earlier tables,
    /// where no such address or witness decodes.
    pub max_p2pqsh_keys: Option<u8>,
    /// Longest a temporary classical key may last, in milliseconds: the furthest its expiry
    /// may be from the time of the block that adds the key, or of the block that moves the
    /// expiry later. A temporary classical key is an ECDSA_P384 key that may be added only
    /// because it has an expiry (`IdentityPublicKeyInCreation::is_temporary_classical_key`);
    /// an ECDSA_SECP256K1 key may be added without one and is not. The bound is what makes such a key temporary: a quantum
    /// computer has at most this long to break it from the block that last set its expiry.
    /// Read by `validate_identity_public_keys_limits` 1 and by the key limits update
    /// transformation 1, from protocol version 16; `None` in the earlier tables, where any
    /// expiry after the block time is accepted.
    pub max_temporary_classical_key_lifetime_ms: Option<u64>,
    /// Most credits a temporary classical key may be given as its total budget, when it is
    /// added and when a key limits update raises the budget. Such a key must carry a budget,
    /// so this bounds what whoever breaks the key can take from its identity. Read by key
    /// structure validation 2 and by the key limits update transformation 1, from protocol
    /// version 16; `None` in the earlier tables, where a budget is optional and has no
    /// maximum.
    pub max_temporary_classical_key_budget: Option<u64>,
    /// Most bytes of text the platform writes into one document on arrival: the values of
    /// the `generatedFrom` string properties a create, a replace or an indexOnly delete leaves
    /// out, added up as UTF-8 bytes before any of them is written. A value counts as the
    /// longer of itself and the text it is generated from, since generating it reads all of
    /// that text, so this holds the work of generating as well. What a document sends is held
    /// to the transition's size, and this holds what the platform adds to it. A value the
    /// document sends itself is not counted. Read by `fill_generated_properties` 1, from
    /// protocol version 16; `None` in the earlier tables, where generation 0 writes every
    /// left-out value.
    pub max_document_generated_bytes: Option<u32>,
    /// The most work the random draws a block asks for may take, summed over the documents of
    /// drawing types it creates (`DocumentTypeBasicMethods::random_draw_work`: the values drawn
    /// and the index entries they move). The next block pays for it in time, before anything
    /// else it does. A proposer leaves a create that does not fit for a later block, and a
    /// validator refuses a block holding one. Read by `process_raw_state_transitions` from
    /// protocol version 17; `None` in the earlier tables, where no type draws a value.
    pub max_random_draw_work_per_block: Option<u32>,
    /// The most of that work one document may take, held at registration (full validation
    /// only) well under `max_random_draw_work_per_block`, so that every create of a drawing
    /// type fits a block (see `max_transitions_in_documents_batch` for batches of several). `None` in the tables of protocol versions before 17.
    pub max_random_draw_work_per_document: Option<u32>,
    /// Most different contracts the references of one document write read. A referenced
    /// contract is read from state and built, once for a write however many of its references
    /// name it. A write whose references reach one contract more is refused. Registration
    /// holds a document type to the same number of other contracts named by its references and
    /// by the roles its permission rules name. Read by the batch
    /// `document_reference_validation` 2 and by `validate_other_contracts_named` 0, from
    /// protocol version 16; `None` in the earlier tables, which select neither.
    pub max_referenced_contracts_per_document: Option<u16>,
    /// Most shares of its owner fee pot a contract may declare (`config.feeShares.total`): a
    /// declaration's `total` is from 1 to this. Read by `validate_fee_shares` 0, which no
    /// protocol version selects yet; every table holds the same value.
    pub max_contract_fee_shares: u32,
    /// Most allocations a contract's fee shares declaration may hand its shares out in
    /// (`config.feeShares.allocations`), each to a different identity. Read by
    /// `validate_fee_shares` 0, which no protocol version selects yet; every table holds the
    /// same value.
    pub max_contract_fee_share_allocations: u16,
}

#[cfg(test)]
mod tests {
    use crate::version::protocol_version::PLATFORM_VERSIONS;
    use crate::version::{PlatformVersion, LATEST_VERSION};

    /// Historical blocks must replay with the single-item path. Protocol version 16
    /// is the first to admit multi-item batches and to execute each item separately.
    #[test]
    fn should_preserve_the_documents_batch_activation_boundary() {
        // The loop below only inspects what the registry holds, so the registry
        // has to be known complete first. `LATEST_VERSION` is declared
        // independently of `PLATFORM_VERSIONS`, which is what makes it a usable
        // reference point: a version that is declared but never added to the
        // registry leaves the count short and fails here, and so does a registry
        // that loses entries. Deriving the expectation from the registry itself
        // — `PlatformVersion::latest()` is `PLATFORM_VERSIONS.last()` — would
        // pass in both cases.
        assert_eq!(
            PLATFORM_VERSIONS.len(),
            LATEST_VERSION as usize,
            "the protocol version registry does not hold every declared version, so the cap \
             would go unchecked on the ones it is missing"
        );
        for (index, version) in PLATFORM_VERSIONS.iter().enumerate() {
            let protocol = version.protocol_version;
            assert_eq!(protocol as usize, index + 1);
            let limits = &version.system_limits;
            let processing = &version.drive_abci.methods.state_transition_processing;
            if protocol <= 15 {
                assert_eq!(limits.max_transitions_in_documents_batch, 1, "PV{protocol}");
                assert_eq!(processing.process_batch, None, "PV{protocol}");
                assert_eq!(limits.max_paid_rewinds_per_block, None, "PV{protocol}");
            } else if protocol == 16 {
                assert_eq!(limits.max_transitions_in_documents_batch, 10);
                assert_eq!(processing.process_batch, Some(0));
                assert_eq!(limits.max_paid_rewinds_per_block, Some(4));
                assert_eq!(
                    version.drive.methods.prove.prove_batch_state_transition,
                    Some(0)
                );
            }
        }
    }

    /// Admission and execution must agree. The executor requires ordered nonces,
    /// a funded refusal, a rewind budget, fee settlement and a merged state proof.
    #[test]
    fn should_select_multi_item_batch_rules_together() {
        for version in PLATFORM_VERSIONS {
            let protocol = version.protocol_version;
            let limits = &version.system_limits;
            let processing = &version.drive_abci.methods.state_transition_processing;
            let multi_item = limits.max_transitions_in_documents_batch > 1;
            assert_eq!(
                processing.process_batch.is_some(),
                multi_item,
                "PV{protocol}"
            );
            if !multi_item {
                continue;
            }
            let validation = &version
                .drive_abci
                .validation_and_processing
                .state_transitions
                .batch_state_transition;
            let structure = version
                .dpp
                .state_transitions
                .documents
                .documents_batch_transition
                .validation
                .validate_base_structure;
            let proof = version.drive.methods.prove.prove_batch_state_transition;
            assert!(limits.max_paid_rewinds_per_block.is_some(), "PV{protocol}");
            assert!(proof.is_some(), "PV{protocol}");
            assert!(structure >= 1, "PV{protocol}");
            assert_eq!(
                validation.identity_minimum_balance_pre_check, 2,
                "PV{protocol}"
            );
            assert!(validation.revision >= 1, "PV{protocol}");
            assert!(
                processing.process_raw_state_transitions >= 1,
                "PV{protocol}"
            );
            assert!(
                version.drive_abci.methods.engine.check_tx >= 1,
                "PV{protocol}"
            );
            assert!(processing.validate_fees_of_event >= 2, "PV{protocol}");
            assert!(processing.execute_event >= 3, "PV{protocol}");
        }
    }

    /// Exercise every default upgrade fixture without initializing the shared mock registry.
    #[cfg(feature = "mock-versions")]
    #[test]
    fn should_keep_mock_platform_versions_at_one_item_without_a_batch_executor() {
        use crate::version::protocol_version::DEFAULT_PLATFORM_TEST_VERSIONS;

        let versions = DEFAULT_PLATFORM_TEST_VERSIONS;
        assert!(
            !versions.is_empty(),
            "the mock version registry is empty; this test would assert nothing"
        );
        for platform_version in versions {
            let limit = platform_version
                .system_limits
                .max_transitions_in_documents_batch;
            let processing = &platform_version
                .drive_abci
                .methods
                .state_transition_processing;
            assert_eq!(
                limit > 1,
                processing.process_batch.is_some(),
                "mock protocol version {}",
                platform_version.protocol_version
            );
        }
    }

    #[test]
    fn document_value_depth_limit_starts_at_protocol_version_13() {
        // v12 is already active on live networks, so the limit must not apply there.
        assert_eq!(
            PlatformVersion::get(12)
                .expect("protocol version 12 should exist")
                .system_limits
                .max_document_value_depth,
            None
        );
        assert_eq!(
            PlatformVersion::get(13)
                .expect("protocol version 13 should exist")
                .system_limits
                .max_document_value_depth,
            Some(256)
        );
    }

    /// The checks that bound a temporary classical key read both limits, and a table that
    /// selects one of them without the limits would fail every transition it reaches with an
    /// internal error. They come together: the key structure check that bounds the budget, the
    /// limits check that bounds the expiry, and the key limits update that keeps both.
    #[test]
    fn should_set_the_temporary_classical_key_limits_wherever_their_checks_are_selected() {
        for platform_version in PLATFORM_VERSIONS {
            let limits = &platform_version.system_limits;
            let state_transitions = &platform_version
                .drive_abci
                .validation_and_processing
                .state_transitions;
            let key_limits_update = &state_transitions.identity_key_limits_update_state_transition;
            let selected = [
                platform_version
                    .dpp
                    .state_transition_method_versions
                    .public_key_in_creation_methods
                    .validate_identity_public_keys_structure
                    >= 2,
                state_transitions
                    .common_validation_methods
                    .validate_identity_public_keys_limits
                    >= Some(1),
                key_limits_update.state >= 1,
                key_limits_update.transform_into_action >= 1,
            ];
            let has_limits = [
                limits.max_temporary_classical_key_lifetime_ms.is_some(),
                limits.max_temporary_classical_key_budget.is_some(),
            ];
            let bounded = selected[0];
            assert!(
                selected.iter().all(|check| *check == bounded)
                    && has_limits.iter().all(|has_limit| *has_limit == bounded),
                "protocol version {}: checks selected {selected:?}, limits set {has_limits:?}",
                platform_version.protocol_version
            );
        }
    }

    /// The generations holding a document write and a document type to a number of referenced
    /// contracts read it from the limits, and hold them to nothing without it. They come
    /// together.
    #[test]
    fn should_set_the_referenced_contracts_limit_wherever_its_checks_are_selected() {
        for platform_version in PLATFORM_VERSIONS {
            let limited = platform_version
                .system_limits
                .max_referenced_contracts_per_document
                .is_some();
            let write_check = platform_version
                .drive_abci
                .validation_and_processing
                .state_transitions
                .batch_state_transition
                .document_reference_validation
                >= 2;
            let registration_check = platform_version
                .dpp
                .contract_versions
                .methods
                .validate_other_contracts_named
                .is_some();
            let version = platform_version.protocol_version;
            assert_eq!(write_check, limited, "protocol version {version}");
            assert_eq!(registration_check, limited, "protocol version {version}");
        }
    }

    /// The arrival fill of generation 1 reads the limit on what it writes, and a table that
    /// selects it without the limit would fail every document write on a type with a generated
    /// property with an internal error. They come together.
    #[test]
    fn should_set_the_generated_bytes_limit_wherever_the_limited_fill_is_selected() {
        for platform_version in PLATFORM_VERSIONS {
            let limited_fill = platform_version
                .dpp
                .contract_versions
                .document_type_versions
                .methods
                .fill_generated_properties
                >= Some(1);
            assert_eq!(
                platform_version
                    .system_limits
                    .max_document_generated_bytes
                    .is_some(),
                limited_fill,
                "protocol version {}",
                platform_version.protocol_version
            );
        }
    }

    /// An emergency switch's pause tiers fire in the order of the table, each spending the ones
    /// before it (`EmergencySwitchStatus::advance` 0 stops at the first tier the share has not
    /// reached), so their shares must rise, and the off share must be above all of them: a tier
    /// out of order would never fire, and an off share below a tier would make that tier dead.
    #[test]
    fn should_keep_the_emergency_switch_shares_rising_up_to_the_off_share() {
        for platform_version in PLATFORM_VERSIONS {
            let limits = &platform_version.system_limits;
            let mut shares: Vec<(u64, u64)> = limits
                .emergency_switch_pause_tiers
                .iter()
                .map(|tier| (tier.share_numerator as u64, tier.share_denominator as u64))
                .collect();
            shares.push((
                limits.emergency_switch_off_share_numerator as u64,
                limits.emergency_switch_off_share_denominator as u64,
            ));
            for (numerator, denominator) in &shares {
                assert!(*denominator > 0 && numerator <= denominator);
                assert!(
                    *numerator > 0,
                    "a share of zero would fire with no flip at all"
                );
            }
            for pair in shares.windows(2) {
                let ((lower_n, lower_d), (higher_n, higher_d)) = (pair[0], pair[1]);
                assert!(
                    lower_n * higher_d < higher_n * lower_d,
                    "protocol version {}: the emergency switch share {}/{} does not rise to {}/{}",
                    platform_version.protocol_version,
                    lower_n,
                    lower_d,
                    higher_n,
                    higher_d
                );
            }
        }
    }

    /// The Core-anchored withdrawal limit never drops below its floor. Where pooling stops at
    /// the first queued withdrawal that does not fit (`pool_withdrawals_into_transactions_queue`
    /// 0 to 2), a floor below one maximal withdrawal would let a maximal withdrawal wait
    /// forever on a small credit pool, with everything queued behind it. Version 3 passes over
    /// such a withdrawal, which is what lets protocol version 16 raise the largest withdrawal
    /// above the floor; a version that raises it and keeps an earlier pooling fails here.
    #[test]
    fn should_keep_the_core_credit_pool_floor_at_least_one_maximal_withdrawal_where_pooling_stops_at_the_first_that_does_not_fit(
    ) {
        let stopping_at_the_first: Vec<_> = PLATFORM_VERSIONS
            .iter()
            .filter(|platform_version| {
                platform_version
                    .drive_abci
                    .methods
                    .withdrawals
                    .pool_withdrawals_into_transactions_queue
                    < 3
            })
            .filter_map(|platform_version| {
                platform_version
                    .system_limits
                    .core_credit_pool_unlock_limit_floor
                    .map(|floor| (platform_version, floor))
            })
            .collect();
        assert!(
            !stopping_at_the_first.is_empty(),
            "no protocol version sets a Core credit pool floor; this test would assert nothing"
        );
        for (platform_version, floor) in stopping_at_the_first {
            assert!(
                floor >= platform_version.system_limits.max_withdrawal_amount,
                "protocol version {} sets a Core credit pool floor of {} credits, below one \
                 maximal withdrawal ({} credits), and its pooling stops at the first queued \
                 withdrawal that does not fit",
                platform_version.protocol_version,
                floor,
                platform_version.system_limits.max_withdrawal_amount
            );
        }
    }

    /// A version whose largest withdrawal is above the floor of its Core-anchored limit has
    /// withdrawals that fit only a large enough credit pool, and a queued withdrawal cannot be
    /// cancelled. Such a version holds them to a minimum of Platform's total credits
    /// (`large_withdrawal_min_total_credits`, checked where
    /// `validate_large_withdrawal_total_credits` is active), and the Core-anchored percent of
    /// that minimum covers the largest withdrawal with room to spare.
    #[test]
    fn should_hold_withdrawals_above_the_core_credit_pool_floor_to_a_minimum_of_total_credits() {
        let above_the_floor: Vec<_> = PLATFORM_VERSIONS
            .iter()
            .filter(|platform_version| {
                platform_version
                    .system_limits
                    .core_credit_pool_unlock_limit_floor
                    .is_some_and(|floor| {
                        platform_version.system_limits.max_withdrawal_amount > floor
                    })
            })
            .collect();
        assert!(
            !above_the_floor.is_empty(),
            "no protocol version lets a withdrawal above its Core credit pool floor; this test \
             would assert nothing"
        );
        for platform_version in above_the_floor {
            let system_limits = &platform_version.system_limits;
            let protocol_version = platform_version.protocol_version;
            let min_total_credits = system_limits
                .large_withdrawal_min_total_credits
                .unwrap_or_else(|| {
                    panic!(
                        "protocol version {protocol_version} lets a withdrawal above its Core \
                         credit pool floor and sets no minimum of total credits for it"
                    )
                });
            assert!(
                platform_version
                    .drive_abci
                    .validation_and_processing
                    .validate_large_withdrawal_total_credits
                    .is_some(),
                "protocol version {protocol_version} sets a minimum of total credits for large \
                 withdrawals and does not check it"
            );
            let core_percent = system_limits
                .core_credit_pool_unlock_limit_percent
                .unwrap_or_else(|| {
                    panic!("protocol version {protocol_version} sets no Core-anchored percent")
                });
            let core_anchored_share =
                u128::from(min_total_credits) * u128::from(core_percent) / 100;
            assert!(
                core_anchored_share > u128::from(system_limits.max_withdrawal_amount),
                "protocol version {} holds large withdrawals to {} total credits, {}% of which \
                 ({} credits) does not cover one maximal withdrawal ({} credits)",
                protocol_version,
                min_total_credits,
                core_percent,
                core_anchored_share,
                system_limits.max_withdrawal_amount
            );
        }
    }

    /// Pooling that passes over a withdrawal reads more queued withdrawals than it may pool,
    /// so the ones that can never fit cannot fill what it reads: at least the pooled count
    /// plus the withdrawals that can be larger than the Core-anchored percent of Core's credit
    /// pool at once. That pool backs each of them, so fewer than 100 divided by the percent
    /// exist together. The daily limit adds none: it is never below what one withdrawal may
    /// reserve (`daily_withdrawal_limit` 3 and its tests).
    #[test]
    fn should_read_more_queued_withdrawals_than_can_stay_unpoolable_together() {
        let passing_over: Vec<_> = PLATFORM_VERSIONS
            .iter()
            .filter(|platform_version| {
                platform_version
                    .drive_abci
                    .methods
                    .withdrawals
                    .pool_withdrawals_into_transactions_queue
                    >= 3
            })
            .collect();
        assert!(
            !passing_over.is_empty(),
            "no protocol version passes over a queued withdrawal; this test would assert nothing"
        );
        for platform_version in passing_over {
            let system_limits = &platform_version.system_limits;
            let protocol_version = platform_version.protocol_version;
            let candidates = system_limits
                .withdrawal_pooling_candidates_per_block_limit
                .unwrap_or_else(|| {
                    panic!("protocol version {protocol_version} sets no pooling candidates limit")
                });
            let core_percent = system_limits
                .core_credit_pool_unlock_limit_percent
                .unwrap_or_else(|| {
                    panic!("protocol version {protocol_version} sets no Core-anchored percent")
                });
            assert!(
                platform_version.dpp.methods.daily_withdrawal_limit >= 3,
                "protocol version {protocol_version} passes over queued withdrawals with a \
                 daily limit that can stay below one withdrawal"
            );
            let never_fitting_together = 100 / u16::from(core_percent);
            assert!(
                candidates
                    > system_limits.withdrawal_transactions_per_block_limit
                        + never_fitting_together,
                "protocol version {} reads {} queued withdrawals per block, which {} that \
                 never fit and the {} it may pool can fill",
                protocol_version,
                candidates,
                never_fitting_together,
                system_limits.withdrawal_transactions_per_block_limit
            );
        }
    }

    /// Where the largest withdrawal applies after the Core fee
    /// (`max_withdrawal_amount_with_core_fee`), a withdrawal reserves more than
    /// `max_withdrawal_amount`, by a fee that is bounded only by the Core fee-rate cap. The
    /// daily limit has to be floored at that reserve, which `daily_withdrawal_limit` does from
    /// version 3: version 2 floors it at `max_withdrawal_amount`, below such a withdrawal,
    /// which would then never fit the daily limit of a small Platform.
    #[test]
    fn should_floor_the_daily_limit_at_one_withdrawal_wherever_the_core_fee_comes_on_top() {
        let applying_after_the_fee: Vec<_> = PLATFORM_VERSIONS
            .iter()
            .filter(|platform_version| {
                platform_version
                    .dpp
                    .methods
                    .max_withdrawal_amount_with_core_fee
                    .is_some()
            })
            .collect();
        assert!(
            !applying_after_the_fee.is_empty(),
            "no protocol version applies the largest withdrawal after the Core fee; this test \
             would assert nothing"
        );
        for platform_version in applying_after_the_fee {
            assert!(
                platform_version
                    .system_limits
                    .max_core_fee_per_byte
                    .is_some(),
                "protocol version {} applies the largest withdrawal after a Core fee it does \
                 not cap",
                platform_version.protocol_version
            );
            assert!(
                platform_version.dpp.methods.daily_withdrawal_limit >= 3,
                "protocol version {} lets a withdrawal reserve more than the floor of its \
                 daily limit",
                platform_version.protocol_version
            );
        }
    }

    /// The Core-anchored withdrawal limit reads window starts from the chain locked height back
    /// by Core's credit pool window up to Core's asset unlock validity later. A window shorter
    /// than that validity would put the nearest window start above the chain locked height,
    /// whose balance is not final and so not the same on every node.
    #[test]
    fn should_keep_every_core_credit_pool_window_at_least_the_unlock_validity() {
        let with_a_window: Vec<_> = PLATFORM_VERSIONS
            .iter()
            .flat_map(|platform_version| {
                let system_limits = &platform_version.system_limits;
                [
                    system_limits.core_credit_pool_window_blocks,
                    system_limits.regtest_core_credit_pool_window_blocks,
                ]
                .into_iter()
                .flatten()
                .map(move |window_blocks| (platform_version, window_blocks))
            })
            .collect();
        assert!(
            !with_a_window.is_empty(),
            "no protocol version sets a Core credit pool window; this test would assert nothing"
        );
        for (platform_version, window_blocks) in with_a_window {
            let unlock_validity_blocks = platform_version
                .drive_abci
                .withdrawal_constants
                .core_expiration_blocks;
            assert!(
                window_blocks >= unlock_validity_blocks,
                "protocol version {} sets a Core credit pool window of {} blocks, shorter than \
                 Core's asset unlock validity ({} blocks)",
                platform_version.protocol_version,
                window_blocks,
                unlock_validity_blocks
            );
        }
    }

    /// The withdrawal structure generations selected from protocol version 14 read the cap
    /// through `dpp::withdrawal::validate_core_fee_per_byte_cap`, which treats `None` as "no
    /// cap" per the field's contract. A table that selected one of those generations without a
    /// cap would drop the limit silently, so that combination has to be a deliberate edit here.
    #[test]
    fn should_carry_a_core_fee_cap_wherever_the_capped_withdrawal_rules_are_selected() {
        let selecting_capped_rules: Vec<_> = PLATFORM_VERSIONS
            .iter()
            .filter(|platform_version| {
                let dpp_transitions = &platform_version.dpp.state_transitions;
                let identity_structure = platform_version
                    .drive_abci
                    .validation_and_processing
                    .state_transitions
                    .identity_credit_withdrawal_state_transition
                    .basic_structure;
                dpp_transitions
                    .address_funds
                    .validate_credit_withdrawal_structure
                    >= 1
                    || dpp_transitions.shielded.validate_withdrawal_structure >= 1
                    || identity_structure.is_some_and(|version| version >= 2)
            })
            .collect();
        assert!(
            !selecting_capped_rules.is_empty(),
            "no protocol version selects the fee-capped withdrawal rules; this test would \
             assert nothing"
        );
        for platform_version in selecting_capped_rules {
            assert!(
                platform_version
                    .system_limits
                    .max_core_fee_per_byte
                    .is_some(),
                "protocol version {} selects the fee-capped withdrawal structure rules without \
                 a Core fee-rate cap; see SystemLimits::max_core_fee_per_byte",
                platform_version.protocol_version
            );
        }
    }

    #[test]
    fn core_fee_per_byte_limit_starts_at_protocol_version_14() {
        // v13 is already active on live networks, so the limit must not apply there.
        assert_eq!(
            PlatformVersion::get(13)
                .expect("protocol version 13 should exist")
                .system_limits
                .max_core_fee_per_byte,
            None
        );
        assert_eq!(
            PlatformVersion::get(14)
                .expect("protocol version 14 should exist")
                .system_limits
                .max_core_fee_per_byte,
            Some(6_765)
        );
    }
}
