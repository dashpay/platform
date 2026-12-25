package org.dashfoundation.dashsdk.queries

import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.BlobReader
import org.dashfoundation.dashsdk.identity.KeyPurpose
import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.identity.SecurityLevel

/**
 * One public key of an identity as Platform holds it — port of Swift's
 * `ManagedIdentity.IdentityPublicKeyInfo` (`PlatformWallet/ManagedIdentity.swift`). Contract
 * bounds are not part of it.
 *
 * @param data the public-key payload (a compressed secp256k1 key for ECDSA, a HASH160 for the
 *   HASH160 types, ...); copied.
 */
class IdentityPublicKeyInfo(
    /**
     * The key's `u32` id as its bit pattern, as Room stores it (Swift `Int32(bitPattern:)`):
     * an id past [Int.MAX_VALUE] reads negative and round-trips unchanged.
     */
    val keyId: Int,
    val purpose: KeyPurpose,
    val securityLevel: SecurityLevel,
    val keyType: KeyType,
    val readOnly: Boolean,
    /**
     * Milliseconds since the epoch when the key was disabled, or null while it is enabled. Rust's
     * `u64` as its bit pattern, as Swift's `Int64(bitPattern:)` (see [totalBudget]).
     */
    val disabledAt: Long?,
    data: ByteArray,
    /**
     * Usage limit (protocol version 14): the credits the key may take from the identity over
     * its lifetime, or null for a key registered without a budget. Rust's `u64` as its bit
     * pattern, as `PublicKeyEntity` stores it: a value past [Long.MAX_VALUE] reads negative and
     * is not refused; [Long.toULong] recovers it.
     */
    val totalBudget: Long?,
    /**
     * Usage limit (protocol version 14): the block time in milliseconds from which the key can
     * no longer sign, or null for a key registered without an expiry. Rust's `u64` as its bit
     * pattern, as Swift's `Int64(bitPattern:)` (see [totalBudget]).
     */
    val expiresAt: Long?,
) {
    private val bytes: ByteArray = data.copyOf()

    /** A copy of the public-key payload. */
    val data: ByteArray get() = bytes.copyOf()

    override fun equals(other: Any?): Boolean =
        other is IdentityPublicKeyInfo &&
            keyId == other.keyId &&
            purpose == other.purpose &&
            securityLevel == other.securityLevel &&
            keyType == other.keyType &&
            readOnly == other.readOnly &&
            disabledAt == other.disabledAt &&
            bytes.contentEquals(other.bytes) &&
            totalBudget == other.totalBudget &&
            expiresAt == other.expiresAt

    override fun hashCode(): Int {
        var result = keyId
        result = 31 * result + purpose.hashCode()
        result = 31 * result + securityLevel.hashCode()
        result = 31 * result + keyType.hashCode()
        result = 31 * result + readOnly.hashCode()
        result = 31 * result + (disabledAt?.hashCode() ?: 0)
        result = 31 * result + bytes.contentHashCode()
        result = 31 * result + (totalBudget?.hashCode() ?: 0)
        result = 31 * result + (expiresAt?.hashCode() ?: 0)
        return result
    }

    override fun toString(): String =
        "IdentityPublicKeyInfo(keyId=$keyId, purpose=$purpose, securityLevel=$securityLevel, " +
            "keyType=$keyType, readOnly=$readOnly, disabledAt=$disabledAt, ${bytes.size} bytes, " +
            "totalBudget=$totalBudget, expiresAt=$expiresAt)"
}

/**
 * One key of [FetchedIdentityPublicKeys]: the key, and whether it had expired at the proof's
 * block time. Port of Swift's `FetchedIdentityPublicKey` (`SDK+IdentityPublicKeys.swift`).
 */
data class FetchedIdentityPublicKey(
    val key: IdentityPublicKeyInfo,
    /**
     * Whether the key had expired at [FetchedIdentityPublicKeys.blockTimeMs], decided in Rust by
     * dpp's rule on the unsigned values (the expiry instant included). Use this rather than
     * comparing [IdentityPublicKeyInfo.expiresAt] with the block time yourself: both are `u64`
     * bit patterns, and a far-future expiry reads negative. Both values describe the proved
     * state, not the key's validity now: a key that had not expired may have since, because
     * Platform's time is at least the proof's, and the owner may since have extended the
     * expiry of a key that had.
     */
    val expiredAtProofTime: Boolean,
)

