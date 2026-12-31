# Identity Keys Deep Dive

Every identity on Dash Platform is controlled by a set of **identity public keys**.
These keys determine what the identity can do: sign state transitions, encrypt messages,
transfer credits, vote, or prove masternode ownership. The key system is designed around
three axes -- **purpose**, **security level**, and **key type** -- that together define
what a key is for, how sensitive it is, and what cryptographic algorithm it uses.

This chapter covers the full key lifecycle: structure, creation, storage, validation,
rotation, and the GroveDB tree layout that makes lookups efficient.

## Key Structure

An identity public key is represented by `IdentityPublicKeyV0`:

```rust
pub struct IdentityPublicKeyV0 {
    pub id: KeyID,                            // u32, unique within this identity
    pub purpose: Purpose,                      // what the key is used for
    pub security_level: SecurityLevel,         // how sensitive the key is
    pub key_type: KeyType,                     // cryptographic algorithm
    pub read_only: bool,                       // if true, cannot sign state transitions
    pub data: BinaryData,                      // the public key bytes
    pub disabled_at: Option<TimestampMillis>,  // None = active, Some = disabled
    pub contract_bounds: Option<ContractBounds>, // restrict to specific contract
}
```

Each field serves a specific role:

- **`id`** (`KeyID = u32`): Sequential identifier assigned at creation. Key IDs are
  unique within a single identity but not globally. The ID is used to reference the
  key in state transitions and storage.

- **`data`** (`BinaryData`): The raw public key bytes. Size depends on `key_type`:
  33 bytes for ECDSA, 48 bytes for BLS, 20 bytes for hash-based types.

- **`disabled_at`**: When set, the key can no longer be used to sign anything. This
  is a timestamp (milliseconds since epoch), not a boolean, so you know exactly when
  the key was disabled.

- **`read_only`**: A read-only key can verify signatures but cannot be used to sign
  new state transitions. This is enforced at validation time.

## Purpose

The `Purpose` enum defines what a key is authorized to do:

| Purpose | Value | Description |
|---------|-------|-------------|
| `AUTHENTICATION` | 0 | General-purpose signing. Every identity must have at least one MASTER-level authentication key. |
| `ENCRYPTION` | 1 | Encrypt data. Cannot sign documents or state transitions. |
| `DECRYPTION` | 2 | Decrypt data. Cannot sign documents or state transitions. |
| `TRANSFER` | 3 | Sign credit transfers, withdrawals, and token operations. Required at CRITICAL security level. |
| `SYSTEM` | 4 | System operations. Cannot sign documents. |
| `VOTING` | 5 | Cast masternode votes. Cannot sign documents. |
| `OWNER` | 6 | Prove ownership of a masternode or evonode. |

Purposes are grouped by searchability in the storage layer:

- **Searchable**: `AUTHENTICATION`, `TRANSFER`, `VOTING` -- these get indexed in the
  key reference tree so they can be looked up by purpose and security level.
- **Non-searchable**: `ENCRYPTION`, `DECRYPTION`, `SYSTEM`, `OWNER` -- stored but not
  indexed for search.

The practical effect: if a Platform node needs to find "the TRANSFER key for identity X",
it can do a direct tree lookup. But finding "the ENCRYPTION key for identity X" requires
fetching all keys and filtering client-side.

## Security Level

Security levels form a strict hierarchy:

```
MASTER (0)  >  CRITICAL (1)  >  HIGH (2)  >  MEDIUM (3)
  strongest                                    weakest
```

The numeric value is inverted from what you might expect: lower value = stronger
security. This matters because many operations check
`key.security_level().stronger_or_equal_security_than(required_level)`.

### What Security Level Controls

1. **What the key can sign.** A data contract can require that documents be signed
   with at least a certain security level. A key at MEDIUM cannot sign a document that
   requires HIGH or above.

2. **What operations the key can perform.** Some state transitions require specific
   security levels:
   - Adding/disabling other keys requires MASTER
   - Credit transfers require CRITICAL (enforced via the TRANSFER purpose)
   - Document operations accept CRITICAL down to the level each document type
     requires (`signatureSecurityLevelRequirement`, HIGH by default), so MEDIUM only
     where a type asks for it; a batch holding a token transition needs CRITICAL

3. **Which purposes allow which levels.** Not all combinations are valid for
   externally added keys (i.e., keys added via identity create/update transitions):

   | Purpose | Allowed Security Levels |
   |---------|------------------------|
   | AUTHENTICATION | MASTER, CRITICAL, HIGH, MEDIUM |
   | ENCRYPTION | MEDIUM only |
   | DECRYPTION | MEDIUM only |
   | TRANSFER | CRITICAL only |
   | SYSTEM | Not externally addable (platform-managed) |
   | VOTING | Not externally addable (platform-managed) |
   | OWNER | Not externally addable (platform-managed) |

   SYSTEM, VOTING, and OWNER keys are created automatically by the platform
   (e.g., during masternode registration) and cannot be added through state
   transitions. Attempting to add a key with one of these purposes will fail
   validation. Similarly, attempting to create a TRANSFER key at HIGH security
   level will fail because only CRITICAL is allowed for that purpose.

### The Master Key Requirement

Every identity must have exactly one MASTER-level AUTHENTICATION key at creation time.
This key is the identity's root of trust -- it can add new keys, disable other keys,
and perform any operation. Losing access to the master key means losing the ability to
manage the identity's key set.

## Key Type

The `KeyType` enum determines the cryptographic algorithm and key size:

