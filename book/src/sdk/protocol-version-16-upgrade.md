# Updating Apps for Protocol Version 16

Protocol version 16 arrives with Platform 5.2. It is not released yet, and no network has a date
for it. It changes the form data contracts are stored and proved in, and an app built on a 5.1
SDK cannot read that form. A contract the new form cannot hold keeps its old one, but on
4 December 2026 mainnet and testnet held none: plan for every contract to change.

**Wallets and apps must update to a 5.2 SDK before protocol version 16 activates on the network
they use.** This applies to every SDK: Rust (`dash-sdk`), JavaScript (`@dashevo/evo-sdk`,
`@dashevo/wasm-sdk`), Swift and Kotlin. The legacy `dash` package needs at least its 8.2 release
to read contracts again. It is not recommended for new work, so prefer a move to
`@dashevo/evo-sdk`.

A 5.2 SDK reads a network at protocol version 15 and at 16, so an app can ship the update ahead
of the activation and needs no second release when the network switches.

Nothing can be changed on the network side to keep a 5.1 client reading contracts: a proof
carries the bytes as they are stored, and only a client that knows the new form can read them.

## How much time there is

An activation has two steps, both at the first block of an epoch:

1. **Scheduled.** While an epoch runs, each evonode on 5.2 signals version 16 with the blocks it
   proposes. If more than 67% of the active evonodes signalled it within that epoch, the first
   block of the next epoch schedules version 16.
2. **Active.** The first block of the epoch after that runs version 16.

The activation is certain only once it is scheduled, and from there it is one epoch away:

| Network | Epoch length | From scheduled to active | From enough evonodes signalling to active |
|---|---|---|---|
| Mainnet | 788,400 seconds | About 9 days | About 9 to 18 days |
| Testnet | 3,600 seconds | About 1 hour | About 1 to 2 hours |

**On testnet, one hour is not enough to ship anything.** Have the 5.2 build of your app out
before testnet's evonodes upgrade. On mainnet, nine days can be shorter than an app store review
and the time users take to update, so do not wait for the schedule there either.

To follow the signalling in JavaScript:

```typescript
const state = await sdk.protocol.versionUpgradeState();
// state.nextProtocolVersion: 16 once an evonode has signalled it in this epoch
// state.voteCount: how many evonodes have; the count starts again with each epoch
```

This counts signals and does not say that version 16 is scheduled. A node's raw `getStatus`
answer does: `version.protocol.drive.next_epoch` reads 16 while 16 is scheduled and not active
yet. The Rust SDK gives it in `EvoNodeStatus`. The JavaScript status object leaves it out.

## What stops working for a 5.1 client

From the first block of protocol version 16:

