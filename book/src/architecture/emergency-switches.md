# Emergency Switches

An emergency switch is an off switch for one Platform feature. The evonodes flip
it by vote, and the share of them that has flipped it decides what happens: a
minority can pause the feature for a bounded time, and three quarters turn it
off. Switches exist from protocol version 16.

They are for the day something is found broken: a signature scheme, the bridge
to Dash Core, a class of spends. Shipping a fix takes a release and an upgrade
vote. A switch takes one block.

## What a share of the evonodes does

| Share of the evonodes that flipped the switch | Effect on the gated feature |
|---|---|
| at least 1/4 | paused for 1 hour |
| at least 1/2 | paused for 6 hours |
| at least 2/3 | paused for 10 days |
| at least 3/4 | off |

- **Each pause fires once per switch, ever.** A quarter of the evonodes can stop
  a feature for one hour over the whole life of the switch, not one hour a day.
  Under a half that is at most 1 hour, under two thirds at most 7 hours, under
  three quarters at most 10 days and 7 hours. The pauses buy the rest of the
  network time to reach the next share.
- **A jump over several shares in one block spends all of them** and the longest
  pause runs. A pause is never shortened.
- **Off is latched.** Once three quarters is reached, no vote changes it. Only a
  later protocol version turns the feature back on.
- **The network is the evonodes that are not PoSe-banned**, one evonode one flip.
  Regular masternodes cannot flip a switch and are not counted. A banned
  evonode may vote; its flip counts for nothing while it is banned.

The shares and durations are `emergency_switch_pause_tiers` and the off share in
`SystemLimits`. `EmergencySwitchStatus::advance` in `rs-dpp` is the only place
that applies them.

## The switches

A switch is a variant of `EmergencySwitch` in `rs-dpp`. Nothing creates one at
run time: which switches exist at a protocol version is
`EmergencySwitch::existing`.

| Switch | Gates |
|---|---|
| `StopTransfersToCore` | Withdrawals to Dash Core from an identity, from platform addresses and from the shielded pool. Withdrawals already queued are not pooled, signed or re-signed until the pause ends. |
| `PlatformAddressSpends` | Every state transition that names a P2PKH or a P2SH platform address as an input. Receiving to an address stays allowed. A spend from a P2PQKH or a P2PQSH address is gated by the switch of each key type that signs it instead. |
| `KeyTypeEcdsaSecp256k1` | State transitions signed with an identity key of that type, and adding one. |
| `KeyTypeBls12381` | The same for BLS identity keys. |
| `KeyTypeEcdsaHash160` | The same for `ECDSA_HASH160` identity keys. |
| `KeyTypeBip13ScriptHash` | Adding a key of that type (it signs nothing). |
| `KeyTypeEddsa25519Hash160` | Adding a key of that type (it signs nothing). |
| `ShieldedPools` | Every state transition that carries a shielded bundle, for the credit pool or for a token's pool, whichever way the value moves: shielding, shielded transfers, unshielding, shielded withdrawals, identities created or topped up from the pool, and in a batch the token actions on a token's pool and documents paid for from one. |
| `AssetLockFunding` | Every state transition funded by an asset lock: creating an identity from one, topping an identity up from one, funding platform addresses from one and shielding one. |
| `KeyTypeMlDsa65` | State transitions signed with an `ML_DSA_65` identity key, adding one, and spending from a P2PQKH or a P2PQSH platform address with an `ML_DSA_65` key. |
| `KeyTypeMlKem768` | Adding a key of that type (it signs nothing). Keys already registered stay readable, and encrypting to one is done by clients. |
| `KeyTypeMlKem1024` | Adding a key of that type (it signs nothing). Keys already registered stay readable, and encrypting to one is done by clients. |
| `KeyTypeSlhDsaSha2128s` | State transitions signed with an `SLH_DSA_SHA2_128S` identity key, adding one, and spending from a P2PQKH or a P2PQSH platform address with an `SLH_DSA_SHA2_128S` key. |
| `KeyTypeMlDsa65Hash256` | State transitions signed with an `ML_DSA_65_HASH256` identity key, the hashed form of `ML_DSA_65`, and adding one. |
| `KeyTypeEcdsaP384` | State transitions signed with an `ECDSA_P384` identity key, and adding one. |
| `KeyTypeMlDsa65EcdsaP384` | State transitions signed with an `ML_DSA_65_ECDSA_P384` identity key, adding one, and spending from a P2PQKH or a P2PQSH platform address with an `ML_DSA_65_ECDSA_P384` key. |
| `KeyTypeMlDsa44` | State transitions signed with an `ML_DSA_44` identity key, and adding one. `KeyTypeMlDsa65` does not reach it. |
| `KeyTypeMlKem768EcdhP384` | Adding an `ML_KEM_768_ECDH_P384` key (it signs nothing). Keys already registered stay readable, and encrypting to one is done by clients. `KeyTypeMlKem768` and `KeyTypeEcdsaP384` do not reach it. |
| `KeyTypeMlDsa65EcdsaP384Hash256` | State transitions signed with an `ML_DSA_65_ECDSA_P384_HASH256` identity key, the hashed form of `ML_DSA_65_ECDSA_P384`, and adding one. `KeyTypeMlDsa65EcdsaP384` and `KeyTypeMlDsa65Hash256` do not reach it. |
| `SmartContracts` | Everything that runs the code of a [contract](../smart-contracts/overview.md): calls, scheduled calls, which wait, and the writes a predicate judges, which are refused. From protocol version 17. Deploying, managing and paying into contracts stays allowed. |

