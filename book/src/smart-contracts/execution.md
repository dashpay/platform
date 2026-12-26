# How Code Runs

Every validator has to get the same result from a call, to the credit. This page says what
makes that so, what a call costs, and where in a block it runs.

## Admission

`dashvm-validation` checks a module before the network stores it. Admission is a list of what is
allowed, and everything else is refused:

- Integers, scalar floats, one memory, one table, sign extension, bulk memory, and the
  instructions a current Rust compiler writes for them. No SIMD, threads, exceptions, 64-bit
  memories or tail calls.
- Imports of the four functions of the module `dash` and nothing else. No WASI, and no start
  function.
- The bounds of `system_limits.smart_contracts.module`, on functions, operators, nesting, branches,
  memory and tables, and an estimate of the time it takes to compile the whole version. A small
  function with many locals and many branches takes a compiler longer than a large plain one, so the
  estimate counts how many values are alive at how many places. A version may take about a minute on
  one core, and a function has up to 16,384 operators and 4,096 places where control flow branches or
  joins. Loading all modules of a version may cost 1,000,000 units and eight for each byte, so that
  short code does not become very long machine code, which every evonode has to keep.

The manifest is checked with the modules it names: each method is an export of its module, each
module names the ones it calls and the calls form no circle, and the capabilities exist at this
version.

The build tools and the tests use the same crate, so they refuse what a validator refuses.

### Compiling

A node compiles the modules of a version in the background once the block that deployed it is
committed, and the evonodes' [readiness votes](network-control.md#readiness) say that it has: a
version cannot become active before. Versions that can be called come first, then those that activate
soonest. The compiler runs in a process of its own, with a limit on its memory and its time, so a
module that breaks it does not stop the node. What failed to compile is tried again ten minutes
later.

The node keeps the machine code in `compiled_contracts` beside its database. When it starts, it
compiles what it has no usable machine code for, for example because it was updated with a new engine,
and deletes what no version needs. The code in the state is all it takes to make any of it again, so
the directory can be deleted while the node is stopped.

A call that comes before the machine code is there compiles it in the block. That changes how long the call
takes, and nothing else.

An update with a new engine therefore keeps a node busy for a while after it starts. Evonodes should be
updated one after another, so that most of a quorum has its machine code at any time.

### Metering

Admission writes counters into the module itself. At the start of each basic block the module
takes the block's price from a counter of computation units, and at each function call it takes
the frame's size from a counter of logical stack. A module that runs out stops at the same
instruction on every processor, with every engine, and whether or not its machine code was in a
cache. What the engine measures itself is never part of a result.

The frame's size is an upper bound: 8 bytes for each local and for each operand the function may hold
at once, and one for each instruction, each place where control flow splits or meets, and each local
that may have changed at such a place. The machine code keeps no more than 16 bytes for any of these
in its own frame, and the native stack has room for twice that. So the counter always ends first,
wherever a processor's own frames would.

Two things take time that no instruction of the module says. Where control flow meets, the machine
code moves the locals that may have changed; the code that follows pays one unit for eight of them.
And a jump over much code leads to where no cache of the processor reaches; it costs one unit for 64
that the code between costs to load, and six at most.

The engine is an exact version of Wasmtime with Cranelift. NaNs are canonicalized, so floats are the
same bits everywhere. Cranelift's optimizer is off, so that the machine code does what the module
says, which is what the units were measured for. The Rust compiler has optimized the module before.
Vectors in `packages/rs-dashvm` pin results and units and run on x86_64 and aarch64.

## Asking Platform for something

A module calls `dash.call` with a `HostRequest` and gets a `HostResponse`, both encoded by
`dashvm-abi`. `drive-contracts` answers them. A write goes the way a user's does: it becomes a
batched transition owned by the contract, and passes the same structure checks, the same rules
of its document type or token, and the same Drive operations. Nothing about documents or tokens
is decided a second time for contracts.

What the code may ask for is bounded by the manifest's capabilities, by the rights the caller
gave, and by who owns a document.

## Messages to other chains

A call can publish up to 16 messages of 1,024 bytes with `PublishMessage`. If it succeeds, `data` of
its `ExecTxResult` holds the byte 1 and their Merkle root, and is empty otherwise. The header of the
block commits to the results in `results_hash`, and the quorum signs the header. All of that is
SHA-256 and one BLS signature, so a contract on another chain can check a message without the state
of Platform, whose trees use BLAKE3.

