package org.dashfoundation.dashsdk.reactnative

import java.util.Date
import org.dashfoundation.dashsdk.faucet.TestnetFaucetOutcome
import org.dashfoundation.dashsdk.persistence.WalletTransaction
import org.dashfoundation.dashsdk.persistence.entities.AccountEntity
import org.dashfoundation.dashsdk.persistence.entities.CoreAddressEntity
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.dashsdk.persistence.entities.PublicKeyEntity
import org.dashfoundation.dashsdk.persistence.entities.TxoEntity
import org.dashfoundation.dashsdk.persistence.entities.WalletEntity
import org.dashfoundation.dashsdk.security.WalletMetadata
import org.dashfoundation.dashsdk.wallet.DashPayUnlockStatus
import org.dashfoundation.dashsdk.wallet.DerivedIdentityKey
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PendingOperation
import org.dashfoundation.dashsdk.wallet.PendingOperationKind
import org.dashfoundation.dashsdk.wallet.PendingOperationStatus
import org.dashfoundation.dashsdk.wallet.PendingOperationStoreStatus
import org.dashfoundation.dashsdk.wallet.ProviderDerivedKey
import org.json.JSONArray
import org.json.JSONObject

/**
 * The wallet area's results as the plain shapes of `src/wallet.ts`: stored
 * Room rows and Kotlin SDK values copied field by field. Nothing is renamed
 * beyond the shape's names, filtered, sorted or defaulted.
 */
internal object WalletResults {
    /** `StoredWallet` from a `WalletEntity` row. */
    fun storedWallet(row: WalletEntity): Map<String, Any?> = mapOf(
        "walletId" to Marshal.hex(row.walletId),
        "walletGroupId" to hexOrNull(row.walletGroupId),
        "networkRaw" to row.networkRaw,
        "name" to row.name,
        "description" to row.walletDescription,
        "birthHeight" to row.birthHeight,
        "syncedHeight" to row.syncedHeight,
        "lastSynced" to Marshal.decimal(row.lastSynced),
        "isImported" to row.isImported,
        "createdAtMs" to millis(row.createdAt),
        "lastUpdatedMs" to millis(row.lastUpdated),
    )

    /** `StoredAccountKey` of an `AccountEntity` row. */
    fun accountKey(row: AccountEntity): Map<String, Any?> = mapOf(
        "accountType" to row.accountType,
        "accountIndex" to row.accountIndex,
        "standardTag" to row.standardTag,
        "registrationIndex" to row.registrationIndex,
        "keyClass" to row.keyClass,
        "userIdentityId" to idOrNull(row.userIdentityId),
        "friendIdentityId" to idOrNull(row.friendIdentityId),
    )

    /** `StoredAccount` from an `AccountEntity` row. */
    fun storedAccount(row: AccountEntity): Map<String, Any?> = accountKey(row) + mapOf(
        "accountTypeName" to row.accountTypeName,
        "balanceConfirmed" to Marshal.decimal(row.balanceConfirmed),
        "balanceUnconfirmed" to Marshal.decimal(row.balanceUnconfirmed),
        "externalHighestUsed" to row.externalHighestUsed,
        "internalHighestUsed" to row.internalHighestUsed,
        "extendedPublicKeyBytes" to hexOrNull(row.accountExtendedPubKeyBytes),
        "createdAtMs" to millis(row.createdAt),
        "lastUpdatedMs" to millis(row.lastUpdated),
    )

    /** `StoredCoreAddress` from a `CoreAddressEntity` row of [account]. Android rows have no key type. */
    fun storedCoreAddress(row: CoreAddressEntity, account: AccountEntity): Map<String, Any?> = mapOf(
        "address" to row.address,
        "account" to accountKey(account),
        "publicKey" to hexOrNull(row.publicKey),
        "keyType" to null,
        "poolTypeTag" to row.poolTypeTag,
        "addressIndex" to row.addressIndex,
        "derivationPath" to row.derivationPath,
        "isUsed" to row.isUsed,
        "firstSeenHeight" to row.firstSeenHeight,
        "lastSeenHeight" to row.lastSeenHeight,
        "balance" to Marshal.decimal(row.balance),
        "createdAtMs" to millis(row.createdAt),
        "lastUpdatedMs" to millis(row.lastUpdated),
    )

