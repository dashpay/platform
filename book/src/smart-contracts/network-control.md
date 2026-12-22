# What the Network Decides

The evonodes vote on two things about contracts with code: whether their nodes can run a new
version, and whether the network should act against a contract. One evonode that is not banned
has one vote. It is an ordinary `MasternodeVote`, signed with the
voting key; it is free, and it can be changed five times.

A poll has an id, which follows from what it is about. The query `openPolls` lists those that
wait for votes, and `polls` those of a contract.

## Readiness

A version may only become active when the network can run it in time. So each `deploy` opens a
poll, and a vote in favour says: my node has checked this version and compiled it.

It passes at 5 *Y* ≥ 4 *N*, with *N* evonodes that are not banned and *Y* of them in favour. It has
no deadline. It closes without a decision when the owner cancels the version or deploys another one.

On its machine an evonode runs

```sh
cargo dash-contract ready --pro-tx-hash <hash> --key-file voting-key.wif
```

which finds the waiting versions, fetches their modules, checks and compiles them with the code
a validator uses, and votes. Whoever runs an evonode decides whether to do it by hand or from a
timer.

This is not a vote about what a contract is good for.

## Actions against a contract

Any identity can propose an action for 0.01 Dash (`proposeNetworkAction`). It passes at
3 *Y* > 2 *N* within a week, or not at all. The poll keeps the outcome.

### Freeze and unfreeze

A contract the network froze does not run. Calls of it are refused, calls from other contracts
fail, scheduled calls of it and by it wait, and writes its predicates judge are refused, since nobody can
judge them. Its documents stay readable, and users can still delete their own where no predicate
says otherwise. Only `unfreeze` ends it.

The contract's own `ctx.freeze()` is something else: the author decides what it means, with
methods marked `while_frozen`.

### Wipe

Wiping ends a contract:

- Its code never runs again, and no document or token of it can be written, moved or created.
- The credits in its buckets go to the processing fees of the block.
- Its receipts, scheduled calls and documents, and the balances of the tokens it issued, are
  deleted over the next blocks, 500 elements in each.
- Its data contract, versions and modules stay.

It cannot be undone.

Tokens of other issuers that the contract held stay where they are, and nobody can spend them.
`recoverTokens` moves them to an identity, by a poll of its own for each token and amount.

What moderators or the owner can claim from the fee pots of the contract stays theirs. Documents in
private stores, the holdings of shielded pools, and
contested documents awarded later are not deleted.

## The emergency switch

`smartContracts` is one of the [emergency switches](../architecture/emergency-switches.md). While
it is on, no contract runs: calls and scheduled calls wait, and writes that a predicate judges
are refused. Deployment, deposits and the votes on this page go on, so that a fix can be made
ready in the meantime.

It is for a flaw in DashVM. For a flaw in a contract there are the actions above.
