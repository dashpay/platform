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
numbered 0 through 255. Each entry is 1,371 bytes before Drive adds its block
header. Entries are append-only. There is no public document ID, owner,
recipient, pair index or reference to an exchange. The bucket, block, number
of entries and encrypted bytes are public. An observer can correlate these
with other activity, including a public document identifying the parties.

A sender uses the exchange writer and `PrivateDocumentCreateFromShieldedPool`
version 1 to name the bucket. The generic wallet writer supports only
single-bucket types. It uses a different envelope and version 0, which
always appends to bucket 0. A regular document Batch is
refused with `DocumentTypePrivateError`. The private transition checks the
proof, payment, bucket and entry size. It cannot determine whether the bytes
are a valid exchange. The private entry fee applies with no identity-key read.
An identity balance alone cannot pay for the append.

A version 1 transition names its targets, each a contract, a private type, a
bucket and the entries appended there, and may name up to four. So one
transition can append an exchange and an entry of another contract, such as
the first contact request under the exchange: both land in one block or
neither does, and they pay for one bundle where two transitions pay for two.
The chain then shows that the two entries were written together.

A writer that sends an exchange and a first entry under it together has not
read the exchange back, so it has not checked it against a proof of both
identities' keys at its block. If a key the exchange names was disabled just
before that block, both readers refuse the exchange, and the entry written
under it is paid for and never read.

