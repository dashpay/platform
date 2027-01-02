# Fee System Overview

Every state transition on Dash Platform costs credits. Credits are the internal
unit of account (1 Dash = 100,000,000,000 credits). The fee system ensures that
validators are compensated for computation and storage, that spam is economically
infeasible, and that the platform's state does not grow unboundedly without
payment.

This section covers the three fee eras that the platform has gone through:

1. **Identity Credit Fees (protocol versions 1--9)** — Fees paid from an
   identity's credit balance, funded by asset lock transactions on Core.
2. **Platform Address Fees (protocol versions 10--11)** — Fees paid from
   platform address balances using a UTXO-like input/output model.
3. **Shielded Transaction Fees (protocol version 12)** — Fees embedded in
   zero-knowledge proofs and cryptographically bound to the Orchard bundle.

Each era introduced new `ExecutionEvent` variants and fee validation logic, but
the underlying cost accounting (storage fees, processing fees, epoch
distribution) is shared across all three.

## Credits and Denomination

Platform credits are the smallest unit of value:

| Unit | Credits |
|---|---|
| 1 credit | 1 |
| 1 mDash | 100,000,000 |
| 1 Dash | 100,000,000,000 |

All fee constants in the codebase are denominated in credits.

## Cost Components

A transition can pay for state storage, block storage and processing.
[What Moving Credits Costs](moving-credits-cost.md) gives the measured total of each way to
move credits, and what each part of the fee pays for.

### Storage Fees

The state storage fee (`storage_fee`) pays for bytes that persist in GroveDB indefinitely. The rate is set
in `FeeStorageVersion`:

| Parameter | Value | Description |
|---|---|---|
| `storage_disk_usage_credit_per_byte` | 27,000 | Permanent disk storage cost |
| `storage_processing_credit_per_byte` | 400 | I/O cost to write the bytes |
| `storage_load_credit_per_byte` | 20 | I/O cost to read stored bytes |
| `non_storage_load_credit_per_byte` | 10 | I/O cost for ephemeral reads |
| `storage_seek_cost` | 2,000 | Cost of a single disk seek |

