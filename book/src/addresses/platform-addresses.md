# Platform Addresses

Dash Platform has its own address system, independent of the legacy Base58Check addresses used on the Core chain. Platform addresses use **Bech32m** encoding (BIP-350), following the specification in **DIP-0018**. There are five address types: four transparent and one shielded. Two of the transparent types, P2PQKH and P2PQSH, are post-quantum and exist from protocol version 16.

If you are coming from Bitcoin or Dash Core, the key mental shift is this: platform addresses are not derived from a single private key via a single algorithm. They are typed containers for a hash or a public key, unified under a single encoding scheme with a shared human-readable prefix.

## The Five Address Types

| Type | Inner Data | Bech32m Type Byte | Prefix (mainnet) | Prefix (testnet) |
|------|-----------|-------------------|-------------------|-------------------|
| P2PKH | 20-byte pubkey hash | `0xb0` | `dash1k...` | `tdash1k...` |
| P2SH | 20-byte script hash | `0x80` | `dash1s...` | `tdash1s...` |
| P2PQKH | 32-byte hash of a post-quantum key | `0x00` | `dash1q...` | `tdash1q...` |
| P2PQSH | 32-byte hash of a key set | `0xd8` | `dash1m...` | `tdash1m...` |
| Orchard | 43-byte shielded address | `0x10` | `dash1z...` | `tdash1z...` |

The type byte is the first byte of the Bech32m data payload. It determines how the rest of the payload is interpreted, including how long it is. The type bytes were chosen so that the first character after `dash1` (or `tdash1`) is a memorable letter: **k** for keys (P2PKH), **s** for scripts (P2SH), **q** for quantum (P2PQKH), **m** for multiple keys (P2PQSH), **z** for zero-knowledge (Orchard).

## PlatformAddress

The transparent address type is defined in `packages/rs-dpp/src/address_funds/platform_address.rs`:

```rust
pub enum PlatformAddress {
    P2pkh([u8; 20]),
    P2sh([u8; 20]),
    P2pqkh([u8; 32]),   // protocol version 16
    P2pqsh([u8; 32]),   // protocol version 16
}
```

