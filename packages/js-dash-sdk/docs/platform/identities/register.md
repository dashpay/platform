**Usage**: `client.platform.identities.register()`    
**Description**: This method will register a new identity for you. 

Parameters: 

| parameters        | type    | required         | Description                                                        |  
|-------------------|---------|------------------| -------------------------------------------------------------------|
| fundingAmount     | number  | no               | Defaults: 10000. Allow to set a funding amount in duffs (satoshis).|

**Example**: `await client.platform.identities.register()`

**Keys**: The identity registers four keys: AUTHENTICATION MASTER (id 0), AUTHENTICATION HIGH (id 1), AUTHENTICATION CRITICAL (id 2) and TRANSFER CRITICAL (id 3). On a network at protocol version 16 or later the MASTER key is an `ML_DSA_65_ECDSA_P384` key and the others are `ML_DSA_65` keys, derived from the wallet's BIP39 seed, so the wallet must be made from a mnemonic or a seed; before it they are `ECDSA_SECP256K1` keys. The keys are made and checked before the asset lock is broadcast, and registrations of one wallet, through any of its accounts, run one after another until each has stored its identity's id, so two of them never take the same identity index. The account is the client's default account when the registration starts, and it funds the whole registration.

**Before funding**: registration is refused, before the asset lock is created, without a `platformProofVerifier` (the identity create's broadcast needs it), and on a network whose protocol version this SDK does not know. That version is the `driveProtocolVersion` option when given; otherwise it is what the network reports through `getStatus`, which no proof backs. Pin `driveProtocolVersion` to register with keys for a version you trust.

**How the identity index is chosen**: the index is the lowest one no identity of the wallet is known at, after an identity discovery pass has completed (a failed pass refuses the registration before anything is funded). Discovery looks each index's master keys up through DAPI, without proofs. A faulty node that falsely answers "not found" can therefore put the new identity, registered with an `ML_DSA_65_ECDSA_P384` master key, on an index that already holds a `secp256k1` one. Both identities stay controlled by the mnemonic. The next honest sync then finds both and reports the index as in conflict, and from then on identity sync and `getUnusedIdentityIndex` (so registration too) refuse until the conflict is resolved by hand.

**Errors after the asset lock is broadcast**: the lock's funds can only be spent with the one-time private key made for it, which is not persisted.

- An error before the network confirms the identity create (broadcasting the asset lock, proving it, building or broadcasting the identity create, or waiting for its result) carries the lock as `error.assetLock`: `{ transaction, privateKey, outputIndex, identityId }`. The property is not enumerable, so a logged error does not print the key. A thrown value that cannot carry it is wrapped in an `Error` whose `cause` it is.
- `error.assetLock` does **not** prove the lock is unspent: the identity create may have reached the network and been accepted (after a timeout, for example). Before reusing the lock, check whether its identity exists with `client.platform.identities.get(error.assetLock.identityId)`. When `identityId` is not set, the identity create was never built; its id is `(await client.platform.identities.utils.createAssetLockProof(transaction, outputIndex)).createIdentifier()`. Only if no identity exists, use the lock to register one (`utils.createAssetLockProof`, `utils.createIdentityCreateTransition`) or to top one up (`utils.createIdentityTopUpTransition`).
- An error after the network confirmed the identity create (fetching the new identity fails, or finds none) carries no `assetLock`: the lock has funded the identity, whose id the wallet has already stored at its identity index.

**Note**: The created identity will be associated to the active account. You might want to know more about how to [change your active account](../../examples/use-different-account.md).  

Returns: Identity.
