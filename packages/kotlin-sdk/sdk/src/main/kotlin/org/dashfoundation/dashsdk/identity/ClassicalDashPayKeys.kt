package org.dashfoundation.dashsdk.identity

/**
 * The classical DashPay keys an existing identity lacks, with their private
 * keys (32 bytes each), as [IdentityRegistration.classicalDashPayKeys] returns
 * them: the `ECDSA_SECP256K1` ENCRYPTION and DECRYPTION keys of MEDIUM level,
 * bound to DashPay's `contactRequest` type, that a `contactRequest` and a
 * `privateContactRequest` are encrypted with and to, whichever the identity
 * lacks. An identity created at protocol version 16 registers neither.
 *
 * Read a key's [NewIdentityKey.purpose] for its role, never its position.
 */
class ClassicalDashPayKeySet(keys: List<NewIdentityKey>) : AddedIdentityKeySet(keys) {

    /** Names the keys without their private keys. */
    override fun toString(): String = "ClassicalDashPayKeySet(keys=$keys)"

    companion object {
        /** Decodes the blob `IdentityNative.classicalDashPayKeys` returns ([decodeAddedIdentityKeys]). */
        internal fun decode(blob: ByteArray): ClassicalDashPayKeySet =
            decodeAddedIdentityKeys(blob, "classical DashPay keys", ::ClassicalDashPayKeySet)
    }
}
