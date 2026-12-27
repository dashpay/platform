# Token Shielded Pools

From protocol version 14 a token can own a shielded pool: an Orchard pool that holds that token
instead of credits. Holders move tokens between their identity balance and the pool with token
transitions inside a batch, issuers mint, burn, release and sell straight into or out of it,
document costs can be paid out of it, and three identity-less transitions move tokens with the
fee paid from the credit shielded pool, so no identity appears at all. This chapter describes the
storage, the configuration flag, the transitions, the validation rules, the block end
bookkeeping, the queries and the client builders.

## Why one pool per token

The Orchard construction Platform uses for credits has no asset base: a note carries a value
but not an asset id, and the value balance the circuit proves is a single number. Mixing tokens
in one pool would let a spend of token A create a note of token B. A token therefore gets its
own pool, and each pool is a copy of the credit pool's layout rooted under the token.

One pool per token is what makes the arrangement safe, and it is also what it costs. A shielded
pool hides a spend among the other notes in the same pool, so splitting the pools splits that
crowd with them: a token's anonymity set is its own holders, not everyone on Platform who uses a
shielded pool. A pool that holds one note hides nothing — the spend of that note names the shield
that created it. A token's `minimumPoolNotesForOutgoing` is absent unless its issuer sets one, and
absent reads as no threshold, so a new pool is spendable from its first note: that is where it is
weakest rather than where it is strongest.

