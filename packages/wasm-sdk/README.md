# WASM SDK

Dash Platform WebAssembly SDK for JavaScript and TypeScript. The core is implemented in Rust and compiled to WebAssembly; a thin ESM wrapper exposes a convenient JS API that works in both Node.js and modern browsers.

The SDK provides:
- Cryptographic utilities: mnemonic generation/validation, key derivation, key pair generation, address validation, message signing.
- Platform state transitions and queries: identities, documents, data contracts, tokens, groups, epochs/system, voting, proofs (when supported).
- A builder pattern (`WasmSdkBuilder`) to configure and construct a client for network-backed queries.

This package ships a single-file ESM build (`dist/sdk.js`) with the Wasm inlined and compiled off the main thread in browsers. Advanced users can also opt into separate raw artifacts under `dist/raw/*`.

---

## Install

From npm (consumer apps):

```bash
npm install @dashevo/wasm-sdk
# or
yarn add @dashevo/wasm-sdk
```

From this monorepo (contributors):

```bash
# fast for development
yarn build
# or optimized
yarn run build:release
```

The package is ESM-only ("type": "module"). In CommonJS, use dynamic import().

---

## Usage

Always call `await init()` once before using the API. It is idempotent and safe to call multiple times.

### Node.js (ESM)

```js
import init, * as sdk from '@dashevo/wasm-sdk';

// Initialize Wasm (Node uses an inlined binary; no assets to load)
await init();

// Crypto helpers
const { address } = sdk.generate_key_pair('testnet');
console.log('Address:', address);

// Optional: enable logs (silent by default)
await sdk.WasmSdk.setLogLevel('warn'); // or 'info' | 'debug' | full filter

// Platform queries via a client
let builder = sdk.WasmSdkBuilder.testnetTrusted();
builder = builder.withSettings(5000, 10000, 3, true);
const client = await builder.withLogs('warn').build();

const DPNS = 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec';
const docs = await client.getDocuments({
  dataContractId: DPNS,
  documentTypeName: 'domain',
  limit: 5,
});
console.log('Docs:', docs.length);

client.free();
```

### Browser (bundler, ESM)

```js
import init, * as sdk from '@dashevo/wasm-sdk';

// Initialize Wasm (browser compiles in a Web Worker; no separate .wasm files)
await init();

const ok = sdk.validate_address('yXXX...', 'testnet');
```

### Quorum keys: trusted or verified

Proof verification needs the public key of the Platform quorum that signed each response. A builder takes them from one of two contexts:

- `WasmTrustedContext` (`await WasmTrustedContext.prefetchTestnet()`, then `builder.withTrustedContext(context)`) fetches the quorum lists from the network's quorum service and trusts what it returns. It works on every network, including devnets and local.
- `WasmVerifiedContext` (mainnet and testnet only) proves each key with a DIP 175 quorum proof from a checkpoint built into the SDK. The quorum service then only relays the proofs; a relay that lies can delay requests but cannot make the SDK accept a forged key. Nothing is fetched up front: a key is proven the first time a response signed by its quorum is verified.

```js
const context = sdk.WasmVerifiedContext.testnet(); // or .mainnet(), optionally with relay URLs
const client = sdk.WasmSdkBuilder.testnet().withVerifiedContext(context).build();

// ... after queries ran: proofs grow with the age of the state they start from,
// so save where they got to (e.g. on page hide)...
// One key per network: a continuation only resumes a context of the network that saved it.
localStorage.setItem('dash-continuation.testnet', JSON.stringify(context.continuation()));
// ...and resume from it next time (a `QuorumProofContinuation`: `{ anchor, states }`).
const relays = undefined; // or ['https://relay.example']
const saved = localStorage.getItem('dash-continuation.testnet');
let next = sdk.WasmVerifiedContext.testnet(relays); // invalid relays throw here
if (saved) {
  try {
    next = sdk.WasmVerifiedContext.testnetFromContinuation(JSON.parse(saved), relays);
  } catch {
    // Refused or unreadable, so it would fail every later load too: drop it.
    localStorage.removeItem('dash-continuation.testnet');
  }
}
```

