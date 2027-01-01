package org.dashfoundation.dashsdk.persistence

import java.nio.ByteBuffer
import java.nio.ByteOrder
import org.dashfoundation.dashsdk.ffi.NativePersistenceBridge
import org.dashfoundation.dashsdk.persistence.dao.PlatformP2pqkhAddressDao
import org.dashfoundation.dashsdk.persistence.entities.PlatformP2pqkhAddressEntity

/**
 * Where a P2PQKH address's key is derived: the row key of
 * [PlatformP2pqkhAddressEntity] within a wallet. 32-bit unsigned levels are
 * held as [Long].
 */
internal data class P2pqkhAddressSlot(
    val accountIndex: Long,
    val keyClass: Long,
    val keyType: Int,
    val addressIndex: Long,
)

/**
 * One P2PQKH address as the persistence callbacks carry it
 * ([NativePersistenceBridge.onPersistP2pqkhAddresses]). `balance`, `nonce`
 * and `asOfHeight` speak only when [hasFunds] is set.
 */
internal class P2pqkhAddressRow(
    val slot: P2pqkhAddressSlot,
    val hash: ByteArray,
    val used: Boolean,
    val hasFunds: Boolean,
    val nonce: Long,
    val balance: Long,
    val asOfHeight: Long,
)

/**
 * The packed rows of [NativePersistenceBridge.onPersistP2pqkhAddresses] and
 * [NativePersistenceBridge.onLoadWalletP2pqkhAddresses]: the layout
 * `rs-unified-sdk-jni/src/persistence.rs` packs, little-endian, see
 * [NativePersistenceBridge.P2PQKH_ADDRESS_ENTRY_SIZE].
 */
internal object P2pqkhAddressRows {
    private const val SIZE = NativePersistenceBridge.P2PQKH_ADDRESS_ENTRY_SIZE
    private const val U32 = 0xFFFF_FFFFL

    /** The rows in [packed]; throws when it is not a whole number of well-formed rows. */
    fun unpack(packed: ByteArray): List<P2pqkhAddressRow> {
        require(packed.size % SIZE == 0) { "P2PQKH address rows are not a whole number of rows" }
        val buffer = ByteBuffer.wrap(packed).order(ByteOrder.LITTLE_ENDIAN)
        return List(packed.size / SIZE) {
            val accountIndex = buffer.int.toLong() and U32
            val keyClass = buffer.int.toLong() and U32
            val addressIndex = buffer.int.toLong() and U32
            val keyType = buffer.get().toInt() and 0xFF
            val used = flag(buffer.get())
            val hasFunds = flag(buffer.get())
            val nonce = buffer.int.toLong() and U32
            val balance = buffer.long
            val asOfHeight = buffer.long
            val hash = ByteArray(32).also { buffer.get(it) }
            P2pqkhAddressRow(
                slot = P2pqkhAddressSlot(accountIndex, keyClass, keyType, addressIndex),
                hash = hash,
                used = used,
                hasFunds = hasFunds,
                nonce = nonce,
                balance = balance,
                asOfHeight = asOfHeight,
            )
        }
    }

    /**
     * [rows] packed as Rust reads them back. A row carries a proven state
     * only when its balance, nonce and height are all stored, as Swift's
     * `loadWalletP2pqkhAddresses` reads them.
     */
    fun pack(rows: List<PlatformP2pqkhAddressEntity>): ByteArray {
        val buffer = ByteBuffer.allocate(rows.size * SIZE).order(ByteOrder.LITTLE_ENDIAN)
        for (row in rows) {
            require(row.addressHash.size == 32) { "a stored P2PQKH address hash is not 32 bytes" }
            val balance = row.balance
            val nonce = row.nonce
            val asOfHeight = row.asOfHeight
            val hasFunds = balance != null && nonce != null && asOfHeight != null
            buffer.putInt(row.accountIndex.toInt())
            buffer.putInt(row.keyClass.toInt())
            buffer.putInt(row.addressIndex.toInt())
            buffer.put(row.keyType.toByte())
            buffer.put(if (row.isUsed) 1 else 0)
            buffer.put(if (hasFunds) 1 else 0)
            buffer.putInt(if (hasFunds) nonce!!.toInt() else 0)
            buffer.putLong(if (hasFunds) balance!! else 0L)
            buffer.putLong(if (hasFunds) asOfHeight!! else 0L)
            buffer.put(row.addressHash)
        }
        return buffer.array()
    }

    private fun flag(byte: Byte): Boolean = when (byte.toInt()) {
        0 -> false
        1 -> true
        else -> throw IllegalArgumentException("a P2PQKH address row flag is neither 0 nor 1")
    }
}

/**
 * Apply a round's P2PQKH addresses of [walletId], one stored row per slot:
 * a new row takes the entry's hash, the proven state is replaced only by an
 * entry that carries one, and the used marker is only ever set. Port of
 * Swift's `PlatformWalletPersistenceHandler.persistP2pqkhAddresses`.
 *
 * Throws, failing the round, when an entry names another hash for a stored
 * slot or a stored hash at another slot: the unique index would otherwise
 * replace a row, and the wallet would stop watching an address that may
 * hold credits.
 */
internal suspend fun applyP2pqkhAddresses(
    dao: PlatformP2pqkhAddressDao,
    walletId: ByteArray,
    entries: List<P2pqkhAddressRow>,
    nowMillis: Long,
) {
    val bySlot = HashMap<P2pqkhAddressSlot, PlatformP2pqkhAddressEntity>()
    val slotOfHash = HashMap<List<Byte>, P2pqkhAddressSlot>()
    for (row in dao.byWallet(walletId)) {
        val slot = P2pqkhAddressSlot(row.accountIndex, row.keyClass, row.keyType, row.addressIndex)
        bySlot[slot] = row
        slotOfHash[row.addressHash.toList()] = slot
    }
    for (entry in entries) {
        val hashKey = entry.hash.toList()
        slotOfHash[hashKey]?.let { holder ->
            check(holder == entry.slot) { "a P2PQKH address is stored at another slot" }
        }
        val stored = bySlot[entry.slot]
        if (stored != null) {
            check(stored.addressHash.contentEquals(entry.hash)) {
                "another P2PQKH address is stored at a slot"
            }
        }
        val base = stored ?: PlatformP2pqkhAddressEntity(
            walletId = walletId,
            accountIndex = entry.slot.accountIndex,
            keyClass = entry.slot.keyClass,
            keyType = entry.slot.keyType,
            addressIndex = entry.slot.addressIndex,
            addressHash = entry.hash,
            createdAtMillis = nowMillis,
            lastUpdatedMillis = nowMillis,
        )
        val updated = base.copy(
            balance = if (entry.hasFunds) entry.balance else base.balance,
            nonce = if (entry.hasFunds) entry.nonce else base.nonce,
            asOfHeight = if (entry.hasFunds) entry.asOfHeight else base.asOfHeight,
            isUsed = base.isUsed || entry.used,
            lastUpdatedMillis = nowMillis,
        )
        dao.upsert(updated)
        bySlot[entry.slot] = updated
        slotOfHash[hashKey] = entry.slot
    }
}
