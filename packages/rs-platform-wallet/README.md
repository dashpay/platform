# platform-wallet

A Dash Platform wallet implementation that extends traditional wallet functionality with Platform identity management.

## Overview

`platform-wallet` provides a `PlatformWalletInfo` struct that combines:
- Traditional wallet management from `key-wallet` (UTXOs, addresses, transactions)
- Dash Platform identity management (identities, credits, public keys)

This allows applications to manage both Layer 1 (blockchain) and Layer 2 (Platform) assets in a unified interface.

## Features

- **Wallet Management**: Full support for HD wallets, UTXO tracking, and transaction building
- **Identity Management**: Store and manage multiple Platform identities per wallet
- **SPV Support**: Compatible with SPVWalletManager for light client functionality
- **Identity Metadata**: Track per-identity metadata including credits, revision, and sync status

## Usage

```rust
use platform_wallet::PlatformWalletInfo;
use key_wallet_manager::wallet_manager::WalletManager;
use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
use dpp::prelude::Identifier;

// Create a platform wallet
let wallet_id = [1u8; 32];
let mut wallet = PlatformWalletInfo::new(wallet_id, "My Wallet".to_string());

// Use with WalletManager
let mut manager = WalletManager::<PlatformWalletInfo>::new();

// Add identities (would come from Platform in real usage)
// let identity = load_identity_from_platform();
// wallet.add_identity(identity)?;

// Access wallet information
let balance = wallet.get_balance();
let addresses = wallet.monitored_addresses(Network::Mainnet);

// Access identity information
let identities = wallet.identities(); // Returns IndexMap<Identifier, Identity>
let primary = wallet.primary_identity();

// Access managed identities with metadata
let managed = wallet.managed_identities(); // Returns &IndexMap<Identifier, ManagedIdentity>
for (id, managed_identity) in managed {
    println!("Identity {}: label={:?}, active={}", 
             id, managed_identity.label, managed_identity.is_active);
}

// Manage identity metadata
if let Some(identity) = primary {
    let identity_id = identity.id();
    wallet.identity_manager.set_label(&identity_id, "Primary Identity".to_string())?;
    
    // Credit balance and revision are accessed directly from the identity
    let balance = identity.balance();
    let revision = identity.revision();
}
```

## Architecture

The package is structured as follows:

### Core Components

- **`PlatformWalletInfo`**: Main struct that wraps `ManagedWalletInfo` and adds identity support
  - Implements `WalletInfoInterface` for compatibility with wallet managers
  - Delegates wallet operations to the underlying `ManagedWalletInfo`
  - Manages identities through the `IdentityManager`

- **`IdentityManager`**: Handles storage and management of Platform identities
  - Uses `Identifier` type from DPP for all identity IDs
  - Maintains primary identity selection
  - Stores `ManagedIdentity` instances

- **`ManagedIdentity`**: Combines a Platform Identity with wallet-specific metadata
  - Contains the Platform `Identity` object
  - Last sync timestamp and height
  - User-defined labels
  - Active/inactive status
  - Note: Credit balance and revision are accessed from the Identity itself

## Key Features

### Wallet Operations (via ManagedWalletInfo)
- HD wallet support (BIP32/BIP44)
- UTXO tracking and management
- Transaction building and fee estimation
- Address generation with gap limit
- Multiple account types (standard, coinjoin, identity)

### Identity Operations
- Add/remove identities
- Primary identity selection
- Access identity balance and revision (from Identity object)
- Custom labeling for identities
- Active/inactive status tracking
- Last sync timestamp/height tracking

### Compatibility
- Works with `WalletManager<PlatformWalletInfo>` for standard wallet management
- Works with `SPVWalletManager<PlatformWalletInfo>` for SPV/light client functionality
- Fully compatible with existing `key-wallet-manager` infrastructure

## Core payments spend only final coins

Every Core transaction the wallet builds selects only final coins: those confirmed in a block or InstantSend-locked. A coin still waiting for either is not spent, and that includes the wallet's own change in the mempool. A payment built on change whose parent never reached the network is one no node accepts, and each further send would extend that chain. `core_transaction_builder` sets the requirement, and `CoreWallet::finalize_transaction` sets it again for a builder made any other way. A coin seeded with `TransactionBuilder::add_inputs` that is not final is left out too. It must be final both in the copy that was seeded and in the account when the transaction is finalized, so seed it just before finalizing.

When the final coins fall short and the waiting ones would cover the payment, the build returns `PlatformWalletError::CoreFundsAwaitingFinality { waiting }` and not `CoreInsufficientFunds` or `CorePooledInsufficientFunds`. Nothing was reserved, signed or sent, and the same build can succeed once the coins are final, so a host tells the user to wait and not to add funds. Over the FFI it shares code 22 (`ErrorCoreInsufficientFunds`) with the shortfall; the message starts with "Core funds awaiting finality". An exhaustive `match` on `PlatformWalletError` needs an arm for the new variant.

`CoreWallet::pooled_spendable_balance` and `pooled_max_sendable` count the same coins, so both can be lower than the wallet's confirmed balance, which counts the wallet's own unconfirmed change.

