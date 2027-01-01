# Coding Conventions

The other chapters of this book explain how each subsystem works. This chapter
is the prescriptive companion: the rules a change has to follow to keep the
codebase maintainable, and the reason behind each one. Most of these rules were
learned in code review rather than designed up front, so each entry says what
goes wrong when the rule is skipped. Where a rule has mechanics, it links to the
chapter that shows them.

Read this before your first non-trivial PR. Skim the checklists at the end
before every PR.

## The one constraint behind every rule

Dash Platform is a replicated state machine. Every masternode must produce a
byte-identical state root for every block, including blocks from years ago that
a fresh node replays from genesis. That means code that shipped inside a
released protocol version must keep behaving exactly as it did on the day it
shipped, forever, while the same binary also runs the newest behaviour for
current blocks.

Almost everything below follows from that constraint: why behaviour is split
into frozen generations, why numbers live in version tables, why a stray
`unwrap` is a network outage and not a bug report, and why a check has to sit
in the right validation tier. When a rule here seems pedantic, the question to
ask is "could two nodes disagree because of this?"

## Where code goes

The crates are layered, and dependencies only point downward:
`platform-version` at the bottom, then `dpp`, then `drive`. Above `drive` the
graph forks: `drive-abci` (the node) and `dash-sdk` (the client) both depend on
`drive`, the SDK with the `verify` feature only, and `dash-sdk` does not depend
on `drive-abci` at all (see the
[Monorepo Overview](../architecture/overview.md)). Put a change in the lowest
crate that has what the change needs, and no lower.

| You are adding… | It lives in | Notes |
|---|---|---|
| A protocol type, its wire shape, or a pure-data invariant | `packages/rs-dpp` | Knows nothing about storage. Structural validation that needs only the data itself goes here. |
| Storage layout, GroveDB operations, index maintenance, query lowering, proof generation | `packages/rs-drive` (`server` feature) | One method per directory with versioned dispatch. |
| Proof verification a client runs | `packages/rs-drive/src/verify/` | Must compile with `--no-default-features --features verify`. |
| A validation step that reads platform state, block execution, an ABCI handler | `packages/rs-drive-abci/src/execution/` | Handlers under `abci/` stay thin and delegate. |
| A gRPC query handler | `packages/rs-drive-abci/src/query/<name>/` plus the proto in `packages/dapi-grpc` | Request version dispatch mirrors method version dispatch. |
| A version number, a limit, a fee rate | `packages/rs-platform-version` | Never a literal in a method body. |
| Core transaction construction | `dashpay/rust-dashcore/key-wallet` | `packages/rs-dpp` validates Platform rules; `packages/rs-platform-wallet` orchestrates. |
| Client-side proof composition (`FromProof`, Tenderdash signature check) | `packages/rs-drive-proof-verifier` | Calls into `drive::verify`, never into GroveDB directly. |
| A client API | `packages/rs-sdk` | Follow the query checklist in `packages/rs-sdk/README.md`. |
| A JavaScript binding | `packages/wasm-dpp2`, `packages/wasm-sdk` | Mirror the Rust shape; never validate. See `packages/wasm-dpp2/CONVENTIONS.md`. |
| Mobile orchestration (sync, identity registration, DashPay) | `packages/rs-platform-wallet` | The FFI crates and the Swift and Kotlin SDKs marshal; they do not decide. |

Three boundaries are enforced by CI and worth knowing by name:

- **The verify-only cut.** `packages/wasm-drive-verify` builds `drive` with
  `default-features = false, features = ["verify"]`. Anything under
  `src/verify/**` that reaches a `server`-gated helper breaks the JavaScript
  build on a Rust-only PR. A helper both the prover and the verifier need goes
  in `drive::util::common`, and the server-side code delegates to it.
- **The transport-free cut.** `drive-proof-verifier`, `dash-platform-queries`,
  and the wasm32 dependency trees of `dash-sdk` and `wasm-sdk` must not pull in
  `hyper`, `rustls`, `tower`, or `mio`. Embedders with their own networking
  consume verification through these crates, so a dependency added for
  convenience in a shared crate can fail a job that has nothing to do with the
  change.
- **The wallet closure.** The wallet CI fast path compiles only the wallet
  crates and their known dependents. Adding a dependency on a wallet crate from
  a new place fails the build until the closure list in
  `.github/scripts/check-wallet-closure.py` is updated deliberately.

## Versioned behaviour

The mechanics of `PlatformVersion`, feature version tables, and the dispatcher
shape are covered in the [Versioning](../versioning/platform-version.md)
chapters. The rules here are about what to do with those mechanics.

### Shipped generations are frozen unless the change cannot modify consensus

A behaviour change to a versioned method means a new `vN` module selected only
by the tables of the unreleased protocol version. A shipped `vN` may be edited
in place only when we are sure the edit cannot modify consensus at any protocol
version that selects it: the new code is unreachable there by construction
(the data it acts on cannot exist under those versions, such as a keyword every
one of their meta-schemas refuses and their parser ignores, judged through a
dpp method whose own gate is `None` there), or the edit is a pure refactor with
identical output. "Probably inert" is not enough. If the argument takes more
than a sentence, or rests on a runtime check inside the shipped module, add a
generation instead. Inside a new generation the capability is a constant fact
(`Index::try_from_value_map(map, true)`), not a runtime check. For new
changes, the patterns that compare `protocol_version` on purpose are the
protocol upgrade ladder, the `is_allowed` gate for new transition kinds, and
chain-creation content (`create_genesis_state` v1 and the Drive helpers that
build the initial state structure); the [Versioned
Dispatch](../versioning/versioned-dispatch.md) chapter describes them. Older
comparisons elsewhere (for example the pre-version-9 arithmetic in
`DocumentPropertyType`) stay because history replays through them; they are not
a pattern to copy.