What a switch gates is decided in one function,
`StateTransition::gating_emergency_switches`.

Things worth knowing before anyone flips one:

- **"ECDSA is broken" is three switches**: both ECDSA key types and
  `PlatformAddressSpends`, because P2PKH and P2SH platform addresses are spent
  with ECDSA signatures that are not identity keys. A fourth,
  `AssetLockFunding`, stops the ECDSA signature of the one-time key that claims
  an asset lock. P2PQKH and P2PQSH addresses keep spending:
  `PlatformAddressSpends` does not gate them, and neither does an ECDSA key
  type switch, as their keys are post-quantum.
- **A post-quantum key type switch also stops the addresses of that scheme.**
  `KeyTypeMlDsa65`, `KeyTypeSlhDsaSha2128s` and `KeyTypeMlDsa65EcdsaP384` gate
  identity keys of the type, spends from P2PQKH addresses whose witness names
  it, in either form of the witness, and spends from P2PQSH addresses that a
  key of the type signs. A P2PQSH set with a backup key of another scheme still
  spends through the backup. The composite key type has a switch of its own
  here too: `KeyTypeMlDsa65` does not stop an address of an
  `ML_DSA_65_ECDSA_P384` key, whose signature still needs its P-384 half, and
  `KeyTypeMlDsa65EcdsaP384` does not stop an address of an `ML_DSA_65` key.
- **A key type that goes off freezes every identity whose keys are all of that
  type.** Such an identity cannot sign the update that would add a key of
  another type. Bringing it back takes a protocol version with a recovery path.
- **`KeyTypeEcdsaP384` going off also ends new key exchanges.** A key exchange
  proves its sender with an ECDSA P-384 signature that wallets check and the
  chain does not. The SDK reads this switch with a proof and refuses every
  exchange appended at or after the time it went off
  (`KeyExchangeSigningCutOff`); exchanges appended before stay valid. A pause
  refuses none. The chain still stores entries appended afterwards, which no
  wallet accepts, so the wallet stops writing them
  (`KeyExchangeSigningTurnedOff`). A new identity's key set also holds an `ECDSA_P384` key, so
  identities with that set cannot be created while the switch is paused or
  off.
- **The BLS switch covers identity keys only.** Quorum signatures, chain locks
  and instant locks are consensus and are not gated by anything.
- **`StopTransfersToCore` cannot recall a transaction Core already holds.**
- **A switch never gates what the system writes.** Block execution keeps writing
  masternode identity keys of every type.