InstantSend usually locks a transaction within seconds. When it does not, change becomes spendable with its block. The wallet sets no limit on the wait: a coin whose transaction the network dropped never becomes final, and builds that need it keep returning `CoreFundsAwaitingFinality` until that transaction is resolved.

## Identity-funded shield recovery

`shielded_shield_from_identity` constructs a wallet-visible activity entry and persists the exact signed transition before broadcasting. If the activity cannot be constructed or the durable retry guard cannot be written, the call fails before broadcast. Once submitted, relay errors and nonce snapshots never make a replacement payment safe: an unused nonce may execute later, and a consumed nonce may belong to the original payment.

Sync retries the original signed bytes until the nonce can no longer execute, then stops broadcasting while keeping the payment pending until its outputs are observed. Another shield from the same identity returns `ShieldedIdentityDebitPending` before building or broadcasting. Account registration also refuses to remove or replace the owner of an unresolved debit; rebind the original account to continue scanning. These guards survive ordinary restarts. Explicitly clearing shielded state or removing the wallet deletes its recovery records and should not be used to retry an unresolved payment.

On restart, registration checks that the viewing keys recover the pending payment's original outputs. Sync resolves the guard from those outputs even if the host lost the live activity record or a scan batch groups several payments together.

If a payment remains unresolved, hosts can inspect `NetworkShieldedCoordinator::identity_debit_recovery_records` and offer explicit recovery through `PlatformWallet::abandon_shielded_identity_debit`. The caller must acknowledge that the original payment may already have executed or could still execute. This stops automatic retries and releases only the selected wallet/account/activity guard; it does **not** cancel the signed transaction or automatically create another payment. A separately authorized new payment may debit the identity again.

Recovery preserves the original signed record with an `Unknown` outcome across restarts and account rebinds. A stale host `Pending` activity is overlaid with `Unknown`; later observation of the original outputs can still confirm it. Neither nonce expiry nor a number of empty scans proves failure. Clearing shielded state is not a recovery action because it deletes these records.

Startup errors distinguish damaged recovery metadata or undecodable signed bytes (`ShieldedRecoveryCorrupted`) from missing/replaced viewing keys (`ShieldedRecoveryKeysRequired`). Failure to recover an output set can also mean damaged ciphertext or output metadata; restore the original keys or a known-good backup before choosing explicit recovery. Invalid SQLite identifiers, nullifiers, and state flags fail startup without deleting their rows. When signed bytes are damaged but the recovery key remains readable, listing retains its account/activity identifiers and leaves the undecodable identity, nonce, and amount absent.

## Private contact request payments after a restart

Before a private contact request's payment can reach the network, the shielded store saves a record of it in its private payment journal: the sender and recipient identities, the request's account reference, the commitment of the entry it appends, the SHA-256 of the whole entry, the position the sender's read of DashPay's private store rested at when it paid, and the nullifiers its spend consumes. The file store writes the journal, and the payment's redrive record, in one transaction on a connection at `synchronous=FULL` with `fullfsync` (on Apple platforms a plain sync does not flush the drive's own cache), so the record survives a crash or a power loss; a record that cannot be saved refuses the payment before anything is broadcast. The journal is kept apart from the spend's notes and redrive record: no note release, redrive removal, undecodable transition, account rebind or purge removes it. A record is removed only when its entry is read back from DashPay's private store and recorded durably, or when the transition provably never left the wallet (refused before anything was sent: no address to send it to, or the SDK's own refusal). An endpoint's answer, a consensus verdict included, proves nothing: no proof or quorum signature backs it, and an endpoint that kept or forwarded the signed transition can answer with any verdict. A record is also discharged once its payment is proven expired, judged against Platform's recorded anchors fetched before the shielded sync pass and proved at a height H: the spend's anchor, which the record keeps with the proved height of the set it was read from, was read at or below H and is absent from the set at H, the pass's note scan covers H, and its entry is absent from DashPay's private store read from the lowest position the records being judged kept through its end, with every page proved at or above H. An entry counts as the record's only when its whole bytes hash to the hash the record keeps: one that only starts with the commitment, which anyone who saw the commitment can append, does not hold the record. A record journaled before the hash and the position were kept matches by its commitment and is read for from the store's start. Whether its inputs are spent does not matter: the transition appends its entry in the block that spends them. A payment that never lands therefore frees its pair once its anchor ages out (Platform keeps an anchor for `shielded_anchor_retention_blocks`, 1000 blocks, and prunes every `shielded_anchor_pruning_interval`, 100 blocks). A restoration that finds a record whose request the sender's tracked request already records or supersedes, as a private sync read it back in a process that ended before discharging it, discharges it. Once a flush of the records under the wallet's id failed for good, the backend dropping what it buffered, no record is discharged on the strength of a tracked request for as long as that wallet stays loaded. Every flush of the id counts, whoever made it: the wallet's own, one through a handle of a wallet removed under the same id since, or the manager's before it publishes a wallet. The count belongs to the storage backend instance and lives as long as it does: every handle made over the instance counts in it, whichever manager gave it out. A backend whose store is the commit is never counted as having lost records, as its flush only notifies the host. The order of sync cursor writes is still kept per manager: two managers that both sync wallets over one backend instance are not supported. A wallet loaded or created under the id after the failure tracks what it read from disk and is not held by it. While the hold stands, no read-back is noted, a read of the entry again included (it finds the request tracked in memory and stores nothing), and a restoration leaves the records it finds settled. A restoration that finds a record whose request its sender does not track rewinds the sender's read to the position the record kept (the store's start for a record that kept none), so the entry is read again, its request recorded, and the record discharged once that is durable. Nothing else, a relay's refusal or a missing redrive record included, discharges a record.

