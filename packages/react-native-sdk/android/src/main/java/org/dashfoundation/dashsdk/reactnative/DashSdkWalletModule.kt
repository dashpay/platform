package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import kotlinx.coroutines.flow.first
import org.dashfoundation.dashsdk.faucet.TestnetFaucet
import org.dashfoundation.dashsdk.keywallet.AccountExtendedPublicKey
import org.dashfoundation.dashsdk.keywallet.Address
import org.dashfoundation.dashsdk.keywallet.Mnemonic
import org.dashfoundation.dashsdk.wallet.abandonPendingOperation
import org.dashfoundation.dashsdk.wallet.deriveIdentityAuthKeyAtSlot
import org.dashfoundation.dashsdk.wallet.pendingOperationStoreStatus
import org.dashfoundation.dashsdk.wallet.pendingOperations
import org.dashfoundation.dashsdk.wallet.providerKeyAtIndex

/**
 * The wallet area's module, `DashSdkWallet`: the codegen spec of
 * `src/NativeDashSdkWallet.ts` over the Kotlin SDK.
 *
 * The template of an area module: it extends its own generated spec, holds a
 * [ModuleCalls] for the shared plumbing, closes it in [invalidate], and makes
 * each call with [ModuleCalls.run], reading every argument there first. A
 * module that sends events adds an emitter to its spec, delivers through
 * `calls.eventGate { emitOnEvent(it) }` and closes that gate first in
 * [invalidate], as [DashSdkModule] does. A call that starts something per
 * manager cancels it in [ManagerEntry.onClose].
 *
 * The stored-row reads (`storedWallets`, `walletAccounts`, ...) take the
 * current value of the SDK's Room DAOs on the manager entry's `database` and
 * copy the rows out ([WalletResults]); nothing is ever written there. The
 * area's object and array arguments are read with [WalletArgs].
 */
class DashSdkWalletModule(reactContext: ReactApplicationContext) : NativeDashSdkWalletSpec(reactContext) {

    private val calls = ModuleCalls(reactContext)

    /** Cancels the calls in flight, whose promises reject. */
    override fun invalidate() {
        calls.close()
        super.invalidate()
    }

    // ── Mnemonics ──────────────────────────────────────────────────────

    /** `Mnemonic.generate(wordCount)`, English. */
    override fun generateMnemonic(wordCount: Double?, promise: Promise) = calls.run(promise) {
        Mnemonic.generate(Marshal.count(wordCount, "wordCount"))
    }

    /** `Mnemonic.validate(phrase)`. */
    override fun validateMnemonic(phrase: String?, promise: Promise) = calls.run(promise) {
        Mnemonic.validate(Marshal.present(phrase, "phrase"))
    }

    // ── Secure storage ─────────────────────────────────────────────────

    /** `WalletStorage.retrieveMnemonic(walletId)` of the manager's storage; `null` when none is stored. */
    override fun walletMnemonic(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val entry = entry(managerId)
        entry.walletStorage.retrieveMnemonic(walletIdBytes(walletId))
    }

    /** `WalletStorage.listWalletIdsWithMnemonic()`, the ids as its entry names hold them. */
    override fun walletIdsWithMnemonic(managerId: String?, promise: Promise) = calls.run(promise) {
        array(entry(managerId).walletStorage.listWalletIdsWithMnemonic())
    }

    /** `WalletStorage.deleteMnemonic(walletId)`. */
    override fun deleteWalletMnemonic(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val entry = entry(managerId)
        entry.walletStorage.deleteMnemonic(walletIdBytes(walletId))
        null
    }

    /** `WalletStorage.metadata(walletId)` of the manager's storage; `null` when none is stored. */
    override fun walletKeychainMetadata(managerId: String?, walletId: String?, promise: Promise) =
        calls.run(promise) {
            val entry = entry(managerId)
            entry.walletStorage.metadata(walletIdBytes(walletId))?.let { map(WalletResults.keychainMetadata(it)) }
        }

    /** `WalletStorage.setMetadata(metadata, walletId)` of the manager's storage. */
    override fun setWalletKeychainMetadata(
        managerId: String?,
        walletId: String?,
        metadata: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val entry = entry(managerId)
        val id = walletIdBytes(walletId)
        entry.walletStorage.setMetadata(WalletArgs.keychainMetadata(metadata), id)
        null
    }

    /** `WalletStorage.deleteMetadata(walletId)` of the manager's storage. */
    override fun deleteWalletKeychainMetadata(managerId: String?, walletId: String?, promise: Promise) =
        calls.run(promise) {
            val entry = entry(managerId)
            entry.walletStorage.deleteMetadata(walletIdBytes(walletId))
            null
        }

    // ── Stored rows ────────────────────────────────────────────────────

    /** `walletDao().observeAll()`, its current value. */
    override fun storedWallets(managerId: String?, promise: Promise) = calls.run(promise) {
        val rows = entry(managerId).database.walletDao().observeAll().first()
        array(rows.map(WalletResults::storedWallet))
    }