    /**
     * `StoredTxo` from a `TxoEntity` row. The row stores its txids and its
     * 36-byte outpoint in wire order; they are written in display order
     * ([Marshal.displayHex]), as explorers show them.
     */
    fun storedTxo(row: TxoEntity): Map<String, Any?> = mapOf(
        "outPointHex" to Marshal.outPointHex(row.outpoint, "outpoint"),
        "txid" to Marshal.displayHexOrNull(row.txid),
        "vout" to row.vout,
        "amount" to Marshal.decimal(row.amount),
        "address" to row.address,
        "height" to row.height,
        "isCoinbase" to row.isCoinbase,
        "isConfirmed" to row.isConfirmed,
        "isInstantLocked" to row.isInstantLocked,
        "isLocked" to row.isLocked,
        "isSpent" to row.isSpent,
        "spendingTxid" to Marshal.displayHexOrNull(row.spendingTxid),
        "createdAtMs" to millis(row.createdAt),
        "lastUpdatedMs" to millis(row.lastUpdated),
    )

    /**
     * `StoredTransaction` from one wallet's view of a transaction:
     * `direction`, `netAmount` (signed) and `fee` are that wallet's own, null
     * while the SDK has not worked them out; every other field is the shared
     * row's. The txid and block hash are stored in wire order and written in
     * display order ([Marshal.displayHex]).
     */
    fun storedTransaction(entry: WalletTransaction): Map<String, Any?> = mapOf(
        "txid" to Marshal.displayHex(entry.record.txid),
        "transactionData" to Marshal.hex(entry.record.transactionData),
        "context" to entry.record.context,
        "blockHeight" to entry.record.blockHeight,
        "blockHash" to Marshal.displayHexOrNull(entry.record.blockHash),
        "blockTimestamp" to entry.record.blockTimestamp,
        "blockPosition" to if (entry.record.hasBlockPosition) entry.record.blockPosition else null,
        "direction" to entry.direction,
        "transactionType" to entry.record.transactionType,
        "transactionTypeKind" to entry.record.transactionTypeKind,
        "netAmount" to entry.netAmount?.toString(),
        "fee" to entry.fee?.let(Marshal::decimal),
        "label" to entry.record.label,
        "firstSeen" to Marshal.decimal(entry.record.firstSeen),
        "createdAtMs" to millis(entry.record.createdAt),
        "lastUpdatedMs" to millis(entry.record.lastUpdated),
    )

    /** `WalletIdentityKey` from a `PublicKeyEntity` row of [identity]. */
    fun storedIdentityKey(row: PublicKeyEntity, identity: IdentityEntity): Map<String, Any?> = mapOf(
        "identityId" to Marshal.hex(identity.identityId),
        "identityIndex" to identity.identityIndex,
        "keyId" to row.keyId,
        "purpose" to row.purpose,
        "securityLevel" to row.securityLevel,
        "keyType" to row.keyType,
        "publicKeyData" to Marshal.hex(row.publicKeyData),
        "readOnly" to row.readOnly,
        "disabledAt" to row.disabledAt?.toString(),
        "hasPrivateKeyIdentifier" to (row.privateKeyKeychainIdentifier != null),
    )

    /**
     * `AccountBalance[]` from the JSON array of
     * `PlatformWalletManager.accountBalances`. Its balance numbers are
     * unsigned 64-bit; they are written back as decimal strings unchanged.
     */
    fun accountBalances(json: String): List<Map<String, Any?>> {
        val array = JSONArray(json)
        return (0 until array.length()).map { index ->
            val row = array.getJSONObject(index)
            mapOf(
                "typeTag" to row.getInt("typeTag"),
                "standardTag" to row.getInt("standardTag"),
                "index" to row.getLong("index").toDouble(),
                "registrationIndex" to row.getLong("registrationIndex").toDouble(),
                "keyClass" to row.getLong("keyClass").toDouble(),
                "userIdentityId" to row.getString("userIdentityId"),
                "friendIdentityId" to row.getString("friendIdentityId"),
                "confirmed" to unsignedText(row, "confirmed"),
                "unconfirmed" to unsignedText(row, "unconfirmed"),
                "immature" to unsignedText(row, "immature"),
                "locked" to unsignedText(row, "locked"),
                "keysUsed" to row.getLong("keysUsed").toDouble(),
                "keysTotal" to row.getLong("keysTotal").toDouble(),
            )
        }
    }

