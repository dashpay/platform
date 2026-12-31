# Put Operations

Reading data from Platform is handled by `Fetch`. *Writing* data -- creating documents,
deploying contracts, registering identities -- is handled by the put operation traits.
This chapter covers the write path through the SDK: how state transitions are built,
signed, broadcast, and confirmed.

## The Problem

Writing to Platform is fundamentally different from reading. A read is a simple
request/response: send a query, get back a proof. A write involves multiple steps:

1. Determine the correct nonce for the identity.
2. Build a state transition from the data to be written.
3. Sign the transition with the identity's private key.
4. Broadcast the signed transition to the network.
5. Wait for the transition's result.
6. Authenticate the proof and require the guarantee the application needs.

Each step can fail independently, and the SDK needs to handle all of them coherently.

## The PutDocument Trait

The primary write trait for documents is `PutDocument`, defined in
`packages/rs-sdk/src/platform/transition/put_document.rs`:

```rust
#[async_trait::async_trait]
pub trait PutDocument<S: Signer<IdentityPublicKey>>: Waitable {
    async fn put_to_platform(
        &self,
        sdk: &Sdk,
        document_type: DocumentType,
        document_state_transition_entropy: Option<[u8; 32]>,
        identity_public_key: IdentityPublicKey,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<StateTransition, Error>;

    async fn put_to_platform_and_wait_for_response(
        &self,
        sdk: &Sdk,
        document_type: DocumentType,
        document_state_transition_entropy: Option<[u8; 32]>,
        identity_public_key: IdentityPublicKey,
        token_payment_info: Option<TokenPaymentInfo>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Document, Error>;
}
```

There are two methods:

- **`put_to_platform`** broadcasts the transition and returns immediately. You get back
  the `StateTransition` that was broadcast but no confirmation that it was applied.
- **`put_to_platform_and_wait_for_response`** broadcasts and then waits for a
  proof-backed result. Ordinary document types require `ExecutionProved` and return
  the executed `Document`. For `indexOnly` types, it accepts `AffectedState` and
  returns the document entry at the proof's block; this does not prove that the put
  executed.

## The Nonce-Build-Broadcast-Wait Pipeline

Let's walk through `put_to_platform` step by step:

### Step 1: Get the Nonce

```rust
let new_identity_contract_nonce = sdk
    .get_identity_contract_nonce(
        self.owner_id(),
        document_type.data_contract_id(),
        true,  // bump_first: increment the nonce
        settings,
    )
    .await?;
```

Every identity has a nonce that increments with each state transition targeting a
specific contract. The SDK caches nonces internally and bumps them optimistically.
`bump_first: true` means "give me the next unused nonce."

The SDK's nonce management is sophisticated:

- Nonces are cached per `(identity_id, contract_id)` pair.
- If the cache is older than the staleness timeout (default 20 minutes), the SDK
  re-fetches from Platform.
- If Platform reports a higher nonce than the cache, the cache is updated.
- A filter mask (`IDENTITY_NONCE_VALUE_FILTER`) is applied to keep the nonce in
  the valid range.

A remembered nonce goes stale when another client writes for the same identity on the
same contract: that client uses the number this one would use next. Platform then
refuses the write that carries it on arrival, with nothing applied or charged. A
write on another contract counts separately and changes nothing here.

Writes that build, sign and send in one call go through `Sdk::sign_and_send`,
which signs such a write again with a new nonce and sends it once more. It does so
only when all of this holds:

- every node that was sent the transition refused it, for a nonce used already;
- the nonce came from the cache and went to no other transition;
- a proof shows the nonce used, and the node asked does not know the refused bytes;
- the document it changes, if any, is still there and at the revision the write was
  built on, as Platform charges for refusing the write otherwise. An erase, a delete
  of an `indexOnly` entry, a moderation of a document and an approval of a team
  action are never sent again.

In every other case, and for a transition the caller signed, the refusal is
returned as it is.

### Step 2: Build the Transition

The SDK decides whether to create a new document or replace an existing one based
on the document's revision:

