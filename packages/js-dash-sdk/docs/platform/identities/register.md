**Usage**: `client.platform.identities.register()`    
**Description**: This method will register a new identity for you. 

Parameters: 

| parameters        | type    | required         | Description                                                        |  
|-------------------|---------|------------------| -------------------------------------------------------------------|
| fundingAmount     | number  | no               | Defaults: 10000. Allow to set a funding amount in duffs (satoshis).|

**Example**: `await client.platform.identities.register()`

**Keys**: The identity registers four keys: AUTHENTICATION MASTER (id 0), AUTHENTICATION HIGH (id 1), AUTHENTICATION CRITICAL (id 2) and TRANSFER CRITICAL (id 3). On a network at protocol version 16 or later they are `ML_DSA_65` keys, derived from the wallet's BIP39 seed, so the wallet must be made from a mnemonic or a seed; before it they are `ECDSA_SECP256K1` keys. The keys are made and checked before the asset lock is broadcast. If the registration fails after the broadcast, the error carries the asset lock and its one-time private key as `error.assetLock` (`{ transaction, privateKey, outputIndex }`), so its funds can still be used.

**Note**: The created identity will be associated to the active account. You might want to know more about how to [change your active account](../../examples/use-different-account.md).  

Returns: Identity.
