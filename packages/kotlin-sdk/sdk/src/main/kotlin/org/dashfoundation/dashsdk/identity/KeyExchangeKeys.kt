package org.dashfoundation.dashsdk.identity

/**
 * The keys an existing identity lacks for key exchanges (protocol version
 * 16), with their private keys, as [IdentityRegistration.keyExchangeKeys]
 * returns them: Rust decides whether a key is needed, which (the
 * `ML_KEM_768_ECDH_P384` DECRYPTION MEDIUM key an exchange is written to, the
 * `ECDSA_P384` AUTHENTICATION MEDIUM key that signs the exchanges the
 * identity writes, whichever it lacks), their key ids (ids the wallet can
 * derive a key at: normally after the identity's highest, otherwise a lower
 * free one) and their bounds (the key exchange contract's `keyExchange`
 * type). The keys come in key id order, so read each key's [NewIdentityKey.keyType]
 * and [NewIdentityKey.purpose] for its role, never its position. Kotlin stores each private key and adds the rows with
 * one identity update; it decides nothing. Empty when the identity needs no
 * key.
 *
 * Owns every key's private key (112 bytes for the ML-KEM hybrid key, 48 for
 * the ECDSA P-384 key): [close] zeroes them. Use it in a `use` block and store
 * the private keys inside it, under [NewIdentityKey.publicKeyHex], before the
 * update is signed: the signer makes the signing key's proof of possession
 * from its stored private key.
 *
 * A host gives these keys to an identity created before protocol version 16,
 * which takes part in no key exchange without them. For Swift the FFI offers
 * `platform_wallet_key_exchange_keys`, whose persister takes the private
 * keys; Kotlin takes them in the rows instead, as it does for a new identity
 * (`platform_wallet_key_exchange_keys_with_private_keys`). The same Rust
 * helper decides both.
 */
class KeyExchangeKeySet(keys: List<NewIdentityKey>) : AddedIdentityKeySet(keys) {

    /** Names the keys without their private keys. */
    override fun toString(): String = "KeyExchangeKeySet(keys=$keys)"

    companion object {
        /** Decodes the blob `IdentityNative.keyExchangeKeys` returns ([decodeAddedIdentityKeys]). */
        internal fun decode(blob: ByteArray): KeyExchangeKeySet =
            decodeAddedIdentityKeys(blob, "key exchange keys", ::KeyExchangeKeySet)
    }
}