    /** `WalletBalance` from `ManagedPlatformWallet.balance()`. */
    fun walletBalance(balance: ManagedPlatformWallet.Balance): Map<String, Any?> = mapOf(
        "confirmed" to Marshal.decimal(balance.confirmed),
        "unconfirmed" to Marshal.decimal(balance.unconfirmed),
        "immature" to Marshal.decimal(balance.immature),
        "locked" to Marshal.decimal(balance.locked),
    )

    /** `WalletUnlockStatus`. */
    /** `WalletKeychainMetadata` of the Kotlin SDK's [WalletMetadata]. */
    fun keychainMetadata(metadata: WalletMetadata): Map<String, Any?> = mapOf(
        "name" to metadata.name,
        "description" to metadata.walletDescription,
        "networks" to metadata.networks,
        "birthHeight" to metadata.birthHeight?.toDouble(),
    )

    /** `ProviderKey` of a [ProviderDerivedKey]. */
    fun providerKey(key: ProviderDerivedKey): Map<String, Any?> = mapOf(
        "index" to key.index.toDouble(),
        "publicKey" to key.publicKeyHex,
        "legacyPublicKey" to key.legacyPublicKeyHex,
        "nodeId" to key.nodeIdHex,
        "privateKey" to key.privateKeyHex,
        "address" to key.address,
        "privateKeyWif" to key.privateKeyWif,
    )

    /** `TestnetFaucetOutcome`: the fields of its `kind` only, as on iOS. */
    fun faucetOutcome(outcome: TestnetFaucetOutcome): Map<String, Any?> = when (outcome) {
        is TestnetFaucetOutcome.Sent -> mapOf("kind" to "sent", "txid" to outcome.txid, "amount" to outcome.amount)
        is TestnetFaucetOutcome.RateLimited -> mapOf("kind" to "rateLimited", "message" to outcome.message)
        is TestnetFaucetOutcome.Failed -> mapOf("kind" to "failed", "reason" to outcome.reason)
    }

    /** `IdentityKeyAtSlot`: the public half of a [DerivedIdentityKey]; its private key is not copied. */
    fun identityKeyAtSlot(key: DerivedIdentityKey): Map<String, Any?> = mapOf(
        "keyType" to key.keyType.ffiValue.toDouble(),
        "identityIndex" to key.identityIndex.toDouble(),
        "keyIndex" to key.keyIndex.toDouble(),
        "derivationPath" to key.derivationPath,
        "publicKeyData" to Marshal.hex(key.publicKeyData),
        "publicKeyHash" to Marshal.hex(key.publicKeyHash),
    )

    /** `PendingOperation`, also of the `pendingOperationResolved` event. */
    fun pendingOperation(operation: PendingOperation): Map<String, Any?> = mapOf(
        "id" to Marshal.hex(operation.id),
        "walletId" to Marshal.hex(operation.walletId),
        "kind" to pendingOperationKind(operation.kind),
        "status" to pendingOperationStatus(operation.status),
        "isOpen" to operation.isOpen,
        "outcomeApplied" to operation.outcomeApplied,
        "isStalled" to operation.isStalled,
        "canAbandon" to operation.canAbandon,
        "createdAtUnixSeconds" to Marshal.decimal(operation.createdAtUnixSeconds),
        "lastAttemptAtUnixSeconds" to operation.lastAttemptAtUnixSeconds?.let(Marshal::decimal),
        "closedAtUnixSeconds" to operation.closedAtUnixSeconds?.let(Marshal::decimal),
        "rebroadcasts" to operation.rebroadcasts.toDouble(),
    )