/**
 * An identity's public keys as Platform proved them, with the Platform block time of the proof.
 * Returned by [Identities.fetchPublicKeysWithBlockTime]; port of Swift's
 * `FetchedIdentityPublicKeys` (`SDK+IdentityPublicKeys.swift`).
 */
data class FetchedIdentityPublicKeys(
    /**
     * Every key of the identity, disabled ones included, or null when Platform has no such
     * identity.
     */
    val keys: List<FetchedIdentityPublicKey>?,
    /**
     * The Platform block time, in milliseconds since the epoch, of the state the answer was
     * proved against, also when the identity was not found. The proof covers it: the quorum
     * signature is over a state that includes this time, so a node cannot report another one.
     *
     * It is a lower bound on Platform's current time, not the current time: the SDK accepts a
     * proof up to its time tolerance old (31 minutes for an SDK built through `SdkBuilder::new`,
     * as this one is), and any proof when it has none. Use
     * [FetchedIdentityPublicKey.expiredAtProofTime] for Rust's unsigned expiry decision at the
     * proved block time. A key may since have expired or had its expiry extended.
     */
    val blockTimeMs: Long,
)

/**
 * Decode the BLOB `rs-unified-sdk-jni/src/identity_public_keys.rs` documents. A key whose
 * purpose, security level or type this SDK does not know fails the whole answer, naming the
 * key's index, rather than returning the other keys without it (as Swift does). A found
 * identity always holds a key, so a found identity without keys, or keys for an identity that
 * was not found, breaks Rust's contract and is refused instead of read as either.
 */
internal fun decodeFetchedIdentityPublicKeys(blob: ByteArray): FetchedIdentityPublicKeys {
    val what = "identity public keys"
    val reader = BlobReader(blob, what)
    val found = flag(reader.u8(), what, "found")
    val blockTimeMs = reader.u64()
    val keys = List(reader.count()) { index ->
        // Every u32 is a valid key id; keep its bit pattern rather than refuse one past Int.
        val keyId = reader.u32().toInt()
        val purpose = reader.u8().let { value ->
            KeyPurpose.entries.firstOrNull { it.ffiValue == value }
                ?: throw DashSdkError.SerializationError("$what: key $index: unknown purpose $value")
        }
        val securityLevel = reader.u8().let { value ->
            SecurityLevel.entries.firstOrNull { it.ffiValue == value }
                ?: throw DashSdkError.SerializationError("$what: key $index: unknown security level $value")
        }
        val keyType = reader.u8().let { value ->
            KeyType.entries.firstOrNull { it.ffiValue == value }
                ?: throw DashSdkError.SerializationError("$what: key $index: unknown key type $value")
        }
        val readOnly = flag(reader.u8(), what, "key $index readOnly")
        val disabledAt = optionalU64(reader, what, "key $index disabledAt")
        val totalBudget = optionalU64(reader, what, "key $index totalBudget")
        val expiresAt = optionalU64(reader, what, "key $index expiresAt")
        val expiredAtProofTime = flag(reader.u8(), what, "key $index expiredAtProofTime")
        val data = reader.bytes()
        FetchedIdentityPublicKey(
            IdentityPublicKeyInfo(
                keyId = keyId,
                purpose = purpose,
                securityLevel = securityLevel,
                keyType = keyType,
                readOnly = readOnly,
                disabledAt = disabledAt,
                data = data,
                totalBudget = totalBudget,
                expiresAt = expiresAt,
            ),
            expiredAtProofTime,
        )
    }
    reader.finish()
    if (found && keys.isEmpty()) {
        throw DashSdkError.SerializationError("$what: a found identity came back with no public keys")
    }
    if (!found && keys.isNotEmpty()) {
        throw DashSdkError.SerializationError("$what: an identity that was not found came back with keys")
    }
    return FetchedIdentityPublicKeys(if (found) keys else null, blockTimeMs)
}

private fun flag(value: Int, what: String, field: String): Boolean = when (value) {
    0 -> false
    1 -> true
    else -> throw DashSdkError.SerializationError("$what: $field flag $value")
}

/** An optional `u64` limit as its bit pattern: every value Rust writes is read, none refused. */
private fun optionalU64(reader: BlobReader, what: String, field: String): Long? {
    val isSome = flag(reader.u8(), what, field)
    val value = reader.u64Bits()
    return if (isSome) value else null
}