Until a payment's reservation is restored from the journal, nothing shows that the pair is taken: the request's entry is not in DashPay's store until the payment executes. So a wallet sends and accepts no contact request, public or private, while such a payment may be unrestored, and returns `PrivateContactPaymentsNotRestored` (FFI code 72) with nothing read, signed or broadcast. The in-kind accept is held the same way. These hold it:

- In a build with the `shielded` feature, a wallet published, registered or loaded, while no shielded store is configured is held when its persister attests the private scan state: only such a persister lets a private payment be paid, so only its wallet can have journal records that no marker shows, as after the wallet was removed and registered again from the same seed, in this process or a new one. A wallet whose persister does not attest is never held for want of a store. With a store configured, the journal is read as the wallet is published.
- In a build with the `shielded` feature, `load_from_persistor` also holds a wallet that bound a shielded account before (its persisted viewing key shows it). A wallet with no persisted viewing key never bound one, since a bind persists the key before installing anything and refuses when it cannot.
- In a build with the `shielded` feature, a wallet stays held while its last restoration failed, or waits for a busy store.
- In every build, an identity whose private scan state marks a private payment that may be unresolved (`PrivateContactRequestsPosition::private_payments_unresolved`) is held. The wallet stores the marker durably before such a payment may reach the network, flushing a backend that does not commit a store inline. That flush is trusted only when, after it, no other flush of the wallet's records is in progress and none failed since before the marker was stored: one that failed for good dropped what it had taken from the buffer, and one that failed transiently put it back for a later flush, so either way the marker may not be on disk and the payment is refused with nothing paid. The wallet stores the marker cleared once the identity holds no private request it is paying for or has not read back. A loaded hold is kept even when the backend no longer attests the scan state.
- In every build, an identity added to a wallet registered or loaded under an id whose record the backend kept marked after removing the wallet (`ClientStartState::retained_private_contact_scan_states`) is held the same way, before it can send or accept, whether it is added from Platform or by discovery. Only the marker is taken: the record's read position covers requests that went with the wallet's other rows, so the store is read for the identity from its start. A backend declaring `PRIVATE_CONTACT_REQUEST_SCAN_STATE` keeps a marked record through the wallet's removal and any purge of its rows, until a record stored cleared for that wallet and owner replaces it; the wallet never asks for one to be deleted, as `remove_wallet` stores nothing and `remove_identity` refuses while the identity's record is marked.

A private contact request is therefore paid for only over a backend attesting `PRIVATE_CONTACT_REQUEST_SCAN_STATE` (bit 15) together with `ATOMIC_CHANGESETS` (bit 0), the two `PersistenceCapabilities::PRIVATE_CONTACT_SCAN_STATE_RESTART` names, as the scan state is written in changesets that must commit whole: any other refuses the private send and the private accept with `PrivateContactRecoveryUnsupported` (FFI code 73) before anything is sealed or paid, and a marker that is not known to be stored durably refuses the payment too. A payment that may have reached the network keeps its pair held and its marker set whatever its spend's outcome, until its record is removed as above. A pair held so refuses another private payment (`PrivateContactRequestPending`, FFI code 71) and holds public sends and accepts. The wallet holds it, beyond the sender identity, for as long as the journal keeps the payment's record: removing the identity and loading it again does not release it.

The first `PlatformWalletManager::configure_shielded` restores from the journal, with no keys, the payments of every held wallet and of every wallet the journal may keep payments of; a wallet registered or loaded after it is restored as it is published. A repeat call, as a host makes on every bind, never waits for a store that a scan holds: it restores only the wallets still held, each deferred to a task while the store is busy. Binding a wallet's shielded account restores its own, deferring the same way, the wallet held until it succeeds. A contact request refused as not restored first runs one more restoration, which does not wait on the store. A private sync does not restore. A host whose persister attests the private scan state therefore configures the shielded store when it activates the manager, before loading or creating wallets: until then every such wallet's contact requests are refused with 72, and a configure that fails keeps them refused until one succeeds. A host that opens no shielded store this session keeps those wallets' and identities' contact requests refused, and a build without the `shielded` feature keeps the marked identities' refused: the private payment may still execute, and a public request would publish the pair the private one kept off chain. `DashPayView::private_contact_readiness` (FFI `platform_wallet_get_private_contact_readiness`) reads whether the payments are restored, why the last restoration failed if it did, whether the private store was read to its end, and whether a payment may be unresolved (the marker, or a journal record the wallet holds the pair for), so a host shows the wallet's state rather than inferring it from refusals. `DashPayView::private_pair_held` reads one pair's hold as a send decides it.