- A leaf is `SHA-256(0x00 || contract id || message)`, so it names the contract that published. A
  node is `SHA-256(0x01 || left || right)`, and the tree has the shape of RFC 6962, as in the headers
  of Tenderdash. `dpp::smart_contract::message` computes it.
- The messages of the contracts a call calls count too, in the order they were published.
- The block holds the root alone. Whoever passes a message on has to know it, so a contract stores
  what it is made from.
- A scheduled call has no `ExecTxResult`, so the host refuses its messages with `unavailable`.

## BLS12-381

`Bls12381` adds points of G1, hashes to G2 and checks a product of pairings. With these three, code
can check the signatures of quorums and of the validators of other chains, which would take it
hundreds of millions of units by itself. Points are compressed. One that is not in its subgroup, or
is the point at infinity, ends the call with `invalidPoint`. A sum can be the point at infinity, and
cannot be used any further then. The product of no pairs is one, so code has to count what it wants
checked. The price depends on the number of points and pairs, and is charged
before anything is computed.

## Three ways to stop

| | Example | What happens |
|---|---|---|
| The guest failed | a panic, no units left, an error of the contract | the call fails and is paid for |
| Platform refused a request | a rule of the document type, a balance that is too low, a capability that is not listed | the same. The guest does not continue, so it cannot act on the refusal |
| The node failed | storage that cannot be read, code that does not compile | an internal error. It is never a result of the call, and the node does not go on with the block |

The third keeps a broken node from charging a user for its own fault, and from agreeing with
nobody else about the state. A transaction that meets it is left out of the block.

A scheduled call cannot be left out: the next block would run it again. So when Drive does not carry
out what a scheduled call asked for, although every rule allowed it, the call fails with `internal`
and is paid for, and the error is logged. A failure of the node itself, such as storage it cannot
read, still ends the block.

A call runs in an undo scope of the block's transaction. When it fails, the scope is rolled back,
and the nonce, the fee and the receipt are written after that. If a rollback itself fails, the
candidate block is given up.

## What it costs

A call pays for:

- **Computation**, in units. A simple instruction is one unit, a division eight, an access of the
  memory twelve, a call 16 and one through the table 24, which is what they take when no cache holds
  what they need.
  `FEE_SMART_CONTRACT_VERSION1` has all prices. A unit costs one credit. `cargo run --release -p
  dashvm --example measure` shows how long a unit takes in the worst code known.
- **Loading** each module it enters, and those it reaches, once for each call: 30,000 units and what
  the module holds, about four for each byte of a module Rust writes. An instance costs 15,000 more,
  its memory one unit for each byte and its table 30 for each entry.
- **The data contract** it runs, and each other one it calls or reads from, once for each call: the
  read, 10,000 credits, 2,000 for each document type and 64 for each byte of their definitions with
  every `$ref` written out, so about 100,000 for ten document types of ten properties. These are not
  taken from the units. Changing the token's configuration costs that at least twice more, as the
  contract is stored anew. Other transitions pay the same where they pay for reading a contract, for
  one that a document refers to, for example.
- **Requests**: 200 units each, 64 for each number, length, tag and text in them, and what the same
  reads and writes cost in a transaction of a user.
- **Checking** each document it writes against the rules of its type, by the most work that may take:
  160 units for each property the document has, 72 for each value and 16 for each property its schema
  lists, so about 2,500 for a document with ten of them. Reading one in `propertyConstraints` costs 1,000. A
  long list of allowed values, `uniqueItems` and a `format` add what they make of the size of the
  document. A `pattern` costs the most: for each byte of the text 16 units, 16 more for each class
  (`[a-z]`, `.`, `\b`) and 4 for each other part, where `{3,63}` counts 63 times what it repeats, and
  once for each pattern 50,000 more and as much as 32 bytes, and 100,000 for each property of Unicode
  (`\p{L}`) it names. A name of 20 bytes under `^[a-z0-9-]{3,63}$` comes to about 120,000 units.
- **Storage** of what it wrote, refunded when it is deleted. The refund goes to who paid, and the
  call pays for one read of a balance for each of them. Whoever writes a document again pays for the
  storage of all of it, and who paid before is refunded at once. Code can have its contract pay for
  what it writes, out of the contract's `main` bucket. That is beside what `maxFee` bounds, counts as
  a second write, and fails the call if the bucket holds too little.