    /** `accountDao().observeByWallet(walletId)`, its current value. */
    override fun walletAccounts(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val rows = entry(managerId).database.accountDao().observeByWallet(walletIdBytes(walletId)).first()
        array(rows.map(WalletResults::storedAccount))
    }

    /** `coreAddressDao().observeByAccount(accountId)` of each `accountDao().observeByWallet(walletId)` row. */
    override fun walletCoreAddresses(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val database = entry(managerId).database
        val accounts = database.accountDao().observeByWallet(walletIdBytes(walletId)).first()
        array(
            accounts.flatMap { account ->
                database.coreAddressDao().observeByAccount(account.id).first()
                    .map { WalletResults.storedCoreAddress(it, account) }
            },
        )
    }

    /** `txoDao().observeByWallet(walletId)`, its current value. */
    override fun walletTxos(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val rows = entry(managerId).database.txoDao().observeByWallet(walletIdBytes(walletId)).first()
        array(rows.map(WalletResults::storedTxo))
    }

    /**
     * `transactionDao().getWalletTransactions(walletId, txids)`: the
     * display-order txids, each reversed to the wire order the rows are keyed
     * by, as [walletId] sees them. A txid the wallet has no part in is left
     * out, as on iOS (`WalletTransaction.history`).
     */
    override fun storedTransactions(managerId: String?, walletId: String?, txids: ReadableArray?, promise: Promise) =
        calls.run(promise) {
            val wallet = walletIdBytes(walletId)
            val ids = WalletArgs.txidList(txids, "txids")
            val rows = entry(managerId).database.transactionDao().getWalletTransactions(wallet, ids)
            array(rows.map(WalletResults::storedTransaction))
        }

    /** `identityDao().observeByWallet(walletId)`, then `publicKeyDao().getByIdentityId(base58 id)` of each. */
    override fun walletIdentityKeys(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val database = entry(managerId).database
        val identities = database.identityDao().observeByWallet(walletIdBytes(walletId)).first()
        array(
            identities.flatMap { identity ->
                database.publicKeyDao().getByIdentityId(Base58.encode(identity.identityId))
                    .map { WalletResults.storedIdentityKey(it, identity) }
            },
        )
    }

    // ── Balances and unlock ────────────────────────────────────────────

    /** `PlatformWalletManager.accountBalances(walletId)`, its JSON array; an empty list when it answers none. */
    override fun accountBalances(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val json = manager(managerId).accountBalances(walletIdBytes(walletId))
            ?: throw BridgeException("accountBalances returned no result")
        array(WalletResults.accountBalances(json))
    }

    /** `ManagedPlatformWallet.balance()`. */
    override fun walletBalance(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        map(WalletResults.walletBalance(wallet(managerId, walletId).balance()))
    }

    /** `PlatformWalletManager.unlockWalletFromKeystore(managed)`. */
    override fun unlockWallet(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val entry = entry(managerId)
        entry.manager.unlockWalletFromKeystore(entry.wallet(walletIdBytes(walletId)))
    }

    /** `PlatformWalletManager.dashPayUnlockStatus.value[walletIdHex]`; `null` when none is published. */
    override fun walletUnlockStatus(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val key = Marshal.hex(walletIdBytes(walletId))
        manager(managerId).dashPayUnlockStatus.value[key]?.let { map(WalletResults.unlockStatus(it)) }
    }

    // ── Keys ───────────────────────────────────────────────────────────

    /** `AccountExtendedPublicKey.toText(bytes)`; `null` for bytes Rust cannot read, as on iOS. */
    override fun accountExtendedPublicKey(extendedPublicKeyBytes: String?, promise: Promise) = calls.run(promise) {
        AccountExtendedPublicKey.toText(
            Marshal.bytes(Marshal.present(extendedPublicKeyBytes, "extendedPublicKeyBytes"), "extendedPublicKeyBytes"),
        )
    }

    /** `PlatformWalletManager.providerKeyAtIndex(walletId, kind, index, includePrivate)`. */
    override fun providerKey(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val manager = manager(managerId)
            val id = walletIdBytes(walletId)
            val key = WalletArgs.providerKey(args)
            map(WalletResults.providerKey(manager.providerKeyAtIndex(id, key.kind, key.index, key.includePrivate)))
        }

    /** `PlatformWalletManager.coreAddressPrivateKey(walletId, address)`; the key is cleared once copied. */
    override fun coreAddressPrivateKey(managerId: String?, walletId: String?, address: String?, promise: Promise) =
        calls.run(promise) {
            val manager = manager(managerId)
            val key = manager.coreAddressPrivateKey(walletIdBytes(walletId), Marshal.present(address, "address"))
            try {
                map(mapOf("hex" to String(key.hex), "wif" to String(key.wif)))
            } finally {
                key.clear()
            }
        }

    // ── Core payments ──────────────────────────────────────────────────