Every contact request and acceptance, public or private, first reads DashPay's private contact request store for the identity from its cursor to the store's end, with the keys Platform proves the identity holds, so a private request that landed since the last read (from another device of the identity, or a contact's request to it) is seen before the request is decided; the claim of a public pair checks again, in its lock, that the read still reaches the end. A read reaches the end only at the largest store size a page proved to the wallet in this process, in any pass or call, as the store only grows, so a later page from a node behind does not end it early, and after a key change rewinds the read, it counts only when the page that reaches the end was proved at or above the height the earlier read had reached. While the read cannot finish, the request is refused with `PrivateContactStoreNotRead` (FFI code 74), nothing reserved, sealed, paid or broadcast; calling again continues the read. On a network proven below the protocol version that serves private documents, nothing is read. An SDK pinned below that version refuses the read (FFI code 75), whatever the network runs.

A restoration fails closed, every hold staying, when the coordinator is for another network, when a journal record does not read back, when a saved spend's transition does not decode and no journal record accounts for it, when a private contact request payment saved before the journal kept it has no request saved with it, and when an identity is marked as holding an unresolved payment while the wallet's journal is new (the shielded store was deleted or replaced, so it cannot show that payment resolved). The first clears with a store for the wallet's network. A journal record that does not read back is never removed, so it clears only once a known-good store file is restored; one whose wallet id does not read holds every wallet. The undecodable transition and the payment with no request clear once the damaged spend lands or its anchor is pruned, which removes its redrive record, or once a known-good store file is restored; the last one only once a known-good store is restored: removing the wallet and adding it again does not clear it, as the backend keeps the marked record, unless the host discards that record too. The readiness gives the failure's reason while the wallet is held.

A build without the `shielded` feature keeps no shielded store, journal or restoration. What it protects: an identity whose record is marked, loaded or kept through its wallet's removal, sends and accepts no contact request, public or private (72), and every contact request reads the private store to its end first, so a pair whose private request is in the store is never answered or followed publicly. What it does not: it pays for no private request itself (the private send and accept take the payment as a caller's closure), it never lifts a marker's hold (only a shielded build's restoration can show the payment resolved), and nothing but the marker holds a pair whose payment has not landed: a host that discards a marked record leaves that pair unheld.

### Shielded spends whose broadcast may have been delivered

Every shielded spend that consumes notes (shielded transfers, unshields, withdrawals, identity top-ups and creations from the pool, and private document creations) broadcasts in single dispatches and keeps what each one proved: the SDK's own retry loop returns only its last error, which cannot show that an earlier attempt was admitted with its response lost. Any dispatch that reached an endpoint, whatever it answered (a consensus verdict included, which is unauthenticated), or failed in a way that allows delivery, any transport error whatever its gRPC code, makes the whole broadcast possibly delivered. Such a spend waits for its result, and reports `ShieldedSpendUnconfirmed` (FFI code 18) when that wait fails or answers with a verdict, its notes and redrive record kept so the redrive pass resolves it: a host must not pay again with other notes. An identity creation reports `ShieldedBroadcastUnconfirmed` (FFI code 17) instead, carrying the identity's derived id. Each dispatch of an identity creation's first broadcast goes to one node, through an SDK scoped to it (`Sdk::scoped_to_address`, the shared address list unchanged); a node that admitted it, or answered that it already holds it, is the only one asked about it afterwards: the result wait, the identity read and, when the identity is not found, the proven outcome reads (`Sdk::state_transition_outcome`, then the identity), as the outcome API's privacy note asks. Every nullifier spent and the identity absent at or above the height they were spent by reports `ShieldedIdentityCreateInputsConsumed` (FFI code 91) instead: it can never execute and did not create its identity. Its notes, record and activity row are kept as for an unconfirmed creation until a scan sees the notes spent: the error describes what the reads proved, not what history shows, and a scan may confirm the row from the outputs Platform's paid failure path appends. The reads do not say what spent the notes; Platform's paid failure path for a Type 20 is one possible cause and, for a create of two or more notes, the same notes spent by another transition is another (a single-note create also carries a padding nullifier no other transition spends, so such a spend leaves it unconfirmed). With no node known to hold it, nothing is read and it stays unconfirmed. Earlier versions reported these verdicts and transport failures as `ShieldedBroadcastFailed` (FFI code 16). Only a spend refused before anything was sent reports `ShieldedBroadcastFailed` and releases its notes at once. The dispatches stay within the SDK's configured retry budget: one dispatch and its retries. A re-broadcast refused by a node does not prove that no other node holds the original, so the redrive pass keeps such a spend's notes reserved until it lands or its anchor is pruned. A shield from Platform addresses broadcasts the same way and reports `ShieldedSpendUnconfirmed` (FFI code 18), not `AddressNonceMismatch` (FFI code 21) or `ShieldedBroadcastFailed`, once a dispatch may have reached a node and its result does not read its inputs spent; it consumes no notes and keeps no record of its signed transition, so its activity row stays pending until the scan sees its note: a retry would sign a second shield with the inputs' next nonces. Only a shield from an identity keeps its own handling (see "Identity-funded shield recovery" above).

