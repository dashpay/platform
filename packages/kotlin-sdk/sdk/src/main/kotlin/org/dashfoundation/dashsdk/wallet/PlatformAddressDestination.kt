package org.dashfoundation.dashsdk.wallet

import java.io.ByteArrayOutputStream
import java.io.DataOutputStream
import java.nio.ByteBuffer

/**
 * A Platform address to pay, carried whole: its storage bytes, the type byte
 * followed by the hash, as Rust's `PlatformAddress::to_bytes` writes them.
 * That is 21 bytes for a P2PKH (`0x00`) or P2SH (`0x01`) address and 33 for a
 * P2PQKH (`0x02`) or P2PQSH (`0x03`) one. It is not the bech32m payload, whose
 * type bytes differ. Port of Swift's `PlatformAddressDestination`.
 *
 * This is a plain carrier: Kotlin never reads the type byte or checks a
 * length against it. Rust decodes the bytes (`PlatformAddress::from_bytes_exact`)
 * and refuses a malformed address, and the wallet and the protocol decide
 * which address types may be credited (from protocol version 16 not a P2PKH
 * or P2SH one). The only check here is the wire's: the rows carry the length
 * in one byte.
 *
 * @param storageBytes the address's storage bytes; copied.
 */
class PlatformAddressDestination(storageBytes: ByteArray) {
    private val bytes: ByteArray = storageBytes.copyOf()

    init {
        // The rows carry the length as one byte; a longer value would be cut
        // and the remainder read as the next field.
        require(bytes.size <= MAX_WIRE_LENGTH) {
            "PlatformAddressDestination must fit a one-byte length, got ${bytes.size} bytes"
        }
    }

    /** A copy of the storage bytes. */
    val storageBytes: ByteArray get() = bytes.copyOf()

    internal fun writeTo(out: DataOutputStream) {
        out.writeByte(bytes.size)
        out.write(bytes)
    }

    override fun equals(other: Any?): Boolean =
        other is PlatformAddressDestination && bytes.contentEquals(other.bytes)

    override fun hashCode(): Int = bytes.contentHashCode()

    // Never print the address.
    override fun toString(): String = "PlatformAddressDestination(${bytes.size} bytes)"

    private companion object {
        const val MAX_WIRE_LENGTH = 255
    }
}

/**
 * A [PlatformAddressDestination] and the credits paid to it: an output of a
 * Platform-address transfer, or a recipient of an identity's transfer to
 * addresses. Port of Swift's `PlatformAddressDestinationCredit`. Amounts are
 * Rust's to validate.
 */
data class PlatformAddressDestinationCredit(
    val destination: PlatformAddressDestination,
    val credits: Long,
) {
    // Never print the address or the amount.
    override fun toString(): String = "PlatformAddressDestinationCredit"
}

/**
 * A recipient of an asset-lock funding: a [PlatformAddressDestination] and
 * its explicit credits, or `null` for the remainder recipient, which receives
 * what is left after the explicit amounts and the fee. Port of Swift's
 * `PlatformAddressDestinationFunding`. The recipient rules (exactly one
 * remainder, ownership, the address types accepted) are `platform-wallet`'s.
 */
data class PlatformAddressDestinationFunding(
    val destination: PlatformAddressDestination,
    val credits: Long?,
) {
    // Never print the address or the amount.
    override fun toString(): String = "PlatformAddressDestinationFunding"
}

/**
 * Serialize [credits] to the big-endian destination-credit rows the
 * `*Typed` JNI exports read: `u32 rowCount` then per row
 * `u8 addressLen, u8[addressLen] address, u64 credits`, in the caller's order.
 */
internal fun encodeDestinationCredits(credits: List<PlatformAddressDestinationCredit>): ByteArray {
    val out = ByteArrayOutputStream()
    val dos = DataOutputStream(out)
    dos.writeInt(credits.size)
    for (credit in credits) {
        credit.destination.writeTo(dos)
        dos.writeLong(credit.credits)
    }
    return out.toByteArray()
}

/**
 * Serialize [fundings] to the big-endian destination-funding rows the
 * `*Typed` funding JNI exports read: `u32 rowCount` then per row
 * `u8 addressLen, u8[addressLen] address, u8 hasCredits (0/1), u64 credits`,
 * in the caller's order; the remainder is written with `hasCredits = 0`.
 */
internal fun encodeDestinationFundings(fundings: List<PlatformAddressDestinationFunding>): ByteArray {
    val out = ByteArrayOutputStream()
    val dos = DataOutputStream(out)
    dos.writeInt(fundings.size)
    for (funding in fundings) {
        funding.destination.writeTo(dos)
        dos.writeByte(if (funding.credits != null) 1 else 0)
        dos.writeLong(funding.credits ?: 0L)
    }
    return out.toByteArray()
}

/**
 * The fundings [encodeDestinationFundings] writes, read back in their order:
 * how Rust hands over the recipients a tracked lock recorded. Throws unless
 * [blob] holds exactly its declared rows, so a cut one never shows fewer
 * recipients than the lock pays.
 */
internal fun decodeDestinationFundings(blob: ByteArray): List<PlatformAddressDestinationFunding> {
    val buffer = ByteBuffer.wrap(blob)
    fun need(bytes: Int) = require(buffer.remaining() >= bytes) {
        "recipient rows end early in ${blob.size} bytes"
    }
    need(Int.SIZE_BYTES)
    val count = buffer.int.toUInt().toLong()
    val rows = ArrayList<PlatformAddressDestinationFunding>()
    for (row in 0 until count) {
        need(1)
        val address = ByteArray(buffer.get().toInt() and 0xFF)
        need(address.size + 1 + Long.SIZE_BYTES)
        buffer.get(address)
        val hasCredits = buffer.get().toInt() != 0
        val credits = buffer.long
        rows += PlatformAddressDestinationFunding(
            PlatformAddressDestination(address),
            credits.takeIf { hasCredits },
        )
    }
    require(!buffer.hasRemaining()) { "recipient rows leave ${buffer.remaining()} bytes unread" }
    return rows
}