Why: replay safety is structural when a shipped file stays byte-identical, and
becomes a proof the reviewer has to check the moment it does not. An in-place
edit is acceptable when that proof is short and written down; a dead version
check inside `v1` that misleads the next reader into thinking `v1` can take
that path is not.

How, new generation: copy the previous generation into the new module, make
the change there, move the tests that exercise the new behaviour into the new
module, and bump the method's number in the new protocol version's tables
only. Duplication between generations is the accepted cost; it is cheaper than
a drift-prone flag.

How, in place: make the edit, leave a comment at the edited lines naming why
they are inert for every protocol version that selects the module, and give
the pull request description an "In-place changes to shipped generations"
section that lists each edited generation, the protocol versions that select
it, and the reason consensus cannot change there. Reviewers read that section
first.

### When a protocol version counts as shipped

A protocol version is shipped once it is released as a stable version or
activated on testnet or mainnet, whichever comes first. Alpha, beta and RC
releases alone do not ship it. Until then, the generations that only the
unreleased protocol version selects, and its version tables, may still be
changed in place: a prerelease that contains the earlier behaviour is not by
itself a reason for a new protocol number or a new `vN`. A generation that a
shipped protocol version also selects is a shipped generation, and the rule
above decides whether it may be edited in place.

Check the actual release and activation status rather than assuming it.
Changing an unreleased version in place does not make different development
binaries compatible with each other.

Why: a prerelease runs only on devnets and test setups that are reset, so
freezing its behaviour would add protocol numbers and dead generations without
protecting any chain history. Activation on a public network or a stable
release is the point where nodes and clients start to depend on it.

### A new input changes the signature, not the method count

When the new generation of a method needs something its callers do not pass
yet (the block, the signer, a mode), add the parameter to the method and
update the callers. Do not add a second method beside it (`*_with_lifecycle`,
`*_with_block`), a second operation variant beside the existing one
(`DeleteDocumentWithLifecycle` next to `DeleteDocument`), or a wrapper that
fabricates the missing value on the way in. One method per directory means
one signature, the one the current generation needs.

The shipped generation keeps its own signature. The dispatcher hands it the
part of the new input it always had and drops the rest:

```rust
pub fn delete_document_for_contract_operations(
    &self,
    document_id: Identifier,
    contract: &DataContract,
    document_type: DocumentTypeRef,
    block_info: &BlockInfo,          // was `block_time_ms: u64`
    deleter_id: Option<Identifier>,  // new: whom the lifecycle record credits
    previous_batch_operations: Option<&mut Vec<LowLevelDriveOperation>>,
    estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
    transaction: TransactionArg,
    platform_version: &PlatformVersion,
) -> Result<Vec<LowLevelDriveOperation>, Error> {
    match platform_version.drive.methods.document.delete.delete_document_for_contract_operations {
        // The shipped generation never knew a deleter; it reads the time off
        // the block exactly as it read `block_time_ms` before.
        0 => self.delete_document_for_contract_operations_v0(
            document_id,
            contract,
            document_type,
            previous_batch_operations,
            estimated_costs_only_with_layer_info,
            block_info.time_ms,
            transaction,
            platform_version,
        ),
        1 => self.delete_document_for_contract_operations_v1(
            document_id,
            contract,
            document_type,
            block_info,
            deleter_id,
            previous_batch_operations,
            estimated_costs_only_with_layer_info,
            transaction,
            platform_version,
        ),
        version => Err(Error::Drive(DriveError::UnknownVersionMismatch { .. })),
    }
}
```

Why: a twin method is a second name for the same behaviour with the version
decision split across two dispatchers, and callers that reach the old name
silently get the old capability at the new protocol version, or a value
somebody made up to satisfy the old signature. Changing the signature makes
the compiler find every caller, and each one then states what it passes.

How: change the dispatcher's signature, re-point the callers, and let
generation 0 keep receiving what it received before. If a wrapper's new
generation would only forward the new parameter to the method that has the
behaviour, it is not a new generation: forward it from the wrapper's existing
body and leave the wrapper's version slot alone. The one exception is a
public client-facing API that must stay source-compatible across a release;
there, the SDK's builder pattern absorbs the new input.

### Table versions follow protocol-version boundaries, not PRs

Version-table constants (`DRIVE_ABCI_VALIDATION_VERSIONS_V10`,
`CONTRACT_VERSIONS_V6`, `SYSTEM_LIMITS_V4`, and so on) exist to mark the point
where a released protocol version froze them. If the unreleased protocol
version already introduced a new table version, a second feature landing in
the same protocol version amends that table in place. Adding another table
version would leave one referenced by no `PLATFORM_V*` at all.