### Shielded tips to a DashPay username

A tip is an ordinary shielded transfer to the shielded address a DashPay profile publishes (`profile.shieldedAddress`: 43 raw bytes, the 11-byte diversifier followed by the 32-byte transmission key; text encoding belongs to the user interface). The profile does not prove its owner can spend from the address, and a payer is anonymous to the receiver unless the memo says otherwise. No contact request is involved. The wallet decides everything a payment screen would otherwise decide for itself (`wallet/shielded/tip_payment.rs`), and the FFI, Swift and Kotlin layers only pass values through:

- **The amount.** `parse_shielded_tip_amount` turns the text the user typed in DASH into exact credits: ASCII digits with one optional `.` or `,` separator, refusing signs, grouping, exponents, zero and fractions finer than one credit. A host shows the parsed amount in its confirmation, not the typed text.
- **The recipient.** `PlatformWallet::review_shielded_tip(coordinator, source, username, expected_identity)` (`source` is the payer the send will name; `None` for a name the user typed, `Some(&contact_id)` for a tip started from a saved contact, below) resolves the DPNS name and fetches the profile with proof, and returns the recipient (identity id and address), how it compares with the recipient this payer last confirmed for the name (`New`, `Unchanged`, `Changed` with the previous one, to warn about, or `MaybePaid` with the recipient of an earlier tip that may have been paid), and whether an earlier shielded payment to it is unresolved. Recipients are kept in the shielded store per wallet, paying account and the name's normalized label; an identity's own account is keyed as the identity however the source names it. Rows kept by v5.1 (one per wallet and name) are migrated as a baseline every payer of the wallet compares against until its own confirmation replaces it. A tip's recipient is staged in the same write as its transfer's saved record. It is confirmed only once the transfer's own transition is proven executed (the send saw it, a scan reads its own action spending its note, or the transfer is seen on chain); the transfer proven unable to execute (never delivered, its anchor pruned while its notes are unspent, its note spent by another transfer) drops it and leaves the confirmed one. Notes merely seen spent (a scan, a restored snapshot) prove neither: the record goes and the recipient stays undecided. A staged recipient whose record is gone undecided (a shielded Clear, a bind that dropped its account) is reported as `MaybePaid`: nothing is sent again unless the user confirms. A sent tip whose recipient cannot be written is reported as `ShieldedSpendUnconfirmed`, never as a success. A shielded Clear keeps the rows, and removing the wallet drops them.
- **The send.** `PlatformWallet::send_shielded_tip` takes the reviewed recipient back, resolves the name and the profile again, and refuses the tip when either changed. It never falls back to a transparent address. It takes an admission from `PlatformWallet::admit_shielded_tip`, which never waits and admits one tip per wallet at a time: take it before resolving the seed (a host may prompt for it), so a second request cannot wait behind the first and pay again. `PlatformWalletManager::shielded_tip_sender` gives a `ShieldedTipSender` that sends the tip and requests a shielded sync when the tip may have left the wallet; the C export uses it. `PlatformWallet::send_shielded_tip_with_plan` (and `ShieldedTipSender::send_with_plan`) sends the same tip against the digest of a plan the user confirmed (`shielded_plan_spend`): it spends exactly that plan's notes, or is refused with `ShieldedPlanChanged` (FFI code 77) with nothing sent, after every other check of the tip, and the recipient on file stays as it was.
- **The paying account.** `ShieldedTipSource::Identity(id)` pays from the identity's own shielded account, at the slot the seed proves the identity holds. The proof is made before the recipient is resolved and again once the transfer has claimed its notes, before anything is built or sent: claiming them can wait for a scan, and a tip whose source no longer stands by then releases its notes and is refused. `ShieldedTipSource::Account(n)` pays from an ordinary account, or from the identity account of a slot that holds no identity (the funds of an identity the wallet no longer holds); the account of a slot that holds an identity is refused there.
- **Whether it may be sent.** A tip is refused with `ShieldedTipPending` (FFI code 85), before anything is selected or built, while another tip from the wallet is admitted, and while an earlier shielded transfer to the recipient may still execute: one to its current address, or to the address last confirmed or staged for the name by the payer, which the recipient may have replaced since, and while an earlier tip from the payer to the name still has its saved record. Beyond the saved record every shielded spend already has (above), only the recipient staged with a tip's record is kept for this: the address a saved transfer pays is read back from its signed transition with the paying account's outgoing viewing key. So the refusal survives a restart, and ends when a shielded sync sees the transfer executed or proves it can no longer execute (its anchor pruned).
  - A saved transfer whose recipient cannot be read back blocks tips with `ShieldedRecoveryCorrupted` or `ShieldedRecoveryKeysRequired` instead of reading as no payment. That includes one whose payment no longer opens while its change does: a record is saved under the hash of the outputs its account reads, and the outputs read back must give that hash.
  - It counts shielded transfers paid from the wallet's notes. A shield funded by an identity or by Platform addresses to another wallet's address is not counted.
  - It counts transfers to the recipient's current address, to the address the payer last confirmed for the name and to the addresses staged for the name by the payer and not decided yet. A transfer sent to the raw address a profile published earlier, never confirmed for the name through a tip, is not counted once the profile replaces that address: nothing ties the old address to the name.
  - A tip to an address of the account it is paid from is refused (`InvalidParameter`): its payment could not be told from its change.
  - A bind that would drop or re-key the account an unresolved note spend was paid from is refused with `ShieldedRecoveryKeysRequired`, as it already was for an unresolved identity-funded shield: dropping the account would drop the record. So is the first bind after a restart that leaves that account out: only its scan resolves the spend. While a damaged spend record is kept without being loaded, a bind that drops or re-keys any account is refused with `ShieldedRecoveryCorrupted`, since the account's purge could delete it. A shielded Clear still purges saved records, and this refusal with them.
  - A review and an identity's balance are read on the coordinator the wallet is bound on, with no Clear since; another one is refused with `ShieldedNotBound`. A balance read answers `Unverified` before that check when the identity's account is not proved. A review on a wallet removed meanwhile is refused with `WalletNotFound`.
