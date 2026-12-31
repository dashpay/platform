# What Moving Credits Costs

> From protocol version 16. For how a fee is computed, see the
> [Fee System Overview](overview.md).

This chapter answers two questions the other fee chapters leave open: what
each way of moving credits costs in total, and what the fee pays for.

Amounts are in credits: 1 Dash is 100,000,000,000 credits.

## What sets a fee

Three things set the fee of a transition, and each is charged at its own rate:

| Part of the fee | Rate | What it pays for |
|---|---|---|
| State | 27,000 credits per byte | Bytes added to GroveDB. Every node keeps them and reads them. |
| Transaction bytes | 6,750 credits per byte | The bytes of the transition in a block. |
| Witness bytes | 844 credits per byte | Signatures, keys and proofs of a transition sent in the split form. |
| Processing | by the work done | Signature checks, hashing, reads and proof verification. |

The second and third rows are the [archive fee](overview.md#archive-fee). In
the legacy form a transition has no separate witness: its signature is part of
the transaction and pays the transaction rate.

So three questions predict a fee:

- **Does it add state?** A new platform address is 249 bytes of state,
  6,723,000 credits. A withdrawal leaves a record of 4,022 bytes. A transfer
  between two identities adds none.
- **How large is it?** A transfer signed with an `ECDSA_SECP256K1` key is 140
  bytes. Signed with an `ML_DSA_65` key it is 3,386 bytes, and the difference
  is charged byte for byte.
- **How much work is it?** A signature check costs between 3,500 and 505,000
  credits depending on the key type. A shielded proof costs tens of millions.

## Measured totals

Each row is one transition run through Drive at protocol version 16, in the
legacy form unless the row says otherwise. The split is the `FeeResult` of
the execution: `storage_fee`, `archive_fee` and `processing_fee`.

| Transition | Bytes | State | Archive | Processing | Total |
|---|---|---|---|---|---|
| Identity to identity, `ECDSA_SECP256K1` key | 140 | 0 | 945,000 | 565,300 | **1,510,300** |
| Identity to identity, `ML_DSA_65` key | 3,386 | 0 | 22,855,500 | 650,300 | **23,505,800** |
| Identity top-up from a platform address, P2PKH input | 139 | 0 | 938,250 | 499,920 | **1,438,170** |
| Address to an address that holds credits, P2PKH input | 149 | 0 | 1,005,750 | 453,840 | **1,459,590** |
| Address to a new address, P2PKH input | 149 | 6,723,000 | 1,005,750 | 469,680 | **8,198,430** |
| Identity to a new address, `ECDSA_SECP256K1` key | 146 | 6,723,000 | 985,500 | 732,800 | **8,441,300** |
| Identity top-up from an asset lock | 461 | 5,805,000 | 3,111,750 | 583,880 | **9,500,630** |
| Address funded from an asset lock | 469 | 12,528,000 | 3,165,750 | 779,860 | **16,473,610** |
| Address to an address that holds credits, `P2pqkh` input with a stored key | 3,400 | 0 | 22,950,000 | 528,920 | **23,478,920** |
| Address to a new address, `P2pqkh` input carrying its key | 5,450 | 6,723,000 | 36,787,500 | 822,820 | **44,333,320** |
| Shielded transfer, 2 actions | 8,189 | 28,674,000 | 55,275,750 | 85,466,000 | **169,415,750** |
| Shield from platform addresses, 2 actions, P2PKH input | 8,287 | 28,674,000 | 55,937,250 | 89,771,560 | **174,382,810** |
| Unshield to a new address, 2 actions | 8,222 | 35,397,000 | 55,498,500 | 85,483,400 | **176,378,900** |
| Identity withdrawal that names its output script | 137 | 108,594,000 | 924,750 | 102,819,280 | **212,338,030** |

The post-quantum address rows use an ML-DSA-65 key. The `ML_DSA_65` identity
row is the `ECDSA_SECP256K1` row with 3,246 more bytes and the difference
between the two verification fees. The shielded transitions are broken down
further in [Shielded Transaction Fees](shielded-fees.md), and the cost of
storing an address key in
[Why store the key](../addresses/platform-addresses.md#why-store-the-key).

These totals are for the smallest form of each transition: one input, one
output, no `user_fee_increase`. More inputs, outputs or keys add bytes, state
and signature checks at the rates above.

### How to measure one

A test that executes a transition gets a
`StateTransitionExecutionResult::SuccessfulExecution` whose `fee_result` holds
the three parts. The rows above come from the tests of each transition's
module under
`packages/rs-drive-abci/src/execution/validation/state_transition/state_transitions/`,
for example `identity_credit_transfer::tests::test_identity_credit_transfer_successful`
and `address_funds_transfer::tests::tests::fee_regression`.

## The legacy form and the split form

Protocol version 16 admits a second wire form. In the split form a
transition travels as a transaction and a separate witness, and the witness
pays 844 credits per byte instead of 6,750.

| Transition | Form | Transaction bytes | Witness bytes | State | Archive | Processing | Total |
|---|---|---|---|---|---|---|---|
| Identity to identity, `ECDSA_SECP256K1` key | Legacy | 140 | | 0 | 945,000 | 565,300 | **1,510,300** |
| | Split | 111 | 66 | 0 | 804,954 | 565,300 | **1,370,254** |
| Address to a new address, `P2pqkh` input carrying its key | Legacy | 5,450 | | 6,723,000 | 36,787,500 | 822,820 | **44,333,320** |
| | Split | 131 | 5,412 | 6,723,000 | 5,451,978 | 1,265,260 | **13,440,238** |
| Shield from an identity, 2 actions | Legacy | 8,288 | | 28,674,000 | 55,944,000 | 89,990,460 | **174,608,460** |
| | Split | 835 | 7,528 | 28,674,000 | 11,989,882 | 89,424,260 | **130,088,142** |

The archive column is `6,750 × transaction bytes + 844 × witness bytes`. The
state is the same in both forms. The processing is not always: the two forms
of a pair were measured in different tests (the split rows are from
`split_authorization_tests`), whose transitions are not built alike, and a
split transition is hashed by the length of its whole transaction
([Processing Fees](overview.md#processing-fees)). The form changes the archive
part, which is where nearly all of the difference is.

The split form matters most where the witness is large. An ML-DSA-65
signature is 3,309 bytes and its public key 1,952, against 65 bytes for an
`ECDSA_SECP256K1` signature, so a post-quantum address payment is almost all
witness: 131 bytes of transaction and 5,412 of witness.

## Who keeps each kind of byte

The three byte rates differ because the bytes are kept by different nodes
for different lengths of time.

| Kind of byte | Who needs it | How long |
|---|---|---|
| State | Every node, to execute the next block and to prove a query | Until it is deleted |
| Transaction bytes | A node that replays the chain from its start | For good |
| Witness bytes | Every node, to check the transition once | `witness_retention`, 100,000 blocks |

A node does not need old blocks to run, and it does not need a witness once
the block that carries it is old. The design the rates are set for is one in
which a small set of **archive nodes** keeps every block and is paid the
archive fee for it, and only some of those keep witnesses older than the
retention window.

That role is not built yet. At protocol version 16:

- every node keeps every block (Drive asks Tenderdash to prune none);
- every node keeps every witness unless its operator turns witness pruning
  on, which dashmate leaves off by default;
- the archive fee is paid to the block proposers of each epoch with their
  other rewards.

## Paying nodes over time

A storage fee is not paid to a node when the transition executes. It goes
into a pool and is paid out over 50 eras of 40 epochs each, 50 years at the
default epoch length, following `FEE_DISTRIBUTION_TABLE`: 5% of the fee in
the first era, 4.8% in the second, and 0.125% in the last. The archive fee
is spread over the same schedule
([Epoch-Based Fee Distribution](overview.md#epoch-based-fee-distribution)).

The schedule falls for two reasons. Storage becomes cheaper over time, so
the same amount pays for more of it later. And the schedule is in credits:
against a currency that loses value each year, a storage price that stays
flat in that currency is a falling cost.

## What a fee pays for: a worked example

How many years of storage a rate pays for depends on four things that are
not in the protocol: the price of Dash, the price of storage, how many nodes
keep the byte, and how fast that cost falls. With `rate` in credits per
byte:

```text
fee per GB      = rate × 1,000,000,000 × Dash price / 100,000,000,000
cost per GB     = nodes × copies × storage price per GB per year
years, flat     = fee per GB / cost per GB
years           = ln(1 − years_flat × f) / ln(1 − f)      f = yearly fall of the cost
```

`f` is the yearly fall of the cost in the fee's own terms. When
`years_flat × f` reaches 1, the fee pays for the storage for good.

The numbers below are for 31 December 2026: Dash at 34.22 US dollars, storage
at 0.96 dollars per GB per year (Amazon EBS gp3), 359 evonodes, and a cost
that falls 2% a year, which is a flat dollar price while the dollar loses 2%.

| Kind of byte | Fee per GB | Kept by | Cost per GB per year | Paid for |
|---|---|---|---|---|
| State | $9,239 | 359 evonodes | $345 | 38 years |
| Transaction bytes, target | $2,310 | 35 archive nodes, 2 copies each | $67 | 57 years |
| Transaction bytes, today | $2,310 | 359 evonodes, 2 copies each | $689 | 3.4 years |
| Witness bytes, target | $289 | 359 nodes for the window, then 12 | $12 after the window | 20 years |
| Witness bytes, today | $289 | 359 evonodes | $345 | 10 months |

The witness target has two phases. Every node keeps a witness for
`witness_retention`, 100,000 blocks, which is about 102 days at the 89
seconds a block took on mainnet in December 2026. That costs 96 dollars per
GB on 359 nodes and leaves 193 of the 289. On 12 nodes at 12 dollars a year
that is 16.7 years at a flat cost and 20 with the fall.

Two copies are the block store and Tenderdash's transaction index. The node
counts of the target rows are an illustration, about one evonode in ten as
an archive node and a third of those keeping witnesses. The table shows why
the archive fee and archive nodes belong together: the rates pay for decades
of storage on the nodes that have to keep the bytes, and for much less while
every node keeps everything.

### Compared with Dash Core

Dash Core's minimum fee is 1 duff per byte, 1,000 credits, and every
masternode keeps every block. By the same arithmetic, on 2,228 masternodes,
that fee pays for 58 days of storage. Core's fee keeps spam out; its block
reward pays for the network. Platform's rates are set so that a transition
pays for what it leaves behind.
