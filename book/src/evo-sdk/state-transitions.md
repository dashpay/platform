# State Transitions

State transitions are the write operations of Dash Platform. Unlike queries
(which are free and instant), state transitions modify on-chain state, cost
credits, and must be signed with a private key.

> **API reference**: For the full list of state transition methods with
> parameters and examples, see the
> [State Transitions section](https://dashpay.github.io/evo-sdk-website/docs.html)
> of the Evo SDK Docs.

## How state transitions work

1. **Build** — The SDK constructs the transition (e.g., "create identity",
   "register name") from the parameters you provide.
2. **Sign** — You provide a private key (WIF format) and the SDK signs the
   transition.
3. **Broadcast** — The signed transition is sent to a DAPI node, which
   propagates it to the Platform chain.
4. **Wait** — The SDK waits for the transition to be included in a block and
   returns the result.

## Identity operations

### Create an identity

A new identity registers keys derived from the wallet's seed (see
[Post-quantum identity keys](wallet-utilities.md#post-quantum-identity-keys)), and is funded
either by an asset lock from Dash Core or from Platform addresses.

```typescript
import { EvoSDK, Identity, wallet } from '@dashevo/evo-sdk';

const { publicKeys, signer } = await wallet.newIdentityKeys({ seed, network: 'testnet', identityIndex: 0 });

// Check the keys at the protocol version the network runs before funding anything: a network
// before protocol version 16 refuses post-quantum keys, and from 16 most classical keys.
await sdk.identities.checkCreateKeys(publicKeys);

// Fund an asset lock in Dash Core, then:
const identity = new Identity(assetLockProof.createIdentityId());
publicKeys.forEach((key) => identity.addPublicKey(key));

await sdk.identities.create({ identity, assetLockProof, assetLockPrivateKey, signer });
```

`identities.create` and `addresses.createIdentity` check the keys again before they broadcast,
and reject with the reason when Platform would refuse them.

What the check covers, and what it does not:

- It reads the keys alone, at the protocol version the network proves now: key types and
  formats the network does not admit yet, classical keys a new identity may no longer register
  (from protocol version 16), and Platform's key structure rules. A refusal carries the code of
  the consensus error Platform would give.
- It does not tell whether a key is registered already. Use an identity index this wallet has
  not registered before (`findFromSeed` lists the ones it has): the keys of a used index belong
  to its identity, and Platform refuses them again, charging the asset lock or the input
  addresses for it.
- It needs a proved answer. When the network's protocol version cannot be proved (proofs off,
  or no quorum keys), `checkCreateKeys`, `create` and `createIdentity` refuse without sending
  anything. An SDK older than the network's protocol version refuses too, with a `Config`
  error that asks for an update.

### Find a wallet's identities again

An identity registered with `newIdentityKeys` is found from the seed alone: the SDK looks up the
identity holding the MASTER key of each identity index in turn, by the key's unique hash, and
stops after `gapLimit` (default 5) indices in a row hold none. An index is looked up by:

- the `ML_DSA_65_ECDSA_P384` MASTER key `newIdentityKeys` registers;
- the secp256k1 key of a wallet's BIP32 identity path, which every identity a wallet registered
  before protocol version 16 carries;
- a MASTER key of each other type the seed derives and Platform takes a new MASTER key of
  (`SLH_DSA_SHA2_128S`).

The Rust wallet finds identities by the same rule, so both agree on which identity indices a
seed has used. An identity found is one that carries the key as its MASTER key. Identities
registered at the same index with MASTER keys of different types are all returned, under that
index.

Finding an identity is not having its keys. `identitySignerFromSeed` signs with the keys of the
seed's own trees; for an identity registered with the BIP32 secp256k1 keys it holds none, and the
wallet that derives those keys signs for it. Such an identity is still returned, so that its
index is known to be used: do not register a new identity at it.

Each index costs a key pair and a proved query for each of those key types, the queries sent
together. The search looks up every index from `startIndex` to the end of the first run of
`gapLimit` empty indices, the empty indices between identities included.

The proofs authenticate the answers, not the questions: the nodes answering learn the hash of
each MASTER key asked for, the empty indices included, so they can link the identities found in
one search and recognise an identity registered later at an index they were asked about. An app
that needs its identities kept apart asks a node it trusts with that.

```typescript
const found = await sdk.identities.findFromSeed({ seed });
for (const { identityIndex, identity } of found) {
  // A signer for the identity's keys the seed reproduces
  const signer = await wallet.identitySignerFromSeed({
    seed,
    network: 'testnet',
    identityIndex,
    publicKeys: identity.publicKeys,
  });
}
```

### Top up an identity

A top up is funded by an asset lock, like a new identity: the lock's value is credited to the
identity at 1,000 credits per duff.

```typescript
// Fund an asset lock in Dash Core, then:
const identity = await sdk.identities.fetch(identityId);
if (identity === undefined) throw new Error('no such identity');

const balance = await sdk.identities.topUp({ identity, assetLockProof, assetLockPrivateKey });
// balance: the identity's new balance, in credits
```

### Transfer credits between identities

```typescript
await sdk.identities.creditTransfer({
  identityId: senderIdentityId,
  recipientId: recipientIdentityId,
  amount: 50000,
  privateKeyWif: senderAuthKeyWif,
  signingKeyIndex: 0,
  nonce: await sdk.identities.nonce(senderIdentityId),
});
```

### Register a key with a budget or an expiry

A key added with `totalBudget` or `expiresAt` is registered with those limits (protocol version 14): an application key that can spend at most so many credits, or that stops signing at a block time. Only AUTHENTICATION keys below MASTER may carry them. `identityUpdate` assigns the key id; the signer holds the identity's MASTER key and the new key's private key, since a new key signs its own registration.

```typescript
const appKey = new IdentityPublicKeyInCreation({
  keyId: 0,                      // reassigned to the next free id
  purpose: 'AUTHENTICATION',
  securityLevel: 'CRITICAL',
  keyType: 'ECDSA_SECP256K1',
  data: appKeyPublicKeyBytes,
  totalBudget: 500000000n,       // credits this key may take from the identity over its lifetime
  expiresAt: 1800000000000n,     // optional: block time in milliseconds from which it stops signing
});

await sdk.identities.update({ identity, addPublicKeys: [appKey], signer });
```

### Raise a key's limits

A key registered with a budget or an expiry can be topped up, or have its expiry moved later, without being replaced. The signer holds a MASTER key, or a CRITICAL authentication key without limits and without contract bounds; the budget is added to the total the passed identity's key shows.

```typescript
const key = await sdk.identities.updateKeyLimits({
  identity,
  keyId: 5,
  addBudget: 100000000n,        // credits added to the budget and to what is left of it
  expiresAt: 1800000000000n,    // optional: a later expiry in milliseconds
  signer,
});
```

## Document operations

### Create a document

```typescript
await sdk.documents.create({
  contractId: 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec',
  documentType: 'domain',
  document: {
    label: 'my-username',
    normalizedLabel: 'my-username',
    normalizedParentDomainName: 'dash',
    records: { identity: identityId },
    subdomainRules: { allowSubdomains: false },
  },
  identityId,
  privateKeyWif: authKeyWif,
  signingKeyIndex: 0,
  nonce: await sdk.identities.contractNonce(identityId, dpnsContractId),
});
```

### Replace, delete, transfer, erase

The `sdk.documents` facade also provides `replace()`, `delete()`,
`transfer()`, `purchase()`, `setPrice()` and, from protocol version 15,
`erase()` for purging the retained revisions of a deleted keep-history
document, with `history()` to read what is left. See the
[API reference](https://dashpay.github.io/evo-sdk-website/docs.html) for
parameters and the [Keep-History Documents](../drive/keep-history-documents.md)
chapter for the lifecycle those calls drive.

`replace()`, `transfer()`, `purchase()` and `setPrice()` each write a new
revision of the document, and the SDK sends the document's `revision` as
given. Pass the stored revision + 1: a document from `sdk.documents.get()`
carries the stored revision, so increase it first. `delete()` carries no
revision. A `replace()` of a document still at revision 1 is sent as a
create with a new document ID instead, so it can succeed without changing the
original.

```typescript
const document = await sdk.documents.get(contractId, 'card', documentId);
if (document?.revision === undefined) throw new Error('no stored revision');
document.revision += 1n;
await sdk.documents.setPrice({ document, price: 5000000n, identityKey, signer });
```

## Token operations

```typescript
// Mint tokens (requires minting authority)
await sdk.tokens.mint({
  tokenId: '...',
  amount: 1000,
  recipientId: '...',
  identityId: minterIdentityId,
  privateKeyWif: minterKeyWif,
  signingKeyIndex: 0,
  nonce: await sdk.identities.nonce(minterIdentityId),
});

// Transfer tokens
await sdk.tokens.transfer({
  tokenId: '...',
  amount: 100,
  recipientId: '...',
  identityId: senderIdentityId,
  privateKeyWif: senderKeyWif,
  signingKeyIndex: 0,
  nonce: await sdk.identities.nonce(senderIdentityId),
});
```

## DPNS name registration

`registerName` submits the preorder, waits for it, then submits the `domain`.

```typescript
import { EvoSDK, IdentityPublicKey, IdentitySigner } from '@dashevo/evo-sdk';

async function registerUsername(
  sdk: EvoSDK,
  identityId: string,
  label: string, // without .dash
  identityKey: IdentityPublicKey, // see below
  signer: IdentitySigner, // holds the private key of identityKey
) {
  const identity = await sdk.identities.fetch(identityId);
  if (identity === undefined) throw new Error('no such identity');

  return sdk.dpns.registerName({ label, identity, identityKey, signer });
}
```

`identityKey` is one of the identity's public keys that can sign a document: purpose
`AUTHENTICATION`, level `HIGH` or `CRITICAL` (never the `MASTER` key), enabled, not bound to
another contract, and, for a key with a budget or an expiry, with budget left and not
expired. Pick it from the keys whose private keys the wallet's signer holds; the wallet that
created the identity knows which those are.

For a contested name, pass `contestFund`: the most, in credits, the registration may pay into
the contest (see [Giving Your Users a Username](../dashpay/receiving.md#contested-names)).

## Waiting for results

The `sdk.stateTransitions` facade provides low-level control over a full signed
`StateTransition`. For a proof that this specific transition executed, use the
strict combined call:

```typescript
const wait = await sdk.stateTransitions.broadcastAndWait(stateTransition);
console.log(wait.result, wait.metadata.height, wait.ownerBalance);
```

For a transition already submitted with `broadcastStateTransition`, the strict
wait is `waitForResponse(stateTransition)`. For a multi-item batch, both strict
waits require a verified success receipt alongside the snapshot. A snapshot
alone or a V1 error without a receipt returns `ExecutionNotProved`. A verified
nonzero receipt proves a paid refusal.

A refused write's error carries that receipt as `refusalReceipt` (`blockHeight`,
`code`, `gasUsed`, the fee in credits the block charged). Read
`isResultUnconfirmed` before it: when it is `true` the outcome stays
unconfirmed whatever receipt comes with it.

When the answer also carried the state of the refused transition's keys around
that block, the error has it as `refusalStateAroundBlock` (`before` and
`after`, each with its own block's `metadata`). It shows what the block changed
in those keys, the other transitions of that block included; the refusal's own
cost is the receipt's `gasUsed`.

If a snapshot is the intended result, choose the affected-state workflow instead:

```typescript
const snapshot = await sdk.stateTransitions.broadcastAndWaitForAffectedState(stateTransition);
console.log(snapshot.result, snapshot.guarantee, snapshot.executionProved);
```

For an already submitted transition, including after a strict combined call
returns `ExecutionNotProved`, use `waitForAffectedState(stateTransition)` without
broadcasting it again. These affected-state waits retain GroveDB and trusted
quorum verification and also accept execution-proved outcomes. Snapshot-only
families include contract moderation and fee claims, contract updates, creates
and deletes of indexOnly documents, and from protocol version 16 deletes of any
document; the corresponding typed moderation, fee-claim and document helpers
already select this policy.

All four methods return a `StateTransitionWaitResult`, as does `BatchIntent.wait()`.
Read the typed payload from `.result` and the state proof's guarantee from
`.guarantee`. The verified state and optional `.ownerBalance` are snapshots at
`.metadata.height`. An optional receipt authenticates inclusion and the result
code at `.receipt.blockHeight`, which can differ from the snapshot height.
Check `.executionProved` to see whether the proof or a success receipt establishes
execution of the submitted transition.

### The state before the block

From protocol version 16 a wait also asks the node for a proof of the same keys
at the block before the one that executed the transition. Together with
`.result` it shows what that block changed. The result carries it as
`.stateBeforeBlock`:

```typescript
const wait = await sdk.stateTransitions.broadcastAndWait(stateTransition);
const before = wait.stateBeforeBlock.verified;
if (before) {
  console.log(before.metadata.height); // wait.metadata.height - 1
  console.log(before.result, before.ownerBalance);
}
```

`.stateBeforeBlock.type` is `verified`, `notInResponse` or `notReadable`. The
state before the block is often missing (`notInResponse`), and that is an
ordinary result: a node proves it only when the wait reached it before the block
was finalized, and within its limits. It comes only beside the transition's
receipt in that block, so `.receipt` is set whenever `.stateBeforeBlock.type` is
not `notInResponse`. `notReadable` means the SDK cannot read
the one the node sent. One that the node sent and that does not verify fails the
wait as a whole, so `.result` is never returned beside a bad one. The pair
shows the change of the whole block, so another transition of the same block
that touched the same keys is part of it. Pass `{ proveStateBeforeBlock: false }`
in the settings of a wait to not ask for it.

### Looking a write up by its id

`waitForStateTransitionResult(stateTransitionHash)` is a separate status lookup.
Its answer is the node's word, with no proof, so use a full-transition wait when
the application needs verified results.

It takes the id the network knows the write by, as hex: the SHA-256 of the
transaction that was sent. From protocol version 16 a batch and a write signed
with `signIdentityTransition` are sent with the signature beside the
transaction, which is then not `stateTransition.toBytes()`. Which call gives the
id depends on how the write was signed:

| The write | Its id |
|---|---|
| A batch (`sdk.batch`), after `submit()` | `id()` of the last of `await intent.attempts()` |
| A single write signed with `signIdentityTransition` | `intent.currentAttempt.id()` |
| A single write signed with `sign` or `signWithPrivateKeyBytes` and sent with `broadcastStateTransition` or `broadcastAndWait` | `stateTransition.hash(false)` |
| A transition a subscription delivered | `event.stateTransitionHash` |

`hash(false)` gives hex, the others give bytes. `hash(false)` throws on
`intent.transition` and on an event's `stateTransition` when the signature
travels beside them, because their own bytes are not the ones that were sent.
Only the object the SDK handed out knows this: a copy made with
`StateTransition.fromBytes`, or through a typed class such as
`BatchTransition.fromStateTransition(t).toStateTransition()`, hashes to a value
that is not an id.

## Nonces

Every state transition requires a **nonce** to prevent replay attacks. There
are two types:

- **Identity nonce** — incremented per identity for identity-level transitions
  (top-ups, credit transfers, token operations)
- **Contract nonce** — incremented per identity-contract pair for document and
  contract transitions

```typescript
const identityNonce = await sdk.identities.nonce(identityId);
const contractNonce = await sdk.identities.contractNonce(identityId, contractId);
```

Always fetch the nonce immediately before broadcasting. If another transition
lands between your fetch and broadcast, the nonce will be stale and the
transition will be rejected.
