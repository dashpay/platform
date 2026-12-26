# What the Network Decides

The evonodes vote on one thing about contracts with code: whether their nodes can run a new
version. One evonode that is not banned has one vote. It is an ordinary `MasternodeVote`, signed
with the voting key; it is free, and it can be changed five times.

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

## The emergency switch

`smartContracts` is one of the [emergency switches](../architecture/emergency-switches.md). While
it is on, no contract runs: calls and scheduled calls wait, and writes that a predicate judges
are refused. Deployment, deposits and the votes on this page go on, so that a fix can be made
ready in the meantime.

It is for a flaw in DashVM. A flaw in one contract is up to its author: its code can stop itself
with `ctx.freeze()`, which leaves only the methods marked `while_frozen`, and its owner can deploy
a corrected version.
