package org.dashfoundation.dashsdk.ffi

/**
 * Whether a private key is the private key of an identity key, as Rust
 * decides it without signing ([SignerNative.identityPrivateKeyMatch],
 * `dash_sdk_identity_private_key_match`). Mirrors the Rust
 * `IdentityPrivateKeyMatchFFI` discriminants and the iOS
 * `KeychainSigner.StoredPrivateKeyMatch` verdicts.
 */
enum class IdentityPrivateKeyMatch(val code: Int) {
    /** The private key is the key's. */
    MATCHES(0),

    /**
     * The private key is not the key's: another key's, or not of the size
     * the key type takes.
     */
    DOES_NOT_MATCH(1),

    /**
     * Whether it is the key's could not be decided (a script hash key, a byte
     * that is no key type, an argument the bridge could not read). Never a
     * mismatch: nothing is flagged or dropped on it.
     */
    CANNOT_CHECK(2),
    ;

    companion object {
        /**
         * The verdict for Rust's [code]. A code Rust never gives is
         * [CANNOT_CHECK], so it is never read as a mismatch.
         */
        fun fromCode(code: Int): IdentityPrivateKeyMatch =
            entries.firstOrNull { it.code == code } ?: CANNOT_CHECK
    }
}
