# Calling a Contract

Reading does not take a call. The documents of a contract, and the tokens and credits it holds,
are read and proved [like all others](../sdk/fetch-traits.md). A call is a transaction: it is
signed, it costs a fee, and it can change something.

## A call

JavaScript:

```ts
const { returned, receiptId } = await sdk.smartContracts.call({
  contractId,
  method: 'score.create',
  arguments: ['chess', 7],
  maxFee: 200_000_000n,
  identity,
  signer,
});
```

Rust:

```rust
let call = ContractCall::new("score.create", vec!["chess".into(), 7u64.into()], 200_000_000);
let result = identity
    .call_smart_contract(&sdk, contract_id, call, None, signer, None)
    .await?;
```

In Kotlin and Swift a wallet signs: `wallet.callSmartContract(identityId, contractId, call,
signer)`. On the command line, in the workspace of the contract, whose package has the method's
arguments (`--package` names another one):

```sh
cargo dash-contract call <contract id> score.create '["chess", 7]' --identity <id> --key-file key.wif
```

| | |
|---|---|
| `maxFee` | the most the call may cost, in credits, beside the deposits. The identity has to hold it. What is not used is not charged |
| `maxUnits` | the most [computation units](execution.md#what-it-costs). As many as the network allows if absent |
| `version` | the version to call. The active one if absent |
| `deposits` | credits and tokens given to the contract with the call |
| `rights` | what the contract may take from the identity in this call, up to an amount |

A call that gives nothing and allows nothing can be signed with a key of security level HIGH.
Every other one, and every other action, needs a CRITICAL key.

An authentication key [bound to the contract](../sdk/identity-keys.md#contract-bounds),
or to a contract group that holds all of it, can sign calls of the contract too, and nothing else
about its code. The tokens such a call gives or allows have to be inside the bounds as well. Give
the key a [budget and an expiry](../data-model/key-limits.md), and an application that holds it
can't spend more than that, whatever it calls: the budget has to cover the `maxFee`, the credits
given and those the contract may take. A budget doesn't count tokens. A key bound to one document
type signs no calls.

`cargo dash-contract build` writes a client with a typed method for each method of a contract.
Without it, JSON has no way to write some arguments, so all SDKs take:

| Argument | Written as |
|---|---|
| an identifier | `{ "$identifier": "<base58>" }` |
| bytes | `{ "$bytes": "<base64>" }` |
| an integer beyond 2^53 − 1 | `{ "$integer": "<digits>" }` |
| a float that is a whole number | `{ "$float": 2 }` |

JavaScript also takes an `Identifier`, a `Uint8Array` and a `bigint`.

## What comes back

The SDK waits until the call is in a block and checks the proof of what it did.

- **It succeeded.** The result has what the method returned and the call's receipt. A value of
  more than 1,024 bytes is only a hash in the receipt, and a contract that discards its receipts
  leaves none, so `returned` can be absent. Everything the call wrote can be read as documents.
- **It failed in the contract.** The call rejects with `ContractCallFailedError` (41605), which
  says why: the contract's own code and message, a request the network refused, or an exhausted
  limit. The identity paid for what was used. The message is text of the contract's author, so an
  application should not present it as its own.
- **It was refused.** For an unknown method, a version that is not callable, a contract that is
  frozen, or a balance that is too low, no code runs. Most of these are found before the
  transaction is in a block, and cost nothing. A node remembers what it refused and may not look at
  the very same transaction again. To repeat a call that came too early, before the version was
  active for example, change something in it, such as `maxFee`.

A call that waits in the mempool can see another state than the one it was made for. Give the
method what has to hold, such as the price you accept, and have it check that.

### Receipts

A receipt has the invocation, the version, the method, the outcome, the units, the fee and the
block. Its id follows from the contract, the identity and the nonce of the transaction, so
it is known before the call is sent. A contract can keep receipts for good, for a time, or not
at all; ask for one with the query `receipts`.

## Asking about a contract

One query, `getContractExecution`, answers questions about contracts with code. All of its
answers are proved.

| Question | Answer |
|---|---|
| `state` | the active and the pending version, whether the contract is frozen, the notice it promised |
| `versions` | the versions with their manifests |
| `modules` | the code, by hash, whichever contracts use it |
| `credits`, `buckets` | what the buckets hold, and which there are |
| `receipts` | receipts by id |
| `jobs`, `job` | scheduled calls |
| `polls`, `openPolls`, `pollVotes`, `pollVote` | the polls of the evonodes |

Tokens in a bucket are read with the token balance queries. The main bucket's are held under the
contract's id, and those of another one under an id the SDKs [compute](#managing-a-contract).

A question about something that does not exist has an answer too, such as no state for a contract
without code. An application should not take a network error for one.

Before it calls a contract it does not know, an application should look at the state, which says
whether a version is pending and how long the notice is, and at the manifest of the active version,
whose policy says who may replace the code.

## Managing a contract

Every other action goes through one function: `storeCode`, `deploy`, `cancelPendingVersion`,
`setVersionStatus`, `cancelJob`, `deposit` and `proposeNetworkAction`. A vote in a poll of the
evonodes is signed with a voting key. See [What the Network Decides](network-control.md).

| | Another action | A vote | The id a bucket holds tokens under |
|---|---|---|---|
| JavaScript | `smartContracts.act` | `smartContracts.vote` | `smartContracts.tokenHolderId` |
| Rust | `act_on_smart_contract` | `contract_vote`, then `PutVote` | `token_holder_id` |
| Kotlin | `wallet.actOnSmartContract` | `SmartContracts.vote` | `SmartContracts.tokenHolderId` |
| Swift | `wallet.actOnSmartContract` | `castSmartContractVote` | `smartContractTokenHolderId` |
| Command line | `act` | `ready`, for a waiting version | |
