package org.dashfoundation.dashsdk.identity

import java.nio.ByteBuffer
import java.nio.charset.CharacterCodingException
import java.nio.charset.CodingErrorAction
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.BlobReader

/**
 * One key a new identity registers, as Rust decided it for the network's
 * protocol version (`platform_wallet_new_identity_keys`): its key id, type,
 * purpose and security level, its public key data, the path the wallet
 * derives it at, its private key and its contract bounds. Kotlin registers
 * it as it comes ([toIdentityPubkey]) and stores its private key; it stamps
 * nothing.
 *
 * Built by [IdentityRegistration.newIdentityKeys], inside the
 * [NewIdentityKeySet] that owns every private key. A host builds one only to
 * hand a set it decoded itself to code that takes one (tests among them).
 *
 * @property keyId the key id, also the key index of [derivationPath].
 * @property derivationPath the path the wallet derives the key at, read
 *   together with [keyType] (the same numbers name other nodes in another key
 *   type's tree).
 * @property contractBounds the contract bounds Rust gave the key, or null for
 *   an unbound key. From protocol version 16 the two keys for key exchanges
 *   (an `ML_KEM_768_ECDH_P384` DECRYPTION key and an `ECDSA_P384`
 *   AUTHENTICATION key) are bound to the key exchange contract's
 *   `keyExchange` document type.
 */
class NewIdentityKey @JvmOverloads constructor(
    val keyId: Int,
    val keyType: KeyType,
    val purpose: KeyPurpose,
    val securityLevel: SecurityLevel,
    publicKey: ByteArray,
    val derivationPath: String,
    privateKey: ByteArray,
    val contractBounds: ContractBounds? = null,
) {
    private val publicKeyBytes: ByteArray = publicKey.copyOf()

    init {
        require(keyId >= 0) { "keyId must be non-negative, got $keyId" }
    }

    /**
     * The private key in the form dpp takes it for [keyType] (a secp256k1
     * scalar, the seed of an ML-DSA key pair, the 48-byte scalar of an
     * `ECDSA_P384` key, or for `ML_DSA_65_ECDSA_P384` 80 bytes: the
     * ML-DSA-65 seed, then the P-384 scalar). Not a copy: the
     * [NewIdentityKeySet] this key belongs to owns it and zeroes it when it
     * closes. Read it to store it and keep no reference to it.
     */
    val privateKey: ByteArray = privateKey

    /** The key's data as the identity registers it; a fresh copy on every read. */
    val publicKey: ByteArray get() = publicKeyBytes.copyOf()

    /**
     * Lower-case hex of [publicKey]: the `WalletStorage` entry name the
     * signer finds the private key by, since Rust hands the signer the key's
     * data as it is registered.
     */
    val publicKeyHex: String get() = publicKeyBytes.joinToString("") { "%02x".format(it) }

    /** The registration row of this key, Rust's values unchanged. */
    fun toIdentityPubkey(): IdentityPubkey = IdentityPubkey(
        keyId = keyId,
        keyType = keyType,
        purpose = purpose,
        securityLevel = securityLevel,
        pubkeyBytes = publicKeyBytes.copyOf(),
        contractBounds = contractBounds,
    )

    /** Names the key without its private key. */
    override fun toString(): String =
        "NewIdentityKey(keyId=$keyId, keyType=$keyType, purpose=$purpose, " +
            "securityLevel=$securityLevel, derivationPath=$derivationPath, " +
            "bound=${contractBounds != null})"
}