- **What a failure means.** `ShieldedSpendUnconfirmed` (FFI code 18) means the tip may have left the wallet and may still execute: it must not be sent again. A C host reads FFI code 20 (`ErrorTransactionBroadcastUnconfirmed`) the same way: the spend exports keep it for an outcome the SDK reports as unconfirmed. Every other error means that call sent nothing. `ShieldedTipPending` among them says nothing about the earlier payment that caused it, which may be the same tip requested twice and may pay the recipient. The refusal ends when a sync sees that payment executed and also when it proves it unable to execute, so its ending is not a reason to send again: send again only once the earlier payment's shielded activity entry reads failed. A send returns no id for that entry, so when the exact attempt cannot be identified its outcome is unknown and the tip is not sent again.
- **A tip started from a contact.** A review and a send take an optional expected identity: the id of the saved contact the tip was started from. A name that resolves to another identity is refused with `ShieldedTipRecipientMismatch` (FFI code 86), so a name that moved since the contact was saved is not offered as a first tip to that contact. A host passes nothing when the user typed the name.
- **What a review's change means.** A recipient is confirmed for the payer only once a tip's own transition to it is proven executed. A tip proven unable to execute leaves the confirmed recipient as it was, and a send whose result says nothing was sent does too, so the next review shows the same change. A tip whose outcome is not known confirms nothing: while its saved transfer is on file, the review reports it through `unresolved` (and the send is refused with `ShieldedTipPending`), with the change read against the confirmed recipient; once that record is gone undecided (a shielded Clear, a bind that dropped its account), the tip may have been paid, and the review reports `MaybePaid` when the name still pays that recipient, or `Changed` with that recipient as `previous` when it pays another one. `New` means no recipient was confirmed for the name from this payer before and no earlier tip to it may have been paid.
- **An identity's balance.** `PlatformWallet::shielded_identity_balance(coordinator, identity_id)` is `Unverified` until the seed has proved in this session which account is the identity's (`prepare_shielded_identity_address` proves it; a recorded index alone may be a placeholder a host restored) and again after a shielded Clear, which ends the proof; `Unavailable` while the proved account's ledger is neither restored nor scanned (as right after it is bound again); and `Available` with its spendable credits. A host shows these states and does not add up stored notes, which cannot tell an empty account from a missing ledger. The read waits for the shielded store, which a scan can hold for minutes; it does not hold the coordinator's operation admission while it waits, so it never refuses a Clear. `shielded_identity_balance_now` is the same read bounded to `SHIELDED_IDENTITY_BALANCE_WAIT` (100 ms): a read that has not finished by then (the wallet's state or the store was held) is `ShieldedBalanceBusy` (FFI code 87), the only result that means keep the last state and read again. Either read returns it as well while a shielded Clear is admitted and has not finished: the ledger it read may be the one being wiped, and the Clear may still give up with the proof standing. The C export uses the bounded read.

### Public contact requests whose broadcast may have been delivered

Every public `contactRequest` (a send, a public accept, the in-kind accept's public reply, a send from a QR code, an auto-accept and a rotation) is sent by one path, which signs the transition, keeps the signed bytes, and broadcasts them by the rule shielded spends use: only a refusal before anything was sent reports its error with nothing held. Once a dispatch may have reached an endpoint, the send waits for the result (not after an endpoint's verdict, which no proof backs), records the request when its document is confirmed, and otherwise reports the SDK's unconfirmed outcome (`StateTransitionResultUnconfirmed`, FFI code 20) and holds the pair as an unconfirmed public request. Before signing, the send reads the request it would make by DashPay's `ownerIdUserIdAndAccountRef` unique index (the sender, the recipient and the account reference); one found, sent by an earlier process that ended before recording it or by another device of the sender, is adopted as sent, with nothing signed. A read that fails sends on.

While an unconfirmed public request holds a pair, a public or private request to it, an accept included, is refused with `PublicContactRequestUnconfirmed` (FFI code 76), with nothing signed or paid, and the sender identity cannot be removed. `DashPayView::public_contact_request_unconfirmed` reads one pair's state, beside `DashPayView::private_pair_held`, so a host shows a public request awaiting its outcome apart from a private one pending. The public contact request sync settles it, as does each send or accept to the pair before it decides: `Sdk::state_transition_outcome` reads the transition's identity contract nonce, proved, and then the request is read by the unique index, proved. A request found is recorded as sent, as a confirmed send records it, and frees the pair; a send that finds it this way returns it as the request sent, with nothing signed, rather than building another past it. That holds whether or not the receiving account for the pair could be registered then: a registration that fails is logged and left to the next sync, and is never reported as a failed send. A read that finds the request records it only while its own hold still stands: when another read of the same hold recorded it first, the later one records nothing, so a request sent since is never replaced by the older one. Nor is it recorded over a newer request the wallet tracks, as one that another device of the identity sent while the hold stood: the hold is released and the newer request stays. With none found, a nonce proved used at a height at or below the height of the read that missed the request shows the transition never wrote it and never will, and frees the pair; a new request may then be sent. Otherwise the transition may still execute, and the pair stays held. No retry signs a second transition.

While it may still execute, the same signed bytes are broadcast again only where a public request to the recipient would still go out, by what the wallet tracks. The public sync does it, and so does a public send whose read of the private store succeeded; a private send never does, as it is about to take the pair privately. The check and the dispatch run under the wallet generation's lifecycle gate, so nothing goes out for a wallet that is being removed. Nothing is broadcast while the wallet's private payments may be unrestored, while the sender's read of the private store is rewound (keys that changed, a sender unignored) and has not reached the store's end again, or once a private request holds the pair or their requests came or went privately: the request then stays held until a proved read settles it. This is decided from what the wallet has read, not from the store: a private request the store holds that no private sync has read in yet does not stop the broadcast, as one sealed after a send's own store read does not stop that send.

One public send holds a pair at a time. While one is being sent, a second public request to the same recipient is refused with `PublicContactRequestUnconfirmed` too, with nothing signed: built from the same recorded requests, it would sign a request of its own while the first may still execute. `DashPayView::public_contact_request_unconfirmed` reports only a request held as unconfirmed, not one being sent.

A request that never lands, and whose nonce is never used, stays held for the life of the process. That is the case for one every endpoint refuses (an identity balance too low, a signing key disabled since), as an endpoint's refusal proves nothing, and later DashPay transitions of the sender take later nonces, which leaves its nonce open as a missing revision for as long as it is within 24 of the latest one used. Until then each public sync broadcasts it again, every request to that recipient is refused with 76, and the sender identity cannot be removed. Ending the process drops the hold, as described next; so does removing the wallet.

The hold is in memory, bound to the wallet generation that took it: a wallet removed and created again under its id starts with none, and a handle taken before settles nothing of the new wallet's. Nothing about it is persisted. A process that starts afresh reads the sender's DashPay identity contract nonce from Platform, so while the earlier transition has not executed, and no other DashPay transition of the sender has since, a new request takes the same nonce and at most one of the two executes. That alone does not cover a restart after another DashPay transition of the sender executed with a later nonce: Platform then keeps the earlier nonce open as a missing revision (up to 24 back), and the new request takes a later one. What keeps a second request off Platform then is the unique index: a request built from the same recorded requests carries the same account reference (derived from the sender's encryption key, the friendship key, the account index and the version past the last recorded request), so Platform writes at most one of the two, and the read before signing adopts one already written. A restart does not hold back a private request to the pair while the earlier public one may still execute: the private store is not under that index.

## Shielded balance API migration

Custom `ShieldedStore` implementations must also implement the private
contact payment methods, which have no default: `arm_private_contact_payment`,
`private_contact_redrives_for_wallet`, `retire_undelivered_spend` and the
private payment journal (`private_payment_journal_open`,
`open_private_payment_journal`, `private_payment_journal`,
`journal_private_payments`, `discharge_private_payment`). A store that cannot
keep a payment's records durably returns an error, which refuses the payment;
it must never report success while dropping them. `retire_undelivered_spend`
removes a spend's saved record and its journal records in one durable write,
and refuses, changing nothing, once a re-broadcast of the record was claimed
(`PendingRedrive::attempts` above 0).

`arm_private_contact_payment` takes the entries a payment appends as
`&[PrivatePaymentEntry]` (each entry's commitment and the SHA-256 of its whole
bytes) and the sender's private store read position when it paid
(`store_position: Option<u64>`), and `PrivatePaymentRecord` struct literals
require `entry_hash` and `store_position`. A store keeps both with each journal
record. `FileBackedShieldedStore` writes journal records in format version 4
and still reads version 3 records, which carry neither: such a record matches
an entry by its commitment and is read for from the store's start.

Note reservations are owned by the spend attempt that took them: stores must
implement `mark_pending_by(id, nullifier, reservation)`, which reserves a note
for the attempt `reservation`, and `clear_pending_reserved_by(id, nullifier,
reservation)`, which releases it only while that same attempt still holds it,
returning whether it did. Keep the owner with each reservation and compare and
clear it under the store's own lock. Forwarding `clear_pending_reserved_by` to
the unconditional `clear_pending` defeats the protection it gives: a cleanup
that runs after a purge, a rebind or a wallet's replacement would release a
newer attempt's notes or delete its records.

A note spend's saved record also keeps the protocol context the spend was
priced and built in (`PendingRedrive::spend_context`, a `SpendContext`: the
operation version, the verified network version, the fee model and the planned
fee), and `PendingRedrive` struct literals require it. The redrive pass
re-broadcasts a record only while that context still holds, so a store must
keep it with the record and give it back unchanged after a restart;
`FileBackedShieldedStore` keeps it in a versioned `spend_context` column, NULL
for a record saved before it was kept, which is re-broadcast with nothing
checked, and keeps without loading a row whose context does not read.

Anchored note reservations and saved records now keep the proved height of
the anchor set their anchor was read from: `set_pending_spend` takes an
`anchor_height: Option<u64>`, `StalePendingSpend` carries it as a fourth
element, `PendingRedrive` struct literals require `anchor_height`, and stores
must implement `note_anchor_recorded`, which gives that height to the
reservations and records of an anchor that carry none, durably for a record.
A store keeps a record's height with it, so a restart restores it. A note
spend's record, or a journal record, saved without a height (one saved before
heights were kept) keeps its height unknown. Its anchor is a root of a tree no
larger than the largest the store has held, so a store can implement
`legacy_anchor_tree_bound` to return that size; the default `None` keeps such
records held until a set is seen holding their anchor. `FileBackedShieldedStore`
keeps the size durably, raised at every open and before every
`reset_commitment_tree`, and reports the size held when it was opened. With a
bound, the sync fetches the pool's proved leaf count before the anchor set,
and such a record is released, or discharged, on a set lacking its anchor only
when that count, proved at or below the set's height, reaches the bound and
one past the position of every note spent on that anchor that the store
holds, the scan covers the set, and, for a journal record, the store read
through its end lacks its entry at that set's height (one hashing to the hash
the record keeps, or, for a record that keeps none, one starting with its
commitment). Otherwise it stays held.

