# FFI Error-Code Registry

Single source of truth for the integer values of
`PlatformWalletFFIResultCode` (`packages/rs-platform-wallet-ffi/src/error.rs`).

Every value in that enum is **public ABI**. `cbindgen` emits it into the
generated C header, and hosts compare against the integer — Swift
(`packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PlatformWalletResult.swift`)
mirrors it as a `RawRepresentable` enum, Kotlin
(`packages/kotlin-sdk/.../errors/DashSdkError.kt`) branches on it in
`fromPlatformWalletNative`. A shipped host binary that was compiled against
one numbering keeps using that numbering.

This file exists because several feature branches allocate into the same
integer range in parallel, and a duplicate integer across two branches never
produces a textual merge conflict. What happens after the merge depends on the
shape of the duplication, and only one of the two shapes is caught by a
compiler:

* **Two different variant names on the same integer.** The merged Rust enum has
  two variants with one discriminant, so `rustc` refuses it with
  `error[E0081]: discriminant value N assigned more than once`. Loud, but only
  *after* someone actually merges both branches into one tree — neither
  branch's own CI can see it, because neither branch contains both variants.
  This is how the code-32 collision below was finally caught.
* **The same meaning moving to a different integer**, or a host mirror left
  un-updated. Nothing fails to compile. A shipped host binary keeps the
  numbering it was built against, so it silently reads the new integer as
  whatever the old one meant — or, for an unmirrored code, loses the identity
  entirely (`.errorUnknown` in Swift). This is the failure this file mainly
  exists to prevent, and nothing in either branch's diff shows it.

So allocations have to be reconciled here, in one place, rather than in each
branch's diff.

## Rules

1. **Claim the next free integer** from the table below — the first value not
   listed as merged, proposed, or reserved. Do not reuse a gap unless this file
   marks it free.
2. **Record the claim in this file in the same PR** that adds the variant. A PR
   that adds a code without a row here is incomplete.
3. **Never renumber a code after it has shipped in a release.** Deprecate
   instead: leave the row, mark it deprecated, and allocate a new integer. Codes
   that are still only proposed (unmerged) may be renumbered to resolve a
   collision; codes on `v4.2-dev` may not.
4. **Do not reuse a retired integer.** Mark it reserved and move on.
5. **Update the mirrors in the same PR.** Swift needs **three** edits, not one,
   and they fail in different ways:
   1. `PlatformWalletResultCode` — the raw case.
   2. `PlatformWalletResultCode.init(ffi:)` — the arm mapping the generated C
      constant. This switch has a `default:` that yields `.errorUnknown`, so
      omitting the arm compiles fine and silently loses the code's identity
      *before* any typed handling sees it.
   3. `PlatformWalletError` — the typed case, **and** its `init(result:)` arm.
      That switch is exhaustive with no `default:`, so adding a raw case in (1)
      without the matching arm here makes it non-exhaustive and the Swift
      package stops compiling.

   Then, where the code deserves typed handling, the Kotlin
   `fromPlatformWalletNative` mapping and `DashSdkErrorTest`. Kotlin is allowed
   to be non-exhaustive: unmapped codes fall through to
   `PlatformWallet.Generic(code, …)`, which preserves the integer.
6. **Blocks 98–99 are terminal sentinels** (`NotFound`, `ErrorUnknown`) and are
   not an allocation frontier. New codes go after the highest allocated value
   below them.