- **`ShieldedPools` is one switch for every pool**, the credit pool and the pool
  of each token. It refuses value going in as well as value coming out: a
  deposit into a pool whose proofs cannot be trusted is not safe either.
- **Nothing inside a pool is touched.** Notes stay where they are, reads stay
  open so wallets keep syncing, and each pool keeps its latest anchor while
  nothing moves, so a note is spendable again when the pause ends. If the
  switch goes off, what is in the pools stays there until a later protocol
  version turns them back on or gives a way out.
- **A refused shielded transition costs nothing**: the switch is checked before
  the bundle's proof, and an asset lock that was to be shielded stays unspent.
- **`AssetLockFunding` closes the way in from Dash Core**, as
  `StopTransfersToCore` closes the way out. It is for a flaw in how an asset
  lock is checked, which would make credits no Dash was locked for. Credits
  already on Platform keep moving: identities are still created and topped up
  from platform addresses and from the shielded pool.
- **A refused asset lock is not used.** The refusal comes before the lock is
  verified against Core and before it is recorded as used, so the same lock
  funds a transition once the pause ends. Dash that was
  locked on Core during a pause waits until then. If the switch goes off, it
  waits for the protocol version that turns funding back on, and until then no
  new credits enter Platform.
- **What Core pays Platform in a block is not gated.** It is consensus, like
  everything a block does by itself.

## Flipping a switch

A flip is a masternode vote, `Vote::EmergencySwitchVote { switch, flipped }`,
signed with the evonode's voting key and carried by the ordinary
`MasternodeVote` state transition.

- The vote is free. A vote on a poll is paid from the poll's fund, and a switch
  has none.
- An evonode may change its flip of one switch at most
  `max_emergency_switch_flip_changes_per_evonode` times (4), its first flip
  included. That bounds the free votes.
- A flip cannot be withdrawn while the feature is paused, so the share cannot be
  lowered while the rest of the evonodes are escalating.
- A vote on a switch is exempt from every key type switch. Masternode voting
  keys are `ECDSA_HASH160`, and the switch of that type must not stop the votes
  that escalate it.

```rust
use dash_sdk::platform::emergency_switches::EmergencySwitch;
use dash_sdk::platform::transition::vote::PutVote;

let vote = sdk
    .emergency_switch_vote(EmergencySwitch::StopTransfersToCore, true)
    .await?;
vote.put_to_platform_and_wait_for_response(pro_tx_hash, &voting_key, &sdk, &signer, None)
    .await?;
```

```javascript
await sdk.voting.emergencySwitchVote({
  masternodeProTxHash,
  emergencySwitch: 'stopTransfersToCore',
  flipped: true,
  votingKey,
  signer,
});
```

## When a vote takes effect

Every block advances every switch once, right after the masternode list is
updated and before the block's withdrawal steps and state transitions
(`evaluate_emergency_switches`). A vote cast in block N is counted at the start
of block N+1.

The share is recounted in every block, not only when a vote arrives, so an
evonode that is banned, revived or removed moves it in the block that changes
the list. A shrinking list can reach a share without a new vote.

Where each switch stands is stored in Drive and kept in the platform state, so
the check that refuses a gated transition reads no storage.

Check tx has no block of its own: it reads the last committed block's time and
the statuses that block left, so it is one block behind in both directions. A
pause that has ended is lifted in check tx once a block at or past its end is
committed; a transition refused in that last stretch is accepted when sent
again. A recheck applies the same check, so a transition admitted before a
switch was flipped leaves the mempool once the switch gates it.

## What a client sees

A gated state transition is refused with
`StateTransitionRefusedByEmergencySwitchError` (41400), which names the switch
and, for a pause, the block time it ends at. The refusal is not charged: check
tx gives it, and a block never contains the transition.

When a transition is first sent, check tx reads the switches after it has
checked the transition's structure, nonces and address inputs, and the
signature of the identity key when one signs it. A gated transition that fails
one of those gets that error, not 41400. What is verified later is not reached
while a switch refuses: the proof of a shielded bundle, and an asset lock's
proof with the signature of its one-time key. So a top up with a bad one-time
signature gets 41400 during a pause, and its own error after it. No refusal
here is charged, and none uses an asset lock.

