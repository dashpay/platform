# SQLite schema — `platform-wallet-storage`

## Why this schema exists

A wallet's **public** state has to survive a restart. This schema is the
on-disk shape of that state: one SQLite file holding many wallets, every
per-wallet row anchored to a `wallet_id`, so a client can reload its UTXOs,
identities, contacts, balances, and sync watermarks without re-scanning the
chain.

## What it stores — and the boundary

The persister stores **public** wallet-state material (UTXOs, transactions,
account registrations, identities, identity public keys, contacts, asset
locks, token balances, DashPay overlays, and platform-address sync
snapshots) in a SQLite database managed by
[refinery](https://crates.io/crates/refinery) migrations.

**No secrets are stored here.** Mnemonics, seeds, and raw private keys never
appear in any column of any table — that is a deliberate boundary, not an
accident of the current row set. The secret-bearing backends live elsewhere;
see [SECRETS.md](./SECRETS.md).

## How integrity is kept

Schema evolution is version-gated by refinery. Every read-write connection turns on `PRAGMA foreign_keys = ON` at open time (`src/sqlite/conn.rs`), so every `ON DELETE CASCADE` clause is active. Deleting a `wallets` row cleans that wallet's metadata along three paths:

- **`wallet_id`-scoped meta** (`meta_wallet`, `meta_contact`, `meta_platform_address`) carries a `wallet_id` column, so `cascade_meta_on_wallet_delete` brooms it directly — regardless of the lifecycle state of any typed parent and even for rows written ahead of (or without) a typed parent.
- **metadata-version rows** (`meta_data_versions`) carry a `wallet_id` column and are cleaned directly by `cascade_meta_data_versions_on_wallet_delete`.
- **identity-scoped meta** (`meta_identity`, `meta_token`) carries no `wallet_id` — only `identity_id` (+ `token_id`). It is cleaned by `cascade_meta_on_identity_delete` (AFTER DELETE ON `identities`), which fires for the wallet's own identities when the FK cascade removes them on a wallet delete.

Deleting an `identities` row — on its own, or cascaded from a wallet delete — additionally fires `cascade_children_on_identity_delete` (V018), which brooms `identity_keys`, `contacts`, `ignored_senders`, and `pending_contact_crypto` by the deleted `identity_id`. That trigger exists because no live foreign key reaches those rows in every case: `identity_keys`' FK to `identities` is compound (`wallet_id, identity_id`), and SQLite's default MATCH SIMPLE skips FK enforcement entirely once ANY column of the child key is NULL, leaving it dormant for an out-of-wallet identity; `contacts` and `ignored_senders` use `owner_id`, while `pending_contact_crypto` uses `owner_identity_id`, with no FK to `identities`. Keying the broom on the identity id alone covers the wallet-owned case too, as an idempotent overlap with the live cascade.

Manual flushes preserve removal/re-addition boundaries as ordered segments inside one transaction. Removal sweeps the previous incarnation before the later segment recreates the identity and its new children; mixed child writes in the removal's own segment are swept with it.

### Orphan metadata and future garbage collection

Any `meta_*` row whose parent object does not exist — because it was never created, or because it was removed via a path the cascade does not cover — may persist indefinitely. This is an accepted limitation that applies to all metadata types and scopes. Examples:

- `meta_identity` / `meta_token` rows written for an `identity_id` that is never synced into `identities`: the cascade fires on `AFTER DELETE ON identities`, so if no `identities` row ever existed the trigger never fires and the metadata remains.
- Any `meta_*` row whose parent object is removed by a mechanism outside the trigger paths (e.g. direct SQL, a future schema path, or a partial-migration edge case).

A future garbage-collection pass is expected to reap orphan metadata — rows with no live parent object older than approximately one week — but no such GC is implemented yet. Callers should not rely on orphan metadata persisting forever, nor assume it will be cleaned up promptly. `meta_global` is intentionally parentless and always survives.

The tables are split into five domain diagrams below. `WALLETS` is the root anchor and appears in each diagram. The diagrams cover 21 of V001's 23 tables; `pending_contact_crypto` and `ignored_senders` appear in the [Tables](#tables) section but are not diagrammed. They show the V001 tables as amended in place by every later migration that changes one of them (the current `core_utxos`, `core_transactions`, `platform_addresses`, and `asset_locks` shapes). Fourteen tables added by later migrations are not yet diagrammed here: `core_address_pool`, `meta_data_versions`, and `meta_store_generation` (V009, plus its V010–V011 `core_address_pool` columns), `invitations` (V003), `shielded_viewing_keys` (V013), `dpns_name_states` (V005), `tracked_masternodes` (V006), the `identity_scan_states` / `identity_scan_failed_indices` pair (V017), `core_transaction_inputs` / `core_transaction_record_originals` (V022), `core_locked_outpoints` (V023), `platform_p2pqkh_addresses` (V025), and `core_credit_key_evidence` (V027) — see the [Migrations](#migrations) log for what each adds in the meantime.

## Diagram 1 — Core / L1 (Bitcoin/Dash layer)

Account registrations, transactions, UTXOs, instant locks, and SPV sync state.

```mermaid
erDiagram
    WALLETS ||--o{ ACCOUNT_REGISTRATIONS : "registers"
    WALLETS ||--o{ CORE_TRANSACTIONS : "records"
    WALLETS ||--o{ CORE_UTXOS : "owns"
    WALLETS ||--o{ CORE_INSTANT_LOCKS : "holds"
    WALLETS ||--o| CORE_SYNC_STATE : "tracks"

    WALLETS {
        BLOB wallet_id PK "32-byte WalletId"
        TEXT network "mainnet | testnet | devnet | regtest"
        INTEGER birth_height "SPV scan start height"
    }

    ACCOUNT_REGISTRATIONS {
        BLOB wallet_id PK
        TEXT account_type PK "standard_bip44 | ... | provider_operator | provider_platform"
        INTEGER account_index PK
        INTEGER key_class PK "discriminator; sentinel 0 unless PlatformPayment"
        BLOB user_identity_id PK "discriminator; sentinel zeroblob(32) unless DashPay"
        BLOB friend_identity_id PK "discriminator; sentinel zeroblob(32) unless DashPay"
        BLOB account_xpub_bytes "bincode: AccountRegistrationEntry, or ProviderKeyAccountEntry for provider_* types"
    }

    CORE_TRANSACTIONS {
        BLOB wallet_id PK
        BLOB txid PK "32-byte Txid"
        INTEGER height "NULL if unconfirmed"
        BLOB block_hash "NULL on height-only rows and while unconfirmed"
        INTEGER block_time "NULL on height-only rows and while unconfirmed"
        INTEGER finalized "0 | 1; always 0 on height-only rows"
        BLOB record_blob "NULL for height-only UTXO rows"
    }

    CORE_UTXOS {
        BLOB wallet_id PK
        BLOB outpoint PK "bincode-encoded OutPoint"
        INTEGER value "satoshis"
        BLOB script "scriptPubKey bytes"
        INTEGER is_sweep_placeholder "1 until funding arrives"
        INTEGER spent "0 | 1"
        BLOB spent_in_txid "set by apply_sweep for an unresolved held input; else NULL"
        INTEGER winner_mined_height "V007: sweep winner's mined height; NULL when unstamped or materialised"
    }

    CORE_INSTANT_LOCKS {
        BLOB wallet_id PK
        BLOB txid PK
        BLOB islock_blob "bincode-encoded InstantLock"
    }

    CORE_SYNC_STATE {
        BLOB wallet_id PK "one row per wallet"
        INTEGER last_processed_height "NULL until first block processed"
        INTEGER synced_height "NULL until first sync"
        BLOB last_applied_chain_lock "encoded ChainLock for rehydration"
        INTEGER chainlock_height "V007: monotonic-max applied chainlock height; NULL until one is applied"
    }
```

## Diagram 2 — Identities + DashPay (Platform L2 identity tree)

Platform identities, their public keys, token balances, and DashPay profiles/payments. Most identity-owned tables have no direct `wallet_id` column and cascade via `wallets → identities → child`; `identity_keys` is the exception — it carries its own `wallet_id` column and two `ON DELETE CASCADE` FKs (one to `wallets`, one to `identities`).

```mermaid
erDiagram
    WALLETS ||--o{ IDENTITIES : "parents"
    WALLETS ||--o{ IDENTITY_KEYS : "owns"
    IDENTITIES ||--o{ IDENTITY_KEYS : "has"
    IDENTITIES ||--o{ TOKEN_BALANCES : "holds"
    IDENTITIES ||--o| DASHPAY_PROFILES : "has"
    IDENTITIES ||--o{ DASHPAY_PAYMENTS_OVERLAY : "overlays"

    WALLETS {
        BLOB wallet_id PK "32-byte WalletId"
        TEXT network
        INTEGER birth_height
    }

    IDENTITIES {
        BLOB identity_id PK "32-byte Platform Identifier"
        BLOB wallet_id FK "NULL = orphan identity (no parent wallet yet)"
        INTEGER identity_index "BIP-32 index; NULL for out-of-wallet identities"
        BLOB entry_blob "bincode-encoded IdentityEntry"
        INTEGER entry_format "V021: 0 = pre-payment-address record, 1 = current"
    }

    IDENTITY_KEYS {
        BLOB identity_id PK
        INTEGER key_id PK "KeyID"
        BLOB wallet_id FK "nullable; denormalised copy of identities.wallet_id, not part of the key"
        BLOB public_key_blob "bincode-encoded IdentityKeyWire (public material only)"
        BLOB public_key_hash "20-byte HASH160 of the key"
        BLOB derivation_blob "reserved typed projection; always NULL today"
    }

    TOKEN_BALANCES {
        BLOB identity_id PK
        BLOB token_id PK "32-byte token contract Identifier"
        INTEGER balance
        INTEGER updated_at "Unix timestamp"
    }

    DASHPAY_PROFILES {
        BLOB identity_id PK "one row per identity"
        BLOB profile_blob "bincode-encoded DashPayProfile"
        INTEGER profile_format "V021: 0 = pre-payment-address record, 1 = current"
    }

    DASHPAY_PAYMENTS_OVERLAY {
        BLOB identity_id PK
        TEXT payment_id PK "transaction-level string key"
        BLOB overlay_blob "bincode-encoded PaymentEntry"
    }
```

## Diagram 3 — Contacts (DashPay social graph)

One unified table for all three states of a DashPay contact relationship — the `state` column (`sent` / `received` / `established`) records the lifecycle stage. It roots on `wallet_id`; `IDENTITIES` is repeated here as a minimal placeholder to show that the `owner_id` / `contact_id` columns are Platform identity identifiers (32-byte blobs), not FK-enforced columns.

```mermaid
erDiagram
    WALLETS ||--o{ CONTACTS : "has"
    IDENTITIES ||--o{ CONTACTS : "relates"

    WALLETS {
        BLOB wallet_id PK "32-byte WalletId"
        TEXT network
        INTEGER birth_height
    }

    IDENTITIES {
        BLOB identity_id PK
    }

    CONTACTS {
        BLOB wallet_id PK
        BLOB owner_id PK "32-byte identity owned by this wallet"
        BLOB contact_id PK "32-byte counterparty identity"
        TEXT state "sent | received | established"
        BLOB outgoing_request "retired by V024; a record it could not move"
        BLOB incoming_request "retired by V024; a record it could not move"
        BLOB outgoing_sender_id "outgoing request; set for sent + established"
        BLOB outgoing_recipient_id
        INTEGER outgoing_sender_key_index
        INTEGER outgoing_recipient_key_index
        INTEGER outgoing_account_reference
        BLOB outgoing_encrypted_account_label "NULL = none"
        BLOB outgoing_encrypted_public_key
        BLOB outgoing_auto_accept_proof "NULL = none"
        INTEGER outgoing_core_height_created_at
        INTEGER outgoing_created_at "milliseconds"
        BLOB outgoing_encrypted_shielded_address "NULL = none"
        BLOB incoming_sender_id "incoming request; set for received + established"
        BLOB incoming_recipient_id
        INTEGER incoming_sender_key_index
        INTEGER incoming_recipient_key_index
        INTEGER incoming_account_reference
        BLOB incoming_encrypted_account_label "NULL = none"
        BLOB incoming_encrypted_public_key
        BLOB incoming_auto_accept_proof "NULL = none"
        INTEGER incoming_core_height_created_at
        INTEGER incoming_created_at "milliseconds"
        BLOB incoming_encrypted_shielded_address "NULL = none"
        TEXT alias "established-only (NULL when pending)"
        TEXT note "established-only (NULL when pending)"
        INTEGER is_hidden "established-only (NULL when pending)"
        BLOB accepted_accounts "bincode-encoded Vec u32; established-only"
        INTEGER payment_channel_broken "established-only; NULL = false"
        INTEGER updated_at "unixepoch() default"
    }
```

> Note: `owner_id` and `contact_id` are Platform identity identifiers stored as BLOBs; they
> are NOT declared `FOREIGN KEY` columns. The relationship to `IDENTITIES` shown above is
> logical — enforced at the application layer, not by SQLite constraints. A pending row is
> `sent` XOR `received` and carries only the matching request; an `established` row sets
> both requests plus the five metadata columns.

## Diagram 4 — Platform addresses + Asset locks (Platform L2 funding)

Platform P2PKH address pool with its sync watermark, and the asset-lock lifecycle table.

```mermaid
erDiagram
    WALLETS ||--o{ PLATFORM_ADDRESSES : "tracks"
    WALLETS ||--o| PLATFORM_ADDRESS_SYNC : "syncs"
    WALLETS ||--o{ ASSET_LOCKS : "issues"

    WALLETS {
        BLOB wallet_id PK "32-byte WalletId"
        TEXT network
        INTEGER birth_height
    }

    PLATFORM_ADDRESSES {
        BLOB wallet_id PK
        BLOB address PK "20-byte HASH160 of the platform P2PKH address"
        INTEGER account_index
        INTEGER address_index
        INTEGER balance "credits"
        INTEGER nonce
        INTEGER as_of_height "Platform-block-height pin (V002); DEFAULT 0 = unknown provenance"
    }

    PLATFORM_ADDRESS_SYNC {
        BLOB wallet_id PK "one row per wallet"
        INTEGER sync_height "monotonically increasing"
        INTEGER sync_timestamp
        INTEGER last_known_recent_block
    }

    ASSET_LOCKS {
        BLOB wallet_id PK
        BLOB outpoint PK "bincode-encoded OutPoint"
        TEXT status "built | broadcast | is_locked | chain_locked | consumed | recovered_from_chain (V004)"
        INTEGER account_index
        INTEGER identity_index
        INTEGER amount_duffs
        BLOB lifecycle_blob "bincode-encoded AssetLockEntry"
    }
```

## Diagram 5 — Per-object metadata (KV)

Per-object-type key/value metadata for arbitrary application-managed
data (aliases, flags, notes, sync hints, ordering — anything the host
app wants to stash alongside a wallet object). One dedicated `meta_*`
table per [`ObjectId`](./src/kv.rs) variant. `meta_global` has no parent
and survives wallet deletion. The other five carry **no foreign key**:
metadata may be written before its parent object is synced into its
typed table. `AFTER DELETE` triggers provide a soft cascade so metadata
never outlives its wallet. Deleting a `wallets` row brooms every
wallet-scoped `meta_*` row by `wallet_id` directly, and the FK cascade
through `identities` brooms the identity-scoped `meta_*` rows by
`identity_id`; both legs key on the id alone, so cleanup is independent
of whether the typed parent ever existed and of any contact's lifecycle
state. Direct deletes of a single `token_balances`, `contacts`, or
`platform_addresses` row also drop the matching metadata. The dashed
edges below denote trigger-based cleanup, not an FK relationship.

```mermaid
erDiagram
    WALLETS ||..o{ META_WALLET : "trigger cleanup (by wallet_id)"
    WALLETS ||..o{ META_CONTACT : "trigger cleanup (by wallet_id)"
    WALLETS ||..o{ META_PLATFORM_ADDRESS : "trigger cleanup (by wallet_id)"
    IDENTITIES ||..o{ META_IDENTITY : "trigger cleanup (by identity_id)"
    IDENTITIES ||..o{ META_TOKEN : "trigger cleanup (by identity_id)"

    META_GLOBAL {
        TEXT key PK "1..=128 chars; no parent (survives wallet delete)"
        BLOB value "opaque bytes; app picks its own serialization"
        INTEGER updated_at "Unix epoch seconds; defaults to unixepoch()"
    }

    META_WALLET {
        BLOB wallet_id PK "no FK; trigger cleanup on wallets delete"
        TEXT key PK
        BLOB value
        INTEGER updated_at
    }

    META_IDENTITY {
        BLOB identity_id PK "no FK; trigger cleanup on identities delete"
        TEXT key PK
        BLOB value
        INTEGER updated_at
    }

    META_TOKEN {
        BLOB identity_id PK "no FK; trigger cleanup on identities delete"
        BLOB token_id PK
        TEXT key PK
        BLOB value
        INTEGER updated_at
    }

    META_CONTACT {
        BLOB wallet_id PK "no FK; trigger cleanup on wallets delete"
        BLOB owner_id PK
        BLOB contact_id PK
        TEXT key PK
        BLOB value
        INTEGER updated_at
    }

    META_PLATFORM_ADDRESS {
        BLOB wallet_id PK "no FK; trigger cleanup on wallets delete"
        BLOB address PK
        TEXT key PK
        BLOB value
        INTEGER updated_at
    }
```

> Note: every `meta_*` table's uniqueness comes straight from its
> composite `PRIMARY KEY` (id column(s) + `key`) — no partial indexes
> and no nullable scope column. The five typed tables carry no FK. On a
> wallet delete the wallet-rooted `AFTER DELETE` trigger brooms the
> wallet-scoped tables (`meta_wallet`, `meta_contact`,
> `meta_platform_address`) by `wallet_id`, and the FK cascade through
> `identities` fires the per-identity trigger that brooms `meta_identity`
> + `meta_token` by `identity_id` — so cleanup reaches every `meta_*`
> row keyed to the wallet even when no typed parent was ever written.

## Tables

### `wallets`

Root anchor for every per-wallet table. Deleting a row cascades to all
direct children; identity-owned children cascade through `identities`.

- `wallet_id` — 32-byte `WalletId` blob; PRIMARY KEY.
- `network` — `"mainnet"` | `"testnet"` | `"devnet"` | `"regtest"`.
- `birth_height` — SPV scan start height; `0` when unknown.

### `account_registrations`

One row per account registered on a wallet (xpub + account type + index).
The `account_xpub_bytes` blob carries the full `AccountRegistrationEntry`
for secp256k1 accounts, or a `ProviderKeyAccountEntry` for the two
provider key-material account types (`'provider_operator'` BLS,
`'provider_platform'` EdDSA — index-less, always `account_index = 0`); the
typed `account_type` / `account_index` columns mirror the common fields for
SQL lookups without blob decoding.

- PK: `(wallet_id, account_type, account_index, key_class, user_identity_id,
  friend_identity_id)` — the last three columns discriminate accounts that
  otherwise share `(account_type, account_index)`: PlatformPayment's
  `key_class` axis, and the DashPay `(user_identity_id, friend_identity_id)`
  pair. Sentinel `0` / `zeroblob(32)` default for account types without
  that axis (including the provider key-material types).
- FK: `wallet_id → wallets(wallet_id) ON DELETE CASCADE`.

### `pending_contact_crypto`

- Identity cleanup: `cascade_children_on_identity_delete` deletes rows by `owner_identity_id`, using `idx_pending_contact_crypto_owner(owner_identity_id)`.

Deferred, signer-dependent contact cryptography operations. The owner,
contact, and operation kind form the deduplication key; `payload` carries the
public-only ciphertext and key-index data needed when a signer becomes
available.

- PK: `(wallet_id, owner_identity_id, contact_id, kind)`.
- FK: `wallet_id → wallets(wallet_id) ON DELETE CASCADE`.
- `kind` CHECK: sourced from
  `sqlite::schema::pending_contact_crypto::KIND_LABELS`.

### `core_transactions`

One row per transaction the wallet has seen. A transaction whose record has not
been persisted still gets a row, carrying only the confirmation height its
UTXOs report — all UTXOs of that transaction share it. `height` is the sole
persisted UTXO confirmation-height source: `NULL` is the sole unconfirmed
marker, and height `0` is a legal confirmed height. On height-only rows,
`record_blob`, `block_hash`, and `block_time` are NULL and `finalized` is `0`;
`finalized` is meaningful only on blob-bearing rows. A blob-bearing row always
takes precedence over a height-only write, even when the latter reports a
different height. `WalletStorageError::CoreTransactionEntryMismatch` detects
typed/blob disagreement. The blob is authoritative and the typed columns are
left exactly as found — **no read path writes**, in either load policy
(pinned by `get_core_tx_record_never_writes`). The policy decides only what
the disagreement costs: under `LoadPolicy::Strict` it aborts the load, under
`LoadPolicy::Recovery` it is logged and counted as
`LoadSite::CoreTransactionColumnDrift` while the blob's values are used.
Repairing the drifted columns is a writer's job, on the next write of that
row.

- PK: `(wallet_id, txid)`.
- FK: `wallet_id → wallets(wallet_id) ON DELETE CASCADE`.
- Index: `idx_core_transactions_height(wallet_id, height)`.

### `core_address_pool`

A live reservation (`used = 0` and `reserved_at IS NOT NULL`) on a
`standard_bip44` or `standard_bip32` receive or change address must have
`key_class = 0`. Strict refuses the file if a standard reservation has another
class. Recovery skips the affected wallet. The check runs when at least one
account of the wallet is restored; without one, nothing can hand the address
out. A release writes to the class-zero primary key,
so restoring a reservation from another class in memory would leave the
original claim on disk.

For an external DashPay payment account, both policies compare each stored
address with the child at its index under the contact's current extended
public key. An address known at a different index in the same pool fails
validation, as does a typed row whose public key does not produce its script.
For a stale contact address, the row stays on disk and the wallet issues
addresses from the current key. Its coins and used marks go through the
bounded funds-account search, so a reciprocal receiving account still claims
them. The loader withholds the unspent outputs no funds account reaches. Load
diagnostics count mismatched rows and withheld outputs per contact using a
wallet-scoped contact tag.

**Known limitation.** This exclusion lasts only while the stale row survives.
The load derives the contact pool through its highest stored index, so the next
payment to that contact persists the whole pool and overwrites every stale row
within the derivation budget. On the next load, if no funds account derives the
old address within the bounded search, `fallback_account`
places its coin in the first funds account and the loader reports
`UnresolvedUtxoAddress`. The balance then includes a coin the wallet cannot
sign for. The contact-account lifecycle writer work tracks this overwrite.
[#6264](https://github.com/dashpay/platform/pull/6264)

### `core_credit_key_evidence`

Ownership evidence for wallet-owned keys paid by asset-lock payload credits
(V027), stored separately from `core_address_pool` so sparse credit-key
observations do not collide with the pool table's derivation budget or
one-time-funding-key restoration invariants.

- PK: `(wallet_id, script_pubkey)` — keyed by script rather than derivation
  index, and unconstrained by `core_address_pool`'s derivation budget.
- FK: `wallet_id → wallets(wallet_id) ON DELETE CASCADE`.
- Index: `idx_core_credit_key_evidence_pool(wallet_id, account_type, account_index, key_class, user_identity_id, friend_identity_id, pool_type, address_index)` for per-pool restoration on load.
- Columns: `account_type`, `account_index`, `key_class`, `user_identity_id`,
  `friend_identity_id`, `pool_type`, `address_index` (`CHECK
  (typeof(address_index) = 'integer' AND address_index BETWEEN 0 AND
  2147483647)`, the integer BIP-32 child-index range, providing the
  coordinates to overlay in-window entries into restored pools), nullable
  `public_key` and `key_type` (with `CHECK ((public_key IS NULL) = (key_type IS
  NULL))`, allowing script-only owned addresses), `state` (`0` = available, `1`
  = reserved, `2` = used), and `reserved_at` (`CHECK ((state = 1) = (reserved_at
  IS NOT NULL))`).
- Conflict precedence is strictly monotonic: `Used (2)` beats `Reserved (1)`
  beats `Available (0)`. Between two `Reserved` observations, the later
  `reserved_at` wins (`0` never beats a non-zero timestamp) across changeset
  merge, batch folding, SQL upsert, recordless upgrades, and pool restore.
  Historical credit-key evidence never inserts into or rewrites
  `core_address_pool`, and candidates contradicting an existing
  `core_address_pool` row (script or typed key) are skipped. Authoritative
  `Used` flips (`addresses_marked_used`) monotonically advance matching
  existing `core_address_pool` rows (`Available` or `Reserved` to `Used`,
  clearing `reserved_at` without inserting missing rows or mutating stored key
  material) as well as matching `core_credit_key_evidence` rows when full
  coordinates, script, and compatible key material match, even in a later
  changeset without a transaction record or evidence row.
  `Domain::CoreAddressPool` bumps only on real pool or effective restored-pool
  mutations (repeat or stale observations are idempotent).
- Excluded accounts (`dashpay_external` and `platform_payment`) are filtered
  before folding or upgrading evidence candidates so an excluded account can
  never occupy the evidence row of a wallet-owned script.
- On load (`restore_pools`), for non-funding pools, entries whose
  `address_index` falls within the pool's shared per-pool derivation ceiling
  (computed once across `core_address_pool` and `core_credit_key_evidence`)
  overlay their `Used` / `Reserved` state onto the derived pool entry
  (preserving the reuse guard). For one-time funding accounts
  (`identity_registration`, `identity_topup`, `identity_topup_unbound`,
  `identity_invitation`, `asset_lock_address_topup`,
  `asset_lock_shielded_topup`), validation-only derivation stays off the live
  issuance pool for both `core_address_pool` and `core_credit_key_evidence`:
  only entries already within the live pool overlay immediately, while
  validated sparse rows above the justified frontier (as well as
  `core_credit_key_evidence` entries beyond the per-pool derivation ceiling or
  belonging to an unregistered one-time funding account, including a wallet
  with an empty account manifest) are not materialized into the live issuance
  pool without confirmed on-chain reachability. Each healthy one-time funding
  pool (`beyond_budget == 0`) advances strictly along the connected
  address-discovery window proven by confirmed on-chain `AssetLockPayload`
  credit outputs in `core_transactions` (neither local `core_address_pool`
  `Used`/`Reserved` rows nor `core_credit_key_evidence` rows alone justify
  advancing the funding frontier); deferred rows reached by that frontier
  overlay monotonically (closing unseen gaps below the highest occupied index),
  while any unreached `Used` or `Reserved` index propagates per concrete
  funding account to `ClientWalletStartState::funding_issuance_floors` so
  subsequent asset-lock builds refuse to reissue keys at or below that index
  (`Available`-only rows, non-funding accounts, and reached/materialized rows
  do not set a floor).
- Ownership checks (`owned_credit_evidence`) query the union of
  `core_address_pool` and `core_credit_key_evidence` (probing the latter only
  when V027 has created it, since V022/V026 run earlier), excluding
  `dashpay_external` and `platform_payment` in both tables, and separately fall
  back to validated tracked lifecycle outpoints (`asset_locks` rows, per
  `(txid, credit_index)`) for credits absent from both tables.

**Known limitations.**

- **V026 / V027 upgrade gap.** V026 re-ran the historical accounting backfill
  before `core_credit_key_evidence` existed, judging credit ownership from
  `core_address_pool` and validated matching `asset_locks` rows. No backfill
  is possible in V027 because historical `core_transactions` blobs record only
  each credit's `script_pubkey`, not whether the wallet owned an unpersisted deep
  key. An asset lock observed before V027 whose own credit key lay beyond the
  last persisted pool snapshot and lacks a validated `asset_locks` row therefore
  stays labeled `Outgoing` after upgrade until a live re-emission supplies the
  ownership evidence.
- **Beyond-budget credit keys after reload.** A credit key whose
  `address_index` sits above its pool's derivation budget (`stored_rows +
  UNSTORED_INDEX_ALLOWANCE`, 10,000 unstored indices) is skipped during
  `restore_pools` and not materialized into the reopened in-memory pool. For
  one-time funding accounts, any skipped `Used` or `Reserved` row still guards
  subsequent funding key issuance via
  `ClientWalletStartState::funding_issuance_floors`, preventing key reuse
  without unbounded derivation. For direction classification, the skipped key
  stays owned for SQLite direction repair (`owned_credit_evidence`, which
  combines `core_address_pool` / `core_credit_key_evidence` scripts with a
  separate fallback to validated tracked lifecycle outpoints), while live
  projection (`credit_ownership`) searches only reconstructed pools plus its
  separate fallback to validated tracked lifecycle outpoints — so a subsequent
  wallet-funded asset lock paying that same beyond-budget credit key without a
  matching tracked lifecycle outpoint projects as `Outgoing` live and repairs to
  `Internal` once persisted to SQLite.
- **Separate state flip before initial credit-key evidence.** A recordless
  `Used` or `Reserved` update written in a separate batch before the first
  write that records the script as a credit key is not retained, because the
  update matches no existing evidence row. The live wallet emits the credit
  key first and state flips later, and a merged changeset containing both
  retains the state.

### `core_utxos`

One row per UTXO, spent or unspent. Owning-account identity is derived from
`core_address_pool` while loading wallet state, and confirmation height is
derived from `core_transactions.height`.

`spent_in_txid` is written only by
`apply_sweep`, naming the winner that took an input a swept loser claimed
but this store had no released record for. It is set to NULL by a trigger
when its referenced `core_transactions` row is deleted (instead of a native
`ON DELETE SET NULL`, which would also null the NOT NULL `wallet_id`
column) — and by a later sweep that releases the same outpoint.

What gates the funding UTXO's own later upsert (`execute_upsert_utxo`) is
the row's shape, not that link: a never-materialised held row (`is_sweep_placeholder = 1`, `spent = 1` — the placeholder `apply_sweep` writes for an input whose
funding this store had not seen) stays spent when the funding arrives, with
or without a `spent_in_txid` (the trigger can null it underneath a live
hold). A materialised row follows the wallet: it knows the coin, any
network-final spender of a coin it knows is wallet-relevant, so its view of
`spent` is authoritative and a re-delivery clears both `spent` and the
link. A delivery through `spent_utxos` onto a placeholder materialises it
the same way instead of marking it in place.

`winner_mined_height` (V007) stamps that claim with the mined height of the
winner named in `spent_in_txid`, and decides the placeholder's lifetime
rather than its existence. A block-context sweep stamps the winner's own
height and `collect_finalized_tombstones` evicts the row once
`min(chainlock_height, synced_height)` reaches it — upstream's
`prune_finalized_observed_spends` boundary, counting applied chainlocks
only. An InstantSend-locked winner that is not yet mined leaves it NULL: the
lock alone settles the input, but it carries no height to key a lifetime on,
so the row resolves only through proof (the funding upsert materialising it,
a later block-context sweep re-stamping it, or a release). The funding
upsert clears the stamp, because a materialised row is the wallet's own coin
held spent and is permanently outside the collector's reach.

- PK: `(wallet_id, outpoint)`.
- FK: `wallet_id → wallets(wallet_id) ON DELETE CASCADE`.
- Index: `idx_core_utxos_spent(wallet_id, spent)`.
- Index: `idx_core_utxos_unmaterialized(wallet_id, winner_mined_height)
  WHERE is_sweep_placeholder = 1` — covers exactly the unmaterialised rows, so
  the collector's per-round scan touches tombstones rather than the
  wallet's full spent history.

### `core_transaction_inputs`

V022 indexes every raw input of each stored transaction, even when its ownership
is not yet known. New historical TXOs locate affected records through this index.
The shared wallet accounting rule updates input/output details, net amount and
direction; it never changes coins, spend claims or finality. Contact-only scripts
are excluded from wallet ownership.

V022 also indexes and repairs existing mined and unmined records using retained
TXOs. Unknown historical ownership is filled when later observations supply it.
No rows are deleted and no sync checkpoint is rewound. The typed backfill uses
the live record decoder, with immutable V019 fixtures pinning codec compatibility.
Type, identifier-width and blob-size gates precede materialization. Strict failure
rolls back the entire migration; Recovery skips an unreadable record without
changing its bytes or partially indexing it. Each record's repair has a savepoint.

- PK: `(wallet_id, txid, outpoint)`.
- FK: `(wallet_id, txid) → core_transactions(wallet_id, txid) ON DELETE CASCADE`.
- Index: `idx_core_transaction_inputs_outpoint(wallet_id, outpoint)`.

### `core_transaction_record_originals`

Append-only archive of the first pre-repair `core_transactions.record_blob`.
Migration and runtime repairs copy original bytes with `INSERT OR IGNORE` before
changing accounting. Later repairs cannot replace this recovery copy.

- PK: `(wallet_id, txid)`.
- FK: `wallet_id → wallets(wallet_id) ON DELETE CASCADE`. The original survives
  deletion of its transaction row.

### `core_instant_locks`

Instant-lock blobs for transactions that are broadcast but not yet
finalized. Rows are removed when the transaction becomes confirmed.

- PK: `(wallet_id, txid)`.
- FK: `wallet_id → wallets(wallet_id) ON DELETE CASCADE`.

### `core_sync_state`

One row per wallet, holding monotonically-advancing SPV sync watermarks and
the last applied ChainLock. `last_processed_height` and `synced_height` are
NULL until the first block is processed. `last_applied_chain_lock` is NULL
until a ChainLock has been applied and flushed.

`chainlock_height` (V007) mirrors `CoreChangeSet::last_applied_chain_lock`
as a monotonic max — the height alone, which this store previously dropped.
It is one half of the finality boundary
`collect_finalized_tombstones` collects sweep tombstones against, so a
tombstone is never collected before a chainlock has been persisted. Only
applied chainlocks reach it. Upstream also prunes its in-memory observed
spends up to the heights of the chainlocks dash-spv holds back during the
initial sync; those are never persisted, so this half can trail upstream's.

- PK: `wallet_id` (single-row-per-wallet).
- FK: `wallet_id → wallets(wallet_id) ON DELETE CASCADE`.
- `last_applied_chain_lock BLOB` — bincode-encoded
  `dashcore::ephemerealdata::chain_lock::ChainLock`; used during rehydration
  to restore `WalletMetadata::last_applied_chain_lock` so asset-lock proof
  generation can use the cached ChainLock from before a restart.

### `identities`

Platform identities, wallet-parented or orphan. `wallet_id` is nullable:
NULL means the identity was written before a parent wallet was registered
(orphan-to-parented promotion via COALESCE on upsert).

Removal (`IdentityChangeSet.removed`) is a physical `DELETE`, scoped to
the flush wallet, and it is terminal: every dependent row goes with it
(see [How integrity is kept](#how-integrity-is-kept)), so re-adding the
same `identity_id` later starts from a blank identity rather than
inheriting the removed one's keys, contacts, or balances. The writer runs
in two halves for this reason — `apply_upserts` sits with the other
identity writers, `apply_removals` runs last in the transaction, after
every identity-scoped child writer, so a changeset carrying both an
upsert and a removal for one identity commits instead of pulling the FK
parent out from under its own child inserts.

`entry_format` (V021) stamps the bincode shape of `entry_blob`: 0 is the
record written before `DashPayProfile` gained its payment addresses, 1 the
current one. The writer always stamps 1; the reader dispatches on the stamp
(`schema::identity_profile_encoding::decode_identity`), so rows written
before V021 stay readable until they are rewritten. The DEFAULT is 1 and the
migration stamps the rows it finds 0, so only pre-V021 rows are ever legacy.

- PK: `identity_id`.
- FK: `wallet_id → wallets(wallet_id) ON DELETE CASCADE` (nullable).
- Index: `idx_identities_wallet(wallet_id)`.
- Index: `idx_identities_wallet_identity(wallet_id, identity_id)` UNIQUE —
  parent key for `identity_keys`' compound FK (SQLite requires the
  referenced columns to carry a UNIQUE index); adds no new restriction,
  since `identity_id` is already `PRIMARY KEY`.

### `identity_keys`

Public identity keys only — no private material. The
`public_key_blob` is a custom wire format (`IdentityKeyWire`) that
pre-encodes the `IdentityPublicKey` via bincode 2 native `Encode/Decode`
to work around a serde-tag incompatibility. `derivation_blob` is a
reserved column for a future typed projection and is always NULL today
(derivation indices live inside `public_key_blob`).

`identities` keys on `identity_id` alone, so an identity has exactly one
owning wallet; `identity_keys.wallet_id` is a nullable, denormalised copy
of that owner, not a discriminator. The PK was narrowed from the wider
`(wallet_id, identity_id, key_id)` — that shape let the same key exist
twice under two different scopes, a state the domain layer
(`IdentityKeysChangeSet`, keyed `(identity_id, key_id)`) cannot express,
and was the enabling condition for duplicate-row corruption. NULL is the
canonical "owned by no wallet" scope, matching `identities.wallet_id`;
because SQLite's default `MATCH SIMPLE` skips FK enforcement entirely when
any child-key column is NULL, a NULL-scoped row's FKs are both dormant —
the `identity_keys_null_scope_requires_unowned_identity{,_on_update}`
triggers (`migrations/V016__identity_keys_null_scope_requires_existing_identity.rs`)
are the only guard against a NULL-scoped key naming a wallet-owned identity.

A trigger change belongs in a new migration that drops and recreates the
trigger; an applied migration is never edited.

- PK: `(identity_id, key_id)`.
- FK: `wallet_id → wallets(wallet_id) ON DELETE CASCADE` (nullable; belt-and-braces — already implied by the compound FK below).
- FK: `(wallet_id, identity_id) → identities(wallet_id, identity_id) ON DELETE CASCADE` (compound; a key may only be filed under the wallet that owns its identity).
- Trigger cleanup: `cascade_children_on_identity_delete` brooms by `identity_id`, closing the dormant case.
- Index: `idx_identity_keys_wallet_identity(wallet_id, identity_id)`.

### `contacts`

All DashPay contact relationships in one table, keyed by lifecycle
`state`. `owner_id` is always the wallet's identity; `contact_id` is the
counterparty. A pending relationship is `sent` (we sent the request) XOR
`received` (we received it) and carries only the matching request; an
`established` relationship carries both requests plus the five metadata
columns (`alias`, `note`, `is_hidden`, `accepted_accounts`,
`payment_channel_broken`; NULL while pending). `accepted_accounts` holds a
bincode-encoded `Vec<u32>`.
`payment_channel_broken` is nullable and read as false when NULL; it is set
when external-account registration permanently fails for a contact and
cleared on a superseding rotation.

A request is stored one column per `ContactRequest` field, as
`outgoing_<field>` and `incoming_<field>` (V024). All of a side's columns are
NULL when the row holds no request on that side, and a write of a request
writes every column of its side. The optional fields
(`encrypted_account_label`, `auto_accept_proof`,
`encrypted_shielded_address`) are NULL when the request has none. A field
`ContactRequest` gains is a column a migration adds.

Each BLOB request column is bounded by the crate's blob cap
(`BLOB_SIZE_LIMIT_BYTES`): a write of a larger field is refused, and a row
holding one is an unreadable row under the load policy.

Three fields of an established contact have no column, because the wallet
derives them and does not need them stored: `contact_account_label`,
`external_account_reference` and `contact_shielded_address` (the shielded
address decrypted from the incoming request's
`encrypted_shielded_address`). A load restores all three as absent. A
contact sweep that has the signer rebuilds the external account of a contact
it is eligible to rebuild (not one whose payment channel is marked broken)
and derives them again; the shielded address comes back only if the request
carries one the wallet accepts. Until then a reloaded contact reports no
shielded address.

`outgoing_request` and `incoming_request` are retired: before V024 they held
each request as a bincode record. V024 moved every record it could decode
into the columns and emptied these two; one is non-NULL only where a
`Recovery` open skipped a record it could not decode. Nothing reads or writes
them.

- PK: `(wallet_id, owner_id, contact_id)`.
- FK: `wallet_id → wallets(wallet_id) ON DELETE CASCADE`.
- Trigger cleanup: `cascade_children_on_identity_delete` brooms by `owner_id` — there is no FK to `identities`.
- Index: `idx_contacts_owner(owner_id)`, the broom's access path (`owner_id` is not the leading PK column).
- `state` CHECK: sourced from `sqlite::schema::contacts::CONTACT_STATE_LABELS`.

### `ignored_senders`

Reversible per-sender DashPay mute records. Each row suppresses all incoming
contact requests from `sender_id` for one owner identity until the row is
deleted; `ignored_at` records when the mute was applied.

- PK: `(wallet_id, owner_id, sender_id)`.
- FK: `wallet_id → wallets(wallet_id) ON DELETE CASCADE`.
- Trigger cleanup: `cascade_children_on_identity_delete` brooms by `owner_id` — there is no FK to `identities`.
- Index: `idx_ignored_senders_owner(owner_id)`, the broom's access path.
- No enum-domain CHECK column.

### `platform_addresses`

Platform P2PKH address pool entries. `address` stores the 20-byte
HASH160; `balance` and `nonce` are the last-synced values from the
Platform layer. `as_of_height` (V002) is the Platform-block-height pin
reconciling proof-attested absolute balances against the recent/compacted
delta stream: a delta recorded at or below the pin is already included in
the absolute and must not be re-applied. `DEFAULT 0` on pre-existing rows
means "unknown provenance" — every delta applies and any pinned absolute
supersedes them.

- PK: `(wallet_id, address)`.
- FK: `wallet_id → wallets(wallet_id) ON DELETE CASCADE`.

### `platform_p2pqkh_addresses`

The post-quantum `P2pqkh` platform addresses a wallet owns (V025), one row
per derived address. A row is keyed by where the address's key is derived:
the platform payment account, the key class, the key type (Platform's
number for it) and the index, every one a hardened level of the path
`m/9'/coin_type'/17'/account'/key_class'/key_type'/index'`. `address` is the
32-byte hash.

No extended public key derives such an address, so a stored wallet cannot
derive one by itself: the row is what lets it show the address and record
its balance, and it is kept when the address holds nothing.

`balance`, `nonce` and `as_of_height` are what Platform is proven to hold
for the address, with the same height pin as `platform_addresses`. All
three are NULL until a proof has spoken for the address; a CHECK keeps them
NULL together. That tells an address no proof has spoken for from one
proven to hold nothing. A write without
a proven state leaves a stored one as it is.

`used` (0 or 1) says the address is known to have held credits at some time.
It is only ever set. An address that was paid and then emptied reads, in the
three columns above, like one that was never paid; the marker keeps the
wallet from offering it again and from forgetting how far its addresses are
in use.

- PK: `(wallet_id, account_index, key_class, key_type, address_index)`.
- UNIQUE: `(wallet_id, address)`.
- FK: `wallet_id → wallets(wallet_id) ON DELETE CASCADE`.
- A slot's address never changes: a write naming another address for a
  stored slot is refused (`WalletStorageError::P2pqkhAddressConflict`).

### `platform_address_sync`

Per-wallet watermark for platform address sync. All three height/timestamp
fields advance monotonically (new values are `max(current, incoming)`).

- PK: `wallet_id` (single-row-per-wallet).
- FK: `wallet_id → wallets(wallet_id) ON DELETE CASCADE`.

### `asset_locks`

Lifecycle tracking for asset-lock outpoints. `status` is a queryable
text column (`built | broadcast | is_locked | chain_locked | consumed`,
widened by V004 to add `recovered_from_chain` — the restore-scan
reconstruction status for a lock rebuilt from a chain-locked on-chain
record, Core finality proven but Platform-side consumption unknown);
`lifecycle_blob` carries the full `AssetLockEntry`. Consumed
locks are **retained permanently** with `status = 'consumed'` (an upsert,
never a `DELETE` — they are not routed through `AssetLockChangeSet::removed`),
so the full lifecycle history stays on disk and remains visible via the
unfiltered inspection reader (`schema::asset_locks::list_active`). The
rehydration feed reads through `schema::asset_locks::load_unconsumed`, which
filters at the SQL level (`status NOT IN ('consumed')`), so a spent one-shot
lock is never resurrected as actionable.

- PK: `(wallet_id, outpoint)`.
- FK: `wallet_id → wallets(wallet_id) ON DELETE CASCADE`.

### `token_balances`

Per-identity token-balance rows, keyed by `(identity_id, token_id)`.
Cascade flows `wallets → identities → token_balances` through the
nullable `identities.wallet_id` link; no direct `wallet_id` column exists.
`apply` writes these rows, but `load()` does not return them today;
`IdentitySyncManager` rebuilds the canonical token-balance copy from Platform.

- PK: `(identity_id, token_id)`.
- FK: `identity_id → identities(identity_id) ON DELETE CASCADE`.

### `dashpay_profiles`

At most one DashPay profile blob per identity. `None` profile maps to a
DELETE rather than a NULL blob — the row is absent, not nulled.
`apply` writes these rows, but `load()` does not return them today;
`DashPaySyncManager` rebuilds the canonical profile from Platform.

`profile_format` (V021) stamps the bincode shape of `profile_blob` the same
way `identities.entry_format` does (0 = pre-payment-address record, 1 =
current); `schema::identity_profile_encoding::decode_profile` is the stamped
reader for the day `load()` grows one.

- PK: `identity_id` (single-row-per-identity).
- FK: `identity_id → identities(identity_id) ON DELETE CASCADE`.

### `dashpay_payments_overlay`

Payment overlay entries for DashPay, keyed by transaction-level
`payment_id` string. Cascade flows through `identities` as with
`token_balances`.
`apply` writes these rows, but `load()` does not return them today;
`DashPaySyncManager` rebuilds the canonical payment-overlay state from
Platform.

- PK: `(identity_id, payment_id)`.
- FK: `identity_id → identities(identity_id) ON DELETE CASCADE`.

### Per-object metadata (`meta_*`)

Six dedicated key/value tables for app-managed metadata, one per
[`ObjectId`](./src/kv.rs) variant. Values are opaque BLOBs — the host app
picks its own serialization (bincode, JSON, protobuf, raw bytes). Shared
across all six: `key` is `TEXT` with `CHECK (length(key) BETWEEN 1 AND
128)`; `value` is `BLOB NOT NULL`; `updated_at` defaults to `unixepoch()`
and is refreshed on every `INSERT … ON CONFLICT DO UPDATE`. Uniqueness
comes from each table's composite `PRIMARY KEY` (id column(s) + `key`).
Public API lives in [`src/kv.rs`](./src/kv.rs); the SQLite implementation
is in [`src/sqlite/kv.rs`](./src/sqlite/kv.rs).

Unlike every other per-wallet table, the five typed `meta_*` tables carry
**no foreign key**: a write succeeds before its parent object exists, so
host apps can attach metadata independently of sync ordering (and a
global-config persister can write to typed scopes whose parent tables
stay empty). Cleanup is instead a soft cascade. Deleting a
`wallets` row fires a wallet-rooted `AFTER DELETE` trigger that
brooms the wallet-scoped tables (`meta_wallet`, `meta_contact`,
`meta_platform_address`) by `wallet_id` — unconditionally, regardless of
whether the typed parent row was ever written or any contact's lifecycle
state. The identity-scoped tables (`meta_identity`, `meta_token`) are
broomed by a *different* leg: the `wallets → identities` FK cascade deletes
each linked `identities` row, and a per-identity `AFTER DELETE` trigger then
brooms by `identity_id`. That leg fires only for identities the wallet
actually owns, so it cleans `meta_token` even when no `token_balances` row
ever existed — but identity-scoped metadata for an identity whose
`identities` row was never written (or is not linked to this wallet)
survives the delete as an orphan (see the orphan-metadata limitation above).
Additional triggers handle direct deletes of a single `token_balances`,
`contacts`, or `platform_addresses` row.

#### `meta_global`

Global metadata with no parent — survives every wallet delete.

- PK: `key`.
- No foreign key, no trigger.

#### `meta_wallet`

Per-wallet metadata. Writable before the wallet exists.

- PK: `(wallet_id, key)`.
- No FK. Cleanup: `cascade_meta_on_wallet_delete` (AFTER DELETE ON `wallets`, by `wallet_id`).

#### `meta_identity`

Per-identity metadata. Writable before the identity exists.

- PK: `(identity_id, key)`.
- No FK, no `wallet_id` column. Cleanup: `cascade_meta_on_identity_delete` (AFTER DELETE ON `identities`, by `identity_id`). Reached on a wallet delete only via the wallet's own `identities` rows; meta for an `identity_id` never synced into `identities` is not wallet-reachable and may persist as an orphan (see [Orphan metadata and future garbage collection](#orphan-metadata-and-future-garbage-collection)).

#### `meta_token`

Per-token-balance metadata. Writable before the token balance exists.

- PK: `(identity_id, token_id, key)`.
- No FK, no `wallet_id` column. Cleanup: `cascade_meta_on_identity_delete` (AFTER DELETE ON `identities`, by `identity_id`) on a wallet/identity delete, plus `cascade_meta_token_on_token_balance_delete` (AFTER DELETE ON `token_balances`) for a direct balance delete. As with `meta_identity`, meta for an `identity_id` never synced into `identities` is not wallet-reachable and may persist as an orphan (see [Orphan metadata and future garbage collection](#orphan-metadata-and-future-garbage-collection)).

#### `meta_contact`

Per-contact metadata for any lifecycle state. Writable before the contact exists.

- PK: `(wallet_id, owner_id, contact_id, key)`.
- No FK. Cleanup: `cascade_meta_on_wallet_delete` (AFTER DELETE ON `wallets`, by `wallet_id`) on a wallet delete, plus `cascade_meta_contact_on_contact_delete` (AFTER DELETE ON `contacts`, any state) for a direct contact delete.

#### `meta_platform_address`

Per-platform-address metadata. `address` is an opaque `BLOB`. Writable
before the address exists.

- PK: `(wallet_id, address, key)`.
- No FK. Cleanup: `cascade_meta_on_wallet_delete` (AFTER DELETE ON `wallets`, by `wallet_id`) on a wallet delete, plus `cascade_meta_platform_address_on_address_delete` (AFTER DELETE ON `platform_addresses`) for a direct address delete.

## Enum-domain CHECK constraints

Five TEXT columns carry a `CHECK (col IN (...))` across five enum
domains. The IN-list is built at migration time from
`pub(crate) const *_LABELS` arrays declared next to each writer function.
Four domains mirror a Rust enum; the fifth (`contacts.state`)
is a synthetic lifecycle label naming which `ContactChangeSet` slot a row
came from:

| Table | Column | Source-of-truth const |
|---|---|---|
| `wallets` | `network` | `sqlite::schema::wallets::NETWORK_LABELS` |
| `account_registrations` | `account_type` | `sqlite::schema::accounts::ACCOUNT_TYPE_LABELS` |
| `pending_contact_crypto` | `kind` | `sqlite::schema::pending_contact_crypto::KIND_LABELS` |
| `asset_locks` | `status` | `sqlite::schema::asset_locks::ASSET_LOCK_STATUS_LABELS` |
| `contacts` | `state` | `sqlite::schema::contacts::CONTACT_STATE_LABELS` |

The const arrays are the single source of truth shared by the writer
mapping functions (`network_to_str`, `account_type_db_label`,
`kind_db_label`, `status_str`, `contact_state_db_label`) and the migration's CHECK
clauses.
Per-module `*_labels_match_enum` unit tests enforce set-equality
between each const and the writer's codomain — drift (a renamed/added
upstream variant) fails the test rather than landing as silent garbage
in the database. The label inventories are intentionally not duplicated
in this document; the source files are canonical.

### Upstream-enum coupling

Two persisted enums live in the external `rust-dashcore` crate
(`key_wallet::Network`, `key_wallet::account::AccountType`). The other two
(`platform_wallet::wallet::asset_lock::tracked::AssetLockStatus` and
`platform_wallet::changeset::PendingContactCryptoKind`) live in-tree;
`AssetLockStatus` also carries a `# Schema coupling` rustdoc block.

Because the upstream definitions cannot be edited from this repository,
the coupling is enforced from the local side instead, by three
mechanisms working together:

1. **Writer rustdoc** in each `sqlite::schema::*` module names the
   upstream enum path so an IDE jump-to-definition lands at it.
2. **Exhaustive `match` arms** in the parity-test variant lists
   (`all_*_variants` functions) cause an upstream-added variant to
   fail compilation here, forcing a writer + LABELS update.
3. **`*_labels_match_enum` unit tests** assert set-equality between
   each `*_LABELS` array and the writer's codomain.

TODO(rust-dashcore): once the upstream `key_wallet` crate is vendored
or the project gains push access there, mirror the in-tree
`AssetLockStatus` `# Schema coupling` doc block on the two upstream
enums so a developer editing them upstream sees the constraint without
having to grep this repo.

## Foreign-key conventions

- All direct-child `wallet_id` columns are `BLOB(32)` references to
  `wallets.wallet_id` with `ON DELETE CASCADE`.
- `identities.wallet_id` is the single nullable FK: NULL means orphan
  (no parent wallet registered yet). The orphan-to-parented promotion
  uses `COALESCE(identities.wallet_id, excluded.wallet_id)` on upsert.
- Identity-owned tables (`token_balances`, `dashpay_profiles`,
  `dashpay_payments_overlay`) have no `wallet_id` column. Cascade reaches
  them via `identities(identity_id)`.
- `identity_keys` is the exception among identity-owned tables: it carries
  a nullable `wallet_id BLOB` column (a denormalised copy of
  `identities.wallet_id`, not part of its `(identity_id, key_id)` PK) and
  two `ON DELETE CASCADE` FKs — a simple `wallet_id → wallets(wallet_id)`
  and a compound `(wallet_id, identity_id) → identities(wallet_id,
  identity_id)` — so a delete on either parent cascades to it. Both FKs go
  dormant together on a NULL-scoped (unowned-identity) row; see
  `identity_keys` under Tables.
- The five typed `meta_*` tables carry **no FK** (writes may precede the parent);
  cleanup is an `AFTER DELETE` soft cascade. A wallet delete fires a wallet-rooted
  trigger that brooms the wallet-scoped `meta_*` tables by `wallet_id`, and the
  FK cascade through `identities` fires a per-identity trigger that brooms the
  identity-scoped ones by `identity_id` — so it cleans transitively and
  parentless rows included.
- `PRAGMA foreign_keys = ON` is set and verified on every read-write connection open.

## Triggers

| Trigger | Fires | Action |
|---|---|---|
| `cascade_meta_on_wallet_delete` | AFTER DELETE ON `wallets` | delete `meta_wallet`, `meta_contact`, `meta_platform_address` rows by `wallet_id` |
| `cascade_meta_data_versions_on_wallet_delete` | AFTER DELETE ON `wallets` | delete `meta_data_versions` rows by `wallet_id` |
| `cascade_meta_on_identity_delete` | AFTER DELETE ON `identities` | delete `meta_identity`, `meta_token` rows by `identity_id` |
| `cascade_meta_token_on_token_balance_delete` | AFTER DELETE ON `token_balances` | delete matching `meta_token` rows (direct balance delete) |
| `cascade_meta_contact_on_contact_delete` | AFTER DELETE ON `contacts` | delete matching `meta_contact` rows (any state; direct contact delete) |
| `cascade_meta_platform_address_on_address_delete` | AFTER DELETE ON `platform_addresses` | delete matching `meta_platform_address` rows (direct address delete) |
| `identity_keys_null_scope_requires_unowned_identity` | BEFORE INSERT ON `identity_keys` WHEN `NEW.wallet_id IS NULL` | abort unless the named identity exists and is itself unowned — the sole guard against a NULL-scoped key naming a wallet-owned (or, since V016, missing) identity, since SQLite's `MATCH SIMPLE` leaves both `identity_keys` FKs dormant whenever a child-key column is NULL |
| `identity_keys_null_scope_requires_unowned_identity_on_update` | BEFORE UPDATE ON `identity_keys` WHEN `NEW.wallet_id IS NULL` | the same guard on the UPDATE path — necessary because the writer's upsert resolves an existing `(identity_id, key_id)` to `DO UPDATE`, which never fires a `BEFORE INSERT` trigger |

## Migrations

Versions **V001-V007 are owned by merged `v4.2-dev` history and are
byte-identical to what it shipped**: refinery keys `refinery_schema_history` by
version and validates an applied migration's checksum against the embedded
migration of the *same* version, so pointing one of those versions at different
DDL would stop every database that applied the original from opening. New work
appends after the highest version here, never onto a published one.

Two guards enforce it: `merged_migration_versions_keep_their_shipped_names`
pins the version-to-name bindings, and `tc_b_031` opens a database created by
`v4.2-dev`'s own binary (`tests/fixtures/v4_2_dev_migrated.db`) and migrates it
the whole way forward.

`V008` is where the rehydration reshape lives. Everything it does was
originally written into V001 in place, which is not available once V001 is
published, so it appends instead: it renames `wallet_metadata` to `wallets`,
rebuilds `account_registrations` and `identity_keys`, drops the two superseded
address tables, and stamps the header `application_id`. Because a `v4.2-dev`
database predates that stamp, `open` accepts an unstamped file whose refinery
history names migrations this binary embeds, and refuses anything else.

Every `CHECK (col IN (...))` domain inside a migration is a frozen literal,
never interpolated from a live `*_LABELS` const: an added enum variant must not
rewrite an applied migration's SQL. Widening a domain means appending a
table-rebuild migration, as V004 does.

| Version | File | Description |
|---|---|---|
| V001 | `V001__initial.rs` | Full base schema: all 23 tables (including the six `meta_*` per-object metadata tables), every index, and the original trigger set. Byte-identical to `v4.2-dev`. |
| V002 | `V002__address_height_pin.rs` | Adds `platform_addresses.as_of_height` (the Platform-block-height pin reconciling proof-attested balances against the delta stream; `DEFAULT 0` = unknown provenance for pre-existing rows). Additive column, no new table. |
| V003 | `V003__invitations.rs` | Adds `invitations` for DIP-13 DashPay invitation lifecycle records, keyed by wallet and outpoint. |
| V004 | `V004__asset_lock_recovered_status.rs` | Widens `asset_locks.status` to add `recovered_from_chain` (the restore-scan reconstruction status: Core finality proven via a chain-locked record, Platform-side consumption unknown). SQLite can't alter a CHECK in place, so the table is rebuilt — widened twin created, rows copied (dropping any orphaned by a wallet deleted while FK enforcement happened to be off), old table dropped and the twin renamed. |
| V005 | `V005__dpns_name_states.rs` | Adds `dpns_name_states` for the DPNS username marketplace: one row per tracked domain document, carrying sale state (`owned \| sold \| transferred`), listed `price`, and `counterparty_id` (buyer/recipient, NULL for `owned` rows). |
| V006 | `V006__tracked_masternodes.rs` | Adds `tracked_masternodes`, keyed by `(network, pro_tx_hash)` and deliberately NOT wallet-scoped — a tracked masternode belongs to no wallet and survives deleting any one of them. `snapshot_json` caches public DML/Platform-identity data only; any key material a user attaches to a tracked node lives in host secure storage, never here. |
| V007 | `V007__utxo_sweep_winner_height.rs` | Adds sweep winner height, chainlock height, and the placeholder index. |
| V008 | `V008__rehydration_base_schema.rs` | The rehydration reshape, appended rather than edited into V001: stamps `application_id`; renames `wallet_metadata` to `wallets` (which rewrites every dependent FK clause and the cascade trigger); rebuilds `account_registrations` with the `key_class` / DashPay identity-pair discriminators, the widened `account_type` domain, and the legacy `standard` label rewritten to `standard_bip44`; drops `account_address_pools` and `core_derived_addresses`; adds `core_sync_state.last_applied_chain_lock`; renames `identities.wallet_index` to `identity_index`; and rebuilds `identity_keys` with its own `wallet_id` scope, a compound FK, and the NULL-scope trigger pair. Both rebuilds sweep orphaned rows first. |
| V009 | `V009__unified.rs` | Adds `core_address_pool` (per-index address-pool rows replacing `core_utxos` script-derivation for the address-reuse guard), `meta_data_versions` (per-`(wallet_id, domain)` cache-invalidation `seq`), and `meta_store_generation` (single-row store-generation token). Additive only. |
| V010 | `V010__pool_public_key.rs` | Adds nullable `public_key` and `key_type` columns to `core_address_pool`, preserving typed pre-derived public keys that a watch-only account cannot regenerate (closes #4113). |
| V011 | `V011__pool_reserved_at.rs` | Adds nullable `core_address_pool.reserved_at` to persist `AddressState::Reserved` timestamps while available and used rows remain unreserved. |
| V012 | `V012__drop_core_utxo_metadata.rs` | Removes unused `core_utxos.account_index` and temporarily drops the cleanup trigger for the transaction-table rebuild; owning-account identity is resolved from `core_address_pool` during reads. |
| V013 | `V013__shielded_viewing_keys.rs` | Adds `shielded_viewing_keys` to persist Orchard full viewing keys by wallet and shielded account. |
| V014 | `V014__single_source_core_confirmation_height.rs` | Rebuilds `core_transactions` with nullable `record_blob` for height-only rows, preserves existing transaction metadata and blobs, and drops `core_utxos.height` so UTXO confirmation height has one authority (#4178). Preserves sweep holds with `is_sweep_placeholder`, rebuilds their partial index, and restores the `spent_in_txid` cleanup trigger. Both source tables are swept of rows orphaned by a wallet deleted while FK enforcement happened to be off, since copying one into the FK-declared twin would abort the whole migration. |
| V015 | `V015__purge_legacy_empty_script_spent_utxos.rs` | Deletes legacy `core_utxos` rows matching `spent = 1 AND length(script) = 0 AND is_sweep_placeholder = 0`, left by a producer that fabricated an empty script for a spend of an output the wallet never recorded. One such row rejects the load of the whole file, since `load_used_addresses` decodes every stored script with no load-policy escape hatch. Balance-neutral: the balance readers select `spent = 0` only. |
| V016 | `V016__identity_keys_null_scope_requires_existing_identity.rs` | Recreates the `identity_keys` null-scope trigger pair (see Triggers above) to also reject a NULL-scoped key naming an identity that does not exist at all, closing the gap where V008's guard caught only the wallet-owned case. |
| V017 | `V017__identity_scan_state.rs` | Adds `identity_scan_states` (one row per wallet: the last gap-limit identity-scan verdict — `complete`, `probed_from`/`probed_through`, `unlocated_gap`) and `identity_scan_failed_indices` (indices probed without an answer, cascading from the verdict row via `wallet_id`). Purely additive; an upgraded database reads back "no verdict recorded" for every wallet until the next scan (dashpay/platform#4365). |
| V018 | `V018__identity_hard_delete.rs` | Retires identity tombstoning. Adds `cascade_children_on_identity_delete` (brooms `identity_keys` / `contacts` / `ignored_senders` / `pending_contact_crypto` by the deleted identity id, covering the rows no live FK reaches) plus its access-path indexes `idx_contacts_owner`, `idx_ignored_senders_owner`, and `idx_pending_contact_crypto_owner`; purges every already-tombstoned identity and its dependents; drops `identities.tombstoned`. |
| V019 | `V019__asset_lock_operation_id.rs` | Adds the nullable `asset_locks.operation_id BLOB` column (CHECK: NULL or exactly 16 bytes) that correlates a wallet-drain operation with its funding outpoint; the lifecycle blob is untouched. Adds the unique partial index `asset_locks_wallet_operation_id` on `(wallet_id, operation_id) WHERE operation_id IS NOT NULL` and the `asset_locks_operation_id_immutable` BEFORE UPDATE trigger, which aborts any change to a non-NULL `operation_id`. Purely additive; existing rows read back NULL. |
| V020 | `V020__asset_lock_shielded_recipient.rs` | Adds the nullable `asset_locks.shielded_recipient BLOB` column (CHECK: NULL or exactly 43 bytes, the raw Orchard address) recording the recipient a shielded asset-lock funding was built to pay, so a resume after restart pays that recipient and refuses another; the lifecycle blob is untouched. Adds the `asset_locks_shielded_recipient_immutable` BEFORE UPDATE trigger, which aborts any change to a non-NULL `shielded_recipient`. Purely additive; existing rows read back NULL and keep accepting the resuming caller's recipient. |
| V021 | `V021__profile_address_encoding.rs` | Adds the encoding stamps `identities.entry_format` and `dashpay_profiles.profile_format` (`INTEGER NOT NULL DEFAULT 1 CHECK IN (0, 1)`) and stamps every row present at migration time 0. `DashPayProfile` gained the core, platform and shielded payment addresses, which widens the positional bincode record embedded in both blobs; the stamp routes each row to the decoder for the shape it carries (`schema::identity_profile_encoding`). |
| V022 | `V022__core_transaction_accounting.rs` | Adds the raw-input index and original-record archive. Backfills all decodable history and repairs accounting from retained TXOs, preserving coins, claims, checkpoints and unrelated wallet state. |
| V023 | `V023__core_locked_outpoints.rs` | Adds `core_locked_outpoints`, one row per `(wallet_id, outpoint)` the wallet keeps out of coin selection: the collateral of a registered masternode, or an outpoint locked by hand. A table of its own rather than a `core_utxos` column, because a lock can exist before its coin and outlives the coin's spend. Deleting the row unlocks the outpoint. Purely additive; an upgraded database starts with no locks. |
| V024 | `V024__contact_request_columns.rs` | Adds one nullable column per `ContactRequest` field for each of a row's two requests (`contacts.outgoing_<field>`, `contacts.incoming_<field>`; 22 columns), including `encrypted_shielded_address` (the DashPay v3 `encryptedShieldedAddress` of a contact request), which no stored request has. A typed step (`sqlite::migrations::v024`) then moves each bincode record in `outgoing_request` / `incoming_request` into the columns and sets the record column NULL. A record that does not decode fails the migration under `Strict`; under `Recovery` it is skipped and stays in its record column, and that side of the row reads as having no request. The two record columns are retired, not dropped. |
| V025 | `V025__platform_p2pqkh_addresses.rs` | Adds `platform_p2pqkh_addresses`, one row per `P2pqkh` platform address a wallet derived, keyed by `(wallet_id, account_index, key_class, key_type, address_index)` with the 32-byte address hash and the address's proven `balance` / `nonce` / `as_of_height` (all NULL until a proof has spoken for it), and a `used` marker that is only ever set. A table of its own rather than rows of `platform_addresses`, whose address is a 20-byte HASH160 and whose index is one of the account's BIP32 pool. Purely additive; an upgraded database starts with no such address. |
| V026 | `V026__core_transaction_credit_accounting.rs` | Re-applies the historical transaction accounting backfill (`sqlite::migrations::v026` delegating to `v022::backfill_accounting_for` with label `V026`) with the credit-aware asset-lock direction rule so databases that ran V022 earlier reclassify foreign-credit asset locks as `Outgoing` while preserving `Internal` for owned credits held in `core_address_pool` or vouched for by validated matching `asset_locks` rows. Preserves `Strict`/`Recovery` policy and per-row savepoints; no schema DDL changes. |
| V027 | `V027__core_credit_key_evidence.rs` | Adds `core_credit_key_evidence`, keyed by `(wallet_id, script_pubkey)`, carrying monotonic credit-key state (`available` / `reserved` + `reserved_at` / `used`), optional public key, and pool coordinates (filtering out excluded accounts `dashpay_external` and `platform_payment` before folding, upgrading, restoring, or ownership reads) so asset-lock ownership evidence lives outside `core_address_pool`'s derivation budget and one-time-key restoration checks. Purely additive; no backfill is possible from history (see `core_credit_key_evidence` above for known limitations). |