A `P2pkh` address contains a `Hash160(compressed_pubkey)`, just like on Core. A `P2sh` address contains a `Hash160(redeem_script)`, supporting standard multisig scripts. Both rest on secp256k1. A `P2pqkh` address contains a tagged SHA-256 hash of a post-quantum public key, and a `P2pqsh` address one of a threshold and a set of keys; both are described in [Post-Quantum Addresses](#post-quantum-addresses) below.

The variants are appended and never reordered: the enum is encoded by the position of its variant, in storage keys and in state transitions alike.

### Bech32m Encoding

The human-readable part (HRP) depends on the network:

```rust
const PLATFORM_HRP_MAINNET: &str = "dash";
const PLATFORM_HRP_TESTNET: &str = "tdash";  // also devnet, regtest
```

Encoding produces addresses like:
- `dash1krma5z3ttj75la4m93xcndna9ullamq9y5e9n5rs` (P2PKH, mainnet)
- `tdash1sppl5xpu70aka8nacc4kj2htflydspzkc8jtru5` (P2SH, testnet)

The wire format is `type_byte || hash`, then Bech32m-encoded with the appropriate HRP: 21 bytes for P2PKH and P2SH, and 33 bytes for P2PQKH and P2PQSH. The type byte says which, and a hash of another size than its type's is refused.

### Storage vs. Bech32m: Two Byte Schemes

There is an important distinction between how addresses are encoded for users and how they are serialized for storage. The Bech32m type bytes (`0xb0`, `0x80`) are *not* the same as the bincode variant indices (`0x00`, `0x01`) used in GroveDB keys:

| Context | P2PKH byte | P2SH byte | P2PQKH byte | P2PQSH byte |
|---------|-----------|-----------|-------------|-------------|
| Bech32m (user-facing) | `0xb0` | `0x80` | `0x00` | `0xd8` |
| Bincode (storage/wire) | `0x00` | `0x01` | `0x02` | `0x03` |

This matters when you encounter raw bytes, because `0x00` means P2PQKH in one scheme and P2PKH in the other: bytes do not say which scheme they are in, so know where they came from. The `to_bytes()` method produces bincode format; `to_bech32m_string()` produces the user-facing string.

`from_bytes()` reads the address its type byte names and ignores whatever follows it. Bytes that come from outside and are meant as one address (an address a client hands in to be paid, a JSON or value form) are read with `from_bytes_exact()`, which refuses any other length than the address's own, so that 33 bytes under type byte `0x00` are not silently read as a P2PKH address of their first 21.

### Conversion to Core Addresses

A P2PKH or a P2SH `PlatformAddress` can be converted to and from `dashcore::Address`, the type used by the Core chain RPC client. This allows the platform layer to interoperate with Core's address format when needed -- for example, when processing withdrawals that ultimately create Core chain transactions. Dash Core has no address of a post-quantum key, so `to_address_with_network()` returns `None` for a P2PQKH or a P2PQSH address.

## Post-Quantum Addresses

A platform address is a reusable account: a balance and a nonce. After its first spend its public key is known, and from then on everything a P2PKH or P2SH address holds or later receives rests on secp256k1 alone. Their 20-byte hash also gives only about 80 bits against a quantum preimage search. From protocol version 16 the `P2pqkh` address type has neither weakness.

From protocol version 16 a state transition may also no longer credit a P2PKH or a P2SH address. An output, a change output, a recipient, the output of an unshield, the surplus of an asset lock and the address credited when a shielded identity creation fails are refused without a fee, in check tx and in a block, when they are of either type (`DeprecatedPlatformAddressTypeError`, 10830). Both types stay spendable as inputs, so a balance of at least `min_input_amount` (100,000 credits at protocol version 16) can move to a P2PQKH or a P2PQSH address. A smaller balance on an address of either type cannot be spent from protocol version 16: no input may take less than `min_input_amount`, and the address can no longer be credited up to it. It could only ever be recovered by topping the address up first, which costs more in fees than it recovers, and from protocol version 16 not even that. A wallet migrating should therefore spend each old address's whole balance, with the fee taken from an output, so that no remainder is left behind on it. DPP holds the rule (`validate_credited_address_types`, selected by `deprecated_output_address_types`); every structure validation of a transition that pays to a platform address calls it.

### The address

The address is 32 bytes:

```
tagged_hash("DASH_PLATFORM_P2PQKH", key_type || public_key)

tagged_hash(tag, message) = SHA-256(SHA-256(tag) || SHA-256(tag) || message)
```

- It is a tagged hash as BIP-340 defines one, the construction the Dash and Bitcoin libraries already carry (`dashcore::hashes::sha256t`), so a wallet or a hardware signer computes an address with a function it has. The tag keeps the hash apart from every other hash of the same key: the data of an `ML_DSA_65_HASH256` identity key is the plain SHA-256 of an ML-DSA-65 public key, and an address is never equal to one. The two hashes of the tag fill one SHA-256 block, which is a constant, so the tag costs nothing to hash.
- `key_type` is the number of the key type as one byte: 5 for `ML_DSA_65` (FIPS 204), 8 for `SLH_DSA_SHA2_128S` (FIPS 205) or 11 for `ML_DSA_65_ECDSA_P384`, the composite of an ML-DSA-65 key and an ECDSA P-384 key (see [The composite key](#the-composite-key)). No other key type is taken: a key encapsulation key signs nothing, a classical key by itself is what the address type replaces, and a hash of a key is not a key. An `ML_DSA_44` key (12) is not taken either: the ML-DSA parameter set of addresses is ML-DSA-65.
- `public_key` is the encoded public key, 1,952 bytes for ML-DSA-65, 32 for SLH-DSA-SHA2-128s and 2,001 for the composite.

Because the key type is inside the hash, the one address type covers these schemes and any scheme added later, and the same bytes under two key types are two addresses. A 32-byte hash gives 128 bits against a quantum preimage search and against collisions.

`AddressPublicKey` in `packages/rs-dpp/src/address_funds/address_public_key.rs` is the one place that says which key types an address may use, computes the hash, and signs and verifies witnesses.

Three addresses to check an implementation against:

| Key | Address hash |
|-----|--------------|
| `SLH_DSA_SHA2_128S`, a public key of 32 bytes `0x09` | `9177e23c0f743bcd37c0890ff506d49e90387931801752ba4d694fdfcfa9c704` |
| `ML_DSA_65`, the key of the seed of 32 bytes `0x07` | `242a6c460cd1e07c347582b1882defe9dbaed9ab0497e546dd9fd19799f16eb6` |
| `ML_DSA_65_ECDSA_P384`, the key of the private key of 80 bytes `0x07` | `b7298b2f8aa2cbd5dfe9df2d2be4499cc6a1b319c9961b9060da714393744f7e` |

### The composite key

An address may be the hash of an ML-DSA-65 key by itself, or of an `ML_DSA_65_ECDSA_P384` key: an ML-DSA-65 key and an ECDSA P-384 key used together, the composite `id-MLDSA65-ECDSA-P384-SHA512` of RFC 10073, which identities also use (key type 11). A signature of it verifies only if both halves do, so the address holds while either scheme holds: it does not depend on the lattice scheme alone, and it does not depend on the curve alone.

- The public key is 2,001 bytes: the 1,952 byte ML-DSA-65 key, then the 49 byte compressed P-384 point. It is hashed whole, under key type 11, so the composite key and the ML-DSA-65 key of the same seed are two addresses.
- The signature is 3,405 bytes: the 3,309 byte ML-DSA-65 signature, then the 96 byte P-384 `r || s`. `r` and `s` are 48 byte big-endian integers, and `s` is in the lower half of its range: a signer whose library gives an `s` above half the order `n` of the P-384 group encodes `n - s`. A signature with the upper `s` is refused, so that one signature has one encoding.
- The private key is 80 bytes, the 32 byte ML-DSA-65 seed and then the 48 byte P-384 scalar, where the other key types have 32. `AddressPublicKey::from_private_key` and `AddressPublicKey::sign_witness` take either size and refuse the wrong one for a key type; for the composite the error names the 80 bytes expected.

A composite key has one thing the other two key types do not: bytes of the right size that are not a key. Its last 49 bytes must be a compressed point of the P-384 curve (a first byte of `0x02` or `0x03`, then an x coordinate the curve has a point for). No signature verifies with a key that is not, so credits sent to its address could never be spent. `AddressPublicKey::new` and `AddressKeySet::key_hash`, which a client calls with a key it was handed, refuse such a key before it has an address or a place in a set. A node does not check the key a witness carries twice: it hashes it to the address and refuses a malformed key where it verifies the signature, and a key is stored only once a witness verified with it.

It is a key type like the others, not an address type and not a set of two keys: one address form, one witness, one stored key, and one emergency switch. A P-384 key by itself is a classical key and is not taken, in a `P2pqkh` address or in a `P2pqsh` set.

### Witnesses

A signature of these schemes does not give the public key back, as an ECDSA signature does, so a witness has two forms:

```rust
pub enum AddressWitness {
    // ...
    P2pqkh {
        key_type: KeyType,
        public_key: BinaryData,
        signature: BinaryData,
        store_public_key: bool,
    },
    P2pqkhStoredKey {
        key_type: KeyType,
        signature: BinaryData,
    },
}
```

| Form | Carries | Valid | Size with ML-DSA-65 | Size with SLH-DSA-SHA2-128s | Size with ML-DSA-65 + ECDSA P-384 |
|------|---------|-------|---------------------|-----------------------------|-----------------------------------|
| `P2pqkh` | key type, public key, signature, flag | always | 5,270 bytes | 7,895 bytes | 5,415 bytes |
| `P2pqkhStoredKey` | key type, signature | once the key is stored for the address | 3,314 bytes | 7,861 bytes | 3,410 bytes |

An address transfer is held to `max_state_transition_size`, 65,535 bytes from protocol version 16, which is what bounds how many such inputs one transfer spends from, below `max_address_inputs` (16): 12 inputs that each carry an ML-DSA-65 key. Twelve witnesses that each carry a composite key are 64,980 bytes by themselves, so twelve such inputs fit only while the rest of the transfer is small (65,499 bytes for a transfer of small amounts to one output), and a wallet plans for 11.

`P2pqkh` is verified by hashing the key type and the key to the address, then verifying the signature. `P2pqkhStoredKey` is verified with the key stored for the address; it names the key type so that the size of the signature, the verification fee and the emergency switch of the scheme are known before anything is read, and a witness that names another type than the stored key's is refused. For SLH-DSA-SHA2-128s the short form saves 34 bytes of 7,895, so it is rarely worth storing that key.

### What a witness signs

A witness signs the transition's signable bytes as they are, with nothing hashed beforehand, under a context string (the `ctx` of FIPS 204, FIPS 205 and RFC 10073) that names the form of the witness:

| Form | Context string |
|------|----------------|
| `P2pqkh`, `store_public_key` false | `DASH_PLATFORM_ADDRESS` |
| `P2pqkh`, `store_public_key` true | `DASH_PLATFORM_ADDRESS_STORE_KEY` |
| `P2pqkhStoredKey` | `DASH_PLATFORM_ADDRESS_STORED_KEY` |

The context string does two things. An identity key of the same key pair signs under the empty context string (`ML_DSA_65`, `SLH_DSA_SHA2_128S`, `ML_DSA_65_ECDSA_P384`) or under the name of its hashed key type (`ML_DSA_65_HASH256`, `ML_DSA_65_ECDSA_P384_HASH256`), so a signature made for an identity does not verify as a witness, and a witness does not verify as an identity's signature. And it binds the form: the witnesses of a transition are not part of its signable bytes, so whoever relays a transition can rewrite them. Without the binding a relayer could set `store_public_key` on a witness that did not ask and make the spender pay for storage. With it, a witness whose flag was changed, or that was rewritten from one form into another, does not verify.

For the composite key the context string is the `ctx` of the composite, which sits inside the message both halves sign (`M' = Prefix || Label || len(ctx) || ctx || SHA-512(signable bytes)`): the ML-DSA-65 half and the P-384 half are both bound to the form, so neither half of a witness can be taken from a witness of another form, from a signature made for a key set, or from an identity's signature.

### Why store the key

A platform address is spent from more than once, and its address is only a hash of its key. An ECDSA signature gives the key back, so a P2PKH spend never carries it. A post-quantum signature does not, so without a stored key every spend repeats the whole public key, 1,952 bytes for ML-DSA-65, and each copy takes space in a block. In the legacy form of a transition it stays in the chain's history for good; in the split form nodes drop witnesses after 100,000 blocks. Storing the key puts it in state once, and later spends leave it out. That saves:

- **Bytes.** An ML-DSA-65 input is 1,956 bytes smaller. A transfer has room for 12 inputs that carry their key, and for all 16 of `max_address_inputs` when they use stored keys.
- **Fees.** Most of the saving is the [archive fee](../fees/overview.md#archive-fee), which charges for the bytes a transition occupies in a block. The check of the witness is cheaper too (see [Fees](#fees)).

Storing has a price, paid once, so it is worth it only for an address that is spent from often enough. These are measured on a transfer from one address to one address at protocol version 16. "Extra to store" is what the spend that stores the key costs above one that only carries it:

| Key type | Form of the transition | Extra to store, once | Saved by each later spend | Later spends to earn it back |
|----------|------------------------|----------------------|---------------------------|------------------------------|
| ML-DSA-65 | legacy | 59.4 million credits | 13.3 million credits | 5 |
| ML-DSA-65 | split | 71.0 million credits | 1.79 million credits | 40 |
| ML-DSA-65 + ECDSA P-384 | legacy | 60.8 million credits | 13.7 million credits | 5 |
| ML-DSA-65 + ECDSA P-384 | split | 72.6 million credits | 1.84 million credits | 40 |
| SLH-DSA-SHA2-128s | legacy | 6.6 million credits | 0.22 million credits | 30 |
| SLH-DSA-SHA2-128s | split | 6.8 million credits | 0.02 million credits | about 300 |

The split form earns it back more slowly for two reasons. A key that is only carried is a witness byte there, at 844 credits instead of 6,750, so leaving it out saves less. A key to be stored is part of the transaction and pays the full rate. Address transfers made by the SDK are in the legacy form.

No signer in the SDKs or the wallet asks for a key to be stored or makes the short witness yet: each spend they sign carries its key ([#6740](https://github.com/dashpay/platform/issues/6740)). Until one does, a client that wants to use a stored key builds the witness with DPP (`AddressWitness::p2pqkh_from_private_key` and `AddressWitness::p2pqkh_stored_key_from_private_key`).

### The stored key

A spender asks for the key to be stored by setting `store_public_key` on a `P2pqkh` witness. When the transition is applied, the key is written to a tree of its own beside the balances:

```
AddressBalances /
    "c" (clear addresses)  -- address -> nonce and balance
    "k" (public keys)      -- address -> key type (1 byte) || public key
```

The key is not kept inside the balance element because that element is rewritten on every balance change and travels in every balance proof.

- **Opt-in.** An address that never sets the flag never pays for storage and has no key in state.
- **Paid once, as part of the fee.** Storing a key is charged as the storage it takes, about 2,000 bytes for ML-DSA-65 (58,320,000 credits) and 49 bytes more for the composite key. A spend that cannot pay it is refused without a fee, as any spend that cannot pay its fee is. The storage is added to the fee of the transition and taken as its `fee_strategy` says, like every other part of the fee. Only the owner of an address can ask for its key to be stored, since the request is bound by the signature, but a witness is not part of what the other inputs sign. So in a transition whose inputs belong to more than one owner, the one the fee strategy charges pays for a key another owner asked to store: whoever agrees to pay the fee of such a transition budgets one stored key for each `P2pqkh` input that has none.
- **Written once.** A request for an address that already has a stored key writes nothing and charges no storage. It is not an error, so a wallet that does not know whether its key is stored can ask again. It does have to hold the storage of the key each time it asks: a transition is admitted on an estimate that reads no state and counts the write, and one that cannot cover it is refused without a fee. A wallet that knows its key is stored leaves the request out, or sends the short witness.
- **Bound to its address.** Drive writes a key only under the address it hashes to, and refuses any other as an internal error. A short witness is verified with the stored key without hashing it again, which is what makes it cheaper, so that write is the one place the binding is checked.
- **Never removed.** A stored key outlives the credits of its address: an address spent to nothing keeps its key and its nonce, and spends without the key again once it is funded.

`Drive::prove_address_public_keys` proves the stored key of each of a set of addresses, or that it has none, and `Drive::verify_address_public_keys` verifies the proof and holds each key to the address it is stored under. A balance proof is a proof of the other tree and is unchanged.

Clients read stored keys with the `getAddressesPublicKeys` query, which nodes serve from protocol version 16 and refuse as not active before it. A request names up to `max_returned_elements` addresses (100), each as its storage bytes and nothing more, and every address named is answered: with its key type and key, or with none. An address of another type than `P2pqkh` never stores a key, so it is always answered with none. A proof needs at least one address. The Rust SDK reads it proved with `AddressPublicKey::fetch_many` on a set of addresses, which verifies the answer through `FromProof` for `AddressPublicKeys` and sends no such request before the network has proven protocol version 16. A wallet reads it to choose between the full witness, a request to store the key, and the short witness.

### How a short witness is checked

A witness that carries its key is checked from the transition alone. One that leaves the key out cannot be: generation 1 of the witness check (`validate_address_witnesses`, protocol version 16) first reads the stored keys of the inputs that need one, at most `max_address_inputs` of them, and then verifies every witness. Check tx does the same. A witness for an address with no stored key, naming another key type, of a key that is not the address's, or that does not verify, is refused without a fee, as every witness that does not verify is. What a node spends before it can refuse such a transition is one stored-key read and one signature verification per input, the same exposure an identity-signed transition has, whose key is also read before its signature is verified.

### Fees

| What | Fee |
|------|-----|
| One ML-DSA-65 signature verification | `verify_signature_ml_dsa_65`, 100,000 credits |
| One SLH-DSA-SHA2-128s signature verification | `verify_signature_slh_dsa_sha2_128s`, 75,000 credits |
| One ML-DSA-65 + ECDSA P-384 signature verification, both halves | `verify_signature_ml_dsa_65_ecdsa_p384`, 500,000 credits |
| Hashing a carried key to the address | SHA-256 by its blocks: 31 blocks, 155,100 credits, for ML-DSA-65; 1 block, 5,100 credits, for SLH-DSA-SHA2-128s; 32 blocks, 160,100 credits, for the composite |
| Reading a stored key | `fetch_address_public_key_processing_cost`, 10,000 credits |
| Asking for a key to be stored | the storage it takes, once, and the hash of the key to its address that Drive does before it writes, by its blocks again (155,100 credits for ML-DSA-65), on every request, also when the key is stored already |

A witness that carries an ML-DSA-65 key therefore costs 255,100 credits to check and one that uses the stored key 110,000; for the composite key they cost 660,100 and 510,000. The [archive fee](../fees/overview.md#archive-fee) on the bytes of the witness comes on top, and is the larger part of what a stored key saves (see [Why store the key](#why-store-the-key)). These schemes hash the message themselves, so no hash of the signable bytes is charged, as one is for an ECDSA witness. That is the rule for address witnesses only: from protocol version 16 the signature of an identity key pays for the hash of the signable bytes whatever its key type (see [Processing Fees](../fees/overview.md#processing-fees)).

### Emergency switches

A spend from a `P2pqkh` address is gated by the switch of the key type its witness names (`KeyTypeMlDsa65`, `KeyTypeSlhDsaSha2128s`, `KeyTypeMlDsa65EcdsaP384`), the same switch that gates identity keys of that type. The composite key type has its own switch and no other: `KeyTypeMlDsa65` does not stop an address of a composite key. `PlatformAddressSpends` gates spends from P2PKH and P2SH addresses alone, so the ECDSA addresses can be stopped while their credits move to post-quantum ones. See [Emergency Switches](../architecture/emergency-switches.md).

### Key sets: P2PQSH

> **No shipped app or SDK signer can spend from a P2PQSH address.** From protocol version 16 the network credits one like any other post-quantum address, and the SDKs and the wallet can pay to one. None of their signers signs for one, so credits sent there cannot be moved with any shipped app. Do not send credits to one unless the holders of its keys have a program of their own that spends from it.
>
> - **Who can spend today:** a Rust program that uses DPP directly. It makes the witness with `AddressWitness::p2pqsh_from_keys`, which takes the private keys of the `threshold` keys that sign and the public keys of the others, and can hand it to the Rust SDK through a `Signer<PlatformAddress>` of its own. The developer script `protocol-16-features` in `packages/rs-scripts` does this for the key sets it makes itself. The SDKs can broadcast a spend that was signed this way elsewhere; they cannot sign it.
> - **Why no signer does it:** the keys of a set usually belong to different holders, so a spend is a co-signing flow and not a call to one signer. Each holder signs the same signable bytes with `AddressKeySet::sign`, somebody collects `threshold` signatures into one `AddressWitness::P2pqsh`, and only then can the transition be sent. No format or flow for passing a partly signed transition between holders exists yet ([#6740](https://github.com/dashpay/platform/issues/6740)).

`P2sh` on Platform only ever means a multisig: there is no script. `P2pqsh` is what replaces it, a threshold and a set of keys:

```
key_hash = tagged_hash("DASH_PLATFORM_P2PQSH_KEY", key_type || public_key)
P2pqsh   = tagged_hash("DASH_PLATFORM_P2PQSH", threshold || key_count
                       || (key_type || key_hash) for each key)
```

Both are tagged hashes as BIP-340 defines them, like the hash of a `P2pqkh` address, each under a tag of its own. Three vectors, pinned in the tests:

| What is hashed | Hash |
|---|---|
| The key hash of an `SLH_DSA_SHA2_128S` public key of 32 bytes `0x09` | `03a8b9c07280e92334f6400293c9456050df5c0286250a70dc8a6c0437cd057f` |
| The key hash of the `ML_DSA_65_ECDSA_P384` key of the private key of 80 bytes `0x07` | `a7aa9ef35c40a64de2e954af60d89337de11c6a9561aadf65534235e185e770a` |
| The set of threshold 1 with an `ML_DSA_65` key of key hash 32 bytes `0x01` and an `SLH_DSA_SHA2_128S` key of key hash 32 bytes `0x02` | `659c3bde28fefe32627e3732f52083836de8e382f51a7e3def3eeee63d13ce04` |

The address commits to the hash of each key and not to the key, so a spend reveals only the keys that sign it. `AddressKeySet` in `packages/rs-dpp/src/address_funds/address_key_set.rs` is the one place that holds a set to its rules:

- from 1 to `max_p2pqsh_keys` keys (16, in `SystemLimits`), and a threshold from 1 to the number of keys;
- key types `ML_DSA_65`, `SLH_DSA_SHA2_128S` and `ML_DSA_65_ECDSA_P384` only, so every key that signs is post-quantum;
- no key twice: the same key type and key hash listed twice would sign twice, so one signer would meet a threshold of two. The keys are not reordered to find one, since their order is part of the address;
- a largest witness that fits in a state transition (`max_state_transition_size`), so that any `threshold` of its keys can spend the credits sent to the set.

| Set | Allowed | Why |
|-----|---------|-----|
| 2 of 3 ML-DSA-65 keys | yes | a multisig |
| 1 of 2: an ML-DSA-65 key and an SLH-DSA key | yes | a key with a backup of another scheme |
| 2 of 2: an ML-DSA-65 key and an SLH-DSA key | yes | both schemes are required |
| 2 of 3: an ML-DSA-65 key, a composite key and an SLH-DSA key | yes | a multisig across schemes |
| any set with an `ECDSA_SECP256K1` key, or with an `ECDSA_P384` key by itself | no | a set holds post-quantum keys only |
| 2 of 2: the same key twice | no | a key counts once |
| a set whose largest witness is larger than `max_state_transition_size` | no | some `threshold` of its keys could never spend its credits |

The largest witness of a set is the one in which the `threshold` keys with the largest public key and signature sign and the others are given by their hashes. A threshold promises that any `threshold` keys of the set can spend, so the check is on the costliest of them: a set whose cheapest signers fit and whose costliest do not would strand its credits once one of the cheaper keys is lost. Its size is computed exactly from the sizes of the schemes and the encoding of the witness: a key that signs takes 5,269 bytes for ML-DSA-65, 7,894 for SLH-DSA-SHA2-128s and 5,414 for the composite (its variant and its key type, a byte each, then its public key and its signature, each behind its length), a key that does not sign takes 34 (its variant, its key type and its hash), and the witness adds 2 bytes (its kind and its threshold) and the length of its key list. A witness that verifies has exactly `threshold` keys that sign, and a public key and a signature of each scheme have one size, so no witness of the set that verifies is larger, and the check never refuses a set every witness of which would fit.

The sets the check takes follow `max_state_transition_size`. At 65,535 bytes, its value from protocol version 16:

| Set | Largest witness | Allowed |
|---|---|---|
| 12 of 12 ML-DSA-65 keys | 63,231 bytes | yes |
| 13 of 13 ML-DSA-65 keys | 68,500 bytes | no |
| 8 of 8 SLH-DSA-SHA2-128s keys | 63,155 bytes | yes |
| 9 of 9 SLH-DSA-SHA2-128s keys | 71,049 bytes | no |
| 12 of 12 ML-DSA-65 + ECDSA P-384 keys | 64,971 bytes | yes |
| 13 of 13 ML-DSA-65 + ECDSA P-384 keys | 70,385 bytes | no |
| 12 of 13: twelve ML-DSA-65 keys and an SLH-DSA-SHA2-128s key | 65,890 bytes | no |

A threshold of up to 12 ML-DSA-65 keys, up to 12 composite keys, or up to 8 SLH-DSA-SHA2-128s keys, fits with as many keys as a set holds: 12 of 16 ML-DSA-65 keys is 63,367 bytes, 12 of 16 composite keys 65,107 and 8 of 16 SLH-DSA-SHA2-128s keys 63,427. The last set fits when its twelve ML-DSA-65 keys sign (63,265 bytes), but not when one of them is lost and the SLH-DSA-SHA2-128s key signs with the other eleven, so it is refused.

The check is on the witness alone. A set that passes it can still be too large to spend once the rest of a transfer is added, its inputs, its outputs and the witnesses of its other inputs, so a wallet that builds a set leaves room for those.

An address cannot be held to these rules when it is paid, as it is only a hash; it is held to them when it is spent. Credits paid to the hash of a set that breaks them cannot be spent, as with a `P2sh` address of a script Platform does not take. A client that derives the address through `AddressKeySet::new` cannot build such a set.

The witness lists every key of the set, in the order the address commits to them:

```rust
AddressWitness::P2pqsh {
    threshold: u8,
    keys: Vec<P2pqshKeyWitness>,
}

pub enum P2pqshKeyWitness {
    Hash { key_type: KeyType, key_hash: Bytes32 },                                // does not sign
    Signature { key_type: KeyType, public_key: BinaryData, signature: BinaryData }, // signs
}
```

It verifies when the set is within the rules, the threshold and the keys hash to the address, and exactly `threshold` keys sign with valid signatures.

A key of a set signs the signable bytes under a context string that names the set, as the context string of its scheme:

```
context = "DASH_PLATFORM_ADDRESS_SET" || P2pqsh     57 bytes, within the 255 of FIPS 204, FIPS 205 and RFC 10073
```

where `P2pqsh` is the 32-byte hash of the address. A signature made for a set is therefore not a witness of the `P2pqkh` address of the same key, nor a signature for another set holding the key, and a witness of that address is not a signature for a set. Without the first, a co-signer who builds a transition that also spends from a signer's own address could reuse the signature it was handed. Without the second, a key held by two sets that are both inputs of one transition would sign for both with one signature. `AddressKeySet::sign` and `AddressKeySet::verify_signature` take the hash of the address, and `AddressWitness::p2pqsh_from_keys` computes it from the threshold and the keys it is given.

Each signature is charged at the verification fee of its key type, and each revealed key and the set are hashed by their SHA-256 blocks. No hash of the signable bytes is charged: these schemes hash the message themselves. There is no stored key for a set: its witness is checked from the transition alone.

A spend from a `P2pqsh` address is gated by the emergency switch of the key type of each key that signs it. A key that does not sign gates nothing, so a set with a backup key of another scheme spends through the backup while the first scheme is switched off.

### Before protocol version 16

A transition that names a `P2pqkh` or a `P2pqsh` address, as an input or as anything it pays to, or that carries a witness of one, is not active before protocol version 16 (`StateTransition::active_version_range`): it is refused while it is decoded, without a fee, as software that predates the address type refuses bytes it cannot decode. That is also what keeps the address type out of state before 16.

## OrchardAddress

The shielded address type is defined in `packages/rs-dpp/src/address_funds/orchard_address.rs`:

```rust
pub struct OrchardAddress(grovedb_commitment_tree::PaymentAddress);
```

It wraps the Orchard protocol's native `PaymentAddress`, which consists of two components:

| Component | Size | Purpose |
|-----------|------|---------|
| Diversifier | 11 bytes | Entropy for deriving unlinkable addresses from a single spending key |
| pk_d | 32 bytes | Diversified transmission key (Pallas curve point) |

Total: **43 bytes**. The Bech32m payload is `0x10 || diversifier || pk_d` -- 44 bytes.

### Key Constants

```rust
const ORCHARD_DIVERSIFIER_SIZE: usize = 11;
const ORCHARD_PKD_SIZE: usize = 32;
const ORCHARD_ADDRESS_SIZE: usize = 43;
const ORCHARD_TYPE: u8 = 0x10;
```

### Diversifiers and Unlinkability

A single Orchard spending key can derive an unlimited number of addresses by varying the diversifier. Each address looks completely unrelated to any other address derived from the same key. Only the holder of the corresponding **Incoming Viewing Key (IVK)** can link them.

This is the fundamental privacy property: a merchant can give every customer a unique address, and no observer can determine that all those addresses belong to the same wallet. The diversifier is the mechanism that makes this possible.

### Differences from Zcash Encoding

Dash's OrchardAddress uses the same 43-byte raw format as Zcash Orchard addresses (identical diversifier + pk_d structure). But the Bech32m encoding is Dash-specific:

- **No F4Jumble**: Zcash applies an F4Jumble permutation before encoding; Dash does not.
- **No Unified Address wrapper**: Zcash wraps Orchard addresses in a Unified Address (UA) envelope with typecodes and length prefixes; Dash uses a simple type-byte scheme.
- **Different HRP**: Zcash uses `u1`; Dash uses `dash`/`tdash`.

The result is simpler, shorter addresses that are not interoperable with Zcash wallets.

### Converting to Orchard's Native Type

The builder functions that construct shielded transactions need the Orchard library's native `PaymentAddress`, not our wrapper. Conversion is straightforward:

```rust
impl From<&OrchardAddress> for PaymentAddress {
    fn from(address: &OrchardAddress) -> Self {
        *address.inner()
    }
}
```

This is used in the shielded builder module (`packages/rs-dpp/src/shielded/builder/`) when adding outputs to an Orchard bundle.

## Address Witnesses

When a transparent address is used as an input (for example, funding a shield transition), the sender must prove ownership. This is done through an `AddressWitness`, defined in `packages/rs-dpp/src/address_funds/witness.rs`:

```rust
pub enum AddressWitness {
    P2pkh {
        signature: BinaryData,
    },
    P2sh {
        signatures: Vec<BinaryData>,
        redeem_script: BinaryData,
    },
    P2pqkh { /* ... */ },          // protocol version 16, see Post-Quantum Addresses
    P2pqkhStoredKey { /* ... */ }, // protocol version 16
    P2pqsh { /* ... */ },          // protocol version 16
}
```

### P2PKH Witnesses

A P2PKH witness contains a single 65-byte recoverable ECDSA signature. The public key is *recovered* from the signature rather than transmitted alongside it -- saving 33 bytes per witness. Verification recovers the public key, hashes it with `Hash160`, and checks the result against the address hash.

### P2SH Witnesses

A P2SH witness contains the signatures and the redeem script. Only standard bare multisig scripts are supported:

```
OP_M <pubkey1> <pubkey2> ... <pubkeyN> OP_N OP_CHECKMULTISIG
```

Constraints:
- Maximum 17 signature entries (`MAX_P2SH_SIGNATURES`) -- 16 keys plus 1 dummy for the CHECKMULTISIG bug
- Only compressed public keys (33 bytes)
- No timelocks, hash puzzles, or custom scripts
- The redeem script must hash to the address: `Hash160(script) == address_hash`

### Verification Cost Tracking

Every witness verification has a measurable cost. The `AddressWitnessVerificationOperations` struct tracks the work:

```rust
pub struct AddressWitnessVerificationOperations {
    pub ecdsa_signature_verifications: u16,
    pub message_hash_count: u16,
    pub pubkey_hash_verifications: u16,
    pub script_hash_verifications: u16,
    pub signable_bytes_len: usize,
    pub keyed_signature_verifications: BTreeMap<KeyType, u16>,
    pub public_key_hash_blocks: u16,
}
```

These counts feed into the fee system. A P2PKH witness costs one ECDSA verification. An M-of-N multisig costs N verifications (all public keys are checked against all signatures, per Bitcoin's CHECKMULTISIG semantics). A P2PQKH witness costs one verification of its scheme and, when it carries its key, the SHA-256 blocks of hashing the key to the address.

## How Addresses Are Used in Shielded Transitions

Each of the five shielded transition types uses addresses differently:

### Shield (Transparent to Shielded)

The sender provides one or more `PlatformAddress` inputs, each with a nonce and a maximum contribution amount. An `AddressWitness` proves ownership of each input. The funds enter the shielded pool and are received by an `OrchardAddress` embedded in the Orchard bundle's encrypted outputs.

```rust
pub struct ShieldTransitionV0 {
    pub inputs: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
    pub input_witnesses: Vec<AddressWitness>,
    pub actions: Vec<SerializedAction>,  // contains encrypted OrchardAddress recipient
    pub amount: u64,
    // ...
}
```

### Shielded Transfer (Shielded to Shielded)

No transparent addresses are involved. The sender spends notes from the shielded pool and creates new notes for the recipient's `OrchardAddress` and a change `OrchardAddress`. Both addresses are hidden inside the Orchard bundle -- only the respective recipients can decrypt them.

```rust
pub struct ShieldedTransferTransitionV0 {
    pub actions: Vec<SerializedAction>,  // spend + output pairs
    pub value_balance: u64,             // fee extracted from pool
    // ...
}
```

### Unshield (Shielded to Transparent)

The sender spends shielded notes and sends the funds to a `PlatformAddress` visible on-chain. The transparent output address is explicitly included in the transition and bound into the Orchard sighash to prevent substitution.

```rust
pub struct UnshieldTransitionV0 {
    pub output_address: PlatformAddress,  // visible transparent recipient
    pub unshielding_amount: u64,
    pub actions: Vec<SerializedAction>,   // spend + change output
    // ...
}
```

### Shielded Withdrawal (Shielded to Core Chain)

Similar to unshield, but the destination is a Core chain script rather than a platform address. The `CoreScript` holds a raw P2PKH or P2SH script that will be used in a Core chain withdrawal transaction.

```rust
pub struct ShieldedWithdrawalTransitionV0 {
    pub output_script: CoreScript,  // Core chain P2PKH or P2SH
    pub core_fee_per_byte: u32,
    pub pooling: Pooling,
    // ...
}
```

### Shield From Asset Lock (Core Chain to Shielded)

An asset lock proof from the Core chain funds the shielded pool directly. The recipient is an `OrchardAddress` inside the Orchard bundle. No `PlatformAddress` inputs are needed -- the asset lock proof substitutes for them.

The transition also carries an optional `surplus_output: Option<PlatformAddress>`. When the consumed asset lock exceeds `shield_amount + pool_fee`, the leftover *surplus* is credited to this platform address; if it is unset, the surplus folds into the fee pools (bounded by `shielded_implicit_fee_cap`). See [Entry-Transition Fees](../fees/shielded-fees.md#entry-transition-fees-shield-shieldfromassetlock-and-shieldfromidentity). Unlike the transparent recipients of `Unshield`/`ShieldedWithdrawal` (which are bound through the Orchard sighash `extra_data` above), `surplus_output` is bound through the state transition's **own** `platform_signable` signature -- it sits before the `signature` field, so it is part of the signed payload and cannot be substituted or truncated after signing. The Orchard `extra_data` therefore does not carry it; what it binds instead is the asset lock itself (see [below](#the-platform-sighash)).

## The Platform Sighash

When transparent fields need to be bound to an Orchard bundle's proof, the platform uses a custom sighash computation defined in `packages/rs-dpp/src/shielded/mod.rs`:

```rust
const SIGHASH_DOMAIN: &[u8] = b"DashPlatformSighash";

pub fn compute_platform_sighash(
    bundle_commitment: &[u8; 32],
    extra_data: &[u8],
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(SIGHASH_DOMAIN);
    hasher.update(bundle_commitment);
    hasher.update(extra_data);
    hasher.finalize().into()
}
```

The `bundle_commitment` is a BLAKE2b-256 hash of the Orchard bundle (per ZIP-244). The `extra_data` binds transparent fields:

| Transition | extra_data |
|-----------|------------|
| Shield | `0x84 \|\| SHA-256(input addresses)` |
| Shield From Identity | `0x85 \|\| identity_id` |
| Shielded Transfer | empty |
| Unshield | `output_address.to_bytes() \|\| amount.to_le_bytes()` |
| Shielded Withdrawal | `output_script.as_bytes()` |
| Shield From Asset Lock | `0x86 \|\| asset lock identifier` |

This binding is critical for security. Without it, an attacker who intercepts an unshield transition could substitute the `output_address` while reusing the valid Orchard proof and signatures. The sighash ensures the Orchard bundle's spend authorization signatures commit to the specific transparent recipient.

The three transitions that only create notes bind something for a different reason. Their bundles have no spends, so they carry no anchor of their own: the proof and the binding signature verify wherever the bundle is submitted. Left unbound, the authorized bundle is a self-contained object anybody could lift out of the mempool and wrap in a transition of their own, paid with their own credits, and any bundle ever published could be replayed. The copier gains nothing — they pay the full amount to the original recipient — but the copy lands a second note with the same commitment and the same nullifier in the credit pool, so only one of the two can ever be spent.

Each of these bundles therefore binds a kind tag and its owner, the thing that funds it and that a third party cannot authorize:

- **Shield**: the SHA-256 of its input addresses, each in its storage encoding (`PlatformAddress::to_bytes`, 21 bytes for a P2PKH or a P2SH address and 33 for a P2PQKH address), in the order the transition serializes its inputs. The nonces and contributed amounts are not included: the owner says who funds the bundle, not which transition carries it.
- **Shield From Identity**: the identity id.
- **Shield From Asset Lock**: the asset lock identifier, the double SHA-256 of the locked 36-byte outpoint (the same value an identity created from that lock would get as its id; the tag keeps the two apart). Because a successful shield consumes the whole lock, a bundle bound to it can land at most once, even when its own sender resubmits it. Binding only the transaction id would not do this, and would let the holder of another credit output of the same lock transaction lift the bundle.

The tags `0x84`, `0x85` and `0x86` sit above the state transition type range, next to the token pools' outputs-only tags `0x80`–`0x83`. The binding starts at protocol version 14; at earlier protocol versions `Shield` and `Shield From Asset Lock` bind nothing, and a client building for one of those versions must bind nothing too. Both sides read the choice from the same version field (`dpp.methods.credit_pool_bundle_binding`), so a client that builds with the network's protocol version produces what that network verifies.

`Shield From Asset Lock` also changes its transition version at protocol version 14: version 1 carries the bound bundle and is the only version 14 admits, while version 0, whose bundle binds nothing, is admitted only up to 13. A version 0 presented at 14, such as one still waiting in the mempool when 14 activates, is refused on its version byte when the transition is decoded, before any proof is verified: nothing is charged and its asset lock stays unspent, so its sender can resubmit it as version 1 from the same lock. Checking its unbound bundle against the bound preimage instead would fail the proof and burn the proof-failure penalty from an honest lock.

The binding does not prevent Faerie Gold. The `rho` of an outputs-only note is the nullifier of its bundle's dummy spend, so a sender who builds and signs a fresh bundle reusing the same dummy spend note and `rseed` gets the same commitment and the same nullifier whatever the preimage binds, and a recipient that counts deposits by commitment credits two payments where only one can be spent. Nor does it stop a `Shield` or `Shield From Identity` funder landing their own bundle twice through a new transition, as a client retrying with a fresh nonce does. Neither is closed: that would need the bundles' dummy nullifiers recorded and checked, which the platform does not do.

The same `compute_platform_sighash` function is used on both sides: the client uses it when signing the bundle, and the platform uses it when verifying.

## Trial Decryption and Address Privacy

A shielded recipient does not appear anywhere in cleartext on-chain. To discover incoming payments, a wallet must attempt **trial decryption** of every new note using its Incoming Viewing Key (IVK).

The process works as follows:

1. The wallet retrieves new note entries from the shielded pool (each entry contains a `nullifier`, `cmx`, and 216-byte `encrypted_note`).
2. For each entry, the wallet constructs a `CompactAction` from the nullifier, commitment, ephemeral public key, and encrypted ciphertext.
3. The wallet attempts trial decryption using `try_note_decryption` with its IVK.
4. If decryption succeeds, the note was addressed to one of the wallet's `OrchardAddress` instances.

The nullifier stored alongside each note is essential -- it provides the `Rho` value needed for decryption. Without it, the Orchard protocol's forward secrecy mechanism would prevent the recipient from recovering the note.

Because a single spending key can generate unlimited `OrchardAddress` instances (via different diversifiers), the IVK-based scan catches all of them in a single pass. The diversifier that was used becomes apparent only after successful decryption.

## Note Encryption Structure

Each `SerializedAction` contains an `encrypted_note` field of 216 bytes:

| Component | Size | Purpose |
|-----------|------|---------|
| epk | 32 bytes | Ephemeral public key for Diffie-Hellman key agreement |
| enc_ciphertext | 104 bytes | Note plaintext encrypted to recipient (ChaCha20-Poly1305) |
| out_ciphertext | 80 bytes | Note encrypted to sender for wallet recovery |

The enc_ciphertext contains the note plaintext (52 bytes), a Dash-specific memo (36 bytes), and the AEAD authentication tag (16 bytes). The memo is smaller than Zcash's 512-byte memos -- Dash uses the `DashMemo` type (36 bytes) rather than `ZcashMemo` (512 bytes), keeping encrypted notes compact.

## Storage in GroveDB

Notes are stored in a BulkAppendTree within the shielded credit pool:

```
AddressBalances / "s" (shielded_credit_pool) /
    [1] notes       -- CommitmentTree (BulkAppendTree)
    [2] nullifiers   -- Tree (spent note markers)
    [5] total_balance -- SumItem
    [6] anchors      -- Tree (block_height -> anchor)
```

Each note entry stores:
```
cmx (32 bytes) || nullifier (32 bytes) || encrypted_note (216 bytes) = 280 bytes
```

The nullifier is stored alongside the note (rather than separately) specifically to support trial decryption. A scanning client needs both the encrypted ciphertext and the nullifier to attempt decryption.

## Rules and Guidelines

**Do:**
- Use `to_bech32m_string()` for user-facing address display. Always include the network parameter.
- Use `to_bytes()` (bincode format) for storage keys and wire serialization.
- Generate a fresh diversifier for each new Orchard payment address to maximize unlinkability.
- Always bind transparent fields into the platform sighash. Forgetting to include the output address in an unshield transition would be a critical vulnerability.

**Do not:**
- Mix up Bech32m type bytes (`0xb0`, `0x80`, `0x00`, `0xd8`, `0x10`) with bincode variant bytes (`0x00`, `0x01`, `0x02`, `0x03`). They serve different purposes and are not interchangeable, and `0x00` appears in both with a different meaning.
- Send credits to a P2PQSH address and expect an app to move them. No shipped signer signs for one (see [Key sets: P2PQSH](#key-sets-p2pqsh)).
- Assume an address is 21 bytes. A P2PQKH or a P2PQSH address is 33. Read bytes from outside with `from_bytes_exact()`.
- Sign a P2PQKH witness under another context string than its form's, or reuse a signature made for one form in another. It will not verify.
- Assume Orchard addresses are interoperable with Zcash. The encoding differs (no F4Jumble, no Unified Address wrapper).
- Use non-standard scripts in P2SH addresses. Only bare multisig (`OP_M ... OP_N OP_CHECKMULTISIG`) is supported.
- Store or transmit the raw spending key. Use the Incoming Viewing Key for scanning and the Full Viewing Key for read-only wallet recovery.
- Attempt trial decryption without the nullifier. The Orchard protocol requires the `Rho` derived from the nullifier to reconstruct the note.