Leaf implementation modules follow the same boundary. A feature that changes a
generation a released protocol version selects gets a new `vN` module under the
method directory, unless the edit is inert there (see "Shipped generations are
frozen unless the change cannot modify consensus" above). A generation that
only the unreleased protocol version selects has never run on a chain, so a
later feature in the same protocol version edits it in place: a new `vN` there
would leave the previous one selected by no `PLATFORM_V*`, as with tables.

### Shared helpers get a versioned method, not a capability flag

When new behaviour lives in a helper reached from several generations (a value
walker, a property-reference resolver, a shared insert path), the fix is the
standard versioned-method pattern: an `OptionalFeatureVersion` field in the
tables (`None` for versions that predate the feature, `Some(0)` to dispatch to
a `_v0` implementation), and the helper takes `&PlatformVersion`. A
`admit_property_references: bool` on a shared context struct is the wrong
shape, because it moves the version decision away from the tables into
whichever caller happened to set the flag.

Generation-owned grammar constants may live on a per-generation struct. Feature
gates reachable from more than one generation may not.

### Numbers live in the version tables

If a protocol version changes only a number (a cap, a floor, a count), the
number goes into `SystemLimits` or the relevant `*_constants` table, and the
versioned method reads it. Do not add a `vN` method module whose entire body is
`return NEW_CONSTANT`.

How: add the field with a doc comment naming the method version that reads it.
Backfill every shipped `SYSTEM_LIMITS_V*` (and the mock tables under
`version/mocks/`) with the old value so shipped protocol versions are
behaviour-preserving. Add the next `SYSTEM_LIMITS_V{n+1}` for the unreleased
protocol version with the new value. Keep a real method version only where the
logic differs: in `packages/rs-dpp/src/withdrawal/daily_withdrawal_limit/`,
`v0` computes a tiered percentage of total credits and `v2` reads
`daily_withdrawal_limit_percent` from `SystemLimits`; that is a logic change
and earns its own version. Raising the
percentage later would be a table edit, not a `v3`.

Why: reviewers look for limits in the tables. A constant hidden in a method
module is a second place to check and a dead module per bump.

### Fees change through named schedules

A fee change for a new protocol version is a new named schedule
(`FEE_VERSION2` in `packages/rs-platform-version/src/version/fee/v2.rs`, and
the next one for the next protocol version) referenced from that
`PLATFORM_V*`, with versioned fee-group constants where a group changed. Never
inline a nested `FeeVersion { .. }` override inside the platform version
constant. Preserve earlier schedules. If the unreleased protocol version
already owns a new schedule, amend that schedule instead of creating another
generation nobody references.

`fee_version_number` is a separate concept from the schedule generation: it
keys the fee history saved in platform state. Inspect its consumers before
changing it. `FEE_VERSION1` and `FEE_VERSION2` both carry
`fee_version_number: 1` because storage rates did not change between them, only
a fee group did.

A schedule can change the storage rate without breaking refunds: from protocol
version 15 a refund is priced at the rate of the protocol version that ran the
epoch that stored the bytes. See the [Fee System Overview](../fees/overview.md).

### Consensus code reads the version from state

`PlatformVersion::latest()` is what the binary supports. The active version is
what the network agreed on, obtained from
`platform_state.current_platform_version()`. During an upgrade window they
differ. `latest()` belongs in tests and in client code that is choosing which
format to emit; it never belongs on a path that decides what a block does.

Serde-based conversions of `DataContract` read a process-wide current version
set through `PlatformVersionCurrentVersion::set_current`. Tests that build
platforms at different protocol versions race on it. Prefer the explicit
`to_value(platform_version)` style API wherever a version is in hand.

### Consensus code reads Core at the chain-locked height

Every validator asks its own Dash Core, so a read is deterministic only when it
asks about the block's chain-locked core height (`block_info.core_height`),
never Core's tip, and a Core error is never read as a default such as "not
active". [Syncing with Dash
Core](../architecture/component-pipeline.md#syncing-with-dash-core) explains why
and lists the rules for a new read, and [Core Fork
Activations](../architecture/core-fork-activations.md) describes the record that
code depending on a Core fork reads.

### Dispatcher shape

The [Versioned Dispatch](../versioning/versioned-dispatch.md) chapter shows the
canonical `match` and its rules. Three details that come up in review:

- The implementation is `pub(super) fn name_v0` in `v0/mod.rs`, usually
  `#[inline(always)]`. Nothing outside the method directory calls it.
- The catch-all arm is `version => Err(...UnknownVersionMismatch { method,
  known_versions, received: version })`, using the crate's own error
  (`DriveError`, `ExecutionError`, `ProtocolError`). Optional stages add a
  `None => Err(...VersionNotActive { .. })` arm.
- `#[allow(clippy::too_many_arguments)]` on a dispatcher and its
  implementations is accepted. Do not invent a one-off parameter struct only
  to silence the lint.

### `platform_version` is the last parameter

The observed order in `drive` and `drive-abci` is: `&self`, domain inputs,
`block_info`, mode flags (`apply`, `stateful`), the estimation map,
`transaction`, the operations accumulator, `platform_version`. A new parameter
goes up with the context items, never after `platform_version`. The same holds
for fields on context structs such as parse contexts.

Why: readers of a few hundred versioned signatures expect the closing
parameter to be the version. Appending after it breaks that scan.

### Versioned types

A protocol type that may evolve is an enum over per-version structs
(`DataContract { V0(DataContractV0), V1(DataContractV1) }`) with accessor
traits (`DataContractV0Getters`) implemented on the enum, so call sites never
match on the variant. The serde tag for versioned enums is `$formatVersion`
with variants renamed to `"0"`, `"1"`; `$version` is reserved for the legacy
protocol-version fields and must not be reused. New variants are appended.

One type grows another way. The typed definition of a document type
(`DocumentTypeDefinition`) is a grammar of some ninety types that hold one
another, so a keyword added to it is appended to its group and is available
from a protocol version, instead of being added in a `V1` copy of every type
that holds it. Its generation enum is kept for a change of layout. See
[The Typed Definition of a Document Type](../data-model/data-contracts.md#the-typed-definition-of-a-document-type).

The full pattern, including the derive stack and the round-trip test template,
is in `docs/json-value-conversion-canonical-pattern.md` and the
[Serialization](../serialization/platform-serialization.md) chapters.

## Where a check belongs

A new validation rule has exactly one correct tier, determined by what it needs
to read. The [Validation Pipeline](../state-transitions/validation-pipeline.md)
chapter walks the stages in order; this table is the placement guide.

| Tier | Location | May read | Error class |
|---|---|---|---|
| Pure-data invariants | `rs-dpp` (`validate_basic_structure`, document type and contract self-validation) | The value itself and `PlatformVersion` | `BasicError` |
| Basic structure | `drive-abci` `<transition>/basic_structure/vN/` | `Network` and `PlatformVersion` only | `BasicError` |
| Signature and nonces | `drive-abci` processor traits | The signing identity, nonces | `SignatureError`, unpaid rejection |
| Advanced structure without state | `drive-abci` `<transition>/advanced_structure/vN/` (`validate_advanced_structure`) | The transition, the fetched `PartialIdentity`, and `PlatformVersion`; no Drive reads | `ConsensusError`, paid, except a failed proof of possession the signer did not sign, refused unpaid (`IdentityUpdate` from protocol version 15) |
| Advanced structure with state | `drive-abci` `batch/advanced_structure/vN/` and the per-action validators under `batch/action_validation/*/advanced_structure_vN/` (`validate_advanced_structure_from_state`) | The action produced by `transform_into_action`, including the contracts it fetched, plus block, network, and identity context; no further Drive reads in the validator | `ConsensusError`, paid |
| State | `drive-abci` `<transition>/state/vN/` | Drive through `PlatformRef` and the transaction | `StateError`, paid |
| Execution | `drive` operations | GroveDB | Internal `Error` only |

Rules that fall out of the table:

- Basic structure runs inside `check_tx` on every mempool entry. Keep it cheap
  and stateless.
- Advanced structure without state uses the transition and the already fetched
  signing identity. Advanced structure with state uses data fetched by
  `transform_into_action`, such as the contract schema carried by a document
  action: the transformer performs the Drive reads, and the advanced validator
  consumes the resulting action. A transition opts into the second variant
  through `has_advanced_structure_validation_with_state`; today only `Batch`
  does.
- Checks that require additional Drive queries, such as uniqueness checks,
  belong in state validation. Needing a fetched contract does not by itself
  make a structural check a state-validation check.
- Preserve mempool coverage. `Batch` runs advanced structure with state during
  `check_tx`, while full state validation is skipped there
  (`validates_full_state_on_check_tx` defaults to `false`; masternode votes
  and identity credit transfers opt in, because a block refuses them unpaid,
  and votes run advanced structure with state there too). Moving a
  contract-dependent structural check into state validation would remove that
  rejection from mempool admission.
- Validation outcomes are `ConsensusValidationResult`, returned as `Ok`. A
  `Result::Err` from a validation function means the node is broken, not that
  the transition is invalid. The block loop converts it into an internal-error
  result instead of halting, and `process_proposal` rejects any block that
  contains one.
- Execution never turns its own failure into a refusal. A write that
  validation admitted and Drive cannot apply is an internal error, and stays
  one. Do not catch it, roll the block transaction back to a savepoint and
  execute the transition again as a paid consensus error: that path needs its
  own fee rules and its own copy of what a refused transition writes, and it
  misses what validation covers for free (`check_tx`, a sponsored write). Put
  the check in state validation, with a registration rule where that is what
  makes the condition readable before the write, as the bounds on summed
  properties do for `DocumentSumOverflowError`. The block transaction has
  three rewind sites. Genesis re-proposals and proposer drops of ordinary
  transitions use native savepoints. A multi-item batch uses nested GroveDB
  undo scopes because each item must see earlier writes, and a later
  validation refusal must undo that prefix atomically. Its fee rules belong
  in a generation of `execute_event` so the executor does not duplicate them.
  A paid refusal writes only the first item's nonce bump plus the fee
  settlement. Check tx cannot cover cross-item refusals because it never
  applies the preceding items. A failed Drive write remains an internal
  error even after the journal restores the prefix.
  `packages/rs-drive-abci/tests/savepoint_uses.rs` pins that list.
- Validation lives once. `wasm-dpp2`, the SDKs, and the FFI layer never
  duplicate a length, range, or count check that `rs-dpp` enforces, even when
  the duplicate would give a friendlier early error. Two definitions of
  "valid" drift the day one of them changes.
- Consensus errors carry numeric codes in fixed bands
  (`packages/rs-dpp/src/errors/consensus/codes.rs`): basic errors in
  10000-19999, signature in 20000-29999, fee in 30000-39999, state in
  40000-49999, with sub-bands per domain. A new error takes the next free code
  in its band and is appended to its enum. See
  [Consensus Errors](../error-handling/consensus-errors.md) and
  [Error Codes](../error-handling/error-codes.md).

### Paid and unpaid refusals

A refusal reaches a block in one of two forms:

- **Unpaid**: errors and no action (`ConsensusValidationResult::new_with_errors`),
  reported as `UnpaidConsensusError`. Nobody is charged and no nonce moves. A
  proposer drops the transition and validators reject a block that holds it.
- **Paid**: errors and an action that settles a fee
  (`ConsensusValidationResult::new_with_data_and_errors`), reported as
  `PaidConsensusError`. The transition stays in the block and its payer pays.
  For a transition an identity signs, the action also uses its nonce: the
  identity nonce (`BumpIdentityNonceAction`) or, for a `Batch` and other
  transitions that carry one, the identity's nonce for the contract
  (`BumpIdentityDataContractNonceAction`). An identity created from addresses
  uses the nonces of its inputs (`BumpAddressInputNoncesAction`). A transition
  funded by an asset lock has no nonce, and pays from the lock
  (`PartiallyUseAssetLockAction`).

The checks up to the balance pre-checks (is allowed, signature, emergency
switches, witnesses, nonces, basic structure and the balance pre-checks) are
unpaid whatever they read: until they pass, nothing shows that the payer
signed the transition, has not sent it before and can pay for it. From
advanced structure onwards a new refusal follows one line:

- **Decided by the transition and its contract alone, whatever update the
  contract gets: unpaid.** `check_tx` gives the same refusal, so no honest
  proposer holds such a transition, and charging for it would pay a proposer
  to add what `check_tx` refused. Make sure `check_tx` runs the check. The
  refusal of a byte array the document serializer cannot read (batch
  `advanced_structure` 2) is the model: no update changes the `type` or the
  `byteArray` of a property.
- **Depends on stored data that can change between a node's first check and
  the block: paid.** An honest proposer can hold such a transition, so the
  payer covers the reads it caused and its nonce moves on. The refusal of a
  withdrawal over its identity's TRANSFER keys from protocol version 16
  (withdrawal `transform_into_action` 2) is the model: Core can change a
  payout key in the block that executes the withdrawal.

"Its contract" is the data contract the transition names, as
`transform_into_action` fetched it. It is stored data too: an update can add a
required property (`requiredSince`), and a document create that `check_tx`
admitted is then refused in the block. A refusal an update can bring about is
on the paid side. Balances, keys, documents, tokens and totals always are.

The line is for new refusals. An existing refusal keeps what it does, and
these known ones sit on the other side of it:

| Refusal | Reads | In a block |
|---|---|---|
| Most advanced structure failures that no change of stored data can bring about (the two advanced structure rows of the table above) | The transition, and its contract for a `Batch` | Paid |
| A document that leaves out more generated text than `max_document_generated_bytes` (`DocumentGeneratedPropertiesTooLargeError`, protocol version 16) | The document and its contract | Paid |
| A transition whose documents would be charged more than `max_state_transition_pattern_match_fee` for matching their texts against patterns (`DocumentPatternMatchFeeLimitExceededError`, protocol version 16) | The documents and their contracts | Paid |
| A `MasternodeVote` refused at any stage | The vote poll, its fund, the voter | Unpaid: the voter does not pay for a vote, so `check_tx` runs its full state validation |
| An `IdentityCreditTransfer` to a recipient that does not exist (`state` 0) | Whether the recipient exists | Unpaid |
| A withdrawal above the floor of the Core-anchored limit while Platform holds too few credits (`LargeWithdrawalTotalCreditsTooLowError`, protocol version 16) | Platform's total credits | Unpaid; `check_tx` gives it too |
| A withdrawal refused over its identity's TRANSFER keys through protocol version 15 (withdrawal `transform_into_action` 0 and 1) | The identity's keys | Unpaid |

The table is what was known at protocol version 16. It is not an audit of
every refusal, and it does not cover the transitions funded by an asset lock,
by address inputs or from the shielded pool. Add a row when you find another.
A new refusal on the other side of the line needs its reason in the code and
a row here.

## Errors, panics, and arithmetic

### A panic in block execution halts the chain

`packages/rs-drive-abci/src/main.rs` installs a panic hook that cancels the
node, and there is no `catch_unwind` anywhere in the crate. A panic reachable
from `process_proposal` or `finalize_block` is deterministic, so every
validator hits it on the same block and the network stops. This is the
strongest rule in the codebase:

- On any path reachable from block execution, no `unwrap`, no `expect` without
  a proof, no slice indexing without a bounds check, no `unreachable!`, no
  division by a value that could be zero.
- `expect` is allowed when the message states the invariant established
  immediately above it, in the style the codebase already uses:
  `.expect("check above enforces it exists")`,
  `.expect("we have already shown there is 1 byte")`. If you cannot write that
  sentence, return an error.
- A condition that "cannot happen" but is reachable returns
  `DriveError::CorruptedCodeExecution` (or `CriticalCorruptedState` when the
  right response is to stall) or `ExecutionError::CorruptedCodeExecution`. See
  [Drive Errors](../error-handling/drive-errors.md).
- Action transformers under `state_transition_action/**/transformer.rs` run
  before fee and funding checks, so they are the most exposed surface. Treat
  every conversion there as untrusted input.

The `*_blocking` accessors in `rs-platform-wallet` are a related hazard on the
client side: `tokio::sync::RwLock::blocking_read` panics on a runtime worker,
and the iOS profiles build with `panic = "abort"`. When the current thread
may be inside a runtime, use `try_read` and return a typed busy error.

### Integer arithmetic wraps in release

The root `Cargo.toml` does not enable `overflow-checks`, so a release build
wraps silently and a debug build panics. Neither is acceptable in credit, fee,
or balance math. Use the checked forms and surface `Overflow`; `FeeResult`
already exposes `checked_add_assign` for the common case.

### Append-only structures are enforced by CI

Structures marked `// @append_only` (the `drive-abci` error enums, the data
contract error enums, document property types, storage key requirements,
`CheckTxLevel`) accept new variants at the end and nothing else. Structures marked `// @immutable` (`Epoch`, `BlockInfo`) accept no
change at all. The `Detect immutable structure changes` step in
`.github/workflows/tests-rs-workspace.yml` diffs the tagged block against the
base branch and fails the PR on a deletion or, for `@immutable`, any change.
The reason is serialization: these types are encoded into proofs, responses,
and stored state with positional discriminants. Reordering or removing a
variant changes what old bytes mean.

The same rule applies without a marker to anything with a `DO NOT CHANGE
ORDER` banner, to `StateTransitionType` discriminants, and to
`SystemDataContract` slots (note the reserved `FeatureFlags = 2`).

### Consensus errors versus internal errors

A `ConsensusError` is something two nodes must agree on: it is deterministic,
carries a code, and is serialized to the client. A `ProtocolError`, `DriveError`
or `ExecutionError` means the build is wrong, data is corrupt, or an API was
misused. Never return a consensus error for an internal failure or an internal
error for a user mistake; the block loop treats the two classes differently.

### Error enums stay exhaustive

Do not mark the workspace's own error enums `#[non_exhaustive]`. A `match`
that decides something per variant (transient or not, an FFI error code, a
user-facing message) lists every variant instead of ending in `_`. A new
variant must break the build at each such `match`, so the author of the
variant sees every caller in the compiler output and handles it in the same
PR. With
`#[non_exhaustive]`, callers outside the defining crate need a wildcard arm,
and that arm silently absorbs every later variant: the code still compiles and
the new failure takes whatever path the wildcard picked, typically a generic
error or a test panic, without anyone being told. The workspace crates ship
together, so the compile break costs nothing for a consumer outside the crate.
A wildcard is correct only over enums from other repositories that are
`#[non_exhaustive]` upstream (for example `rusqlite::ErrorCode`).

## Module layout and style

- **One method, one directory.** `method_name/mod.rs` holds the public
  dispatcher and its doc comment; `method_name/v0/mod.rs` holds the
  implementation. The dispatcher's doc comment has `# Parameters` and
  `# Returns` sections. `drive` and `drive-abci` compile with
  `#![deny(missing_docs)]`, so every public item needs a doc line.
- **Drive's naming triad.** `*_operations` gathers `Vec<LowLevelDriveOperation>`
  without applying anything and takes the `estimated_costs_only_with_layer_info`
  map for dry runs; `*_apply_and_add_to_operations` appends into a caller-owned
  accumulator and applies; the bare public method owns the accumulator and
  returns a `FeeResult`. Keep new storage methods in this shape so cost
  estimation and real execution share one code path. See
  [Drive Operations](../state-transitions/drive-operations.md).
- **Tests sit with the implementation.** A `#[cfg(test)] mod tests` block at
  the bottom of `vN/mod.rs`, or `vN/tests/` when it outgrows the file. The
  dispatcher's `mod.rs` may carry end-to-end tests that need every version.
- **Imports at the top.** No fully qualified `crate::a::b::c::function(...)`
  at a call site or in a signature. Add a `use` and call it bare, or keep at
  most one module qualifier when the bare name would be ambiguous. Inline paths
  are fine in doc comments and inside macros that cannot see imports.
- **No unsafe.** `dpp`, `drive`, and `drive-abci` compile with
  `#![forbid(unsafe_code)]`. Unsafe stays in the FFI crates and in
  dependencies.
- **Test-code lints are real lints.** CI runs
  `cargo clippy --workspace --all-targets --all-features -- -D warnings`, so
  `clippy::type_complexity` in a test helper or `&vec![..]` passed as a slice
  in a test fails the build. `drive-abci` allows a fixed list of test lints at
  the crate root; do not extend it for convenience.
- **State access is snapshot-based.** `Platform.state` is an `ArcSwap`;
  read with `load()` and pass `PlatformRef` or `PlatformStateRef` down. The
  only locks are the ABCI application's `transaction`,
  `block_execution_context` and `unsigned_withdrawal_txs_by_round`, taken in
  that order. In async code, a guard's scope, not a `drop()`
  call, is what clears `clippy::await_holding_lock`; wrap the guard in a block
  that ends before the first `.await`.

## Tests

- **The latest generation tests against `PlatformVersion::latest()`.** Only
  frozen older generations pin an explicit version with
  `PlatformVersion::get(n)`. When you introduce `v(N+1)`, that is the moment
  to pin the now-frozen `vN` module's tests. Pinning the current generation to
  today's number only creates churn when the next version lands.
- **Test behaviour through the dispatcher, on both sides of the gate.** "PV13
  rejects this query shape, PV14 accepts it" is a real test. "Slot `foo` is 0
  in `PLATFORM_V13` and 1 in `PLATFORM_V14`" restates the table literal and
  cannot fail without the edit being deliberate; do not write it. The
  exception is a historical freeze test that guards a shipped on-chain table
  with a replay rationale, like `historical_method_table_freeze` in the drive
  document method versions.
- **Names start with `should`**, unit tests never touch the network, and
  randomness is seeded (`StdRng::seed_from_u64`). Platforms come from
  `TestPlatformBuilder`; Drives come from
  `setup_drive_with_initial_state_structure`. See
  [Unit Tests](../testing/unit-tests.md).
- **Multi-block behaviour is a strategy test.** Anything involving epochs,
  upgrades, withdrawals over time, or proposer churn belongs in
  `packages/rs-drive-abci/tests/strategy_tests/`. See
  [Strategy Tests](../testing/strategy-tests.md).
- **Fixtures are shared.** `rs-dpp` exposes its fixtures under the
  `fixtures-and-mocks` feature; `rs-sdk` records test vectors from a devnet
  and replays them offline. Add to those rather than hand-rolling payloads.
- **Wallet tests take their persister from `test_support`.** In
  `rs-platform-wallet`, a test that needs a `PlatformWalletPersistence` uses
  `NoopTestPersister`, `RecordingPersister` or `GatedPersister` from
  `packages/rs-platform-wallet/src/test_support`, and adds a general switch
  there when one is missing. A hand-written copy has to follow every change
  to the trait and picks its own durability and capabilities, so a guard test
  (`test_support/persister_doubles_guard.rs`) fails on a new one unless its
  file is on the allowlist with a reason.
- **Struct-literal churn is caught by `--all-targets`.** A new required field
  compiles clean under a lib-only `cargo check` and then fails in a test module
  in CI. After adding a field or changing a signature, run
  `cargo check --workspace --all-targets`.

## Client layers

### Native ABI stability

The SDK does not guarantee C ABI compatibility between releases. Exported
functions, callback tables and `#[repr(C)]` struct layouts may change. Build and
ship consumers with matching generated headers, language bindings and native
libraries from the same SDK release or source revision. Mixing versions can
corrupt memory.

### Proof verification is layered

`drive::verify` does the GroveDB work: each verifier is a method on the
`Drive*Query` type, builds the path query with the same builder the prover
uses, and returns `(RootHash, T)`. `drive-proof-verifier` takes the full
`Proof` message, calls into that method, and layers the Tenderdash signature
check on top; the `FromProof` impl is the SDK's entry point. Never call
`GroveDb::verify_*` from the proof-verifier crate and never build the path
query at the SDK call site; both create a "these bytes must match the prover"
invariant that nothing checks. Entry types live in `drive` and are re-exported
so SDK consumers need no direct `drive` dependency.

### The wasm layer mirrors, it does not reshape

`rs-dpp` serde defines the canonical wire shape and `wasm-dpp2` mirrors it one
to one, differing only in primitive encoding (`Uint8Array` versus base64,
`bigint` versus number-or-string). Sum types are internally tagged with `type`,
never wrapped in `data`. Field-like accessors are properties, verbs are
methods. The rules and their reasons are in `packages/wasm-dpp2/CONVENTIONS.md`
and the [WASM](../wasm/binding-patterns.md) chapters.

### FFI and mobile SDKs hold no business logic

The FFI crates (`rs-sdk-ffi`, `rs-platform-wallet-ffi`) and
the Swift and Kotlin SDKs do three things: persist Rust-emitted state, load it
for views, and call a function that already exists in a Rust library. If the
wrapper is deciding anything (an index, a derivation path, which key, how
many), that decision moves into Rust, usually `rs-platform-wallet`. An FFI
function is named for the user-facing verb (`sendContactRequest`,
`sendToContact`), not for a cryptographic or wallet building block; DIP-14 and
DIP-15 derivation primitives stay internal. The motivating case was a Swift
view that iterated the gap limit, built the DIP-9 path, and pulled the mnemonic
across the FFI twice to do what one `preview_identity_registration_keys` call
now does.

### An SDK bridges an FFI function only for a named caller

The Swift and Kotlin SDKs follow one rule. Wrap an FFI function (one that
`rs-sdk-ffi` or `rs-platform-wallet-ffi` exports over the C interface) only
when something calls the wrapper. That caller is one of the example apps
(`SwiftExampleApp`, `KotlinExampleApp`), another package in this repository
such as `@dashevo/react-native-sdk`, which calls both SDKs, or an outside host
wallet built on the SDK. Do not bridge a function because it might be needed
later.

Why: nobody runs a wrapper that has no caller, but it is still reviewed, and
it still has to follow every change to its Rust function. A named caller keeps
each SDK's public calls to the ones an app uses. The SDKs serve the React
Native package and host wallets as well as their own example apps. So a caller
outside the example apps counts, on both platforms alike.

How: when a host's example app has no full screen for a capability (its
`example_app` in `docs/sdk/sdk-parity-manifest.json` is anything but
`supported`), name the caller in that host's `caller` field, `hosts.swift.caller`
or `hosts.kotlin.caller`. For an outside host wallet, say what the wallet uses
the call for. `scripts/check_sdk_parity_manifest.py` refuses a `caller` on a
host whose SDK bridges nothing, and on one whose example app has the full
screen. Calls bridged before this rule may have no `caller` yet. Their callers
are filled in over time.

No example app screen runs such a bridge, so automatic checks hold it to its
Rust side where those checks exist. Swift calls the C header that cbindgen
writes, so the Swift SDK build fails on a wrong signature. JNI binds an export
by its name only when the app runs, so on Android a mismatch builds without
error. Today, the binding check in `rs-unified-sdk-jni` holds every Kotlin
`external fun` to its frozen `kotlin_abi.txt` entry (a changed descriptor under
an existing name fails and requires a rename); it does not yet compare every
Kotlin declaration with the Rust export of that name.

### Native bindings are our own, never UniFFI's

Do not use [UniFFI](https://mozilla.github.io/uniffi-rs/) in any crate or
package, a small or separate library included. Swift calls a C interface whose
header cbindgen writes (`rs-platform-wallet-ffi`, `rs-sdk-ffi`), and Kotlin calls
JNI functions (`rs-unified-sdk-jni`). The reasons: one way to write bindings
across the repository, no code generator and no JNA library to carry on Android,
and our own say in what crosses the boundary and how a failure does.
`rs-shielded-wallet-ffi` shows the two side by side for a small library.

## Commits, pull requests, and what to run before pushing

- **Conventional Commits, with the repository's own scope list.** Types and
  scopes are enforced by `.github/workflows/pr.yml`. The subject starts
  lowercase. A change that spans packages uses no scope rather than an
  invented one (`deps` is not a scope; `rs-platform-wallet-ffi` changes use
  `platform-wallet`).
- **`!` means consensus-breaking.** `feat!:` and `fix!:` are reserved for
  changes that would fork the network if rolled out unevenly: protocol rules,
  state-transition shapes, the fee model, anything nodes must agree on.
  Removing a public Swift symbol or an `extern "C"` function is ordinary
  `feat:` or `refactor:` work described in the PR body.
- **Design documents are working artifacts.** A spec or plan written to drive
  a change stays in the working tree and is never staged in this repository.
  Stage with explicit paths. Facts worth keeping after merge go into a code
  comment, a test name, the PR description, or a GitHub issue. When the work
  ships, a spec with lasting value goes to the private `dashpay/design-specs`
  repository under `platform/<topic>/`, private because specs hold cost
  analysis, attack paths and review logs.
- **Local gate before pushing.** The exhaustive pass is CI's job; the local
  pass is scoped to what changed:

  ```bash
  cargo fmt --all
  cargo clippy -p <crate> --all-features --all-targets -- -D warnings
  cargo check --workspace --all-targets          # after any field or signature change
  cargo check -p drive --no-default-features --features verify   # when touching src/verify/**
  cargo test -p <crate> <filter>                 # the tests for the change, not the suite
  ```

  Do not block a push on the full `drive-abci` suite; it runs for a quarter of
  an hour and CI runs it anyway.

## Checklists

**Adding a new generation of a versioned method**

1. Copy `vN/` to `v(N+1)/`, make the change there, leave `vN/` byte-identical.
2. Add the `N+1 =>` arm to the dispatcher and extend `known_versions`.
3. Bump the method's number in the unreleased protocol version's tables only.
   If that protocol version already has a new table constant, amend it.
4. Move or write the behaviour tests in `v(N+1)/` against
   `PlatformVersion::latest()`; pin `vN/`'s tests to `PlatformVersion::get(n)`.
5. Add a test that runs both versions through the dispatcher.

**Editing a shipped generation in place**

1. Only when the edit cannot modify consensus at any protocol version that
   selects the module: unreachable by construction there, or output-identical.
2. Comment the edited lines with why they are inert for those versions.
3. Add a test that runs the module at the last shipped protocol version and
   shows the outcome unchanged.
4. Add an "In-place changes to shipped generations" section to the pull
   request description: each edited generation, the versions that select it,
   and the reason consensus cannot change there.

**Changing a limit or a fee**

1. A number: add or update the `SystemLimits` (or `*_constants`) field, backfill
   shipped tables with the old value, add the next table for the unreleased
   protocol version.
2. A fee: add or amend the unreleased protocol version's named `FEE_VERSION*`
   schedule; do not touch `fee_version_number` unless storage rates changed and
   you have read its consumers.
3. The method reads the table. No new `vN` unless the logic changed.

**Adding a consensus error**

1. New file under `errors/consensus/{basic,state,signature,fee}/<domain>/` with
   the standard derive stack, private fields, `new()`, getters, and the
   ordering banner.
2. Append the variant to its sub-enum; add the `From` impl for
   `ConsensusError`.
3. Assign the next free code in the band in `codes.rs`.
4. If JavaScript branches on it, mirror the code in
   `packages/wasm-dpp2/src/consensus_error.rs`.

**Adding a check to a state transition**

1. Pick the tier from the table above by what the check reads.
2. Put it in `<transition>/<tier>/v(N+1)/` if the transition has shipped, or
   in the existing `vN` if that generation is still unreleased.
3. Return it through `ConsensusValidationResult`; never `Err`.
4. Test the rejection through `process_raw_state_transitions`, and test that
   the previous protocol version still accepts the input.
5. If the condition only shows when the write is applied, find what validation
   can read to refuse it first. Never roll the write back and run the
   transition again as a refusal.
6. Decide whether the refusal is paid from
   [Paid and unpaid refusals](#paid-and-unpaid-refusals), and assert
   `PaidConsensusError` or `UnpaidConsensusError` in the block test. For an
   unpaid one, also test that `check_tx` gives it.

**Adding GroveDB structure**

1. Put the key constant and the `*_path()` / `*_path_vec()` pair in the area's
   `paths.rs`. A new root key goes where writes below it are rare; see
   [The GroveDB Structure](../drive/grovedb-structure.md#the-shape-of-a-layer).
2. Build it in one function that both `create_initial_state_structure` and the
   protocol upgrade (`transition_to_version_N`) call, in the same order, so a
   fresh chain and an upgraded one hold the same state.
3. Describe it in the `structure.rs` beside that `paths.rs`, from the same
   constant, with `since` set to the protocol version that introduces it and
   the element flags it is written with.
4. Regenerate the exported file and commit it:
   `UPDATE_GROVEDB_STRUCTURE=1 cargo test -p drive --lib structure::tests`.
5. Make sure something writes to the new nodes under test: a fixture in
   `structure/tests.rs`, or a strategy test (every chain they run is checked
   against the description). `UNVERIFIED` is empty; keep it that way.
6. The pull request gets a comment with a link to the structure viewer
   showing the new nodes. Check that it shows what you meant to add.

**Adding a query end-to-end**

1. Proto message in `packages/dapi-grpc/protos/platform/v0/platform.proto`,
   registered in `build.rs`'s versioned request and response lists.
2. Drive query type and prover, then `drive::verify` method with its
   `FeatureVersion` slot, with a prover-verifier round trip test.
3. `drive-abci` handler under `query/<name>/{mod.rs,v0/}` dispatching on the
   request version against `drive_abci.query` bounds.
4. `drive-proof-verifier` `FromProof` wrapper, then the `rs-sdk` `Query` and
   `Fetch`/`FetchMany` impls per the checklist in `packages/rs-sdk/README.md`.
5. Genesis test data and a recorded test vector so the SDK test runs offline.