| What fails | Why |
|---|---|
| Fetching a contract, proved or not | The activation block rewrites the stored contracts as typed definitions, contract format version 3. A 5.1 SDK reads formats 0 to 2. |
| Everything that fetches a contract first: document queries and counts, DashPay profiles, checking whether a DPNS name is free, registering a name, and document writes | The SDK needs the contract to build the request and to verify the answer. |
| Creating or updating a contract | A 5.1 SDK sends the contract as JSON schemas, which version 16 refuses without a fee (`StateTransitionNotActiveError`, 10603). |
| Fetching an identity, or its keys, when it holds a key of a type new in version 16 | A 5.1 SDK does not know the key type. The identities 5.2 wallets create hold such keys. |
| Confirming an identity create, an identity update or a top-up from the shielded pool | The proof names only the keys the transition names, where a 5.1 SDK expects every key of the identity. |
| Paying to a `P2PKH` or `P2SH` Platform address, the only transparent types a 5.1 SDK knows: transfers, change outputs, unshielding | Version 16 credits neither type any more (`DeprecatedPlatformAddressTypeError`, 10830). Spending from one still works. |
| A shielded transfer | Its fee must be exact and now includes the [archive fee](../fees/overview.md#archive-fee), which a 5.1 SDK leaves out (`InsufficientShieldedFeeError`, 40904). |
| Finalized epoch information | It is stored in a new version that holds the archive fees. |

**A write whose confirmation fails is unconfirmed, not refused.** An identity create or update
sent by a 5.1 SDK can have been executed although the SDK reports a proof error. An app must not
submit it again. Check the identity with a client on a 5.2 SDK.

### What the app sees

An Evo SDK 5.1 that has verified the network's version fails with a `Config` error:

```text
the network runs protocol version 16, and this SDK knows protocol versions up to 15: it cannot
read every answer of the newer version, and could read no answer to this request; update the SDK
to a release that knows protocol version 16
```

One that could not verify the version yet reports the failed read itself, a `Proof` error:

```text
UnexpectedVariant { type_name: "DataContractInSerializationFormat", allowed: Range { min: 0, max: 2 }, found: 3 }
```

The legacy `dash` package before 8.2 has no such check and always fails with that decode error,
after `Parsing of serialized object failed`.

### What keeps working for a 5.1 client

- identity balances and nonces, and identities that hold no key of a new type;
- epoch information (`getEpochsInfo`), total credits, status and the version upgrade state;
- vote polls by end date and the latest version numbers of contracts;
- a read for which the SDK already holds the contract. The Evo SDK carries its own copy of the
  DPNS contract, so resolving a name to an identity, and finding the names of an identity, still
  answered in our test. Checking or registering a name did not get that far.

Do not build on this list. It is what is left, not a supported way to run.

## What an app should do before the activation

1. **Update to a 5.2 SDK and release.** See [How much time there is](#how-much-time-there-is).
2. **Tell users of older builds to update.** A build that is already out can detect the
   situation itself, if it has a check like this one:

   ```typescript
   const status = await sdk.system.status();
   const running = status.toJSON().version.protocol.drive.current;
   const known = await EvoSDK.getLatestVersionNumber();
   if (running > known) {
     // Ask the user to update the app
   }
   ```

   In Rust and Swift, `ProtocolVersionInfo` has the same answer (`newer_protocol_available`,
   `newerProtocolAvailable`), from verified answers only. Ship the check in the 5.2 build too: it
   serves the next upgrade.
3. **Take documents priced at 0 off sale.** From version 16 anyone who may buy a document priced
   at 0 gets it for the fees alone, also when the price was set before the upgrade. The same
   holds for a token with a direct purchase price of 0. If a document was priced at 0 to stop its
   sale, transfer it to its current owner instead, which removes the price
   ([Trading](../contract-keywords/ownership-and-trading.md#trademode)).
   An app that sells documents asks the SDK whether the network does this yet, instead of comparing
   versions: `ProtocolVersionInfo::zero_price_is_free()` in Rust, `zeroPriceIsFree` of the same
   info in Swift, Kotlin and React Native. It is unset until an answer has been verified.
4. **Make the last updates to contracts version 16 no longer lets you update.** Such a contract
   stays readable and its documents keep working, but every update of it is refused:
   - one with an index that names the same property twice;
   - one with a `findBy` reference that no unique index covers with exactly its keys;
   - one with a document type that names more than 16 other contracts in its references;
   - one with a schema that
     [does not read as a typed definition](../data-model/data-contracts.md#what-a-contract-transition-carries).

## What changes for an app on a 5.2 SDK

The SDK handles the new contract form and the new proofs by itself. These points need a change in
the app, and apply once the network runs version 16.

### Contracts

- **Integer properties name their type.** A schema you register says `"type": "u16"` or another
  [integer type](../contract-keywords/property-schemas.md#integer-types). One that still says
  `"type": "integer"` for a stored value is refused. Convert a contract source once, with
  `contract.namingIntegerTypes(16)` in JavaScript or `DataContract::naming_integer_types` in
  Rust. A network at version 15 refuses the new names, so an app that publishes contracts on
  both sides of the upgrade chooses by the version the network runs. Contracts already registered
  are converted by the activation block.
- **An update repeats the keywords and the description.** An update that leaves them out removes
  the contract from the
  [keyword search](../contract-keywords/contract-config.md#keywords-and-description).

### Identities and keys

- **Existing keys keep working.** Nobody has to replace a key for this upgrade.
- **`ECDSA_SECP256K1` keys can still be added**, for every purpose and at every security level,
  `MASTER` included, to new and to existing identities. This is a transition, and a later
  protocol version ends it. The SDKs register post-quantum keys for a new identity, and an app
  should move to them.
- **Most other classical keys can no longer be added**: `ECDSA_HASH160`, `BLS12_381`,
  `BIP13_SCRIPT_HASH` and `EDDSA_25519_HASH160` are refused with
  `ClassicalIdentityPublicKeyNotAllowedError` (10541). In an identity create funded by an asset
  lock or by addresses, the refusal is charged. Call `sdk.identities.checkCreateKeys(publicKeys)`
  before funding an identity.
- **An identity of more than 1,000 keys is not read whole in one answer.** A node refuses it, and
  so does `Identity::fetch` and what is built on it. Read the keys the app needs, or the identity
  [page by page](identity-keys.md#one-answer-holds-1000-keys).
- [Identity Keys](identity-keys.md#no-new-classical-keys-from-protocol-version-16) has the full
  rules, and [Wallet Utilities](../evo-sdk/wallet-utilities.md#post-quantum-identity-keys) shows
  how to derive the new keys.

### Platform addresses

Show and pay `P2PQKH` addresses. A payment to a `P2PKH` or `P2SH` Platform address is refused,
so an address of these types that an app has published, printed or saved can no longer receive.
The credits on it stay and can be moved. See
[Post-quantum platform addresses](../evo-sdk/wallet-utilities.md#post-quantum-platform-addresses).
Core addresses and shielded addresses do not change.

### Fees

Every state transition except a masternode vote also pays an
[archive fee](../fees/overview.md#archive-fee) for the bytes it takes in a block, and an identity
signature pays for hashing what it signs. Do not keep fee amounts measured on version 15, and
leave a user's balance room for the higher cost.

A withdrawal from a platform address or from the shielded pool also pays 100,000,000 credits
(0.001 Dash) more than on version 15: the charge for the quorum's signature on the withdrawal,
which a withdrawal from an identity always paid
([Withdrawals pay for the quorum's signature](../fees/overview.md#withdrawals-pay-for-the-quorums-signature)).
The charge is separate from the archive fee, which comes on top of it. The SDK's shielded
builders and fee estimates include both for version 16. What the higher fee does to a shielded
withdrawal depends on how its amount is given:

- **An exact amount**, the usual case: the amount that goes to Core stays what the app asked for,
  and the fee is added to what leaves the pool. The user needs a larger shielded balance for the
  same withdrawal. Do not change the amount the app asks for.
- **Everything the notes hold**, or a withdrawal that is already signed: what leaves the pool is
  fixed and the fee comes out of it, so less goes to Core. A withdrawal signed with the fee of
  version 15 is not refused for its fee. Version 16 takes its own fee out of the signed amount
  and pays out the rest, unless the rest is below the least a withdrawal may pay out.

An identity must hold 340,000,000 credits (0.0034 Dash) beside the amount of a withdrawal,
400,000,000 on version 15, so a user can withdraw a little more of a balance. It is a check and not
the fee ([Minimum Fees](../fees/overview.md#minimum-fees)). From version 16 a `user_fee_increase`
raises it, like the minimum of every other transition: an increase of 100 doubles it. The wallet SDKs offer the largest amount by
the rules of the version the network runs; an app that computes it itself keeps 400,000,000 until
version 16 is active.

### Documents

- **A cost in another contract's token needs a `CRITICAL` key.** When a document type charges a
  token of another contract, the action is signed for like a transfer of that token. A lower key
  is refused, with a fee (`InvalidSignaturePublicKeySecurityLevelError`, 20004). See
  [Token Costs](../contract-keywords/token-cost.md#tokens-of-another-contract-contractid).
- **A document can be transferred only to a registered identity.** Any other recipient is
  refused, with a fee (`RecipientIdentityDoesNotExistError`, 40216).
- **A lookup of a composite query is read in its own order.** Before version 16 the page decided
  the order of every sub-query, by a rule that treated the first page of a feed and the next one
  differently. Now a lookup is read as its `orderBy` says, and one without an `orderBy` follows
  the page's. Check a lookup that has a `limit` and no `orderBy` under a page ordered newest
  first: the limit now keeps the documents with the highest bound values on the first page too.
  Two combinations are refused, and need separate requests: two lookups that read the same index
  path in opposite orders (one without an `orderBy` counts with the order it takes from the page),
  and a lookup that reads an index below a key another sub-query returns the documents or the
  count of.

### Epochs

**`getEpochsInfo` with `ascending: false` lists the newest epoch first.** It listed the epochs
oldest first in both directions before. An app that takes the last entry of such a page for the
newest epoch has to take the first one, or go by the epoch's index, which is right on both sides
of the upgrade. A node's answer without a proof changes with the version the network runs. A
proved answer, the usual one, changes with the version the SDK verifies with, which follows the
network's unless the app set a higher one.

### Fee shares

A contract may now divide its owner pot, where the `owner` parts of its
[action fees](../contract-keywords/action-fees.md) collect, into shares held by identities
(`config.feeShares`). Each holder claims what its shares earned, and may transfer or sell them
with the new `share` item of a batch. [Fee Shares](../data-model/fee-shares.md) describes all
of it.

Most apps have nothing to do. No existing contract has fee shares, and none gets them unless
its owner adds them with a contract update. An app is affected only in these cases:

- **Its contract declares fee shares.** The declaration can never be changed or removed, and
  the credits in the owner pot at that moment go to the holders. From then on the contract owner
  claims as a holder, for its own shares only.
- **The contract owner pays action fees on such a contract.** It is charged the `owner` part,
  which it does not pay on a contract without fee shares. An owner that sponsors gas has to
  hold enough for it
  ([What the contract owner pays](../data-model/fee-shares.md#what-the-contract-owner-pays)).
- **It shows who earns a contract's owner pot.** On a contract with fee shares that is the
  holders, read with `getContractFeeShareHolders`, not the contract owner.

All SDKs claim, transfer and sell fee shares. The names of the calls are in
[Client support](../data-model/fee-shares.md#client-support).

### DashPay

A profile publishes its Platform address in a new property, and contacts can be made through a
post-quantum key exchange. The earlier contact requests still work. See
[Protocol versions 15 and 16](../dashpay/overview.md#protocol-versions-15-and-16).

## Code changes when moving to a 5.2 SDK

These apply as soon as an app builds against 5.2, whatever version the network runs:

- **JavaScript:** `broadcastAndWait`, `waitForResponse`, `waitForAffectedState` and
  `broadcastAndWaitForAffectedState` of `sdk.stateTransitions` return a
  `StateTransitionWaitResult`. The value they returned before is its `result`.
- **JavaScript:** the query of `sdk.voting.votePollsByEndDate` no longer takes an `offset`.
- **Rust:** a `match` that lists every variant of `KeyType`, `PlatformAddress`,
  `AddressWitness`, `DataContractInSerializationFormat`, `FinalizedEpochInfo`,
  `BatchedTransition` or `StateTransitionProofResult` needs arms for the new ones, or a
  wildcard arm.
- **Swift and Kotlin:** use the native library and the SDK sources of the same release.

The [changelog](https://github.com/dashpay/platform/blob/v5.2-dev/CHANGELOG.md) lists every
breaking change of the SDKs under each 5.2 release.

## Testing the update

Run the app against a network at version 15 and against one at version 16. Until testnet has
activated version 16, that is a devnet or a local network built from the `v5.2-dev` branch
([Networks and Environments](../evo-sdk/networks-and-environments.md)).

The lists of what fails and what keeps working come from the released Evo SDK 5.1.3 and `dash`
8.1.3, run on 30 December 2026 against a devnet at version 16, and from the code for the writes,
which were not sent.