The local shielded balance API introduces three Rust source compatibility changes:

- Custom `ShieldedStore` implementations must implement
  `spendable_balance(&self, id: SubwalletId) -> Result<u64, Self::Error>`.
  The unchecked default was removed. Sum only the reservation-aware notes
  returned by `get_unspent_notes(id)`, use `checked_add` in a `try_fold`, and
  map overflow into the implementation's storage error. Do not wrap, saturate,
  or replace overflow with zero. The checked implementations in
  [InMemoryShieldedStore](src/wallet/shielded/store.rs) and
  [FileBackedShieldedStore](src/wallet/shielded/file_store.rs) are the reference
  method bodies; no additional error-conversion trait bound is required.
- `ShieldedSyncSummary::balance_total()` now returns
  `Result<u64, PlatformWalletError>`. Callers must propagate or handle
  `ShieldedStoreError` when individually valid account balances have an
  unrepresentable wallet-wide sum. A caller that already returns
  `Result<_, PlatformWalletError>` can use `let total = summary.balance_total()?;`.
  A failed total is unavailable, not a successful zero balance. The C callback
  layout is unchanged; the bridge reports an unsuccessful wallet result.
- `ShieldedSubwalletStartState` struct literals require `has_sync_state`.
  Set it from the presence of a persisted scan-state row, including a row whose
  index is zero. An absent row is different from a recorded empty scan; do not
  infer presence merely from `last_synced_index > 0`.

## Shielded store lifetime migration

`ShieldedStore` now requires `Send + Sync + 'static`: a spend dropped before it hands its reserved notes over releases them on a spawned task when the store is locked, and that task owns the store's `Arc`. This is a Rust source compatibility change, not a consensus one.

A custom `ShieldedStore` that borrows from its embedding application (a `&'a` connection, configuration or buffer held in the store type) no longer satisfies the trait. Move the borrowed resource into the store, by value or behind an `Arc` (an `Arc<Mutex<_>>` or `Arc<RwLock<_>>` for one shared with the application), so the store type has no lifetime parameter. The in-repo [InMemoryShieldedStore](src/wallet/shielded/store.rs) and [FileBackedShieldedStore](src/wallet/shielded/file_store.rs) already own what they use and need no change.

## Dependencies

- `key-wallet`: Core wallet functionality
- `key-wallet-manager`: Wallet management and SPV support
- `dpp`: Dash Platform Protocol types and identity definitions
- `dashcore`: Core blockchain types

## License

MIT
