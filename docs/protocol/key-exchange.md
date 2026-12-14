# Private key exchange

The key exchange system contract lets two identities establish one secret for
use by multiple applications. Either party can use it to send a message. The
recipient need not publish a second exchange to reply.

Protocol version 16 installs the contract at genesis or on the first block of
the upgrade. Its ID is `8hhcyo8oyfQmKH3qQUn3WojfC3VPBUBeHz7jw4GELHiu`,
its owner is the all-zero system identity, and its registry entry is
`SystemDataContract::KeyExchange` (13). Earlier versions have no such contract.

## What the chain stores

The contract has one document type, `keyExchange`, with 256 private stores
numbered 0 through 255. Each entry is 5,120 bytes before Drive adds its block
header. Entries are append-only. There is no public document ID, owner,
recipient, pair index or reference to an exchange. The bucket, block, number
of entries and encrypted bytes are public. An observer can correlate these
with other activity, including a public document identifying the parties.

A sender uses the hybrid exchange writer and `PrivateDocumentCreateFromShieldedPool`
version 1 to name the bucket. The generic wallet writer supports only
single-bucket types. It uses a different envelope and version 0, which
always appends to bucket 0. A regular document Batch is
refused with `DocumentTypePrivateError`. The private transition checks the
proof, payment, bucket and entry size. It cannot determine whether the bytes
are a valid exchange. The private entry fee applies with no identity-key read.
An identity balance alone cannot pay for the append. A request in a different
contract requires its own shielded transition.

The schema declares one property, `exchangeId`, because a private type must
declare one to register. The entry does not hold it, and the generic
private-document encoding is not the entry's format: this guide defines that
format. Each party derives the exchange ID from the shared secret `ss` once it
has it:

```text
exchangeId = SHA-256("Dash/KeyExchange/v1/id" || ss)
```

The label is ASCII with no terminator or length. Every encapsulation gives a
fresh `ss`, so every exchange has its own ID, a new exchange between the same
pair included, and only the two parties can compute it. A wallet can key an
exchange by the authenticated initiator's identity and `exchangeId`. For `ss`
of 32 copies of `0x11`, `exchangeId` is
`78b6c00524c78024e5537b79d584c665292afb2b1338f6ae373f339e42c18bbb`.

## Keys for a new exchange

The wallet enforces these rules. The chain cannot inspect the encrypted
entry or choose a signing key on the parties' behalf.

| Party | Required identity key | Use |
| --- | --- | --- |
| Initiator | `ML_DSA_65_ECDSA_P384` (11), `AUTHENTICATION`, level `HIGH` or `CRITICAL` | Sign the exchange. Prefer `HIGH`. Both signature components must verify. |
| Recipient | `ML_KEM_768_ECDH_P384` (13), `DECRYPTION`, bound to this contract's `keyExchange` type | Decapsulate the shared secret. |

An existing base authentication key qualifies if it meets the signing
requirements. It may be unbound. If it has bounds, verify that they authorize
this contract and type. Never use a master key or accept a standalone ML-DSA
or ECDSA signature. An initiator without an eligible composite key must add
one before sending. Receiving alone requires no signing key.

For example, protocol version 16 permits six keys at identity creation.
The SDK's four default base keys are `ML_DSA_65`. Choosing type 11 for the
base `HIGH` authentication key instead would leave two slots for a legacy
DashPay pair. The wallet could then add type 13 in an identity update. If
it keeps all four defaults and the legacy pair, both hybrid keys must be
added later. This example leaves the SDK's registration defaults unchanged.

### Writing and checking an entry

1. Before signing, check that both keys exist, are enabled, have not expired
   and meet the requirements above. The parties must be different identities.
   `requiresIdentityDecryptionBoundedKey: 2` permits multiple recipient keys
   and keeps a pointer to the latest registration. `getIdentitiesContractKeys`
   returns only that current reference for each identity and purpose, even
   if the key has since been disabled. If it is ineligible, enumerate the
   keys in the recipient's proved identity and check each candidate's type,
   purpose, bounds and status. Stop if none qualifies.
2. Encapsulate to the recipient's key. The initiator and recipient obtain
   the same 32-byte secret `ss` by encapsulation and decapsulation. Authenticate
   the parties, their key IDs, the encapsulation, the format, the bucket and
   the exchange ID derived from `ss` with the composite signature.
3. A verified `getPrivateDocumentEntries` page proves the entry's
   `block_height` and `block_time_ms` in Drive's 16-byte header. After
   decryption, require a proof for **each identity** at or after that
   `block_height`. Retry or defer the entry if either proof is older or if
   a proof or key is unavailable. A proof from the preceding block can
   miss a key change.
4. Look up the exact signing and recipient key IDs from the envelope in
   those proved states. Never substitute the latest key. Check both keys
   against the requirements above, verify the intended recipient and verify
   both halves of the signature. Ignore malformed entries, replays and
   invalid signatures. Retain historical keys needed for recovery.