```rust
let transition = if self.revision().is_some()
    && self.revision().unwrap() != INITIAL_REVISION
{
    // This is an update -- create a replacement transition
    BatchTransition::new_document_replacement_transition_from_document(
        self.clone(),
        document_type.as_ref(),
        &identity_public_key,
        new_identity_contract_nonce,
        settings.user_fee_increase.unwrap_or_default(),
        token_payment_info,
        signer,
        sdk.version(),
        settings.state_transition_creation_options,
    )
} else {
    // This is a new document -- generate entropy and create
    let (document, entropy) = match document_state_transition_entropy {
        Some(entropy) => (self.clone(), entropy),
        None => {
            let mut rng = StdRng::from_entropy();
            let mut document = self.clone();
            let entropy = rng.gen::<[u8; 32]>();
            document.set_id(Document::generate_document_id(
                &document_type.data_contract_id(),
                &document.owner_id(),
                document_type.name(),
                entropy.as_slice(),
                new_identity_contract_nonce,
                sdk.version(),
            )?);
            (document, entropy)
        }
    };

    BatchTransition::new_document_creation_transition_from_document(
        document,
        document_type.as_ref(),
        entropy,
        &identity_public_key,
        new_identity_contract_nonce,
        settings.user_fee_increase.unwrap_or_default(),
        token_payment_info,
        signer,
        sdk.version(),
        settings.state_transition_creation_options,
    )
}?;
```

For new documents, the SDK generates 32 bytes of entropy (unless you provide your own)
and derives the document ID from it and, from protocol version 14, from the identity
contract nonce it just fetched. `sdk.version()` tracks the network's protocol version,
so the SDK switches derivation when the network does. Because the ID depends on the
nonce, the ID on the document you pass in is a placeholder: use the ID of the confirmed
document that `put_to_platform_and_wait_for_response` returns.

The JavaScript SDK follows the same pipeline. `sdk.documents.create` goes through
`put_to_platform_and_wait_for_response` and hands the confirmed document back. An app
that builds the transition itself (to sign it separately or cache the signed bytes)
gets the derivation from `wasm-dpp2`: `new DocumentCreateTransition({ document,
identityContractNonce })` derives the ID from the document's entropy and the nonce for
the network's protocol version (`platformVersion` option, latest by default), writes it
onto the transition and back onto `document`, and the transition is then batched, signed
and broadcast as before. The IDs such a transition carries are final; nothing has to be
hashed on the app side.

### Step 3: Validate Structure

Before broadcasting, the SDK validates the transition's basic structure:

```rust
ensure_valid_state_transition_structure(&transition, sdk.version())?;
```

This catches obvious errors (wrong field types, missing required fields) before
the transition hits the network, saving a round-trip.

### Step 4: Broadcast

```rust
transition.broadcast(sdk, Some(settings)).await?;
```

This sends the serialized transition to a DAPI node.

## The BroadcastStateTransition Trait

`BroadcastStateTransition` is implemented on `StateTransition`. Choose the wait
method according to the guarantee the application needs:

| Method | Behavior |
|---|---|
| `broadcast` | Returns `Ok(())` when the node accepts the submission; this does not prove execution. |
| `wait_for_response` | Requires execution evidence from the state proof or a verified success receipt for an already submitted transition. |
| `wait_for_affected_state` | Verifies a result for an already submitted transition, accepting `AffectedState` or `ExecutionProved`. |
| `broadcast_and_wait` | Broadcasts, then performs the strict execution wait. |
| `broadcast_and_wait_for_affected_state` | Broadcasts, then performs the affected-state wait. |

Each wait method also has a `_with_metadata` variant returning
`(T, ResponseMetadata)`. The signed `metadata.height` identifies the block whose
state the proof authenticates; use it when persisting proof-attested balances.

An `AffectedState` proof authenticates the keys derived from the transition and
their values at the proof's block. It cannot establish that this particular
transition executed. This applies to contract moderation and fee claims,
contract updates, creates and deletes of indexOnly documents, and other
snapshot-only families documented by the trait. Typed moderation, fee-claim and
document helpers already choose the affected-state wait.

From protocol version 16 it applies to a delete of any document. The proof of a
delete holds the document's absence, and the same absence is there when the
document never existed or when an earlier delete, a moderator, a `ttl` or a
consuming create removed it. `Sdk::document_delete` returns on that proof. To
require proof that the delete itself executed, wait with `broadcast_and_wait`,
which then needs the verified receipt.

A strict wait returns `Error::ExecutionNotProved` when a valid affected-state
proof lacks execution evidence. After an accepted or possibly delivered
broadcast, `broadcast_and_wait` wraps that error in
`Error::StateTransitionResultUnconfirmed`. The transition may have executed.
If the application can use a snapshot, call `wait_for_affected_state` on the
same submitted transition without broadcasting it again.

