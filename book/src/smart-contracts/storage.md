# Storage

The paths and keys are in `packages/rs-drive/src/drive/smart_contracts/paths.rs`, and
[the GroveDB structure](../drive/grovedb-structure.md) has them all.

## Below the contract

What describes one contract is in its other tree, which every contract has had since protocol
version 14. A contract without code has none of it, so one read tells the two apart, and
existing contracts keep their hashes and their costs.

```text
DataContractDocuments
|- <contract id>
   |- Other [key: 2]
      |- State [key: 160]: serialized ContractExecutionState
      |- Executable [key: 168]
         |- Jobs [key: "j"]
         |  |- <job id>: serialized ContractJob
         |- Receipts [key: "r"]
         |  |- <receipt id>: serialized ContractReceipt
         |- Versions [key: "v"]
            |- <version, u32 big endian>: serialized ContractVersion
```

`ContractExecutionState` has what a call has to know before it runs: the active version, the
pending one, whether the contract is frozen, the longest notice it promised, and the
manifest its code approved.

Versions are never deleted, nor are the modules they name, so everybody can check what ran.

## Across contracts

What holds value, is looked up by time or by votes, or belongs to no contract alone is below the
root tree `SmartContracts`:

```text
SmartContracts
|- Due activations [key: "a"]
|  |- <time, u64 big endian><contract id>: empty
|- Credits [key: "c"]
|  |- <contract id>
|     |- <bucket>: credits
|- Poll deadlines [key: "e"]
|  |- <time, u64 big endian><poll id>: empty
|- Action polls by votes [key: "g"]
|  |- <votes in favour, u32 big endian><poll id>: empty
|- Due jobs [key: "j"]
|  |- <time, u64 big endian><contract id><job id>: empty
|- Modules [key: "m"]
|  |- <sha256 of the module>: the module
|- Polls [key: "p"]
|  |- <poll id>
|     |- Poll [key: 0]: serialized ContractPoll
|     |- Votes [key: 1]
|        |- <pro tx hash>: serialized StoredContractVote
|- Readiness polls by votes [key: "r"]
|  |- <votes in favour, u32 big endian><poll id>: empty
|- Receipt deadlines [key: "x"]
   |- <time, u64 big endian><contract id><receipt id>: empty
```

Its sum is every credit contracts hold. The check that no block makes or loses credits,
`TotalCreditsBalance`, adds it to the others.

A block reads each of the queues from its start up to its own time or down to the number of
votes that decides, so what it reads is bounded by what is due and not by how many contracts there
are.

Each module is stored once, under its hash, for every contract that names it in a manifest. Whoever
sends it first pays for its storage, and a contract that shares it later pays nothing for that. A
module is only bytes: what it may do, and to which contract, a version's manifest says, and a version
is checked with all its modules, stored already or not, under the rules of the day it is deployed.
Nothing goes through this tree to find work: nodes compile what the versions of contracts name.

## Tokens

Tokens a contract holds are in the ordinary token balances. The bucket `main` is the contract's own
id; any other bucket is an id derived from the contract and the bucket's name
(`dpp::smart_contract::holder`). So a token's supply, its history and its proofs know nothing
of contracts.

## Who paid for storage

Storage flags name the payer, as everywhere in Drive: the signer of the call that wrote it, or the
contract that scheduled the call. For each document it creates, replaces or transfers, code can have
its contract pay instead (`StoragePayer` in the ABI). The price then leaves the contract's `main`
bucket together with the write, and is no part of what the call costs its signer or its job. The
flags hold an id and no bucket, so a refund to a contract always goes to `main`. If the payer
is neither a contract with code nor a registered identity, there is nobody to refund, and the
credits stay in the storage pools (`can_receive_fee_refund`).

## What is written when

| | |
|---|---|
| `storeCode` | the modules that are not stored yet, and nothing about the contract |
| The first `deploy` | the state and the executable tree |
| `deploy` | the version, the modules that are not stored yet, the poll |
| The poll is decided | the poll and its votes go, a due activation comes |
| The version is due | the state names it as active |
| A call | what the code did, and the receipt |

## Proofs

`packages/rs-drive/src/verify/smart_contracts` verifies the answers of `getContractExecution` and
what every action left. A call of a contract that keeps no receipts leaves nothing of its own
there, so the SDKs ask for a second proof with it: that a block holds the transaction, with the
result code of a success. Without either proof the answer is an error, not a success.
