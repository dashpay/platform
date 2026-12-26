# Deploying a Contract

`cargo dash-contract` builds a contract, checks it by the rules of the network, and deploys it.
What it prints to standard output is JSON, except for `new`, which prints nothing there, and `test`,
which prints what the tests do.

| Command | What it does |
|---|---|
| `new` | starts a contract in a new directory |
| `build` | builds the package and checks it as a validator does |
| `check` | the same without writing it. `--against` compares it with an earlier package |
| `schema` | prints the data contract the code and the workspace declare |
| `test` | builds, then runs the tests of the workspace |
| `inspect` | prints what a package holds |
| `estimate` | prints what deploying it costs at least |
| `deploy` | creates the contract, or gives one that exists a new version |
| `call` | calls a method |
| `act` | everything else an identity can do with a contract |
| `status` | prints the versions of a contract, what stops it and what it holds |
| `ready` | for an evonode: checks waiting versions on this machine and votes that it is ready |

The private key comes from a file (`--key-file`) or from the variable `DASH_PRIVATE_KEY`, never
from an argument. The commands that talk to the network use testnet unless `--network` or the
variable `DASH_NETWORK` says otherwise, and those that sign take the identity from `--identity` or
`DASH_IDENTITY`.

## The workspace

What is not code is in the workspace's `Cargo.toml`:

```toml
[workspace.metadata.dash-contract]
name = "score-board"
contract = "contract.json"
capabilities = ["readDocuments", "writeDocuments", "credits"]

[workspace.metadata.dash-contract.policy]
update = "ownerWithContractApproval"
notice-ms = 86400000
receipts = { keepFor = 2592000000 }
deposits = { credits = true, bucket = "donations" }

[workspace.metadata.dash-contract.modules.scores]
package = "scores"
dependencies = ["points"]

[workspace.metadata.dash-contract.modules.points]
package = "points"
```

`contract` names a file with the parts of the data contract no code declares: tokens, groups and
configuration. `$contractId` in it stands for the id the contract gets.

**Capabilities** are what the code may ask of Platform: `readDocuments`, `writeDocuments`,
`credits`, `tokens`, `issueTokens`, `callContracts`, `jobs`, `readPermissions`, `freeze` and
`publishMessages`. A request the manifest does not list is refused, so a reader of the manifest
knows what the code cannot do.

The **policy** holds while the version is the active one:

| | |
|---|---|
| `update` | who replaces it: `owner` (the default), `ownerWithContractApproval`, where the code has to approve the hash of the next manifest first, or `never` |
| `notice-ms` | how long before a change the contract promises to announce it, at most 366 days. A contract keeps the longest notice it ever promised |
| `receipts` | `keep` (the default), `keepFor` this many milliseconds, at most ten years, or `discard`. Keeping them for a time costs less |
| `deposits` | what the contract takes in outside of a call |

A contract that promises notice, an approval of its code or never to change also keeps its document
types as they are, because the code depends on them. Its owner can only add new ones, and none that
consumes documents of those there are. What else the data contract lets its owner do stays possible:
if it has moderators, the owner can still name others. With `owner` and no notice, an update of the
data contract takes effect at once, and one more required property is enough to stop the code.

A data contract that is `readonly` cannot have code.

## The package

`build` compiles each module, takes out what the network does not need, and runs the checks of
[admission](execution.md#admission). The same source, dependencies and toolchain give the same
bytes on every machine, so that anybody can check a deployed contract against its source:
paths are remapped, and the toolchain is the one `rust-toolchain.toml` names, which belongs in the
repository beside `Cargo.lock`.

Beside the package it writes typed clients in Rust and TypeScript, with a method for each method
of the contract. They say what a contract of this package expects. They do not make a contract
trustworthy: compare the hashes of the modules that `status` prints with those of a package you
built, which `inspect` prints.

## Deploying a version

```sh
cargo dash-contract estimate
cargo dash-contract deploy --identity <id> --key-file key.wif
cargo dash-contract status <contract id>
```

`deploy` creates the data contract unless `--contract` names one, stores the modules the network
does not have yet, and sends the manifest. One transition holds up to 112,000 bytes, so a larger
module set takes several. One module has to fit into a transition with its signature, which
leaves it 102,784 bytes; the build refuses a larger one. A deployment that was interrupted continues
where it stopped.

The key file has the private key of a `CRITICAL` authentication key of the identity: as WIF or hex for
an ECDSA key, as hex for any other type.

A new data contract costs its registration, which is 0.1 Dash and more for each document type,
index and token. A version costs the storage of its modules and manifest, the price of
[checking the modules](execution.md#what-it-costs), and 0.01 Dash for the poll. The network stores
each module once: a version that changes one module sends one, and a contract that uses the same
module as another one, byte for byte, sends none and pays for no storage of it.

### Becoming active

The version is pending until four fifths of the evonodes that are not banned have voted
that their nodes can run it. Let *t* be the time that took. The version activates *t* later, but
no sooner than two minutes and no later than an hour, and never before the notice the contract
promised has passed. The first block from then on activates it. Until then calls of it are refused;
`cargo dash-contract status` shows whether it is active.

One version can be pending. Deploying another one replaces it and its poll. The owner takes the
pending version back with `cancelPendingVersion`, also after the poll has closed, as long as it is
not active.

### Old versions

A call may name any version, so an application that was written for version 1 can go on calling
it when version 2 is active. The owner says how long:

- `deprecated` is a warning. The version still runs.
- `unsupported` ends calls of it, once the notice the contract promised has passed.

The owner can do that to every version that was replaced. For the active one, the policy decides.
What an old version does is not bound by the policy of the new one, so end the support of old
versions when nobody needs them any more.

Every version works with the same documents. Calls between contracts and scheduled calls always
run the active version.

The code of a version is never deleted.

## Closing a contract

A contract cannot be deleted. To close one, pay out what it holds, deploy a last version that
only offers what is still needed, with `update = "never"`, and end the support of the versions
before it, which anybody could still call otherwise. If its code can freeze it
(`ctx.freeze()`), only methods marked `while_frozen` stay callable.
