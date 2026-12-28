package org.dashfoundation.dashsdk.persistence.entities

import androidx.room.Entity
import androidx.room.Index
import androidx.room.PrimaryKey
import java.util.Date

/**
 * Port of `PersistentAssetLock.swift` — one tracked asset-lock credit
 * output (DIP-0027), one row per `(walletId, outpoint)`.
 *
 * Swift `@Attribute(.unique)` on `outPointHex` → primary key
 * (`<txid display hex>:<vout>`). Swift `#Index([\.walletId])` → index.
 *
 * No FK to `wallets`: the Swift model declares no relationship — rows are
 * deleted manually by wallet teardown (`deleteWalletData`), which the
 * `AssetLockDao.deleteByWallet` mirror covers.
 */
@Entity(
    tableName = "asset_locks",
    indices = [
        Index(value = ["walletId"]),
        // One lock per operation id within a wallet. SQLite treats NULLs as
        // distinct in a unique index, so locks without an id are unaffected.
        Index(value = ["walletId", "operationId"], unique = true),
    ],
)
data class AssetLockEntity(
    @PrimaryKey val outPointHex: String,
    /** 32-byte owning wallet id. */
    val walletId: ByteArray,
    /** Consensus-encoded asset-lock transaction — opaque passthrough to Rust. */
    val transactionBytes: ByteArray,
    /**
     * `AssetLockFundingType` discriminant: 0 IdentityRegistration,
     * 1 IdentityTopUp, 2 IdentityTopUpNotBound, 3 IdentityInvitation,
     * 4 AssetLockAddressTopUp, 5 AssetLockShieldedAddressTopUp.
     */
    val fundingTypeRaw: Int,
    /**
     * Identity index slot consumed by this lock. Swift `Int32`. -1 (Rust's
     * `u32::MAX`) for a registration lock rebuilt from the chain, whose slot is
     * not known until a resume takes one.
     */
    val identityIndexRaw: Int,
    /** BIP44 account index the funding tx was built from. Swift `Int32`. */
    val accountIndexRaw: Int = 0,
    /** Locked amount in duffs. Swift `Int64`. */
    val amountDuffs: Long,
    /**
     * `AssetLockStatus` discriminant: 0 Built, 1 Broadcast,
     * 2 InstantSendLocked, 3 ChainLocked, 4 Consumed,
     * 5 RecoveredFromChain, 6 DrainCompleted, 7 Refunded.
     *
     * `4`, `6` and `7` are terminal (`6` is the receipt of a finished wallet
     * drain, and the only status that reports its operation as completed;
     * `7` says that the recipients in [platformAddressRecipients] were not
     * paid and the value went back to this wallet, so never show it as
     * paid); `5` is NOT, its higher discriminant
     * notwithstanding. `5` means Core finality is proven while
     * Platform-side consumption is unknown — what the restore scan and the
     * chainlock-promotion path write — so it belongs in every "still
     * recoverable" predicate alongside `1..3`, and a contiguous `1..3`
     * range silently drops it.
     */
    val statusRaw: Int,
    /**
     * Bincode-encoded `AssetLockProof` (dpp standard config) — opaque
     * passthrough decoded only by Rust. `null` until IS/Chain-locked.
     */
    val proofBytes: ByteArray? = null,
    /** 20-byte recipient platform-address hash (fundingTypeRaw == 4 only). */
    val recipientPlatformAddressHash: ByteArray? = null,
    /** 0 = P2PKH, 1 = P2SH; Swift `UInt8?` → [Int]?. Null iff hash is null. */
    val recipientPlatformAddressType: Int? = null,
    /**
     * The 16-byte operation id of the wallet drain this lock was built for
     * (Swift `PersistentAssetLock.operationId`), or null for every other
     * lock. Written by `onPersistAssetLockOperationId` in the same round as
     * the row, never changed afterwards, and kept through later status
     * upserts and on the terminal row: Rust finds a drain's lock by it
     * after a restart, and reads its absence as "not sent".
     */
    val operationId: ByteArray? = null,
    val createdAt: Date = Date(),
    /** Swift names this `updatedAt` (not `lastUpdated`). */
    val updatedAt: Date = Date(),
    /**
     * The raw 43-byte Orchard recipient a shielded funding
     * (`fundingTypeRaw == 5`) was built to pay (Swift
     * `PersistentAssetLock.shieldedRecipientRaw43`), or null for other
     * funding types and for shielded locks tracked before the recipient was
     * recorded. Written by `onPersistAssetLockShieldedRecipient` in the same
     * round as the row, never changed afterwards, and kept through later
     * status upserts and on the terminal row: a resume after a restart pays
     * this recipient and refuses another. Last, so positional calls that
     * pass the timestamps keep compiling.
     */
    val shieldedRecipientRaw43: ByteArray? = null,
    /**
     * The 32-byte id of the identity an unbound identity top-up
     * (`fundingTypeRaw == 2`) was built or assigned to pay (SQLite
     * `V026__asset_lock_identity_recipient`), or null for every other lock
     * and for an unbound lock rebuilt from the chain until the user assigns
     * one. Written by `onPersistAssetLockIdentityRecipient`, after the row's
     * upsert in the same round or alone in an assignment round, never
     * changed afterwards, and kept through later status upserts and on the
     * terminal row: a resume after a restart pays this identity and refuses
     * another.
     */
    val identityRecipientId: ByteArray? = null,
    /**
     * The Platform addresses an external Platform-address funding
     * (`fundingTypeRaw == 4`) was built to pay, as native's opaque record of
     * 1 to 8192 bytes (SQLite `V033__asset_lock_platform_address_recipients`).
     * Never parse it: read a lock's recipients with
     * `ManagedPlatformWallet.assetLockPlatformAddressRecipients`. Written by
     * `onPersistAssetLockPlatformAddressRecipients` in the same round as the
     * row, never changed afterwards, and kept through later status upserts
     * and on the terminal row: a resume after a restart pays exactly those
     * addresses.
     *
     * Non-null means the lock pays someone else. Null does not mean the
     * opposite: beside an owned funding, a payment to someone else tracked
     * before recipients were recorded, or rebuilt from the chain, has none
     * either.
     */
    val platformAddressRecipients: ByteArray? = null,
)
