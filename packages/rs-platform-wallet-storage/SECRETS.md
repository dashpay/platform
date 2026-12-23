# Secret storage and the private-key boundary

The SQLite database is meant to be copied and backed up, so it holds no
plaintext key that could move funds. Mnemonics, seeds and private keys live in
`SecretStore`, or in the host's own secure store (Keychain, Android Keystore).

`tests/integration/secrets_scan.rs` rejects secret-like names in the schema and
migrations.

## Exceptions

### The KV metadata API stores caller-supplied plaintext

`KvStore` writes whatever bytes the caller passes, unencrypted, into the
database and every backup of it. Never pass it key material.

### Key exchange secrets, stored wrapped

`key_exchanges.wrapped_secret` holds each key exchange's shared key, encrypted
with ChaCha20-Poly1305 under a random key the host keeps in its secure store.
These keys decrypt DashPay documents and move no funds. Losing the wrapping key
costs one proved read per exchange.

### Viewing keys, stored in plaintext

With the `shielded` feature, the database and its backups hold the Orchard full
viewing keys. They move no funds, but they reveal the wallet's shielded history.

## Deleted wallets and backups

`delete_wallet` overwrites the freed pages, so later backups do not carry the
wallet. Backups taken before the deletion still do, including the one
`delete_wallet` takes first. Delete them yourself if the data must be
unrecoverable. This crate does not encrypt backups.

## Two tiers of protection

| Tier | Protects against | Mechanism |
|---|---|---|
| 1, always on | another local user, a lost laptop, a stolen vault file | the OS keyring, or an Argon2id + XChaCha20-Poly1305 vault file under a passphrase (`file_unprotected` has none and protects nothing) |
| 2, per secret | a full compromise of the tier 1 backend | the secret is encrypted under its own password before the backend sees it |

There is no automatic fallback between backends. `SecretStore::os()` fails on a
headless Linux host with no unlocked Secret Service; use `SecretStore::file`
there. The OS keyring exposes wallet IDs and labels to the same user without an
unlock. The vault file must not be shared between hosts: its lock does not work
over network file systems.

Neither tier protects a secret from a process that can read this process's
memory while it is unlocked.

## What the caller must do for tier 2

An attacker who can write to the backend can replace a protected secret with an
unprotected one of their choice. The stored bytes cannot reveal that, so the
caller has to say what it expects:

| Password given | Stored value | Result |
|---|---|---|
| yes | protected | the secret, or `WrongPassword` |
| yes | unprotected | `ExpectedProtectedButUnsealed`, no bytes returned |
| no | protected | `NeedsPassword` |
| no | unprotected | the secret |
| either | nothing stored | `None` |
| either | unreadable or a newer format | `Corruption` or `UnsupportedEnvelopeVersion` |

- **Record which secrets are protected, and protect that record's integrity.**
  If an attacker can change it, the caller stops passing a password and gets
  the attacker's bytes.
- **Update that record after `reprotect` succeeds.**
- **Rollback is not detected.** An older value sealed under the current
  password still opens. If that matters, keep a version number in
  integrity-protected storage.
- **A lost password cannot be recovered.** Say so in the user interface.
- **Check password strength yourself.** The library only enforces a minimum of
  8 bytes. Against an attacker who holds the backend, the password is the whole
  protection.

## Ambiguous errors

- `WrongPassword` from the OS keyring can also mean a corrupted item.
- `WrongPassphrase` from the vault file can also mean a corrupted header.

## Key shape

| Keyring field | Value |
|---|---|
| `service` | `dash.platform-wallet-storage/` + hex wallet ID |
| `user` | the label, matching `^[A-Za-z0-9._-]{1,64}$` |

## Constraints on the host binary

Each live secret has its own locked, guard-paged memory
(`src/secrets/guarded.rs`, the crate's only `unsafe`). As a result:

- **Every non-empty secret costs at least one locked page**, 4 KiB or 16 KiB
  depending on the host. The limit is not checked: if
  `RLIMIT_MEMLOCK` is too low, the secret is still stored and wiped but can be swapped to disk, and a warning is logged.
- **Hosts with pages above 16 KiB are refused** with
  `HostPageSizeExceedsBudget`.
- **Do not install a custom global allocator** such as `mimalloc` or
  `jemalloc`. Page protection can cover its metadata and crash the process.
- **Build sanitizer, Miri and fuzz jobs without the `secrets` feature.** They
  fail on the guard pages.
