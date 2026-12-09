package org.dashfoundation.dashsdk.queries

import java.io.ByteArrayOutputStream
import java.io.DataOutputStream
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.BlobReader

/**
 * A public key a Platform address has stored: the number of its key type (Rust's `KeyType`,
 * for example 5 for ML-DSA-65) and the encoded key. Port of Swift's `AddressStoredPublicKey`
 * (`Sources/SwiftDashSDK/Address/AddressPublicKeys.swift`).
 *
 * @param data the encoded public key; copied.
 */
class AddressStoredPublicKey(val keyType: Int, data: ByteArray) {
    private val bytes: ByteArray = data.copyOf()

    /** A copy of the encoded public key. */
    val data: ByteArray get() = bytes.copyOf()

    override fun equals(other: Any?): Boolean =
        other is AddressStoredPublicKey && keyType == other.keyType && bytes.contentEquals(other.bytes)

    override fun hashCode(): Int = 31 * keyType + bytes.contentHashCode()

    override fun toString(): String = "AddressStoredPublicKey(keyType=$keyType, ${bytes.size} bytes)"
}

/**
 * One address of the answer of [Addresses.fetchPublicKeys] and the key it has stored, or
 * `null` when it has stored none (always so for an address of a type that cannot store one).
 * Port of Swift's `AddressPublicKeyEntry` (`Sources/SwiftDashSDK/Address/AddressPublicKeys.swift`).
 *
 * @param addressBytes the address in storage form; copied.
 */
class AddressPublicKeyEntry(addressBytes: ByteArray, val publicKey: AddressStoredPublicKey?) {
    private val bytes: ByteArray = addressBytes.copyOf()

    /** A copy of the address's storage bytes. */
    val addressBytes: ByteArray get() = bytes.copyOf()

    override fun equals(other: Any?): Boolean =
        other is AddressPublicKeyEntry && bytes.contentEquals(other.bytes) && publicKey == other.publicKey

    override fun hashCode(): Int = 31 * bytes.contentHashCode() + (publicKey?.hashCode() ?: 0)

    override fun toString(): String = "AddressPublicKeyEntry(${bytes.size} bytes, publicKey=$publicKey)"
}

/**
 * The address rows `AddressPublicKeysNative.fetchPublicKeys` and
 * `QueriesNative.addressesFetchInfosRows` read: `u32 rowCount` then per row
 * `u8 addressLen, u8[addressLen] address`, in the caller's order. The only check is the
 * wire's: a row carries its length in one byte. Which bytes form an address is Rust's.
 */
internal fun encodeAddressRows(addresses: List<ByteArray>): ByteArray {
    val out = ByteArrayOutputStream()
    val dos = DataOutputStream(out)
    dos.writeInt(addresses.size)
    for (address in addresses) {
        require(address.size <= 255) { "an address must fit a one-byte length, got ${address.size} bytes" }
        dos.writeByte(address.size)
        dos.write(address)
    }
    return out.toByteArray()
}

/** Decode the BLOB `rs-unified-sdk-jni/src/address_public_keys.rs` documents, in its order. */
internal fun decodeAddressPublicKeys(blob: ByteArray): List<AddressPublicKeyEntry> {
    val reader = BlobReader(blob, "address public keys")
    val entries = List(reader.count()) {
        val address = reader.bytes()
        val hasPublicKey = when (val flag = reader.u8()) {
            0 -> false
            1 -> true
            else -> throw DashSdkError.SerializationError("address public keys: hasPublicKey $flag")
        }
        val keyType = reader.u8()
        val publicKey = reader.bytes()
        AddressPublicKeyEntry(address, if (hasPublicKey) AddressStoredPublicKey(keyType, publicKey) else null)
    }
    reader.finish()
    return entries
}