    /**
     * `PendingOperationKind`. A kind the Kotlin SDK has no case for stays
     * `unknown` with its tag: which kind a number means is not decided here.
     */
    private fun pendingOperationKind(kind: PendingOperationKind): Map<String, Any?> = when (kind) {
        is PendingOperationKind.IdentityTopUpFromAddresses ->
            mapOf("kind" to "identityTopUpFromAddresses", "identityId" to Marshal.hex(kind.identityId))
        is PendingOperationKind.IdentityCreditWithdrawal ->
            mapOf("kind" to "identityCreditWithdrawal", "identityId" to Marshal.hex(kind.identityId))
        is PendingOperationKind.IdentityCreditTransfer -> mapOf(
            "kind" to "identityCreditTransfer",
            "identityId" to Marshal.hex(kind.identityId),
            "recipientId" to Marshal.hex(kind.recipientId),
        )
        is PendingOperationKind.IdentityCreditTransferToAddresses ->
            mapOf("kind" to "identityCreditTransferToAddresses", "identityId" to Marshal.hex(kind.identityId))
        PendingOperationKind.PlatformAddressTransfer -> mapOf("kind" to "platformAddressTransfer")
        PendingOperationKind.PlatformAddressWithdrawal -> mapOf("kind" to "platformAddressWithdrawal")
        PendingOperationKind.ShieldFromAddresses -> mapOf("kind" to "shieldFromAddresses")
        is PendingOperationKind.ShieldFromIdentity ->
            mapOf("kind" to "shieldFromIdentity", "identityId" to Marshal.hex(kind.identityId))
        is PendingOperationKind.Unknown -> mapOf("kind" to "unknown", "tag" to kind.tag.toDouble())
    }

    private fun pendingOperationStatus(status: PendingOperationStatus): Map<String, Any?> = when (status) {
        PendingOperationStatus.Recorded -> mapOf("kind" to "recorded")
        PendingOperationStatus.Dispatched -> mapOf("kind" to "dispatched")
        is PendingOperationStatus.Landed -> mapOf("kind" to "landed", "height" to Marshal.decimal(status.height))
        is PendingOperationStatus.FailedPaid -> mapOf(
            "kind" to "failedPaid",
            "height" to Marshal.decimal(status.height),
            "code" to status.code.toDouble(),
        )
        PendingOperationStatus.CannotLand -> mapOf("kind" to "cannotLand")
        is PendingOperationStatus.Unattributed ->
            mapOf("kind" to "unattributed", "height" to Marshal.decimal(status.height))
        PendingOperationStatus.Abandoned -> mapOf("kind" to "abandoned")
        PendingOperationStatus.Unreadable -> mapOf("kind" to "unreadable")
        is PendingOperationStatus.Unknown -> mapOf("kind" to "unknown", "raw" to status.raw.toDouble())
    }

    /** `PendingOperationStoreStatus`. */
    fun pendingOperationStoreStatus(status: PendingOperationStoreStatus): String = when (status) {
        PendingOperationStoreStatus.IN_MEMORY -> "inMemory"
        PendingOperationStoreStatus.FILE -> "file"
        PendingOperationStoreStatus.DATABASE -> "database"
    }

    fun unlockStatus(status: DashPayUnlockStatus): Map<String, Any?> = mapOf(
        "pendingAccountBuilds" to status.pendingAccountBuilds,
        "seedMismatch" to status.seedMismatch,
        "draining" to status.draining,
    )

    /**
     * The JSON number [key] of [row] as decimal text, as Rust wrote it: a
     * `u64` above `Long.MAX_VALUE` is not a `Long`, so the token is read as
     * written rather than through a `Long`.
     */
    private fun unsignedText(row: JSONObject, key: String): String {
        val value = row.get(key)
        if (value !is Number) throw BridgeException("accountBalances: $key is not a number")
        val text = value.toString()
        if (text.isEmpty() || text.any { it !in '0'..'9' }) {
            throw BridgeException("accountBalances: $key is not an unsigned integer")
        }
        return text
    }

    private fun millis(date: Date): String = date.time.toString()

    /** An account's identity id. The Kotlin SDK stores 32 zero bytes for an account that has none. */
    private fun idOrNull(bytes: ByteArray?): String? =
        hexOrNull(bytes?.takeIf { id -> id.any { it != 0.toByte() } })

    private fun hexOrNull(bytes: ByteArray?): String? =
        if (bytes == null || bytes.isEmpty()) null else Marshal.hex(bytes)
}