So the flag isolates a token's balances; on its own it does not make that token's transfers
anonymous. An issuer turning it on is choosing a pool whose privacy grows with its use, and can
require a floor of notes before tokens may leave it — see [Configuration](#configuration) for the
threshold and [Validation](#validation) for when it is read.

## Storage layout

The credit shielded pool lives at `[ShieldedBalances(52)]/"M"`. Token pools live under the
tokens tree:

```text
[Tokens(16)]
  [TOKEN_SHIELDED_POOLS_KEY(224)]            BigSumTree
    [token_id]                               SumTree (the pool)
      NOTES[128]            CommitmentTree, chunk power 11 (the note commitments and ciphertexts)
      NULLIFIERS[64]        ProvableCountTree (spent nullifiers)
      ANCHORS_IN_POOL[192]  anchor -> block height
      TOTAL_BALANCE[32]     SumItem (tokens currently shielded)
      ANCHORS_BY_HEIGHT[96] block height -> anchor (for pruning)
```

The five children use the same keys as the credit pool, so the drive primitives that insert
notes and nullifiers, read balances and record anchors are shared: every credit pool method has
a pool-agnostic form taking the pool path, and a token twin that supplies the token's path. The
root of all token pools is a BigSumTree so the amount of every token that is shielded is one
sum, which the token conservation check reads.

The root tree is created by the version 14 upgrade transition (`transition_to_version_14`) on
an existing chain and by `create_initial_state_structure` version 4 on a new one. A pool's five
trees are created when a contract with the flag is inserted or updated.

## Configuration

`TokenConfiguration` gains a format version 1. It adds `hasShieldedPool: bool`, the optional
`minimumPoolNotesForOutgoing` and the `minimumPoolNotesForOutgoingChangeRules` that govern it,
and `transferable` ([Non-Transferable Tokens](non-transferable-tokens.md)).
A version 0 configuration behaves as `hasShieldedPool: false`.

`minimumPoolNotesForOutgoing` is how many notes a pool must hold before tokens may leave it.
It is optional and absent by default, and absent reads as 0, no threshold. An issuer may set at
most `SystemLimits::max_token_pool_notes_for_outgoing` (250), so none can name a floor its pool
never reaches and strand every shielded balance. Unlike the flag, it is not immutable: it
changes through `TokenConfigUpdate` under `minimumPoolNotesForOutgoingChangeRules`, which
authorize no one when absent, so an issuer who wants to raise it later has to say so when the
token is created.
The format version is admitted by
`dpp.contract_versions.token_versions.token_configuration_format`: protocol versions 13 and
below allow only version 0, protocol version 14 allows versions 0 and 1. Contract create and
update reject a token configuration outside the bounds with `UnsupportedVersionError`, so a
pre-14 network never stores the flag.

The flag is immutable. A contract update that changes it is rejected with
`DataContractTokenConfigurationUpdateError` for `hasShieldedPool`, because a pool that was
enabled can hold notes that would become unspendable, and a pool that is enabled late would
need a tree created under an existing token.

A pool also makes freezing and confiscation unenforceable: shielded notes belong to no identity
account, so a holder who expects a freeze shields first and nothing can freeze or destroy those
notes, because no account holds them for an issuer to act on. The notes themselves are not
hidden — their commitments and ciphertexts are stored and queryable — but who owns one and how
much it carries are. Rather than let an issuer advertise controls that cover only transparent
balances, a token with `hasShieldedPool` must disable them permanently: `freezeRules`,
`unfreezeRules` and `destroyFrozenFundsRules` must each authorize no one to take the action and
have no admin action takers, so no later configuration update can switch them on. Contract
create and update reject anything else with `TokenShieldedPoolIncompatibleRulesError` (10278).
A pooled token must also be transferable: a note spent inside the pool can be unshielded to any
identity, so contract create and update reject `transferable: false` with a pool
(`NonTransferableTokenShieldedPoolError`, 10279).
Pausing still works: every pool operation, inflows included (shield, mint, claim and purchase
into the pool) and outflows (unshield, shielded transfer, burn from the pool), is rejected while
the token is paused. A pooled token can never freeze an account, so the pool validators read and bill no
frozen-account check.

## Batch transitions

Seven operations are `TokenTransition` variants inside a `Batch` transition, like every other
token operation. The identity signs the batch and pays the fee in credits. Tokens cannot pay
fees, so unlike the credit pool nothing is carved from the bundle's value balance.

| Transition | Flags | Value balance | Extra sighash data | Effect |
|---|---|---|---|---|
| `TokenShield` | outputs only | `-amount` | `tag(0x80), token_id, owner_id` | `amount` leaves the owner's balance and enters the pool as new notes. |
| `TokenUnshield` | spends and outputs | `+amount` | `token_id, owner_id, recipient_id, amount` | Notes are spent; `amount` is credited to `recipient_id`; change comes back as new notes. |
| `TokenShieldedTransfer` | spends and outputs | `0` | `token_id, owner_id` | Notes are spent and recreated; the pool balance is unchanged. |
| `TokenMintToPool` | outputs only | `-amount` | `tag(0x81), token_id, minter_id` | An authorized minter (manual minting rules, group actions supported) mints `amount` into new notes; the supply and the pool balance grow. Allowed only where `mintingAllowChoosingDestination` is set, since the notes' recipients are the minter's choice. |
| `TokenBurnFromPool` | spends and outputs | `+amount` | `token_id, burner_id, amount` | An authorized burner (manual burning rules, group actions supported) spends notes and destroys `amount`; the supply and the pool balance shrink. `burner_id` is the batch owner, or the proposer of a group action. |
| `TokenClaimToPool` | outputs only | `-amount` | `tag(0x82), token_id, owner_id` | A distribution claim released into new notes instead of the claimant's balance; a perpetual claim names the cycle-aligned moment it claims up to so the amount is predictable. |
| `TokenDirectPurchaseToPool` | outputs only | `-token_count` | `tag(0x83), token_id, owner_id` | The buyer pays credits at the direct purchase price and the tokens are minted into new notes. |

Each transition carries the Orchard bundle (`actions`, `anchor`, `proof`, `binding_signature`)
next to the token base transition (`token_id`, contract id, contract position, identity
contract nonce). The extra sighash data is bound into the Orchard sighash by the client and
recomputed by consensus from the transition's own fields, so a bundle cannot be replayed
against whatever its layout names. The layouts differ: the ones that spend bind the token, the
owner and, where tokens leave the pool, the recipient and amount; the four that only create
notes bind their kind, the token and the owner. The layouts are in
`dpp::shielded::sighash` (`token_unshield_extra_sighash_data`,
`token_shielded_transfer_extra_sighash_data`, `token_burn_from_pool_extra_sighash_data` and
`token_pool_output_only_extra_sighash_data`).

Outputs-only bundles (shield, mint, claim, purchase) have no spends, so their anchor is not
checked against the pool; the client builds them against the empty tree. Spending bundles must
name an anchor the pool has recorded.

A group burn from the pool inherits a deadline from that requirement, and it is worth stating
plainly because nothing in the group machinery announces it. The proposer's bundle spends notes,
so it names an anchor, and the pool keeps an anchor only for `shielded_anchor_retention_blocks`.
From protocol version 18 on, where blocks come several times a second, that is a few minutes, and
the bundle should name an anchor that a [mark](#anchor-recording) keeps for two days.
The bundle cannot be re-proved against a fresher anchor to buy more time: the action id covers
the digest of the actions and the signatures are over a sighash that includes the anchor, so a
bundle rebuilt on a new anchor is a different group action rather than the same one continued.
Group actions have neither an expiry nor a cancellation, so a proposal that has not gathered
enough signing power before its anchor is pruned can no longer close and no longer be withdrawn
either — it simply remains open. A group intending to burn from a pool should therefore gather
its signatures well inside the retention window, and an abandoned proposal should be treated as
permanent. Closing this properly needs group actions to gain an expiry or a cancellation; until
they do, the retention window is the real deadline.

The preimage of an outputs-only bundle binds its owner — the batch owner, or for a group action
mint its proposer, whose bundle every other signer submits unchanged — so nobody else's
transition can land a bundle lifted out of the mempool ahead of its author. What the preimage
cannot stop is its owner submitting the same bundle again in a new transition. That repeat
would land a second note with the same commitment and the same `rho`, hence the same nullifier,
and only one of the two could ever be spent. The pool refuses it on the state side: each
action's dummy nullifier, from which its note takes its `rho`, is recorded in the pool's
nullifier tree when the bundle enters, and a bundle whose dummy nullifier is already there is
rejected with `NullifierAlreadySpentError`. `TokenPurchaseFromShieldedPool` carries an
outputs-only token bundle too and is checked the same way.

A mint or burn into the pool that goes through a group action stores `TokenEvent::MintToPool` /
`TokenEvent::BurnFromPool` with a digest of the serialized actions
(`serialized_actions_digest`), so every signer commits to exactly the same notes. Either bundle
is therefore proven once, by the proposer: the digest fixes the bundle's actions and only the
bundle's builder can sign it, so every other signer submits the proposer's bundle as it is and
the sighash cannot depend on which signer's batch carries it. It binds the group action's
proposer — as `burner_id` for a burn, as `minter_id` for a mint, and the batch owner when there
is no group action. CheckTx verifies a batch's token bundles statelessly, seeing only the
transition and not the stored group action, so it skips the bundle of a signer other than the
proposer; state validation in the block verifies it against the proposer. No token history
document is written for pool operations, so the ledger records no actor for them. The
operations still leave public traces: spent nullifiers, the pool's note count and its anchors
are all in state.

## Documents paid from the pool

A document type whose action has a token cost can be paid out of the token's pool.
`TokenPaymentInfo` gains a format version 1 that carries a `TokenShieldedPayment`: a spend
bundle in the payment token's pool (`amount`, `actions`, `anchor`, `proof`,
`binding_signature`) whose value balance is the document action's token cost. The identity still
signs the batch and pays the credit fee; its token balance is never touched. The bundle's sighash
binds the token id, the batch owner, the document's contract and id and the amount
(`document_token_payment_extra_sighash_data`), so it cannot pay for another document.

The transformer rejects a payment whose amount is not the document type's cost
(`TokenShieldedPaymentAmountMismatchError`, 40724) and a shielded payment on an action with no
token cost (`TokenShieldedPaymentNotRequiredError`, 40725). Document base state validation
version 1 skips the owner's balance and frozen-account checks for a shielded payment; the pool
side (pool exists, token not paused, anchor, unspent nullifiers, pool balance, proof) is
validated once the document action itself is valid. The lowering pays the cost from the pool: a
`TransferTokenToContractOwner` effect is a token unshield into the contract owner's balance, a
`BurnToken` effect a burn from the pool. The verification fee is charged like the batch pool
transitions, and CheckTx admits the bundle under the identity contract nonce.

## Identity-less transitions

Every batch transition above is signed by an identity that pays credits, so the chain sees
which identity moved token `T` at height `H`. Three top-level state transitions remove the
identity: each carries a bundle in the token's pool and a second spend bundle in the credit
shielded pool that pays the fee, both authorized only by Orchard spend keys.

| Type | Transition | Token bundle | Fee bundle | Effect |
|---|---|---|---|---|
| 26 | `TokenShieldedTransferWithShieldedFee` | spends, value `0` | spends, value = fee | Notes spent and recreated in the token pool; the fee leaves the credit pool. |
| 27 | `TokenUnshieldWithShieldedFee` | spends, value `+amount` | spends, value = fee | `amount` leaves the token pool into `recipient_id`'s token balance. |
| 28 | `TokenPurchaseFromShieldedPool` | outputs only, value `-token_count` | spends, value = price + fee | `token_count` is minted into the token pool at the direct purchase price; the price is credited to the contract owner. |

Every transition names the contract, the token position and the token id (which must derive
from the two), the two bundles and `credit_amount`, the fee bundle's value balance. The token
bundle's sighash binds the state transition type byte, the token id and the transparent fields
(recipient and amount, or count and price), and from protocol version 15 the fee bundle's Orchard
commitment after them (`token_pool_paid_fee_binding_extra_sighash_data`); the fee bundle's sighash
binds the type byte, the token id and a digest of the token bundle's actions
(`token_pool_fee_bundle_extra_sighash_data`). A fee bundle can only ever pay for that exact token
bundle, and from protocol version 15 a token bundle lands only with its own fee bundle. The
commitment covers the fee bundle's effecting data, not its proof or signatures, so the builder
takes it before proving the fee bundle, signs the token bundle over it, and then signs the fee
bundle over the token bundle's signed actions.

The processor treats them like the credit pool's own pool-paid transitions: structure
validation checks both bundles, the minimum fee validation pins `credit_amount` to exactly the
two-bundle fee (`compute_token_pool_paid_shielded_fee`: the base fee of each bundle plus the
flat storage of what the transition writes outside the pools; a purchase adds the agreed price
on top), both proofs are verified statelessly, and the transform validates the pools: the
token owns a pool and is not paused, the token bundle's anchor is recorded and its nullifiers
unspent in the token pool, the credit pool holds what leaves it and the fee bundle's anchor and
nullifiers check out there, plus the transition's own rules (recipient exists for an
unshield, the pricing schedule and the max supply for a purchase). Execution is a
`PaidFromShieldedPool` event: the fee goes to the fee pools, the token side is the matching
token operation, and a purchase credits the contract owner. Uniqueness is by the spent
nullifiers of both bundles; a replay is an unpaid rejection. CheckTx admits their proofs under
the generic pool-paid limiter. All three are gated on `TOKEN_SHIELDED_POOL_INITIAL_PROTOCOL_VERSION`.

A transfer proves its execution with the token pool nullifiers it spent, an unshield with the
recipient's token balance, and a purchase with the token pool's total balance.

## Validation

Structure validation checks the amount bounds, the action count against
`SystemLimits::max_shielded_transition_actions`, the encrypted note sizes, a non-empty proof and
a non-zero anchor.

The credit pool refuses an outgoing spend until it holds `minimum_pool_notes_for_outgoing`
(250) notes, one floor for the whole network. A token pool's floor is the issuer's to choose:
`minimumPoolNotesForOutgoing` is optional, and absent reads as 0, so by default a pool with a
single note lets that note be spent at once. The price of that default is that a spend from a
nearly empty pool is linkable to the shield that filled it; the price of a floor is that it
traps a new pool's first depositors until enough notes accumulate, which is why none is set
unless asked for. An issuer may set at most `SystemLimits::max_token_pool_notes_for_outgoing`
(250), so no issuer can name a floor its pool never reaches and strand every shielded balance,
and may change it later through `TokenConfigUpdate` under
`minimumPoolNotesForOutgoingChangeRules`, which authorize no one when absent.

The floor counts note commitments, not holders. One bundle carries several actions, so a single
depositor can reach a threshold alone: it tells holders how busy the pool should be before they
leave it and guarantees no anonymity set. It applies to outflows with a visible destination:
an unshield inside a batch, the identity-less `TokenUnshieldWithShieldedFee`, a burn from the
pool, and a document's token cost paid from the pool. Transfers inside the pool are not
limited.

From protocol version 16, `TokenClaimToPool` version 1 includes the amount in the signed
transition. Its range is 1 through `i64::MAX`. An earlier protocol version or an amount outside
that range leads to an unpaid refusal. Version 0 remains valid and omits the amount.

The transform resolves both claim versions against the distribution. For version 1, it
compares the signed amount with the resolved amount before proof verification. A mismatch
gives `TokenClaimToPoolAmountMismatchError` (40727). When the amounts match, `CheckTx` and
block execution both verify the bundle against the negative of the signed amount. A bad
proof gives `InvalidShieldedProofError` (40902). Only block execution verifies a version 0
claim's bundle.

In `CheckTx` either error refuses the claim without charging a fee. A mismatch is refused
before the proof is verified, so it reserves no nonce; a failed proof reserves its nonce at
that node, like any batch bundle that fails admission. In a block either error charges the fee
and advances the identity contract nonce. The distribution remains unclaimed and the pool stays
unchanged.

Block state validation runs in the following order.

1. The token base transition (contract exists, position valid, nonce).
2. `hasShieldedPool` on the token's configuration, else `TokenShieldedPoolNotEnabledError`.
3. The token is not paused, for every operation. Shield: the owner holds `amount`. Unshield:
   the recipient identity exists.
   Mint to pool: the configuration lets the minter choose the destination
   (`mintingAllowChoosingDestination`), the minting rules authorize the identity (or group)
   and the max supply is not exceeded. Burn from pool: the burning rules authorize
   the identity and the token is not paused. Claim to pool: the claim resolves exactly as a
   claim into a balance does (the shared `resolve_token_claim`). Purchase to pool: the pricing
   schedule and the max supply.
4. Spending bundles: the anchor is recorded in the pool (`InvalidAnchorError`), no nullifier
   repeats within the bundle or is already spent (`NullifierAlreadySpentError`), and for an
   unshield the pool holds `amount`. Outputs-only bundles: no dummy nullifier repeats within
   the bundle or is already recorded in the pool (`NullifierAlreadySpentError`).
5. Proof verification. The fee for it, `compute_shielded_verification_fee(actions)`, is added
   as a precalculated operation before the Halo 2 proof and binding signature are checked, so a
   failed proof is a paid failure: the identity is charged, its nonce advances, and nothing
   else moves.

Batch state validation does not run in `CheckTx`. The mempool admission path
(`CheckTxProofVerifier`) verifies the proofs of batch token transitions keyed by the identity
contract nonce: an exact verified submission is reused without proof work, and any other
attempt at that nonce waits out the per-node doubling cooldown (60 s up to 64 min).

The transitions are gated on the protocol version: below 14 `validate_is_allowed` rejects a
batch carrying any of them with `StateTransitionNotActiveError`.

## Execution and conservation

The drive operations are composites of the credit pool primitives re-rooted under the token:

- shield: remove `amount` from the owner's token balance, insert the bundle's dummy
  nullifiers, append the notes, add `amount` to the pool's `TOTAL_BALANCE`;
- unshield: insert the nullifiers, append the notes, subtract `amount` from the pool balance,
  add `amount` to the recipient's token balance;
- shielded transfer: insert the nullifiers, append the notes;
- mint, claim and purchase to pool: insert the bundle's dummy nullifiers, append the notes,
  add `amount` to the pool balance and to the total supply (`TokenMintToPool`);
- burn from pool: insert the nullifiers, append the change notes, subtract `amount` from the
  pool balance and from the total supply (`TokenBurnFromPool`).

Only a mint, claim, purchase or burn changes a token's total supply. `calculate_total_tokens_balance` version 1 reads
the token pools BigSumTree and the block end conservation check requires
`identity balances + pool balances == total supply`.

## Block end

Every successfully executed token pool transition, document paid from a pool and
identity-less token pool transition records its pool in
`StateTransitionsProcessingResult::token_shielded_pools_touched`. A paid refusal records
nothing: it bumps a nonce and writes to no pool, and the pool it named may not even exist,
so letting one through would hand the anchor recorder a pool the chain does not hold. At
block end
`record_token_shielded_pool_anchors` (enabled by `DRIVE_ABCI_METHOD_VERSIONS_V10`) records
each touched pool's current anchor if the commitment tree changed and prunes that pool's
anchors older than `shielded_anchor_retention_blocks`, always keeping the newest one. Pruning
is driven by touches rather than by an interval because there can be many pools; an idle pool
keeps a valid anchor to spend against.

<a id="anchor-recording"></a>From protocol version 18 on, pruning also spares the anchors that a
mark keeps, in the token pools and in the credit pool, which is pruned when it is touched as well.
The state marks the first block of every ten minutes for 48 hours (`BlockMarks`). The anchor that was
the newest one when a marked block began stays as long as the mark. So a proof that takes long to
make, or is signed on another device or by a group, has two days if it names such an anchor. It is
at most ten minutes behind, or as old as the last change of the pool.

## Queries

The six shielded pool queries (`getShieldedPoolState`, `getShieldedNotesCount`,
`getShieldedAnchors`, `getMostRecentShieldedAnchor`, `getShieldedEncryptedNotes`,
`getShieldedNullifiers`) take an optional `token_id`. Without it they target the credit pool;
with a 32-byte token id they target that token's pool and answer with the same response shape.
A token id is rejected with `InvalidArgument` before protocol version 14 or when it is not 32
bytes. The proof verifier routes on the same field to the token twins of the verify functions
(`verify_token_shielded_pool_state` and the rest), and the Rust SDK exposes
`TokenShieldedPoolQuery`, `TokenShieldedEncryptedNotesQuery` and `TokenShieldedNullifiersQuery`.

A token pool transition proves its execution like the token transfer it resembles: a shield
proves the owner's balance, an unshield proves the recipient's balance, and a shielded transfer
proves the spent nullifiers in the token's pool.

## Client builders

`dpp::shielded::builder` provides `build_token_shield_transition`,
`build_token_unshield_transition`, `build_token_shielded_transfer_transition`,
`build_token_mint_to_pool_transition`, `build_token_burn_from_pool_transition`,
`build_token_claim_to_pool_transition` and `build_token_direct_purchase_to_pool_transition`.
They prove the bundle, bind the extra sighash data, and call the batch constructors
(`new_token_shield_transition` and siblings) which sign with the identity key.
The claim builder selects version 1 from protocol version 16. The batch constructor also
accepts plain `OrchardBundleParams` for a version 0 claim at either protocol version.
`build_document_shielded_token_payment` builds the bundle of a `TokenPaymentInfo::V1`.
For document creation, call `Document::set_id_for_creation` with the creation nonce before
building the payment: the proof must bind the final document ID, not the factory placeholder.
`build_token_shielded_transfer_with_shielded_fee_transition`,
`build_token_unshield_with_shielded_fee_transition` and
`build_token_purchase_from_shielded_pool_transition` build the identity-less transitions from a
`TokenPoolSpender` (the token pool notes and keys) and a `ShieldedFeePayer` (the credit pool
notes and keys). The wasm bindings expose a wrapper per transition, `TokenPaymentInfo` accepts
a `shieldedPayment`, and `TokenConfiguration` accepts `hasShieldedPool` and reports
`formatVersion`.

## Fees

See [Shielded Transaction Fees](../fees/shielded-fees.md#token-shielded-pool-fees). In short:
the identity pays the metered cost of the writes plus the proof verification fee, exactly like
`ShieldFromIdentity`, for every batch transition and for a document paid from the pool; the
identity-less transitions carve the two-bundle fee from the credit pool bundle.