Storage fees are **refundable**: when data is deleted, a portion of the original
storage fee is returned to the identity that paid it (see [Refunds](#refunds)
below).

The documents of a type that declares a `ttl` (protocol version 14) are the exception: they
carry no storage flags and refund nothing, their bytes are priced for the time they live, and
their storage fees are paid out to the epochs they live in, through the lifetime storage fee
pools, instead of over the perpetual distribution. See
[Document Time To Live](../data-model/document-ttl.md).

### Archive Fee

From protocol version 16, `FEE_VERSION5` charges for the bytes a transition
occupies in a block. The archive fee is non-refundable. Removing state from
GroveDB does not remove the transaction from block history.

```text
archive_fee = 6,750 × transaction_bytes + 844 × declared_witness_bytes
```

A legacy transaction pays the body rate on every byte, including signatures
and proofs. In split form, the body includes the envelope. The witness price
uses the lengths declared by its slots, including a flat 1,671 bytes for each
P2SH input. Pruning the witness therefore leaves the fee unchanged.

The payer covers the archive fee once, including on a paid refusal. A gas
sponsor pays it on a sponsored batch. A refused batch falls back to the signer.
Masternode votes, including emergency switch votes, are exempt. Neither
`user_fee_increase` nor the epoch fee multiplier changes the archive rate.

Settlement covers state storage first, then the full archive fee, then
processing. A transition that cannot cover the archive fee is dropped. On a
paid refusal, an asset lock pays the archive fee before the penalty. The
penalty is capped at the remaining credits, so the lock incurs no debt.
Only an identity's processing fee can become debt after execution.
See [Platform Address Fees](platform-address-fees.md) and
[Shielded Transaction Fees](shielded-fees.md) for the other payment paths.

### Processing Fees

Processing fees pay for computation that does not leave a permanent trace in
storage: signature verification, hashing, tree traversal, and so on. These
are **non-refundable** — the computation has already been performed.

Processing costs are built up from individual operations:

```
processing_fee =
    seek_count × storage_seek_cost
  + added_bytes × storage_processing_credit_per_byte
  + replaced_bytes × storage_processing_credit_per_byte
  + loaded_bytes × storage_load_credit_per_byte
  + hash_node_calls × (blake3_base + blake3_per_block)
```

Signature verification adds a fixed cost per algorithm:

| Algorithm | Cost (credits) |
|---|---|
| ECDSA secp256k1 | 15,000 |
| BLS12-381 | 300,000 |
| ECDSA hash160 | 15,500 |
| BIP13 script hash | 300,000 |
| EdDSA ed25519 hash160 | 3,500 |
| `ML_DSA_44` | 60,000 |
| `ML_DSA_65` | 100,000 |
| `ML_DSA_65_HASH256` | 105,000 |
| `SLH_DSA_SHA2_128S` | 75,000 |
| `ECDSA_P384` | 400,000 |
| `ML_DSA_65_ECDSA_P384` | 500,000 |
| `ML_DSA_65_ECDSA_P384_HASH256` | 505,000 |

The last seven are the signing key types of protocol version 16. Verification
is the small part of what a post-quantum signature costs there. Its bytes pay
the [archive fee](#archive-fee): an ML-DSA-65 signature is 3,309 bytes, 3,312
with the length that precedes it, which is 22,356,000 credits in the legacy
form and 2,795,328 in the split form.

Hashing costs scale with the number of blocks processed:

| Hash Function | Base | Per Block |
|---|---|---|
| SHA-256 | 100 | 5,000 |
| Blake3 | 100 | 300 |
| SHA-256 + RIPEMD-160 | 6,000 | 5,000 |

A block is 64 bytes, and only whole blocks are counted.

A signature is checked over a hash of the transition, and that hash is charged
beside the verification, at the SHA-256 rate:

- A transition funded by an asset lock pays for the blocks of its signable
  bytes, or of its whole transaction in the split form.
- From protocol version 16 a transition signed with an identity key pays the
  same: 100 credits, and 5,000 for each block of its signable bytes, whatever
  the type of the key. A transition in the split form is charged by the length
  of its whole transaction instead. That is 15,100 credits for a transition of
  250 bytes, at most 5,115,100 for the largest transition (65,535 bytes) and at
  most 8,750,100 for the largest contract create or update (112,000 bytes).
  Earlier protocol versions charge an identity signature its verification
  alone.

Like every charge of the signature check, it is paid only by a transition whose
signature verifies: a refused signature costs the identity nothing. A masternode
vote on a poll pays a fixed amount from the poll's fund, and a vote on an
emergency switch is free; this changes neither.

### Withdrawals pay for the quorum's signature

A withdrawal asks one thing of the validators that no other transition does.
Each withdrawal becomes one asset unlock transaction of its own (pooling
several into one is refused), and the validator quorum makes a threshold
signature on each one before Core accepts it. A block signs at most 4 new
ones (`withdrawal_transactions_per_block_limit`).

That signature is charged as processing:
`fee_version.processing.perform_network_threshold_signing`, 100,000,000
credits (0.001 Dash), once per withdrawal. Only a withdrawal that goes on pays
it. A refused one does not.

| Withdrawal | Pays the charge | How |
|---|---|---|
| `IdentityCreditWithdrawal` | Since withdrawals exist (protocol version 4) | A validation operation, metered with the rest of the processing |
| `AddressCreditWithdrawal` | From protocol version 16 | The same validation operation (`transform_into_action` 2) |
| `ShieldedWithdrawal` | From protocol version 16 | Inside its flat fee (`compute_shielded_withdrawal_fee` 1), see [Shielded Fees](shielded-fees.md#fee-extraction-by-transition-type) |

All three read the one number, so they cannot drift apart. Through protocol
version 15 an address withdrawal and a shielded withdrawal did not pay it,
although they queue the same document and are signed the same way.

### Matching a document's texts against patterns

From protocol version 16 a document write pays for matching its texts against
the patterns of its document type: the `pattern` of each string property the
text reaches, and, on a create, the `regexPattern` of each contested index that
names its property. Matching takes time in proportion to the length of the text
and to the size of the pattern, so both are charged:

```
for each text matched against a pattern:
    (bytes of the text + 1) × (100 + 8 × steps + 8 × classes)
```

A step is a character, a group, a repetition or an anchor of the pattern. A
class is whatever admits more than one character (`[a-z]`, `.`, `\d`), a word
boundary, and each Unicode property a class names. A part under a counted
repetition counts once for each time it may occur: `[a-z]{0,61}` is 61 classes
and 61 steps. The counts are read from the pattern's syntax, so every node
charges the same (`PatternSize` in `rs-dpp`, priced by the `document_validation`
group of the fee schedule).

| Text | Pattern | Charge (credits) |
|---|---|---|
| 63 bytes | `^[a-zA-Z0-9][a-zA-Z0-9-]{0,61}[a-zA-Z0-9]$` | 70,912 |
| 1,000 bytes | `^[a-z]*$` | 132,132 |
| 1,000 bytes | `^[a-z]{0,1000}$` | 16,132,116 |

The count is the most the match can take. Most patterns match far faster, and
are charged for it all the same, because which ones do cannot be read from their
syntax. So bound a length with `maxLength`, not with a repetition: the last two
rows admit the same texts when the property declares `"maxLength": 1000`.

A much longer repetition cannot be registered at all. A contract is refused when
one of its patterns compiles to more than 128 KiB
(`max_schema_pattern_compiled_size`, `InvalidContractStructure`, 10231), as
`^[a-z]{0,2000}$` does. See
[Strings](../contract-keywords/property-schemas.md#strings) for all the limits on
patterns.

The charge is made before anything is matched, so a document the pattern
refuses pays it too. A create, a replace, an indexOnly delete and a moderator's
change of a document's fields are charged. One transition is charged at most
50,000,000 credits (`max_state_transition_pattern_match_fee`), a batch for all
its items together: the document that would take it past the limit is refused
without being matched (`DocumentPatternMatchFeeLimitExceededError`, 10436), and
the batch with it. The refusal pays no charge for that document, and pays the
charge of the batch's items before it, which were matched.

From protocol version 17 the code of a contract can write documents too. Its call
pays for matching them in [computation
units](../smart-contracts/execution.md#what-it-costs) and not with this charge.

The longest name the mainnet DPNS contract admits, 63 characters, is charged
179,944 credits. No document of a type registered on mainnet or testnet can
come to a tenth of the limit.

## Looking Through a Document's Lists for Its Rules

A `contains` condition of a document type's rules looks for one value among the
elements of an array, which takes time in proportion to the array's length. From
protocol version 16 a document write is charged for it, as processing: for every
`contains` of every rule that judges the write, 100 credits for each element of
the array it names (`rule_list_credits_per_element`, in the `document_validation`
group of the fee schedule). Earlier versions charge nothing.

Every `contains` of a rule that judges the write counts, whether or not the
judging reaches it: an `anyOf` that holds at its first condition is charged for
the `contains` of its others too. The charge is made before the rules are
judged, so a write they refuse pays it.

| Rule | Array | Charge (credits) |
|---|---|---|
| one `contains` | 10 elements | 1,000 |
| one `contains` | 100 elements | 10,000 |
| ten `contains` over one array | 1,024 elements, the most an array may hold | 1,024,000 |

The array is the document's own, that of the version it replaces (read through
`$old.`), or that of a document one of its references points at (read through
`referenced`). The rules charged are the ones that judge the write:

- on a create and a replace, the rules of `propertyConstraints`, the `when` of
  each `immutable` entry a replace changes the property of, and a
  `retractedWhen` judged on the replace of a barred owner;
- on a transfer, a purchase and a price update, the rules of
  `propertyConstraints` the action can break: those reading the owner on a
  transfer or a purchase, a time or height the action sets, `$revision`, or
  `$actorId` (the table under
  [The stored version](../contract-keywords/property-constraints.md#the-stored-version-old)
  lists them for every write);
- on a delete, the rules of `deleteConstraints`, and on a delete of an
  index-only document, which carries its values, the rules of
  `propertyConstraints`;
- on any action a document type's `permissions` decide, the `when` of each rule
  the decision judges;
- on a moderator's change of a document's fields and on a restore, the rules
  judged against it.

There is no limit of its own: a document type declares at most 16 rules of 32
nodes each in `propertyConstraints`, a `contains` takes three nodes, and an
array holds at most 1,024 elements, so those rules charge one document for
163,840 elements at most, 16,384,000 credits.

An array longer than 1,024 elements counts as 1,024 where the rules are judged
after the schema check, which refuses the document. A `retractedWhen` is judged
before it, so every element counts there.

Some rules are judged only once the write's references and stored document are
read: those reading a referenced document, `deleteConstraints`, the `when` of an
`immutable` entry and of a permission rule. Check tx does not read that state,
so for each `contains` of such a rule that may judge the write it holds the
payer's balance to the charge for an array of 1,024 elements. The block charges
for the elements the array holds.

From protocol version 17 the code of a contract can write documents too. Its call
pays for the lists of the rules judged with the document alone in [computation
units](../smart-contracts/execution.md#what-it-costs), and this charge for those
of the rules judged once the state is read.

## Minimum Fees

Every state transition type has a minimum: an amount its payer must be able to
cover before the transition is executed. A transition whose payer cannot cover
it is refused without a fee. This keeps a transition that cannot pay out of a
block.

The minimum is not the fee. The fee is what execution meters (state storage,
the [archive fee](#archive-fee) and processing), and it can be above or below
the minimum. Measured in Drive's tests at protocol version 16:

| Transition | Minimum | Fee charged |
|---|---|---|
| Credit transfer between identities, signed with an `ECDSA_SECP256K1` key | 100,000 | 1,510,300 |
| Transfer from one P2PKH address to an address that already holds credits | 6,500,000 | 1,459,590 |
| Credit withdrawal from an identity, signed with an `ECDSA_SECP256K1` key and naming its output script | 340,000,000 | 212,419,450 |

These figures are for the longest key ids. With short ones that withdrawal pays
about 80,000 less, and one that takes its address from a transfer key of the
identity instead pays 212,237,830 when one key is read and 218,307,050 when 256
small ones are, the most a withdrawal may read
(`max_transfer_keys_read_for_withdrawal`).

Between the minimum and the charge there is one more check: the payer must also
cover the fee Drive estimates before it executes the transition. The estimate
assumes the worst case for every write, so it is above the fee charged. For a
withdrawal from an identity it is about 39,000,000 above, and a post-quantum
signature raises both through the archive fee:

| Withdrawal from an identity, legacy form | Must be covered beside the amount | Fee charged |
|---|---|---|
| Signed with an `ECDSA_SECP256K1` key, naming its output script | 251,078,330 | 212,419,450 |
| Signed with an `SLH_DSA_SHA2_128S` key, naming its output script | 303,741,080 | 265,082,200 |
| The dearest: signed with an `SLH_DSA_SHA2_128S` key, and reading 256 transfer keys, nearly all of the largest type | 330,036,260 | 291,377,380 |

The minimum of a withdrawal from an identity is set just above the dearest of
these, because wallets leave the minimum behind when they withdraw everything
and Drive must accept that withdrawal whichever key signs it. A
`user_fee_increase` comes on top of these figures.

`StateTransitionMinFees` holds the base amounts. At protocol version 16 the
check adds to them:

- Every check raises its minimum by the transition's
  [`user_fee_increase`](#user-fee-increase), as the processing fee is raised
  when it is charged: an increase of 100 doubles it. Where the minimum is above
  the fee, the raised minimum is too. A withdrawal from an identity with an
  increase of 100 needs 680,000,000 credits beside its amount, and pays about
  315,000,000.
- A transfer or a withdrawal must also cover its amount, which is not raised.
- A data contract create or update must also cover the
  [registration fees](#data-contract-registration-fees-protocol-version-9) of
  its contract, which are not raised: they are charged once, whatever the
  increase.
- An action on a [smart contract](../smart-contracts/execution.md#what-it-costs)
  must also cover the credits it hands over, which are not raised. A deployment
  covers what checking its code costs, which is raised, and the fee of the poll
  about it, which is not. A call covers the most it agreed to pay, which includes
  its increase.
- A batch must also cover the compute fee of the shielded bundles it carries,
  which is raised with the base amount, and two amounts that are not raised: the
  credits it spends (document purchases and the collateral of contested creates)
  and the flat fee of each multiple-choice proposal.
- A batch of more than one item must cover the archive fee of the whole signed
  batch as well, and its signer must cover all of it even when its items ask
  the contract owner to pay the gas. A batch of one item that asks for that is
  checked as [Gas paid by the contract owner](#gas-paid-by-the-contract-owner)
  describes.

`calculate_min_required_fee_with_user_fee_increase` (`rs-dpp`) returns the
raised minimum of a transition, and `min_fee_with_user_fee_increase` raises a
minimum for a caller that has no transition yet. The checks and clients both use
them. Through protocol version 15 only a batch raised its minimum (from protocol
version 14), and both functions return the minimum unraised.

A client that builds an asset lock has to size it for the highest increase it may
submit with. The SDK raises the increase by 1 each time it submits again because
Platform has not seen the ChainLock of the proof yet, at most 14 times. The
platform wallet therefore sizes a new lock for a top-up or an address funding for
the chosen increase plus 14 (`highest_cl_height_retry_fee_increase` in
`rs-sdk`), and one for a registration, which it signs at most 16 times, for the
chosen increase plus 15. What the lock holds above the fee is credited and not
lost.

The base amounts:

### Identity-Based Transitions (protocol versions 1--9)

| Transition | Minimum Fee (credits) |
|---|---|
| Credit Transfer | 100,000 |
| Credit Transfer to Addresses | 500,000 |
| Credit Withdrawal | 400,000,000 (340,000,000 from protocol version 16) |
| Identity Update | 100,000 |
| Document Batch (per sub-transition) | 100,000 |
| Contract Create | 100,000 |
| Contract Update | 100,000 |
| Masternode Vote | 100,000 |

### Address-Based Transitions (protocol versions 10--11)

| Transition | Minimum Fee (credits) |
|---|---|
| Address Funds Transfer (per input) | 500,000 |
| Address Funds Transfer (per output) | 6,000,000 |
| Address Credit Withdrawal | 400,000,000 |
| Identity Create (base) | 2,000,000 |
| Identity Create (per key) | 6,500,000 |
| Identity Top-Up (base) | 500,000 |

### Data Contract Registration Fees (protocol version 9+)

Protocol version 9 introduced significant registration fees for data contracts
to prevent namespace squatting:

| Component | Fee | Dash Equivalent |
|---|---|---|
| Base contract registration | 10,000,000,000 | 0.1 Dash |
| Document type registration | 2,000,000,000 | 0.02 Dash |
| Non-unique index | 1,000,000,000 | 0.01 Dash |
| Unique index | 1,000,000,000 | 0.01 Dash |
| Contested index | 100,000,000,000 | 1.0 Dash |
| Token registration | 10,000,000,000 | 0.1 Dash |
| Token uses a perpetual distribution | 10,000,000,000 | 0.1 Dash |
| Token uses a pre-programmed distribution | 10,000,000,000 | 0.1 Dash |
| Token uses a once-per-identity distribution (protocol version 14+) | 10,000,000,000 | 0.1 Dash |
| Search keyword | 10,000,000,000 | 0.1 Dash |

Before protocol version 9, all registration fees were zero.

### Contest Funds

A document create that opens or joins a contest (a contested unique index)
prefunds the masternode votes: the amount leaves the contender's balance for the
contest's prefunded balance, each vote takes a fixed cost from it, and what is
left when the contest ends is released as processing fees. The amounts are
`VoteResolutionFundFees` in the fee version:

| Component | Protocol versions 1 to 13 | Protocol version 14 | Protocol version 15 |
|---|---|---|---|
| Contested document fund (DPNS and every other contest) | 0.2 Dash | 0.1 Dash | 0.1 Dash |
| Moderation election fund (an `electedCharter` application) | none exist | 0.5 Dash | 0.5 Dash |
| Decision proposal fund (a `proposal` on the decision proposals contract) | none exist | none exist | 0.5 Dash |
| Multiple choice proposal processing fee (a `multipleChoiceProposal` on the decision proposals contract; not a fund, see below) | none exist | none exist | 0.2 Dash |
| One vote | 0.0001 Dash | 0.00002 Dash | 0.00002 Dash |

`required_vote_resolution_fund` in `rs-dpp` picks between the two contest
funds; the schedules before 14 carry the contested document amount in the
moderation field, so the choice changes nothing there.

A decision proposal (see `docs/protocol/decision-proposals.md`) opens a yes/no
vote poll rather than a contest, and its fund
(`decision_proposal_fund_required_amount`, added in `FEE_VERSION4` for
protocol version 15) prefunds that poll's votes the same way. The schedules
before 15 carry 0 there, unread.

A multiple choice proposal opens no poll of its own: the first choice entered
for it opens a contest, and each choice pays the contested document fund. So
its create prefunds nothing, and pays a flat processing fee instead
(`multiple_choice_proposal_processing_fee`, also added in `FEE_VERSION4`): the
amount is added to the processing fee of the batch that creates it and goes
to the fee pools. The schedules before 15 carry 0 there.

## User Fee Increase

Every state transition carries a `user_fee_increase` field (a `UserFeeIncrease`
value). This allows the sender to voluntarily pay more than the base fee to
prioritize their transition. The multiplier works as follows:

- `0` = 100% of base fee (no increase)
- `1` = 101% of base fee
- `10` = 110% of base fee
- `100` = 200% of base fee

The increase applies only to the **processing fee** component, not to storage
fees. This is because storage fees are a direct function of bytes stored and
should not be inflated.

```rust
fn apply_user_fee_increase(&mut self, user_fee_increase: UserFeeIncrease) {
    let increase = self.processing_fee * user_fee_increase as u64 / 100;
    self.processing_fee = self.processing_fee.saturating_add(increase);
}
```

## ExecutionEvent Variants

The `ExecutionEvent` enum (in `rs-drive-abci`) determines how fees are collected
for each state transition. There are eight variants:

| Variant | Fee Source | Used By |
|---|---|---|
| `Paid` | Identity credit balance, or the contract owner's for a sponsored document batch (below) | Most identity-based transitions |
| `PaidFromAssetLock` | Asset lock transaction value | IdentityCreate, IdentityTopUp |
| `PaidFromAssetLockWithoutIdentity` | Asset lock (fixed amount) | PartiallyUseAssetLock |
| `PaidFromAssetLockToPool` | Asset lock value; fee routed to the fee pools | ShieldFromAssetLock |
| `PaidFromAddressInputs` | Platform address balances | All address-based transitions; `Shield` (metered + a ZK compute fee via `additional_fixed_fee_cost`) |
| `PaidFixedCost` | Fixed fee to pool | MasternodeVote |
| `PaidFromShieldedPool` | Shielded pool value_balance | ShieldedTransfer, Unshield, ShieldedWithdrawal |
| `PaidFromShieldedPoolToNewIdentity` | Shielded pool (the fixed `denomination`); the metered write + ZK compute fee is moved from the new identity's balance into the fee pools | IdentityCreateFromShieldedPool |

Each variant carries the operations to execute and enough context for the fee
validation and execution pipeline to deduct the correct amount from the correct
source.

### Gas paid by the contract owner

From protocol version 14 a document action that is paid for with a token can
have its gas (including the archive fee from protocol version 16) paid by the contract owner. The
document type's token cost offers it (`gasFeesPaidBy`: `DocumentOwner`,
`ContractOwner` or `PreferContractOwner`) and the transition's
`$tokenPaymentInfo` asks for it with the same enum; `GasFeesPaidBy::resolve`
in `rs-dpp` names the payer. A document owner can always opt out, can always
state a preference, and can insist (`ContractOwner`) only on a document type
that commits to paying. Only a token-paid action can be sponsored, so every
sponsored transition is backed by a token the contract owner chose to hand out.

The batch transformer (v2) resolves one payer for the whole batch, reads the
contract owner's balance into the action (`ResolvedGasSponsor`, billed to the
batch) and the execution event carries it in `Paid.gas_sponsor`. Fee
validation v1 judges the fee against the sponsor's balance and the signer only
has to fund `removed_balance`; when the sponsor's balance falls short a batch
that insists is refused unpaid (`GasSponsorInsufficientBalanceError`, 40222)
and a batch that prefers falls back to the signer's balance. Execution v1 then
charges whoever fee validation admitted. The [user fee
increase](#user-fee-increase) is never the sponsor's: the signer chose it, so
the sponsor is judged on and charged the fee without it, and the signer pays
the processing fee it adds, which its balance (and a budgeted signing key's
budget) has to cover, or the batch is refused unpaid
(`IdentityInsufficientBalanceError`, 40210). A batch that fails validation is never
sponsored: its signer pays for the work that ran, and a request the document
type does not offer is a paid rejection (`GasFeesPaidByNotAllowedError`,
40129).

Storage refunds go to whoever paid for the storage. From protocol version 15,
execution names the sponsor it charges as the owner in the storage flags of
everything the batch's documents write (`record_gas_sponsor_as_storage_owner`;
the owner's 32 bytes are there either way and the estimate reads no owner, so
no fee changes), and a contest's end date entries name whoever the document's
flags name. A sponsored document therefore refunds the sponsor when it is
deleted or shrinks. A document of a type with a `ttl` is stored without storage
flags and refunds nobody, sponsored or not. The sponsor still pays the storage
fee of every document it sponsors, up to the largest the type allows, and gets
back only the part not yet paid out to past epochs, so a document type that
offers sponsorship should bound its documents' size (`maxLength`, `maxItems`,
`maxBytes`) and price the action accordingly.

From protocol version 15 the owner a document update names owns the element
afterwards, at any size. Other writes, such as a moderator replacing a contract
suspension, keep the old rules. What happens to the bytes depends on who is
involved:

- When the old or new owner is the owner of a contract whose document type the
  batch updates offers sponsorship, the handover is full: the old owner is
  refunded for the whole element and the payer charged for all of it. Otherwise
  a document's owner could keep storage the sponsor paid for, by growing the
  document or by transferring it to a second identity and deleting it there.
  This does not change the estimate: a document update is already estimated as
  the insertion of everything it writes.
- Any other owner change, an ordinary transfer or purchase, keeps the stored
  bytes and moves them to the new owner, the references of the indexes it
  leaves unchanged included. Nobody is refunded for them, and the new owner is
  the one refunded when they are freed later.
- A moderator's field change, and from protocol version 16 a replace or a price
  update signed by an identity other than the document's owner, which
  [permissions](../contract-keywords/permissions.md) may grant, name whoever
  holds the storage already, so nothing is handed over unless a sponsor pays for
  the write. The owner's own replace or price update names the owner, with and
  without permissions.

The signer's minimum balance pre-check runs before the contracts are loaded;
its v1 asks a batch that requests sponsorship for its principal only
(purchases, contest collateral) and leaves the gas to fee validation, so an
identity without credits can act on tokens it was given. Such a signer
could not pay for a failed batch, and a failed batch is never sponsored, so
check tx validates the batch of a signer under the fee minimum against the
state in full, on the first check and on every recheck, as it does a
masternode vote: what nobody could be charged for is refused there, or leaves
the mempool once the tokens it counted on are spent, instead of being executed
for free by a proposer. Before that state validation, once the batch is built
and names who pays, a batch that resolved no sponsor (its document types offer
none, so a `PreferContractOwner` request falls to the signer, or the signer owns
the contract) is held to the fee minimum an unsponsored batch meets, and a
signer under it is refused with the pre-check's own error: the state of a batch
only its signer can pay for is never validated for free.

For a signer over the fee minimum, check tx decides once the fee of a sponsored
batch is estimated. It leaves the state to the block only when the signer's
balance covers that estimate, which is what an unsponsored signer has to hold,
plus a conservative allowance for state reads. It uses
`lookup_query_credits_reserved` for the action and again for each reference
(`refersTo`) the document type lets a created or replaced document carry,
raised by the signer's fee increase. The type-based allowance can include reads
the fee estimate already reserves. When the signer holds less than that combined
amount, check tx validates the batch against state on both checks. This only decides how much
check tx validates: a valid batch is admitted whatever its signer holds.
The exception, from protocol version 17, is a write that the code of its contract
[judges](../smart-contracts/writing-a-contract.md#deciding-what-users-write). Code
runs in blocks alone, so check tx cannot tell whether the write will be refused, and
turns away a signer who could not pay for that (`IdentityInsufficientBalanceError`,
40210).

### Optional token costs

A token cost may declare `optional: true` (v3 meta-schema, protocol version
14). A transition on such an action may leave `$tokenPaymentInfo` out: it then
pays no token, its signer pays the gas in credits as on an action without a
token cost, and no sponsorship applies. With `$tokenPaymentInfo` present the
token is charged exactly as for a required cost, sponsorship included, and an
insufficient token balance is a rejection rather than a fallback to credits:
the client chooses between token and credits before signing. Together with
contract-owner gas this is the "free usage" pattern: an app hands out tokens,
a user posts for free while they last, and keeps posting on credits after.

### Document action fees

From protocol version 14 a document type may charge a fixed fee in credits for
an action on one of its documents, on top of the gas. The `actionFees` keyword
(v3 document meta-schema) sits beside `tokenCost` and prices the same six
actions:

```json
"post": {
  "type": "object",
  "actionFees": {
    "pricing": "feeMultiplier",
    "create": { "moderators": 100000000, "owner": 10000000 }
  }
}
```

Creating a post here costs an extra 0.001 Dash for the contract's moderation
team and 0.0001 Dash for its owner. Each fee has those two parts, either of
which may be left out. The `owner` parts collect in the contract's **owner
pot** and the `moderators` parts in its **moderators pot**, and a
`ContractFeeClaim` state transition pays a pot out (see
[Contract Moderation](../data-model/contract-moderation.md#fee-pots-and-the-claim)).
The owner pot is the contract owner's. From protocol version 16 a contract may
instead divide it into [fee shares](../data-model/fee-shares.md) held by
identities, each of whom claims what its own shares earned. The pot itself
stays where it is: charging an action fee writes the same single addition to
it, with or without fee shares.
A `moderators` part needs a contract that declares moderation
(`DocumentActionFeesWithoutModerationError`, 10902): the moderation team is
who that pot is for.

**Pricing.** `fixed` charges the declared amounts as written. `feeMultiplier`,
the default, scales them by the fee multiplier of the epoch the action
executes in (`declared * multiplier_permille / 1000`, rounded down), so a fee
follows the network's fees. The multiplier is the item every epoch tree
records, read once per batch and billed to it
(`fetch_action_fee_multiplier_with_fee`). In the first block of an epoch that
item is not there yet, because state transitions execute before the end of the
block, where the epoch is initialized; the multiplier the epoch is about to be
initialized with, the fee schedule's, is used then. Nothing else reads the
epoch multiplier today: the metered fees do not scale with it. A scaled
amount is held at the maximum number of credits rather than overflowing: a fee
nobody can pay refuses the action for an insufficient balance, a consensus
error, where an overflow would have failed every transition on the action with
an internal one.

**The transition agrees to the fee.** The contract is read when the action
executes, not when the transition was signed, so a transition that said
nothing would pay whatever the contract declares by then. Every transition on
an action that charges a fee therefore carries an *action fee agreement*
(`$actionFeeAgreement`, on version 2 of the document base transition, the
default from protocol version 14):

```json
"$actionFeeAgreement": {
  "$formatVersion": "0",
  "owner": 10000000,
  "moderators": 100000000,
  "feeMultiplier": { "knownPermille": 1000, "increaseTolerancePercent": 20 }
}
```

- `owner` and `moderators` are the amounts the document type declares for the
  action, before any multiplier. They must **match exactly**, each pot on its
  own: a fee that was raised, lowered, or moved between the pots since the
  signer read the contract refuses the action
  (`DocumentActionFeeAgreementMismatchError`, 40133), and the signer reads the
  contract again.
- `feeMultiplier` says how the fee is priced. It is named for a
  `feeMultiplier` fee and left out for a `fixed` one, and an agreement to the
  other pricing is the same mismatch. `knownPermille` is the fee multiplier the
  signer priced the fee with, and `increaseTolerancePercent` how far above it
  the multiplier of the executing epoch may be, in percent of the known one:
  20 accepts up to 1.2 times. A transition signed just before an epoch
  boundary is then not refused for a small move; one the multiplier outran is
  (`DocumentActionFeeMultiplierNotToleratedError`, 40134). A multiplier that
  fell is always accepted. What is charged follows the epoch's multiplier,
  never the known one.
- A transition without an agreement on an action that charges a fee is
  refused (`DocumentActionFeeAgreementNotSetError`, 40132), whoever pays: a
  sponsored action says what it agrees to as well, since a preferred sponsor
  can hand the fee back to the signer. An agreement on an action that charges
  nothing is ignored.

All three are paid refusals that bump the nonce and charge no fee. They are
judged in the batch's advanced structure validation
(`BatchTransitionAction::validate_action_fee_agreements`), off the action
alone: the base action carries the declaration beside the agreement, and the
batch action the multiplier its transformer read. The mempool runs the same
check when a transition arrives and again on every recheck, so a transition
whose agreement no longer holds leaves the mempool with the same error instead
of failing in the block that would have refused it. A client builds the
agreement from the contract it showed its user with
`DocumentActionFeeAgreement::for_document_type_action`, never from a contract
fetched behind their back at signing time.

**A seated team's discount.** On a document type an elected contract
moderates, the `moderators` part of an agreement may name less than the
declared amount: the share the contract's seated moderation charter takes
(its proposal's `moderatorsShare`, a percentage; none declared is the full
amount), applied to the declared amount and rounded down to the credit
(`moderation_charter::moderators_share_of`). Everything else must still match:
the `owner` part and the pricing. With a share of 60, the post above admits
exactly 60000000 for the moderators:

```json
"$actionFeeAgreement": {
  "$formatVersion": "0",
  "owner": 10000000,
  "moderators": 60000000,
  "feeMultiplier": { "knownPermille": 1000, "increaseTolerancePercent": 20 }
}
```

The action is then charged the agreed amount, which is what reaches the
moderators pot (scaled by the multiplier for a `feeMultiplier` fee, like the
declared amount). An agreement to the declared amount stays valid whatever the
team charges and reads no charter; only one that names less has the batch
transformer read the seated charter (the `byTargetContract` index of the
moderation charters contract) and the proposal it runs on, billed to the
batch. Any other amount below the declared one, including a discount on a
contract with no seated charter yet, is refused like a mismatch, paid and
without a fee (`DocumentActionFeeModeratorsShareMismatchError`, 40139). A
lower amount anywhere else (a type the contract does not moderate, a contract
that is not elected) is the plain mismatch (40133). The mempool judges it
the same way on arrival and on every recheck, since the recheck transforms the
batch anew.

**The amounts do not change yet.** A contract update may not add, change or
remove the `actionFees` of an existing document type, nor switch their pricing
(`DocumentTypeUpdateError`). A document type *added* by an update may declare
its own, so a live contract gets fees through new document types only. The
agreement is what makes lifting this safe later: an owner who changes a fee
cannot make a transition signed against the old one pay the new one.

**Who pays.** Whoever pays the gas pays the action fee: the signer, or the
contract owner when they sponsor the gas. A sponsor's balance has to cover the
gas *and* the fees they would owe; one that insisted and falls short is the
same unpaid refusal as before (40222), and one that only preferred hands the
gas and the fees back to the signer. The gas is estimated for the payer:
first with the sponsor paying, then, when the sponsor does not pay, with the
signer paying. Fee validation settles the payer through one function
(`gas_sponsor_pays`) and hands it to execution, which charges that payer, so
they always name the same one. On a contract without fee shares the contract
owner never pays the `owner` part: it would travel through the owner pot back
to them and only cost writes. A sponsor is always the contract owner, so a
sponsored action there pays into the moderators pot only, which a contract that
sponsors gas should price in. On a contract that declares fee shares the owner
pot belongs to the holders, so the contract owner pays the `owner` part in
full, as the signer and as the sponsor, and a sponsor's balance has to cover
it. One function decides it for fee validation and for execution
(`ResolvedDocumentActionFee::owed_by`); see
[What the contract owner pays](../data-model/fee-shares.md#what-the-contract-owner-pays).
The fee counts against the budget of a budgeted signing key when its identity
pays it.

**Only an action that executes is charged.** A transition that fails, in the
transformer or later in state validation, becomes a nonce bump, and a bump owes
nothing. The fees are therefore read off the transitions when the execution
event is built, after state validation had its say, not when the transformer
ran.

**The fee is not part of the `FeeResult`.** It moves as balance operations in
the batch's own operation list: one removal from the payer, one addition per
pot. The transition may already write the payer's balance: a purchase moves
its price, a contested document its voting fund, and a sale pays a contract
owner who may be sponsoring the gas. A balance operation computes the new
balance from the one committed before its batch and GroveDB keeps only the
last write of a key, so `apply_drive_operations` (generation 1, protocol
version 14) merges every write of one identity balance, one fee pot or one
prefunded specialized balance in a batch into a single net operation. Token
writes cannot be merged that way (a transfer writes two balances, a mint or a
burn a balance and the supply), so a batch that writes one token balance or
supply twice is refused; no state transition makes one. The fee pools and the proposers see
exactly what they saw before. The
pots sit under the `PreFundedSpecializedBalances` root sum tree, which the
per-block total credits check already sums, so the credits stay accounted for
while they wait to be claimed.

## FeeResult

All fee calculations produce a `FeeResult`:

```rust
pub struct FeeResult {
    pub storage_fee: Credits,
    pub processing_fee: Credits,
    pub fee_refunds: FeeRefunds,
    pub removed_bytes_from_system: u32,
    pub lifetime_storage_fees: LifetimeStorageFees,
    pub archive_fee: Credits,
}
```

- **`storage_fee`** — state storage in GroveDB
- **`lifetime_storage_fees`** — the portion of `storage_fee` for time-limited
  state, grouped by lifetime in epochs
- **`archive_fee`** — block storage, zero before protocol version 16
- **`processing_fee`** — credits for computation and I/O
- **`fee_refunds`** — credits returned because previously stored data was deleted
- **`removed_bytes_from_system`** — bytes removed that were stored by the system
  (not by any identity), so no refund is issued

`total_base_fee()` sums the storage, processing and archive fees. CheckTx
includes the archive fee in `gas_wanted`. For contract creates and updates,
CheckTx checks that the payer can cover the registration charge and excludes
only that fixed charge from `gas_wanted`. Execution reports the actual total
as `gas_used`. For a shielded pool spend, both gas values include the flat
fee plus the archive fee. Drive meters GroveDB operations and Drive ABCI adds
the charge for the transaction's wire bytes during settlement.

## Refunds

When data is removed from GroveDB (a document is deleted, a key is removed),
the system calculates a refund of the original storage fee. From protocol version 16
a storage refund is paid only to a registered identity, and from protocol version 17
also to a [contract with code](../smart-contracts/storage.md#who-paid-for-storage), which
receives it in its main bucket. Admission reserves one
balance read per potential refund recipient, and the payer is charged one read
per distinct refund recipient. Refunds are tracked per identity per epoch:

```rust
pub struct FeeRefunds(pub CreditsPerEpochByIdentifier);
// BTreeMap<IdentifierBytes32, BTreeMap<EpochIndex, Credits>>
```

Refunds are not 1:1 with the original fee because storage fees are distributed
across future epochs (see below). The refund amount depends on how many epochs
have elapsed since the data was stored — the longer the data has been stored, the
smaller the refund, because more of the distributed fees have already been paid
out to proposers.

From protocol version 15 a refund is priced at the storage rate the bytes were
paid at. The storage flags say which epoch stored them, the first block of every
epoch records the epoch's protocol version in its epoch tree, and that version's
fee schedule has the rate, so `Drive::calculate_fee` reads it from there and adds
the read to the processing fee, once per earlier storing epoch in a calculation.
Bytes stored in the current epoch use the current block's rate, which is the same
schedule. Earlier protocol versions price every refund at the current block's
rate. Every schedule so far has the same storage rate, so the two agree.

There is a **dust limit**: refunds below 32 bytes worth of storage credits are
discarded to prevent micro-refund spam.

## Epoch-Based Fee Distribution

Fees do not go directly to the block proposer. Instead, they accumulate in
epoch-specific pools and are distributed to proposers at epoch boundaries.

### How Epochs Work

- An **epoch** is a fixed window of blocks
- An **era** consists of 40 epochs
- Storage fees are distributed across **50 eras** (2,000 epochs, roughly 50
  years) using a declining schedule

The distribution table allocates percentages per era:

| Era | Percentage | Cumulative |
|---|---|---|
| 0 | 5.000% | 5.0% |
| 1 | 4.800% | 9.8% |
| 2 | 4.600% | 14.4% |
| ... | ... | ... |
| 49 | 0.125% | 100.0% |

Within each era, the percentage is divided equally among the era's epochs. For
example, a 1,000,000-credit storage fee distributes 50,000 credits (5%) to era 0,
split evenly across 40 epochs = 1,250 credits per epoch.

### Fee Flow

```
Block execution
  └→ FeeResult (storage + processing + archive)
       └→ End of block: add_distribute_block_fees_into_pools()
            ├→ Processing fees → current epoch pool
            ├→ Archive fees → archive pool → spread across future epochs
            └→ Storage fees → global distribution pool → spread across future epochs

Epoch change
  └→ add_distribute_fees_from_oldest_unpaid_epoch_pool_to_proposers()
       ├→ Calculate Core block rewards for the epoch
       ├→ Add Core rewards to system credits
       └→ Distribute (Platform fees + Core rewards) to proposers
```

Processing fees are paid to proposers at the end of the epoch in which they were
collected. Storage fees are spread across 50 eras of future epochs, providing a
long-term revenue stream for validators.

### Archive Pool

Blocks accumulate archive credits under key `0x00` of `RootTree::Pools`.
At each epoch change, the network recovers shares from skipped epochs and
spreads the pool over the same 50-era decay schedule as perpetual state
storage, starting with the new epoch. Rounding remainders stay in the pool.
Each epoch has a separate archive share. Proposers receive it with their
other rewards when that epoch is paid.

From protocol version 16, `FinalizedEpochInfo::V1` records the amount available
to spread (`total_created_archive_fees`) and the gross archive share paid
from the finalized epoch (`total_distributed_archive_fees`). The protocol
executing the payout selects the format, even for an older epoch.

## Fee Versioning

All fee parameters are versioned through `FeeVersion`, stored in
`PlatformVersion`. This allows the protocol to adjust fee rates without a hard
fork — a new protocol version simply references different fee constants.

The current fee version structure:

```rust
pub struct FeeVersion {
    pub fee_version_number: FeeVersionNumber,
    pub uses_version_fee_multiplier_permille: Option<u64>,
    pub storage: FeeStorageVersion,
    pub signature: FeeSignatureVersion,
    pub hashing: FeeHashingVersion,
    pub processing: FeeProcessingVersion,
    pub data_contract_validation: FeeDataContractValidationVersion,
    pub data_contract_registration: FeeDataContractRegistrationVersion,
    pub state_transition_min_fees: StateTransitionMinFees,
    pub vote_resolution_fund_fees: VoteResolutionFundFees,
    pub document_ttl: FeeDocumentTtlVersion,
    pub document_reference: FeeDocumentReferenceVersion,
    pub private_document: FeePrivateDocumentVersion,
    pub archive: FeeArchiveVersion,
    pub smart_contract: FeeSmartContractVersion,
}
```

From protocol version 14, `document_ttl` and `document_reference` cover
the fees of documents whose type declares a [`ttl`](../data-model/document-ttl.md),
the budget of a [`chooseFirst`](../contract-keywords/refers-to-lookup.md#choosing-the-first-commitment-choosefirst)
competitor scan (`choose_first_credits_per_candidate`, 100,000 credits a
candidate, times `SystemLimits::max_choose_first_candidates`), which check tx
reserves on top of a reveal's estimated fee, the processing fee of a
[`where` entry comparing typed arrays](../contract-keywords/refers-to.md#typed-arrays)
(`where_list_credits_per_element`, 100 credits for each list element it reads,
billed before it compares them, and from protocol version 16 also for each
element of the list an `inList` reference or role leaf collects), and the allowance
check tx reserves for `refersTo` document reads by ID or by lookup on creates
and for reads a replace rechecks (`lookup_query_credits_reserved`, 12,000,000
credits per read). When check tx skips state validation, it also uses this
allowance for token references, potential removal record reads and, from protocol
version 12, one by-ID read or set of index probes per create. Check tx reserves
identity and key reads and estimates each contract reference separately from
the foreign contracts needed for document reads. Both estimates use the maximum
stored contract size. A block bills its actual reads.
Check tx requires the payer to cover both guaranteed reads and estimates, but
excludes the latter from reported gas, including the query allowance, optional
identity reads, contract estimates, the competitor scan's budget and its
competitors' hashes. Platform states store only
`fee_version_number`, so neither group touches a stored format.

`smart_contract` is read from protocol version 17: the price of a computation
unit, the units an instruction costs, and the flat fees of
[contracts with code](../smart-contracts/execution.md#what-it-costs).

Fee versions are stored in the `FEE_VERSIONS` array and looked up by number. The
`uses_version_fee_multiplier_permille` field allows a global scaling factor
(permille = divide by 1000; a value of 1000 means no change).

## Key Source Files

| File | Contents |
|---|---|
| `rs-platform-version/src/version/fee/` | All fee version definitions |
| `rs-platform-version/src/version/fee/storage/v1.rs` | Storage fee rates |
| `rs-platform-version/src/version/fee/signature/v1.rs` | Signature verification costs |
| `rs-platform-version/src/version/fee/state_transition_min_fees/v1.rs` | Minimum fees per transition |
| `rs-platform-version/src/version/fee/state_transition_min_fees/v2.rs` | Protocol version 16 change: lower minimum for a credit withdrawal from an identity |
| `rs-platform-version/src/version/fee/data_contract_registration/v2.rs` | Contract registration fees |
| `rs-platform-version/src/version/fee/data_contract_registration/v3.rs` | Protocol version 14 addition: once-per-identity distribution surcharge |
| `rs-drive/src/fees/op.rs` | LowLevelDriveOperation and cost calculation |
| `rs-dpp/src/fee/fee_result/mod.rs` | FeeResult, BalanceChangeForIdentity |
| `rs-dpp/src/fee/epoch/distribution.rs` | Epoch distribution table and refund logic |
| `rs-drive-abci/src/execution/types/execution_event/mod.rs` | ExecutionEvent enum |
| `rs-drive-abci/src/execution/platform_events/fee_pool_inwards_distribution/` | Block fee collection |
| `rs-drive-abci/src/execution/platform_events/fee_pool_outwards_distribution/` | Proposer payout |
