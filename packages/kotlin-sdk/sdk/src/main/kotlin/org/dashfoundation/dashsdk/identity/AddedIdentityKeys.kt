package org.dashfoundation.dashsdk.identity

import org.dashfoundation.dashsdk.errors.DashSdkError

/**
 * Keys an existing identity lacks, with their private keys, for one identity
 * update to add: the keys for key exchanges ([KeyExchangeKeySet]) or the
 * classical DashPay keys ([ClassicalDashPayKeySet]). Rust decides whether a
 * key is needed, which, its key id and its bounds; Kotlin stores each private
 * key and adds the rows. Empty when the identity needs no key.
 *
 * Owns every key's private key: [close] zeroes them. Use it in a `use` block
 * and store the private keys inside it, under [NewIdentityKey.publicKeyHex],
 * before the update is signed: the signer makes each added key's proof of
 * possession from its stored private key.
 */
sealed class AddedIdentityKeySet(keys: List<NewIdentityKey>) : AutoCloseable {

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
}

/**
 * Decodes the blob `IdentityNative.keyExchangeKeys` and
 * `IdentityNative.classicalDashPayKeys` return, named [what] in the errors:
 * the layout of `IdentityNative.newIdentityKeys` ([NewIdentityKeySet.decode]),
 * with a funding minimum of 0 and a classical DashPay pair byte of 0, since
 * the keys go in an identity update paid from the identity's balance. Strict
 * as that decoder is, and either header field other than 0 is a
 * [DashSdkError.SerializationError] too. Wipes [blob] whatever happens, and on
 * a failure every private key already copied out.
 */
internal fun <T : AddedIdentityKeySet> decodeAddedIdentityKeys(
    blob: ByteArray,
    what: String,
    build: (List<NewIdentityKey>) -> T,
): T {
    val decoded = NewIdentityKeySet.decodeBlob(blob, what)
    if (decoded.fundingMinimumCredits != 0L || decoded.takesClassicalDashPayKeys) {
        decoded.keys.forEach { it.privateKey.fill(0) }
        throw DashSdkError.SerializationError(
            "$what: the header is a funding minimum of ${decoded.fundingMinimumCredits} and a " +
                "classical DashPay pair byte of ${decoded.takesClassicalDashPayKeys}, not 0 and 0",
        )
    }
    return decoded.handOver { build(decoded.keys) }
}