/**
 * The keys a new identity at [identityIndex] registers, in key id order, as
 * [IdentityRegistration.provisionNewIdentity] or
 * [IdentityRegistration.newIdentityKeys] returns them: the set Rust decides
 * from the protocol version the network proves (how many keys there are and
 * each key's type, purpose, security level and path).
 *
 * Owns every key's private key: [close] zeroes them. Use it in a `use` block
 * and store the private keys inside it.
 *
 * @property identityIndex the identity index (slot) the keys were derived
 *   at: from [IdentityRegistration.provisionNewIdentity], the slot the wallet
 *   picked and holds for the new identity, which the registration, claim or
 *   creation from the shielded pool registers at.
 * @property fundingMinimumCredits the credits an asset lock funding an
 *   identity create that registers exactly these keys must hold, by Rust's
 *   estimate at the network's protocol version. From
 *   [IdentityRegistration.provisionNewIdentity] it covers every key, the
 *   classical DashPay pair included when [includesClassicalDashPayKeys]. From
 *   [IdentityRegistration.newIdentityKeys] it does not cover keys the host
 *   adds after them (the classical DashPay pair, which a new identity takes
 *   only below protocol version 16):
 *   [IdentityRegistration.newIdentityFundingMinimumCredits] gives the figure
 *   with that pair.
 * @property takesClassicalDashPayKeys Rust's answer, at the protocol version
 *   these keys were derived at, to whether a registration of them may add the
 *   classical DashPay pair (`platform_wallet::new_identity_takes_classical_dashpay_keys`):
 *   true where the network has no key exchange contract, false where it has
 *   (protocol version 16 on), where these keys already include the two keys
 *   for key exchanges and Rust refuses a registration that carries the pair.
 *   Read it; never infer it from the keys.
 * @property includesClassicalDashPayKeys whether the classical DashPay pair
 *   is among [keys] (the last two, an ENCRYPTION and a DECRYPTION secp256k1
 *   key of MEDIUM level bound to DashPay's `contactRequest` documents):
 *   Rust's answer from [IdentityRegistration.provisionNewIdentity], true when
 *   the pair was asked for and the network takes it. Always false from
 *   [IdentityRegistration.newIdentityKeys], which never adds the pair.
 */