5. Reject the entry if either key's proved `disabled_at` or `expires_at`
   is at or before the entry's `block_time_ms`. A later disablement leaves
   earlier entries readable. Never use the query response time or a
   sender-supplied timestamp.

These checks use the **currently proved expiry**. An identity can extend an
expired signing key. If the new expiry falls after the entry time, a restored
wallet can accept an entry that an earlier scan rejected. Current identity
state also lacks a registration timestamp for each key. It cannot establish
when a key was added or the order of registration and append within a block.
The reader therefore checks the keys in the proved state without claiming
that they were eligible at the instant of append.

A private DashPay request uses a separate encrypted entry. Legacy requests
remain readable, with no public fallback for new hybrid requests.

### Entry layout, format version 1

The SDK writes and reads this layout (`platform_encryption::key_exchange`,
`dash_sdk::platform::key_exchange`). `H` is SHA-256, `||` concatenates raw
bytes, and every derived key is 32 bytes.

| Offset | Length | Field |
| --- | --- | --- |
| 0 | 1 | Format version, `1`, in clear |
| 1 | 1,137 | `kem_ciphertext`, in clear |
| 1,138 | 48 | `recovery` = ChaCha20-Poly1305(`rk`, nonce 0, aad bytes 0..1,138, `ss`) |
| 1,186 | 3,934 | `body` = ChaCha20-Poly1305(`ek`, nonce 0, aad bytes 0..1,186, plaintext) |

```text
rk = H("Dash/KeyExchange/v1/recovery" || recovery secret || version || kem_ciphertext)
ek = H("Dash/KeyExchange/v1/entry" || ss || version)
```

The 3,918-byte plaintext of `body`:

| Offset | Length | Field |
| --- | --- | --- |
| 0 | 32 | Initiator identity ID |
| 32 | 32 | Recipient identity ID |
| 64 | 4 | Initiator key ID (type 11), u32 little endian |
| 68 | 4 | Recipient key ID (type 13), u32 little endian |
| 72 | 1 | Bucket |
| 73 | 3,405 | Composite signature over `m` |
| 3,478 | 440 | Zero padding |

The initiator signs `m` as an identity key signs data:

```text
m = H("Dash/KeyExchange/v1/sign" || version || contract id || u32le(len(type)) || type
      || bucket || exchangeId || initiator id || recipient id || u32le(initiator key id)
      || u32le(recipient key id) || H(kem_ciphertext) || H(recovery))
```

`exchangeId` is the ID derived from `ss`, which the body does not hold. A
reader computes it after decapsulation or recovery, then checks the signature,
which so commits to the secret and not only to the ciphertext.

The version is in clear so a reader knows how to parse a later layout, and it
is bound as associated data of both seals and inside `m`. Refuse an entry of
an unknown version, a padding that is not zero, or a body naming another
bucket than the one the entry was read from. A zero nonce is safe because each
key seals once: `ek` follows from `ss` and `rk` from `kem_ciphertext`, both
fresh for every encapsulation. So the encapsulation randomness must be fresh
for every entry, a retry included.

The recipient tries each of its type-13 keys bound to `keyExchange` that was in
force at the entry's append time. The key's metadata rules out the rest at no
cost. Each key left costs one decapsulation (ML-KEM-768 and ECDH on P-384) and
one ChaCha20-Poly1305 check of 3,934 bytes per entry, because a decapsulation
with the wrong key yields a secret anyway and only the body's tag tells. An
identity holding `n` such keys pays `n` of each for every entry in its column.
Keep one, and disable a replaced key once its exchanges have been read. The key
that opens the body must be the one the body names. The recipient's keys are
found by going through every key of its proved identity, not through
`getIdentitiesContractKeys`, which names one key per identity and purpose and
so misses an exchange written to an older key still in force.

The SDK's reader applies the checks above in this order
(`UnverifiedKeyExchange::verify`). It takes both identities with the height of
the block their proof is of (`Sdk::fetch_key_exchange_identities` fetches them,
once more when a node serves a proof from an earlier block). If either was
proved before the entry's `block_height`, it judges nothing and returns
`KeyExchangeCheck::NotYetProvable`, for the wallet to check the entry again
later; this never refuses the entry. Otherwise it compares each key's current
`disabled_at` and `expires_at` with the entry's `block_time_ms`, which, as said
above, does not establish that the key was eligible at the instant of append.

### Sender recovery

The sender must be able to recover `ss` from the entry and the wallet seed
without first knowing the recipient. Bind the recovery data to the
encapsulation and authenticate it before use. Never derive the recovery
secret from a publicly registered identity key or publish its public key.

The proposed convention in #6840 uses the 32-byte private key at the fully
hardened path `m/9'/coin'/5'/65538'/identity_index'`. Here `coin` is the
network's coin type and `identity_index` is the identity's wallet index.
The path is provisional. All clients must agree on it before deployment
because it determines both sender recovery and the outgoing row.