A continuation's `anchor` is the newest verified state more than one DKG interval (24 blocks) below the lowest Core height of a response the SDK verified with the context's keys (the context's own starting point if none was verified, or if no kept state is that far below it, as with a recent custom checkpoint). A Platform quorum signed that height, so Platform reached it, and Platform's height only rises: the next session can still prove the heights Platform reports. The margin is there because a key verified at a height may rest on evidence up to one DKG interval below it (the grace for the block on which Platform still signs with a quorum Core has just retired), and the next session needs a state below that evidence to prove the key again. A response that fails verification never moves the anchor, and neither do keys proven only through `fetchQuorumPublicKey`. `states` are the newer verified states, so proofs stay short. Saved before any response was verified, a continuation is just the starting point and its states. Save the whole continuation rather than `latestVerifiedState()`: that state is often above Platform's height, and no key at or below a lone starting state can be proven. `mainnetWithCheckpoint` / `testnetWithCheckpoint` start from a single `QuorumProofState` you checked independently, in the form of the `target` Dash Core's `getquorumproofchain` returns. Checkpoints and continuations are trust configuration: only pass back what a context saved. A continuation does not record the checkpoint it started from, so it stays trusted after an SDK release replaces that checkpoint; if a release's notes say to, drop saved continuations.

Relays are 1 to 8 base URLs whose `/proofs` endpoint serves the proofs; each must be `https` (plain `http` only on a loopback host). As with the Rust SDK's builder, the context attached last is the one the SDK uses. `build()` throws when the Rust SDK refuses the configuration: a verified context of another network than the builder's, or one with `withProofs(false)`. Contracts a verified SDK caches are persisted apart from the trusted ones (`dash-sdk.contracts.<network>.verified`). The verified context discovers no masternode addresses, so the builder keeps the addresses it has (its preset or `withAddresses` list, or those a trusted context attached before it discovered). The public mainnet quorum service does not serve proofs yet, so on mainnet pass relays that do.

### Advanced: raw artifacts (separate .wasm)

If you prefer to manage the `.wasm` file via your bundler, import the raw entry explicitly:

```js
import init, * as sdk from '@dashevo/wasm-sdk/raw';
await init(); // wasm-bindgen will resolve and fetch wasm_sdk_bg.wasm
```

Configure your bundler accordingly. For webpack 5:

```js
// webpack config
module.exports = {
  experiments: { asyncWebAssembly: true },
  module: { rules: [{ test: /\.wasm$/, type: 'asset/resource' }] },
};
```

---

## How bundling works

The publishable build provides two ways to consume the SDK:

1) Single file (default): `import '@dashevo/wasm-sdk'`
- `dist/sdk.js` inlines the Wasm (base64) to avoid asset pipelines and MIME issues.
- Browser: compiles the inlined bytes in a Web Worker to avoid main-thread stalls and 8MB sync limits; then instantiates on the main thread.
- Node: uses the inlined bytes with initSync internally; you still call `await init()` for a consistent API.
- The wrapper imports a sanitized variant of the wasm-bindgen glue so bundlers do not "see" any `new URL('…wasm')` and therefore will not emit a `.wasm` asset.

2) Raw artifacts (opt-in): `import '@dashevo/wasm-sdk/raw'`
- `dist/raw/wasm_sdk.js` (unmodified wasm-bindgen output) plus `dist/raw/wasm_sdk_bg.wasm`.
- Your bundler must serve the `.wasm` with the correct content type and URL rewriting.

Why this design?
- Eliminate flaky Wasm asset handling in test/dev and simplify consumer setup.
- Keep an escape hatch for asset-pipeline users.

---

## Build (contributors)

Prerequisites: Rust toolchain, `wasm-pack`, and (optionally) Binaryen for optimized builds.

Commands (run at repo root or inside `packages/wasm-sdk`):

```bash
# Development build (fast)
yarn workspace @dashevo/wasm-sdk build

# Release build (optimized)
yarn workspace @dashevo/wasm-sdk build:release
```
---

## Test (contributors)

Unit tests (Node + browser/Karma):

```bash
yarn workspace @dashevo/wasm-sdk test:unit
```

Functional tests (networked; some cases may be skipped if offline):

```bash
yarn workspace @dashevo/wasm-sdk test:functional
```

