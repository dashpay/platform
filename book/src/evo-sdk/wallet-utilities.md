# Wallet Utilities

The Evo SDK exports a standalone `wallet` namespace with offline cryptographic
utilities. These functions do **not** require a connected SDK instance — they
initialise the WASM module on first call and work independently.

```typescript
import { wallet } from '@dashevo/evo-sdk';
```

## Mnemonic management

```typescript
// Generate a new 12-word mnemonic
const mnemonic = await wallet.generateMnemonic();
// "abandon ability able about above absent ..."

// Validate an existing mnemonic
const valid = await wallet.validateMnemonic(mnemonic);

// Convert to seed bytes (with optional passphrase)
const seed = await wallet.mnemonicToSeed(mnemonic, 'optional-passphrase');
```

## Key derivation

### From seed phrase

```typescript
const keyInfo = await wallet.deriveKeyFromSeedPhrase({
  mnemonic,
  network: 'testnet',
  derivationPath: "m/44'/1'/0'/0/0",
});
// keyInfo.privateKeyWif, keyInfo.publicKeyHex, keyInfo.address
```

### From seed with path

```typescript
const seed = await wallet.mnemonicToSeed(mnemonic);
const key = await wallet.deriveKeyFromSeedWithPath({
  seed,
  network: 'testnet',
  path: "m/44'/1'/0'/0/0",
});
```

### Standard derivation paths

The SDK provides helpers for Dash-specific derivation paths:

```typescript
// BIP-44 paths
const bip44 = await wallet.derivationPathBip44Testnet(0, 0, 0);
// "m/44'/1'/0'/0/0"

// DIP-9 Platform paths (identity authentication keys)
const dip9 = await wallet.derivationPathDip9Testnet(0, 0, 0);

// DIP-13 DashPay paths (contact encryption keys)
const dip13 = await wallet.derivationPathDip13Testnet(0);
```

### Extended public key operations

```typescript
// Convert xprv to xpub
const xpub = await wallet.xprvToXpub(xprv);

// Derive child public key
const childPub = await wallet.deriveChildPublicKey(xpub, 0, false);
```

## Post-quantum identity keys

From protocol version 16 Platform takes no new classical (ECDSA) master key, and creates no
identity with one. (An `ECDSA_SECP256K1` key may still be added below MASTER for now.) A new identity registers post-quantum keys instead, derived from
the wallet's BIP39 seed (in the Dash hardened tree, or the Dash P-384 tree for `ECDSA_P384`
keys), the same keys every Dash wallet derives from the same mnemonic.

Each of these functions takes the wallet's secret as either `seed` (the 64 byte BIP39 seed) or
`mnemonic` (with an optional `passphrase`). The SDK wipes its own copies of the secret once used.
It cannot wipe a JavaScript string, so an app that holds the seed should pass the seed, and clear
its own copy when done (`seed.fill(0)`).

```typescript
const seed = await wallet.mnemonicToSeed(mnemonic);

// One key of a post-quantum type at an identity index and key index
const key = await wallet.deriveIdentityKey({
  seed,
  network: 'testnet',
  keyType: 'ml_dsa_65',
  identityIndex: 0,
  keyIndex: 0,
});
// key.privateKey (32 bytes), key.publicKeyData, key.path: "m/9'/1'/5'/0'/5'/0'/0'"

// The six keys a new identity registers at the latest protocol version, and a signer holding
// the private keys of the five that sign
const { publicKeys, signer } = await wallet.newIdentityKeys({
  seed,
  network: 'testnet',
  identityIndex: 0,
});
// publicKeys: AUTHENTICATION MASTER (id 0, ML_DSA_65_ECDSA_P384), AUTHENTICATION HIGH
// (1, ML_DSA_44), AUTHENTICATION CRITICAL (2, ML_DSA_65), TRANSFER CRITICAL (3, ML_DSA_65),
// DECRYPTION MEDIUM (4, ML_KEM_768_ECDH_P384) and AUTHENTICATION MEDIUM (5, ECDSA_P384),
// both bound to the key exchange contract's keyExchange type. Key 4 signs nothing, so the
// signer holds 0-3 and 5. With protocolVersion: 15, the first four keys only.
```

Key types derived from no seed alone (the secp256k1 family, BLS, the script hash) are refused.