    /**
     * `ManagedPlatformWallet.sendToAddresses(recipients, network,
     * mnemonicResolverHandle[, accountType][, accountIndex])`. The Kotlin SDK
     * rejects a refused broadcast, so only `accepted` resolves.
     */
    override fun sendCoreTransaction(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val entry = entry(managerId)
            val wallet = entry.wallet(walletIdBytes(walletId))
            val send = WalletArgs.send(args)
            val resolver = entry.manager.mnemonicResolverHandle
            // Only what the host passed is passed: an omitted option keeps
            // the Kotlin SDK's default.
            val txid = when {
                send.accountType != null && send.accountIndex != null -> wallet.sendToAddresses(
                    send.recipients, entry.network, resolver,
                    accountType = send.accountType, accountIndex = send.accountIndex,
                )
                send.accountType != null ->
                    wallet.sendToAddresses(send.recipients, entry.network, resolver, accountType = send.accountType)
                send.accountIndex != null ->
                    wallet.sendToAddresses(send.recipients, entry.network, resolver, accountIndex = send.accountIndex)
                else -> wallet.sendToAddresses(send.recipients, entry.network, resolver)
            }
            map(mapOf("kind" to "accepted", "txid" to txid))
        }

    /** `Address.validate(address, network)`. */
    override fun validateCoreAddress(address: String?, network: String?, promise: Promise) = calls.run(promise) {
        val text = Marshal.present(address, "address")
        Address.validate(text, OpenOptions.network(Marshal.present(network, "network"), "network"))
    }

    /** `TestnetFaucet().requestCoreDash(address)`. */
    override fun requestTestnetFaucet(address: String?, promise: Promise) = calls.run(promise) {
        val text = Marshal.present(address, "address")
        map(WalletResults.faucetOutcome(TestnetFaucet().requestCoreDash(text)))
    }

    // ── Pending operations ─────────────────────────────────────────────

    /** `PlatformWalletManager.pendingOperations(walletId)`. */
    override fun pendingOperations(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val id = walletIdBytes(walletId)
        array(manager(managerId).pendingOperations(id).map(WalletResults::pendingOperation))
    }

    /** `PlatformWalletManager.pendingOperationStoreStatus()`. */
    override fun pendingOperationStoreStatus(managerId: String?, promise: Promise) = calls.run(promise) {
        WalletResults.pendingOperationStoreStatus(manager(managerId).pendingOperationStoreStatus())
    }

    /** `PlatformWalletManager.abandonPendingOperation(walletId, operationId, acknowledgingPossibleExecution)`. */
    override fun abandonPendingOperation(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
        val id = walletIdBytes(walletId)
        val given = WalletArgs.abandonPendingOperation(args)
        manager(managerId).abandonPendingOperation(
            id, given.operationId, acknowledgingPossibleExecution = given.acknowledged,
        )
        null
    }

    // ── Key health ─────────────────────────────────────────────────────

    /**
     * `PlatformWalletManager.deriveIdentityAuthKeyAtSlot(walletId, identityIndex, keyId[, keyType],
     * expectedPublicKeyData)`, on the manager's network. The private key is cleared once the
     * public half is copied.
     */
    override fun deriveIdentityKeyAtSlot(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val manager = manager(managerId)
            val id = walletIdBytes(walletId)
            val slot = WalletArgs.deriveAtSlot(args)
            val key = if (slot.keyType == null) {
                manager.deriveIdentityAuthKeyAtSlot(
                    id, slot.identityIndex, slot.keyId, expectedPublicKeyData = slot.expectedPublicKeyData,
                )
            } else {
                manager.deriveIdentityAuthKeyAtSlot(
                    id, slot.identityIndex, slot.keyId, slot.keyType, slot.expectedPublicKeyData,
                )
            }
            try {
                map(WalletResults.identityKeyAtSlot(key))
            } finally {
                key.clear()
            }
        }

    /** `WalletStorage.probeIdentityKeyRecoverability(pubkeyHex[, keyType])` of the manager's storage. */
    override fun probeIdentityKeyRecoverability(
        managerId: String?,
        publicKeyData: String?,
        keyType: Double?,
        promise: Promise,
    ) = calls.run(promise) {
        val storage = entry(managerId).walletStorage
        val pubkeyHex = Marshal.hex(Marshal.bytes(Marshal.present(publicKeyData, "publicKeyData"), "publicKeyData"))
        val type = keyType?.let { Marshal.count(it, "keyType") }
        if (type == null) {
            storage.probeIdentityKeyRecoverability(pubkeyHex)
        } else {
            storage.probeIdentityKeyRecoverability(pubkeyHex, type)
        }
    }

    /** `PlatformWalletManager.repairIdentityKey(walletId, identityId, keyId)`. */
    override fun repairIdentityKey(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        keyId: Double?,
        promise: Promise,
    ) = calls.run(promise) {
        manager(managerId).repairIdentityKey(
            walletIdBytes(walletId),
            identityIdBytes(identityId, "identityId"),
            Marshal.count(keyId, "keyId"),
        )
    }

    companion object {
        const val NAME = NativeDashSdkWalletSpec.NAME
    }
}
