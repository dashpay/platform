# Evo SDK

[![NPM Version](https://img.shields.io/npm/v/@dashevo/evo-sdk)](https://www.npmjs.com/package/@dashevo/evo-sdk)
[![Build Status](https://github.com/dashpay/platform/actions/workflows/release.yml/badge.svg)](https://github.com/dashpay/platform/actions/workflows/release.yml)
[![Release Date](https://img.shields.io/github/release-date/dashpay/platform)](https://github.com/dashpay/platform/releases/latest)
[![standard-readme compliant](https://img.shields.io/badge/readme%20style-standard-brightgreen)](https://github.com/RichardLitt/standard-readme)

TypeScript SDK for building applications on Dash Platform

Evo SDK provides a high-level, strongly-typed interface for interacting with [Dash Platform](https://dashplatform.readme.io/docs/introduction-what-is-dash-platform/) on [supported networks](https://github.com/dashpay/platform/#supported-networks). It wraps the WebAssembly-based [@dashevo/wasm-sdk](../wasm-sdk/) in ergonomic facades covering identities, documents, data contracts, tokens, DPNS, and more. The SDK works in both Node.js and modern browsers.

## Table of Contents

- [Install](#install)
- [Usage](#usage)
- [Facades](#facades)
- [Document queries that need protocol version 14](#document-queries-that-need-protocol-version-14)
- [Ranked queries](#ranked-queries)
- [Querying the elements of a list (`contains`, `containsAny`)](#querying-the-elements-of-a-list-contains-containsany)
- [Document references (`refersTo`)](#document-references-refersto)
- [Building a document create transition by hand](#building-a-document-create-transition-by-hand)
- [Action fees (`actionFeeAgreement`)](#action-fees-actionfeeagreement)
- [Fee shares (`feeShares`)](#fee-shares-feeshares)
- [Immutable properties (`immutable`)](#immutable-properties-immutable)
- [Property constraints (`propertyConstraints`)](#property-constraints-propertyconstraints)
- [How a document type is stored (`documentTypeLayout`)](#how-a-document-type-is-stored-documenttypelayout)
- [What a document costs (`documentCreateCost`)](#what-a-document-costs-documentcreatecost)
- [Chained queries (provable semi-join)](#chained-queries-provable-semi-join)
- [Composite queries (a page plus its sub-queries)](#composite-queries-a-page-plus-its-sub-queries)
- [Keys bound to a contract (`contractKeys`)](#keys-bound-to-a-contract-contractkeys)
- [Giving up a DPNS name](#giving-up-a-dpns-name)
- [Subscribing to state transitions](#subscribing-to-state-transitions)
- [Contributing](#contributing)
- [License](#license)

## Install

```sh
npm install @dashevo/evo-sdk
```

The package is ESM-only (`"type": "module"`). In CommonJS projects, use dynamic `import()`. Requires Node.js >= 22.

## Usage

Queries need a source of quorum public keys so the SDK can verify Platform proofs: trusted mode pre-fetches them from the network's quorum service, and [verified mode](#verified-quorum-keys) proves them from a checkpoint.

```typescript
import { EvoSDK } from '@dashevo/evo-sdk';

const sdk = EvoSDK.testnetTrusted(); // or mainnetTrusted()
await sdk.connect();

const epoch = await sdk.epoch.current();
console.log('Current epoch:', epoch.index);
```

### Configuration

`EvoSDK` accepts the following options:

| Option | Type | Default | Notes |
|--------|------|---------|-------|
| `network` | `'testnet' \| 'mainnet' \| 'local' \| 'devnet'` | `'testnet'` | Target network. |
| `trusted` | `boolean` | `false` | When `true`, pre-fetches quorum keys for proof verification. Required for default query methods. |
| `addresses` | `string[]` | — | Seed masternode addresses. Required for non-trusted devnet; optional for other networks (replaces built-in defaults). |
| `devnetName` | `string` | — | Short name of the devnet (e.g. `'paloma'`). Required when `network: 'devnet'` and `trusted: true` (used to derive the quorum URL); ignored otherwise — only valid when `network === 'devnet'`. |
| `quorumUrl` | `string` | — | Override the trusted-context quorum base URL. Only meaningful when `trusted: true`. Useful for staging endpoints or devnets where the public DNS isn't deployed yet. |
| `verified` | `boolean` | `false` | Prove every Platform quorum key with a DIP 175 proof from a checkpoint instead of trusting the quorum service, which then only relays proofs. Mainnet and testnet only; exclusive with `trusted`. See [Verified quorum keys](#verified-quorum-keys). |
| `checkpoint` | `QuorumProofState` | built-in | Where proofs start from: a ChainLocked block you checked independently. Only valid with `verified: true`. |
| `continuation` | `QuorumProofContinuation` | — | Where a previous session got to, saved from `sdk.verifiedContinuation()`. Exclusive with `checkpoint`; only valid with `verified: true`. |
| `quorumRelays` | `string[]` | public quorum service | 1 to 8 relay base URLs serving `/proofs` (`https`, or `http` on loopback only). Only valid with `verified: true`. |
| `proofs` | `boolean` | `true` | With `false`, a read whose answer is taken from a proof is refused before anything is sent, in most cases with a `Config` error, and that is most reads: contracts, documents, tokens, groups, votes, balances and more. What still works are the reads that need no proof (such as `system.status()`, `system.currentQuorumsInfo()`, `epoch.finalizedInfos()` and `identities.fetchUnproved()`) and a few that ask for one regardless of this setting (such as `identities.contractKeys()`). Mainly intended for mock/offline replay. |
| `version` | `number` | — | Pins the platform protocol version. When unset, the SDK follows the network's protocol version. |
| `logs` | `string` | — | Tracing/log filter for the underlying Wasm SDK. Accepts simple levels (`'info'`, `'debug'`, …) or a full `EnvFilter` string. |
| `settings` | `{ connectTimeoutMs?, timeoutMs?, retries?, banFailedAddress? }` | — | DAPI client transport settings. |

Preset factories are available as convenience: `EvoSDK.testnet()`, `EvoSDK.mainnet()`, `EvoSDK.testnetTrusted()`, `EvoSDK.mainnetTrusted()`, `EvoSDK.testnetVerified()`, `EvoSDK.mainnetVerified()`, `EvoSDK.local()`, `EvoSDK.localTrusted()` (the last two target a dashmate local node), and the devnet factories `EvoSDK.devnet(name, options)` / `EvoSDK.devnetTrusted(name, options)`.

```typescript
// Trusted devnet — quorum URL auto-derived from the devnet name.
const sdk = EvoSDK.devnetTrusted('paloma');
await sdk.connect();

// Non-trusted devnet — explicit addresses required (no quorum context).
const local = EvoSDK.devnet('paloma', {
  addresses: ['https://10.0.0.5:1443'],
});
await local.connect();
```

### Verified quorum keys

`trusted: true` takes quorum public keys from the network's quorum service on trust. On mainnet and testnet, `verified: true` proves each key instead, from a checkpoint built into the SDK, with Dash Core's DIP 175 quorum proofs; the quorum service only relays them, and a relay that lies can delay requests but cannot make the SDK accept a forged key. Nothing is prefetched at `connect()`: a key is proven the first time a response signed by its quorum is verified. Neither `trusted` nor `verified` is on by default.

```typescript
// One key per network: a continuation only resumes an SDK of the network that saved it.
const key = 'dash-continuation.testnet';
const options = {}; // or { quorumRelays: ['https://relay.example'] }
const saved = localStorage.getItem(key);
let sdk: EvoSDK;
try {
  sdk = EvoSDK.testnetVerified({ ...options, continuation: saved ? JSON.parse(saved) : undefined });
  await sdk.connect();
} catch (error) {
  if (!saved) throw error;
  // Start again from the built-in checkpoint. If that works, the saved continuation was
  // the problem, and it would fail every later load too: drop it.
  sdk = EvoSDK.testnetVerified(options);
  await sdk.connect();
  localStorage.removeItem(key);
}

// ... later: proofs grow with the age of the state they start from, so save where they got to.
const continuation = sdk.verifiedContinuation();
if (continuation) localStorage.setItem(key, JSON.stringify(continuation));
```

A continuation is `{ anchor, states }`: an anchor, the newest verified state more than one DKG interval (24 blocks) below the lowest Core height of a response the SDK verified, which a Platform quorum signed (the session's own starting point if it verified none, or if no kept state is that far below it, as with a recent custom checkpoint; a response that fails verification never counts), so the next session can still prove the heights Platform reports, which only rise, including a key verified at a height from evidence up to that interval below it, for a quorum that has just retired; and the newer verified states, so proofs stay short. Save the whole continuation, not just the newest state: Platform's heights are often below it, and no key at or below a lone starting state can be proven. Like the checkpoint, a continuation is trust configuration; only pass back one the SDK saved. A continuation does not record the checkpoint it started from, so it stays trusted after an SDK release replaces that checkpoint; if a release's notes say to, drop saved continuations.

`EvoSDK.mainnetVerified()` is the mainnet counterpart. The public mainnet quorum service does not serve proofs yet, so pass `quorumRelays` that do. `verified` throws on `local` and `devnet`, together with `trusted: true`, or with `quorumUrl`; `checkpoint`, `continuation` and `quorumRelays` throw without it, `checkpoint` and `continuation` together throw, and `connect()` rejects `verified` with `proofs: false`.

Static helpers are also exported:

- `await EvoSDK.setLogLevel(filter)` — configure the underlying Wasm SDK's tracing globally.
- `await EvoSDK.getLatestVersionNumber()` — return the latest Platform protocol version supported by the bundled Wasm SDK.
- `sdk.version()` — the protocol version this SDK currently uses. Unpinned SDKs start at protocol version 14 on every network and ratchet upward from verified response metadata. On mainnet and testnet the Wasm SDK saves the learned version in `localStorage` under `dash-sdk.protocol-version.<network>`. On the next page load a saved version replaces the default only if this build knows it and it is above the default. A restored version can still be behind the network after an upgrade, until the next verified response raises it. A network still on protocol version 13 (a local one on an older release) needs `version: 13`: the default is above it and is never lowered. Passing `version` pins the SDK and disables both the ratchet and the persistence.
- Data contracts fetched through the SDK are cached in the trusted or verified context and, on mainnet and testnet, persisted in `localStorage` under `dash-sdk.contracts.<network>` (`dash-sdk.contracts.<network>.verified` for a verified SDK, so it never starts from contracts proved with trusted keys). The next SDK seeds its cache from that store, so the first proved document query of a later page load needs no contract round trip. A document stamped with a newer `$contractVersion` than the cached contract drops the entry and refetches the contract; `removeCachedContract` clears both the cache and the stored copy.
- `await EvoSDK.maxRankedLimit()` — the hard ceiling on a [ranked / having-range](#ranked-queries) `limit`.
- `await EvoSDK.rankedAverageScale()` — the fixed-point divisor for the `avg` axis of a ranked / having-range result.
- `await EvoSDK.maxPrefixInBranches()` — the hard ceiling on the element count of a branching `in` [prefix pin](#ranked-queries).

## Facades

The SDK organises its API into domain-specific facades, each accessible as a property on the `EvoSDK` instance:

| Facade | Description |
|--------|-------------|
| [`sdk.addresses`](src/addresses/facade.ts) | Query balances and stored public keys, transfer credits, withdraw to L1 |
| [`sdk.identities`](src/identities/facade.ts) | Fetch, create, update, and top up identities |
| [`sdk.batch`](src/batch/facade.ts) | Sign, submit and resolve one ordered list of document, token and fee share actions |
| [`sdk.documents`](src/documents/facade.ts) | Query, create, replace, delete, and transfer documents; aggregate `count` / `sum` / `average` over indexed fields; `ranked` top-K and `having` range queries over ranked indexes |
| [`sdk.contracts`](src/contracts/facade.ts) | Fetch, publish, and update data contracts; moderate them; read and claim their fee pots; read, transfer, sell and buy their [fee shares](#fee-shares-feeshares) |
| [`sdk.tokens`](src/tokens/facade.ts) | Mint, burn, transfer, freeze tokens and query balances |
| [`sdk.dpns`](src/dpns/facade.ts) | Register and resolve Dash Platform names; delete or tombstone a name its owner gives up |
| [`sdk.epoch`](src/epoch/facade.ts) | Query epoch information and evonode proposed blocks |
| [`sdk.events`](src/events/facade.ts) | Subscribe to committed state transitions that match filters, as an async iterable |
| [`sdk.protocol`](src/protocol/facade.ts) | Protocol version upgrade state and voting |
| [`sdk.stateTransitions`](src/state-transitions/facade.ts) | Broadcast and wait for state transitions |
| [`sdk.system`](src/system/facade.ts) | System status, quorum info, and total credits |
| [`sdk.group`](src/group/facade.ts) | Group membership, actions, and contested resources |
| [`sdk.voting`](src/voting/facade.ts) | Contested resource vote states and polls |
| [`sdk.shielded`](src/shielded/facade.ts) | Query shielded pool state, encrypted notes, anchors, and nullifier status. `encryptedNotes(startIndex, count)` reads from a multiple of 2048 only: see its documentation |
| [`sdk.encryptedFor`](src/encrypted-for/facade.ts) | Encrypt and decrypt the byte properties a document type declares `encryptedFor`, for any contract |
| [`sdk.moderationCharters`](src/moderation-charters/facade.ts) | Read a contract's seated charter, its team, proposals and join requests; build join and resignation requests |
| [`sdk.decisionProposals`](src/decision-proposals/facade.ts) | Build, edit, list and read decision proposals; read their polls and vote on them as a masternode |
| [`sdk.decisionProposals.multipleChoice`](src/decision-proposals/multiple-choice-facade.ts) | Build, edit, list and read multiple choice proposals and their choices; read the vote among the choices and vote in it as a masternode |

A `wallet` namespace is also exported with utilities for BIP39 mnemonic generation and validation, BIP44/DIP9/DIP13 key derivation (path helpers included), extended-key conversion (`xprvToXpub`, `deriveChildPublicKey`), key-pair generation and import (`generateKeyPair`, `keyPairFromWif`, `keyPairFromHex`), public-key-to-address conversion, address validation, message signing, Dashpay contact-key derivation, and post-quantum identity keys from a BIP39 seed or mnemonic (`deriveIdentityKey`, `newIdentityKeys` for the keys a new identity registers: four post-quantum keys, and its two key exchange keys where the network has the key exchange contract, and `identitySignerFromSeed`; `identities.checkCreateKeys` and `identities.findFromSeed` check those keys at the network's protocol version and find the identities a seed registered). See [`src/wallet/functions.ts`](src/wallet/functions.ts) for the full list.

## Atomic batches

`sdk.batch.builder(options)` returns a `BatchBuilder`. Pass each action as a tagged
`BatchItem`, or pass the entire array to `sdk.batch.build(items, options)`.
The active protocol limits the count. On a network capped at one, the following
two-item example fails before submission and neither operation is sent separately.

```ts
import { VerifiedBatchFinalState } from '@dashevo/evo-sdk';

const intent = await sdk.batch.builder({ ownerId, balance, identityKey, signer })
  .add({ type: 'documentCreate', document })
  .add({ type: 'token', transition })
  .build();

await intent.submit();
const wait = await intent.wait();
if (wait.result instanceof VerifiedBatchFinalState) {
  for (const item of wait.result.items) console.log(item.itemIndex, item.kind.type, item.entries);
  console.log(wait.result.batchEntries);
}
console.log(wait.metadata.height, wait.guarantee, wait.ownerBalance, wait.executionProved);
console.log(wait.receipt?.blockHeight, wait.receipt?.code, wait.receipt?.gasUsed);
```

Use a document with its original entropy for a create. Building the batch gives that
`Document` the id it is created with, which commits to a nonce reserved then, so read
`document.id` after `build()`. Give each create its own `Document`: one object holds one id.
Supply a `TokenTransition` with nonce `0n` for automatic assignment. Rust reserves the
nonce ranges and signs.
Keep the intent across timeouts. Wait again, resubmit the same signed bytes or
call `resolveByHash()` to look for a verified receipt. Call `reconcileNonces()` to
settle reservations against proved state: it returns `'stillPending'` while no proof
ends the batch, and `'included'` (executed, or refused with a fee) or
`'firstNonceConsumed'` once one does. The last does not say that the batch never executed:
call `resolveByHash()`. A missing receipt proves nothing, since the node asked may not have
it: keep the intent, and sign the items again only once you know that the batch did not
execute. Call `free()` when finished with the intent, also after a refusal: a batch every
node refused on arrival holds its nonces until then.

All four full-transition waits and `BatchIntent.wait()` return a
`StateTransitionWaitResult`. Read the payload through `wait.result`, including
`wait.result.items` for a merged batch. The optional `wait.ownerBalance` is in
credits at `wait.metadata.height`. Check `wait.executionProved` for evidence
from the state proof or a verified success receipt.

A merged `VerifiedBatchFinalState` gives the affected state at `metadata.height`. Each
`BatchItemResult` has its wire index, kind and entries. Shared entries appear in
`batchEntries`. A value may reflect a later item. Unknown kinds use `type: 'other'`
with the original numeric tag where available. Unknown keys retain their raw path
and key. A single item keeps its ordinary proof under `result`.

The `AffectedState` guarantee remains the same with or without a receipt.
Only a verified receipt establishes inclusion and the execution code at its
own block height. An absent receipt leaves merged execution unresolved.
Strict `broadcastAndWait` and `waitForResponse` accept a result whose proof
only authenticates the affected state (a merged snapshot, a balance transfer,
an identity create or a document delete from protocol version 16, among others)
only with a verified receipt carrying code zero. A verified nonzero code proves
a paid refusal. A V1 transition refusal without a receipt leaves execution
unresolved and raises
`ExecutionNotProved`, except that `broadcastAndWait` still settles the refusal
of a batch, a contract create or update, an identity update, a key limits
update, a contract moderation or a contract fee claim when a proved block shows
it. `broadcastAndWait` returns a proved refusal as Platform's verdict only for
those kinds and leaves any other kind's unconfirmed: an asset-lock or
address-funded flow cannot account for its charge, and a transfer or withdrawal
of an identity's credits is a payment to reconcile. A node
that reports it could not build the proof is a node failure: the wait asks
another node. Check the original transaction before resubmitting. Use `waitForAffectedState` or
`broadcastAndWaitForAffectedState` to accept a verified snapshot alone. From
protocol version 16 every wait, a batch intent's included, uses V1 and asks for
a receipt; below it, every wait uses V0.

A refused write's `WasmSdkError` carries the verified receipt of the refusal
as `refusalReceipt` when the SDK verified one: a quorum-signed block at
`blockHeight` holds the exact transition sent, refused with the nonzero
`code`, and `gasUsed` is the fee in credits that block's result records for
it, what Platform charged for the refusal (storage, processing and archive
fee, before storage refunds; any part of the processing fee the payer's
balance could not cover is left out). The receipt settles nothing on its own:
read `isResultUnconfirmed` first. When it is `true` the outcome is still
unconfirmed, receipt or not, and the original operation has to be
reconciled; when it is `false` the refusal is Platform's verdict. Kinds whose
refusal stays unconfirmed get a receipt only when the wait's answer carried
one. A batch intent's refusal keeps its receipt in `batchError.refusal`.
`waitForResponse`, `waitForAffectedState` and `waitForRawStateTransition` after
a separate broadcast settle a refusal exactly as `broadcastAndWait` does: any
kind but those listed above reports it unconfirmed (`isResultUnconfirmed`
`true`). They give the same error too: the refusal's own `kind` and `code`,
`isResultUnconfirmed`, `refusalReceipt`, `refusalStateAroundBlock` and
`isRetriable` (`false`) are those `broadcastAndWait` gives for the same answer.
Only `message` differs: it names no broadcast, as the wait did not send.
One case differs in `isResultUnconfirmed`. From protocol version 16 a strict
wait (`waitForResponse`, or `waitForRawStateTransition` asking for proved
execution) whose refusal no receipt proves ends with kind `ExecutionNotProved`
and code -1 either way, and that error has `isResultUnconfirmed` `true` from
`broadcastAndWait` but `false` from the wait after a separate broadcast. Treat
`ExecutionNotProved` as an unknown outcome in both: reconcile the transition
before sending another.

When the SDK also verified the state of the refused transition's keys around
the block that refused it, the error carries it as `refusalStateAroundBlock`
beside `refusalReceipt`: `before` is what those keys held at the block before
`refusalReceipt.blockHeight` and `after` what they held at that block, each in
the shape of a wait's `stateBeforeBlock.verified` with its own block's
`metadata`. The pair shows what the block changed in those keys, the other
transitions of that block included; the cost of the refusal alone is
`gasUsed`. It is `undefined` when the node sent no pair (the wait asked for no
state before the block, the network runs a protocol version before 16, or the
node did not prove it), which is an ordinary answer; a pair that does not
verify fails the whole answer instead. Like the receipt, it settles nothing:
read `isResultUnconfirmed` first. A batch intent's refusal carries its pair in
`batchError.refusal.stateAroundBlock`, beside `batchError.refusal.receipt`.

A `BatchError` with kind `InsufficientBalance` gives `required` and `found` in
credits. The local check covers the fee floor. The node may require a higher
reserve at admission. If it reports a failing item, the error has kind
`Refused` and exposes `required` and `found` alongside `refusal.itemIndex`.
Fund the difference to preserve atomicity. An app can
give each new user the reserve once by funding their identity or transferring
credits. Success charges actual costs and leaves unused credits available.
For a refusal, `error.refusal` carries a `consensusError` or `missingDetail`,
an optional `itemIndex` and an optional receipt. Local preflight takes the index
from the DPP error. Treat remote details and indices as hints. Only
`provedIncludedPaid` indicates a proved paid refusal.

### The id of a write

The id under which the network knows a write, which `waitForStateTransitionResult`
looks up and a block explorer shows, is the SHA-256 of the transaction that was
sent. From protocol version 16 `sdk.batch` and `signIdentityTransition` send the
signature beside the transaction, which is then not `stateTransition.toBytes()`.
Take the id from what was sent:

```ts
const toHex = (bytes: Uint8Array) =>
  Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');

// A batch, after submit(): the last attempt is the one that was sent.
const attempts = await batchIntent.attempts();
const batchId = toHex(attempts[attempts.length - 1].id());

// A single write signed with sdk.stateTransitions.signIdentityTransition():
const writeId = toHex(identityIntent.currentAttempt.id());

// A single write signed with sign() or signWithPrivateKeyBytes() and sent with
// broadcastStateTransition() or broadcastAndWait(): its signature is inside.
const transitionId = stateTransition.hash(false);

const status = await sdk.stateTransitions.waitForStateTransitionResult(batchId);
```

`attempt.id()` is right at every protocol version. `hash(false)` is the SHA-256 of
`toBytes()`, which is the id only when those bytes are what was sent. On a
transition whose signature travels beside it (`batchIntent.transition`, and the
`stateTransition` of a subscription event, whose id is `stateTransitionHash`) it
throws an `InvalidArgument` error, and so do the calls that would send that
transition or wait for it: pass them the `RawStateTransition` instead
(`waitForRawStateTransition`). Only the object the SDK gave you knows this. A copy
made with `StateTransition.fromBytes`, or through a typed class
(`BatchTransition.fromStateTransition(t).toStateTransition()`), hashes to a value
that is not an id, so do not take one from it.

## The state before the block

From protocol version 16 a wait also asks the node for a proof of the same keys
at the block before the one that executed the transition. Every
`StateTransitionWaitResult` carries the answer as `stateBeforeBlock`:

```ts
const wait = await sdk.stateTransitions.broadcastAndWait(stateTransition);
const before = wait.stateBeforeBlock.verified; // StateBeforeBlock | undefined
if (before) {
  // Block wait.metadata.height - 1, verified against its own quorum signature
  console.log(before.metadata.height, before.metadata.timeMs);
  console.log(before.result, before.ownerBalance); // the keys before the block, wait.result after it
} else {
  console.log(wait.stateBeforeBlock.type); // 'notInResponse' | 'notReadable'
}
```

`before.result` uses the proof result classes of `wait.result` (a batch is read
per item as a `VerifiedBatchFinalState`). `before.ownerBalance` is the owner's
balance in that block for the kinds whose proof carries it. A missing state
before the block (`notInResponse`) is normal: a node proves it only when the
wait reached it before that block was finalized, and within its limits. It
comes only beside the transition's receipt in that block, so `wait.receipt` is
set whenever `stateBeforeBlock.type` is not `notInResponse`.
`notReadable` means this SDK cannot read the one the node sent. One that the
node sent and that does not verify fails the whole wait. Pass
`{ proveStateBeforeBlock: false }` in the settings to not ask for it. The
typed facade methods (`documents.create`, `tokens.mint` and the like) keep
returning their values and do not expose it; use `sdk.batch`,
`stateTransitions.signIdentityTransition` or the `stateTransitions` waits.
The writes of [fee shares](#fee-shares-feeshares) are the exception: they
resolve to the wait's result, with `result` typed as the state it is.

## Document queries that need protocol version 14

Ranked and `having` queries, `contains` and `containsAny`, `timeRange` and `integerRange` selections, chained and composite queries, several `in` clauses in one documents query, and a `startAt` / `startAfter` cursor on a document type whose documents are summed are served from protocol version 14. Until a verified answer shows the network running it, the SDK refuses such a query without sending it, with a `ProtocolVersionNotActive` error naming the feature, and no node is banned:

```ts
try {
  return await sdk.documents.ranked(query);
} catch (e) {
  if (e.name !== 'ProtocolVersionNotActive' || e.isRetriable) throw e;
  // The network does not serve ranked queries yet: hide the leaderboard.
}
```

A fresh SDK asks the network for its version once before the first such query, so it does not have to be seeded at the network's version. An SDK pinned below 14 keeps refusing these queries after the network activates 14 (the message says it is pinned): raise the pin. A query that cannot be answered as asked, for example `groupBy` on `sdk.documents.query`, which returns the documents themselves, is refused before sending with an `InvalidArgument` error. See [Protocol Versions in the SDK](../../book/src/sdk/protocol-versions.md).

## Ranked queries

From protocol version 14, a contract index can declare `rankedCountable`, `rankedSummable` or `rankedAverageable`. Against such an index the SDK can answer "which groups score highest?" with a proof, in `O(log n + k)`, without walking every group:

```ts
// The three best restaurants by average grade.
const page = await sdk.documents.ranked({
  dataContractId: RESTAURANTS,
  documentTypeName: 'review',
  groupBy: 'restaurantId',
  aggregate: { type: 'avg', property: 'grade' },
  limit: 3,
});

for (const entry of page.entries) {
  // `value` is exact fixed point for the avg axis — divide by `page.valueScale`,
  // never by a hardcoded constant. `valueAsNumber` is a lossy display helper.
  console.log(entry.rank, entry.groupValue, Number(entry.value) / Number(page.valueScale));
}
```

`limit` is required and capped at `await EvoSDK.maxRankedLimit()` (a hard reject, not a clamp). `offset` skips ranks — `{ limit: 1, offset: 4 }` is "the 5th best" — and has no ceiling, because the skipped region is attested rather than walked.

### Pinning a compound index

A compound ranked index keeps one ordered secondary per prefix value, with no ordering across prefixes, so a ranked read has to name the prefixes it descends into. `where` pins each leading index property:

```ts
// The best-rated restaurants in either of two cities.
const page = await sdk.documents.ranked({
  dataContractId: RESTAURANTS,
  documentTypeName: 'review',
  groupBy: 'restaurantId',
  aggregate: { type: 'avg', property: 'grade' },
  limit: 3,
  where: [['city', 'in', ['Berlin', 'Hamburg']]],
});

for (const entry of page.entries) {
  // Only set on a merged page: the same `groupKeyHex` can appear under
  // two pinned prefixes, and this says which branch the entry came from.
  console.log(entry.branchKeyHex, entry.groupValue);
}
```

A leading property that is a typed array (protocol version 14+) is pinned with `contains`, which names one element the way `==` names one value:

```ts
// The most liked posts tagged `dash`, from a ranked index on [tags, postId].
const page = await sdk.documents.ranked({
  dataContractId: SOCIAL,
  documentTypeName: 'like',
  groupBy: 'postId',
  aggregate: { type: 'count' },
  limit: 10,
  where: [['tags', 'contains', 'dash']],
});
```

Each pin is a `==` (or a `contains`), except that at most **one** may be a branching `in` carrying 2..=`await EvoSDK.maxPrefixInBranches()` elements — one secondary walk per element, merged into a single proved page. Several `in`s would multiply into a cartesian product of walks inside one proof, so they are rejected. A single-element `in` normalizes to `==` and never spends that budget. Range operators cannot pin a prefix at all, and neither can `containsAny`, which would count a document once per element it holds.

A branching `in` cannot combine with a non-zero `offset`: rank-skip is attested from one secondary's counted commitments, and there is no counted structure over a branch union. Page one prefix at a time (`==` plus `offset`), or drop the offset.

`sdk.documents.having()` bounds the same axis by value instead of by position (`{ operator: '>', value: 100 }`), and `rankedWithProof` / `havingWithProof` return the proof and block metadata alongside the result.

## Querying the elements of a list (`contains`, `containsAny`)

From protocol version 14, an index can name a typed array (a list property such as a post's `hashtags` or `mentions`). The platform enters the document once under each distinct element, and two operators read it:

```ts
// Posts tagged `dash`, newest first.
const posts = await sdk.documents.query({
  dataContractId: SOCIAL,
  documentTypeName: 'post',
  where: [['hashtags', 'contains', 'dash']],
  orderBy: [['$createdAt', 'desc']],
  limit: 20,
});

// Posts that mention an identity (base58 or bytes).
const mentions = await sdk.documents.query({
  dataContractId: SOCIAL,
  documentTypeName: 'post',
  where: [['mentions', 'contains', identityId]],
});

// Posts tagged `dash` or `news`: each post once, walked tag by tag.
const either = await sdk.documents.query({
  dataContractId: SOCIAL,
  documentTypeName: 'post',
  where: [['hashtags', 'containsAny', ['dash', 'news']]],
  orderBy: [['hashtags', 'asc'], ['$createdAt', 'desc']],
});
```

- `contains` takes one value of the element type and pages like `==`, cursors included (the cursor's document must hold the element).
- `containsAny` takes 1 to 100 values and needs an `orderBy` on the array, which sets the order the elements are walked in. A post holding several of them comes back once, where it first appears; the limit counts every entry walked, so a page can be short, and there is no `startAt` or `startAfter`.
- No other operator may name a typed array, and an index naming one is read only with its elements bound.

Counts are per element: `sdk.documents.count` with `contains` counts the documents holding it, and `containsAny` grouped by the array gives one count per element. A ranked query grouped by the array ranks its elements, for example the most used hashtags, and one pinned with `contains` ranks within one element (see [Pinning a compound index](#pinning-a-compound-index)). A count over several elements at once is refused, since it would count a document once per element it holds, and so is `containsAny` beside a range clause; the SDK refuses to verify such a count too.

## Contracts the app already holds

An app knows its contracts at build time. Instead of fetching them on every load, bundle a snapshot (`contract.toBase64(platformVersion)`), seed the SDK with it, and confirm off the critical path that the snapshot is still current:

```ts
import { DataContract, PlatformVersion } from '@dashevo/evo-sdk';

// Seed: no round trip before the first document query, and the seeded
// contracts are persisted like fetched ones.
for (const { bytes } of bundledContracts) {
  await sdk.contracts.addKnown(DataContract.fromBase64(bytes, true, PlatformVersion.latest()));
}

// Revalidate after first paint, proved. Versions only: the contracts come
// back only for the ids that changed.
try {
  const latest = await sdk.contracts.getLatestVersions({ contractIds: bundledContracts.map((c) => c.id) });
  const stale = bundledContracts.filter((c) => latest.get(c.id)?.version !== c.version).map((c) => c.id);
  if (stale.length > 0) {
    await sdk.contracts.getMany(stale); // replaces the seeded entries in the cache
  }
} catch (e) {
  // A retriable refusal means the SDK could not learn the network's version: try the
  // check again later, like any failed request.
  if (e.name !== 'ProtocolVersionNotActive' || e.isRetriable) throw e;
  // The network has not activated protocol version 14 yet: keep the snapshot and rely on
  // the `$contractVersion` check below.
}
```

`getLatestVersions` is one of the queries that only protocol 14 nodes serve. Until the network has activated protocol 14, the SDK refuses it without sending it (`ProtocolVersionNotActive`), so no node is banned for an answer it cannot give. The refusal is retriable only when the SDK could not learn the network's version; see [Features from Protocol Version 14](../../book/src/sdk/protocol-version-gate.md).

A seeded contract that the network has since updated is also caught without the check: the SDK drops a cached contract on the first document stamped with a newer `$contractVersion` (see the contract cache note above), and the next query fetches the current one. When such a document holds properties the cached contract does not know, the query fails instead, with an error named `StaleDataContract`: call `sdk.contracts.fetch(contractId)`, which replaces the cached contract, and repeat the query. No node is banned for it.

## Document references (`refersTo`)

Also from protocol version 14, an identifier property can declare what it points at. This is a write-time consensus constraint — nothing resolves a reference for a reader — but a fetched contract can be asked what it declares:

```ts
const contract = await sdk.contracts.fetch(contractId);

for (const ref of contract.documentTypeReferences('note')) {
  // { path: 'author', type: 'identityPublicKey', keyIdProperty: 'authorKeyId' }
  // A permanentDocument reference may additionally carry `where`, a
  // write-time equality the referenced document must meet, keyed by the
  // referenced document's property and valued by the referring one:
  // { path: 'postId', type: 'permanentDocument', contractId, documentType: 'post',
  //   where: { hashtag: 'hashtag' } }
  // The key may also name the referenced document's `$ownerId`, `$creatorId`
  // or `$id`, e.g. `where: { '$ownerId': 'authorId' }`, and the value may be
  // the writer's own `$ownerId`: a write gate such as
  // `{ '$ownerId': '$ownerId' }` lets only the referenced document's current
  // owner create or replace the referring document.
  // Between two typed arrays, e.g. `where: { tags: 'tags' }`, the equality
  // compares lists: the same elements in the same order, a list left out
  // being the empty one.
  // A value may instead be a condition object with one key, as the schema
  // writes it: `{ const: v }`, `{ notEqual: b }`, `{ in: [v1, v2] }`, an
  // ordering such as `{ lessThanOrEqual: 'amount' }` or
  // `{ greaterThan: '$updatedAt' }` (a bound is a referring property,
  // `'$ownerId'`, a time or height, or `{ const: v }`; an integer past
  // Number.MAX_SAFE_INTEGER is a bigint), or, of a typed array,
  // `{ contains: 'tag' }` (a referring property or `'$ownerId'` the list must
  // hold) or `{ containsAll: 'tags' }` (a referring typed array whose every
  // element the list must hold). Tell the two apart by type:
  for (const [referenced, value] of Object.entries(ref.where ?? {})) {
    if (typeof value === 'string') {
      // an equality with the referring property `value`
    } else {
      // a condition, e.g. { in: ['open', 'extended'] }
    }
  }
  console.log(ref.path, ref.type);
}

// Every document type that declares at least one reference.
contract.documentReferences;
```

A typed array of identifiers may declare `refersTo` on its `items`, which every element then carries. Such a declaration is listed at the list path of its elements, `path: 'reasons[]'`, which is not a property path: read the list at `reasons` and treat each element as a reference. The same declaration is on the typed array's item, `contract.documentTypeTypedArrays('charter')[0].items.refersTo`. Consensus checks every element when the document is written, and a rejection names the failing element by its index, as in `reasons[2]` for the third.

A document type may also declare `ownerRefersTo`, a reference whose value is the document's owner, the writer, instead of a property's value. It is listed first, at `path: '$ownerId'`, which is not a property path: the value it constrains is the document's `ownerId`. Its `type` is `identity`, a `permanentDocument` or `deletableDocument` with `findBy` (the properties of the referenced type's unique index that finds the document, each mapped to where its value comes from), or a `permanentDocument` with `inList`. In `findBy`, `'.'` is the writer:

```ts
// { path: '$ownerId', type: 'deletableDocument', contractId, documentType: 'addedModerator',
//   findBy: { electedCharterId: 'electedCharterId', memberId: '.' } }
```

reads: the writer must be the `memberId` of an `addedModerator` for the document's `electedCharterId`, one that exists now. Consensus checks it when a document is created and when a replace changes a property its `findBy` or `where` reads (for a `deletableDocument` like this one, on every replace), and a rejection names it `$ownerId`. Only a document type whose documents can be neither transferred nor traded may declare it, so the owner is always the writer that was checked. A transferable or tradeable type declares `creatorRefersTo` instead, listed first at `path: '$creatorId'`: the same declaration, whose value is the document's creator, which never changes, so a transfer or a purchase leaves it true.

A document reference comes in two strengths. `permanentDocument` requires the referenced document type to declare `canBeDeleted: false`, so a reference that was accepted keeps resolving. `deletableDocument` takes the same declaration (`contractId`, `documentType`, `findBy`, `where`) and is its disjoint counterpart: the referenced type must allow deletion (`ReferencedDocumentTypeNotDeletable`, 40131, otherwise). The referenced document must exist, and its `where` must hold, when the referring document is written, but it may be deleted afterwards. Nothing blocks that deletion and nothing cleans up after it, so a reader must expect such a reference to resolve to nothing. A writer may not leave it that way: every replace of the referring document re-validates the reference, touched or not, so once the target is gone the replace has to repoint it at a document that exists or clear it (`ReferencedEntityNotFound` otherwise). A writer gate is then checked against the new target, never against a missing one. On an `immutable` property clearing is the only move, and the immutable check lets that one change through. The referring document can always be deleted. By id it can never start resolving to different content: a document id commits to the nonce of its create transition, so a deleted id can not be created again. Found by `findBy`, it means a document with that key exists now: once the one it found is deleted, a later document with the same key may be found instead. A property cannot switch between the two on a contract update, and `preallocated` indexes are only available through `permanentDocument`.

A third strength sits between them: `moderatedDocument`, for a document type whose documents leave state only when the contract's moderators remove them, each removal leaving a removal record (`canBeDeleted: false`, no `ttl`, and `moderatorAbilities.delete` keeping records, the default). The three are disjoint: such a type refuses a `deletableDocument` reference (`ReferencedDocumentTypeModerated`, 40144), and a `moderatedDocument` reference to any other type is refused (`ReferencedDocumentTypeNotModerated`, 40143). It takes `contractId`, `documentType` and `where`, by id only. The document must exist when the referring document is written. Once a moderator removes it, the reference is kept and resolves to the removal record: a replace re-validates it only as it would a `permanentDocument` reference, and a `where` entry it asks about again is checked against the record's owner and id, any other property refusing the replace (`ReferencedDocumentRemoved`, 40145). A new value, on a create or a repoint, must name a document in state.

Declarations are only parsed from protocol version 14 onward; a contract deserialized against an earlier version reports none even when its raw schema carries the keyword.

When a write is rejected because a reference does not resolve, the consensus code reaches JS as `error.code`:

```ts
import { DocumentReferenceErrorCode } from '@dashevo/evo-sdk';

try {
  await sdk.documents.create({ document, identityKey, signer });
} catch (e) {
  if (e.code === DocumentReferenceErrorCode.ReferencedIdentityKeyDisabled) {
    // the referenced key exists but was disabled
  }
}
```

## Building a document create transition by hand

`sdk.documents.create` fetches the nonce, builds, signs, broadcasts and returns the confirmed document, whose `id` is the one Platform stored. The SDK keeps the nonce it used last: after a transition built by hand, call `sdk.wasm.refreshIdentityNonce(ownerId)` before the next `sdk.documents` write. Otherwise that write is refused with 40204; the SDK signs it again and sends it once more when it can tell that the nonce was used elsewhere, which asks the signer twice, and returns the refusal when it cannot. An app that needs the signed transition itself (to broadcast later, or to cache the signed bytes) builds it from the re-exported `wasm-dpp2` classes:

```ts
import { Document, DocumentCreateTransition, BatchedTransition, BatchTransition } from '@dashevo/evo-sdk';

const document = new Document({ properties, documentTypeName, dataContractId, ownerId });
// undefined unless the document enters a contest (a DPNS name, a moderation charter)
const prefundedVotingBalance = await sdk.documents.contestFundToJoin(document);
const transition = new DocumentCreateTransition({
  document,
  identityContractNonce: nonce,
  prefundedVotingBalance,
});
const item = new BatchedTransition(transition.toDocumentTransition());
const batch = BatchTransition.fromBatchedTransitions([item], ownerId, 0); // userFeeIncrease
const stateTransition = batch.toStateTransition();
// sign, then sdk.stateTransitions.broadcast(stateTransition)
```

From protocol version 14 the id of a new document commits to the identity contract nonce of its create transition. `new DocumentCreateTransition(...)` derives that id from the document's entropy and `identityContractNonce`, puts it on the transition and writes it back onto `document`, so `document.id` is final once the transition exists and equals `transition.base.id`. Before that the `Document` carries a placeholder. To know the id earlier, `document.setIdForCreation(nonce)` or `Document.generateId(type, owner, contract, entropy, nonce)`, or pass `identityContractNonce` to the `Document` constructor. Pass `platformVersion` (defaults to latest) to any of them for a network on an earlier protocol version. No app needs to reimplement the hash.

A document whose values fall under a contested index enters a contest, and its create must state the most it pays into the contest's fund: without it, or stating less than the fund to join, Platform refuses the create with error 40114 and still charges its fees. From protocol version 14 that fund doubles once the contest holds 250 contenders and again for every 50 more. `sdk.documents.create` states it itself. For a transition built by hand, `sdk.documents.contestFundToJoin(document)` reads the contest's contenders (one proved query per 100) and returns the `PrefundedVotingBalance` to pass, the contested index's name and the fund to join now, or `undefined` for a document that joins no contest. Without the SDK, pass the document's contract as `dataContract` to `new DocumentCreateTransition(...)`: a contested document then states the contest's fund on its contested index, what joining costs below 250 contenders, and `contestFund` replaces that amount.

From protocol version 14 a create may state more, as headroom for contenders joining before it lands: `new PrefundedVotingBalance({ indexName: prefundedVotingBalance.indexName, credits: 2n * prefundedVotingBalance.credits })`. Platform charges only the fund to join, but the identity must hold what the create states. Before 14 the stated amount must be exactly the contest's fund, and a create stating more is refused.

## Action fees (`actionFeeAgreement`)

From protocol version 14 a document type may charge a fee for an action (its `actionFees`: an `owner` part paid to the contract owner and a `moderators` part paid to its moderators). The contract is read when the transition executes, not when it was signed, so every transition on an action that charges a fee carries an action fee agreement naming the fee its signer saw. Without one Platform refuses the transition with error 40132, with other amounts 40133, and when the executing epoch's fee multiplier is above what the agreement tolerates 40134. No refusal charges the action fee. A node refuses such a transition before a block, unpaid and with the identity contract nonce unspent; only a refusal in a block spends the nonce.

`create`, `replace`, `delete`, `transfer`, `purchase` and `setPrice` take it as `actionFeeAgreement`, a `DocumentActionFeeAgreement`. `DocumentActionFeeAgreement.forDocumentTypeAction` builds it from a contract, or returns `undefined` when the document type charges nothing for the action. Pass it the contract you showed the user, never one fetched behind their back at signing time, so that a fee changed since is refused instead of paid. For the same reason `knownPermille` is the fee multiplier the fee you showed was priced with (the current epoch's is `(await sdk.epoch.current()).feeMultiplierPermille`), not one read at signing time:

```ts
import { DocumentActionFeeAgreement } from '@dashevo/evo-sdk';

// `shownContract` and `shownFeeMultiplierPermille` are what the fee the user saw was priced from
const actionFeeAgreement = DocumentActionFeeAgreement.forDocumentTypeAction(
  shownContract,
  'post',
  'create', // or 'replace', 'delete', 'transfer', 'purchase', 'updatePrice'
  // How far above the known multiplier (in percent) the multiplier of the epoch the transition
  // executes in may be. Required unless the fee is fixed, which names none (one given is only checked).
  { knownPermille: shownFeeMultiplierPermille, increaseTolerancePercent: 20 },
);
await sdk.documents.create({ document, identityKey, signer, actionFeeAgreement });
```

A fixed fee (`pricing: 'fixed'`) names no `feeMultiplier`, and a fee priced by the multiplier (any type without `pricing: 'fixed'`) must name one: getting that wrong is refused as 40133, and `forDocumentTypeAction` reads it off the contract. An agreement on an action that charges nothing is ignored. On a document type an elected contract moderates, `moderators` may name exactly the share of the declared part the contract's seated moderation charter takes (its `moderatorsShare`, in percent, rounded down to the credit); any other lower amount is refused (40139). A transition built by hand passes a `DocumentActionFeeAgreement` as `actionFeeAgreement` to `new DocumentCreateTransition(...)` and the other document transition constructors. The SDK refuses an agreement before it reserves a nonce when it runs a protocol version before 14.

## Fee shares (`feeShares`)

From protocol version 16 a contract may divide its owner fee pot into up to 1,000,000 fee shares held by identities (`config.feeShares`, declared when the contract is created or added once by an update). The `owner` parts of its action fees then belong to the holders in proportion to what they hold. A holder claims what its shares earned, hands shares on, and sells them through an offer at a fixed price for each. All of it is on `sdk.contracts`:

```ts
const contract = await sdk.contracts.fetch(contractId);
if (!contract) throw new Error('no such contract');

// What is for sale? A page of offers is in seller id order, not by price.
const { offers } = await sdk.contracts.feeShareOffers({ contractId });
const offer = await sdk.contracts.feeShareOffer({ contractId, sellerId });
if (!offer) throw new Error('the seller has no offer');

// Buy 50,000 shares. The total is the buyer's own limit: here, what the offer it read asks.
const bought = await sdk.contracts.purchaseFeeShares({
  contractId,
  buyerId,
  sellerId,
  shares: 50_000,
  totalAgreedPrice: 50_000n * offer.pricePerShare,
  identityKey, // a CRITICAL authentication key of the buyer
  signer,
});
bought.result.buyerHolding; // { shares: 50000, settledIndex: 12n, unclaimed: 0n }
bought.executionProved;     // whether the receipt shows the purchase executed

// Later, once the contract's actions paid fees: what is the holding owed, and claim it.
// A holding that was just bought is owed nothing yet, and a claim of nothing is refused, with a fee.
const state = await sdk.contracts.feeShareHolding({ contractId, identityId: buyerId });
if (state.owed(contract) > 0n) {
  const claim = await sdk.contracts.claimFees({
    identity, contractId, pot: 'owner', signer,
  });
  if (claim.sharedOwnerPot) {
    claim.sharedOwnerPot.payout;  // 'holding' | 'wholePotOrHolding' | 'notEstablished'
    claim.sharedOwnerPot.holding; // settled, with nothing unclaimed, after a claim that paid it
    claim.balances.get(buyerId);  // the claimant's balance, as a bigint
  }
}

// Hand 10,000 shares on, offer 20,000 at 1,200 credits each, then withdraw the offer.
await sdk.contracts.transferFeeShares({
  contractId, senderId: buyerId, recipientId, shares: 10_000, identityKey, signer,
});
await sdk.contracts.offerFeeShares({
  contractId, sellerId: buyerId, shares: 20_000, pricePerShare: 1_200n, identityKey, signer,
});
await sdk.contracts.withdrawFeeShareOffer({
  contractId, sellerId: buyerId, identityKey, signer,
});
```

What the results say, and what they do not:

- **A write resolves to the wait's result**, the `StateTransitionWaitResult` the `stateTransitions` waits return, with `result` typed as the state it is: `VerifiedContractFeeShareTransfer`, `VerifiedContractFeeShareOffer` or `VerifiedContractFeeSharePurchase`. That state is the affected state at `metadata.height`, not evidence that the write executed: `executionProved` says whether it did, from the `receipt` of its transaction, and `stateBeforeBlock.verified`, when the node proved it, is the state its block started from.
- **No result names an amount.** No proof gives what a claim paid or what a purchase charged. What a holding is owed before a claim is `state.owed(contract)`. A purchase charges the seller's price, which may be less than `totalAgreedPrice`.
- **The total of a purchase is always the caller's number.** The SDK reads no offer to fill it in. Platform charges the seller's price when it comes to less and refuses the purchase, with a fee, when it comes to more.
- **A claim is one of two results**, told apart by `result.sharedOwnerPot`: a pot paid out whole (a contract without fee shares, and the `moderators` pot), or the state of an owner pot the contract shares among its holders, with `sharedOwnerPot.payout` saying what the wait established about the payout. Which one it is follows from what the network held when it took the claim: a contract can gain its fee shares between the fetch and the claim's block.
- **Amounts are `bigint`.** Credits are 64 bits; a holding's `settledIndex` and a pot's `paidOut` are 128 bits. In `toJSON()` of a state an amount is a number up to `Number.MAX_SAFE_INTEGER` and a decimal string above it, which `BigInt(value)` reads either way.

Before anything is signed the SDK asks the network for protocol version 16 and holds the item to the protocol's own rules, so a write a node of an earlier release could not read, or one the rules refuse, takes no nonce and fails with nothing sent (`ProtocolVersionNotActive`, or the consensus error and its `code`). An error with `isResultUnconfirmed` set is different: the write was sent and nothing proved what became of it. Read the holding or the offer before sending another.

Several fee share actions go into one [atomic batch](#atomic-batches) as items of the `share` kind, beside document and token items. A batch carrying one takes a CRITICAL key, and its result is the final state of the keys every item names:

```ts
import { ShareBaseTransition, ShareSetPriceTransition, ShareTransition } from '@dashevo/evo-sdk';

// Nonce 0 asks the batch to number the item.
const base = new ShareBaseTransition({ identityContractNonce: 0n, dataContractId: contractId });
const setPrice = new ShareTransition(new ShareSetPriceTransition({
  base,
  offer: { shares: 20_000, pricePerShare: 1_200n }, // `null` withdraws the offer
}));
const intent = await sdk.batch.builder({ ownerId: buyerId, balance, identityKey, signer })
  .add({ type: 'share', transition: setPrice })
  .add({ type: 'token', transition: tokenTransition })
  .build();
```

## Encrypted properties (`encryptedFor`)

From protocol version 14 a byte array property can declare how its ciphertext was produced, so a wallet reads the recipe from the contract instead of a side channel: the recipient (an identifier property of the same document type, or `$ownerId` for a message the writer encrypts to themself), the integer properties carrying the recipient's and the sender's key ids, and the scheme. The one scheme today, `ecdh-secp256k1-aes256-cbc`, is the dashpay contact request's: a random 16-byte IV followed by AES-256-CBC with PKCS7 padding under the libsecp256k1 ECDH shared key of the two identities' keys. A fetched contract can be asked what it declares:

```ts
const contract = await sdk.contracts.fetch(contractId);

contract.documentTypeEncryptedProperties('joinRequest');
// [{
//   path: 'encryptedMessage',
//   recipient: 'recipientId',
//   recipientKey: 'recipientKeyId',
//   senderKey: 'senderKeyId',
//   scheme: 'ecdh-secp256k1-aes256-cbc',
// }]

// Every document type that declares at least one encrypted property.
contract.documentEncryptedProperties;
```

The keyword is only parsed from protocol version 14 onward; a contract deserialized against an earlier version reports none even when its raw schema carries it. Consensus checks only the shape of the bytes on every create and replace (at least 32 bytes and a multiple of 16 for AES-CBC) and nothing about who can decrypt them. A value of the wrong shape is rejected, and the code reaches JS as `error.code`:

```ts
import { DocumentEncryptionErrorCode } from '@dashevo/evo-sdk';

try {
  await sdk.documents.create({ document, identityKey, signer });
} catch (e) {
  if (e.code === DocumentEncryptionErrorCode.InvalidEncryptedPropertyShape) {
    // the bytes are not a ciphertext of the declared scheme (code 10420)
  }
}
```

`sdk.encryptedFor` encrypts and decrypts such a property, reading the declaration from the contract, so the same calls work for every contract that declares one. They run locally and need no connection.

```ts
import { PrivateKey } from '@dashevo/evo-sdk';

// The writer: the fields to set on the document, the ciphertext and both key ids
const fields = await sdk.encryptedFor.encrypt({
  dataContract: contract,
  documentTypeName: 'joinRequest',
  property: 'encryptedMessage',
  plaintext: 'I would like to help moderate',
  senderKey: writerIdentity.getPublicKeyById(4),       // its id goes into senderKeyId
  senderPrivateKey: PrivateKey.fromWIF(writerKeyWif),
  recipientKey: leaderIdentity.getPublicKeyById(2),    // its id goes into recipientKeyId
});
// { encryptedMessage: Uint8Array(48), recipientKeyId: 2, senderKeyId: 4 }

// The reader: whose keys the stored document names, then decrypt
const envelope = await sdk.encryptedFor.envelope({ dataContract: contract, document, property: 'encryptedMessage' });
const sender = await sdk.identities.fetch(envelope.senderId);
const message = await sdk.encryptedFor.decrypt({
  dataContract: contract,
  document,
  property: 'encryptedMessage',
  recipientPrivateKey: PrivateKey.fromWIF(leaderDecryptionKeyWif), // the key recipientKeyId names
  senderKey: sender.getPublicKeyById(envelope.senderKeyId),
});
```

The IV is fresh randomness on every call. The scheme carries no authentication tag: a wrong key is caught only by the padding check, which it passes about once in 256 attempts and then returns garbage, so an app that must tell the two apart has to recognise its plaintext. ECDH is symmetric, so the writer can read its own message back with its private key and the recipient's key.

## Moderation charters

A contract that declares elected moderation is moderated by the team of its seated charter in the moderation charters system contract (protocol version 14, `EG7RGfV8fDTayC2FyVr8HwdpJh3fXDbVztcfE94UmN88`). `sdk.moderationCharters` reads it with ordinary proved document queries:

```ts
// The seated charter: the one electedCharter for the contract, or undefined
const charter = await sdk.moderationCharters.seatedCharter(contractId);

// Its proposal, the submittedCharter it runs on
const proposal = await sdk.moderationCharters.submittedCharter(charter.properties.submittedCharterId);

// The team: the leader plus the elected members and the additions, less the removals
const team = await sdk.moderationCharters.team(contractId);
team.leaderId; team.members; team.contains(identityId);

// Proposals for a contract in filing order, and the join requests for one, a page at a time
const proposals = await sdk.moderationCharters.submittedCharters({ targetContractId: contractId, limit: 20 });
const requests = await sdk.moderationCharters.joinRequests({ submittedCharterId: proposalId });

// Resignation requests whose writer is still on the team (the leader has not acted on them)
const pending = await sdk.moderationCharters.pendingResignationRequests(charter.id);
```

A join request and a resignation request carry a message only the leader can read. The builders fetch the proposal (or the charter) and the leader, pick the leader's decryption key bound to `submittedCharter` and the writer's encryption key bound to `joinRequest`, the keys the schema's `keyRequirements` demand, encrypt the message and set `recipientId`, `recipientKeyId` and `senderKeyId`:

```ts
const joinRequest = await sdk.moderationCharters.buildJoinRequest({
  submittedCharterId: proposalId,
  message: 'Five years moderating a forum; happy to help',
  writer: identity,                                    // or its id
  writerEncryptionKey: PrivateKey.fromWIF(encryptionKeyWif),
});
await sdk.documents.create({ document: joinRequest, identityKey, signer });

const resignation = await sdk.moderationCharters.buildResignationRequest({
  electedCharterId: charter.id,
  message: 'Stepping down at the end of the month',
  writer: identity,
  writerEncryptionKey: PrivateKey.fromWIF(encryptionKeyWif),
});
await sdk.documents.create({ document: resignation, identityKey, signer });
```

The leader reads either with `sdk.encryptedFor.decrypt`.

## Decision proposals

From protocol version 15 any identity can put a yes/no question to the masternodes: a `proposal` document of the decision proposals system contract (`3iNyoNwjCTkb7XS3RHyWUtLx7pgC6AFAEQNNDHzxqngF`). Creating it opens the proposal's vote poll, and the owner pays the decision proposal fund, 0.5 Dash, on top of the fees. The result is signaling only. `sdk.decisionProposals` builds proposals for `sdk.documents`, reads them with proved queries, and reads and answers their polls by the proposal's id:

```ts
// A question that passes with more than 60% yes, if at least 10% of the network answers
const draft = await sdk.decisionProposals.build({
  ownerId: identity.id,
  title: 'Raise the block size?',
  description: 'Yes doubles it; no keeps it.',
  url: 'https://forum.dash.org/t/block-size',
  passPercent: 60,                                     // 50 to 80
  minimumTurnoutPercent: 10,                           // 0 to 50
  endDate: BigInt(Date.now() + 14 * 24 * 3600 * 1000), // 1 to 4 weeks after the creating block
});
const proposal = await sdk.documents.create({ document: draft, identityKey, signer });

// The text can be edited for a day; the rule and the end date never change
const edited = await sdk.decisionProposals.buildEdit(proposal, { title: 'Raise the block size to 4 MB?' });
await sdk.documents.replace({ document: edited, identityKey, signer });

// The open proposals, closing soonest first; an identity's; every proposal, newest first
const open = await sdk.decisionProposals.byEndDate({ endDateFrom: BigInt(Date.now()), limit: 20 });
const mine = await sdk.decisionProposals.byOwner({ ownerId: identity.id });
const latest = await sdk.decisionProposals.byCreatedAt({ limit: 10 });

// The poll: its tallies while it runs, its result once it closes
const state = await sdk.decisionProposals.pollState(proposal.id);
if (state?.status === 'finished') console.log(state.result.passed);

// A masternode answers 'yes', 'no' or 'abstain' with its voting key
await sdk.decisionProposals.vote({
  masternodeProTxHash: proTxHash,
  proposalId: proposal.id,
  voteChoice: 'yes',
  votingKey,
  signer: votingSigner,
});
const answer = await sdk.decisionProposals.masternodeVote(proTxHash, proposal.id);
```

`sdk.voting.masternodeVote` also answers a yes/no poll as `sdk.voting.votePollsByEndDate` lists it, with `voteChoice: 'yes' | 'no' | 'abstain'`.

### Multiple choice proposals

A question with more than two answers is a `multipleChoiceProposal` document of the same contract, and each answer is a `choice` document. The choices contend in a masternode vote that the first choice opens, and the one with the most votes is kept. `sdk.decisionProposals.multipleChoice` builds both for `sdk.documents`, and reads and answers the vote by the proposal's id. A choice is named by its document id, in a vote and in the vote's state:

```ts
const multipleChoice = sdk.decisionProposals.multipleChoice;

// Described by a document of an elected-moderation contract, at a url, or both.
// The owner pays the processing fee on top of the fees; the create does not state it.
const fee = await multipleChoice.processingFee(); // 0.2 Dash, in credits
const draft = await multipleChoice.build({
  ownerId: identity.id,
  title: 'Which block size?',
  descriptionDocument: { id: postId, contractId: forumContractId, documentType: 'post' },
  url: 'https://forum.dash.org/t/block-size',
  open: true, // anyone may enter choices; false leaves them to the owner
});
const proposal = await sdk.documents.create({ document: draft, identityKey, signer });

// The title, url and description document can be edited for two hours; `open` never changes
const edited = await multipleChoice.buildEdit(proposal, { title: 'Which block size, then?' });
await sdk.documents.replace({ document: edited, identityKey, signer });

// A choice pays the contest fund, which the create states itself
const fund = await multipleChoice.choiceFund(proposal.id); // 0.1 Dash until the vote holds 250 choices
const choiceDraft = await multipleChoice.buildChoice({
  ownerId: identity.id,
  proposalId: proposal.id,
  title: 'Double it',
  description: 'Twice the size it is today.',
});
const choice = await sdk.documents.create({ document: choiceDraft, identityKey, signer });

// An identity's proposals; every proposal, newest first
const mine = await multipleChoice.byOwner({ ownerId: identity.id });
const latest = await multipleChoice.byCreatedAt({ limit: 10 });

// The vote: every choice with its tally while it runs, its result once it ended
const vote = await multipleChoice.voteState(proposal.id);
for (const [choiceId, { choice: document, voteTally }] of vote.choices) {
  console.log(choiceId, document?.properties.title, voteTally);
}
if (vote.result) console.log(vote.result.keptChoiceId?.toBase58());
const kept = await multipleChoice.keptChoice(proposal.id);

// A masternode answers with a choice's document id, 'abstain' or 'noneOfTheChoices'
await multipleChoice.vote({
  masternodeProTxHash: proTxHash,
  proposalId: proposal.id,
  voteChoice: { choiceId: choice.id },
  votingKey,
  signer: votingSigner,
});
const given = await multipleChoice.masternodeVote(proTxHash, proposal.id);
```

`multipleChoice.votePoll(proposal.id)` gives the vote as a vote poll for `sdk.voting` and the contested resource queries.

## Immutable properties (`immutable`)

From protocol version 14 a mutable document type can freeze some of its top-level properties with the doctype-level `immutable` list, while the rest of the document stays replaceable. An entry naming a property freezes it at creation. An entry `{ property, when }` freezes it for any replace its condition holds for: the condition takes the grammar of a `propertyConstraints` rule, is judged on the document the replace writes (whose `$updatedAt` is the replace's block time), and reads the stored document through `$old.` paths.

```json
"immutable": [
  "author",
  { "property": "text", "when": { "greaterThan": [{ "subtract": ["$updatedAt", "$createdAt"] }, 300000] } },
  { "property": "mood", "when": { "present": "$old.mood" } }
]
```

Here `author` never changes, `text` can be edited for five minutes after the document is created, and `mood` can be set once. Both kinds are consensus-enforced on every replace, and a fetched contract can be asked what it declares:

```ts
const contract = await sdk.contracts.fetch(contractId);

contract.documentTypeImmutableProperties('post');
// { immutable: ['author'], immutableWhen: { mood: { present: '$old.mood' }, text: { ... } } }
// Both hold top-level property names, sorted, and each condition as the
// contract declares it. Listing an object property freezes it whole,
// nested values included.

// Every document type that freezes at least one property.
contract.documentImmutableProperties;
```

The keyword is only parsed from protocol version 14 onward; a contract deserialized against an earlier version reports nothing frozen even when its raw schema carries it.

A replace that changes, adds or removes a frozen property is rejected, and the consensus code reaches JS as `error.code`:

```ts
import { DocumentImmutabilityErrorCode } from '@dashevo/evo-sdk';

try {
  await sdk.documents.replace({ document, identityKey, signer });
} catch (e) {
  if (e.code === DocumentImmutabilityErrorCode.DocumentImmutablePropertyChanged) {
    // the replace touched a property the document type freezes (code 40128)
  }
}
```

## Property constraints (`propertyConstraints`)

From protocol version 14 a document type can declare rules its documents' properties must meet, each a comparison of two integer expressions built from property paths and integer values, an `in` list of values, a comparison of a string property with string constants, a `present` or `absent` test, or `anyOf`, `allOf` or `not` over such conditions:

```json
"propertyConstraints": {
  "depositCoversOrder": {
    "lessThanOrEqual": [
      { "multiply": [{ "add": ["price", "fee"] }, "quantity"] },
      "deposit"
    ]
  },
  "minimumOrder": {
    "greaterThanOrEqual": [{ "multiply": ["price", { "ifAbsent": ["quantity", 1] }] }, 100]
  },
  "feeWaivedOrAtLeastTen": {
    "anyOf": [{ "equal": ["fee", 0] }, { "greaterThanOrEqual": ["fee", 10] }]
  },
  "discountGivenAboveZero": {
    "anyOf": [{ "absent": "discount" }, { "greaterThan": ["discount", 0] }]
  },
  "tieredFee": { "in": ["fee", [0, 10, 25, 50]] },
  "closedNeedsClosedAt": {
    "anyOf": [{ "notEqual": ["status", { "const": "closed" }] }, { "present": "closedAt" }]
  }
}
```

The comparisons are `equal`, `notEqual`, `lessThan`, `lessThanOrEqual`, `greaterThan` and `greaterThanOrEqual`, and the operators `add` and `multiply` (two or more operands) and `subtract`, `divide`, `modulo` and `power` (exactly two). `{ "in": [expression, [values]] }` holds if the expression takes one of two or more distinct integer values. A string property (an enum, say) is compared with `{ "equal": ["status", { "const": "closed" }] }` or `notEqual`, with another string property (`{ "notEqual": ["fromCurrency", "toCurrency"] }`), or listed with `{ "in": ["status", ["open", "pending"]] }`; a constant must be one of the property's `enum` values, and a string the document leaves out equals none, unless `{ "ifAbsent": ["status", "open"] }` gives it a default. Identifier properties compare the same way, with base58 constants: `{ "equal": ["paymentToken", { "const": "<base58>" }] }`, `{ "notEqual": ["buyerId", "sellerId"] }`, or `{ "in": ["paymentToken", ["<base58>", "<base58>"]] }`. `$ownerId`, the document's owner, is an identifier operand as well (`{ "equal": ["authorId", "$ownerId"] }`), and a transfer or purchase that would break such a rule is refused. `{ "startsWith": ["url", { "const": "https://" }] }` and `endsWith` test a string property's start or end, byte for byte, against a constant or another string property. `{ "contains": ["participants", "$ownerId"] }` holds when a typed array property has an element equal to the value, looked for as the array's elements are (an integer expression, a string or an identifier), so `{ "not": { "contains": ["labels", { "const": "used" }] } }` refuses a label; the array is reported as a read of kind `elements`. `anyOf` holds if at least one of two or more conditions holds, `allOf` if every one does, `not` if its one condition does not, `{ "ifThen": [a, b] }` if `b` holds whenever `a` does (evaluating `b` only then), and `{ "ifThenElse": [a, b, c] }` if `b` holds when `a` does and `c` when it does not; `{ "notIn": [expression, [values]] }` is an `in` negated, and `min`, `max` (two or more operands) and `abs` (one) join the arithmetic; conditions are checked in order and `anyOf` stops at the first that holds, so `{ "anyOf": [{ "equal": ["b", 0] }, { "equal": [{ "divide": ["a", "b"] }, 2] }] }` never divides by zero. An operand may read an integer or a boolean property (true as 1, false as 0), or a size: `{ "length": path }` and `{ "byteLength": path }` give the characters and UTF-8 bytes of a string property, and `{ "count": path }` the items of an array or the bytes of a byte array, so `{ "lessThanOrEqual": [{ "count": "tags" }, "maxTags"] }` holds a list to its own limit (a size read is reported with kind `length` or `count`). `{ "countPresent": [path, path, ...] }` is how many of two or more properties the document holds, each as `present` tests it, so `{ "equal": [{ "countPresent": ["email", "phone", "handle"] }, 1] }` asks for exactly one of them and `{ "in": [{ "countPresent": [...] }, [1, 2]] }` for one or two (each path is reported with kind `presence`). A type that lists `$createdAt`, `$updatedAt` or `$transferredAt` (or any of them with `BlockHeight` or `CoreBlockHeight` appended) in `required` may read it too: `{ "lessThanOrEqual": [{ "subtract": ["endsAt", "$createdAt"] }, 604800000] }` keeps a listing to a week, and since a price update sets `$updatedAt` and a transfer or purchase `$transferredAt`, each is judged against the rules reading those. `{ "countOf": [type, filter] }` and `{ "sumOf": [type, property, filter] }` read a total from state, how many documents of a type of the same contract match the filter or what an integer property adds up to over them, as the type's count or sum trees keep it once the write is done: `{ "lessThanOrEqual": [{ "countOf": ["listing", { "$ownerId": "$ownerId" }] }, 10] }` on `listing` keeps every owner at ten listings or fewer. The filter maps keys of the counted type (or `$ownerId`) to values read from the document being written, and may be left out for a whole-type total; the type needs `documentsCountable` or `documentsSummable` for a whole-type total, and an index whose properties are exactly the filter's keys (countable, or summing the property) otherwise. A property the document leaves out counts as 0, or as the value of an `ifAbsent` operand naming it; `{ "present": path }` and `{ "absent": path }` tell a property left out from one set to 0, and may name a property of any type. The arithmetic is exact over 128-bit integers, and `divide` and `modulo` are Euclidean, so a remainder is never negative. The rules are fixed when the document type is created.

Consensus checks every rule on each create and replace, and rejects a document that breaks one, or whose rule overflows, divides by zero or raises to a negative power. The code reaches JS as `error.code`, and the message names the rule:

```ts
import { DocumentPropertyConstraintErrorCode } from '@dashevo/evo-sdk';

try {
  await sdk.documents.create({ document, identityKey, signer });
} catch (e) {
  if (e.code === DocumentPropertyConstraintErrorCode.DocumentPropertyConstraintViolated) {
    // the document breaks one of its type's rules (code 10422)
  }
}
```

To find a broken rule before paying for a refused transition, a contract lists a document type's rules and checks a document against them with the code consensus runs. The check covers the rules alone, not the JSON schema. It reads the device clock for the times the write will record (`readsSystem` lists the ones a rule reads); a rule reading a block height the write records (every height on a create, the update's on a replace) is not checked, since the height is unknown until the block, and neither is a rule reading a `countOf` or `sumOf` total, which only the platform reads from state (`readsTotals` lists the ones a rule reads, each with its `kind`, `documentType`, the summed `property` of a `sumOf` and the `filter` keys), nor one reading a value of the document a reference points at, `{ referenced: [reference, field] }`, which the platform reads when it checks the reference (`readsReferenced` lists them, each with its `reference`, `path` and `kind`), nor one reading a property `generatedFrom` a `sys.tokens` function, which the transition builders leave out and the platform writes when the document arrives. The second argument says which write is checked. Given the stored document, a replace, `$ownerId`, `$revision` and the creation and transfer are what consensus judges, whatever the document holds: the stored document's owner, creation and transfer times and heights, and the revision after the stored one; a rule reading the stored version through `$old.` (`readsStored`) reads that document, its heights included. Given `null`, a create, `$ownerId` is the document's owner, `$revision` 1 and every time the device clock, and every `$old.` read is absent (a stored time, height or revision reads 0). Given `undefined`, the document's own owner, creation and transfer are read (the device clock for a time it lacks), and neither a rule reading `$old.` nor one reading `$revision`, which depends on the write, is judged:

```ts
contract.documentTypePropertyConstraints('offer');
// [{ name: 'discountBelowPrice', rule: { lessThan: ['discount', 'price'] },
//    reads: [{ path: 'discount', kind: 'value' }, { path: 'price', kind: 'value' }],
//    readsOwner: false, readsSystem: [], readsStored: false, readsTotals: [],
//    readsReferenced: [] }, ...]

// `null`: a create; pass the stored document to check a replace
const broken = contract.checkDocumentPropertyConstraints(document, null);
if (broken) {
  // { rule: 'discountBelowPrice', violation: 'NotMet', message: 'it does not hold' }
}
```

Rules come back in name order, the order consensus checks them in; `contract.documentPropertyConstraints` maps every document type that declares rules to its list. The `PropertyConstraintCondition`, `PropertyConstraintExpression` and `PropertyConstraintEqualityOperand` types spell out the rule grammar, and `violation` is one of `NotMet`, `Overflow`, `DivisionByZero`, `NegativeExponent` or `NotAnInteger`, the reason consensus would report.

From protocol version 16 a rule may read `$actorId`, the identity signing the write. The check judges it as the identity the SDK will sign as, given the signer named as its third argument: with `null` (a create), the document's owner, whatever is named; with the stored document (a replace), the named identity, or the owner of the document passed. With `undefined` it judges such a rule only when no other identity is named, since a create and a replace would be signed by different identities, so `undefined` as a result does not mean that every rule passed:

```ts
// An editor's replace of someone else's document
const broken = contract.checkDocumentPropertyConstraints(edited, stored, editorIdentityId);
```

## Document permissions

From protocol version 16 a document type may declare `permissions`: named rules granting document actions (`create`, `replace`, `delete`, `erase`, `transfer`, `update_price`, `purchase`) to subjects (`$contractOwner`, `$owner`, `$creator`, `$authenticated`, or `@<role>`, a shared role the contract declares in `config.roles`). A contract lists them, and its roles as declared:

```ts
contract.documentTypePermissions('page');
// { rules: [{ name: 'editorsFixText', roles: ['@editor'], actions: ['replace'],
//             fields: ['text'], when: { equal: ['$old.status', { const: 'published' }] } }, ...],
//   roles: ['editor'] }
// undefined for a type without permissions, whose owner-only defaults and shortcut keywords decide

contract.config.roles;
// { editor: { $formatVersion: '0', documentType: 'editor', findBy: { identityId: '$actorId' } } }
```

Whether an identity holds a role, or a `when` reading a total holds, is read from state, so only the platform decides an action and refuses one with code 40156 (`DocumentPermissionErrorCode.DocumentActionNotPermitted`). The error's `documentActionNotPermitted` says what was refused: `action`, `documentId`, `documentTypeName`, `actorId` (the identity that signed) and `reason`, which is `'FieldsNotGranted'` when rules grant the action but none covers every property written, whoever signs, and `'NotPermitted'` when no rule grants the action at all or none that covers what is written permits the signer. It is `undefined` while the result is unconfirmed, whatever a node reported. An identity the rules grant a replace of a document it does not own signs it with its own key, naming itself as `signerIdentityId`; the document keeps its owner, and the revision records the writer as `$editorId` (`document.editorId`). Delete, transfer and set price take the same option, and a transfer makes the recipient the owner; an erase names its signer as `identityId`. A successful write on such a type proves the state it leaves, not that this submission executed:

```ts
await sdk.documents.replace({ document: edited, identityKey: editorKey, signer: editorSigner, signerIdentityId: editorIdentityId });
```

### Who may do what on any document type

`contract.documentTypeAccess(name, platformVersion?)` gives one read-only view for a type with or without `permissions`. On a type with them, `source` is `'permissions'` and the rules are the declared ones. On a type without them, `source` is `'shortcuts'` and the rules are what its keywords and the owner's implicit rights mean. An `ownerRefersTo` or `creatorRefersTo` in membership form becomes a role named for the keyword:

```ts
contract.documentTypeAccess('post');
// { source: 'shortcuts',
//   rules: [
//     { name: 'memberOwnerEdits', roles: ['@ownerRefersTo'], actions: ['replace'], fields: ['*'],
//       when: { equal: ['$actorId', '$old.$ownerId'] } },
//     { name: 'membersCreate', roles: ['@ownerRefersTo'], actions: ['create'], fields: ['*'] },
//     { name: 'ownerDeletes', roles: ['$owner'], actions: ['delete'] }],
//   roles: [{ name: 'ownerRefersTo', standsFor: 'ownerRefersTo',
//             declaration: { $formatVersion: '0', documentType: 'profile', findBy: { $ownerId: '$actorId' } } }],
//   withoutRuleEquivalent: [],
//   writerReads: [],
//   moderatorAbilities: { delete: false, deleteKeepsRecord: false, deleteRefundsOwner: false,
//                         deleteKeepsFields: [], changeFields: [] } }
```

`withoutRuleEquivalent` lists a keyword no rule says, with why: a role that would read a property of the document that can change, an expression mixing membership and commitment leaves, or a role registration would refuse. Such a keyword keeps deciding beside the rules shown. `writerReads` lists the data keywords that read the writer (`refersTo`, `consume`, `identityProperty`, `distinctFrom`, `encryptedFor.recipient`, `propertyConstraints`, and `ownerRefersTo` or `creatorRefersTo` in commitment form), which narrow creation but never widen it. `platformVersion` selects the role grammar; a version without document permissions derives no role. Like `documentTypePermissions`, this is discovery only.

## How a document type is stored (`documentTypeLayout`)

`documentTypeLayout(contract, documentTypeName, platformVersion)` returns the GroveDB layout of a document type as Drive writes it: the document type tree, the documents by id and, for each index, the property and value trees down to where the index ends. Each layer carries the tree or element type Drive writes there (a count or sum tree, a ranked indexed tree, a reference, an indexOnly item), the wrapper a continuation tree gets under an aggregating value tree, the indexes that use it, and conditions such as the tree a unique index falls back to when a value is null. It runs locally with Drive's own rules, those of protocol version 14 on (an earlier version is refused), so it needs no connection:

```ts
import { documentTypeLayout, PlatformVersion } from '@dashevo/evo-sdk';

const { root } = documentTypeLayout(contract, 'review', new PlatformVersion(14));
// root.children: the documents by id ([0]) and one tree per first index property;
// each node: { key, role, element, wrapper?, rankedAxes, indexes, notes, alternative?, children, structureNode }
// (wrapper and alternative are left out when there is none)
```

`structureNode` names the layer of Drive's GroveDB structure description it is an instance of, as the [GroveDB structure viewer](https://dashpay.github.io/grovedb-structure-viewer/) shows it (`#/<structureNode>`).

## What a document costs (`documentCreateCost`)

`documentCreateCost(contract, documentTypeName, options, platformVersion)` returns what creating a document of a type costs, in credits (`creditsPerDash` of them make one Dash), computed locally by Drive from the contract:

- `storage`: the bytes the insert writes and their fee, exact, under two scenarios: `newValues` (the first document with these index values creates their trees) and `knownValues` (a later document with the same values adds only its own entries);
- `indexes`: per index, the bytes of the layers it shares with other indexes and of its own, so its cost on its own is `sharedBytes + ownBytes`;
- `processing`: the signature and identity fetch (exact), from protocol version 16 the hash of the batch's signable bytes (`signedBytesHash`, exact), and the work of the writes (estimated for `existingDocuments` stored documents);
- `archiveCredits`: the estimated archive fee for one signed legacy batch with one create, using the first contract nonce and key ID. Required token payments are modeled as payments from the identity's token balance. It is zero before protocol version 16 and undefined for unsupported signing key types when the fee is enabled;
- `totalCredits`: storage, processing, any estimated archive fee, and action fees per storage scenario. Token costs and contest funds are listed separately;
- `contractCharges`: the create's action fee, token cost and contest fund, when the type has them (a contested create is stored in the vote poll until the contest ends; that storage is not priced);
- `refund`: what a delete refunds, in the same epoch and a year later;
- `fields`: how the priced document was filled.

The document is built from sizes, not values: by default each variable-size field is at the middle of its bounds and each optional field is present. Pass `fields` to change that:

```ts
import { documentCreateCost, PlatformVersion } from '@dashevo/evo-sdk';

const cost = documentCreateCost(contract, 'note', {
  fields: { text: { length: 200 }, mood: { present: false } },
  existingDocuments: 10_000,
}, PlatformVersion.latest());
const dash = cost.totalCredits.newValues / cost.creditsPerDash;
```

It follows protocol version 14 on; an earlier version is refused. A type whose documents have a `ttl` is priced by lifetime, with no refund.

## Chained queries (provable semi-join)

A `refersTo: permanentDocument` declaration also lights up the read side: a **chained query** answers `SELECT * FROM post WHERE $id IN (SELECT postId FROM like WHERE $ownerId = me)` in one verified round trip. The node returns the inner indexOnly page and the referenced documents under ONE merged proof — a single quorum-signed state root by construction — and the SDK re-derives the outer query itself and checks it against the *proven* inner values — the node cannot substitute, omit, or inject joined documents. For a `permanentDocument` join property a missing referenced document fails verification outright, since such a reference cannot dangle. For a `deletableDocument` join property a referenced document that was deleted since is proven absent: it has no entry in `outerDocuments` (so match the two halves by id, not by position) and its id is listed in `missingOuterIds`, in first-appearance order. For a `moderatedDocument` join property a referenced document a moderator removed has no entry in `outerDocuments` either, and is listed in `removedOuterDocuments` with its proven removal record (`documentId`, `documentOwnerId`, `moderatorId`, `reason`, `removedAt`, `documentHash`, and `keptFields`, the values of the fields its type keeps public under `moderatorAbilities.deleteKeepsFields`), in first-appearance order; one gone without a record fails verification. The node still cannot pass an existing document off as deleted, nor a removed one off as missing.

```ts
// The posts I liked, newest page first by postId.
const page = await sdk.documents.chained({
  dataContractId: YAPPR,
  innerDocumentType: 'like',
  where: [['$ownerId', '==', me]],
  innerLimit: 25,
  joinProperty: 'postId',
  outerDocumentType: 'post',
});

for (const post of page.outerDocuments) {
  console.log(post.properties.message);
}

// Next page: continue past the last proven join value.
const cursor = page.innerDocuments.at(-1)?.properties.postId;
const next = await sdk.documents.chained({
  dataContractId: YAPPR,
  innerDocumentType: 'like',
  where: [['$ownerId', '==', me], ['postId', '>', cursor]],
  orderBy: [['postId', 'asc']],
  innerLimit: 25,
  joinProperty: 'postId',
  outerDocumentType: 'post',
});
```

The inner query must target an indexOnly document type and resolve to an index carrying `joinProperty`, and `joinProperty` must declare a same-contract `refersTo: permanentDocument`, `refersTo: moderatedDocument` or `refersTo: deletableDocument` targeting `outerDocumentType`. `innerLimit` is required — it bounds the derived outer fetch, so there is no server-default fallback. There are no outer-side clauses by design; filter `outerDocuments` locally. `sdk.documents.chainedWithProof(...)` returns the same result with the metadata and proof envelope attached.

## Composite queries (a page plus its sub-queries)

A **composite query** answers a page and everything a UI needs to render it in ONE verified round trip: the page documents, plus one to ten sub-queries whose `IN` clause the node derives from the proven page (or from an earlier `documents` sub-query). The request never names the derived values. Four sub-query shapes exist:

- a **by-id join** (`bind.field: '$id'`): the documents a page property refers to (the property must declare `refersTo: permanentDocument`, `refersTo: moderatedDocument` or `refersTo: deletableDocument` targeting the sub-query's type; a missing document fails verification for the first; for the second a document a moderator removed is left out of `documents` and listed with its proven removal record in that sub-result's `removed`; for the third it is proven absent, left out of `documents` and listed in that sub-result's `missingIds`);
- an **indexed lookup** (`bind.field` an indexed property or `$ownerId`): documents keyed by a page value, in this or any other contract, with a `limit` on the rows it returns in total unless the index already bounds them (a unique index, or an indexOnly terminal with every prefix fixed);
- a **count** (`kind: 'counts'`): one count per page value from a `countable` index covering the fixed clauses plus the bound field;
- a **sibling** (no `bind`): an independent documents query proven under the same root.

The node returns everything under ONE merged proof, a single quorum-signed state root by construction, and the SDK bootstraps the page from the proof, re-derives every sub-query itself and verifies the whole composition: the node cannot substitute, omit, or inject a sub-result.

```ts
// A feed page: the dash posts, their like counts, the posts they quote,
// their authors' profiles, and which of them I liked.
const page = await sdk.documents.composite({
  dataContractId: YAPPR,
  documentType: 'post',
  where: [['hashtag', '==', 'dash']],
  orderBy: [['$createdAt', 'desc']],
  limit: 20,
  subQueries: [
    { documentType: 'like', kind: 'counts', where: [['hashtag', '==', 'dash']], bind: { sourceProperty: '$id', field: 'postId' } },
    { documentType: 'post', bind: { sourceProperty: 'quotedPostId', field: '$id' } },
    { dataContractId: DASHPAY, documentType: 'profile', bind: { sourceProperty: '$ownerId', field: '$ownerId' } },
    { documentType: 'like', where: [['$ownerId', '==', me]], bind: { sourceProperty: '$id', field: 'postId' } },
  ],
});

const [likeCounts, quotedPosts, profiles, myLikes] = page.subResults;
for (const post of page.pageDocuments) {
  const likes = likeCounts.kind === 'counts' ? likeCounts.counts.get(post.id.toBase58()) ?? 0n : 0n;
  console.log(post.properties.message, likes);
}

// Next page: continue past the last proven page document.
const cursor = page.pageDocuments.at(-1)?.createdAt;
const next = await sdk.documents.composite({
  dataContractId: YAPPR,
  documentType: 'post',
  where: [['hashtag', '==', 'dash'], ['$createdAt', '<', cursor]],
  orderBy: [['$createdAt', 'desc']],
  limit: 20,
  subQueries: [/* the same */],
});
```

`limit` on the page is required (1–100) and bounds every derived clause (at most 100 values reach a sub-query). A sub-query may bind the page (`bind.source: 'page'`, the default) or an earlier `documents` sub-query by index (`bind.source: 1`), so quoted posts can in turn pull their authors' profiles. Sub-results come back in request order as `{ kind: 'documents', documents }` (a join in first-appearance order of the page's ids, a lookup or sibling in query order) or `{ kind: 'counts', counts }` (a `Map` keyed by the bound value's base58 identifier; a value with no entry counts zero). There is no cursor on this surface; paginate with a range clause on the page's ordering property. `sdk.documents.compositeWithProof(...)` returns the same result with the metadata and proof envelope attached.

Each documents sub-query walks in its own order, on every page alike:

- one with an `orderBy` is read as it is ordered, whatever the page's order;
- a lookup that leaves its bound field unordered follows the page's `orderBy`. That decides what a `limit` keeps: under a page ordered newest first, the documents with the highest bound values;
- a sibling is a query of its own, so its `orderBy` is all that counts.

Two combinations are refused, and need separate requests:

- two lookups that read the same index path in opposite orders, for example the profiles of the authors `asc` and those of the quoted authors `desc`. An unordered lookup counts with the order it takes from the page;
- a lookup that reads an index below a key another sub-query returns the documents or the count of, for example one by `postId` and one by `$ownerId` with a fixed `postId`, both on indexes that start with `postId`.

This holds from protocol version 16. On a network at version 14 or 15 every sub-query is held to the direction of the page's outermost index level instead, and refused when it is ordered the other way. That level is ascending for a page with equality clauses only, whatever its `orderBy`, unless the page's type is `indexOnly` and ordered by the index's terminal property, which it then follows. A page with an `in` or range clause walks as that clause's field is ordered.

An app that has to give the same answers on both versions:

- leaves its lookups unordered, and gives the first page a range clause too, for example `['$createdAt', '>', 0]`;
- orders a sibling as the page is ordered, and gives it a range clause on the property it is ordered by.

## Keys bound to a contract (`contractKeys`)

`sdk.identities.contractKeys` reads, with a proof, the current key identities hold bound to a contract for each purpose. A key is bound either to the contract as a whole (`ContractBounds.SingleContract`) or to one of its document types (`ContractBounds.SingleContractDocumentType`), and one query reads one of the two. Name the document type to read the keys bound to it:

```ts
const purposes = [1, 2]; // ENCRYPTION, DECRYPTION

// The keys bound to DashPay's `contactRequest` documents:
const keys = await sdk.identities.contractKeys({
  identityIds, contractId: dashpayContractId, documentTypeName: 'contactRequest', purposes,
});

// The keys bound to the contract as a whole; the ones above are not among them:
await sdk.identities.contractKeys({ identityIds, contractId, purposes });
```

`contractKeysWithProof` takes the same query. An identity without a matching key is left out of the result.

## Giving up a DPNS name

From protocol version 15 the identity holding a DPNS name can throw it away, one of two ways:

```ts
// Delete: the name is free again, anybody may register it.
// Resolves to the id of the deleted domain document.
const deletedId = await sdk.dpns.deleteName({ name: 'a-name-i-no-longer-want.dash', identityKey, signer });

// Tombstone: the name is deleted and nobody can register it again.
// Resolves to the tombstone document the network stored.
const tombstone = await sdk.dpns.tombstoneName({ name: 'alice.dash', identity, identityKey, signer });

await sdk.dpns.isNameTombstoned('alice.dash'); // true
await sdk.dpns.isNameAvailable('alice');       // false: a tombstoned name is not available
```

`name` is the label (`alice`) or the full name (`alice.dash`). In both calls the owner is refunded what is left of the name's storage fee; a tombstone also pays for its own storage.

- **A contested name can only be tombstoned.** A name whose normalized label is 3 to 19 characters of `a-z`, `0`, `1` and `-` is contested (`sdk.dpns.isContestedUsername(label)`): a masternode vote awards it, and the network refuses a delete of it. `deleteName` rejects such a name before anything is broadcast.
- **A tombstone can not be undone by anyone.** Neither its owner nor anybody else can delete a tombstone. The DPNS contract says only that a tombstoned name may later be brought back and redistributed through a direct or indirect will of the DAO. Ask the user to confirm before calling `tombstoneName`.

Before protocol version 15 both calls are refused, and no name is tombstoned: `isNameTombstoned` answers false when its read succeeds. At any protocol version a read that fails rejects; it is never answered as false.

## Subscribing to state transitions

`sdk.events.subscribe(filters, options?)` streams the committed state transitions that match any of 1 to 16 filters, block by block, from protocol version 16. It returns an `EventSubscription`, an async iterable of `SubscriptionEvent`s told apart by `type`:

```ts
const saved = loadResumeHeight(); // a bigint, or undefined for a live start
const subscription = sdk.events.subscribe([
  {
    type: 'documents',
    dataContractId: dashpayContractId,
    documentTypeName: 'contactRequest',
    actions: [{ action: 'create', newDocumentWhere: [['toUserId', '==', myIdentityId]] }],
  },
  { type: 'addresses', addresses: [myPlatformAddress], role: 'recipient' },
], { fromBlockHeight: saved });

try {
  for await (const event of subscription) {
    switch (event.type) {
      case 'stateTransition':
        // Key what you do by (blockHeight, stateTransitionHash): delivery is at least once.
        handle(event.blockHeight, event.stateTransitionHash, event.stateTransition);
        break;
      case 'checkpoint':
        saveResumeHeight(subscription.resumeHeight); // blockHeight + 1
        break;
      case 'interrupted':
        startPolling(); // read what you watch with proved queries until 'resumed'
        break;
      case 'resumed':
        stopPolling();
        break;
    }
  }
} finally {
  // Set once the subscription opened, even after an error ended it.
  if (subscription.resumeHeight !== undefined) saveResumeHeight(subscription.resumeHeight);
}
```

- A filter is told apart by `type`: `{ type: 'documents', dataContractId, documentTypeName?, batchOwnerId?, actions? }` or `{ type: 'addresses', addresses, role? }`. An action is `create`, `replace`, `delete`, `transfer`, `updatePrice` or `purchase`, optionally narrowed by `newDocumentWhere` and `originalDocumentWhere` (where clauses in the format `sdk.documents.query` takes), `ownerIds` (the transfer recipient or buyer) and `price` (`[operator, value]`). `role` is `any` (default), `sender` or `recipient`. Unknown keys and values are refused, and so are filters no node takes, such as 17 of them or an action with clauses in a filter without a `documentTypeName`: the loop throws an error of kind `InvalidArgument` before anything is sent. What only the contract can tell, such as an unknown document type, the node refuses.
- `options` are `fromBlockHeight`, `sources` (streams read at once, 1 to 4), `idleTimeoutMs`, `maxBackoffMs` and `interruptedAfterFailures`. Each one left out keeps the Rust SDK's default; without `fromBlockHeight` the subscription starts after the newest block a proved read shows.
- Only transitions that executed successfully are delivered. With proofs on (the default) each one executed in the block the quorum signed at `blockHeight`. `matchedFilters` and `matchedBatchPositions` are the node's word and not proved. `stateTransitionBytes` are the bytes `stateTransitionHash` is the hash of.
- Leaving the loop, or `subscription.close()`, releases the streams; a `close()` while a read waits ends the loop without an error. An error that ends the subscription (a refused request, such as a network not yet proven at protocol version 16) is thrown by the loop.

## Contributing

Feel free to dive in! [Open an issue](https://github.com/dashpay/platform/issues/new/choose) or submit PRs.

## License

[MIT](LICENSE) &copy; Dash Core Group, Inc.