## Finding entries and restoring a wallet

Wallets use a 16 × 16 grid. The sender writes one copy at the intersection
of its private row and the recipient's public column. The chain accepts any
in-range bucket regardless of the parties.

```text
row    = SHA-256("Dash/KeyExchange/v1/row" || recovery secret || sender id)[0] >> 4
column = SHA-256("Dash/KeyExchange/v1/column" || recipient id)[0] >> 4
bucket = (row << 4) | column
```

Concatenate raw bytes. Labels are ASCII without length or terminator. Each
identity ID and the recovery secret are 32 bytes. Take the upper four bits
of each digest's first byte. For a recovery secret of 32 copies of `0x11`,
a sender ID of 32 copies of `0x22` and a recipient ID of 32 copies of `0x33`,
the digests begin with `0x63` and `0xc4`. Row 6 and column 12 give bucket
108 (`0x6c`).

An entry vector, every input fixed:

| Input | Value |
| --- | --- |
| Recovery secret | 32 × `0x11` |
| Initiator ID | 32 × `0x22` |
| Recipient ID | 32 × `0x33` |
| Recipient type-13 private key | 112 × `0x44` (64-byte ML-KEM seed, then the P-384 scalar), key ID 3, bound to `keyExchange` |
| Initiator type-11 private key | 80 × `0x55` (32-byte ML-DSA-65 seed, then the P-384 scalar), key ID 2, `AUTHENTICATION` `HIGH` |
| Encapsulation randomness | 80 × `0x77` |

Both halves of the composite signature are deterministic, so the entry is too:
bucket 108, SHA-256 of the 5,120 bytes
`36cd3a154bbc70219e4158c9efa7fada6f109b2c1517c68cfb16eff5757840b2`. Its hex is
`packages/rs-sdk/src/platform/key_exchange_entry_v1.hex`. Opened as the
recipient, with the key above, and as the initiator, with its recovery secret,
it gives the same exchange: the IDs and key IDs above, bucket 108,
`ss` = `df890bcc4bf27de883432d92c362298276f458ce4780a33321e1fc743237450f` and
`exchangeId` = `6a0691df6d5ffb49d4faa87885ffe1479bf01802848030b213112808f93fd17c`.
The use key for the key exchange contract, `keyExchange` and the initiator as
writer is `d332263f2af89f9cef08047edf1b6e1fbd2a94fcee802b4fdf543b8ff7dd7514`. The test
`should_reproduce_the_guide_vector` in that module rebuilds all of it.

Rotating an identity key leaves these coordinates unchanged. The public
column narrows the possible recipients. The row is visible in each bucket
number, but computing a particular sender's row requires its recovery secret.
An observer can still correlate traffic in the same row.

A wallet scans the 16 buckets in its column for incoming entries. To restore
both directions it also scans its row, reading their intersection once.
This is 31 buckets for one identity. With uniform traffic this minimizes the
two-way scan among rectangular layouts of 256 buckets that store one copy.
Traffic can be uneven. A wallet with several identities should combine the
bucket sets before fetching them.

1. Check counts first. Use `getPathElements` with proofs enabled at the path
   `[DataContractDocuments, contract ID, [1], UTF-8("keyExchange")]`.
   Each requested key is a single byte. Verify the proof against the signed
   root and read each `PrivateDocumentStore` count. Four batches of 64 keys
   cover every bucket within the query limit of 100. Asking for a particular
   row or column discloses it to the service.
2. Keep a cursor for each bucket. Request proved `getPrivateDocumentEntries`
   V1 pages only where the count has grown. A page proof can include a
   compacted chunk even when there are no new entries. Check the returned
   bucket and positions and process each verified page before advancing the
   cursor. The service can see which pages the wallet requests.
3. On restore, use a verified starting position at the identity's creation
   if available. Otherwise start at position zero. Never skip history based
   only on a hint from a server. The sender must be able to recover outgoing
   entries even when no contact list survives.

## Application keys

Keep the shared secret in the wallet. For each application give it only the
key for its contract, document type and writing direction. The proposed
client convention is

```text
key = SHA-256("Dash/KeyExchange/v1/use" || ss || exchangeId || contract id
              || u32le(len(document type)) || document type || writer id)
```

Here `||` concatenates bytes without separators. The label is ASCII with no
terminator or length. The secret, the exchange ID derived from it, the
application contract ID and the writer's identity ID each occupy 32 raw bytes. The document type is
the UTF-8 name in the application contract, prefixed by its byte length as a
four-byte little-endian integer. The writer is the party sending the
application message, which can be either party to the exchange.

The two parties can derive both directions. Authentication under a derived
symmetric key alone cannot prove which party wrote a message. Keep any
exchange identifier inside the application's authenticated ciphertext.
Publishing it would let observers link uses of the same exchange. These
client conventions require independent cryptographic review before deployment.
