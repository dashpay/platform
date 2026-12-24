# Giving Your Users a Username

Paying a name needs only reads. Being paid by name needs three things written to Platform,
once: an identity, a name that points at it, and a profile that publishes where to pay.

Each is a state transition the identity pays for in credits, and the credits come from
Dash locked on the Core chain. A wallet that already holds the user's Dash can do all three
from one screen.

## 1. Create an identity

An identity is created from an asset lock: a Core transaction that locks Dash for Platform,
which credits it to the new identity at 1,000 credits per duff.

1. **Derive the identity's keys.** Every SDK derives the key set of a new identity from the
   wallet's seed and an identity index, so the same seed finds the identity again on
   another device. Use the SDK's set as it is: the wallet's other features, and other
   wallets restoring the same seed, expect exactly these keys.
2. **Build and broadcast the asset lock** from the wallet's Core funds, and wait for its
   InstantSend lock or for a ChainLock.
3. **Submit the identity**, signed with the asset lock's key and the new identity's keys.

| SDK | Keys | Create |
|---|---|---|
| JavaScript | `wallet.newIdentityKeys({ seed, network, identityIndex })`, then `sdk.identities.checkCreateKeys(publicKeys)` | `sdk.identities.create({ identity, assetLockProof, assetLockPrivateKey, signer })`. The wallet builds the asset lock transaction itself |
| Swift | `provisionNewIdentity(withClassicalDashPayKeys:)`, which also picks the identity index | `registerIdentityWithFunding(amountDuffs:accountIndex:identityIndex:identityPubkeys:signer:)` at the provisioned `identityIndex`, which builds the asset lock too |
| Kotlin | `identityRegistration.provisionNewIdentity(...)`, which also picks the identity index | `identityRegistration.registerWithWalletFunding(...)` at the provisioned `identityIndex`, which builds the asset lock too |

**Which identity index.** In the Swift, Kotlin and React Native SDKs the wallet picks it:
`provisionNewIdentity` takes the lowest index that the wallet's identities, its unfinished
funded registrations and the indices other flows of the app are using leave free and that
Platform has no identity at, and holds it so two flows never get the same one. Register the
keys it returns, unchanged, at the index it returns; an invitation claim and an identity
created from the shielded pool do the same. If the app then registers nothing, it gives the
index back with `releaseProvisionedIdentitySlot`, and the next new identity takes it. An index
the app never gives back stays taken until the app restarts. Reuse closes a gap only when the
next identity is created: if six or more attempts run at the same time and only the last
registers, a restore from the seed made before the next new identity stops at the five or more
empty indices below it (the search gives up after five in a row), and finds it only with a
larger gap limit.
The lower-level calls (`prePersistIdentityKeysForRegistration(identityIndex:)` in Swift,
`identityRegistration.newIdentityKeys(...)` in Kotlin) stay for a custom key set and for
resuming at a tracked lock's index.