Functional tests need the development build (`yarn workspace @dashevo/wasm-sdk build`), which adds the `mocks` feature for the test-only `generateTestIdentityKeys`. The release build leaves it out.

---

## API highlights

Examples (after `await init()`):

```js
// Addresses & keys
const { address, private_key_wif } = sdk.generate_key_pair('mainnet');
sdk.validate_address(address, 'mainnet');
const addr = sdk.pubkey_to_address('02...pubkeyHex', 'testnet');

// Mnemonics & derivation
const m = sdk.generate_mnemonic(12);
const r = sdk.derive_key_from_seed_with_path(m, undefined, "m/44'/5'/0'/0/0", 'mainnet');

// Network client
let b = sdk.WasmSdkBuilder.testnetTrusted();
const client = await b.withSettings(5000, 10000, 3, true).withLogs('info').build();
const status = await client.getStatus();
// Enumerate contracts one page at a time, ascending by id (pass the last key as startAfter)
const contracts = await client.getDataContractsByRange({ limit: 100 });
// Check that contracts held locally are still current (versions only; the contracts themselves only with includeContracts)
const versions = await client.getDataContractsLatestVersions({ contractIds: ['GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec'] });
// Contract groups: a group's owner/admins/name, its members one kind at a time (page with nextStartAfter), and the groups a contract is in
const contractGroupId = '8Y4NJ3bDgNvWm6tMMXAdEWQEvkqbCiCSwK9KpQTPMFZ2'; // a contract group id, not a contract id
const groupInfo = await client.getContractGroupInfo(contractGroupId);
const members = await client.getContractGroupMembers({ contractGroupId, kind: 'contracts', limit: 50 });
const memberships = await client.getContractGroupsForContract('GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec');
// What is left of the budgets of an identity's keys: a bigint per budgeted key (0n = spent), undefined for a key without a budget
const budgets = await client.getIdentityKeysRemainingBudgets('5mjGWa9mruHnLBht3ntBi8CZ6sNk3hZZsQMgTvgQobjS', [3, 4]);
// Raise the limits of a key: add credits to its budget, or move its expiry later (signed by a MASTER key or an unlimited CRITICAL key)
const key = await client.identityUpdateKeyLimits({ identity, keyId: 5, addBudget: 100000000n, signer });
// Seed a contract the app already holds (a bundled snapshot); pair with the versions check above
client.addKnownContract(contract);
client.free();
```

The full surface includes identity, document, contract, token, group, epoch/system, and proof helpers.

### Logging

By default, the SDK is silent. You can enable tracing logs globally or via the builder:

```js
// Globally
await sdk.WasmSdk.setLogLevel('info');

// Or on the builder (applies immediately)
await sdk.WasmSdkBuilder.new_testnet().withLogs('wasm_sdk=debug,rs_dapi_client=warn').build();
```

Accepted values are simple levels ('off'|'error'|'warn'|'info'|'debug'|'trace') or a full EnvFilter string.

---

## Environment & compatibility

- ESM-only package ("type": "module"). Use dynamic import in CJS.
- Node.js: >= 22.
- Browsers: modern engines with WebAssembly + Web Workers.

---

## Troubleshooting

- "expected magic word 00 61 73 6d …" in browsers:
  - Ensure you import the default entry (`@dashevo/wasm-sdk`), not the raw one, unless you have configured Wasm assets.
  - Always `await init()` before calling functions.

- Karma/webpack serving errors:
  - Not applicable with the default single-file build. If you opt into `@dashevo/wasm-sdk/raw`, configure a `.wasm` asset rule and correct MIME type.

---

## Contributing & License

This package is part of the Dash Platform monorepo. Follow the repository’s contribution guidelines and do not commit secrets. See the root repository for license details.

---

## State transitions

In addition to read-only queries, the SDK exposes helpers to construct and submit state transitions (requires a networked client and valid inputs):