Registration requires at least one declared property. The schema declares
`exchangeId` at position 0. The entry omits this field and uses the
[exchange layout](#entry-layout-format-version-1) below. The generic
private-document encoder cannot produce this layout.

Each party derives the 32-byte exchange ID from the shared secret `ss`.

```text
exchangeId = SHA-256("Dash/KeyExchange/v1/id" || ss)
```

Concatenate the ASCII label, without a terminator or length prefix, and the
32 raw bytes of `ss`. A fresh encapsulation gives the same pair a new secret
and a new ID. A wallet can index exchanges by the authenticated initiator's
identity and `exchangeId`. For `ss` of 32 copies of `0x11`, `exchangeId` is
`78b6c00524c78024e5537b79d584c665292afb2b1338f6ae373f339e42c18bbb`.

## Keys for a new exchange

The wallet enforces these rules. The chain cannot inspect the encrypted
entry or choose a signing key on the parties' behalf.

| Party | Required identity key | Use |
| --- | --- | --- |
| Initiator | `ECDSA_P384` (10), `AUTHENTICATION`, level `MEDIUM`, no expiry | Sign the exchange. The signature must verify. |
| Recipient | `ML_KEM_768_ECDH_P384` (13), `DECRYPTION`, bound to this contract's `keyExchange` type | Decapsulate the shared secret. |

An existing authentication key qualifies if it meets the signing
requirements. It may be unbound. If it has bounds, verify that they authorize
this contract and type. Never accept a signature of another key type, a
composite key's included: the entry holds a 96-byte signature and no other.
An `ECDSA_P384` key above `MEDIUM` is a temporary key, made to be handed out
for days, and a `MEDIUM` key may carry an expiry too. Neither signs an
exchange, because an exchange outlasts the key that signed it. A budget
alone does not rule a key out: it bounds no time, and an exchange spends
nothing. An initiator without an eligible key must add one before sending.
Receiving alone requires no signing key.

Protocol version 16 permits six keys at identity creation. The SDK's new
identity registers four post-quantum base keys, then the type 13 key bound
to `keyExchange` at key ID 4 and the type 10 signing key, bound to
`keyExchange` too, at key ID 5.

### A classical signature beside a post-quantum secret

The shared secret comes from the hybrid encapsulation, so an entry recorded
today cannot be read by a later quantum computer. The signature says who
sent the exchange, and it is classical: 96 bytes, where the smallest
standard post-quantum signature takes 2,420 and a composite one 3,405. An
entry is paid for by the byte, so this is most of what an exchange costs.

A signature cannot be forged into the past. Drive stamps every entry with
the height and time of the block that appended it, the reader takes both
from a proof, and the sender chooses neither. A forged exchange would have
to be appended at the time it is forged. So an exchange appended while
P-384 holds stays proved for as long as the chain's history does.

The cut-off is the `KeyTypeEcdsaP384` emergency switch. The evonodes turn
ECDSA P-384 off with it once the scheme can no longer be trusted, and the
switch's status records the time of the block that did, `off_since_ms`. The
signature is checked by the two wallets, not by the chain, so the rule is the
readers':

- A reader refuses a version 1 entry whose `block_time_ms` is at or after
  `off_since_ms`. The refusal is final.
- An entry appended before `off_since_ms` stays valid, for a wallet restored
  years later too.
- Off is latched. No vote turns the switch back on and `off_since_ms` never
  changes, so a status proved off decides every entry, whatever block the
  proof is of.
- A status proved not off decides only the entries appended up to the block
  the proof is of. For a later entry the reader reads the status again, and
  defers the entry if the proof is still older.
- A pause of the switch refuses nothing. The status records when a pause ends
  and not when it began, so a reader cannot prove that an entry was appended
  during one, and a pause may end without the switch going off.

The chain keeps accepting entries after the switch is off: an entry is paid
from the shielded pool and signed inside its encrypted bytes, which no node
reads. A writer that appends one then pays for an entry every reader refuses,
so a writer reads the switch's status before it signs and writes nothing once
the switch is off. A status that is not off must be proved at or after the
latest block anything the writer read for the send was proved at: both
identities and its reading of the buckets. A later format version with a post-quantum signature is
what lets identities start exchanges again.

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
   the exchange ID derived from `ss` with the signature.
3. A verified `getPrivateDocumentEntries` page proves the entry's
   `block_height` and `block_time_ms` in Drive's 16-byte header. After
   decryption, require a proof for **each identity** at or after that
   `block_height`. Retry or defer the entry if either proof is older or if
   a proof or key is unavailable. A proof from the preceding block can
   miss a key change. Read the `KeyTypeEcdsaP384` switch's status with a
   proof as well, and apply the cut-off above before anything else: it needs
   neither identity.
4. Look up the exact signing and recipient key IDs from the envelope in
   those proved states. Never substitute the latest key. Check both keys
   against the requirements above, verify the intended recipient and verify
   the signature. Ignore malformed entries, replays and
   invalid signatures. Retain historical keys needed for recovery.
5. Reject the entry if either key's proved `disabled_at`, or the recipient
   key's proved `expires_at`, is at or before the entry's `block_time_ms`.
   Reject it if the signing key has an expiry at all. A later disablement
   leaves earlier entries readable. Never use the query response time or a
   sender-supplied timestamp.

The recipient key's check uses the **currently proved expiry**. An identity
can extend an expired recipient key. If the new expiry falls after the entry
time, a restored wallet can accept an entry that an earlier scan rejected.
The signing key has no such case: it must have no expiry, and Platform gives
none to a key registered without one. Current identity state also lacks a registration timestamp for each key. It cannot establish
when a key was added or the order of registration and append within a block.
The reader therefore checks the keys in the proved state without claiming
that they were eligible at the instant of append.

A private DashPay request uses a separate encrypted entry. Legacy requests
remain readable, with no public fallback for new requests.

### Entry layout, format version 1

The [companion Rust SDK change](https://github.com/dashpay/platform/pull/6809)
implements this layout. `H` is SHA-256, `||` concatenates raw bytes, and every
derived key is 32 bytes. Both seals use a 12-byte all-zero nonce and include
a 16-byte authentication tag. Associated data covers the bytes preceding each
seal, starting at offset 0.

| Offset | Length | Field |
| --- | --- | --- |
| 0 | 1 | Format version, `1`, in clear |
| 1 | 1,137 | `kem_ciphertext`, in clear |
| 1,138 | 48 | `recovery` = ChaCha20-Poly1305(`rk`, nonce 0, first 1,138 bytes, `ss`) |
| 1,186 | 185 | `body` = ChaCha20-Poly1305(`ek`, nonce 0, first 1,186 bytes, plaintext) |

```text
rk = H("Dash/KeyExchange/v1/recovery" || recovery secret || version || kem_ciphertext)
ek = H("Dash/KeyExchange/v1/entry" || ss || version)
```

The plaintext of `body` occupies 169 bytes. Offsets start at its first byte.

| Offset | Length | Field |
| --- | --- | --- |
| 0 | 32 | Initiator identity ID |
| 32 | 32 | Recipient identity ID |
| 64 | 4 | Initiator key ID (type 10), u32 little endian |
| 68 | 4 | Recipient key ID (type 13), u32 little endian |
| 72 | 1 | Bucket |
| 73 | 96 | ECDSA P-384 signature over `m`: `r \|\| s`, 48 bytes each, `s` in the lower half of its range |

Every field has one length, so every entry has the same size, and the body
carries no padding.

The initiator signs `m` as an identity key signs data. Use the raw 32-byte
contract and identity IDs and the UTF-8 bytes of `keyExchange` for `type`.
`u32le` encodes a four-byte unsigned integer in little-endian order.

```text
m = H("Dash/KeyExchange/v1/sign" || version || contract id || u32le(len(type)) || type
      || bucket || exchangeId || initiator id || recipient id || u32le(initiator key id)
      || u32le(recipient key id) || H(kem_ciphertext) || H(recovery))
```

A reader derives `exchangeId` after decapsulation or sender recovery and
includes it in `m` when verifying the signature. This binds the signature
to the shared secret without transmitting the ID.

The clear version byte is authenticated by both seals and the signature.
Reject an entry of another size, an unknown version or a bucket different from
the one the entry was read from. Use fresh encapsulation randomness for every entry,
including retries, so each key is used only once with the zero nonce.

Enumerate the recipient's type-13 keys bound to `keyExchange` in the proved
identity. The current contract-key reference can miss older keys. Apply the
proof-height and key-status checks above. Each candidate can cost one
decapsulation and one authentication check of the 185-byte body per entry.
Decapsulation alone cannot identify the right key. The key that authenticates
the body must match the recipient key ID inside it.

### Sender recovery

The sender must be able to recover `ss` from the entry and the wallet seed
without first knowing the recipient. Bind the recovery data to the
encapsulation and authenticate it before use. Never derive the recovery
secret from a publicly registered identity key or publish its public key.

The recovery secret is the 32-byte private key at the fully hardened path
`m/9'/coin'/5'/8'/identity_index'`: sub-feature 8 of the identities feature,
the next free one after 0 to 7. Here `coin` is the network's coin type and
`identity_index` is the identity's wallet index. The key exchange is a
Platform system that every dapp's private documents go through, so it takes
an ordinary sub-feature number; numbers as high as DIP-15's 65536 and 65537
belong to one dapp. All clients must derive it at this path, because it
determines both sender recovery and the outgoing row.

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

The following fixed inputs reproduce a version 1 entry.

| Input | Value |
| --- | --- |
| Recovery secret | 32 × `0x11` |
| Initiator ID | 32 × `0x22` |
| Recipient ID | 32 × `0x33` |
| Recipient type-13 private key | 112 × `0x44` (64-byte ML-KEM seed, then the P-384 scalar), key ID 3, bound to `keyExchange` |
| Initiator type-10 private key | 48 × `0x55` (the P-384 scalar), key ID 2, `AUTHENTICATION` `MEDIUM` |
| Encapsulation randomness | 80 × `0x77` |

The signature is deterministic (RFC 6979). The recipient and the recovering
initiator obtain the same secret and ID. The application key below uses this
contract, type `keyExchange` and the initiator as writer.

| Output | Value |
| --- | --- |
| Bucket | 108 |
| SHA-256 of the 1,371-byte entry | `792868c7a8c42002db23fe127ffa5520b8376a22e2d8f96f726b6e2900f93c31` |
| `ss` | `df890bcc4bf27de883432d92c362298276f458ce4780a33321e1fc743237450f` |
| `exchangeId` | `6a0691df6d5ffb49d4faa87885ffe1479bf01802848030b213112808f93fd17c` |
| Application key | `d332263f2af89f9cef08047edf1b6e1fbd2a94fcee802b4fdf543b8ff7dd7514` |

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
   cursor. The service can see which pages the wallet requests. A recipient
   reads its own identity whole, to try each of its keys before it can open
   an entry. Once an entry is open, the reader checks it against only the
   keys the entry names of its two identities, proved, never the other
   party's whole identity.
3. On restore, use a verified starting position at the identity's creation
   if available. Otherwise start at position zero. Never skip history based
   only on a hint from a server. The sender must be able to recover outgoing
   entries even when no contact list survives.

### What the serving node learns

The chain does not record who is party to an exchange. The node that serves
a wallet's reads can learn it. A page request names its bucket, and a wallet
asks only for the buckets of its own row and column. To check an entry, the
wallet then fetches the keys the entry names of its two identities, so that
node can link the entry to both parties. A writer's proved read of the
recipient's key, followed by an append in that recipient's column, lets the
node that served the read link the writer's connection to the recipient.
Proofs stop a node from changing what it returns. They do not hide what the wallet asks for. This protocol and
the SDK provide no way to hide these reads; a wallet that must hide its
contacts reads through a node it trusts.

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
application contract ID and the writer's identity ID each occupy 32 raw bytes.
The document type is the UTF-8 name in the application contract, prefixed by
its byte length as a four-byte little-endian integer. The writer is the party
sending the application message, which can be either party to the exchange.

The two parties can derive both directions. Authentication under a derived
symmetric key alone cannot prove which party wrote a message. Keep any
exchange identifier inside the application's authenticated ciphertext.
Publishing it would let observers link uses of the same exchange. These
client conventions require independent cryptographic review before deployment.

## Private documents through an exchange

Two identities that share an exchange write each other private documents of
any private type under its application keys. This is version 2 of the private
document envelope. No identity key is used per entry, and one exchange serves a
pair in both directions and for every contract and type: the application key
takes the contract, the type and the writer. The `dash-sdk` module
`private_document_exchange` seals and reads these entries. It takes the
exchange's secret from the caller, never a private key, and its reader scans
with tag keys alone, taking the secret only to open an entry that matched.

### Entry layout, version 2

An entry of a private type whose `entrySize` is `E` bytes is

| Offset | Length | Field |
| --- | --- | --- |
| 0 | 16 | `tag`, in clear |
| 16 | 16 | `salt`, in clear, 16 fresh random bytes, or computed by the type's own rule ([Writing](#writing)) |
| 32 | `E - 32` | ChaCha20-Poly1305(`k`, nonce 0, `aad`, plaintext), with its 16-byte tag |

```text
use     = the application key above, for the document's contract, type and writer
tag_key = H("Dash/PrivDoc/v2/tag-key" || use)
tag     = H("Dash/PrivDoc/v2/tag" || tag_key || u8(bucket) || u64le(counter))[..16]
k       = H("Dash/PrivDoc/v2/key" || use || u8(bucket) || u64le(counter) || salt)
aad     = "Dash/PrivDoc/v2" || u8(bucket) || tag || salt
```

`bucket` is the bucket of the type's store the entry is appended to, 0 for a
type without buckets. `counter` is the writer's in that bucket: one per entry
it writes under that application key to that bucket, from 0. Each bucket is a
sequence of its own, so a reader can read a type's buckets one at a time, in
any order, and one writer's tags in two buckets have nothing in common. The
plaintext, `E - 48` bytes, is a version
byte `2`, the payload length as a two-byte little-endian integer, the payload
(the type's properties, encoded as version 1 encodes them) and zero padding.
The overhead is 51 bytes: an entry of `E` bytes holds a payload of up to
`E - 51`.

The application key binds the exchange, the contract, the type and the
writer; the bucket and the counter are bound through the tag and `k`; the
authentication
covers the clear tag, salt and bucket and the whole plaintext. A reader
rejects a version other than `2`, a payload length past the plaintext, and
nonzero padding. An entry copied to another bucket, type, contract or
exchange does not open.

### Reading

The tag key recognises entries and opens none. Whoever holds it can tell which
entries are that writer's, under that exchange, contract and type, and can
compute the tags of its later ones. It cannot open them, cannot write one that
opens, and cannot give back the application key or the exchange's secret,
since SHA-256 is one-way. So a wallet keeps each channel's tag key with its
ordinary data, builds the expected tags from it, and takes the exchange's
secret out of its secure store only for an entry whose tag matches.

A reader recognises an entry by its tag, with no trial decryption. It takes a
bucket's entries in append order and opens each match before matching the
entries after it, since only an opened entry moves the counters it expects;
a reader that matches ahead matches those entries again once the pending
matches are opened. A match is judged as the reader stands when it is opened:
one whose counter has left the range by then is passed over, as a fresh match
of it would be. A match whose exchange's secret is out of reach (a locked
device) holds the bucket's cursor at it. For each
writer it follows under each exchange in each bucket it reads (a channel), it
keeps the tags of the counters it expects:

- 32 counters past the highest it has opened from that writer
  (`PRIVATE_DOCUMENT_EXCHANGE_LOOKAHEAD`), and counters 0 to 31 before it has
  opened any. This is part of the convention: writers and readers must agree
  on it.
- 32 counters up to and including the highest it has opened
  (`PRIVATE_DOCUMENT_EXCHANGE_TRAILING`), whether opened already or not.

A counter moves only on an entry that authenticates. An entry whose first 16
bytes copy an expected tag but that does not open changes nothing: the tag
stays expected, and the entry is tried as version 1 or passed over. A tag
stays expected after it is matched, while its counter is in range, so a second
entry under one counter opens too, before or after the range has moved past
it. An entry outside the range is not recognised.

An entry that does not open is not the reader's and is passed over, never an
error; only a local failure is one. Neither version has an explicit version
marker in clear, so version 1 and version 2 entries can share a store. Their
wire formats are not guaranteed to be indistinguishable to an observer. A
reader tries version 2 by the tag, and version 1 only for identities that
still hold the keys it needs.

Anyone can copy an entry's bytes and append them again. A copy in the same
bucket authenticates, so a reader ignores an entry byte-identical to one it
has already opened from that bucket. A copy in another bucket does not
authenticate. A reader knows the entries it opened only while it runs: one
restored from a channel's highest counter reads each bucket on from its
cursor, so it is not handed an entry it read before, and keeps what it reads
by the entry's bucket and position, so a page read twice changes nothing.

A reader judges an entry only once it has read every exchange appended up to
the entry's block. Its exchanges are read to height `H`, the lowest height to
which all the `keyExchange` buckets it reads (its column and its row) are
read: a bucket is read to the height its count was proved at once the cursor
reaches that count, and to the block before an entry the cursor stopped at.
In each bucket of the type's store, the reader handles entries appended at or
below `H`, and its cursor stops at the first entry above it, which it reads
again once `H` has moved. Writers seal only under exchanges proved appended,
or under one the same transition appends, which lands in the entry's own
block. So the exchange of an entry at or below `H` is at or below `H` too: an
entry there that no exchange opens is not the reader's, and no unmatched
entry is kept for a later exchange. A bucket of exchanges that
is held back (a key the wallet cannot use while locked, a proof from before
the entry, a failed read) holds `H`, and so the documents, back with it.

### Writing

Read the bucket you write to, to the current height, first, and take the
highest counter seen there from your identity under that application key plus
one, or 0. A writer reads only that bucket, not the type's other buckets.
Use a fresh random salt for every entry, a retry included, unless the type has a
rule of its own that computes it. Such a rule takes the exchange ID, the bucket,
the counter and the payload under a secret only the writer holds, so two
payloads at one counter never share a salt, and the writer can tell its own
entries from those the other party writes in its direction. DashPay's
`privateContactRequestV2` has one
([Contacts](../../book/src/dashpay/contacts.md#what-a-sender-puts-into-a-privatecontactrequestv2)).

Write under an exchange only once a proof shows it appended: an entry appended
in a block before its exchange's may be passed over by a reader that judged it
before reading that exchange. The one exception is an entry sent in the same transition as its
exchange ([What the chain stores](#what-the-chain-stores)). Both land in one
block or neither does, so a reader that judges the entry has read the
exchange. The writer still takes the risk described there, that both readers
refuse the exchange and the entry is never read.

Two devices of one identity that write at once can take the same counter.
The salts keep each key to one use, so nothing is exposed, but the two
entries carry the same clear tag, which shows anyone that they belong
together. Nothing in either links them to an identity or to other entries.
The rule above avoids it. A writer that skips counters loses its later
entries for a reader until the reader opens one closer, so a writer never
takes more than the highest seen plus one.

### Choosing the bucket

A bucketed type may define its own routing. The recommended default for a
type read through exchanges: every entry written under an exchange, by
either party, goes to the exchange's own bucket reduced to the type's bucket
count `B`.

```text
bucket = exchange_bucket mod B      (exchange_bucket = (row << 4) | column)
```

Both parties know the exchange's bucket: the initiator wrote the exchange
there and the recipient read it there. So each writer's entries under an
exchange form one channel in one bucket, and a reader expects their tags in
that bucket alone. For a type of 256 buckets, a reader finds the entries
written to it and by it in the 31 buckets it already reads for exchanges
(its column and its row), and the serving node learns nothing new from those
reads. For another count, a reader reads its 31 buckets reduced the same way;
for 16 buckets or fewer that is every bucket of the type. The bucket depends
on the recipient's column alone only when `B` divides 16 (1, 2, 4, 8 or 16):
with 10 buckets, row 1 and column 2 (exchange bucket 18) give bucket 8, not
2, so always compute it with the formula. The entries of a pair sit in the bucket of their
exchange, which the timing of the two already shows.

### What an exchange does not protect

There is no forward secrecy. Whoever learns an exchange's secret reads every
document keyed by it, past and future, of every contract and type. Writing a
new exchange is the remedy, and when to rotate is the wallet's policy: when the
recipient's key the exchange was written to is disabled or expires, when a
compromise is suspected, or by its own schedule. Documents keyed by the old
exchange stay readable to both parties.

### Vectors

Both use a shared secret of 32 × `0x11`, its exchange ID, a contract ID of
32 × `0x77` and a writer ID of 32 × `0x22`.

| Input | Type without buckets | Bucketed type |
| --- | --- | --- |
| Document type | `note` | `mail` |
| Counter | 0 | 5 |
| Salt | 16 × `0x33` | 16 × `0x44` |
| Bucket | 0 | 108 |
| Entry size | 128 | 384 |
| Payload | `hello` (5 bytes) | 290 × `0x55` |

| Output | Type without buckets | Bucketed type |
| --- | --- | --- |
| Application key | `1d116486e5d802e911b7ede2b2cfc627ccfd6d22e5f72d0873c72b559bb2c232` | `93c71336d62caa428941dc4228b4d5883f5c094d4c7f3189e016cfe4fec8158e` |
| Tag key | `097f8c3d0a9979fd268826d338e8a0debe7165b889826f57652ff134a3860475` | `d14d5668b0845842ddbaeb2e711017d6d06442a828910ead062d1938a0c64fec` |
| Tag | `645db5e075530067d4f8d9f545082b27` | `744054a5685f964461535b221eee08ad` |
| SHA-256 of the entry | `3b2c083d409f20cf1a41ee4df91ef3daf9303d2ea57ac8d499a233d0e5e18cc0` | `e8cb6cd233f1c2e2926cb26e73a679279f5f5b8bf66f542e574fcb8459d7ff91` |
