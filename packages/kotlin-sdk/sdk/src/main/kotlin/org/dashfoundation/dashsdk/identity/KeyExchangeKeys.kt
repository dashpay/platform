package org.dashfoundation.dashsdk.identity

import org.dashfoundation.dashsdk.errors.DashSdkError

/**
 * The keys an existing identity lacks for key exchanges (protocol version
 * 16), with their private keys, as [IdentityRegistration.keyExchangeKeys]
 * returns them: Rust decides whether a key is needed, which (the
 * `ML_KEM_768_ECDH_P384` DECRYPTION MEDIUM key an exchange is written to, the
 * `ML_DSA_65_ECDSA_P384` AUTHENTICATION HIGH key that signs the exchanges the
 * identity writes, whichever it lacks), their key ids (ids the wallet can
 * derive a key at: normally after the identity's highest, otherwise a lower
 * free one) and their bounds (the key exchange contract's `keyExchange`
 * type). The keys come in key id order, so read each key's [NewIdentityKey.keyType]
 * and [NewIdentityKey.purpose] for its role, never its position. Kotlin stores each private key and adds the rows with
 * one identity update; it decides nothing. Empty when the identity needs no
 * key.
 *
 * Owns every key's private key (112 bytes for the ML-KEM hybrid key, 80 for
 * the composite key): [close] zeroes them. Use it in a `use` block and store
 * the private keys inside it, under [NewIdentityKey.publicKeyHex], before the
 * update is signed: the signer makes the signing key's proof of possession
 * from its stored private key.
 *
 * Bridged before either example app calls it, so a host can give identities
 * created before protocol version 16 these keys. For Swift the FFI offers
 * `platform_wallet_key_exchange_keys`, whose persister takes the private
 * keys; Kotlin takes them in the rows instead, as it does for a new identity
 * (`platform_wallet_key_exchange_keys_with_private_keys`). The same Rust
 * helper decides both.
 */
class KeyExchangeKeySet(keys: List<NewIdentityKey>) : AutoCloseable {

    /** The keys in the order Rust returned them, key id order. */
    val keys: List<NewIdentityKey> = keys.toList()

    /** Whether the identity needs no key: Rust returned none. */
    val isEmpty: Boolean get() = keys.isEmpty()

    /** The rows to add with an identity update, Rust's values and bounds unchanged. */
    fun identityUpdateRows(): List<IdentityPubkey> = keys.map { it.toIdentityPubkey() }

    /** Zeroes every key's private key. Closing again does nothing more. */
    override fun close() {
        keys.forEach { it.privateKey.fill(0) }
    }

    /** Names the keys without their private keys. */
    override fun toString(): String = "KeyExchangeKeySet(keys=$keys)"

    companion object {
        private const val WHAT = "key exchange keys"

        /**
         * Decodes the blob `IdentityNative.keyExchangeKeys` returns: the
         * layout of `IdentityNative.newIdentityKeys`
         * ([NewIdentityKeySet.decode]), with a funding minimum of 0 and a
         * classical DashPay pair byte of 0, since the keys go in an identity
         * update paid from the identity's balance. Strict as that decoder is,
         * and either header field other than 0 is a
         * [DashSdkError.SerializationError] too. Wipes [blob] whatever
         * happens, and on a failure every private key already copied out.
         */
        internal fun decode(blob: ByteArray): KeyExchangeKeySet {
            val decoded = NewIdentityKeySet.decodeBlob(blob, WHAT)
            if (decoded.fundingMinimumCredits != 0L || decoded.takesClassicalDashPayKeys) {
                decoded.keys.forEach { it.privateKey.fill(0) }
                throw DashSdkError.SerializationError(
                    "$WHAT: the header is a funding minimum of ${decoded.fundingMinimumCredits} and a " +
                        "classical DashPay pair byte of ${decoded.takesClassicalDashPayKeys}, not 0 and 0",
                )
            }
            return decoded.handOver { KeyExchangeKeySet(decoded.keys) }
        }
    }
}