A refusal Platform charged for carries its verified receipt when the SDK has
one: `Error::refusal_receipt` returns the block height, the nonzero code and
`gas_used`, the fee in credits the block's result records for the transition
(the storage, processing and archive fee of what its payer paid, before
storage refunds and without any part of the processing fee left owing as
debt). The receipt is attached in one place,
`StateTransitionBroadcastError::proved_by`, and only when its code is the
reported one. It does not change how the error is classified: a batch, a data
contract create or update, an identity update, a key limits update, a contract
moderation or a contract fee claim settles as Platform's refusal, and any other
kind stays `Error::StateTransitionResultUnconfirmed` with the receipt inside it.
A wait after a separate broadcast (`wait_for_outcome`, `wait_for_response`,
`wait_for_affected_state` and `Sdk::wait_for_raw_outcome_in_version`) settles a
refusal the same way, through the same `settle_refusal`, so the two paths never
classify one refusal differently. Its other failures are returned as the wait
ended with them, as before.

When the wait's answer carries the state of the refused transition's keys around
its block, the SDK reads it beside the receipt and attaches it in the same
place: `Error::refusal_state_around_block` returns `before`, the keys at the
block before the receipt's block, and `after`, the same keys at the receipt's
block, each verified against the quorum signature of its own block. The pair
shows what the block changed in those keys, so the other transitions of that
block are part of it; the cost of this one transition is the receipt's
`gas_used`. A wait asks for the pair from protocol version 16 unless
`PutSettings::prove_state_before_block` is `Some(false)`. A refusal without a
pair (the request was off, the node did not prove it, the receipt came from a
block read after the wait, or the kind has no reader) is an ordinary answer. A
pair that does not verify fails the whole answer, as a state before the block
that does not verify fails a success. Like the receipt, the pair does not change
how the error is classified: inside `Error::StateTransitionResultUnconfirmed` it
proves what those keys held around the block that refused these bytes, not
that the kind's own flow has accounted for the refusal. A batch intent's
refusal (`BatchError::Refused` with its `BatchRefusal`, and
`BatchError::MissingDetail`) carries the pair beside its receipt as
`state_around_block`, taken from the same join, so the receipt and the pair of
a refused batch are attached by the same rule as any other refusal's.

### The Wait Mechanism

Both wait policies use the `WaitForStateTransitionResult` gRPC endpoint with the
transition's hash and request a proof.
`BroadcastStateTransition::wait_for_outcome` verifies the GroveDB proof and
trusted quorum signature and returns a `StateTransitionWaitResult`. Its
`outcome` holds the verified result, the state proof's guarantee and the
optional owner balance. Its `metadata` identifies the state proof's block.
The optional `receipt` proves inclusion and the execution code at its own
block, which can be earlier. A verified receipt with code zero satisfies a
strict wait even when `outcome.guarantee()` is `AffectedState`.

The wait request can also ask the node for the state of the same keys at the
block before the one that executed the transition (`prove_state_before_block`).
The two state proofs then show what that block changed. Neither of them shows
that the transition is in that block. The receipt does: the block's header and
block id, signed by the quorum, and the Merkle paths of the transaction to the
header's `data_hash` and of its execution result to `results_hash`. The result
path matters as much as the transaction path: being in a block does not mean a
transition executed, and the path proves the code. A node sends the state
before the block only beside the receipt.

From protocol version 16 every SDK wait is a version 1 wait that asks for the
state before the block, unless `PutSettings::prove_state_before_block` is
`Some(false)`, and returns it as `StateTransitionWaitResult::state_before_block`.
Below protocol version 16 the SDK waits with version 0 and does not ask. An
answer without the state before the block is an ordinary one
(`StateBeforeBlockVerification::NotInResponse`): the wait reached the node after
the transition's block was finalized, or the node could not build the receipt.

The answer is read with
`drive_proof_verifier::verify_state_transition_result_around_block`, which
verifies the signature of each state proof and the receipt, and requires:

- the receipt's block id to be the one the answer's proof is signed under;
- the block id the receipt's header follows to be the one the proof of the
  state before is signed under;
- a receipt whenever the answer carries the state before the block.

An SDK wait first checks the receipt against the exact bytes it submitted, that
a state proof of the receipt's own height is signed under the receipt's block
id, and that an answer carrying the state before the block carries a receipt of
the block between the two proofs (`verify_wait_inclusion`). It refuses the
answer otherwise. For a split-form transition those bytes are not the legacy
form the state proofs are read with, so the SDK then reads the state proofs with
`verify_state_transition_result_around_verified_inclusion`, which takes the
receipt it verified instead of verifying it again and keeps the other rules.