The private keys stay in wasm memory, where they are wiped when the object holding them is
freed. `newIdentityKeys` returns an object that holds them and gives a copy of its signer: an
app that must wipe the keys at a given moment (a wallet locking) keeps the object and frees it,
and the signer, then (`keys.free()`, `signer.free()`). A `privateKey` read from a
`DerivedIdentityKey` is the app's copy to clear (`privateKey.fill(0)`). Registering, finding and signing for
these identities is described in [State Transitions](state-transitions.md#create-an-identity).

## Key pair generation

```typescript
// Generate a random key pair
const keyPair = await wallet.generateKeyPair('testnet');
// keyPair.privateKeyWif, keyPair.publicKeyHex, keyPair.address

// Generate multiple key pairs
const pairs = await wallet.generateKeyPairs('testnet', 5);

// Import from WIF
const imported = await wallet.keyPairFromWif('cPrivateKeyWif...');

// Import from hex
const fromHex = await wallet.keyPairFromHex('abcd1234...', 'testnet');
```

## Post-quantum platform addresses

From protocol version 16 Platform credits no new `P2PKH` or `P2SH` platform address. A wallet
receives on post-quantum `P2PQKH` addresses instead: the hash of an `ML_DSA_65` (or other
post-quantum) public key, derived from the wallet's BIP39 seed at
`m/9'/coin_type'/17'/account'/0'/key_type'/index'`, the same addresses every Dash wallet derives
from the same mnemonic. Every level of that path is hardened, so there is no extended public key:
an address is derived from the seed and from nothing less, and a watch-only wallet keeps the
addresses it derived while it had the seed.

The secret is given as `seed` (the 64 byte BIP39 seed) or `mnemonic` (with an optional
`passphrase`). The SDK wipes its own copies of it; it cannot wipe a JavaScript string, so pass the
seed where the app holds it.

```typescript
// The addresses to show, with their keys added to the app's signer
const signer = new PlatformAddressSigner();
const addresses = await wallet.p2pqkhAddresses({
  seed,
  network: 'testnet',
  count: 5,            // at most 100 per call, from startIndex (default 0);
  signer,              // account defaults to 0, keyType to ML_DSA_65
});
addresses.map((address) => address.toBech32m('testnet'));
// ["tdash1qr...", ...]

// Spend. Inputs and outputs total the same; by default the fee comes out of what is left
// on the input address. An entry is a plain object, as here, or a PlatformAddressInput /
// PlatformAddressOutput; its address is a PlatformAddress, a bech32m string or bytes.
await sdk.addresses.transfer({
  inputs: [{ address: addresses[0], amount: 1_000_000n }],
  outputs: [{ address: 'tdash1qr...', amount: 1_000_000n }],
  signer,
});

// One address key, for an app that imports keys itself
const key = await wallet.deriveP2pqkhAddressKey({ seed, network: 'testnet', index: 0 });
signer.addP2pqkhKey('ml_dsa_65', key.privateKey);
```

The signer spends with a witness that carries the public key (about 5.3 KB for `ML_DSA_65`) and
does not ask Platform to store it, which is valid whatever Platform holds for the address. A
signer holds `P2PKH` keys (`addKey`) and `P2PQKH` keys together, for a transition that spends
from both kinds.

## Address utilities

```typescript
// Derive address from public key
const address = await wallet.pubkeyToAddress(pubkeyHex, 'testnet');

// Validate an address for a network
const ok = await wallet.validateAddress('yWhatever...', 'testnet');
```

## Message signing

```typescript
const signature = await wallet.signMessage(
  'Hello Dash Platform',
  privateKeyWif,
);
```

## DashPay contact keys

For a DashPay contact, derive the key of one payment address:

```typescript
const paymentKey = await wallet.deriveDashpayContactKey({
  mnemonic,
  network: 'testnet',
  senderIdentityId: '...',
  receiverIdentityId: '...',
  account: 0,
  addressIndex: 0,
});
```

The returned `address` and keys are payment number `addressIndex` of the
contact, at `m/9'/coin_type'/15'/account'/(sender id)/(receiver id)/(addressIndex)`.
The returned `xpub` is that payment key's and is not the one a
`contactRequest.encryptedPublicKey` carries: the request carries the key one
level up, without `addressIndex`, which
[DashPay Contact Requests](dashpay-contact-requests.md#derive-the-contact-payment-xpub)
derives with `wallet.deriveKeyFromSeedWithExtendedPath`.