The JavaScript flow is shown in
[State Transitions](../evo-sdk/state-transitions.md#create-an-identity), and the keys in
[Wallet Utilities](../evo-sdk/wallet-utilities.md#post-quantum-identity-keys).

**How much to lock.** Creating an identity costs more than its minimum balance, because
every key is stored and post-quantum keys are large. For the six keys of a protocol version
16 identity the least an asset lock can hold is 601,351 duffs (about 0.0060 DASH). The
Swift and Kotlin SDKs give the figure for the network they are connected to
(`newIdentityFundingMinimumCredits` in Swift, `fundingMinimumCredits` on the Kotlin key
set); ask for it instead of building in a number. It is in credits, and the registration
calls take duffs: divide by 1,000 and round up. Lock more than the minimum, so the
identity can pay for its name and its profile: the remainder is its balance.

**Which keys.** The key set depends on the network's protocol version:

- At protocol version 15, classical secp256k1 keys: four for the identity itself, and the
  reference wallets add the DashPay pair (`ENCRYPTION` and `DECRYPTION`) that
  [contact requests](contacts.md) use.
- At protocol version 16, six keys: four post-quantum keys for the identity itself and two
  for key exchanges, a post-quantum key exchanges are written to and a small classical key
  (`ECDSA_P384`) that signs them. A new identity can no longer register a classical master key, and the
  wallets leave the DashPay pair out.

The Swift and Kotlin SDKs read the network's version and return the set it takes. The
JavaScript `newIdentityKeys` derives the post-quantum set, which a network takes from
protocol version 16 and refuses before it. Check the keys against the network before
funding the lock (`checkCreateKeys` in JavaScript; the Swift and Kotlin calls check as part
of registering), so a refusal costs nothing.

**If it is interrupted.** An asset lock that was broadcast and not yet used is not lost:
the same lock funds the same identity when the wallet resumes. Keep the lock's outpoint and
its key until the identity exists. The Swift and Kotlin SDKs keep the lock in their store,
but they do not finish the registration on their own: the wallet calls
`resumeIdentityWithAssetLock` (Swift) or `identityRegistration.resumeWithExistingAssetLock`
(Kotlin) with the tracked lock and the identity's keys. Until then the identity does not
exist.

## 2. Register a name

A name is registered by the identity that will hold it, in two steps the SDK makes in one
call: a `preorder` that commits to the name without revealing it, then the `domain`.

| SDK | Call |
|---|---|
| JavaScript | `sdk.dpns.registerName({ label, identity, identityKey, signer })` |
| Swift | `registerDpnsName(identityId:name:signer:maxContestFund:)` |
| Kotlin | `identityRegistration.registerDpnsName(walletHandle, identityId, label, signerHandle, maxContestFund)` |
| Rust | `Sdk::register_dpns_name(input)` |

Pass the label without `.dash`.

### Rules for a label

- 3 to 63 characters: letters, digits and hyphens, starting and ending with a letter or a
  digit, and no two hyphens in a row. `sdk.dpns.isValidUsername(label)` checks it. The
  contract itself would take `alice--bob`; the SDKs refuse it, so offer only what the SDK
  check passes.
- Names compare after normalizing (lowercase, `o` to `0`, `i` and `l` to `1`), so a label
  is taken if any look-alike of it is. `sdk.dpns.isNameAvailable(label)` answers for the
  normalized name.
- A name that was given up for good is tombstoned and cannot be registered again;
  `isNameAvailable` is false for it.

### Contested names

Short, plain names are not given to whoever asks first. A label is **contested** when its
normalized form is 3 to 19 characters long and holds only the letters `a` to `z`, the
digits `0` and `1` and hyphens. `alice` is contested. `alice2024` is not, because of the
`2`, and neither is any label of 20 characters or more.

Registering a contested name does not register it. It enters a contest that masternodes
vote on, and the name goes to the winner when the vote ends. Entering costs a contest fund
on top of the ordinary fee: 0.1 DASH (10,000,000,000 credits), which doubles once a contest
holds 250 contenders and again for every 50 more. `sdk.dpns.isContestedUsername(label)`
tells the two cases apart.

For a wallet's sign-up screen this means:

- Check the label before the user commits, and say which kind it is.
- An uncontested name is the user's as soon as the registration is confirmed. Suggesting
  one (a digit from 2 to 9 anywhere in it is enough) gives a name that works immediately.
- A contested name is a request with a price and a wait. State both, and pass the most the
  user agreed to pay as the contest fund limit (`contestFund` in JavaScript,
  `maxContestFund` in Swift and Kotlin), so a contest that grew cannot charge more.
- An identity can hold several names, so a user can take an uncontested one now and
  contest a short one as well.

## 3. Publish a profile

A profile is one `profile` document per identity in the DashPay contract. It is created
once and replaced afterwards. Every field is optional, and at least one must be present
(see [the fields](usernames-and-profiles.md#fields)).

| SDK | Create | Change |
|---|---|---|
| Swift | `createDashPayProfile(identityId:update:signer:)` | `updateDashPayProfile(identityId:update:signer:)` |
| Kotlin | `dashpay.createOrUpdateProfile(..., doCreate = true, ...)` | The same call with `doCreate = false` |
| Rust | `Sdk::create_profile(&dashpay_contract, owner_id, fields, &signing_key, &signer)` | `Sdk::update_profile(...)` |
| JavaScript | `sdk.documents.create({ document, identityKey, signer })` | `sdk.documents.replace(...)` with the stored revision plus one |

The profile is signed with one of the identity's `AUTHENTICATION` keys of level `HIGH` or
`CRITICAL`.

The JavaScript SDK has no profile helper: a profile is an ordinary document of type
`profile` in the DashPay contract (`Bwr4WHCPz5rFVAD87RqTs3izo4zpzwsEdKPWUT1NS1C7`), with
the address fields given as `Uint8Array`. Documents are written as shown in
[the car sales tutorial](../evo-sdk/tutorials/car-sales.md).

### The addresses to publish

Publish only what the wallet watches. Each address is stored in the byte form the payment
pages describe, not as text:

| To accept | Set | Bytes |
|---|---|---|
| [Public payments](public-payments.md#receive-public-payments) on Core | `corePaymentAddress` | Type byte `0x00` (P2PKH) or `0x01` (P2SH), then the 20-byte hash from the address |
| [Shielded payments](shielded-payments.md#receive-shielded-payments) | `shieldedAddress` | The 43 raw bytes of an Orchard address the wallet scans |
| Platform credits, from protocol version 16 | `postQuantumPlatformPaymentAddress` | Type byte `0x02` or `0x03`, then the 32-byte hash |
| Platform credits, up to protocol version 15 | `platformPaymentAddress` | Type byte `0x00` or `0x01`, then the 20-byte hash |

The Swift and Kotlin SDKs convert an address string for the wallet's network into these
bytes (`paymentAddressBytes`, `DashPayPaymentAddresses.bytes`) and refuse an address of
another network or kind. They also report which fields the connected network accepts
(`dashPayPaymentAddressSupport`, `paymentAddressSupport`): a field the network's DashPay
contract does not have yet is refused.

Rules the network applies to a profile write:

- The type byte of each address must be one the field allows.
- From protocol version 16, `platformPaymentAddress` cannot be set or changed. A profile
  that already holds one may keep it, byte for byte, or drop it. Set
  `postQuantumPlatformPaymentAddress` instead.
- `avatarUrl`, `avatarHash` and `avatarFingerprint` are set together or not at all.

Which addresses to offer is a product choice. A wallet whose users expect privacy publishes
only the shielded address by default and lets the user add a public one. A wallet that
cannot scan the shielded pool publishes a Core address and tells the user that payments to
their name are public.

## After that

- **Show the user their name** with `.dash`, and the identity's balance where it matters:
  later changes to the profile, and contact requests, are paid from it.
- **Top up** when the balance runs low, with another asset lock
  (`sdk.identities.topUp` and its Swift and Kotlin counterparts).
- **Restore.** A wallet restored from its seed finds its identities by the keys the seed
  derives (`sdk.identities.findFromSeed`, and the wallet discovery of the Swift and Kotlin
  SDKs), then reads their names and profiles from Platform. Nothing has to be backed up
  beyond the seed, as long as identity indexes are used in order. The search stops after
  five indexes in a row that hold no identity, so an identity past such a gap is missed. A
  wallet that skips indexes passes a larger `gapLimit` (and `startIndex` to begin
  elsewhere); the Swift and Kotlin discovery calls take the same two settings.
- **Keep the SDK current.** A wallet must run an SDK that reads the network's protocol
  version (see [Protocol versions 15 and 16](overview.md#protocol-versions-15-and-16)).