A transition that a block refused after its signer paid is in that block as an
executed one is, so a node proves its keys around the block too. A version 1
answer carries that pair beside the error: `state_before_block`, and
`state_after_block` for what a success carries as its own proof, which a
refusal has no place for. A node sends both sides beside the receipt of that
block, or neither. `verify_wait_inclusion` holds the pair to the receipt's
block by the same two block id checks, and
`drive_proof_verifier::verify_state_transition_refusal_around_verified_inclusion`
reads it beside the verified receipt. Nothing of the transition executed, so
both sides are read as the state before a block is, each key a value or absent,
and the two differ by what the block changed: the fee the refusal cost, and
whatever other transitions of the block did to the same keys. It refuses a pair
without a receipt, a receipt of another block, a receipt with code 0, and one
side without the other.

The signature authenticates the state root, protocol version, height, time and
core-chain-locked height through the state ID, and the vote's chain ID, height,
round and block ID. The trusted quorum is selected by its type, hash and
core-chain-locked height. The response's epoch is not signed and is not used to
construct the proof-verification block information. Rust metadata-returning
waits expose the signed height alongside that unsigned epoch. JavaScript
full-transition waits expose the same fields through
`StateTransitionWaitResult.metadata`, including `metadata.height`.

From protocol version 14 the proof of an owned, fee-paying transition (document
and token batches, contract creates and updates, identity updates and key limit
updates, contract moderation) also carries the credit balance of the owner
after it, read from the same state as the result, so a wallet learns what the
write left it with without a second query. The verified
`StateTransitionProofOutcome` hands it out through `owner_balance()` (`None`
for a proof made at an earlier version or a transition without an owner);
`wait_for_document_and_owner_balance` and
`put_to_platform_and_wait_for_response_with_owner_balance` return it next to
the document. The balance is a snapshot at the proof's block: it may already
include later transitions of the same identity.
`put_to_platform_and_wait_for_response_with_owner_balance_and_metadata` also
returns the verified response metadata, whose `height` is that block, so a
wallet keeping the balance can order it against balances it read elsewhere; it
checks the proof as strictly as `put_to_platform_and_wait_for_response` does
(this write must be proved executed unless the document type is indexOnly),
where `put_to_platform_and_wait_for_response_with_owner_balance` accepts an
affected-state snapshot for any document type. For a DPNS registration,
`Sdk::register_dpns_name_with_owner_balance_and_metadata` returns the
registration result with the balance and metadata of the domain's proof, the
registration's last write. For a DashPay profile,
`Sdk::create_profile_with_owner_balance_and_metadata` and
`Sdk::update_profile_with_owner_balance_and_metadata` return the confirmed
profile document with the balance and metadata of its proof, which must show
the write executed. A wait that asks for no proof
but sets `request_user_balance` gets the owner's balance back unverified, as
the response's `success_with_owner_balance` result, read from a Drive state at
or past the block that executed the write; that works for any transition with
an owner.