| Key Type | Value | Size | Unique | Description |
|----------|-------|------|--------|-------------|
| `ECDSA_SECP256K1` | 0 | 33 bytes | Yes | Standard Bitcoin/Dash curve. Default. |
| `BLS12_381` | 1 | 48 bytes | Yes | BLS signatures, used by masternodes. |
| `ECDSA_HASH160` | 2 | 20 bytes | No | RIPEMD160(SHA256) of an ECDSA public key. Core address type. |
| `BIP13_SCRIPT_HASH` | 3 | 20 bytes | No | Core script hash. From protocol version 16, the TRANSFER key for a [masternode payout to a script](../architecture/masternode-identities.md#payouts-as-transfer-keys). It cannot sign. |
| `EDDSA_25519_HASH160` | 4 | 20 bytes | No | RIPEMD160(SHA256) of an Ed25519 public key. |
| `ML_DSA_65` | 5 | 1,952 bytes | Yes | ML-DSA-65 (FIPS 204), secure against a quantum computer. From protocol version 16. |
| `ML_KEM_768` | 6 | 1,184 bytes | No | ML-KEM-768 (FIPS 203) encapsulation key, to encrypt to. Signs nothing. From protocol version 16. |
| `ML_KEM_1024` | 7 | 1,568 bytes | No | ML-KEM-1024 (FIPS 203) encapsulation key, to encrypt to. Signs nothing. From protocol version 16. |
| `SLH_DSA_SHA2_128S` | 8 | 32 bytes | Yes | SLH-DSA-SHA2-128s (FIPS 205), hash-based and secure against a quantum computer. From protocol version 16. |
| `ML_DSA_65_HASH256` | 9 | 32 bytes | No | SHA-256 of an ML-DSA-65 public key. From protocol version 16. |
| `ECDSA_P384` | 10 | 49 bytes | Yes | ECDSA on the NIST P-384 curve with SHA-384. Classical. `AUTHENTICATION` only, at `MEDIUM` or with an expiry. From protocol version 16. |
| `ML_DSA_65_ECDSA_P384` | 11 | 2,001 bytes | Yes | ML-DSA-65 and ECDSA P-384 together (RFC 10073); both signatures must verify. Post-quantum. Wherever `ML_DSA_65` is allowed, and at `MASTER`. From protocol version 16. |
| `ML_DSA_44` | 12 | 1,312 bytes | Yes | ML-DSA-44 (FIPS 204), the smaller parameter set beside `ML_DSA_65`. Post-quantum. Wherever `ML_DSA_65` is allowed. From protocol version 16. |
| `ML_KEM_768_ECDH_P384` | 13 | 1,233 bytes | No | ML-KEM-768 and ECDH on P-384 together (`id-MLKEM768-ECDH-P384-SHA3-256`), to encrypt to. Post-quantum. Signs nothing. From protocol version 16. |
| `ML_DSA_65_ECDSA_P384_HASH256` | 14 | 32 bytes | No | SHA-256 of an `ML_DSA_65_ECDSA_P384` public key. Post-quantum. Wherever `ML_DSA_65` is allowed, and at `MASTER`. From protocol version 16. |

An `ML_DSA_65` key trades size for security against a quantum computer: its public key is
1,952 bytes and each of its signatures is 3,309 bytes, against 33 and 65 bytes for
`ECDSA_SECP256K1`. Its private key is the 32 byte seed the key pair is expanded from, and a
signature is over the signable bytes themselves with the empty context string, in the
deterministic variant of the scheme. A transition that registers one is not active before
protocol version 16. It signs and cannot encrypt, so it is registered for `AUTHENTICATION` or
`TRANSFER`; one registered for `ENCRYPTION` or `DECRYPTION` is refused with
`IdentityPublicKeyTypeNotAllowedForPurposeError` (10540). The evonodes can pause or turn off
the key type alone with its emergency switch, `KeyTypeMlDsa65`. It may be added at every security
level but `MASTER` ([Which key types a new master key may
have](#which-key-types-a-new-master-key-may-have)). An identity is only protected against a
quantum computer once every key that can change its keys or move its funds is post-quantum, the
master key included.

`ML_KEM_768` and `ML_KEM_1024` are the keys to encrypt to: the key encapsulation mechanisms
ML-KEM-768 and ML-KEM-1024 of FIPS 203. The key data is the encapsulation key, and the private
key is the 64 byte seed the key pair is expanded from, twice the size of every other private
key. Anyone holding the encapsulation key can make a 32 byte secret and a ciphertext
(1,088 bytes for `ML_KEM_768`, 1,568 for `ML_KEM_1024`) that only the holder of the seed can
turn back into that secret; the secret then keys a symmetric cipher. `dpp::util::ml_kem` has
the one implementation: `encapsulate`, `decapsulate`, `encapsulation_key_from_seed` and
`validate_encapsulation_key`.

- They are registered for `ENCRYPTION` or `DECRYPTION` only. Any other purpose is refused with
  `IdentityPublicKeyTypeNotAllowedForPurposeError` (10540).
- The key data must pass the encapsulation key check of FIPS 203 section 7.2: the right size,
  and every coefficient below the modulus. Otherwise the key is refused with
  `InvalidIdentityPublicKeyDataError` (10511).
- They sign nothing. A state transition cannot be signed with one
  (`InvalidIdentityPublicKeyTypeError`, 20001), and a key is added without a proof of
  possession: its signature must be empty (`SignatureShouldNotBePresentError`, 20008).
- They are not unique. Registering a key does not show that the identity holds its private key,
  so several identities may register the same one. An application that encrypts to an identity
  must bind the identities into what it derives from the shared secret, and must not read a
  registered key as proof of who can decrypt.
- A transition that registers one is not active before protocol version 16.
- The evonodes can stop new registrations of either type with its emergency switch,
  `KeyTypeMlKem768` or `KeyTypeMlKem1024`.

An `ML_KEM_768_ECDH_P384` key is a hybrid key to encrypt to: an ML-KEM-768 key and a P-384 key
used together, the composite key encapsulation mechanism `id-MLKEM768-ECDH-P384-SHA3-256` of
the IETF Composite ML-KEM specification
([draft-ietf-lamps-pq-composite-kem](https://datatracker.ietf.org/doc/draft-ietf-lamps-pq-composite-kem/)).
Whoever encapsulates to it makes an ML-KEM-768 shared secret and an ephemeral P-384 key
exchange, and hashes both into one 32 byte secret,
`SHA3-256(mlkemSS || tradSS || tradCT || tradPK || "MLKEM768-P384")`, so the secret stays
hidden while either scheme holds. Every part is at security category 3, as `ML_DSA_65` and
`ML_DSA_65_ECDSA_P384` are.

- The key data is 1,233 bytes: the 1,184 byte ML-KEM-768 encapsulation key, then the 49 byte
  compressed P-384 point. A ciphertext is 1,137 bytes: the 1,088 byte ML-KEM-768 ciphertext,
  then the 49 byte compressed ephemeral point. The private key is 112 bytes: the 64 byte
  ML-KEM seed, then the 48 byte P-384 scalar.
- The specification writes its P-384 points uncompressed. This encoding differs only there, as
  that of an `ML_DSA_65_ECDSA_P384` key does: the points enter the hash uncompressed, so the
  shared secret is the specified one, and a key or a ciphertext converts to and from the
  specification's with public operations.
- It is one key type, not an `ML_KEM_768` key beside an `ECDSA_P384` key: the specification
  forbids using either half by itself or in another key. A wallet derives both halves for this
  key type alone, in the hardened tree under the number 13.
- It is held to the rules of an ML-KEM key above: `ENCRYPTION` or `DECRYPTION` only, no proof
  of possession, not unique, and never a signing key. Its data must be an encapsulation key:
  the first half must pass the check of FIPS 203 section 7.2 and the second must be a
  compressed point of the curve, or the key is refused with
  `InvalidIdentityPublicKeyDataError` (10511).
- It is a post-quantum key, so a new identity may add one (see
  [No new classical keys](#no-new-classical-keys-from-protocol-version-16)).
- Adding one checks no signature and is charged none. It pays for the bytes it stores and for
  the hash it is found by, 106,000 credits.
- The evonodes can stop new registrations with its emergency switch,
  `KeyTypeMlKem768EcdhP384`. The switches of `ML_KEM_768` and `ECDSA_P384` do not reach it.

`dpp::util::ml_kem_768_ecdh_p384` has the one implementation: `encapsulate`, `decapsulate`,
`encapsulation_key_from_private_key` and `validate_encapsulation_key`.

Platform stores and validates these keys. No system contract encrypts to them yet: DashPay
still uses `ECDSA_SECP256K1` keys.

An `SLH_DSA_SHA2_128S` key is the second post-quantum signing type. SLH-DSA-SHA2-128s
(FIPS 205) rests on SHA-256 alone, so it stays sound if the lattice problems `ML_DSA_65`
depends on are broken. Its public key is 32 bytes and each of its signatures is 7,856 bytes.
Checking one is fast and making one is slow: about 75 milliseconds on an Apple M5 processor,
and about 320 with its SHA-256 instructions left unused. It suits the master key and other
keys that sign seldom, and is a poor choice for a key that signs documents all day. Its
private key is a 32 byte seed: HKDF-SHA256 with no salt and the info `SLH-DSA-SHA2-128s`
expands it into the 48 bytes `SK.seed || SK.prf || PK.seed` the key pair is generated from.
The seed must be a secret of its own, fresh random bytes or a key the wallet derives for this
purpose alone. A seed that is also the private key of an ECDSA key falls with that key, so
it gives no protection against a quantum computer. A signature is over the signable bytes
themselves, in the pure scheme with the empty context string and the deterministic variant,
the same choices `ML_DSA_65` makes.
It follows the rules of `ML_DSA_65`: active from protocol version 16, registered for
`AUTHENTICATION` or `TRANSFER` and refused for `ENCRYPTION` and `DECRYPTION` (10540), with
its own emergency switch, `KeyTypeSlhDsaSha2128s`. Unlike an `ML_DSA_65` key it may be added at
`MASTER`.

From protocol version 16 an identity transition is at most 65,535 bytes. It has room for
more signatures of this type than it may add keys. An
identity create registers up to six keys of the type, and an update signed with an
`SLH_DSA_SHA2_128S` key adds up to six more, about 55,300 bytes with its own signature. A
transition past the limit is refused without a fee (`StateTransitionMaxSizeExceededError`,
10602). Through protocol version 15 the limit is 20,480 bytes.

An `ML_DSA_65_HASH256` key is the same key pair stored as a hash: the identity holds the 32
byte SHA-256 of the encoded public key instead of its 1,952 bytes, which suits a key that
seldom signs. The hash is the plain SHA-256 of the key, with no prefix or tag, so any SHA-256
tool gives it. The hash is 32 bytes and not the 20 of the `HASH160` key types, which would
leave about 80 bits against a collision.

An ML-DSA public key cannot be recovered from a signature the way an ECDSA key can, so a
transition signed with an `ML_DSA_65_HASH256` key carries the key: its signature field is the
1,952 byte public key followed by the 3,309 byte signature, 5,261 bytes. Platform hashes the
key, compares the hash with the stored one, and then verifies the signature with the scheme
an `ML_DSA_65` key uses. A signature field of any other size, a key with another hash and
a signature that does not verify are all refused with
`InvalidStateTransitionSignatureError` (20002). The key is on the chain from its first
signature on, so the hash saves space and keeps the key private only until then.

The signature is made under a context string of its own (the `ctx` of FIPS 204), the bytes of
`ML_DSA_65_HASH256`, where an `ML_DSA_65` key signs under the empty one. An identity may hold
the same key pair in both forms, each with its own security level, budget and expiry, and a
transition does not sign the id of the key that signed it. The context string is what keeps a
signature with the form it was made for: the full key's signature behind the public key is
not a signature of the hashed key, and the hashed key's signature without the public key is
not one of the full key. A signer for this key type has to pass that context string.

Like the other hash key types it is not unique to an identity and is registered without a
proof of possession: a key of the type that carries a signature when it is added is refused
with `SignatureShouldNotBePresentError`. Adding one therefore checks no signature and is not
charged for one, while a signature made with the key is charged 105,000 credits. It is held
to the purposes of the key it is the hash of, so it is refused for `ENCRYPTION` and
`DECRYPTION` as well, and it has its own emergency switch, `KeyTypeMlDsa65Hash256`. A transition signed this way is 1,952 bytes larger than one
signed with the full key. Those bytes count toward the transition limit of 112,000 bytes for
contract creates and updates and 65,535 for other transitions.
An identity update signed either way still has room for the six `ML_DSA_65` keys one update
may add.

An `ECDSA_P384` key is a classical key on a larger curve than `ECDSA_SECP256K1`: ECDSA on the
NIST P-384 curve (secp384r1) with SHA-384, as FIPS 186-5 pairs them. A quantum computer
breaks it as it breaks every elliptic curve key, so it is no post-quantum key; it is a small
key (49 bytes, a 96 byte signature) for uses where a post-quantum signature is too large. Its
public key is the compressed point, `0x02` or `0x03` and the 48 byte x coordinate; any other
encoding, and 49 bytes that are no point of the curve, are refused with
`InvalidIdentityPublicKeyDataError` (10511). Its private key is the 48 byte scalar, so it does
not fit the 32 byte private key of the other types. A signature is `r || s`, 48 bytes each,
over the SHA-384 of the signable bytes with nothing added, so any P-384 signer, a hardware one
included, gives it; signing is deterministic (RFC 6979). `s` must be in the lower half of its
range, as for an `ECDSA_HASH160` signature from protocol version 15, so a signature has one
encoding: the other form is refused with `InvalidStateTransitionSignatureError` (20002), and as
a proof of possession with `BasicECDSAP384Error` (20021).

By itself an `ECDSA_P384` key is allowed in two places, both for `AUTHENTICATION`:

- at the `MEDIUM` security level, with or without limits. The key that signs an identity's
  [key exchanges](../dashpay/contacts.md) is one, bound to the key exchange contract's
  `keyExchange` type;
- as a temporary key above `MEDIUM`: a key with an expiry (`expires_at`), at `HIGH` or
  `CRITICAL`. A `MASTER` key may not have an expiry, so a P-384 master key is never allowed.
  A budget alone does not make a key temporary, as it does not bound how long the key can be
  attacked. A temporary key lasts at most 14 days and carries a budget of at most 10 Dash
  ([Temporary classical keys](../data-model/key-limits.md#temporary-classical-keys)).

A key at `HIGH` or `CRITICAL` without an expiry, or at `MASTER`, is refused with
`ClassicalIdentityPublicKeyNotAllowedError` (10541); one registered for any purpose but
`AUTHENTICATION` with `IdentityPublicKeyTypeNotAllowedForPurposeError` (10540). Like the other
keys that sign, it is unique to an identity, is found by `RIPEMD160(SHA256(pubkey))`, and is
added with a proof of possession. Checking one signature costs 400,000 credits: on the machine
that measured it a check took about 390 microseconds, against 16 for `ECDSA_SECP256K1` and 97
for `ML_DSA_65`. The key type has its own emergency switch, `KeyTypeEcdsaP384`.

An `ML_DSA_65_ECDSA_P384` key is an `ML_DSA_65` key and an `ECDSA_P384` key used together, the
composite `id-MLDSA65-ECDSA-P384-SHA512` of RFC 10073. A signature verifies only if both halves
do, so the key holds while either scheme holds: against a quantum computer through its ML-DSA-65
half, and against a flaw found in ML-DSA through its P-384 half. Its public key is 2,001 bytes,
the 1,952 byte ML-DSA-65 key followed by the compressed P-384 point; a P-384 half that is no
compressed point of the curve, and data of another size, are refused with
`InvalidIdentityPublicKeyDataError` (10511). Its private key is 80 bytes, the 32 byte ML-DSA-65
seed followed by the 48 byte P-384 scalar. A signature is 3,405 bytes, the ML-DSA-65 signature
followed by the P-384 `r || s` with the lower `s`. Both halves sign the RFC's message
representative, `M' = Prefix || Label || len(ctx) || ctx || SHA-512(signable bytes)`, with an
empty context: ML-DSA-65 under the label as its context, P-384 over the SHA-384 of `M'`. The
encoding differs from the RFC's only in the P-384 half, where the RFC uses an uncompressed point
and a DER signature. A proof of possession that does not verify, in either half, is refused with
`BasicMLDSAECDSAP384Error` (20022).

It is a post-quantum key and is allowed for every purpose and security level a key that signs
may have, but not for `ENCRYPTION` or `DECRYPTION`. It is one of the types a new `MASTER` key
may have ([Which key types a new master key may have](#which-key-types-a-new-master-key-may-have)),
and the one the wallets register. Like the other keys that sign, it is unique to an identity, is found by
`RIPEMD160(SHA256(pubkey))`, and is added with a proof of possession. Checking one signature
costs 500,000 credits, the sum of the `ML_DSA_65` and `ECDSA_P384` entries: on the machine that
measured it a check took about 437 microseconds. The key type has its own emergency switch,
`KeyTypeMlDsa65EcdsaP384`; the switches of `ML_DSA_65` and `ECDSA_P384` do not reach it.

An `ML_DSA_65_ECDSA_P384_HASH256` key is the hashed form of that composite key, as an
`ML_DSA_65_HASH256` key is of an `ML_DSA_65` key, and follows the same rules:

- The identity holds the 32 byte SHA-256 of the 2,001 byte public key, with no prefix or tag.
  Data of another size is refused with `InvalidIdentityPublicKeyDataError` (10511). The private
  key is the 80 bytes of the composite key.
- A transition signed with one carries the public key: the signature field is the 2,001 byte key
  followed by the 3,405 byte signature, 5,406 bytes. Platform checks the size, then the hash of
  the carried key, then both halves of the signature. Anything else is refused with
  `InvalidStateTransitionSignatureError` (20002).
- The signature is made under a context string of its own, the bytes of
  `ML_DSA_65_ECDSA_P384_HASH256`, as the `ctx` of the composite, so it binds both halves. An
  identity may hold a key pair in both forms, and a signature made for one is not one of the
  other. A signer for this key type has to pass that context string.
- It is not unique to an identity and is registered without a proof of possession; one that
  carries a signature is refused with `SignatureShouldNotBePresentError` (20008).
- It is post-quantum and allowed wherever the composite key is, a `MASTER` key included, but not
  for `ENCRYPTION` or `DECRYPTION` (10540).
- Its emergency switch is `KeyTypeMlDsa65EcdsaP384Hash256`; those of the full composite key and
  of `ML_DSA_65_HASH256` do not reach it.
- A platform address does not take one: an address is a hash of a key already.

Checking one signature costs 505,000 credits, the 500,000 of the composite and one SHA-256 over
the carried key. Registering the hash stores far less than the full key and checks no proof of
possession, while every signature carries 2,001 bytes more, so it suits a key that seldom signs.

The wallets derive a key of this type from the recovery phrase, in a branch of its own (`14'`), so
it is never the key pair of an `ML_DSA_65_ECDSA_P384` key. A new identity still registers the full
composite key as its master key: that key is unique, so nobody else can register it. Anyone may
register the hash of a key, so an identity found by a hash is taken for the wallet's only when the
recovery phrase gives every key that can sign for it.

An `ML_DSA_44` key is the smaller parameter set of the same scheme as `ML_DSA_65`: ML-DSA-44
of FIPS 204, at security category 2 where ML-DSA-65 is at category 3. Its public key is 1,312
bytes and each of its signatures is 2,420 bytes, against 1,952 and 3,309, so it suits a key
whose signatures have to be small. Its private key is the 32 byte seed the key pair is expanded
from, and a signature is over the signable bytes themselves with the empty context string, in
the deterministic variant: the choices `ML_DSA_65` makes. One seed gives a key pair of each
parameter set. The two are different keys, and a signature by one does not verify under the
other, so a seed used for both types does not let a signature move between them. A wallet
derives the two under different branches of the hardened tree in any case (`12'` and `5'`).

It follows the rules of `ML_DSA_65`: active from protocol version 16, allowed for every purpose
a key that signs may have, a `VOTING` key included, at every security level but `MASTER`
(10543), and refused for `ENCRYPTION` and `DECRYPTION` (10540). Key data of another size is refused with
`InvalidIdentityPublicKeyDataError` (10511). Like the other keys that sign, it is unique to an
identity, is found by `RIPEMD160(SHA256(pubkey))`, and is added with a proof of possession; one
that does not verify is refused with `BasicMLDSA44Error` (20023). Checking one signature costs
60,000 credits: on the machine that measured it a check took about 63 microseconds, against 109
for `ML_DSA_65`. The key type has its own emergency switch, `KeyTypeMlDsa44`; the switch of
`ML_DSA_65` does not reach it. A platform address does not take a key of the type: the ML-DSA
parameter set of addresses is ML-DSA-65.

Some selectors take the key types in the order of `KeyType::PRIVATE_KEY_SIGNING_TYPES`, the
smallest signature first. Examples are the wallet's choice of the key that signs a document
batch or a contract transition, and the choice of the key that signs an identity update when
the caller names none (the Rust SDK's and the wallet's). The order decides between keys that
are otherwise equal: the wallet takes every key without limits before any key with a budget or
an expiry, and applies the order inside each of those two groups. So an identity with an
eligible `ML_DSA_44` key and an eligible `ML_DSA_65` key, both without limits, signs with the
`ML_DSA_44` one, and an `ML_DSA_65` key without limits is taken before an `ML_DSA_44` key with
an expiry. Other selectors do not follow that order: a credit transfer sent through the Rust
SDK without naming a key, for one, takes the first matching key by key id, whatever its type.

The selectors that follow the order, and the wallet's choice of a credit and of a token key,
put the keys of a type an emergency switch stops after every other key, so while a type is
paused or off an identity that also holds a key of another type signs with that one. They
learn of a stopped type from the SDK, which reads the switches once a node has refused the
broadcast of a transition by one, so the first transition signed with a stopped type is still
refused; see
[A client that picks its own signing key](../architecture/emergency-switches.md#a-client-that-picks-its-own-signing-key).
A selector that does not follow the order does not look at the switches. A caller that needs
a certain key, or has to avoid one, names the key.

### No new classical keys from protocol version 16

From protocol version 16 a key of a classical type, one a quantum computer breaks
(`ECDSA_SECP256K1`, `BLS12_381`, `ECDSA_HASH160`, `BIP13_SCRIPT_HASH`, `EDDSA_25519_HASH160`
and `ECDSA_P384`), can no longer be added to an identity, and a new identity cannot be
registered with one, outside the exceptions below. Keys already registered keep working: they
sign and are read as before.
Every transition that carries keys in creation is held to the rule: identity create, identity
create from addresses, identity create from the shielded pool, and identity update. A refused
key is `ClassicalIdentityPublicKeyNotAllowedError` (10541). It is unpaid in an identity update
and in an identity create from the shielded pool, which is refused before any note is spent, and
charged to the asset lock or the input addresses in the other two kinds of identity create, as
every key structure failure there is.

Three kinds of classical key may still be added:

- an `ECDSA_SECP256K1` key. It is the key type of every identity registered before protocol
  version 16, and the move to post-quantum keys is a transition, not a cut: for now such a key
  may still be added for every purpose and at every security level that protocol version 15
  took one at, `MASTER` included, with or without an expiry (which no `MASTER` key may carry),
  to an existing identity and to a new one. An application built for protocol version 15, which
  registers an `ECDSA_SECP256K1` master key with `ECDSA_SECP256K1` keys below it, therefore
  still creates identities. DashPay contact requests use one for `ENCRYPTION` and `DECRYPTION`
  in their key exchange. A later protocol version ends this, so a wallet registers post-quantum
  keys by default and offers this type after them;
- a temporary key: an `ECDSA_P384` key above `MEDIUM` with an expiry, which only an
  `AUTHENTICATION` key below `MASTER` may carry. It expires at most 14 days after the block
  that adds it and carries a total budget of at most 10 Dash
  ([Temporary classical keys](../data-model/key-limits.md#temporary-classical-keys)): without
  a budget, or with a larger one, it is refused with `TemporaryIdentityPublicKeyBudgetError`
  (10542), and with a later expiry with `TemporaryIdentityPublicKeyLimitExceededError` (40223).
  An identity created from the shielded pool cannot register a key with limits at all, so it
  cannot register a temporary key either. An `ECDSA_SECP256K1` key with an expiry is not a
  temporary key, since it may be added without one, and neither bound holds it;
- an `ECDSA_P384` key at the `MEDIUM` security level.

The transfer keys of a new identity are post-quantum or `ECDSA_SECP256K1` keys, so a withdrawal
names its output script: one without takes its address from an `ECDSA_HASH160` or
`BIP13_SCRIPT_HASH` transfer key, which a new identity cannot have. The system writes
[masternode identity keys](../architecture/masternode-identities.md) from Core's masternode
list, outside identity creation transitions. From protocol version 16 it writes a masternode
payout to a script as a `BIP13_SCRIPT_HASH` TRANSFER key.

### Which key types a new master key may have

A master key can replace every key of its identity, itself included, so from protocol version 16
a post-quantum key added at `MASTER` is held to more than the others. It must be of a type that
holds even if the lattice problem ML-DSA rests on is broken:

- `ML_DSA_65_ECDSA_P384`, which falls only when both of its halves do. The wallets and the SDKs
  register this type;
- `ML_DSA_65_ECDSA_P384_HASH256`, the hash of such a key;
- `SLH_DSA_SHA2_128S`, which rests on its hash function alone.

One classical type is taken as well, for the transition: `ECDSA_SECP256K1`, the master key type
the wallets registered before protocol version 16 and the one older applications still register.
(Before 16 the protocol took a master key of any key type; this is the wallets' choice, not a
rule of those versions.) A quantum computer breaks such a key, so a wallet does not register one
on a new identity, and a later protocol version stops taking it.

A key of another post-quantum type that signs, `ML_DSA_65`, `ML_DSA_65_HASH256` or `ML_DSA_44`,
is refused at `MASTER` with `IdentityPublicKeyTypeNotAllowedForMasterError` (10543) and may still
be added at every other security level. Those types are new with protocol version 16, so nothing
built before depends on one as a master key. A key of another classical type at `MASTER` keeps
its own error (10541), and a key to encrypt to is refused for its purpose (10540). The refusal is charged as that of a
classical key is: not at all in an identity update and in an identity create from the shielded
pool, and to the asset lock or the input addresses in the other two kinds of identity create.

The rule is about keys being added, in the same four transitions. A master key already on an
identity keeps working, whatever its type: it signs, and it can sign the update that replaces it
with one of an allowed type. A development network may hold identities registered with an
`ML_DSA_65`, `ML_DSA_65_HASH256` or `ML_DSA_44` master key before the rule existed. A search from
the recovery phrase does not look for those types, so it does not find such an identity. Replacing
the master key does not change that: the search asks by the key with id 0, and the replacement has
another id.

A wallet asks `IdentityPublicKeyInCreation::key_type_may_be_added` whether a type may be added at
a security level, and does not keep a list of its own.

### Unique vs Non-Unique Keys

This distinction is critical for understanding how keys are stored and enforced:

- **Unique key types** (ECDSA_SECP256K1, BLS12_381, ML_DSA_65, SLH_DSA_SHA2_128S, ECDSA_P384, ML_DSA_65_ECDSA_P384, ML_DSA_44): The full public key is stored, and
  Platform enforces that no two identities can register the same public key. This is
  checked in both the unique and non-unique hash tables during insertion. If identity A
  registers an ECDSA key, identity B cannot register the same key bytes.

- **Non-unique key types** (ECDSA_HASH160, BIP13_SCRIPT_HASH, EDDSA_25519_HASH160,
  ML_DSA_65_HASH256, ML_DSA_65_ECDSA_P384_HASH256):
  Only a hash is stored, of 20 bytes, or of 32 for the two HASH256 types. Multiple identities can share the same hash. This
  makes sense for address-based key types where the same Dash address might legitimately
  be associated with multiple identities (e.g., through asset lock transactions).
  `ML_KEM_768`, `ML_KEM_1024` and `ML_KEM_768_ECDH_P384` are non-unique too, for another
  reason: the full key is stored, but a key that cannot sign gives no proof of possession, so a unique type would
  let anyone register somebody else's public key first and keep its owner out.

### Core Address Key Types

`ECDSA_HASH160` and `BIP13_SCRIPT_HASH` are specifically for linking Platform identities
to Layer 1 (Core) Dash addresses. They store the same 20-byte hash used in Core
addresses, enabling cross-layer identity verification without revealing the full public
key.

## Contract Bounds

A key can optionally be restricted to one data contract, one document type of a
contract, or every member of a contract group:

```rust
pub enum ContractBounds {
    /// Key can only be used within a specific contract
    SingleContract { id: Identifier },

    /// Key can only be used within a specific contract and document type
    SingleContractDocumentType {
        id: Identifier,
        document_type_name: String,
    },

    /// Key can only be used within the members of a contract group (protocol version 14)
    ContractGroup { id: Identifier },
}
```

What the bounds mean depends on the key's purpose:

- ENCRYPTION and DECRYPTION keys: a hint to clients about which contract the key serves.
  The bound contract, or document type, must opt in with
  `requiresIdentityEncryptionBoundedKey` or `requiresIdentityDecryptionBoundedKey`, which
  also fixes the storage rule (unique, multiple, or multiple with a pointer to the latest).
  These keys cannot be bound to a group.
- AUTHENTICATION keys (protocol version 14): a restriction consensus enforces. The key
  may sign only batch transitions, and every member must be inside the bounds: on the
  bound contract, of the bound document type, or, for a group bound, a member of the
  group (the whole contract, the document type, or the token). Any contract or group may
  be bound, the key cannot be MASTER, and a member outside the bounds is a paid failure.
  From protocol version 17 the key also signs [calls](../smart-contracts/calling.md) of a bound
  contract, though none for a document type.

See `docs/protocol/contract-bound-authentication-keys.md` for the exact rules and errors.

This enables fine-grained delegation: an identity owner can create a key that is only
allowed to interact with one specific dApp, or with one project's set of contracts,
limiting exposure if that key is compromised.

## Budget and Expiry

Bounds limit where a key may act. From protocol version 14 an AUTHENTICATION key below the
MASTER level can also be limited in how much it may spend and for how long it may sign. The
limits live on the version 1 key, `IdentityPublicKeyV1`, which is the version 0 key followed by
two optional fields:

```rust
pub struct IdentityPublicKeyV1 {
    // ... the IdentityPublicKeyV0 fields, in the same order ...
    pub total_budget: Option<Credits>,        // total credits the key may take from the identity
    pub expires_at: Option<TimestampMillis>,  // block time from which the key no longer signs
}
```

Version 0 keys are untouched: keys already in state decode as before and a key without limits
is still written as version 0. Read the limits through `IdentityPublicKeyGettersV1`
(`total_budget()`, `expires_at()`, `is_expired_at(time_ms)`, `has_limits()`), which answers `None` for
a version 0 key, and turn a key into a limited one with `IdentityPublicKey::with_limits`.

- **`total_budget`** caps everything state transitions signed with the key take from the identity:
  fees (net of the storage refunds the same transition returns) and credits moved out, such as
  a document purchase price. What is left is tracked by Drive next to the key and only goes
  down. Before a transition runs, everything but the metered processing fee must fit in what is
  left; that processing fee may take the key over its budget once, after which the key can no
  longer sign. This is the rule identity balances follow (storage must be covered, processing
  may leave a debt), applied to the key.
- **`expires_at`** is compared with the time of the block the transition executes in. The key
  signs at `expires_at - 1` and not at `expires_at`. A key cannot be registered already expired.

The limits are part of the signable bytes of the transition that registers the key and cannot
be changed afterwards. An identity created from the shielded pool is the exception: it has no
identity signature and its sighash does not cover the limits, so a key that carries a budget or
an expiry is refused there and has to be added with an identity update (a version 1 key without
limits is accepted). Refusals for a spent, exceeded or expired key leave the transition
unpaid, like an identity that cannot afford its fee. [Key Budgets and Expiry](../data-model/key-limits.md) explains the design: the budget rule, where
each check runs in the validation pipeline, and how Drive keeps the running total. The rules
and error codes as a reference are in `docs/protocol/authentication-key-limits.md`.

## Storage in GroveDB

Identity keys are stored across multiple trees in GroveDB for efficient access patterns.

### Identity-Level Trees

Each identity has its own subtree under the root `Identities` tree:

```
Identities [RootTree::Identities]
└── {identity_id (32 bytes)}
    ├── IdentityTreeKeys [128]
    │   └── {key_id (varint)} → serialized IdentityPublicKey
    │
    ├── IdentityTreeKeyReferences [160]
    │   ├── AUTHENTICATION [0]
    │   │   ├── MASTER [0]
    │   │   │   └── {key_id} → reference to IdentityTreeKeys
    │   │   ├── CRITICAL [1]
    │   │   │   └── ...
    │   │   ├── HIGH [2]
    │   │   │   └── ...
    │   │   └── MEDIUM [3]    ← pre-created at identity creation
    │   │       └── ...
    │   ├── TRANSFER [3]
    │   │   └── {key_id} → reference
    │   └── VOTING [5]
    │       └── {key_id} → reference
    │
    ├── IdentityTreeRevision [192]
    ├── IdentityTreeNonce [64]
    ├── IdentityContractInfo [32]
    └── IdentityTreeKeyBudgets [224]    ← created with the first budgeted key
        └── {key_id (varint)} → remaining budget (u64, 8 bytes big endian)
```

**IdentityTreeKeys** stores the actual serialized key data, keyed by the key ID
encoded as a varint.

**IdentityTreeKeyReferences** provides a searchable index organized by purpose and
(for AUTHENTICATION) security level. Each entry is a GroveDB reference pointing back
to the actual key in IdentityTreeKeys.

The MEDIUM security level subtree under AUTHENTICATION is pre-created during identity
initialization, even if no MEDIUM keys exist yet. Other security level subtrees are
created on-demand when a key with that level is first added.

**IdentityTreeKeyBudgets** holds what is left of the budget of each budgeted key. The key
itself is immutable, so the running value lives here. It is fixed width so that spending from a
budget replaces the value without changing what is stored, which lets the deduction be applied
outside of the fee, like the balance change it accompanies.

### Global Key Hash Tables

Two root-level trees provide reverse lookups from key hashes to identity IDs:

```
UniquePublicKeyHashesToIdentities [24]
└── {key_hash (20 bytes)} → identity_id (32 bytes)

NonUniquePublicKeyKeyHashesToIdentities [8]
└── {key_hash (20 bytes)}
    └── {identity_id (32 bytes)} → empty item
```

The **unique** table is a flat mapping: one hash to one identity. Insertion fails if
the hash already exists in either table.

The **non-unique** table uses a nested structure: each key hash has a subtree containing
identity IDs as keys. This allows multiple identities to share the same key hash.

It also finds a [masternode identity](../architecture/masternode-identities.md) by a key. From
protocol version 16 an owner or operator identity is listed under the hashes of its `OWNER` and
`TRANSFER` keys from its creation, and the first block of that version adds the missing entries of
the masternodes then in the list. Before, such an identity was listed only under the keys it got
later. A hash an identity holds as a unique key is left out, since a hash is never in both tables.

### Key Hash Computation

All key types are hashed to 20 bytes for storage in the hash tables:

- **ECDSA_SECP256K1** (33 bytes): `RIPEMD160(SHA256(pubkey))`
- **BLS12_381** (48 bytes): `RIPEMD160(SHA256(pubkey))`
- **ML_DSA_65** (1,952 bytes): `RIPEMD160(SHA256(pubkey))`
- **ML_KEM_768** (1,184 bytes) and **ML_KEM_1024** (1,568 bytes): `RIPEMD160(SHA256(pubkey))`
- **SLH_DSA_SHA2_128S** (32 bytes): `RIPEMD160(SHA256(pubkey))`
- **ECDSA_P384** (49 bytes): `RIPEMD160(SHA256(pubkey))`
- **ML_DSA_65_ECDSA_P384** (2,001 bytes): `RIPEMD160(SHA256(pubkey))`, of both halves together
- **ML_DSA_44** (1,312 bytes): `RIPEMD160(SHA256(pubkey))`
- **ML_KEM_768_ECDH_P384** (1,233 bytes): `RIPEMD160(SHA256(pubkey))`, of both halves together
- **ECDSA_HASH160** (20 bytes): stored as-is (already a hash)
- **BIP13_SCRIPT_HASH** (20 bytes): stored as-is
- **EDDSA_25519_HASH160** (20 bytes): stored as-is
- **ML_DSA_65_HASH256** (32 bytes): `RIPEMD160(SHA256(data))`, where the data is already
  `SHA256(pubkey)`. This is not the hash the `ML_DSA_65` key of the same key pair is found
  by, so the full key in the unique table and its hash in the non-unique table never share
  an entry, and neither can keep the other from being registered.
- **ML_DSA_65_ECDSA_P384_HASH256** (32 bytes): `RIPEMD160(SHA256(data))`, where the data is
  already `SHA256(pubkey)`, in the same way and apart from the hash of the
  `ML_DSA_65_ECDSA_P384` key.

From protocol version 16, registering a key whose hash is computed pays for that hash as
a processing fee, at the SHA-256 + RIPEMD-160 rate of the
[fee schedule](../fees/overview.md): 6,000 credits and 5,000 for each 64 byte block of
the key's data. That is 11,000 credits for a key of up to 63 bytes, 101,000 for an
`ML_KEM_768` key, 106,000 for an `ML_KEM_768_ECDH_P384` key, 111,000 for an `ML_DSA_44`
key, 131,000 for an `ML_KEM_1024` key, 161,000 for an `ML_DSA_65` key and 166,000 for an
`ML_DSA_65_ECDSA_P384` key. A key stored as-is pays nothing for a hash. Before protocol
version 16 no key paid for it.

## Key Lifecycle

### Creation

Keys are added to an identity either at identity creation or via an IdentityUpdate
state transition.

**At Identity Creation:**
- The state transition includes `IdentityPublicKeyInCreation` objects
- Validation enforces exactly one MASTER-level AUTHENTICATION key
- Each key also carries a `signature` field (proving the creator holds the private key)
- After validation, keys are converted to `IdentityPublicKey` with `disabled_at = None`

**Via IdentityUpdate:**
- The `add_public_keys` field carries new `IdentityPublicKeyInCreation` objects
- Multiple keys can be added in a single transition
- The transition must be signed by a key with sufficient security level
- New key IDs must not collide with existing keys on the identity

The insertion process differs by key type:

1. **Unique keys**: Check both hash tables for conflicts, insert into
   `UniquePublicKeyHashesToIdentities`, insert key data, create references.
2. **Non-unique keys**: Create subtree under hash if needed, insert identity ID,
   insert key data, create references.

### Disabling

Keys are disabled (not deleted) via the `disable_public_keys` field of IdentityUpdate:

```rust
// IdentityUpdateTransition fields (simplified)
pub add_public_keys: Vec<IdentityPublicKeyInCreation>,
pub disable_public_keys: Vec<KeyID>,
```

When a key is disabled:
1. The key is fetched from storage.
2. `disabled_at` is set to the current block timestamp (milliseconds).
3. The serialized key is replaced in `IdentityTreeKeys`.
4. Key references in `IdentityTreeKeyReferences` are refreshed.

A disabled key:
- Cannot be used to sign any state transition (checked during signature verification)
- Remains in storage (can still be read)
- Can be re-enabled in the future

### Re-enabling

Keys can be re-enabled by clearing the `disabled_at` field:
1. The key is fetched from storage.
2. `disabled_at` is set to `None`.
3. The serialized key is replaced.
4. References are refreshed.

### Masternode Keys

[Masternode identity](../architecture/masternode-identities.md) keys are registered as
non-unique regardless of key type. This allows the same BLS key to be used across multiple
masternode identities, for example when the same operator runs multiple masternodes.
From protocol version 16 a masternode payout to a script uses a `BIP13_SCRIPT_HASH`
TRANSFER key.

## Signing and Verification

When a state transition is signed:

1. The transition specifies which key ID it was signed with.
2. The key is looked up on the signing identity.
3. Validation checks:
   - The key exists and is not disabled (`disabled_at` must be `None`)
   - The key's purpose allows this type of state transition
   - The key's security level meets the minimum required
   - If the key has `contract_bounds`, the transition targets the bound contract
   - If the key is `read_only`, it cannot sign
   - If the key has a `total_budget`, some of it is left
   Two more checks on a limited key need the block time and the fee, so they run with fee
   validation instead: the key has not expired, and what the transition requires from the
   budget fits in what is left.
4. The signature is verified using the appropriate algorithm:
   - ECDSA_SECP256K1: standard secp256k1 signature verification
   - BLS12_381: BLS signature verification
   - ECDSA_HASH160: ECDSA verification (key data is a hash, so verification uses
     the hash comparison path)

## Validation Rules Summary

**At identity creation:**
- Exactly 1 MASTER-level AUTHENTICATION key required
- No duplicate key IDs in the transition
- No duplicate key data for unique key types
- Key count must not exceed `max_public_keys_in_creation` (platform config)
- Each key's purpose/security level combination must be in the allowed set
- From protocol version 16 the MASTER key is an `ML_DSA_65_ECDSA_P384`, an
  `ML_DSA_65_ECDSA_P384_HASH256`, an `SLH_DSA_SHA2_128S` or, for now, an `ECDSA_SECP256K1` key
  ([Which key types a new master key may have](#which-key-types-a-new-master-key-may-have))

**At key addition (IdentityUpdate):**
- New key IDs must not conflict with existing keys
- Unique key hashes must not exist in either the unique or non-unique global tables
- The signing key must have sufficient security level to add keys
- All purpose/security level constraints apply
- A budget or an expiry is only allowed on an AUTHENTICATION key below MASTER; the budget is
  not zero and the expiry is after the block time

**At signing time:**
- Key must not be disabled
- Key purpose must match the operation
- Key security level must be >= the required level
- Contract bounds must match (if set)
- Key must not be read-only
- Key must not be expired, and its budget must cover the transition (if set)

## Querying Keys

**Find identity by public key hash:**
```rust
// Returns the identity ID that owns this unique public key
let identity_id = drive.fetch_identity_id_by_unique_public_key_hash(
    key_hash, transaction, platform_version
)?;
```

**Find all identities sharing a non-unique key hash:**
```rust
// Returns all identity IDs registered under this non-unique key hash
let identity_ids = drive.fetch_identity_ids_by_non_unique_public_key_hash(
    key_hash, None, None, transaction, platform_version
)?;
```

### Proved non-unique identity lookup

`getIdentityByNonUniquePublicKeyHash` returns the first matching identity in
lexicographic identity-ID byte order. `start_after` is exclusive; use the returned
ID to fetch the next match. The request version chooses the shape of a proved
answer:

| Request | Proved answer | Served from |
|---|---|---|
| V0 | Separate index and identity proofs (`IdentityProvedResponse`, result field 2), as 4.1 nodes send | every protocol version |
| V1 | One standard `Proof` (result field 2 of response V1) | protocol 14 |

The V0 index proof proves exactly the first index entry after the cursor, or that
there is none; the identity proof proves that identity's keys, balance and revision.
Both must have the same root, and an identity proof without an index entry, or an
index entry without its identity, is a proof error. The V1 proof proves the complete
index prefix through that identity and all its keys, balance and revision at one
root. In both shapes an absent hash or exhausted cursor proves the remaining range
is empty, and a missing identity referenced by the index is a proof error, rather
than an empty result. Unproved answers (result field 1) are the same in both
versions.

The response version must equal the request version. The quorum signature covers
the state, not the envelope, so the SDK refuses an answer of the other version
instead of reinterpreting it, and the request moves to another node. For a V0
answer the signed proof is the index proof; `fetch_with_metadata_and_proof` returns
it, and independent replay of the full verification needs both original blobs.

Clients reconstruct the query using the producer protocol version in signed
metadata and retain their verification security floor. A producer version newer
than the SDK is read with the newest query rules the SDK knows; the proof must
still rebuild the signed root. An absence answer can still verify at an index
location a newer protocol no longer uses, so relocating this index needs an SDK
update. The Rust SDK still returns `Option<Identity>`;
high-level WASM/JavaScript APIs retain their existing result shape. The direct
WASM verifier takes one V1 proof blob and returns a root that the caller must
authenticate independently.

**How the SDK picks the request version.** A node that refuses a request version
is banned for every method, so the SDK sends V1 only when two versions both select
it: its stored protocol version, and the highest protocol version it has seen in a
verified, signed answer. Until it has verified one, it sends V0, which every node
serves. A seeded, pinned or persisted version alone therefore never sends V1 to a
network that may still run protocol 13. On a network that has just activated
protocol 14, a node that has not reached the activation block yet refuses V1.
Each refusal bans it again, for longer each time, until it catches up and answers.

**Older clients.** 4.1.x clients and 5.0 betas up to beta.4 send only V0 and read
only result field 2, so 4.1 nodes and every node from 5.0.0-rc.8 on answer them,
before and after protocol 14 activates. The 5.0 prereleases from beta.5 to rc.7
sent V0 and expected the proof at field 4, which nodes from rc.8 on no longer send;
they must update.

### Asking for an identity with some of its keys

Nothing limits how many keys an identity holds, and from protocol version 16 one
key takes up to 2,001 bytes. An answer holding every key of an identity can
therefore be larger than a client accepts: gRPC clients refuse a message over
4 MiB by default, which about 1,950 of the largest keys fill. So from protocol
version 16 a request for an identity says which keys it wants, and is answered
with the identity's balance and revision and those keys.

| Call | Request that selects keys | Earlier requests |
|---|---|---|
| `getIdentity` | V1 | V0: every key |
| `getIdentityByPublicKeyHash` | V1 | V0: every key |
| `getIdentityByNonUniquePublicKeyHash` | V2, one proof as V1 | V0 and V1: every key |
| `getIdentityKeys` | V1: a request for all keys names the key its page starts after, and a search by purpose and security level finds keys | V0: offset, without a proof only. A search is refused |

The earlier requests are still accepted at protocol version 16 and still answered
with every key, because a client sends them until a verified answer shows it a
network that accepts the new ones, and older clients only know them. From protocol
version 16 one such answer of the three identity requests holds up to 1,000 keys, and
an identity that holds more is refused ([below](#one-answer-holds-1000-keys)). A node
below protocol version 16 refuses the new ones.

A request selects keys in one of two ways (`IdentityKeySelection`):

- **Keys named one by one**, at most `max_returned_elements` (100) in all, each
  answered with at most one key:
  - a key id. An id the identity does not hold is left out of the answer.
  - the last key of a kind: AUTHENTICATION at a security level, TRANSFER, or
    VOTING, the kinds the `IdentityTreeKeyReferences` tree holds. ENCRYPTION and
    DECRYPTION keys are not in that tree.
  - the current key of a purpose bound to a contract, or to one of its document
    types. This is how an ENCRYPTION or DECRYPTION key is found without its id.
- **All keys**, a page at a time: the first 100 keys, then the 100 after the last
  key of the page before.

An identity that has no key for an entry is answered without one. A request that
selects nothing is read as a request for the first page of all keys.

**"Last" and "first" follow storage order, not key id order.** A key is stored
under the varint encoding of its id, and GroveDB orders keys by their bytes. That
is the order of the ids below 128. Past it, 128 is followed by 256, 384 and
16,384, and only then by 129. So:

- The last key of a kind is the key added last for an identity that numbers its
  keys in order and holds fewer than 128 of them, which is nearly every identity.
  For any other it is the key whose encoded id sorts last.
- A page of all keys is continued after the *last key of the page*, which the
  answer names (`next_start_after_key_id`), not after its largest id.

**Searching by purpose and security level.** A `SearchKey` request of
`getIdentityKeys` V1 names kinds of keys and, for each, whether to return its last
key (`CURRENT_KEY_OF_KIND_REQUEST`) or every key (`ALL_KEYS_OF_KIND_REQUEST`). It is
answered from the `IdentityTreeKeyReferences` tree, so it reaches the kinds that tree
holds, and "last" means what it means above. TRANSFER keys are searched for at
CRITICAL and VOTING keys at HIGH, the only levels they have; another level is
refused, as is a purpose outside the tree.

A search for the last key of a kind returns at most one key, and says nothing about
how many the kind has. For a search for every key, `limit`, from 1 to 100 and 100 when
not set, applies to each kind on its own. A kind answered with fewer keys than the
limit is answered with all of them, which the proof shows. A kind answered with as many
may have more: read those in pages of all keys.

A V0 search was answered with no key, whatever keys the identity had, and the proof
of that verified. The query cannot change, since the clients that sent it verify the
proof against it, so from protocol version 16 a node refuses a V0 search.

In the Rust SDK `fetch_filtered_identity_keys` with `IdentityKeysFilter::Kinds`
returns the keys of the named kinds on every network. It has the node search when
that gives exactly those keys, and otherwise reads every key and chooses from them.

**A disabled key keeps its place.** Disabling a key marks it and leaves it where
it is, in the key index and as the current bound key of its contract. The last
key of a kind can therefore be a disabled key: check `disabled_at` before using
one.

**Paging.** A page of 100 keys is full and may be followed by more, so the answer
names the key to continue after. A shorter page, an empty one included, proves
that no key follows. An identity of exactly 100 keys therefore takes two requests
to read to its end. `getIdentity` answers with the first page; `getIdentityKeys`
V1 reads the pages after it and takes no `limit` or `offset` for a request for all
keys, since the size of a page is the protocol's: a client verifying a proof has
to know it without being told.

**What a proof shows.** The answer to one of the three identity requests is one
GroveDB proof of the balance, the revision and the selected keys. The answer to
`getIdentityKeys` V1 for all keys is one proof of the revision and the page of
keys, without the balance. Either is verified against exactly the query the
request describes (`Drive::verify_identity_with_keys`). A proof of every key does
not verify as a page, and a page does not verify as a whole identity. A page that
leaves out a key in its middle does not verify, nor does one that stops before
100 keys while keys remain: a page of fewer than 100 keys verifies only when the
proof shows that no key follows. A proof for one cursor does not verify for
another. A lookup by key hash proves the index entry that names the identity in
the same proof.

**Pages come from different blocks.** Each page is proved on its own, by a node
answering at the block it has reached, so a key can change between two pages.
Only pages of one block are known to be one set of keys, and the height in each
answer's signed metadata tells which block a page is of. The identity's revision
does not tell: an identity update raises it, but a change of a key's limits does
not. Updates to [masternode identity keys](../architecture/masternode-identities.md),
including the `BIP13_SCRIPT_HASH` TRANSFER key for a script payout from protocol
version 16, also leave the revision unchanged. A caller that pages itself compares
the heights and starts over when they differ.

**In the Rust SDK:**

```rust
// The whole identity. On a network at protocol version 16 the SDK reads the first
// page, then the pages after it, and starts over when they are not all of one block.
let identity = Identity::fetch(&sdk, identity_id).await?;

// Balance, revision and the default keys: the last key of every kind, and the
// current ENCRYPTION and DECRYPTION keys of DashPay's `contactRequest` type.
let identity = IdentityWithKeys::fetch(&sdk, IdentityWithKeysQuery::by_id(identity_id)).await?;

// Or the keys the caller names.
let query = IdentityWithKeysQuery::by_id(identity_id).with_keys(selection);

// One page of all keys, for a caller that pages itself.
let page = IdentityKeysPage::fetch(
    &sdk,
    IdentityKeysPageQuery { identity_id, start_after: Some(99) },
).await?;
```

`IdentityWithKeys` is not an `Identity`: it holds the keys that were asked for,
and `next_start_after` when it holds a full page of all keys. The verifier gives
an `Identity` only for a first page that is not full, so a part of an identity's
keys is never read as the identity. `IdentityWithKeysQuery` needs a network at
protocol version 16 and is refused below it
([Protocol Versions in the SDK](protocol-versions.md)).

`Identity::fetch` picks its request version as the non-unique lookup does: the new
request goes out only once a verified answer shows the network at protocol
version 16, and the identity is read whole before that. To decide whether to
read in pages, `Identity::fetch` consults the version gate at two points:

- **Before the read**, when no verified answer has shown the SDK a version yet.
- **After a read in one answer that was refused for its size**: by the node,
  because the identity holds more keys than one answer does, by the SDK's
  receive limit, or by an endpoint on the way. Such an answer shows the SDK
  nothing, though the network may serve pages by then. When it does, the
  identity is read in pages. That keeps an identity readable for an SDK that was
  running when the network moved to protocol version 16.

An SDK that has verified an earlier version does not ask before the read: the
answer to the read shows the network's version, so the next read is in pages
once the network serves them.

It is the gate every request that needs a protocol version passes. The gate
decides whether a query is sent at all, which queries it sends, and how long an
answer keeps it from asking again:
[Requests only newer nodes serve](protocol-versions.md#requests-only-newer-nodes-serve)
and [How long a probe holds](protocol-versions.md#how-long-a-probe-holds). An SDK
that had seen no version can pass the gate at both points in one read. What any
proved fetch does with an answer it cannot read is apart from this, and is in
[A network newer than the SDK](protocol-versions.md#a-network-newer-than-the-sdk).

Three limits apply to an identity read whole in pages:

- **One block.** The pages are put together only when they are all of one block.
  The read starts over when they are not, for three attempts in all. After that the
  identity is read in one answer, with the earlier request, as on a network that
  serves no pages: an identity of many pages on a chain whose blocks come faster
  than its pages are read stays readable as long as one answer holds it. Only an
  identity that fits neither way is refused, with the error of the read in one
  answer, and its pages are then read by hand.
- **A budget of keys.** `Identity::fetch` returns an identity of up to
  `WHOLE_IDENTITY_MAX_KEYS` keys (1,000, as many as one answer of a node holds) and
  refuses one that holds more, instead of cutting it. Code that needs one key of
  someone else's identity should ask for that key. This is a limit of the SDK on
  what it returns, new with this release and on every network. In pages the read
  stops when the budget is passed; in one answer the answer is received and
  verified before its keys can be counted. `fetch_whole_identity_within` takes a
  higher budget. The SDK and the wallet read identities for their own work, such as a
  contact sync, a top-up or a search from a seed, with `fetch_large_identity`, which
  returns up to 15,000 keys.
- **One proof needs one answer.** One proof holds a whole identity only when one
  answer holds every key. So `fetch_with_metadata_and_proof` sends the earlier
  request, answered with every key, on every network, as it did before pages
  existed, and never returns a page's proof for an identity. An identity whose keys
  do not fit one answer has no single proof: fetch its pages with their proofs
  instead.

`IdentityWithKeys` and `IdentityKeysPage` are read only from the requests of the
new versions: the identity requests that select keys, and `getIdentityKeys` V1 for
all keys. An earlier request, for a whole identity or for every key in one answer,
is refused for them before it is sent, since no answer to it could be read as
either. So is a request that asks for no proof.

**Older clients.** A client that only knows the earlier requests is answered with the
whole identity, at every protocol version. From protocol version 16 that holds for an
identity of up to 1,000 keys.

#### One answer holds 1,000 keys

An identity may hold any number of keys. One answer holds at most
`max_whole_identity_keys` of them (1,000, from protocol version 16), and the other
limits on one answer follow from that, so a client can read every answer a node gives:

| Limit of one answer | Value |
|---|---|
| Keys a node answers `getIdentity` V0, `getIdentityByPublicKeyHash` V0 and `getIdentityByNonUniquePublicKeyHash` V0 and V1 with, proved or not | 1,000. An identity of more is refused, not cut |
| Decode budget of an `Identity` | 1,000 times the 4,096 bytes of one key |
| Keys `Identity::fetch` returns (`WHOLE_IDENTITY_MAX_KEYS`) | 1,000, on every network |
| Receive limit | gRPC's default of 4 MiB, which holds 1,000 of the largest keys with their proof |

The refusal is `INVALID_ARGUMENT`. Its message starts with
`whole identity too large for one answer: `, which clients recognize it by
(`WHOLE_IDENTITY_TOO_LARGE` in `dapi-grpc`), and names the requests that select keys.
Before protocol version 16, which does not serve those, no identity is refused for its
keys: an answer without a proof holds the first 15,000 and a proved one every key.

## Design Rationale

**Why separate purpose and security level?** Purpose defines *what* a key can do;
security level defines *how sensitive* it is. An AUTHENTICATION key at MEDIUM can sign
low-sensitivity documents. An AUTHENTICATION key at MASTER can manage the identity
itself. This separation lets identities create keys with exactly the right
capabilities -- not too much, not too little.

**Why disable instead of delete?** Disabled keys remain in storage so that historical
signatures can still be verified. If a key were deleted, past state transitions signed
by that key would become unverifiable.

**Why unique vs non-unique hash tables?** Full public keys (ECDSA, BLS) must be globally
unique to prevent impersonation. But hash-based keys (ECDSA_HASH160, BIP13_SCRIPT_HASH)
represent Dash addresses that may legitimately appear in multiple identities -- for
example, when the same address is used in multiple asset lock transactions.

**Why pre-create the MEDIUM AUTHENTICATION subtree?** This is the most commonly used
security level for document signing. Pre-creating its tree at identity creation avoids
the cost of creating it on the first document submission.

**Why contract bounds?** They enable the principle of least privilege. An identity can
create a key specifically for interacting with one dApp. If that key is compromised,
the damage is limited to that single contract -- the attacker cannot use it to transfer
credits or interact with other contracts.
