# Moving a node between Tenderdash and the consensus engine

`import` takes over what a stopped Tenderdash stored, and `export` gives back what the engine stored since. Tenderdash's
own files stay as they are during an import. Both can be run again after they were interrupted.

A validator must never sign two things at one position, whichever program asks. So `import` also reads from
Tenderdash's log what was signed at the current height. It can tell when

- the validator is not in the quorum of the next height, because Tenderdash signs nothing then, or
- the log has no gap since the last block, or since the last height that Tenderdash worked on before it fetched blocks.

When it cannot tell, or when there is no data to take over, the validator stays silent until it saw two blocks that are
younger than its start. The rest of the network goes on meanwhile. While the engine runs it holds the locks of
Tenderdash's databases, and it notices when Tenderdash ran in between.

## When a validator stopped because of another process

A validator that sees a vote with its key that it did not make signs nothing any more, and cannot go back to Tenderdash
either. Find the other process and stop it for good. Then stop the engine, run `platform-consensus resume --home HOME`
without a block and a round, and start it again. It signs after two new blocks.

## When the whole network stands still

If more than a third of the validators cannot tell at the same time what they signed, no block comes that could show
them that the danger is over. This takes lost data on many nodes at once: every node that was ever part of a running
network has a record, and keeps it when it stops. Somebody has to vouch for the validators then:

1. Make sure that nothing else signs for any of them, and that no node of the network has a block after the last one.
   One node that has it is enough for the others: they fetch it, and all is well.
2. Ask every running node for its round, with `dump_consensus_state`. Take one more than the highest.
3. Stop all validators, also those that do sign, and run
   `platform-consensus resume --home HOME --last-block HASH --round ROUND` with the same hash and round on all of them.
   Those that sign keep what they know. If they stayed in an earlier round, neither group might have enough votes to end
   its own. It refuses when the last block is another one or younger than ten minutes.
4. Start them again.

The danger is in step 1: if a block was decided at that height and only a node that nobody asked has it, the network
decides on another one, and the chain splits.