- **The receipt**, if the contract keeps them. One that is kept for good is paid like a document. One
  that is kept for a time is paid for that time, like a document with a
  [time to live](../contract-keywords/ttl.md), with 1,000,000 credits for its removal, and
  refunds nothing. The same holds for the time a scheduled call waits.

`maxFee` bounds all of it. Before the code runs, the signer has to hold `maxFee` beside the
deposits. While it runs, the units it may still use are never more than the remaining
credits pay. A failed call pays for the processing and stores only its receipt. One request can cost
more than was left; the call then fails and pays `maxFee`, and the block still counts all of the work.
A document that refers to many others, or to many contracts, reads no more of them than the call can
pay for.
Leave some room in `maxFee`, and more in that of a scheduled call: what a call costs grows a little
when the owner adds document types to the contract.

Whether a node has the machine code of a module or a data contract in memory changes nothing about the
price.

Deploying pays for each module the version names, stored already or not, 100,000 credits, 20 for each
byte and 5 for each operator, because it is checked again; for the storage of the modules that are not
stored yet; and 0.01 Dash for the poll.

What loading costs follows the machine code a module becomes. Its length differs between processors,
so admission does not measure it but counts what makes it long: 100 units for each function, 3, 12 or
40 for each instruction, 3 for each argument of a call, and 6 for each value that control flow brings
to a place where it meets. The last are the locals a block or loop sets, times the ways to its end or
its start. Functions that are exported or in the table cost 200 more, and 14 for each parameter. The
rest is 1,000 for each function type, 200 for each import, export, global and segment, four for each
entry of a table, and one for each byte outside the code.

## Limits of a call

`SMART_CONTRACT_LIMITS_V1` has them all. The ones an author meets:

| | |
|---|---|
| Computation | 25,000,000 units |
| Logical stack, frames | 1 MiB, 512 |
| Memory of all modules together | 256 MiB, 128 MiB for one |
| Contracts that call each other | 8 deep |
| Modules started, over all contracts called | 64 |
| Requests, writes | 10,000, 1,000 |
| Read from Drive | 8 MiB |
| Documents of one query, conditions, properties it orders or groups by | 100, 32 each |
| Processing Platform does for it | 0.01 Dash, half of that for a scheduled call |
| Deposits or rights of a call | 16 |
| Messages it publishes, bytes of one | 16, 1,024 |
| Arguments, result | 256 KiB, 64 KiB |
| Result kept in the receipt | 1,024 bytes |

The transactions of a block share 100,000,000 units and scheduled calls have 50,000,000 of
their own, so neither can crowd out the other. What the host does for them is limited too: once the
calls of a block paid 0.01 Dash for processing, or its scheduled calls half of that, no other one
starts. A single call that goes past the limit fails with `tooMuchWork`. What a call has the host do
is only known afterwards, so the last call of a block may go beyond what was left, and the calls of a
block come to twice the limit at most. A call that no longer fits waits for the next block and is
not charged. Work counts from the moment a call starts, also if the proposer leaves the call out in
the end.

## In a block

Before its transactions, `process_contract_events` and `run_contract_jobs` do what is due, in this
order:

1. The polls about versions that were replaced or cancelled close.
2. The votes about versions are counted, and a version that enough evonodes back gets its time.
3. Versions that are due activate.
4. Receipts that expired are deleted, up to 100 a block.
5. Scheduled calls that are due run, up to 64, in the order of their time. Up to 256 are looked at,
   so that those nobody pays for do not take the place of others.

So a transaction always sees the contract its block decided on, and a version never changes
between two transactions of a block. Each step is bounded; what is left over waits.

`CheckTx` never runs code. It checks the transaction, the method, the version and the balance.

## Adding to it

- A new kind of host request is appended to `HostRequest`, in `packages/rs-dashvm-abi/src/host.rs`,
  with a capability if there is none that covers it, and `AVAILABLE_CAPABILITIES` decides from
  which protocol version on a manifest may list it.
- New prices or bounds are new tables of a new protocol version. A version that was
  deployed under older bounds keeps running under the current ones.
- A change of admission, of the counters or of the engine changes what old code does. It needs
  a new generation, and the vectors to show it.