7. **Give a new `PlatformWalletError` variant its payment-delivery class** in
   `PlatformWalletError::payment_delivery` (the match has no wildcard arm, so
   the crate does not compile until you do). A variant is `NotSent` only when
   every failure it reports was raised before anything was dispatched or
   proves the payment can never execute and paid nothing (a proof that leaves a payment
   possible, as code 91's, is `MaybeSent`); any doubt is `MaybeSent`; a variant that holds a
   tracked asset lock the payment resumes is `LockHeld(out_point)`. Codes have
   no class: an export that reports a payment's failure under a code of its
   own choosing routes it through the wallet error
   (`PlatformWalletFFIResult::err_from_wallet_error`, or the error's `From`).
   When the new variant can be `MaybeSent` or `LockHeld`, its Swift case must
   carry `payment: PlatformPaymentClass?` (from #6380 on).

## Payment delivery: retry, wait or resume

Every `PlatformWalletFFIResult` carries `payment_delivery`
(`PlatformWalletFFIPaymentDelivery`), `held_asset_lock` (`OutPointFFI`) and
`retryable` (`bool`):

| `payment_delivery` | Meaning | Host action |
|---|---|---|
| `None` (0) | success | — |
| `NotSent` (1) | nothing was dispatched, or the wallet proved the payment can never execute and paid nothing (`ShieldedSpendNotExecuted`; code 91's proof leaves a payment possible, so it is `MaybeSent`) | nothing of this attempt to wait for; an earlier payment it was refused for (`ShieldedTipPending`, for one) may still have to settle. Whether the same call may be run again is `retryable` |
| `MaybeSent` (2) | the payment may have left the wallet | wait for sync, never offer a second payment |
| `LockHeld` (3) | the payment holds the tracked asset lock in `held_asset_lock` | resume that lock, never fund a new one |
| `Unknown` (4) | no wallet error classified the failure (an FFI-boundary refusal, or an export with no wallet error) | unclassified: never retry automatically |

`held_asset_lock` is the outpoint the resume entry points take (raw txid in
wire order, vout); it is all zero unless `payment_delivery` is `LockHeld`.

The class is the Rust wallet's (`PlatformWalletError::payment_delivery`;
`held_asset_lock()` reads the `LockHeld` outpoint), set on the result by the
`From<PlatformWalletError>` conversion, by `map_spend_result`, and by every
arm that folds a payment's error into a shared code
(`PlatformWalletFFIResult::err_from_wallet_error`), so it survives a fold into
`ErrorWalletOperation`. A result built from a code alone
(`PlatformWalletFFIResult::err`) is `Unknown`: the FFI never derives a class
from a code.

`retryable` is the wallet's own retry decision
(`PlatformWalletError::is_retryable`, next to `payment_delivery`): never under
`MaybeSent`, never under `LockHeld` (running the operation again would fund a
second payment; the payment goes on by resuming `held_asset_lock`, which the
host reads from `payment_delivery`), and under `NotSent` only for the failures the same call
can get past by running again (no recorded anchor yet, a shielded broadcast
refused before sending, a drain out of budget, an unfinished private-contact
store read, a transient persister). `false` on success and under `Unknown`.

**Hosts read these fields; they never derive them from lists of codes or from
each other.** The fields are the C contract; the host APIs that read them come
after it (Swift in #6380, Kotlin in #6381). A host must keep the class and
`retryable` of every result it reports, a retryable `NotSent` (code 88, for
one) included. Kotlin is to expose them as `DashSdkError.delivery`,
`DashSdkError.heldAssetLock` and `isRetryable` (the result's `retryable`
alone, for platform-wallet errors). Swift is to expose `PlatformWalletError.delivery`
(`PlatformPaymentDelivery.lockHeld(AssetLockBuiltOutPoint)` for a held lock):
every case a `MaybeSent` or `LockHeld` wallet error can reach carries the
result's own class and retry (`payment: PlatformPaymentClass?`, read through
`delivery` and `isRetryable`), and so must every case a retryable `NotSent` can
reach. A result with no class is never retried automatically.

The held-lock errors are `FinalityTimeout` (folded into code 6 or 99),
`AssetLockInputContested` (48) and `AssetLockRecipientMismatch` (61, resumed
with the recorded recipient). A funded payment is `LockHeld` only where
resuming the lock can finish it: the lock is tracked and resumable (not
consumed, not consumption-unknown), an invitation voucher's row is durably
saved, and the error proves nothing reached Platform (a `NotSent` refusal, or
a held-lock error naming that lock). Any `MaybeSent` failure after a lock (an
unconfirmed or failed Platform submission, a lock status that could not be
written after Platform's answer, a Core broadcast whose outcome is unknown, a
result that could not be handed back) is `MaybeSent` with no
`held_asset_lock`; the host finds the lock in the tracked asset-lock list. The other asset-lock errors that leave a lock
on the network but name none this payment can resume (`AssetLockAlreadyConsumed`,
`AssetLockTooManyInputs`, `AssetLockProofWait`, `AssetLockExpired`) are
`MaybeSent`; `AssetLockNotChainLocked` (66) is `MaybeSent` once the claim was
submitted and `NotSent` only before it was built (see row 66). Code 21 (`ErrorAddressNonceMismatch`)
is `MaybeSent`: a nonce verdict no proof backs can follow an earlier dispatch
that landed, so a re-fetch and re-sign may pay twice.

Where an error was raised can change its class, never its code or message:
`PaymentAlreadyDispatched` carries a refusal that followed this payment's
dispatch (`MaybeSent`, or `LockHeld`), and `RefusedBeforeDispatch` carries one
the wallet proved came before it (`NotSent`, with its source's retry
decision). The latter covers the codes that otherwise report Platform's
verdict after a submission: the DPNS marketplace pre-flight (37, 38, 39), the
identity-shield balance check (39), the contact-request gates another request
holds (76), and the SDK or wallet error of a broadcast refused before
anything was sent (top-up from addresses, public contact request, masternode
withdrawal).

**ABI:** `payment_delivery`, `held_asset_lock` and `retryable` were added to a struct every
export returns by value, which changes its size: a C ABI break. Hosts rebuild
against the new header together with the library.

## Merged allocations (`v4.2-dev`)

These are shipped ABI. Do not renumber.

| Code | Name | Notes |
| ---: | --- | --- |
| 0 | `Success` | |
| 1 | `ErrorInvalidHandle` | |
| 2 | `ErrorInvalidParameter` | |
| 3 | `ErrorNullPointer` | |
| 4 | `ErrorSerialization` | |
| 5 | `ErrorDeserialization` | |
| 6 | `ErrorWalletOperation` | |
| 7 | `ErrorIdentityNotFound` | |
| 8 | `ErrorContactNotFound` | |
| 9 | `ErrorInvalidNetwork` | |
| 10 | `ErrorInvalidIdentifier` | |
| 11 | `ErrorMemoryAllocation` | |
| 12 | `ErrorUtf8Conversion` | |
| 13 | `ErrorArithmeticOverflow` | Produced in-tree by `shielded_send.rs` (the shielded-send amount/fee overflow guard). Its rustdoc was corrected by #4360 (`e0b8baa850`), which documents the `PlatformWalletError::InputSumOverflow` mapping — the stale no-producer comment this row used to track is gone |
| 14 | `ErrorNoSelectableInputs` | |
| 15 | `ErrorWalletAlreadyExists` | |
| 16 | `ErrorShieldedBroadcastFailed` | Only a transition refused before anything was sent (no address to send it to, or the SDK's own refusal), its notes released. For a shielded spend that consumes notes, since #5810: an endpoint's verdict (CheckTx or execution, which no proof backs) and every transport failure after a dispatch, which note spends reported here before, now report 18, or 17 for an identity created from the pool. A shield from Platform addresses no longer reports an endpoint's refusal or verdict here either: that is 18 |
| 17 | `ErrorShieldedBroadcastUnconfirmed` | |
| 18 | `ErrorShieldedSpendUnconfirmed` | Also, since #5810, what note spends (shielded transfers, unshields, withdrawals, identity top-ups and private document creations from the pool) reported as 16 before: an endpoint's verdict and any transport failure after a dispatch, as the transition may have been delivered. Also `ShieldedBroadcastMaybeDelivered`. The notes and the redrive record are kept, the record saved before the broadcast and the reservation restored from it after a restart; a host must not pay again with other notes. Also what a shield from Platform addresses returns once a dispatch may have reached a node and its result is not proved, an endpoint's refusal or consensus verdict included |
| 19 | `ErrorShieldedNoRecordedAnchor` | |
| 20 | `ErrorTransactionBroadcastUnconfirmed` | Since #5556 also a Platform state transition the SDK reports unconfirmed after a possible acceptance (`dash_sdk::Error::StateTransitionResultUnconfirmed`), through the blanket conversion and the shielded spend contract (`map_spend_result`) alike: the host reconciles the original operation and does not retry. Since #5931 also a rejected pooled wallet drain (one with an operation context) or unbound identity top-up lock recording its identity, or a build abandoned before its send, whose row's removal could not be made durable: the row may come back after a restart and its inputs stay reserved, so the host resumes that outpoint rather than funding another |
| 21 | `ErrorAddressNonceMismatch` | No longer returned by a shield from Platform addresses: an endpoint's nonce verdict on a dispatched shield is 18. Nor, since #5860, by an identity top-up from Platform addresses: its nonce verdict after a dispatch is 20. Transfers and withdrawals from Platform addresses, and identity registrations from them, still return it |
| 22 | `ErrorCoreInsufficientFunds` | Also `PlatformWalletError::CoreFundsAwaitingFinality`: a Core build spends only coins that are confirmed or InstantSend-locked, and this is the refusal when the final ones fall short and the waiting ones would cover the payment. The message reads "Core funds awaiting finality" and names the waiting duffs; the user waits and does not need to add funds. It shares 22 until hosts get a dedicated code, as `AssetLockFundsAwaitingFinality` shares 29 |
| 23 | `ErrorAssetLockNotTracked` | |
| 24 | `ErrorAssetLockAlreadyConsumed` | Also an invitation claimed by an identity this wallet does not record; the message names it and says a rescan loads it if this wallet submitted the claim. `NotSent` when the claim's preflight found it, `MaybeSent` when Platform refused the submitted claim; not retryable either way. |
| 25 | `ErrorAssetLockFundingMismatch` | |
| 26 | `ErrorTransactionBroadcastRejected` | Merged in `9302c62e8b`; took a number several open branches had been treating as free. Core definitively rejected the transaction. For a pooled wallet drain (one with an operation context) or an unbound identity top-up lock recording its identity, its row was removed and its inputs released only once that removal was durable; when it could not be made durable the result is 20 instead (#5931). For every other asset lock, a single-account drain (such as the CoinJoin drain into shielded) included, the row's removal is only queued, as before #5931, so 26 does not certify that the row is gone: it may come back after a restart (#6773) |
| 27 | `ErrorShutdownIncomplete` | Merged 2026-08-02 by **#4268** (`429667e723`). A quiesce/drain barrier missed its budget. **Took the number #4185 had held since before this file existed** — see the collision history below |
| 29 | `ErrorAssetLockInsufficientFunds` | Merged 2026-08-26 by **#4361** (`699d25704a`) — the typed asset-lock shortfall, landed alongside the coinjoin-drain shielded funding binding. Lineage: fork-era #4184 → #4316 (closed unmerged) → #4361. Complete across all three layers at merge: the Rust discriminant with its raw-value test pin, Swift's `errorAssetLockInsufficientFunds = 29` raw case *and* its `init(ffi:)` arm *and* the typed `PlatformWalletError.assetLockInsufficientFunds` case with its arm in `init(code:message:)` (which `init(result:)` delegates to) and an `ErrorHandlingTests` pin, and Kotlin's typed `PlatformWallet.AssetLockInsufficientFunds` with the `29 ->` arm in `fromPlatformWalletNative` and a `DashSdkErrorTest` pin. **Rule 5 was satisfied only as of `15aa2caea1`, late in review.** Kotlin had mirrored 29 since the branch's binding commit `a711c55eca`; Swift carried none of rule 5's three edits until `15aa2caea1`, so 29 fell to `init(ffi:)`'s `default:` and lost its identity as `.errorUnknown` — the rule-5 failure this file exists to catch, one host typed and the other blind. Its Rust sibling `2eac8a897e` is what lets the code reach either host on the exact-amount funding path, which flattened the variant to `ErrorWalletOperation` (6) in `map_asset_lock_funding_result` before the blanket `From` arm could run |
| 31 | `ErrorSigningKeyUnavailable` | Merged 2026-08-04 by **#4183** (merge commit `189a3abb1c`, stacked on #4191). The signer holds no usable private key for a requested public key. Landed complete in that one commit: the Rust C-facing discriminant, Swift's `errorSigningKeyUnavailable = 31` raw case *and* its `init(ffi:)` arm *and* the typed `PlatformWalletError` case with its `init(result:)` arm, and Kotlin's `31 -> PlatformWallet.SigningKeyUnavailable`. Rule 3 now protects it — see the 31-vs-33 note below |
| 34 | `ErrorStaleReservationToken` | Merged 2026-08-06 by **#4308** (`438153da39`) — the reservation trio landed with the split build/broadcast surface (successor of fork-era #4185's claim) |
| 35 | `ErrorReservationTokenConsumed` | Merged 2026-08-06 by **#4308** (`438153da39`) |
| 36 | `ErrorReservationWalletMismatch` | Merged 2026-08-06 by **#4308** (`438153da39`) |
| 37 | `ErrorDocumentNotForSale` | Merged 2026-08-09 by **#4348** (`6373e00f0c`). **Took the number the fork-era shielded-invite claim held** — see the proposed table's 37 note |
| 38 | `ErrorDocumentPriceChanged` | Merged 2026-08-09 by **#4348** (`6373e00f0c`) |
| 39 | `ErrorInsufficientIdentityCredits` | Merged 2026-08-09 by **#4348** (`6373e00f0c`) |
| 40 | `ErrorContestedNameNotTradable` | Merged 2026-08-09 by **#4348** (`6373e00f0c`) |
| 41 | `ErrorShieldedInsufficientBalance` | Merged 2026-08-11 by **#4360** (`e0b8baa850`) |
| 42 | `ErrorMasternodeWithdrawalUnconfirmed` | Merged 2026-08-22 by **#4451** (masternode-credit claiming). **Took the number active #4356 had claimed** for `ErrorAssetLockInputConflict`; see the proposed table's 42 note. #4356 renumbers via the frontier. Returned once a dispatch may have reached a node and the result is not proved, an endpoint's refusal or consensus verdict included; only a withdrawal that never left the wallet keeps an ordinary, retryable code |
| 46 | `ErrorMasternodeListUnavailable` | Merged 2026-08-24 by **#4465** (`8dd964277`). Initially minted as 43 (already held by active #4313's `ErrorShieldedInviteAlreadyClaimed` across all three layers) — collision flagged in review and renumbered to the then-frontier same day, Rust and Swift together |
| 83 | `ErrorBalanceHistoryInconsistentHeights` | Released in v5.1.0 (merged on `v5.1-dev` and `v5.2-dev` by #6088 (platform-address balance history)). Maps `PlatformWalletError::BalanceHistoryInconsistentHeights`: `platform_address_wallet_balance_history` asked for one page of Platform's address balance changes the per-page bound of times and every reply was proved below the height the read already holds (the floor, seeded with the height the host shows), so no history is returned rather than a partial one. Only successfully fetched, proof-verified replies below the floor count: errors from the SDK itself (its own stale-node rejection, transport failures, proof failures) keep their existing mapping. Nothing changed; retryable, usually once lagging nodes catch up. Taken above 77–82, which open branches already hold. Swift types it (`PlatformWalletError.balanceHistoryInconsistentHeights`, `ErrorHandlingTests` pin); Kotlin types it (`DashSdkError.PlatformWallet.BalanceHistoryInconsistentHeights`, retryable, `DashSdkErrorTest` pin) and KotlinExampleApp's balance history shows it as SwiftExampleApp does |
| 84 | *(reserved — retired)* | Released in v5.1.0 as `ErrorShieldedOperationInProgress`: a shielded Clear refused while a shielded operation ran. Retired with `platform_wallet_manager_shielded_clear`, which `platform_wallet_manager_resync_wallet` replaces; a resync is never refused for that. RESERVED, not reissuable |
| 85 | `ErrorShieldedTipPending` | Released in v5.1.0 (merged on `v5.1-dev` and `v5.2-dev` by the shielded tips to a DashPay username branch (`feat/platform-wallet-shielded-tips`)). Maps `PlatformWalletError::ShieldedTipPending`: `platform_wallet_manager_send_shielded_tip` refused the tip before anything was selected, built or sent, because another tip from this wallet is being sent or an earlier shielded payment to the recipient (its current address, or the address last confirmed for the name) may still execute. Nothing was sent. A shielded sync resolves the earlier payment (seen executed, or its anchor proven pruned), and the refusal ends either way: a host sends the tip again only once the earlier payment is known to have failed, never because the refusal ended. `platform_wallet_manager_review_shielded_tip` reports the second condition, the saved transfer to the recipient, ahead of a send as `unresolved`; it does not report a tip being sent, so a send can return 85 after a review that said `false`. Not the "may have left the wallet" code (18). Mapped by the blanket conversion and kept by the shielded spend contract (`map_spend_result`). The tip send alone also keeps `ErrorIdentityNotFound` (7) for a paying identity the wallet does not hold; the other spends still report that as 6. Swift types it (`PlatformWalletError.shieldedTipPending`, `ErrorHandlingTests` pin); Kotlin types it (`DashSdkError.PlatformWallet.ShieldedTipPending`, `DashSdkErrorTest` pin) |
| 86 | `ErrorShieldedTipRecipientMismatch` | Released in v5.1.0 (merged on `v5.1-dev` and `v5.2-dev` by the shielded tips to a DashPay username branch (`feat/platform-wallet-shielded-tips`, dashpay/platform#6200)). Maps `PlatformWalletError::ShieldedTipRecipientMismatch`: a tip started from a saved contact passes the contact's identity id (`contact_identity_id`) to `platform_wallet_manager_review_shielded_tip` and `platform_wallet_manager_send_shielded_tip`, and the username resolves (review) or was reviewed (send) to another identity: the name moved since the contact was saved. Nothing was sent. The user picks the recipient again; a tip to the name's new owner starts from the name, with no contact identity. A host passes null when the user typed the name, and the wallet then expects nothing. Mapped by the blanket conversion; the review export and the tip send keep it typed in their own mapping (`map_tip_review_error`, `map_tip_send_result`), so the shared shielded mappers are unchanged. Swift types it (`PlatformWalletError.shieldedTipRecipientMismatch`, `ErrorHandlingTests` pin); Kotlin types it (`DashSdkError.PlatformWallet.ShieldedTipRecipientMismatch`, `DashSdkErrorTest` pin) |
| 87 | `ErrorShieldedBalanceBusy` | Released in v5.1.0 (merged on `v5.1-dev` and `v5.2-dev` by the shielded tips to a DashPay username branch (`feat/platform-wallet-shielded-tips`, dashpay/platform#6201)). Maps `PlatformWalletError::ShieldedBalanceBusy`, which the wallet's bounded read `PlatformWallet::shielded_identity_balance_now` returns after `SHIELDED_IDENTITY_BALANCE_WAIT` (100 ms); `platform_wallet_manager_shielded_identity_balance` only maps it. A local shielded balance read did not finish within that wait (the wallet's state or its shielded store was held, by a scan for instance). Nothing failed and nothing changed: keep the last state shown and read again later. The only code of that read that means retry; every other code it returns (unknown wallet, no coordinator, a call from inside the runtime, a wallet error) is a failure to show. `platform_wallet_manager_local_shielded_balance_snapshot` still reports its busy case as `ErrorWalletOperation` (6). Swift types it (`PlatformWalletError.shieldedBalanceBusy`, `ErrorHandlingTests` pin); Kotlin types it (`DashSdkError.PlatformWallet.ShieldedBalanceBusy`, retryable, `DashSdkErrorTest` pin) |
| 98 | `NotFound` | Sentinel — `Option` returned as an error |
| 99 | `ErrorUnknown` | Sentinel — unmapped/flattened errors |
| 100 | `ErrorIdentityFundingBelowMinimum` | Asset-lock identity registration below its keys' minimum. Proposed by #6728. Maps `PlatformWalletError::IdentityFundingBelowMinimum`: `platform_wallet_register_identity_with_funding_signer` was asked to lock fewer duffs than the wallet's estimate of what an identity create registering the given keys, submitted with its user fee increase, takes from its lock at the network's protocol version (`IdentityCreateTransition::estimated_funding_for_keys`, the processing floor or the metered fee, whichever is larger, rounded up to duffs). Refused before a lock is built or funded. Rust classes it `NotSent`, not retryable as-is: the host registers again with at least the minimum, which `platform_wallet_new_identity_funding_minimum` and `NewIdentityKeysFFI::funding_minimum_credits` give ahead of time (at no fee increase). `platform_wallet_resume_identity_with_existing_asset_lock_signer` returns it for a lock below the minimum that the call would relay with no finality proof (`Built` or `Broadcast`): the call withheld the relay, the lock stays tracked, classed `LockHeld`, and an earlier send of it may still confirm. A lock with its proof is never refused for its amount. Message: a stable JSON detail object `{"fundingDuffs":<u64>,"minimumDuffs":<u64>}`, mapped by `error_json_detail`. Swift types it (`PlatformWalletError.identityFundingBelowMinimum`, `ErrorHandlingTests` pin); Kotlin types it (`DashSdkError.PlatformWallet.IdentityFundingBelowMinimum`, with `fundingDuffs` and `minimumDuffs`, `DashSdkErrorTest` pin). Takes 100 because 95–97 are proposed by #6736 and 98–99 are the sentinels |
| 101 | `ErrorPendingOperationInProgress` | Pending operations (resume, step 3a of #6308). Maps `PlatformWalletError::PendingOperationInProgress`: an earlier operation of the wallet was sent and its outcome is not known yet, and this request is the same operation or spends from a resource the earlier one holds. Nothing was signed or sent. Rust classes it `NotSent`, not retryable until the earlier one settles (`on_pending_operation_resolved_fn`, `platform_wallet_manager_pending_operations`). Message: a stable JSON detail object `{"operationId":"<32 hex digits>"}`, mapped by `error_json_detail`; the id is `PendingOperationFFI::id`. Swift reads it as unknown until #7256, which types it (`PlatformWalletError.pendingOperationInProgress`); Kotlin does not type it yet (step 3c) and reads it as unknown |
| 102 | `ErrorEarlierOperationExecuted` | Pending operations. Maps `PlatformWalletError::EarlierOperationExecuted`: an earlier request for the same operation, whose outcome was not known, was found to have executed; nothing new was signed or sent. `NotSent`, not retryable as it is. Message: `{"operationId":"<32 hex digits>"}`. Swift reads it as unknown until #7256, which types it (`PlatformWalletError.earlierOperationExecuted`); Kotlin not yet |
| 103 | `ErrorPendingOperationStore` | Pending operations. Maps `PlatformWalletError::PendingOperationStore`: the store of pending operations could not be read or written; with a host's store (`PendingOperationStoreCallbacksFFI`) the message carries the host's reason. A new request refused with it was not sent (it may have been signed first, when the store failed while its signed bytes were recorded); listing or giving up on an operation sent earlier can fail with it too, which says nothing of whether that operation executed; `NotSent`; the same manager works again once the host's store does. Message: the wallet's text. Swift reads it as unknown until #7256, which types it (`PlatformWalletError.pendingOperationStore`); Kotlin not yet |
| 104 | `ErrorPendingOperationNotAbandoned` | Pending operations. Maps `PlatformWalletError::PendingOperationNotAbandoned`: `platform_wallet_manager_abandon_pending_operation` changed nothing (no such open operation, not one that can be given up on, or the possible execution was not acknowledged). `NotSent`, not retryable. Message: the wallet's text. Swift reads it as unknown until #7256, which types it (`PlatformWalletError.pendingOperationNotAbandoned`); Kotlin not yet |
| 107 | `ErrorP2pqkhAddressStorageUnsupported` | Own post-quantum (`P2pqkh`) Platform addresses on iOS. Maps `PlatformWalletError::P2pqkhAddressStorageUnsupported`: `platform_address_wallet_p2pqkh_addresses_to_derive` or `platform_address_wallet_derive_p2pqkh_addresses` was called on a manager whose host does not store these addresses (`PLATFORM_WALLET_PERSISTENCE_CAPABILITY_PLATFORM_P2PQKH_ADDRESSES` is not attested). Refused before the mnemonic resolver is asked for a seed; Rust classes it `NotSent`, not retryable. The refusal reached hosts as 99 before. Swift types it (`PlatformWalletError.p2pqkhAddressStorageUnsupported`, `ErrorHandlingTests` pin); Kotlin has no export that returns it yet and reads it as `Generic`. Takes 107 because 101–104 are proposed by #6974 (101 also by #6826) and 105–106 by #6844 |
| 109 | `ErrorInvitationVoucherTooSmall` | DashPay invitation claim refused for its amount (issue #7063). Maps `PlatformWalletError::InvitationVoucherTooSmall`: Platform refused the identity create of `platform_wallet_claim_invitation` because the voucher does not pay for it, below the flat floor (`IdentityAssetLockTransactionOutPointNotEnoughBalanceError`) or below the metered fee (`IdentityInsufficientBalanceError`). This refusal does not consume the voucher. An earlier claim may have reduced its balance. The invitee asks for a larger one. Classed `MaybeSent`, as every refusal a node answers is, and not retryable. The result carries the consensus error. It reached hosts as 99 before. Message: a stable JSON detail object `{"amountDuffs":<u64>,"requiredDuffs":<u64>}`, Platform's figures. Swift types it (`PlatformWalletError.invitationVoucherTooSmall`, `ErrorHandlingTests` pin); Kotlin types it (`DashSdkError.PlatformWallet.InvitationVoucherTooSmall`, `InvitationClaimErrorTest` pin). Takes 109 because 108 is proposed by #5934 |
| 110 | `ErrorPendingBatchStoreUnavailable` | Proposed by #7173. `platform_wallet_batch_execute`, `platform_wallet_batch_list_pending` and `platform_wallet_batch_resolve_pending` found no durable store. Execution stops before signing with `NotSent`, not retryable (previously 99, `ErrorUnknown`). Resolution returns `MaybeSent` for the original submission. |
| 111 | `ErrorPendingBatchNotFound` | Proposed by #7173. `platform_wallet_batch_resolve_pending` found no pending record for this wallet, identity and intent. A missing record does not rule out execution. Settled batches have already left the pending store. |
| 112 | `ErrorPendingBatchLookup` | Proposed by #7173. `platform_wallet_batch_list_pending` or `platform_wallet_batch_resolve_pending` could not read the pending records. |
| 113 | `ErrorPendingBatchResolution` | Proposed by #7173. `platform_wallet_batch_resolve_pending` failed during proof lookup, reconciliation or persistence. `MaybeSent`, not retryable. Retain the signed intent and do not sign again. |
| 114 | `ErrorAssetLockRegistrationSlotMismatch` | Proposed by the SDK parity work for #7236. Maps `PlatformWalletError::AssetLockRegistrationSlotMismatch`: `platform_wallet_resume_identity_with_existing_asset_lock_signer` was asked to register a tracked registration lock at another identity slot than the one it was built for (its recorded registration index). Refused before the lock is relayed or anything is signed; the lock stays tracked. An invitation lock reclaimed with `consume_invitation_voucher` registers at any slot and never returns it. Rust classes it `NotSent`, not retryable (the same slot meets the same refusal): the host resumes the lock with its recorded slot and the keys the wallet derives there. Was `ErrorAssetLockFundingMismatch` (25) with the same class. Message: a stable JSON detail object `{"outPoint":"<txid>:<vout>","recordedIdentityIndex":<u32>,"requestedIdentityIndex":<u32>}` (the outpoint as `OutPoint`'s `Display` writes it, the txid in display order), mapped by `error_json_detail`; the shielded entry's `map_asset_lock_funding_result` keeps it typed beside 25. Swift types it (`PlatformWalletError.assetLockRegistrationSlotMismatch`, `ErrorHandlingTests` pin); Kotlin types it (`DashSdkError.PlatformWallet.AssetLockRegistrationSlotMismatch`, `DashSdkErrorTest` pin) |
| 115 | `ErrorIdentityKeysNotDerivedAtSlot` | Proposed by the SDK parity work for #7236. Maps `PlatformWalletError::IdentityKeysNotDerivedAtSlot`: the keys passed to `platform_wallet_resume_identity_with_existing_asset_lock_signer` are not all the keys the wallet derives from its seed at the lock's identity slot, for their key ids and types (derived at another slot or key id, of a type the wallet does not derive, or not from this wallet's seed). The export reads the seed through `core_signer_handle`'s resolver for this check before submitting (it read it only after Platform accepted before), and refuses before the lock is relayed or anything is signed. Rust's base class is `NotSent`; the wallet names the lock as held while a resume can still take it on (`LockHeld`, the outpoint in `held_asset_lock`). Never retryable (the same keys meet the same refusal): the host derives the keys at the lock's slot again and resumes with them, and never funds a new lock. Message: a stable JSON detail object `{"outPoint":"<txid>:<vout>","identityIndex":<u32>,"keyIds":[<u32>,...]}` (the outpoint as for 114; the key ids of the keys not derived there), mapped by `error_json_detail`. Swift types it (`PlatformWalletError.identityKeysNotDerivedAtSlot`, `ErrorHandlingTests` pin); Kotlin types it (`DashSdkError.PlatformWallet.IdentityKeysNotDerivedAtSlot`, `DashSdkErrorTest` pin) |
| 116 | `ErrorAddressFeeAboveLimit` | A fee limit on a transfer or withdrawal from Platform addresses. Maps `PlatformWalletError::AddressFeeAboveLimit`: `platform_address_wallet_transfer_typed_within_fee_limit_with_mnemonic_resolver`, `platform_address_wallet_withdraw_to_address_within_fee_limit_with_mnemonic_resolver` or `platform_address_wallet_withdraw_amount_to_address_within_fee_limit_with_mnemonic_resolver` was given `max_fee_credits`, the fee the user approved, and the inputs the wallet chose when the spend ran would keep more for the fee. Refused before anything was signed: `NotSent`, not retryable. Message: a stable JSON detail object, `{"feeCredits":<u64>,"maxFeeCredits":<u64>}`. The host shows `feeCredits` and sends again with it as the limit once the user accepts it. Swift types it (`PlatformWalletError.addressFeeAboveLimit`, `ErrorHandlingTests` pin); Kotlin has no export that returns it and reads it as `Generic`. |
| 117 | `ErrorNewIdentityKeysRefused` | Maps `PlatformWalletError::NewIdentityKeysRefused`: Platform's rules for the keys of a new identity, at the protocol version the network runs, refuse the keys given to a registration (a key type the network does not admit yet, or a key structure its check refuses; a check that itself failed stays 99). Every way the wallet creates an identity, the create from the shielded pool included, checks the keys before anything is funded or sent: `NotSent`, not retryable (the same keys meet the same refusal). A create whose asset lock was already funded (a resumed lock, or one whose wait for its proof crossed a protocol upgrade) is refused by the check made again before submitting and reports the lock's class instead: `LockHeld` with the lock while it can still fund a registration; the host reads `payment_delivery` and resumes that lock with another set of keys. Previously 99 (`ErrorUnknown`), as `InvalidIdentityData`. The counterpart of `DashSDKErrorCode::IdentityCreateKeysRefused` (12) in `rs-sdk-ffi`. A network version this build has no tables for stays 81, a version that could not be proved keeps the SDK error's code, and keys the SDK's pinned version cannot build stay 75. Message: text naming the version and Platform's reason, not a stable format. Swift mirror: `PlatformWalletError.newIdentityKeysRefused`. Kotlin has no typed mirror yet and reads it as `PlatformWallet.Generic` with code 117. |
| 118 | `ErrorDocumentTypeClosedToNewDocuments` | Maps `PlatformWalletError::DocumentTypeClosedToNewDocuments`: the data contract the network holds closes the document type to new documents (`creationRestrictionMode` "no creation allowed"), and the wallet refused the create before anything was signed, paid or sent. From protocol version 16 DashPay closes `contactRequest` and `privateContactRequest` (#7317), so it comes from `platform_wallet_send_contact_request_with_signer`, `platform_wallet_send_contact_request_from_qr`, `platform_wallet_accept_contact_request_with_signer`, `platform_wallet_manager_send_private_contact_request` and `platform_wallet_manager_accept_private_contact_request`; the network would refuse them with consensus error 10416, charging for the `contactRequest`. `NotSent`, not retryable. Message: text naming the document type and the contract, not a stable format. Swift mirrors it as `PlatformWalletError.documentTypeClosedToNewDocuments`; Kotlin does not mirror it yet and reads it as a general wallet error. |
| 119 | `ErrorIdentityKeysUpdateRefused` | Maps `PlatformWalletError::IdentityKeysUpdateRefused`: Platform's rules for an identity's keys, at the protocol version the network runs, refuse a key an identity update adds (`platform_wallet_update_identity_with_signer`) or the limits a key limits update would leave a key with: a key type that may no longer be added (`ECDSA_HASH160` from protocol version 16, consensus error 10541), or a temporary classical key with a total budget or an expiry beyond its bounds (10542, and 40223, which the network charges for). The wallet asks dpp's key structure check and reads the bounds from the version's tables, and refuses before anything is signed or sent. `NotSent`, not retryable. The key limits refusals were `ErrorInvalidIdentityData` classed `MaybeSent` before. Message: text naming the key and the reason, not a stable format. Swift mirrors it as `PlatformWalletError.identityKeysUpdateRefused`; Kotlin does not mirror it yet. |

Every failure of `platform_wallet_batch_resolve_pending` carries `MaybeSent` with
`retryable = false`, including invalid inputs, missing records, store failures,
panics and failures to return the result. The class describes the earlier signed
submission even when there is no error envelope. A failed read in
`platform_wallet_batch_list_pending` (112) remains unclassified.

Kotlin mirrors 110–113 in `DashSdkError.PlatformWallet`. The Swift mirror is planned in PR 5.0b-2.

**Next allocatable integer: 120**. 119 is `ErrorIdentityKeysUpdateRefused`, 118 is `ErrorDocumentTypeClosedToNewDocuments`, 117 is `ErrorNewIdentityKeysRefused` and 116 is `ErrorAddressFeeAboveLimit`, rows above. #5934 proposes 108 for `ErrorShieldedClearIncomplete`, #7124 proposes 109 for `ErrorInvitationVoucherTooSmall`, #7173 proposes 110–113 above, and the SDK parity work for #7236 proposes 114 for `ErrorAssetLockRegistrationSlotMismatch` and 115 for `ErrorIdentityKeysNotDerivedAtSlot` above.
27–97 are all claimed and 98–99 are sentinels (107 for `ErrorP2pqkhAddressStorageUnsupported`, row above; 105 and 106 proposed by #6844 for `ErrorNewIdentityClassicalDashPayKeys` and `ErrorIdentityUpdateKeysAlreadyHeld`, rows below, above 101–104, which #6826 (101) and #6974 (101–104) hold; 100 proposed by #6728 for `ErrorIdentityFundingBelowMinimum`, row below, after 95–97 proposed by #6736; 89, 90 and 93 proposed by #5931,
93 also by #5934, 91 by #5853, 92 for `ErrorWithdrawalAmountOutOfRange`, 94 for `ErrorAssetLockFeeAboveCeiling`, rows below; 27, 29, 31, 34–42
and 46 merged; 83–87 released in v5.1.0; 43–45 proposed by active #4313 at head `0302b188ab`; 47 and
48 proposed by active #4356 (47 renumbered from 42, 48 from 43 — see their
rows below); 49–54 proposed by active #4586 (the persister
operation × kind block); 55–57 proposed by #4715 for pending identity-funded
shield debits and durable recovery errors; 58 proposed by #4799 for an unavailable
identity balance response; 59 proposed by #5322 for an SPV
teardown that needs a process restart; 60 proposed by the pooled Core-to-shielded
wallet drain for `ErrorAssetLockTooManyInputs` (Rust, Swift and Kotlin mirrors —
renumbered from 59 when #5322 took that number on `v5.1-dev`); 61 proposed by
#5603 for `ErrorAssetLockRecipientMismatch`; 62–67 held
by open branches with no row here yet
(62 both `ErrorShieldedClaimBindingMismatch` and `ErrorIdentityRevisionMismatch`,
63–66 the invitation-claim preflight, #5536, whose rows are below; 67 `ErrorShieldedTreeInconsistent`); 68
to 76 proposed for DashPay private contact requests; 77 merged by #5865 for a
shielded spend plan that changed; 78 merged by #5865 for a shielded spend of more
notes than one transition spends; 79 merged by #5865 for a shielded withdrawal amount
outside the protocol bounds; 80 taken on `v5.2-dev` by
`ErrorIdentityLookupFailed` for the failed recipient lookup of the external
identity top-up (row below); 81 merged by #5865 for a network protocol version this
SDK does not support; 82 held by #5647 with no row here yet (other open
branches also hold numbers in 77–81: #6014: 77–79; #6030, #5928
and #5565: 80); 83 released in v5.1.0 (#6088)
for the platform-address balance history; 84 released in v5.1.0 (#6182) for the
shielded Clear refusal; 85–87 released in v5.1.0 (the shielded tips branch) for
`ErrorShieldedTipPending`, `ErrorShieldedTipRecipientMismatch` and
`ErrorShieldedBalanceBusy`; 88 merged by #6276 for
`ErrorShieldedMerkleWitnessUnavailable`; 89 and 90 proposed by #5931 for
the unbound identity top-up's recipient (`ErrorAssetLockRecipientUnknown`,
`ErrorAssetLockConsumptionUnknown`, rows below; it held 81 and 82, which
#5865 and #5647 also held); 91 merged by #5853 for a shielded identity
create proven to have its inputs consumed without its identity (row below); 92
merged by #6373 for `ErrorWithdrawalAmountOutOfRange` (row below); 93 proposed
by #5931 for `ErrorAssetLockAbandonedBeforeSend` (row below); 28, 30,
32 and 33 reserved). **28, 30,
32 and 33 are RESERVED, not free**: 28 and 30 were vacated when the
reservation trio moved to 34–36; 32 and 33 lapsed when their in-repo owners
(#4310, #4311) closed without merging. All four are deliberately left
unclaimed rather than back-filled, so no number is reused within a single
review cycle. Rule 1's "do not reuse a gap unless this file marks it free"
applies — this file does **not** mark any of them free, so the frontier is
the only allocation source; use the next allocatable integer stated above.
(42 is a cautionary tale:
merged #4451 minted it while active #4356 held the claim — merged ABI wins,
the open PR renumbers. 46's near-miss went the other way: caught in review,
renumbered before merge.)

## Proposed allocations (open PRs)

Not yet ABI. Numbers here may still move; they move by agreement recorded in
this file. A row whose status begins "Merged on" is the exception: its code is
assigned on the branch it names and no longer moves, so an open PR that
collides with it renumbers. Such a merge is not a stable release.

**Ownership migrated 2026-08-11, then largely settled the same week.** The
fork-era PRs that originally held these allocations (#4184, #4185, #4204,
plus #4247 and #4256) were closed and recreated in-repository per repo
policy. Of the successors: #4308 **merged** (the trio, 34–36 — now in the
merged table); three others — #4316, #4310 and #4311 — **closed without
merging** (32 and 33 lapse to RESERVED; 29 passed to #4361, which **merged**
on 2026-08-26 — it is in the merged table now, and 29 is ABI under rule 3);
and #4313 (the shielded-invite claim) lost 37 to merged #4348, revived, and
now holds 43–45 from the frontier at head `0302b188ab` — see its three rows
below.
Fork-era numbers remain in the collision history, which is immutable record.

| Code | Name | Owning PR | Status |
| ---: | --- | --- | --- |
| 28 | *(reserved — vacated)* | — | Vacated by #4185/#4256 on 2026-08-02; RESERVED, not reissuable — the next-free frontier is the only allocation source |
| 47 | `ErrorAssetLockInputConflict` | #4356 | Proposed — three-layer renumber from 42 **complete** on the branch (Rust value + pin test, Swift raw case, Kotlin arm + test all at 47). Merged #4451 had taken 42 for `ErrorMasternodeWithdrawalUnconfirmed` on 2026-08-22; merged ABI won and #4356 moved. **Reserved-with-no-emitter**: the wallet currently constructs only the provisional 48 — 47 is the terminal discard-licensing verdict, held for a future finalized-ancestry proof the SPV layer does not yet expose. The number is claimed ABI either way; Rule 1 makes 47 unavailable to any other contributor while #4356 is active |
| 48 | `ErrorAssetLockInputContested` | #4356 | Proposed — renumbered from 43 (which active #4313 holds) alongside 47's move. The provisional double-spend verdict the conflict screen always emits: with a ready transport the sighting bounds the proof wait and 48 reports its expiry; in the `Broadcast` arm, after a readiness miss and pre-dispatch rejection, a still-standing conflict returns immediately after refreshing local finality and the deferred retry owns the next proof wait. Carries no discard licence. Rust value + Swift raw case + Kotlin typed arm and tests all at 48 on the branch |
| 30 | *(reserved — vacated)* | — | Vacated by #4185/#4256 on 2026-08-02; RESERVED, not reissuable — the next-free frontier is the only allocation source |
| 32 | *(reserved — lapsed)* | — | Owner #4310 (successor of fork-era #4247) closed without merging; RESERVED, not reissuable |
| 33 | *(reserved — lapsed)* | — | Owner #4311 (successor of fork-era #4256) closed without merging; RESERVED, not reissuable |
| 43 | `ErrorShieldedInviteAlreadyClaimed` | #4313 | In review — **ACTIVE; the former "on hold — holds no number" row is obsolete.** The branch revived and renumbered to the frontier exactly as that row prescribed. Lineage: fork-era #4204's 32 → 37 move, then 37 **taken by merged #4348** (`ErrorDocumentNotForSale = 37`, ABI since 2026-08-09), then 37 → 43 on revival. `ErrorShieldedInviteAlreadyClaimed = 43` at head `0302b188ab`. **Rule 5 is satisfied at that head**: Swift carries all three edits — the raw case, the `init(ffi:)` arm, and the typed `PlatformWalletError.shieldedInviteAlreadyClaimed` case with its arm in `init(code:message:)` (which `init(result:)` delegates to) — plus `errorDescription`; Kotlin has the typed terminal `PlatformWallet.ShieldedInviteAlreadyClaimed`, the `43 ->` arm in `fromPlatformWalletNative`, and a `DashSdkErrorTest` pin on 43. Swift's 43 mirror predates `0302b188ab` on the branch; the raw-value test pin for 43 is Kotlin's (Swift's `ErrorHandlingTests` pins 44 and 45 only) |
| 44 | `ErrorShieldedScanBudgetExhausted` | #4313 | In review — claimed from the frontier; carries the #4306 scan-budget semantics (retryable — progress is checkpointed). **Rule 5 is satisfied as of `0302b188ab`, and was not before it.** At that commit's parent Kotlin already mirrored 44 (typed `ShieldedScanBudgetExhausted`, the `fromPlatformWalletNative` arm, a `DashSdkErrorTest` pin) while Swift carried none of rule 5's three edits, so 44 fell to `init(ffi:)`'s `default:` and lost its identity as `.errorUnknown` — one host typed, the other blind, the same failure shape as merged row 29's. `0302b188ab` adds the raw case, the `init(ffi:)` arm, the typed case with its `init(code:message:)` arm and `errorDescription`, and an `ErrorHandlingTests` pin of raw value 44 |
| 45 | `ErrorShieldedLifecycleBusy` | #4313 | In review — claimed from the frontier. A shielded lifecycle operation refused because teardown/clear holds the wallet (retryable — nothing consumed); the FFI remove path passes the refusal through as 45 instead of flattening it to `ErrorWalletOperation` (6). Same rule-5 history as 44: Kotlin mirrored 45 at the parent commit already; Swift's three edits and an `ErrorHandlingTests` pin of raw value 45 landed in `0302b188ab`. **Rule 5 is satisfied at that head** |
| 49 | `ErrorPersisterLoadTransient` | #4586 | Proposed — claimed from the frontier (48 at the time of the claim). Reading persisted state failed on a store that classified the failure retryable; nothing was mutated. First of a six-code `operation × kind` block: the wallet's `PersisterLoad` / `PersisterStore` / `PersisterRestore` variants each carry a typed `PersistenceError`, and before this block all three flattened to `ErrorUnknown` (99), so the retry classification died at the C boundary while the Rust API had carried it faithfully |
| 50 | `ErrorPersisterLoadFatal` | #4586 | Proposed — permanent read failure. `Fatal`, `Constraint` and `LockPoisoned` all fold here: a read cannot violate a constraint, and none of the three is retryable, so splitting them would spend codes hosts would handle identically |
| 51 | `ErrorPersisterStoreTransient` | #4586 | Proposed — a transient write failure from a backend that attests nothing was applied or retained. For FFI hosts this requires `ATOMIC_CHANGESETS`, both round brackets, and successful rollback of a failed round. A busy database produces 51 only with this attestation; the buffered `SqlitePersister` withholds it and maps to Fatal/52, requiring backend-aware `flush` recovery instead of reissuing `store` (refs #4365) |
| 52 | `ErrorPersisterStoreFatal` | #4586 | Proposed — permanent write failure, plus `LockPoisoned` (which carries no kind of its own) |
| 53 | `ErrorPersisterStoreConstraint` | #4586 | Proposed — integrity/foreign-key violation, kept apart from 52 so a host can route "your data is wrong" (caller or schema-mapping bug) differently from "the storage engine is unhappy" (operator/infrastructure). Not retryable either way |
| 54 | `ErrorPersisterRestore` | #4586 | Proposed — rehydrating persisted platform-address state into a freshly registered wallet failed. One code, not three: the variant wraps a `PlatformWalletError` rather than a `PersistenceError`, so there is no kind to split on |
| 55 | `ErrorShieldedIdentityDebitPending` | #4715 | Proposed — an earlier identity-funded shield is unresolved. This request was not built or broadcast; wait for shielded sync to reconcile the original debit. Rust's blanket and shielded-operation mappers preserve the code and message; Swift and Kotlin expose matching typed errors |
| 56 | `ErrorShieldedRecoveryCorrupted` | #4715 | Proposed — durable shielded recovery data is malformed or invalid; preserved for diagnosis. Rust, Swift and Kotlin preserve this typed error |
| 57 | `ErrorShieldedRecoveryKeysRequired` | #4715 | Proposed — recovery needs the account and compatible keys; ciphertext damage can produce the same symptom. Rust, Swift and Kotlin preserve this typed error |
| 58 | `ErrorIdentityBalanceUnavailable` | #4799 | Proposed — Platform returned no balance for a managed identity. Retrying the read is safe; this is distinct from missing wallet ownership and must not trigger registration or funding. Since #5860 also returned by the deprecated `platform_wallet_top_up_from_addresses_with_signer` when Platform returns no identity, and so no balance, for the managed identity read before signing, with nothing signed or broadcast (a failed read is 80; an identity the wallet's identity manager does not hold stays 7). `platform_wallet_top_up_identity_from_addresses_with_signer`, which tops up any identity, reports Platform returning no identity as 7. Kotlin types it (`DashSdkError.PlatformWallet.IdentityBalanceUnavailable`, `DashSdkErrorTest` pin) |
| 59 | `ErrorSpvProcessRestartRequired` | #5322 | Proposed — SPV startup or teardown panicked; restart the host process. Not retryable, unlike 27, which SPV start, stop and storage clear now return while an SPV teardown is still running. Typed in Rust, Swift and Kotlin (the PR also types 27 on Kotlin) |
| 60 | `ErrorAssetLockTooManyInputs` | Core-to-shielded pooled Max | Proposed — an asset lock needs more inputs than one may carry (100 on Dash Core relay policy, and in Platform consensus for an instant proof): the full drain, or since #5712 a fixed amount held only in many small coins (identity registration, top-up, invitation, platform-address funding). Two meanings. On a build: nothing was broadcast, the reservation is released, no partial drain, and a rebuild after consolidating is safe. On the resume of a tracked `Built` / `Broadcast` lock over the cap (since #5714): it is not re-sent, but an earlier attempt may have reached peers; the row stays tracked and nothing is released. Rust, Swift and Kotlin retain the typed refusal. Renumbered from 59 after #5322 claimed it |
| 61 | `ErrorAssetLockRecipientMismatch` | dashpay/platform#5603 (tracked-lock shielded recipient) | Proposed — a shielded fund-from-asset-lock resume (the generic outpoint resume or a repeated-UUID wallet drain) names a different Orchard recipient than the one the tracked lock recorded when it was built. Nothing was submitted or paid; resume with the recorded recipient, which the row and `TrackedAssetLockFFI` expose. Rows tracked before recipients were recorded carry none and accept the caller's. Since #5931 also an identity top-up resume or assignment that names another identity than the one an unbound top-up lock (`IdentityTopUpNotBound`) recorded (`PlatformWalletError::AssetLockIdentityRecipientMismatch`): resume it to the recorded identity, which the row exposes. The call submitted nothing new, but use the held lock only when `payment_delivery` is `LockHeld`; a lock recovered from the chain returns `MaybeSent` with no held outpoint and needs reconciliation instead. Typed in Rust, Swift and Kotlin |
| 63 | `ErrorInvitationKeysAlreadyRegistered` | #5536 | Proposed — a key of the invitation claim is already registered to another identity, so Platform would refuse the claim and charge the voucher; nothing broadcast when the preflight found it; also reported from Platform's 40207/10501 refusal after a lagging node let the claim through, with that refusal in `consensus_code`/`consensus_kind`. Message is the JSON detail `{"identityId":"<base58>"\|null}`. Rust value + pin test, Swift raw case + `init(ffi:)` arm + typed `invitationKeysAlreadyRegistered` + `ErrorHandlingTests` pin, Kotlin typed `PlatformWallet.InvitationKeysAlreadyRegistered` + `fromPlatformWalletNative` arm + `InvitationClaimErrorTest` pin. `NotSent` when the preflight found it, `MaybeSent` from Platform's refusal; not retryable |
| 64 | `ErrorInvitationClaimedByThisWallet` | #5536 | Proposed — the invitation's identity exists and the wallet already records it in one of its registration slots (no key the identity holds decides this; an unrecorded claimed invitation is 24); not recorded, and not broadcast unless a lagging node let the claim through (then reported from Platform's consumed-outpoint refusal); the host loads the identity. Message is the JSON detail `{"identityId":"<base58>"}`. Not retryable; `NotSent` when the claim's preflight found it (the SDK's `AlreadyClaimed { after_broadcast: false }`), `MaybeSent` when Platform refused the submitted claim. Same three-layer mirrors as 63 |
| 65 | `ErrorInvitationNotReady` | #5536 | Proposed — the claim's identity lookups could not be verified yet (quorum source not ready); nothing broadcast, retry once synced. `NotSent`, retryable. Same three-layer mirrors as 63 |
| 66 | `ErrorAssetLockNotChainLocked` | #5536 | Proposed — maps `PlatformWalletError::AssetLockNotChainLocked`, which used to flatten to 99: the asset lock is not usable yet (funding tx not propagated, or not chain-locked for a ChainLock proof). Only the invitation claim produces it today. The class says when: `NotSent` and retryable only where no node could have answered, before the claim was built (funding tx not found, a ChainLock invitation not chain-locked): retry once usable. `MaybeSent` and not retryable when the claim submitted with its islock proof was refused (stale islock, funding tx over the input cap, or a size verdict, which reads the same from the SDK's own check and from a node, #6284): the claim may have been sent, so check whether the invitation's identity exists before claiming again. Same three-layer mirrors as 63 |
| 68 | `ErrorPrivateContactRequestNeedsPrivateReply` | DashPay private contact requests | Proposed. The contact requests with that identity came or went privately (protocol version 15), so a `contactRequest` document to it, in reply or as a rotation, would publish the relationship: the public accept refuses a reply, and the public send refuses a request or a rotation. Nothing was sent; the request goes privately instead, and the in-kind accept picks the private reply itself. The shielded spend contract (`map_spend_result`) keeps the code, as the in-kind accept can raise it. Taken above 61–67, which open branches already hold. Returned by the public send and accept; the host sends with `platform_wallet_manager_send_private_contact_request`, or accepts with `platform_wallet_manager_accept_contact_request_replying_in_kind` (which picks the reply itself, so a host calling it does not route on 68) or `platform_wallet_manager_accept_private_contact_request`. Swift types it (`PlatformWalletError.privateContactRequestNeedsPrivateReply`, `ErrorHandlingTests` pin); Kotlin types it (`DashSdkError.PlatformWallet.PrivateContactRequestNeedsPrivateReply`, `DashSdkErrorTest` pin) |
| 69 | `ErrorShieldedBuildRequired` | DashPay private contact requests | Proposed. The operation needs the shielded pool and the library was built without the `shielded` feature: accepting in kind a request that came privately, whose private reply is paid from the pool. Nothing was sent; a public or adopted reply works on such a build. Not retryable on the same build. No existing code meant "shielded unsupported" (`ErrorWalletOperation` with a not-configured message is a runtime state of a shielded build), so it takes the next free number. Returned by `platform_wallet_manager_accept_contact_request_replying_in_kind`, exported in every build. Swift types it (`PlatformWalletError.shieldedBuildRequired`, `ErrorHandlingTests` pin); Kotlin types it (`DashSdkError.PlatformWallet.ShieldedBuildRequired`, `DashSdkErrorTest` pin) |
| 70 | `ErrorProtocolVersionNotActive` | DashPay private contact requests | Proposed. The SDK refused a request without sending it (`dash_sdk::Error::ProtocolVersionNotActive`, not pinned) because the network is proven at a protocol version below the one that serves it: for example the private contact request sync on a network before protocol version 15. Expected on such a network, so a host may stay quiet about it; it lifts when the network upgrades. An SDK pinned below the required version has its own code, 75. Mapped by the blanket conversion for every operation that propagates the SDK error. A refusal that may lift sooner (`is_transient_protocol_version_refusal`: the network's version could not be confirmed) keeps the catch-all `ErrorUnknown`, as before. Previously both fell to `ErrorUnknown`. Swift types it (`PlatformWalletError.protocolVersionNotActive`, `ErrorHandlingTests` pin) and SwiftExampleApp keeps a refresh quiet on it; Kotlin types it (`DashSdkError.PlatformWallet.ProtocolVersionNotActive`, `DashSdkErrorTest` pin) and KotlinExampleApp keeps a refresh quiet on it |
| 71 | `ErrorPrivateContactRequestPending` | DashPay private contact requests | Proposed. Maps `PlatformWalletError::PrivateContactRequestPending`: a private contact request to that identity is in flight (another private send or reply reserved it before sealing), or was paid for and a short read-back sync did not find the entry in the store yet, or a private payment the shielded store's journal keeps unresolved holds the pair. Nothing new was paid; a later private contact request sync settles it once the entry is read back, and the shielded sync once the payment provably never executes. Pending, not failed: the host must not submit it again. A private store read that did not finish before the request was decided is 74, not 71. The shielded spend contract (`map_spend_result`) keeps the code rather than flattening it to `ErrorWalletOperation`. Returned by the private send, the private accept and the in-kind accept, and by a public send or accept the pair holds; `platform_wallet_get_private_pair_held` reads one pair's hold as a send decides it. Swift types it (`PlatformWalletError.privateContactRequestPending`, `ErrorHandlingTests` pin; `ManagedPlatformWallet.privatePairHeld`), and SwiftExampleApp keeps the pair pending until that read says free; Kotlin types it (`DashSdkError.PlatformWallet.PrivateContactRequestPending`, `DashSdkErrorTest` pin; `Dashpay.privateRepliesPending` reads the pair's hold through JNI `DashpayNative.privatePairHeld`), and KotlinExampleApp keeps the pair pending until that read says free |
| 72 | `ErrorPrivateContactPaymentsNotRestored` | DashPay private contact requests | Proposed. Maps `PlatformWalletError::PrivateContactPaymentsNotRestored`: wallet readiness, not one contact's pending request (71). The wallet's unconfirmed private payments may hold pairs no reservation shows yet, which only a restoration from the shielded store's journal shows. In a build with the `shielded` feature: the wallet was published (created or loaded) while no shielded store was configured, its persister declaring the private scan state (bit 15), which holds a wallet removed and registered again from the same seed, in this process or a new one; it was loaded after binding a shielded account in an earlier process; or its last restoration failed, or waits for a busy store. In every build: the identity was loaded with its private scan state marking a private payment that may be unresolved, or was added to a wallet whose backend kept its record marked after an earlier wallet under the id was removed (`ClientStartState::retained_private_contact_scan_states`). Contact requests and acceptances, public and private, are refused with nothing read, signed or broadcast until they are restored: configuring the shielded store restores them with no keys, as binding the wallet's shielded account does, and a contact request first retries a restoration once without waiting on the store; a private sync does not, and a build without the `shielded` feature never does. A host whose persister declares the private scan state configures the shielded store when it activates the manager, before loading or creating wallets: until it does, and while a failed configure is not retried, 72 holds. `platform_wallet_get_private_contact_readiness` reads whether the payments are restored and whether the last restoration failed (`private_payments_restore_failed`; the wallet's `PrivateContactReadiness::private_payments_restore_failure` holds the reason). `platform_wallet_get_private_payments_restore_failure` gives that reason. Swift types it (`PlatformWalletError.privateContactPaymentsNotRestored`, `ErrorHandlingTests` pin) and binds both reads (`ManagedPlatformWallet.privateContactReadiness`, `privatePaymentsRestoreFailure`); SwiftExampleApp configures the shielded store when it activates a manager, before loading wallets; on each DashPay refresh while the store did not open or the readiness reads not restored, it configures the store again (on a store already open, the wallet's own retry of every wallet still held, a restoration that failed after the open included) and reads the readiness after that, refreshing again on a timer (every 3 s for a minute, then every 15 s) for as long as the view is shown and the payments stay unrestored, and when a shielded sync pass ends; it shows "setting up" or the failure's reason until the readiness reads restored. Kotlin types it (`DashSdkError.PlatformWallet.PrivateContactPaymentsNotRestored`, `DashSdkErrorTest` pin) and binds both reads (`Dashpay.privateContactReadiness`, `privatePaymentsRestoreFailure`); KotlinExampleApp configures the shielded store before loading wallets and on each DashPay refresh retries as SwiftExampleApp does, showing "setting up" or the failure's reason |
| 73 | `ErrorPrivateContactRecoveryUnsupported` | DashPay private contact requests | Proposed. Maps `PlatformWalletError::PrivateContactRecoveryUnsupported`: the persister does not declare `PRIVATE_CONTACT_REQUEST_SCAN_STATE` (bit 15) together with `ATOMIC_CHANGESETS` (bit 0, with the changeset begin and end callbacks wired), so the private send, the private accept and the in-kind accept's private reply are refused before anything is sealed or paid. The payment's recovery marker could not survive a restart, and a process reopening the wallet without the `shielded` feature, or before the shielded store is configured, could publish the pair while the payment may still execute. Not retryable as it is: a host that persists the private contact request scan state in changesets it commits whole declares both. The FFI constant is `PLATFORM_WALLET_PERSISTENCE_CAPABILITY_PRIVATE_CONTACT_REQUEST_SCAN_STATE` (`1 << 15`). Swift types it (`PlatformWalletError.privateContactRecoveryUnsupported`, `ErrorHandlingTests` pin), SwiftExampleApp shows it as a storage configuration error, and the SwiftData handler declares bit 0 and bit 15 with the begin and end callbacks wired; Kotlin types it (`DashSdkError.PlatformWallet.PrivateContactRecoveryUnsupported`, `DashSdkErrorTest` pin), KotlinExampleApp shows it as a storage configuration error, and the Room handler declares bit 0 and bit 15 with the begin and end callbacks wired |
| 74 | `ErrorPrivateContactStoreNotRead` | DashPay private contact requests | Proposed. Maps `PlatformWalletError::PrivateContactStoreNotRead`: DashPay's private contact request store was not read to its end for the identity, with the keys Platform proves it holds, before a contact request or acceptance, public or private, was decided (every one reads it from the identity's cursor first). Nothing was reserved, sealed, paid or broadcast; calling again continues the read from where it stopped. A node behind the store already seen, or keys that kept changing, stop it. It was reported as 71 before, which says not to submit again. Mapped by the blanket conversion and kept by the shielded spend contract (`map_spend_result`). Swift types it (`PlatformWalletError.privateContactStoreNotRead`, `ErrorHandlingTests` pin) and SwiftExampleApp offers a retry with no pending row; Kotlin types it (`DashSdkError.PlatformWallet.PrivateContactStoreNotRead`, `DashSdkErrorTest` pin) and KotlinExampleApp offers a retry with no pending row |
| 75 | `ErrorSdkPinnedBelowProtocolVersion` | DashPay private contact requests | Proposed. The SDK refused a request without sending it because the SDK itself is pinned below the protocol version the request needs (`dash_sdk::Error::ProtocolVersionNotActive` with `pinned`), whatever the network runs: for example every contact request's private store read with the SDK pinned below protocol version 15 on a network at 15. A network upgrade does not lift it; only raising or removing the pin does. Before, it shared 70 with a network proven below the version, which lifts by itself. Mapped by the blanket conversion. Swift types it (`PlatformWalletError.sdkPinnedBelowProtocolVersion`, `ErrorHandlingTests` pin) and SwiftExampleApp shows a developer-facing message; Kotlin types it (`DashSdkError.PlatformWallet.SdkPinnedBelowProtocolVersion`, `DashSdkErrorTest` pin) and KotlinExampleApp shows a developer-facing message |
| 76 | `ErrorPublicContactRequestUnconfirmed` | DashPay private contact requests | Proposed. Maps `PlatformWalletError::PublicContactRequestUnconfirmed`: a public contact request to that identity was broadcast and may have been delivered, and no proof settled its outcome yet, so the wallet holds the pair and signs nothing new to it, public or private. The send or accept that broadcast it reported 20; every later one is refused with 76 until a public contact request sync settles it (its document proved on Platform: recorded as sent; its transition proved unable to write it: the pair freed), broadcasting the same signed bytes again meanwhile where a public request to that identity would still go out (not once the pair is held or tracked as private, and never from a private send). Also what a public send or accept gets while another public request to that identity is being sent: one public send holds a pair at a time, and the per-pair read below does not report that one. The refused send or accept signed nothing, so its result is `NotSent` and not retryable (`RefusedBeforeDispatch`): the earlier request is the one that may execute. Not a private request pending (71). Mapped by the blanket conversion and by `map_spend_result`. `platform_wallet_get_public_contact_request_unconfirmed` reads the hold per pair (`DashPayView::public_contact_request_unconfirmed`; 7 for a sender the wallet does not hold). Swift types it (`PlatformWalletError.publicContactRequestUnconfirmed`, `ErrorHandlingTests` pin) and wraps the read (`ManagedPlatformWallet.publicContactRequestUnconfirmed`); SwiftExampleApp shows the pair as being checked, with no request or accept offered, until the read says settled, and its refreshes run the DashPay sync that settles it; Kotlin types it (`DashSdkError.PlatformWallet.PublicContactRequestUnconfirmed`, `DashSdkErrorTest` pin), bridges the read (`DashpayNative.publicContactRequestUnconfirmed`, `Dashpay.publicContactRequestsUnconfirmed`), and KotlinExampleApp shows the pair as SwiftExampleApp does |
| 77 | `ErrorShieldedPlanChanged` | Shielded spend plan | Merged on `v5.2-dev` by #5865. Maps `PlatformWalletError::ShieldedPlanChanged`: a shielded spend run against a plan (`platform_wallet_manager_shielded_plan_spend`, then a `_with_plan` transfer, unshield, withdraw or identity top-up export) selected different notes or a different fee than the plan, as the wallet's notes changed since, or is priced at another protocol version than the plan (the digest commits to it). Nothing is built or broadcast and no note stays reserved; plan again and confirm the new fee. Mapped by the blanket conversion and kept by `map_spend_result`. Swift types it (`PlatformWalletError.shieldedPlanChanged`, `ErrorHandlingTests` pin) and wraps the plan (`PlatformWalletManager.shieldedPlanSpend`, overloads of the four spends taking an explicit `plan:`, beside their unchanged originals); Kotlin types it (`DashSdkError.PlatformWallet.ShieldedPlanChanged`, `DashSdkErrorTest` pin) with no JNI binding of the plan |
| 78 | `ErrorShieldedSpendTooManyNotes` | Shielded spend plan | Merged on `v5.2-dev` by #5865. Maps `PlatformWalletError::ShieldedSpendTooManyNotes`: the wallet's notes cover a shielded spend (transfer, unshield, withdrawal, identity top-up or private document create from the pool) or its plan (`platform_wallet_manager_shielded_plan_spend`) only with more notes than one shielded transition spends (`dpp::shielded::max_shielded_actions_per_transition`, 6 at protocol 14, bounded by the transition size). Nothing was reserved, built or broadcast; a smaller amount fits, or the notes can be merged first. Before, the selection took the notes anyway and Platform rejected the transition. Not a balance shortfall (41 is the Platform-address shield's capacity). Mapped by the blanket conversion and kept by `map_spend_result`. Swift types it (`PlatformWalletError.shieldedSpendTooManyNotes`, `ErrorHandlingTests` pin); Kotlin types it (`DashSdkError.PlatformWallet.ShieldedSpendTooManyNotes`, `DashSdkErrorTest` pin) |
| 79 | `ErrorShieldedWithdrawalAmountOutOfRange` | Shielded spend plan | Merged on `v5.2-dev` by #5865. Maps `PlatformWalletError::ShieldedWithdrawalAmountOutOfRange`: a shielded withdrawal, or its plan (`platform_wallet_manager_shielded_plan_spend`, kind 2), reserves an amount for Core below the protocol minimum for its Core fee rate (`min_withdrawal_amount_with_core_fee` from protocol 14) or above `max_withdrawal_amount`. Nothing was reserved, built or broadcast; another amount fits. Mapped by the blanket conversion and kept by `map_spend_result`. Swift types it (`PlatformWalletError.shieldedWithdrawalAmountOutOfRange`, `ErrorHandlingTests` pin); Kotlin types it (`DashSdkError.PlatformWallet.ShieldedWithdrawalAmountOutOfRange`, `DashSdkErrorTest` pin) |
| 80 | `ErrorIdentityLookupFailed` | External identity top-up from Platform addresses | Merged on `v5.2-dev` by #5860. Maps `PlatformWalletError::IdentityLookupFailed`: Platform could not be asked for the identity the operation names (the lookup failed in transport or proof, not Platform's answer that it does not exist, which stays 7). Nothing was signed, reserved or broadcast, so the call may be retried as it is; no existing code meant "refused before anything was sent" for a Platform state transition (16 is the shielded broadcast refusal), so it takes the next free number after 77–79, which the shielded spend plan PR (#5865) holds. Returned by `platform_wallet_top_up_identity_from_addresses_with_signer` (the identity lookup), by the deprecated `platform_wallet_top_up_external_identity_from_addresses_with_signer` (now the same call) and by the deprecated `platform_wallet_top_up_from_addresses_with_signer` (the read of the managed identity, and so its balance, before signing, where no identity from Platform is 58); before, such a failure reached a host as an unmapped SDK error. Swift types it (`PlatformWalletError.identityLookupFailed`, `ErrorHandlingTests` pin); Kotlin types it (`DashSdkError.PlatformWallet.IdentityLookupFailed`, `DashSdkErrorTest` pin) |
| 81 | `ErrorNetworkProtocolVersionUnsupported` | Shielded spend plan | Merged on `v5.2-dev` by #5865. Maps `PlatformWalletError::NetworkProtocolVersionUnsupported`: the SDK verified that the network runs a protocol version it has no tables for, so a shielded transfer, unshield, withdrawal or identity top-up from the pool, with or without a plan, or its plan (`platform_wallet_manager_shielded_plan_spend`) cannot be priced. Nothing was built or broadcast and no note stays reserved: a version the SDK verified before the spend refuses it before any note is reserved or the network asked, and one the spend learns from its anchor fetch releases its notes; a retry does not lift it, only an SDK that knows the version, so a host asks the user to update the app. Before, it was a shielded build error, reported as the generic `ErrorWalletOperation` (6). Private document create from the pool does not run this check and never returns 81. Precedence: an identity top-up from the pool (with or without a plan) first checks that the SDK's own pin reaches the top-up's protocol requirement, so an SDK pinned below it is refused with `ErrorSdkPinnedBelowProtocolVersion` (75) before this check runs, even when the verified network is newer than its tables; planning that top-up (`platform_wallet_manager_shielded_plan_spend`) has no such gate and returns 81 for the same state. Both remedies need a newer SDK. Takes 81 because 80 is held by #5860. Mapped by the blanket conversion and kept by `map_spend_result`. Swift types it (`PlatformWalletError.networkProtocolVersionUnsupported`, `ErrorHandlingTests` pin); Kotlin types it (`DashSdkError.PlatformWallet.NetworkProtocolVersionUnsupported`, `DashSdkErrorTest` pin) |
| 88 | `ErrorShieldedMerkleWitnessUnavailable` | Shielded spend refused before the proof (Merkle witness) | Merged on `v5.2-dev` by #6276. Maps `PlatformWalletError::ShieldedMerkleWitnessUnavailable`: a note spend (transfer, unshield, withdrawal, identity top-up or identity create from the pool, private document create, token purchase from the pool) selected a note no checkpoint of its local commitment tree covers yet, as its position was appended after the latest checkpoint or a wallet resync has not reached it again; a token pool spend (token transfer or unshield) selected a note past the leaves its pool's scan kept. Raised while the spend is assembled, before any proof is built or anything broadcast, with the notes released: nothing left the wallet, so a retry is safe. For a credit pool note, a retry after the next shielded sync (which checkpoints the tree at its size) gets past it. For a token pool note, a retry gets past it once the pool's scan has kept every leaf up to the note: the next sync does that when its scan reads those positions. The scan resumes from the lowest account watermark rounded down to a chunk boundary and does not read a gap before that point again, so 88 can come back after a sync until a scan starts at or before the gap (a wallet resync restarts the scan from position 0). Only those cases: a store that cannot produce the path (unreadable, poisoned, a covered position the tree cannot witness, or a token pool tree that does not build from its kept leaves) is `ShieldedStoreError`, which keeps the generic code. Before, the variant was the generic `ErrorWalletOperation` (6), which a host must read as possibly sent. The message is the wallet's diagnostic alone, without code 19's "try again shortly" prefix: it says how to get past the refusal (for a credit pool note, a retry after the next shielded sync; for a token pool note, a scan that starts at or before a gap). Rust classes it `NotSent` and retryable (`is_retryable`), which the result's `payment_delivery` and `retryable` carry. #6276 took 88 because, at the time, 77–79, 81 and 82 were held by open branches (#5865 has since merged 77–79 and 81 on `v5.2-dev`), 80 was `ErrorIdentityLookupFailed` on `v5.2-dev`, and 83–87 were taken on `v5.2-dev` (85–87 also on the `v5.1-dev` line), so the number was free on both release lines. Mapped by the blanket conversion and by `map_spend_result`, which the identity create from the pool also uses for every error but its unconfirmed broadcast (17). The plan spends merged by #5865 go through `map_spend_result` too, so they keep it. Swift types it (`PlatformWalletError.shieldedMerkleWitnessUnavailable`, `ErrorHandlingTests` pin); Kotlin types it (`DashSdkError.PlatformWallet.ShieldedMerkleWitnessUnavailable`, retryable, `DashSdkErrorTest` pin) |
| 89 | `ErrorAssetLockRecipientUnknown` | dashpay/platform#5924 (identity recipient recorded on an unbound top-up lock) | Proposed. Maps `PlatformWalletError::AssetLockRecipientUnknown`: an unbound identity top-up lock (`IdentityTopUpNotBound`) records no identity to pay — it was rebuilt from the chain or recovered from a host's record, and its credit output names none — so no resume pays it. Nothing was submitted or paid. Not retryable as is: the user assigns the lock a recipient (`platform_wallet_assign_identity_top_up_recipient`), after which a resume to that identity proceeds. Every build of an unbound lock records its recipient, so the assignment of a lock without one needs `acknowledge_unknown_consumption` whatever its status, and is 90 otherwise; the tracked-lock lists flag the likely candidates `identity_recipient_unassigned` (live statuses), while a `RecoveredFromChain` lock (status 5) is not flagged but may be assigned the same way. A resume or assignment naming a different identity than the one recorded is 61, which this PR widens to identity recipients (`PlatformWalletError::AssetLockIdentityRecipientMismatch`). Renumbered from 81, which #5865 also holds; 83–88 are taken on `v5.2-dev`, so 89 is the next free number. **Rule 5 exception, both codes:** the host mirrors land in the stacked host PRs rather than here. Kotlin types 89 and 90 in #5933 (`DashSdkError.PlatformWallet.AssetLockRecipientUnknown` / `AssetLockConsumptionUnknown`, `DashSdkErrorTest` pins), which targets this branch; Swift's three edits for each are #6139. Until those merge a Swift host maps both to `.errorUnknown` and a Kotlin host to `Generic`, and existing hosts do meet 89: the existing-lock top-up export (`platform_wallet_topup_identity_with_existing_asset_lock_signer`, Swift's `resumeTopUpWithAssetLock`, Kotlin's `IdentityCredits.resumeTopUpWithExistingAssetLock`) now refuses an unbound lock that records no identity, which every unbound lock built before this PR or rebuilt from the chain is. Neither host wires the identity-recipient persistence slots before its PR, so the assignment that clears 89 is refused there with a persistence error, and such a lock stays unspendable until the host PR lands |
| 90 | `ErrorAssetLockConsumptionUnknown` | dashpay/platform#5924 (identity recipient recorded on an unbound top-up lock) | Proposed. Maps `PlatformWalletError::AssetLockConsumptionUnknown`: assigning a recipient to an unbound identity top-up lock that records none (so it was not built with one: rebuilt from the chain, recovered from a host's record, or built before recipients were recorded, whatever its status) is refused unless the caller passes `acknowledge_unknown_consumption`, because Platform may already have used it. Assigning the identity the lock already records needs no acknowledgement. Nothing was assigned or sent and the lock stays tracked: `NotSent`, not retryable as is (the same call is refused again; the one with the acknowledgement proceeds). Kept apart from 24 (a confirmed use) so a host can tell a lock that may still be unspent on Platform. Platform has no client query for an outpoint's consumption yet, so the host asks the user: with the acknowledgement the chosen identity is recorded, and a resume of a lock Platform already used is refused there and reports 24, so nothing is paid twice. Renumbered from 82, which #5647 also holds. **Rule 5 exception, both codes:** the host mirrors land in the stacked host PRs rather than here. Kotlin types 89 and 90 in #5933 (`DashSdkError.PlatformWallet.AssetLockRecipientUnknown` / `AssetLockConsumptionUnknown`, `DashSdkErrorTest` pins), which targets this branch; Swift's three edits for each are #6139. Until those merge a Swift host maps both to `.errorUnknown` and a Kotlin host to `Generic`, and existing hosts do meet 89: the existing-lock top-up export (`platform_wallet_topup_identity_with_existing_asset_lock_signer`, Swift's `resumeTopUpWithAssetLock`, Kotlin's `IdentityCredits.resumeTopUpWithExistingAssetLock`) now refuses an unbound lock that records no identity, which every unbound lock built before this PR or rebuilt from the chain is. Neither host wires the identity-recipient persistence slots before its PR, so the assignment that clears 89 is refused there with a persistence error, and such a lock stays unspendable until the host PR lands |
| 91 | `ErrorShieldedIdentityCreateInputsConsumed` | Shielded identity create, inputs consumed | Proposed. Maps `PlatformWalletError::ShieldedIdentityCreateInputsConsumed`: an identity created from the shielded pool (Type 20) whose result wait failed, its identity not found, is proven by reads at the node it was delivered to to have its inputs consumed without its identity: every nullifier it spends is spent, and the identity is absent at or above the height they were spent by. It can never execute. The notes stay reserved and the recovery record is kept, as for an unconfirmed create, until a scan sees the notes spent; the result describes what the reads proved, not what history shows, and the activity row stays as for an unconfirmed create; nothing is to be re-submitted. Rust classes it `MaybeSent`, not retryable: the create was dispatched, and the paid failure path may have moved its funds and charged a penalty. The reads do not say what spent the notes: Platform's paid failure path for this transition is one possible cause and, for a create of two or more notes, the same notes spent by another transition is another; a single-note create also carries the nullifier of the dummy action that pads it, which no other transition spends, so such a spend leaves it unconfirmed (17). `out_identity_id` is not written and no consensus code rides the result. Typed in Rust, Swift (`PlatformWalletError.shieldedIdentityCreateInputsConsumed`) and Kotlin (`PlatformWallet.ShieldedIdentityCreateInputsConsumed`) |
| 92 | `ErrorWithdrawalAmountOutOfRange` | Platform-address withdrawal of a requested amount | Merged on `v5.2-dev` by #6373. Maps `PlatformWalletError::WithdrawalAmountOutOfRange`: `platform_address_wallet_withdraw_amount_to_address` was asked for less than the protocol minimum at its Core fee rate, or for more than the account's addresses can withdraw in one transition. Raised while the withdrawal is planned, before anything is signed or broadcast, so another amount can be tried at once. Rust classes it `NotSent` and not retryable (`is_retryable`), which the result's `payment_delivery` and `retryable` carry; `platform_address_wallet_preflight_withdrawal_amount` reports the same condition as a Success-coded "can't withdraw" with the range in its out struct. Distinct from 79, the shielded pool's range error. Before, the wallet's refusals of a Platform-address withdrawal all reached a host as `ErrorUnknown` (99); the others still do. Swift types it (`PlatformWalletError.withdrawalAmountOutOfRange`, `ErrorHandlingTests` pin); Kotlin has no mirror yet and keeps the integer through `PlatformWallet.Generic` |
| 93 | `ErrorAssetLockAbandonedBeforeSend` | dashpay/platform#5924 (identity recipient recorded on an unbound top-up lock) | Proposed. Maps `PlatformWalletError::AssetLockAbandonedBeforeSend`: an asset lock was built and its outpoint handed out, but its row (which records the lock's recipient) could not be made durable before the broadcast; the row's removal then was, and its inputs were released. Nothing was sent and nothing can send it: `NotSent`, as a new call builds another lock and cannot pay twice. Retryable (`is_retryable`, the result's `retryable`) only when the store's failure was transient; a permanent refusal, such as a funding-key conflict, meets the same refusal again. `platform_wallet_top_up_external_identity_with_funding_signer` reports the built outpoint all zero for it. Before, it reached a host as `ErrorUnknown` (99). **Rule 5 exception:** Kotlin types it in #5933, which targets this branch; Swift's three edits are #6139. Until those merge a Swift host maps it to `.errorUnknown` |
| 94 | `ErrorAssetLockFeeAboveCeiling` | Fixed-amount asset lock with a fee ceiling | Proposed. Maps `PlatformWalletError::AssetLockFeeAboveCeiling`: `platform_wallet_manager_shielded_fund_from_asset_lock` or `platform_address_wallet_fund_from_asset_lock_signer` (and its `_external_` and `_typed` siblings), or `platform_wallet_top_up_external_identity_with_funding_signer`, was given a `max_fee_duffs` other than `u64::MAX` (no ceiling), the fee the user approved, and coin selection built a lock that would pay more. The build is abandoned before it is tracked or broadcast and its inputs are released. Rust classes it `NotSent`, not retryable as-is: the host shows the fee and funds again with it as the ceiling once the user accepts it. Message: a stable JSON detail object `{"feeDuffs":<u64>,"maxFeeDuffs":<u64>}`. Mapped by `error_json_detail` and, on the shielded entry, by `map_asset_lock_funding_result`'s pass-through. Swift types it (`PlatformWalletError.assetLockFeeAboveCeiling`); Kotlin types it (`PlatformWallet.AssetLockFeeAboveCeiling`, with `feeDuffs` and `maxFeeDuffs`; #5933) for `IdentityCredits.topUpExternalIdentityFromCore`'s `maxFeeDuffs`, its only entry that passes a ceiling. Takes 94 because 93 is held by #5931 (`ErrorAssetLockAbandonedBeforeSend`) and #5934 (`ErrorShieldedClearIncomplete`) |
| 105 | `ErrorNewIdentityClassicalDashPayKeys` | New identities without the classical DashPay pair (#6844) | Proposed by #6844. Maps `PlatformWalletError::NewIdentityClassicalDashPayKeys`: a new identity's keys carry the classical DashPay pair (an ENCRYPTION or DECRYPTION secp256k1 key bound to DashPay's `contactRequest`) on a network with the key exchange contract (protocol version 16 on). Refused on every way the wallet creates an identity, before anything was funded or sent: `NotSent`, not retryable as it is; the host registers the identity without the pair. A create whose asset lock was already funded (a resumed lock whose keys are otherwise admissible but carry the pair) is refused by the check made again before submitting and reports the lock's class instead: `LockHeld` with the lock while it can still fund a registration. A protocol version 15 key set that crosses the activation of 16 while its lock waits is refused first for its secp256k1 master key, not with this code; that host derives the whole key set again. Message: the STABLE JSON detail `{"keyIds":[<u32>,...],"networkVersion":<u32>}`. A host asks before adding the pair (`platform_wallet_new_identity_takes_classical_dashpay_keys`, `NewIdentityKeysFFI::takes_classical_dashpay_keys`, the JNI `newIdentityTakesClassicalDashPayKeys` and the `newIdentityKeys` blob's byte) and never infers it. Was `ErrorUnknown` (99) with the same class. Taken above 101–104, which #6826 (101) and #6974 (101–104) hold. Swift raw case + `init(ffi:)` arm + typed `newIdentityClassicalDashPayKeys(keyIds:networkVersion:)` + `ErrorHandlingTests` pin (#6982), Kotlin typed `DashSdkError.PlatformWallet.NewIdentityClassicalDashPayKeys` (`keyIds`, `networkVersion`) + `fromPlatformWalletNative` arm + `DashSdkErrorTest` pin (#6981) |
| 106 | `ErrorIdentityUpdateKeysAlreadyHeld` | Identity updates adding a held key (#6844) | Proposed by #6844. Maps `PlatformWalletError::IdentityUpdateKeysAlreadyHeld`: an identity update would add a key the identity already holds, by its key id or as the same key (its type and data, or its hash). Refused before anything was signed: `NotSent`, not retryable as it is; the host plans the addition again from the identity as the network holds it now (for the key exchange keys, `platform_wallet_key_exchange_keys` again). Message: the STABLE JSON detail `{"identityId":"<base58>","keyIds":[<u32>,...]}`; `keyIds` are the update's proposed keys that conflict, not necessarily ids the identity holds. Was `ErrorUnknown` (99) with the same class. Swift raw case + `init(ffi:)` arm + typed `identityUpdateKeysAlreadyHeld(identityId:keyIds:)` + `ErrorHandlingTests` pin (#6982), Kotlin typed `DashSdkError.PlatformWallet.IdentityUpdateKeysAlreadyHeld` (`identityId`, `keyIds`) + `fromPlatformWalletNative` arm + `DashSdkErrorTest` pin (#6981) |

**Code 31 left this table on 2026-08-04.** `ErrorSigningKeyUnavailable` sat here
as #4183's proposal until #4183 merged (`189a3abb1c`); it is now in the merged
table above and rule 3 applies to it in full. It has since had company: the
reservation trio (34–36, #4308) and the 37–41 block (#4348, #4360) also
merged out of proposal — see the merged table, and take the current
frontier only from the frontier note above (46 as of 2026-08-19).

PRs that touch `rs-platform-wallet-ffi` but claim **no** new code, verified
2026-08-04 against each PR's file list and the `error.rs` at its head (a
fork-era snapshot; #4186, #4194 and #4195 have since been closed and
recreated in-repository, carrying the same no-code property, while #4243
remains open at its fork-era head):
`#3417`, `#3549`, `#3992`, `#4186`, `#4194`, `#4195`, `#4243`.

Five entries this list used to carry have been removed, each for a stated
reason, so they are not silently re-added:

| Was listed | Why it is gone |
| --- | --- |
| `#4240` | Its head touches no file under `rs-platform-wallet-ffi` at all — still true at `a167afe84c` |
| `#4251` | Was listed as touching no file under this crate; **merged into `v4.2-dev` on 2026-08-04** (`7afc8a8ff3`) having touched none, so nothing here changes |
| `#4258` | Merged into `v4.2-dev` on 2026-08-03 (`ce8233edb7`); it claimed no code, so the merged table is unchanged |
| `#4264` | Closed. Its `error.rs` change (mapping new wallet errors onto the existing `ErrorInvalidParameter`) is carried by `#4243`, which is still open and is listed above |
| `#4191` | **Merged into `v4.2-dev` on 2026-08-04** (`0e2282b586`). In this crate it only ever touched `dashpay.rs`; it claimed no code, so the merged table gained nothing from it — though #4183, which was stacked on it, did |

`#4186`, `#4194`, `#4195` and `#4243` are worth naming explicitly: each *does*
modify `error.rs`, but none of them adds a discriminant — `#4243`'s change maps
new wallet errors onto the **existing** `ErrorInvalidParameter`. Touching
`error.rs` is not the same as claiming an integer, and this list tracks the
latter.

**`#4277` is the merged precedent for that distinction.** It merged into
`v4.2-dev` on 2026-08-04 (`6704a41a85`) with a change to this crate's
`error.rs`, and it claimed no integer: it routes
`PlatformWalletError::TxMetadataPayloadTooLarge` onto the existing
`ErrorInvalidParameter`, with an in-line comment saying it does so deliberately
"so no new numeric code churns the Swift/Kotlin mirror enums". The merged table
is unchanged by it.

The **inherited-code table** has been reduced to one row and retained for
provenance:

| Code | Name | Carried by | Allocated to |
| ---: | --- | --- | --- |
| 31 | `ErrorSigningKeyUnavailable` | #4204, #4259 | #4183 |

`#4183` merged on 2026-08-04, so 31 is no longer an allocation anyone can inherit
— it is trunk. Every branch that has rebased onto current `v4.2-dev` carries it
from the base, which is not a claim and cannot be double-counted. Verified
2026-08-04 at the heads of #4184, #4185, #4186, #4194, #4195, #4196, #4204,
`#4240`, #4247, #4256 and #4259: all eleven show `ErrorSigningKeyUnavailable = 31`
inherited from the merged base.

PR `#4196` also claims no new integer: it adds a token-less
`PlatformWalletError::StaleReservation` variant and deliberately routes it
through the **existing** `ErrorStaleReservationToken`, so it allocates nothing
and only has to follow that code's number. As of 2026-08-04 (head `9909f77546`)
it is restacked onto #4185 and follows 34 (see below).

### Non-conforming allocations (withdraw and reissue)

These branches allocate below the frontier without a row here. They are listed
here rather than in the proposed table because their numbers cannot stand as
written — each row is a claim to be **withdrawn and reissued**, not an
allocation of record.

**#3968's branch state, re-read 2026-08-26 at its current head
`396977be4e7c`.** The stale-base half of its old defect is cured: the branch
merged `v4.2-dev` in on 2026-08-20 (merge commit `9d0dd5a49d`) and again on
2026-08-25 (`c86d237117`, `4dbf38f5da`), so `ErrorTransactionBroadcastRejected`
is back on its merged-ABI 26, `ErrorShutdownIncomplete = 27` comes in from the
base, and the rule-3 renumber (26 → 28) this table used to record is gone.
But the 2026-08-20 merge also renumbered the two persister codes to **42 and
43** — below the frontier, with no row here (rule 2), and onto numbers this
file records as taken. This file's earlier prediction stands
half-vindicated: rebasing cured what the base could cure, and the enum edit
that was always required was made — onto the wrong integers.

| Code | Name | Owning PR | Conflict |
| ---: | --- | --- | --- |
| 42 | `ErrorPersisterTransient` | #3968 | Contradicts **merged ABI** — 42 is #4451's `ErrorMasternodeWithdrawalUnconfirmed` (merged 2026-08-22). Not a paper conflict: since the 2026-08-25 base merges, #3968's **own tree** carries both variants — a hard E0081 in `error.rs` (`= 42` at both variants) and a duplicate raw value 42 in Swift's `PlatformWalletResultCode` — so the branch does not compile as-is |
| 43 | `ErrorPersisterFatal` | #3968 | Collides with **active #4313**, whose recorded claim is `ErrorShieldedInviteAlreadyClaimed = 43` (see its proposed row). The silent shape: nothing conflicts textually and neither tree carries both variants, so only this file shows it |

**These two claims are now also redundant, not just misnumbered.** #4586's
49–54 block covers the same ground with finer granularity — it splits the
retry classification by *operation* as well as by kind, so
`ErrorPersisterTransient` / `ErrorPersisterFatal` have no meaning left that
49–52 do not already carry. If #3968 still needs codes it should adopt the
existing block rather than take two more integers from the frontier; a
second, coarser pair of persister codes would leave hosts with two ways to
learn the same thing and no rule for which one arrives.

PR `#3954`'s `ErrorShutdownIncomplete = 27` used to sit in this table. It is
gone because that claim **won**: #3954 was closed and superseded by **#4268**,
which merged 27 into `v4.2-dev` on 2026-08-02. See the collision history below.

The 42 is the instructive half, because its timeline shows why "check the
table on the day you allocate" is not enough. When `9d0dd5a49d` minted
`ErrorPersisterTransient = 42` on 2026-08-20, 42 was not yet merged ABI — it
was **#4356's recorded claim** in this file's proposed table, so the mint
violated rule 1 against a *proposed* allocation. Two days later #4451 merged
42 as `ErrorMasternodeWithdrawalUnconfirmed` and it became unrenumberable ABI
(the same event that pushed #4356 to 47); three days after that, #3968's own
base merges imported the merged variant and turned the paper conflict into an
E0081 in its own tree. A registry row filed with the mint (rule 2) would have
been challenged on day one. Both persister codes must now take fresh integers
**from the frontier note above, which is the single canonical source; no
number is copied here because any copy goes stale the moment another PR
merges** (as the original "46+" copy in this paragraph did when #4465 shipped
46, and as a later "48 and 49" copy did once #4356 took 48 and #4586 took the
49–54 persister block — read the frontier note, do not copy it). 26 and
27 need nothing: they are the merged base's own values, correctly inherited,
and rule 3 keeps them where they are.

## Contested and pending

### 32 — RESOLVED: #4204 moved to 37 (first collision this file actually caught)

Found 2026-08-03 while assembling the `v41int13` QA integration. #4204's head
commit `b6992a5dbc` — a review round, not the original feature work — added
`ErrorShieldedInviteAlreadyClaimed = 32` with **no row in this file**, in
direct violation of rule 2. 32 is allocated to `ErrorTransactionBuild` (#4247,
also carried by #4256).

Unlike every other entry in this section, this one was not a paper conflict:
merging #4204 into an integration that already carried
`ErrorTransactionBuild = 32` produced a hard
`error[E0081]: discriminant value 32 assigned more than once`. Resolution of
record: **#4204 moves 32 → 37**, the frontier. `ErrorTransactionBuild` keeps 32.

The numbering was the lesser half of the defect. The code was **unmirrored on
both hosts** — absent from Swift's `PlatformWalletResultCode` and from Kotlin's
`fromPlatformWalletNative`. Per rule 5 that means Swift rendered it
`.errorUnknown` (identity lost), while Kotlin fell through to `Generic(32, …)`
— and in any tree also carrying the competing #4247 mapping for 32, Kotlin
actively **misclassified** "shielded invite already claimed" as "transaction
build failed". `ErrorReservationWalletMismatch` was never the peer here: its
allocation history runs 26/28 → 30 → 36 and never passes through 32.

The three host outcomes therefore differ, and only the third is a
misclassification: Swift loses the code's identity as `.errorUnknown`, Kotlin
on #4204 alone preserves `Generic(32, …)`, and Kotlin misclassifies only where
the competing code-32 mapping is also present. That is the cross-host ABI
failure this file's preamble describes, and it landed on the shielded-invite
claim-recovery path (the error is raised from four sites in
`wallet/shielded/operations.rs`, three of them inside the recovery function).

Fixed on #4204 together with the renumber. Landed at head
`d78b940a03`: the typed Kotlin
`PlatformWallet.ShieldedInviteAlreadyClaimed` (terminal, `isRetryable = false`),
the Swift `PlatformWalletResultCode.errorShieldedInviteAlreadyClaimed = 37` raw
case with its `init(ffi:)` arm, and a `DashSdkErrorTest` assertion that pins 37
so a future move off the frontier fails the suite instead of the hosts.

The Swift half of that fix was **incomplete at `d78b940a03`, and is complete
now.** At that head `PlatformWalletError` had no `.shieldedInviteAlreadyClaimed`
case even though `init(result:)` switches exhaustively over
`PlatformWalletResultCode` with no `default:` — adding the raw case without the
matching arm makes that switch non-exhaustive, so the Swift package did not
build. **Closed since.** Verified 2026-08-04 at #4204's current head
`4efecd5b71`: the raw case, its `init(ffi:)` arm, the typed
`PlatformWalletError.shieldedInviteAlreadyClaimed` case and its `init(result:)`
arm are all present. Rule 5's Swift clause is satisfied. Kept here because the
sequence is the lesson — one of rule 5's three Swift edits landed a full review
round after the other two.

**Lesson for rule 2:** the violation entered on a *review-round* commit, well
after the PR's numbering had been reviewed and recorded as settled. Re-check
discriminants on every push that touches `error.rs`, not only at first review.

### 29 — RESOLVED: #4184 keeps 29 (#4185 moved away, twice)

Both PR heads defined code 29. Resolution of record: **#4184 keeps
`29 = ErrorAssetLockInsufficientFunds`; #4185 moves `ErrorReservationWalletMismatch`
to 30.**

**#4184's 29 is settled and has not moved.** #4185's third code moved to 30 to
clear it, and then — with the rest of the trio — to **36** when #4268 merged 27
(see the collision history above), which is why 30 is reserved rather than
free. Nothing about this section's resolution changed: 29 is #4184's.

Note that neither #4184 nor #4256 was ever blocked by CI on this. Both are
MERGEABLE with green checks, because two branches assigning the same
discriminant produce no textual conflict — the collision surfaces only as an
E0081 after a textual merge, or silently as a wrong error code on the host.
That is the whole reason this file exists.

**#4196 closed out 2026-08-03** — restacked onto the trio at 34/35/36 (see
"26 — RESOLVED" below); nothing remains outstanding from this collision.

### 30 — vacated, then RESERVED (not free)

`ErrorAssetLockCrossDomainConsentRequired` was named as the holder of 30 in
in-tree comments on #4183 and #4204, and in #4256's pre-renumber numbering
rationale. It is **not defined anywhere** — #4184, the PR that would have
introduced it, does not contain it after a re-scope. Those comments are all gone
now: grepping `packages` at `v4.2-dev` `97904ed2fc` on 2026-08-04 returns no
occurrence of the name, and neither does #4204's head `4efecd5b71`.

Verified 2026-08-01 by reading `packages/rs-platform-wallet-ffi/src/error.rs` at
the head of **every one of the 62 open PRs**. Stated precisely, because the
unqualified version of this sentence is false: **no PR unrelated to #4185
defines a code 30.** #4185 itself, and #4256 downstream of it, did define
`ErrorReservationWalletMismatch = 30` at their surveyed heads — that was the
allocation, not a competing claim. So nothing contested 30, #4185's claim stood,
and the stale consent-code reservation never conflicted with it.

PR #4185 then vacated 30 on 2026-08-02 when the trio moved to 34–36. Vacating
is not the same as freeing: **30 is now RESERVED and must not be reissued** (see
the collision history below for why). The stale "reserved for the consent code"
comments should be dropped by whichever PR touches them next.

Three branches have now done so:

* **#4256** — as of `8febac177c` its `ErrorTransactionSigning` rationale names
  #4268 as the owner of 27 and records where the trio went.
* **#4183** — its enum comment no longer describes 27–28 as reserved for the
  trio; on the 2026-08-03 rebase it was rewritten to say 28 and 30 are reserved
  and 29 belongs to #4184, and to point here. **#4183 merged on 2026-08-04**, so
  that corrected comment is now the in-tree text at `v4.2-dev` — the reservation
  of 28 and 30 and #4184's claim on 29 are recorded in `error.rs` itself, not
  only here.
* **#4184** — same rebase, same correction. Its note used to read "Codes 27-28
  are reserved" while naming **three** codes, which was correct only while the
  trio sat at 27/28/29. It now says 28 is skipped, 28 and 30 are reserved, and
  the trio is at 34–36. The discriminant itself
  (`ErrorAssetLockInsufficientFunds = 29`) never moved and remains the
  resolution of record.

The equivalent stale comment on **#4204** is gone too. It was not fixed by hand:
`#4204` rebased onto the merged base, and its `error.rs` at `4efecd5b71` now
carried #4183's corrected 28/29/30 note verbatim from trunk. All four branches
that ever held the stale reservation text — #4256, #4183, #4184, #4204 — were
clear at those surveyed heads, and #4183's version of the note became trunk.

**The stale wording has since RETURNED to trunk.** Merged #4308
(`438153da39`) introduced allocation comments that call 28 and 30 *free* —
`error.rs` ("28 (free — vacated by this PR)", "30 (free — …)", "28 and 30 are
nominally free") and the Swift mirror ("28 and 30 are free") — contradicting
rule 1 and the primary table, which RESERVE both values. Until a follow-up
corrects those in-tree comments, this registry is the authority: 28 and 30
are reserved, not allocatable.

### 27 / 28 — #3968's original collision, since moved to 42 / 43; #3954's claim merged as #4268

Found by the same 2026-08-01 sweep. #3968's live rows — now at 42 and 43 —
are in **Non-conforming allocations** above; #3954's story is there too, and
the inherited-code table covers #4259. The detail below is the 2026-08-01
record of the original 26 / 27 / 28 layout, kept because the branch's later
history (see the closing paragraph) repeated the same mistake against a fresh
pair of numbers:

* **#3968** (`5931df745a`) numbers `ErrorPersisterTransient = 26`,
  `ErrorPersisterFatal = 27`, `ErrorTransactionBroadcastRejected = 28`. It
  branched before `26 = ErrorTransactionBroadcastRejected` merged, so it both
  contradicts merged ABI at 26 **and** collides with #4185 at 27 and 28.

  The 28 is the more serious half and is easy to miss, because it does not look
  like an allocation at all: #3968 is not claiming 28 for something new, it is
  *moving a code that has already shipped* out of the way of its own 26. Rule 3
  forbids that outright. A host compiled against merged ABI returns 26 for a
  broadcast rejection; after #3968 the same condition returns 28, and 26 means
  a transient persister failure. Nothing in either branch's diff shows the
  contradiction. #3968 must leave 26 alone and take fresh integers for both
  persister codes.
* **#3954** (`93d0bd49b7`) numbered `ErrorShutdownIncomplete = 27`. This file
  previously called that a proposed-vs-proposed collision and said #4185's older
  claim should stand. **That was wrong, and it resolved the other way.** #3954
  was closed; its work landed as **#4268**, which merged 27 into `v4.2-dev` on
  2026-08-02. #4185 and #4256 moved their trio to 34–36 in response. Merging
  decides an ABI number; being the older open claim does not.
* **#4259** carries `ErrorSigningKeyUnavailable = 31` — the same number and name
  as #4183, i.e. inherited rather than a new allocation, like #4204. No
  conflict; recorded so the number is not double-counted. This is now moot:
  #4183 merged on 2026-08-04, so at #4259's current head `5b77dfd8f1` the 31 is
  simply the merged base's, and there is no second claim to reconcile.

That 26 / 27 / 28 layout is now history, resolved the only way half of it
could be: by the branch merging its base. At head `396977be4e7c`
(re-read 2026-08-26) the 2026-08-20 merge `9d0dd5a49d` and the 2026-08-25
follow-ups have `ErrorTransactionBroadcastRejected` back on 26,
`ErrorShutdownIncomplete = 27` inherited from trunk, and the rule-3 renumber
gone. But the same 2026-08-20 merge moved the persister pair to
`ErrorPersisterTransient = 42` / `ErrorPersisterFatal = 43` — numbers already
spoken for: 42 was the recorded claim of #4356 (since merged out from under
it by #4451) and 43 was held in-tree by #4313. So the branch now collides at
42 (hard:
E0081 plus a duplicate Swift raw value in its own tree, since the 08-25 base
merges imported merged 42) and at 43 (silent, against an active proposal).
The full account, timeline included, is in **Non-conforming allocations**
above. Both persister codes still owe fresh integers from the frontier note —
the single canonical source; 48 as of 2026-08-26 — and a registry row in the
same PR (rule 2).

### 26 — RESOLVED: #4196 restacked onto #4185 and is on 34 / 35 / 36

**Closed out 2026-08-03.** PR #4196 (stacked on #4185) branched before
`26 = ErrorTransactionBroadcastRejected` merged, and for most of this file's
life its head still numbered the reservation trio **26 / 27 / 28** — two moves
behind, in a state where merging it would have given 26 two meanings, given 27
two meanings against #4268's merged `ErrorShutdownIncomplete`, and contradicted
the **34 / 35 / 36** of #4185 for the same three names.

That is no longer the case. At head `12492e8c54` the restack is done:
`ErrorStaleReservationToken = 34`, `ErrorReservationTokenConsumed = 35`,
`ErrorReservationWalletMismatch = 36`, `ErrorShutdownIncomplete = 27` present
from the merged base, #4185's head `8813e98533` is an ancestor, and the PR is
MERGEABLE against `v4.2-dev`. It still allocates no integer of its own.

The numeric references #4196 owns were carried along with it. Verified at
`12492e8c54`:

* `DashSdkError.kt` — the `StaleReservationToken` KDoc reads "native code 34",
  and `fromPlatformWalletNative` maps `34 -> PlatformWallet.StaleReservationToken`.
* `ManagedCoreWallet.kt` — its V2 broadcast KDoc reads "native code 34, shared
  with the deferred-token surface"; the remaining mentions are symbolic
  `[StaleReservationToken]` links carrying no number.
* `PlatformWalletError::StaleReservation` — refers to the FFI code symbolically
  and has never contained a number, so it needed no update.

**Kept for the record, because the delay was the interesting part.** The restack
was not mechanical. Rebasing the three commits #4196 owned onto #4185's head
conflicted in three files (10 hunks): `error.rs` (3),
`wallet/core/broadcast.rs` (1), `wallet/signed_payment_registry.rs` (6). Only
the `error.rs` hunks were mechanical, because #4185 had redesigned the registry
underneath #4196 after it branched:

* `registered_height` changed from `Option<u32>` to a mandatory `u32`, and
  #4196's age guard was built around the `None` case meaning "guard disabled".
* #4185 added a `SignedPaymentError::WalletRemoved` variant and an
  owner-stamped `funding_reservation_token` field, both of which #4196 predated.
* #4196 wanted to *move* `RESERVATION_MAX_AGE_BLOCKS` and `reservation_expired`
  into `wallet/reservations.rs`; #4185 had since rewritten both in place.
* #4196's V2 guard documented "leave the stale reservation for the TTL rather
  than release by outpoint", while #4185 now releases by owner-guarded *token*.

Re-deriving the age guard against the new registry shape was author work, not
conflict resolution — which is why this sat for as long as it did rather than
being forced through by whoever was maintaining this file.

### 31 vs 33 — two signing-related codes, deliberately distinct

Review on #4256 suggested mapping its signing failure onto 31. #4256 declined and
took 33, on the grounds that 31 (`ErrorSigningKeyUnavailable`, #4183) asserts a
specific contract — the signer holds no usable private key for a requested public
key, restored from a typed signer completion code — whereas #4256's
`BuilderError::SigningFailed` also covers unresolved derivation paths, sighash
failures, and malformed signature encodings.

**That question is now fully settled — by merging and by closure, not by
agreement.** #4183 merged on 2026-08-04, so **31 is ABI** and rule 3 forbids
renumbering or retiring it; it ships with complete Swift and Kotlin mirrors.
The other side of the decision died with its owners: #4256 closed unmerged on
2026-08-06 and its in-repository successor #4311 closed unmerged on
2026-08-10, so no open PR holds the `BuilderError::SigningFailed` mapping and
33 sits RESERVED in the allocation table above. A future PR that revives that
mapping chooses fresh: route onto the existing 31 where the contract fits, or
claim a new code from the frontier — 33 itself is not reissuable.

## Collision history — the 27 / 28 / 30 → 34 / 35 / 36 move

Recorded because the reservation trio has now been renumbered three times, and
because the reason it kept moving is the failure mode this file exists to catch.

| When | Trio numbering | Why it moved |
| --- | --- | --- |
| original (#4185, #4196) | 26 / 27 / 28 | — |
| 2026-07 | 27 / 28 / 30 | `26 = ErrorTransactionBroadcastRejected` merged (`9302c62e8b`); 29 went to #4184 by agreement, so the third code took 30 |
| **2026-08-02** | **34 / 35 / 36** | **#4268 merged `ErrorShutdownIncomplete = 27` into the `v4.2-dev` ABI** |

The third move is the instructive one. On 2026-08-01 this file recorded
the `ErrorShutdownIncomplete = 27` of #3954 as a *non-conforming* claim that
had to be withdrawn, on the reasoning that #4185's 27 was the older claim and
should stand. That reasoning was wrong in the only way that matters: seniority among
open PRs does not decide an ABI number — **merging does**. #3954 was closed and
its work landed as #4268, which merged 27 first. An unmerged claim, however old,
has no standing against merged ABI (rule 3, read from the other side).

So the trio moved again, and this time it moved **above every number claimed by
anything** — merged or proposed — rather than into the next free gap:

* 27 `ErrorShutdownIncomplete` (merged, #4268)
* 29 `ErrorAssetLockInsufficientFunds` (#4184)
* 31 `ErrorSigningKeyUnavailable` (**merged 2026-08-04, #4183**; was proposed when the trio jumped it)
* 32 `ErrorTransactionBuild` (#4247/#4256)
* 33 `ErrorTransactionSigning` (#4256)

Two of those five are now shipped ABI rather than proposals: 27 already was when
the trio moved, and 31 has merged since. That is the argument for the move made
retroactively — a number that looked merely "claimed by an open PR" on
2026-08-02 is unrenumberable ABI two days later, and anything sitting on it
would now be stuck there.

Taking 34–36 rather than back-filling the vacated 28 and 30 costs two integers
in a space that is nowhere near exhausted, and buys two things: the trio reads
as one contiguous family, and it cannot be hit again by anything currently in
flight. **28 and 30 are therefore RESERVED, not free.** Do not reissue them in
this review cycle — a reviewer who saw the earlier numbering would otherwise
find a familiar number attached to an unfamiliar meaning. Rule 1 only permits
reusing a gap this file marks free, and this file marks neither of them free.

The move landed on both branches on 2026-08-02: **#4185** (`3dec774929`) and
**#4256** (`8febac177c`), each across the Rust enum discriminants and every
rustdoc cross-reference, the two `signed_payment.rs` doc references, the JNI
rustdoc (`rs-unified-sdk-jni/src/wallet_manager.rs`), the Swift
`PlatformWalletResultCode` raw values, and Kotlin's `fromPlatformWalletNative`
branches, class KDoc, `WalletManagerNative.kt` KDoc and the `DashSdkErrorTest`
offset assertions. Both `switch`es in Swift are symbolic — `init(ffi:)` matches
cbindgen `PLATFORM_WALLET_FFI_RESULT_CODE_*` constants — so only the enum's raw
values carried a number there.

Neither branch's CI could have caught the collision, for the reason given at the
top of this file: a duplicate integer across two branches produces no textual
conflict, and neither branch's tree contains both variants, so neither
compiler ever sees the E0081. Both were MERGEABLE and green throughout.

### Mirror gap on #4256 — CLOSED (was never a numbering issue)

Noted while grepping the mirrors for this move: #4256 declared
`ErrorTransactionBuild = 32` and `ErrorTransactionSigning = 33` in Rust and
mapped both in Kotlin, but its Swift `PlatformWalletResultCode` declared
**neither** — no `case`, and no arm in `init(ffi:)`, so both fell into that
switch's `default:` and would have reached Swift hosts as `.errorUnknown`,
losing their identity. That is rule 5's Swift clause. It was left for #4256's
author rather than folded into the renumber, since it was a missing mirror and
not a wrong number.

**Fixed.** Verified 2026-08-04 at #4256's head `862036b18d`:
`errorTransactionBuild = 32` and `errorTransactionSigning = 33` raw cases, both
`init(ffi:)` arms, the typed `PlatformWalletError.transactionBuild` /
`.transactionSigning` cases and their `init(result:)` arms are all present. Both
of this file's outstanding Swift mirror gaps — this one and #4204's — closed
between the 2026-08-03 and 2026-08-04 passes.

## Sibling FFI crates

`rs-sdk-ffi`'s `DashSDKErrorCode` (`packages/rs-sdk-ffi/src/error.rs`) is a
**separate** integer space (0–10, plus `InternalError = 99`) and is not contested
by any of the PRs above — none of them modify it. Do not assume a number means
the same thing in both enums.

## Survey provenance

Compiled 2026-08-01 against `v4.2-dev` at `ed4116b26c`, re-verified 2026-08-02
against `v4.2-dev` at `5d68612a45` (where `ErrorShutdownIncomplete = 27`,
PR #4268 `429667e723`, entered the merged table), re-verified 2026-08-03 against
that same base, and **re-verified again 2026-08-04 against `v4.2-dev` at
`97904ed2fc`** (the head on that date; the branch has advanced substantially
since — this whole section is the dated survey, and its merged/frontier
conclusions are superseded by the merged table and frontier note above).

The base moved on 2026-08-04, which is what made that pass necessary: four PRs
merged into `v4.2-dev` that day — **#4191** (`0e2282b586`), **#4183**
(`189a3abb1c`), **#4277** (`6704a41a85`) and **#4251** (`7afc8a8ff3`) — and one
of them, #4183, moved a number out of this file's proposed table and into the
ABI. Each of those four SHAs is the **merge commit on `v4.2-dev`**, confirmed by
`git merge-base --is-ancestor` against `97904ed2fc`, not a PR head SHA.

The 2026-08-04 pass re-read the discriminants directly, in-tree and at the
*current* head of every open PR that touches `error.rs`, `DashSdkError.kt` or
`PlatformWalletResult.swift`, and separately re-checked each PR's file list. It
confirmed — a **2026-08-04 verification snapshot, retained as record** (the
merged table and frontier note above are the current state; 34–41 have merged
since and the frontier has moved on — see the frontier note):

* in-tree at `97904ed2fc`, `error.rs` runs 0–27 contiguously and then **31**,
  with 28, 29, 30 and everything from 32 up absent. So 31 is the only number
  this file had listed as proposed that is now merged, and the frontier is
  unchanged at 38;
* `31 = ErrorSigningKeyUnavailable` has **complete** host mirrors on `v4.2-dev`
  — Swift's raw case, its `init(ffi:)` arm, the typed `PlatformWalletError` case
  and its `init(result:)` arm, and Kotlin's
  `31 -> PlatformWallet.SigningKeyUnavailable` — all introduced by
  `189a3abb1c` itself, so rule 5 was satisfied in the merging commit;
* 29 is still #4184's; 32 and 33 are still #4247/#4256's, which is why the trio
  sits at 34–36; 37 is still #4204's;
* nothing in flight has taken 28, 30, or 38;
* #3968 is unchanged and still numbers 26 / 27 / 28;
* the two Swift mirror gaps this file was tracking — #4204's typed-case gap and
  #4256's missing raw cases — have both been closed.

PR heads of record — a **historical snapshot, read 2026-08-04 (fork era)**
and retained as record. Most non-merged PRs below have since been closed and,
where still needed, recreated in-repository (see the migration note above) —
the exceptions being **#3968 and #4243, which GitHub still reports OPEN** (each
row notes its live status):

| PR | Head | Note |
| --- | --- | --- |
| #3954 | `31e22d5a90` | Closed; superseded by #4268 |
| #3968 | `5931df745a` | Head unchanged since 2026-08-03; still numbers 26 / 27 / 28. Contains base `ed4116b26c` but not `5d68612a45`, and so not `97904ed2fc` either |
| #4183 | `189a3abb1c` | **Merged 2026-08-04** (merge commit); 31 is now ABI |
| #4184 | `11c3677b1c` | Keeps 29 |
| #4185 | `326cd3eab6` | Trio at 34/35/36 |
| #4186 | `1fcdfd6b37` | Modifies `error.rs`; adds no discriminant |
| #4191 | `0e2282b586` | **Merged 2026-08-04** (merge commit); claimed no code |
| #4194 | `560f66a31d` | Modifies `error.rs`; adds no discriminant |
| #4195 | `7d20a638e5` | Modifies `error.rs`; adds no discriminant |
| #4196 | `9909f77546` | Restacked onto #4185; trio 34/35/36; allocates nothing of its own |
| #4204 | `4efecd5b71` | 37; rebased onto the merged base, so it now carries 27 and 31 from trunk; Swift mirror complete |
| #4240 | `a167afe84c` | No file under this crate |
| #4243 | `f4be5b32f0` | Head unchanged; modifies `error.rs`, claims no integer |
| #4247 | `8541073247` | 32, plus #4185's trio |
| #4251 | `7afc8a8ff3` | **Merged 2026-08-04** (merge commit); no file under this crate |
| #4256 | `862036b18d` | 32 / 33 plus the trio; Swift mirror now complete |
| #4258 | `ce8233edb7` | Merged 2026-08-03; claimed no code |
| #4259 | `5b77dfd8f1` | Carries 31 from the merged base |
| #4264 | `bf88c92b85` | Closed; work carried by #4243 |
| #4277 | `6704a41a85` | **Merged 2026-08-04** (merge commit); modifies `error.rs`, claims no integer |

Rows describing open PRs reflect those heads and go stale as the PRs are
updated; the merged table does not.

That churn is the point of dating the table. An earlier revision of this list
carried `#4185 0b0d5c76d6 (post-renumber)`, which was wrong twice over:
`0b0d5c76d6` is the *parent* of the renumber commit `d854debb`, so it was
pre-renumber, and the branch had already moved on. Every head above was read
from GitHub on the date given, not copied forward from a previous revision of
this file, and the claims attributed to #3968, #3954, #4204 and #4259 were
confirmed by reading `error.rs` at each of those heads directly.