```js
import init, * as sdk from '@dashevo/wasm-sdk';
await init();

const builder = sdk.WasmSdkBuilder.testnetTrusted();
const client = await builder.build();

// Identity create (example — requires a valid proof and keys)
const proofJson = JSON.stringify({ /* platform-provided proof object */ });
const assetLockWif = 'Kx...';
const pubKeysJson = JSON.stringify([
  { keyType: 'ECDSA_SECP256K1', purpose: 'AUTHENTICATION', securityLevel: 'MASTER', privateKeyHex: '...' },
]);
await sdk.identityCreate(proofJson, assetLockWif, pubKeysJson)
  .then(() => {/* submitted */})
  .catch((e) => {/* handle error */});

// Token transfer (negative example if parameters are invalid)
await sdk.tokenTransfer('contractId', 0, '1000', 'senderIdentityId', 'recipientIdentityId', assetLockWif, null)
  .catch(() => {});

client.free();
```

### Atomic batches

`WasmSdk.buildBatch` takes one ordered array of `BatchItem` actions.
The example requires a network that allows two items. A lower count limit
causes a typed refusal before submission. The SDK never splits the actions.

```js
import { VerifiedBatchFinalState } from '@dashevo/wasm-sdk';

const intent = await client.buildBatch({
  ownerId, balance, identityKey, signer,
  items: [
    { type: 'documentReplace', document },
    { type: 'token', transition },
  ],
});
await intent.submit();
const wait = await intent.wait();
if (wait.result instanceof VerifiedBatchFinalState) {
  for (const item of wait.result.items) console.log(item.itemIndex, item.kind.type, item.entries);
  console.log(wait.result.batchEntries);
}
console.log(wait.metadata.height, wait.guarantee, wait.ownerBalance, wait.executionProved);
console.log(wait.receipt?.blockHeight, wait.receipt?.code, wait.receipt?.gasUsed);
```

`buildBatch` gives the `Document` of each `documentCreate` the id it is created
with, which commits to a nonce reserved then, so read `document.id` after it.
Give each create its own `Document`: one object holds one id.