A block reads the switches earlier: before structure, nonces and address
inputs, and after only the signature of the identity key when one signs the
transition. A transition no identity key signs, such as a top up or a spend
from platform addresses, reaches the switches with no signature verified.

Two queries read the switches, both with proofs:

- `getEmergencySwitches`: where each switch stands.
- `getEmergencySwitchFlips`: which evonodes voted on one switch, and how.

```javascript
const switches = await sdk.voting.emergencySwitches();
const core = switches.find((s) => s.emergencySwitch === 'stopTransfersToCore');
if (core.off) {
  // withdrawals to Core are off
} else if (core.paused) {
  // paused at the block that answered, until core.pausedUntilMs
}
```

### A client that picks its own signing key

An identity can hold keys of several types, and the clients that pick the
signing key themselves take the type with the smallest signature first: an
ECDSA key before a post-quantum one, an `ML_DSA_44` key before an `ML_DSA_65`
one. While the switch of that first type refuses, the identity's other keys
still sign, so the shared Rust client code steps past the stopped type:

- `Sdk::stopped_key_types()` gives the key types a switch stops, as far as the
  SDK knows. It reads nothing.
- The SDK does not read the switches before each state transition. It reads
  them, with a proof, when a node refuses the broadcast of a transition with
  41400 for the switch of a key type. What the refusal claims is not used, only
  the proved read. A client that reads the switches itself with
  `Sdk::emergency_switch_snapshot()` gives the SDK the same knowledge.
- A 41400 that arrives in the result the SDK waits for is returned to the caller
  and reads nothing. It takes a switch that flips between check tx and the
  block. The next transition signed with that key type is then refused at its
  broadcast, and the SDK reads the switches after that one.
- From a read on, a key type that is off stays stopped, and a paused one until
  its pause ends, by the block time of the read and the time passed since.
  Check tx decides a pause at the time of the last block, so while no block
  is committed the SDK can count a pause as ended before the nodes do. A
  transition sent then is refused once more.
  Every later broadcast refused by the switch of a key type reads again.
- The rules that pick a key take the stopped types from their caller:
  `update_signing_key` in `rs-sdk` (the key of an identity update, also used by
  the JavaScript SDK) and `usable_signing_key` in `rs-platform-wallet` (every
  key the wallet picks). A key of a stopped type is taken only when no key of
  another type can sign. It is not refused by the client: Platform gives the
  refusal, which names the switch and the end of the pause.

So the first transition signed with a stopped key type is still refused, in
each run of a client that has not read the switches. The refusal is not
charged. The same call made again picks another key when the read that followed
the refused broadcast succeeded and the signer holds another key that may sign
the operation, of a type that is not stopped. When the read failed, the call
may be refused again, and the SDK then reads again. An SDK built with proofs
turned off does not make the read, which is a proved one, so a refusal teaches
it no stopped type. A key the caller names is never replaced.

## Adding a switch

A switch is added in a new protocol version, in code:

1. Append a variant to `EmergencySwitch` in
   `packages/rs-dpp/src/voting/emergency_switch/mod.rs`. A switch is stored and
   voted on by its position, so variants are never reordered or removed.
2. Add a generation of `EmergencySwitch::existing` that lists it, selected by the
   new protocol version's `dpp.voting_versions.emergency_switches`.
3. Say what it gates in `StateTransition::gating_emergency_switches`. If it gates
   something a block does by itself, the way `StopTransfersToCore` gates the
   withdrawal steps, add a generation of that step that reads
   `emergency_switch_blocks_at` from the block's platform state.
4. Nothing to create in storage: a switch's status and flips are entries keyed by
   its id.
5. Test both sides of the gate: the feature works, the feature is refused while
   the switch is paused, and it works again once the pause has ended.

A new identity key type needs its switch in the same change:
`EmergencySwitch::for_key_type` matches every key type and does not compile
until the new one is decided.
