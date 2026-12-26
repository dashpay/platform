# Smart Contracts

From protocol version 17 a data contract can have code. The code is WebAssembly that every
validator runs in DashVM. It reads and writes the contract's own documents, holds credits and
tokens, calls other contracts, schedules calls of itself, and can decide which documents users
may write.

A contract with code is still a data contract. Its state is ordinary documents in Drive, with
the same schemas, indexes, rules and proofs, so anybody reads it with a document query, without
calling the code. There is no second store and no second ledger. A contract without code is not
changed in any way: it has no new keys and costs what it did.

## The parts

| Part | Where |
|---|---|
| What an author writes | [`dash-sdk-contract`](writing-a-contract.md) and its macros |
| Building, checking and deploying | [`cargo dash-contract`](deploying.md) over `dash-contract-build` |
| Testing | `dash-contract-test` |
| Calling from an application | [the client SDKs](calling.md) |
| What contract and host say to each other | `dashvm-abi` |
| Admission of a module, and metering | `dashvm-validation` |
| Running a module | `dashvm` |
| What a contract may ask of Platform | `drive-contracts` (`packages/rs-drive-contracts`) |
| The transition, the state and the results | `dpp::smart_contract` |
| [Storage](storage.md), queries and proofs | `drive` |
| [Order in a block](execution.md), fees and the votes | `drive-abci` |

Dependencies point one way: `drive-abci → drive-contracts → dashvm → dashvm-validation →
dashvm-abi`. `dpp` and `drive` know the ABI's types and nothing of the engine. A client SDK never
links Wasmtime.

## From source to a running version

1. The author compiles the modules and gets a **package**: the modules, a **manifest** and a
   data contract. The manifest names the modules by hash, the methods, the predicates, the
   capabilities the code uses, and the **policy** the version runs under.
2. The owner creates the data contract, uploads modules that do not fit one transition
   (`storeCode`), and sends the manifest (`deploy`). Every validator checks each module and
   the manifest before it stores them.
3. The version is **pending**. Each evonode whose node can run it votes that it is ready. At four
   fifths of the evonodes the version gets a time to activate, as far away as the vote took, but
   at least two minutes and at most an hour.
4. At the first block from that time on the version is **active**: it is what a call runs
   unless the call names another one.

[Deploying a Contract](deploying.md) has the details, and
[What the Network Decides](network-control.md) the votes.

## One call

A user signs a `SmartContractTransition` with the action `call`: the method, the arguments, what
is deposited, what the contract may take, and two limits, `maxFee` in credits and `maxUnits` in
computation. Then, in one block:

1. The transition is checked without running code. The signer has to hold `maxFee` and the
   deposits.
2. The code runs. Each request to the host is checked by the rules every transition goes by, and
   charged for.
3. If the method returns, everything it did is kept. If anything fails, in this contract
   or in one it called, nothing is kept.
4. The signer pays for what was used, in both cases. A **receipt** says how it ended.

[How Code Runs](execution.md) explains each step, and [Calling a Contract](calling.md) how an
application does it.

## Not part of protocol version 17

- **Randomness.** The ABI has the requests and the SDK their types, but Platform has no source of
  randomness contracts can use yet, so a manifest that asks for the capability is refused.
- **Ranked index queries** from inside a contract. Clients can run them.
- **Awards of contested documents**, claims of token distributions, and bundles for shielded
  pools, made by a contract.
- **A dry run on a node.** What a call costs is measured by a [test](writing-a-contract.md#testing).