Use `0n` for an automatically assigned token nonce. A fee share action is an
item too, `{ type: 'share', transition }` with a `ShareTransition`, numbered
the same way (see [Fee shares](#fee-shares)). This binding supplies an
identity signer and has no Orchard bundle signer or separate witness relay.
The Rust SDK owns form selection, signing, nonce reservations and verification.
Keep the intent for repeated waits, `submit()` retries with the same bytes,
`resolveByHash()` and `reconcileNonces()`, which returns `'stillPending'`, `'included'`
or `'firstNonceConsumed'`. The last rules the batch out from now on but does not say that
it never executed: call `resolveByHash()`. A missing receipt proves nothing, since the node
asked may not have it: keep the intent, and sign the items again only once you know that the
batch did not execute. `'included'`
covers a refusal with a fee too. Release the intent with `free()` when done, also after a
refusal: a batch every node refused on arrival holds its nonces until then. Once it is
freed it does not use up the contract's nonces: the SDK lends its first nonce to the
identity's next transition on that contract. At most one of the two executes: once either
used the nonce they share, the other can no longer be included.

All four full-transition waits and `BatchIntent.wait()` return a
`StateTransitionWaitResult`. Read the payload through `wait.result`, including
`wait.result.items` for a merged batch. The optional `wait.ownerBalance` is in
credits at `wait.metadata.height`. Check `wait.executionProved` for evidence
from the state proof or a verified success receipt.

A merged `VerifiedBatchFinalState` has guarantee `AffectedState` at `metadata.height`. Items stay in wire
order. An entry can be present, absent, a commitment or an unknown variant.
Handle `other` using its original tag or raw path, key or bytes. A singleton
retains its ordinary proof under `result`. A `VerifiedTransactionReceipt`
independently authenticates `blockHeight`, `code` and `gasUsed`. Merged execution is
unresolved without it.
From protocol version 16 every wait uses V1, which carries a receipt when the
node can supply one. Strict `broadcastAndWait` and `waitForResponse` accept a
result whose proof only authenticates the affected state (a merged snapshot, a
balance transfer, an identity create or a document delete from protocol version
16, among others) only with a verified receipt carrying code zero. A verified
nonzero code proves a paid refusal. A V1 transition refusal without a receipt raises
`ExecutionNotProved`, except that `broadcastAndWait` still settles the refusal
of a batch, a contract create or update, an identity update, a key limits
update, a contract moderation or a contract fee claim when a proved block shows
it. `broadcastAndWait` returns a proved refusal as Platform's verdict only for
those kinds and leaves any other kind's unconfirmed: an asset-lock or
address-funded flow cannot account for its charge, and a transfer or withdrawal
of an identity's credits is a payment to reconcile. A node
that reports it could not build the proof is a node failure: the wait asks
another node. Check the original transaction before resubmitting. Use `waitForAffectedState` or
`broadcastAndWaitForAffectedState` to accept a verified snapshot alone.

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

Both the local floor and a higher node reserve can produce a `BatchError`
with kind `InsufficientBalance` and `required` and `found` credits. An app can
provide the reserve once by funding the identity or sending credits. The
unused portion stays available after success. For `Refused` or `MissingDetail`,
inspect `error.refusal.receipt` and `provedIncludedPaid`. A node's consensus
detail, message and item index are unverified hints.

### The state before the block

From protocol version 16 a wait also asks the node for a proof of the same keys
at the block before the one that executed the transition. Every wait result
carries the answer as `wait.stateBeforeBlock`, a `StateBeforeBlockVerification`:

```js
const wait = await client.broadcastAndWait(transition);
const before = wait.stateBeforeBlock.verified;
if (before) {
  // Verified against the quorum signature of its own block, one below wait.metadata.height
  console.log(before.metadata.height, before.metadata.timeMs);
  console.log(before.result, before.ownerBalance); // the keys before the block, wait.result after it
} else {
  console.log(wait.stateBeforeBlock.type); // 'notInResponse' or 'notReadable'
}
```

`type` is `verified`, `notInResponse` or `notReadable`. `before.result` uses the
proof result classes of `wait.result`: a batch is read per item as a
`VerifiedBatchFinalState`, a credit transfer as a `VerifiedBalanceTransfer`, a
top-up or credit withdrawal as a `VerifiedPartialIdentity`, and other kinds as
`VerifiedStateEntries`. `before.ownerBalance` is the owner's balance in that
block for the kinds whose proof carries it, and undefined otherwise.

A missing state before the block is normal: a node proves it only when the wait
reached it before that block was finalized, and within its limits, so a wait
that starts after the block, such as one for a transition sent earlier, does
not have it. It comes only beside the transition's receipt in that block, so
`wait.receipt` is set whenever `stateBeforeBlock.type` is not `notInResponse`. That is `notInResponse`, as is a
network before protocol version 16. `notReadable` means the answer carries it
but this SDK has no reader for it. A state before the block that the answer
carries and that does not verify fails the whole wait, as a failing proof of
the block itself does. Pass `{ proveStateBeforeBlock: false }` in the put
settings to not ask for it. The typed methods (`documentCreate`, `tokenMint`,
`identityTopUp` and the like) return their usual values and do not expose it.
To read it, submit through `buildBatch`, `signIdentityTransition`, a raw
transition or one of the full-transition waits above. The writes of
[fee shares](#fee-shares) are the exception: they resolve to the wait's result.

### Fee shares

From protocol version 16 a contract may divide its owner fee pot into fee
shares held by identities (`config.feeShares`). A holder claims what its shares
earned, hands shares on, and sells them through an offer at a fixed price for
each.

```js
const contract = await client.getDataContract(contractId);
if (!contract) throw new Error('no such contract');
const offer = await client.getContractFeeShareOffer({ contractId, sellerId });
if (!offer) throw new Error('the seller has no offer');

// The total is the buyer's own limit: the SDK reads no offer to fill it in.
const bought = await client.contractPurchaseFeeShares({
  contractId, buyerId, sellerId, shares: 50_000,
  totalAgreedPrice: 50_000n * offer.pricePerShare,
  identityKey, signer,
});
console.log(bought.result.buyerHolding, bought.executionProved, bought.receipt?.code);

// Later, once the contract's actions paid fees. A holding that was just bought is owed
// nothing yet, and a claim of nothing is refused, with a fee.
const state = await client.getContractFeeShareHolding({ contractId, identityId: buyerId });
const owed = state.owed(contract); // what a claim would pay, as a bigint
if (owed > 0n) {
  const claim = await client.contractClaimFees({ identity, contractId, pot: 'owner', signer });
  if (claim.sharedOwnerPot) console.log(claim.sharedOwnerPot.payout, claim.sharedOwnerPot.holding);
}

await client.contractTransferFeeShares({
  contractId, senderId: buyerId, recipientId, shares: 10_000, identityKey, signer,
});
await client.contractOfferFeeShares({
  contractId, sellerId: buyerId, shares: 20_000, pricePerShare: 1_200n, identityKey, signer,
});
await client.contractWithdrawFeeShareOffer({ contractId, sellerId: buyerId, identityKey, signer });
```

- `contractTransferFeeShares`, `contractOfferFeeShares`,
  `contractWithdrawFeeShareOffer` and `contractPurchaseFeeShares` resolve to a
  `StateTransitionWaitResult` whose `result` is a
  `VerifiedContractFeeShareTransfer`, `VerifiedContractFeeShareOffer` or
  `VerifiedContractFeeSharePurchase`: the state the proof shows at
  `metadata.height`. It is the affected state, not evidence that the write
  executed. `executionProved` says whether it did, from the `receipt`.
- No result names an amount: no proof gives what a claim paid or what a
  purchase charged. A purchase charges the seller's price, which may be less
  than `totalAgreedPrice`.
- `contractClaimFees` resolves to one of two results, told apart by
  `sharedOwnerPot`: a pot paid out whole, or the state of an owner pot the
  contract shares, with `sharedOwnerPot.payout` (`'holding'`,
  `'wholePotOrHolding'` or `'notEstablished'`) saying what the wait
  established about the payout.
- The Rust SDK asks the network for protocol version 16 and holds the item to
  the protocol's rules before it takes a nonce, so a write that is refused
  there was not sent (`ProtocolVersionNotActive`, or the consensus error with
  its `code`). An error with `isResultUnconfirmed` set was sent, and nothing
  proved what became of it: read the holding or the offer before sending
  another.

### Transaction and witness bytes

`RawStateTransition` holds a `transaction` and an optional `witness` as
`Uint8Array` values. Its `id()` returns the Rust-computed SHA-256 of the
transaction bytes, the id the network knows the transition by;
`waitForStateTransitionResult` takes it as hex. `StateTransition.hash(false)` is
that id only for a transition that carries its signature inside, and throws on
one the SDK hands out whose signature travels beside it
(`BatchIntent.transition`, an event's `stateTransition`). A copy made with
`fromBytes` or through a typed class (`fromStateTransition`, `toStateTransition`)
no longer knows that, and its hash is not an id.

`broadcastRawStateTransition(raw, settings?)` sends the stored bytes.
`waitForRawStateTransition(raw, guarantee?, settings?)` and
`broadcastRawStateTransitionAndWait(raw, guarantee?, settings?)` return the
same verified result as the existing full-transition waits. They default to
`ExecutionProved` and can accept `AffectedState` explicitly. Omit the witness
for legacy transactions. `verifiedTransitionReceipt(raw, settings?)` checks
inclusion and the result for the exact transaction bytes and can also use a
transaction whose witness is unavailable. It returns `undefined` when the
SDK has no verified receipt.

Use `signIdentityTransition(transition, key, signer)` for a transition
authorized by one identity key. For a credit transfer, request an affected-state
proof explicitly. The fourth submit argument is optional.

```js
const intent = await client.signIdentityTransition(transition, key, signer);
await persistAttempt(intent.firstAttempt);
const wait = await intent.submitWithBeforeFallbackSend(
  signer, persistAttempt, 'AffectedState', { waitTimeoutMs: 10_000 },
);
```

Use the `'AffectedState'` proof guarantee to verify the resulting balances.
If an execution-proof wait returns `ExecutionNotProved`, reconcile the
retained attempt with `verifiedTransitionReceipt(intent.currentAttempt)`.
That outcome is separate from a definite witness refusal.

The callback receives the legacy pair if Rust needs to switch forms. Store
that pair alongside the original and resolve the callback only after the
write succeeds. A throw or rejection surfaces as a persistence error. The
intent retains the same pair as `currentAttempt` and retries the callback
on the next submission.
For a batch, `await intent.attempts()` returns copies of all signed pairs
retained by Rust. Use `await intent.submitWithBeforeFallbackSend(persistAttempt)`
to persist the legacy fallback. A persistence failure has `isRetriable === true`.
Retry the same method to persist the same attempt before it is sent.

`WasmSdkError.isWitnessesForbidden` exposes the SDK's
classification for raw sends. To let Rust handle a legacy retry for a
transition with one identity signature, use `signIdentityTransition` and
`submitWithBeforeFallbackSend`. Pass `0n` for `verifiedMaxWitnessBytes` only
when the network's verified limit is zero.

### Subscribing to state transitions

From protocol version 16, `subscribeToEvents(filters, options?)` streams the committed state transitions that match any of 1 to 16 filters, block by block. It resolves once the first stream is open, to a `StateTransitionSubscription`:

```js
const subscription = await client.subscribeToEvents([
  { type: 'documents', dataContractId, documentTypeName: 'note', actions: [{ action: 'create' }] },
  { type: 'addresses', addresses: [platformAddress], role: 'sender' },
], { fromBlockHeight: savedResumeHeight }); // a bigint, or leave it out for a live start

try {
  for (;;) {
    const event = await subscription.next();
    if (event === undefined) break; // closed
    if (event.type === 'stateTransition') {
      handle(event.blockHeight, event.stateTransitionHash, event.stateTransition, event.stateTransitionBytes);
    } else if (event.type === 'checkpoint') {
      save(subscription.resumeHeight); // event.blockHeight + 1
    } // 'interrupted': read what you watch another way until 'resumed'
  }
} finally {
  save(subscription.resumeHeight);
  subscription.free();
}
```

- `next()` resolves `undefined` once the subscription is closed, by `close()` or by freeing it, including a `next()` that was waiting. It rejects with a `WasmSdkError` when the subscription cannot continue, and every later call rejects too. Calls made while one waits settle in the order they were made.
- `resumeHeight` (a bigint) is the height to pass as `fromBlockHeight` after a restart. It never goes down and stays readable after a close or an error, until the object is freed.
- Filters and options are plain objects and are checked before anything is sent; their full TypeScript types are `StateTransitionFilter` and `SubscribeToEventsOptions`. Where clauses take the format `getDocuments` takes. Options left out keep the Rust SDK's defaults.
- Only transitions that executed successfully are delivered. With proofs on (the default) each executed in the block the quorum signed at `blockHeight`; `matchedFilters` and `matchedBatchPositions` are the node's word, not proved. Delivery is at least once: key what you do by `blockHeight` and `stateTransitionHash`.
- Until the network is proven to run protocol version 16, `subscribeToEvents` rejects with a `ProtocolVersionNotActive` error and opens no stream.

### Giving up a DPNS name

From protocol version 15 the identity holding a DPNS name can throw it away, one of two ways. `name` is the label (`alice`) or the full name (`alice.dash`); `identityKey` and `signer` are the same as for `dpnsRegisterName`.

```js
// Delete: the name is free again, anybody may register it.
// Resolves to the id of the deleted domain document.
const deletedId = await client.dpnsDeleteName({ name: 'a-name-i-no-longer-want.dash', identityKey, signer });

// Tombstone: the name is deleted and nobody can register it again.
// Resolves to the tombstone Document the network stored.
const tombstone = await client.dpnsTombstoneName({ name: 'alice.dash', identity, identityKey, signer });

await client.dpnsIsNameTombstoned('alice.dash'); // true
await client.dpnsIsNameAvailable('alice');       // false: a tombstoned name is not available
```

- **A contested name can only be tombstoned.** A name whose normalized label is 3 to 19 characters of `a-z`, `0`, `1` and `-` is contested (`WasmSdk.dpnsIsContestedUsername(label)`): a masternode vote awards it, and the network refuses a delete of it. `dpnsDeleteName` rejects such a name before anything is broadcast.
- **A tombstone can not be undone by anyone.** Neither its owner nor anybody else can delete a tombstone. The DPNS contract says only that a tombstoned name may later be brought back and redistributed through a direct or indirect will of the DAO.

Before protocol version 15 both calls are refused, and no name is tombstoned: `dpnsIsNameTombstoned` answers false when its read succeeds. At any protocol version a read that fails rejects; it is never answered as false.