The protocol version signed with the proof selects the layout the proof is
checked against. Validation and decoding follow the SDK's stored version, or
the signed version when it is newer and known to this build, also for a pinned
SDK: a producer's version can raise those rules but never lower them. An SDK
at protocol 14 therefore verifies an outcome produced at protocol 13, whose
`owner_balance()` is `None`, while an outcome signed as protocol 14 must prove
the balance: a proof without it is refused, never retried as the older layout.
An outcome signed by a protocol newer than any this SDK build knows is checked
with the newest layout and rules the build knows, so results stay verifiable
after that protocol activates while it keeps that layout. A protocol that
changes the layout needs an SDK update. Its outcomes that return data are
expected to fail verification, but an outcome proved by absence, such as a
document delete, could still verify at a location the newer protocol no longer
uses. The signature binds the protocol version to the state root, and an
unpinned SDK raises its stored version to the producer's only after the
signature and freshness checks pass, and never to a version this build does not
know. Document query answers signed at an older version than the SDK's, unlike
outcomes, are not verified (see
[The Internal Fetch Pipeline](fetch-traits.md#the-internal-fetch-pipeline)).

### Timeout Handling

`wait_for_response` supports an optional timeout:

```rust
match wait_timeout {
    Some(timeout) => {
        tokio::time::timeout(timeout, future)
            .await
            .map_err(|_| Error::TimeoutReached(timeout, details))?
    }
    None => future.await,
}
```

Without a timeout, the wait is unbounded. For production use, always set a timeout
via `PutSettings`.

## The Waitable Trait

`Waitable` provides type-specific post-processing after a broadcast:

```rust
#[async_trait::async_trait]
pub trait Waitable: Sized {
    async fn wait_for_response(
        sdk: &Sdk,
        state_transition: StateTransition,
        settings: Option<PutSettings>,
    ) -> Result<Self, Error>;
}
```

Each type implements this differently:

**DataContract and Vote**: straightforward delegation:

```rust
impl Waitable for DataContract {
    async fn wait_for_response(
        sdk: &Sdk,
        state_transition: StateTransition,
        settings: Option<PutSettings>,
    ) -> Result<DataContract, Error> {
        state_transition.wait_for_response(sdk, settings).await
    }
}
```

**Document**: extracts the single document from the batch transition result:

```rust
impl Waitable for Document {
    async fn wait_for_response(
        sdk: &Sdk,
        state_transition: StateTransition,
        settings: Option<PutSettings>,
    ) -> Result<Self, Error> {
        // Verify this is a batch transition with exactly one document
        let doc_id = /* extract from transition */;

        let mut documents: BTreeMap<Identifier, Option<Document>> =
            state_transition.wait_for_response(sdk, settings).await?;

        documents.remove(&doc_id)
            .ok_or(Error::InvalidProvedResponse(...))?
            .ok_or(Error::InvalidProvedResponse(...))
    }
}
```

**Identity**: handles the "already exists" case specially by falling back to a fetch:

```rust
impl Waitable for Identity {
    async fn wait_for_response(
        sdk: &Sdk,
        state_transition: StateTransition,
        settings: Option<PutSettings>,
    ) -> Result<Self, Error> {
        match state_transition.wait_for_response(sdk, settings).await {
            Ok(identity) => Ok(identity),
            Err(Error::AlreadyExists(_)) => {
                // Identity already exists -- fetch it instead
                let identity_id = /* extract from transition */;
                Identity::fetch(sdk, identity_id).await?
                    .ok_or(Error::Generic("proved to not exist but said to exist"))
            }
            Err(e) => Err(e),
        }
    }
}
```

## Error Handling at the SDK Level

Errors during put operations fall into several categories:

- **Nonce errors**: The cached nonce was stale. The SDK refreshes nonces on broadcast
  failure: `sdk.refresh_identity_nonce(&owner_id).await`. A write that signs and sends
  in one call is then signed and sent once more when that is safe (see
  [Step 1](#step-1-get-the-nonce)), so the error that remains is one to handle
- **Broadcast errors**: The network rejected the transition. Returned as
  `StateTransitionBroadcastError`.
- **Proof errors**: The proof verification failed. Returned as `DriveProofError` with
  the raw proof bytes and block info for debugging.
- **Timeout errors**: The transition was not included in time. Returned as
  `TimeoutReached` with the timeout duration and a description.
- **Conversion errors**: The proof result could not be converted to the expected
  type. Returned as `InvalidProvedResponse`.

## PutSettings

All put operations accept optional `PutSettings`:

```rust
pub struct PutSettings {
    pub request_settings: RequestSettings,
    pub identity_nonce_stale_time_s: Option<u64>,
    pub user_fee_increase: Option<u16>,
    pub wait_timeout: Option<Duration>,
    pub state_transition_creation_options: Option<...>,
}
```

The most important field is `wait_timeout`. In production, always set it to avoid
hanging indefinitely.

## Rules

**Do:**

- Use `put_to_platform_and_wait_for_response` when you need confirmation.
- Use `put_to_platform` when you want fire-and-forget semantics.
- Always set `wait_timeout` in production.
- Let the SDK manage nonces -- do not manually set them.
- Handle `Error::AlreadyExists` gracefully, especially for identity creation.

**Don't:**

- Call `broadcast` without eventually calling `wait_for_response` -- you will not know
  if the transition succeeded.
- Retry a failed transition without refreshing the nonce -- the old nonce may be consumed.
- Set `user_fee_increase` to zero in congested networks -- your transition may be deprioritized.
- Provide custom entropy unless you need deterministic document IDs for testing.
- Ignore `TimeoutReached` errors -- they may indicate network issues that affect
  subsequent operations.