class NewIdentityKeySet @JvmOverloads constructor(
    val identityIndex: Int,
    keys: List<NewIdentityKey>,
    val fundingMinimumCredits: Long,
    val takesClassicalDashPayKeys: Boolean,
    val includesClassicalDashPayKeys: Boolean = false,
) : AutoCloseable {

    /** The keys in the order Rust returned them, key id order. */
    val keys: List<NewIdentityKey> = keys.toList()

    init {
        require(identityIndex >= 0) { "identityIndex must be non-negative, got $identityIndex" }
        require(fundingMinimumCredits >= 0) {
            "fundingMinimumCredits must be non-negative, got $fundingMinimumCredits"
        }
    }

    /** The number of keys. */
    val size: Int get() = keys.size

    /** The registration rows of the keys, Rust's values unchanged, in key id order. */
    fun registrationRows(): List<IdentityPubkey> = keys.map { it.toIdentityPubkey() }

    /** Zeroes every key's private key. Closing again does nothing more. */
    override fun close() {
        keys.forEach { it.privateKey.fill(0) }
    }

    /** Names the keys without their private keys. */
    override fun toString(): String =
        "NewIdentityKeySet(identityIndex=$identityIndex, keys=$keys, " +
            "fundingMinimumCredits=$fundingMinimumCredits, " +
            "takesClassicalDashPayKeys=$takesClassicalDashPayKeys, " +
            "includesClassicalDashPayKeys=$includesClassicalDashPayKeys)"

    companion object {
        private const val WHAT = "new identity keys"
        private const val PROVISIONED = "provisioned identity"

        /**
         * Decodes the blob `IdentityNative.provisionNewIdentity` returns (all
         * integers big-endian): `u32 identityIndex`, the slot Rust picked,
         * `u8 includesClassicalDashPayKeys` (0 or 1), then the layout [decode]
         * reads, for all the rows.
         *
         * Strict as [decode] is, and a slot past [Int.MAX_VALUE] or a pair
         * byte other than 0 or 1 throw [DashSdkError.SerializationError] too.
         * Wipes [blob] whatever happens, and on a failure every private key
         * already copied out.
         */
        internal fun decodeProvisioned(blob: ByteArray): NewIdentityKeySet {
            var identityIndex = 0
            var includesClassicalDashPayKeys = false
            val decoded = decodeBlob(blob, PROVISIONED) { reader ->
                val slot = reader.u32()
                if (slot > Int.MAX_VALUE) {
                    throw DashSdkError.SerializationError("$PROVISIONED: identity index $slot does not fit an Int")
                }
                identityIndex = slot.toInt()
                includesClassicalDashPayKeys = flag(reader.u8(), "the classical DashPay pair included byte", PROVISIONED)
            }
            return decoded.handOver {
                NewIdentityKeySet(
                    identityIndex = identityIndex,
                    keys = decoded.keys,
                    fundingMinimumCredits = decoded.fundingMinimumCredits,
                    takesClassicalDashPayKeys = decoded.takesClassicalDashPayKeys,
                    includesClassicalDashPayKeys = includesClassicalDashPayKeys,
                )
            }
        }

        /** [value] as a flag, refusing anything but 0 and 1, naming it [field] in [what]'s error. */
        private fun flag(value: Int, field: String, what: String): Boolean = when (value) {
            0 -> false
            1 -> true
            else -> throw DashSdkError.SerializationError("$what: $field is $value, not 0 or 1")
        }

        /**
         * Decodes the blob `IdentityNative.newIdentityKeys` returns for the
         * identity at [identityIndex] (all integers big-endian):
         * `u64 fundingMinimumCredits`, `u8 takesClassicalDashPayKeys` (0 or
         * 1), `u32 count`, then per key
         * `u32 keyId, u8 keyType, u8 purpose, u8 securityLevel`, a `u16`
         * length and the public key, a `u16` length and the UTF-8 derivation
         * path, a `u16` length and the private key, then the contract bounds:
         * `u8 kind` (0 none, 1 a contract, 2 a contract's document type, 3 a
         * contract group), the 32-byte contract or group id unless the kind
         * is 0, and for kind 2 a `u16` length and the UTF-8 document type.
         *
         * Strict: a truncated blob, a funding minimum past [Long.MAX_VALUE], a
         * pair byte other than 0 or 1, a length past what is left, bytes left over, a key id past
         * [Int.MAX_VALUE], a key type, purpose or security level byte that
         * names no value of [KeyType], [KeyPurpose] or [SecurityLevel], an
         * unknown bounds kind, and a path or document type that is not UTF-8
         * throw [DashSdkError.SerializationError].
         *
         * Wipes [blob] whatever happens, since it carries the private keys,
         * and on a failure zeroes every private key already copied out.
         */
        internal fun decode(identityIndex: Int, blob: ByteArray): NewIdentityKeySet {
            val decoded = decodeBlob(blob, WHAT)
            return decoded.handOver {
                NewIdentityKeySet(
                    identityIndex = identityIndex,
                    keys = decoded.keys,
                    fundingMinimumCredits = decoded.fundingMinimumCredits,
                    takesClassicalDashPayKeys = decoded.takesClassicalDashPayKeys,
                )
            }
        }

        /** The fields of a key blob, its keys owning their private keys. */
        internal class DecodedKeys(
            val fundingMinimumCredits: Long,
            val takesClassicalDashPayKeys: Boolean,
            val keys: List<NewIdentityKey>,
        ) {
            /**
             * Builds the owner of [keys] with [build], or zeroes every private
             * key if that fails (an allocation failure included), so the keys
             * are never left with no owner to close them.
             */
            inline fun <T> handOver(build: () -> T): T = try {
                build()
            } catch (failure: Throwable) {
                keys.forEach { it.privateKey.fill(0) }
                throw failure
            }
        }

        /**
         * Decodes a blob in the layout [decode] documents, the one
         * `IdentityNative.newIdentityKeys`, `IdentityNative.keyExchangeKeys`,
         * `IdentityNative.classicalDashPayKeys` and, after its own [header],
         * `IdentityNative.provisionNewIdentity` share, naming it [what] in its errors. [header] reads the fields
         * before that layout, none by default. Strict, and wipes [blob] and
         * the private keys already copied out, as [decode] says.
         */
        internal fun decodeBlob(
            blob: ByteArray,
            what: String,
            header: (BlobReader) -> Unit = {},
        ): DecodedKeys {
            val decoded = ArrayList<NewIdentityKey>()
            try {
                val reader = BlobReader(blob, what)
                header(reader)
                val fundingMinimumCredits = reader.u64()
                val takesClassicalDashPayKeys = flag(reader.u8(), "the classical DashPay pair byte", what)
                repeat(reader.count()) {
                    val keyId = reader.u32()
                    if (keyId > Int.MAX_VALUE) {
                        throw DashSdkError.SerializationError("$what: key id $keyId does not fit an Int")
                    }
                    val keyType = reader.u8().let { value ->
                        KeyType.entries.firstOrNull { it.ffiValue == value }
                            ?: throw DashSdkError.SerializationError("$what: unknown key type $value")
                    }
                    val purpose = reader.u8().let { value ->
                        KeyPurpose.entries.firstOrNull { it.ffiValue == value }
                            ?: throw DashSdkError.SerializationError("$what: unknown purpose $value")
                    }
                    val securityLevel = reader.u8().let { value ->
                        SecurityLevel.entries.firstOrNull { it.ffiValue == value }
                            ?: throw DashSdkError.SerializationError("$what: unknown security level $value")
                    }
                    val publicKey = reader.shortBytes()
                    val derivationPath = strictUtf8(reader.shortBytes(), "a derivation path", what)
                    val privateKey = reader.shortBytes()
                    var owned = false
                    try {
                        val contractBounds = contractBounds(reader, what)
                        decoded += NewIdentityKey(
                            keyId = keyId.toInt(),
                            keyType = keyType,
                            purpose = purpose,
                            securityLevel = securityLevel,
                            publicKey = publicKey,
                            derivationPath = derivationPath,
                            privateKey = privateKey,
                            contractBounds = contractBounds,
                        )
                        owned = true
                    } finally {
                        if (!owned) privateKey.fill(0)
                    }
                }
                reader.finish()
                return DecodedKeys(fundingMinimumCredits, takesClassicalDashPayKeys, decoded)
            } catch (failure: Throwable) {
                decoded.forEach { it.privateKey.fill(0) }
                throw failure
            } finally {
                blob.fill(0)
            }
        }

        /** A row's contract bounds, as the JNI export writes them after the private key. */
        private fun contractBounds(reader: BlobReader, what: String): ContractBounds? =
            when (val kind = reader.u8()) {
                0 -> null
                1 -> ContractBounds.SingleContract(reader.fixed(32))
                2 -> ContractBounds.SingleContractDocumentType(
                    contractId = reader.fixed(32),
                    documentTypeName = strictUtf8(reader.shortBytes(), "a contract bounds document type", what),
                )
                3 -> ContractBounds.ContractGroup(reader.fixed(32))
                else -> throw DashSdkError.SerializationError("$what: unknown contract bounds kind $kind")
            }

        /** [bytes] as UTF-8, refusing malformed input instead of replacing it. */
        private fun strictUtf8(bytes: ByteArray, field: String, what: String): String = try {
            Charsets.UTF_8.newDecoder()
                .onMalformedInput(CodingErrorAction.REPORT)
                .onUnmappableCharacter(CodingErrorAction.REPORT)
                .decode(ByteBuffer.wrap(bytes))
                .toString()
        } catch (e: CharacterCodingException) {
            throw DashSdkError.SerializationError("$what: $field is not UTF-8", e)
        }
    }
}
