package org.dashfoundation.example.services

import org.dashfoundation.dashsdk.identity.ContractBounds
import org.dashfoundation.dashsdk.identity.IdentityPubkey
import org.dashfoundation.dashsdk.identity.KeyPurpose
import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.identity.SecurityLevel
import org.dashfoundation.dashsdk.security.WalletStorage

/**
 * Shared "add a key to an existing identity" plumbing — port of
 * `IdentityKeyAddition.swift`. Runs the derive → persist →
 * build-[IdentityPubkey] sequence `AddIdentityKeyView.submit()` performs,
 * so both `AddIdentityKeyScreen` and the generic transition builder drive
 * one implementation.
 *
 * The wallet-side derivation is injected as a [SlotKeyDeriver]: the add-key
 * screen passes `PlatformWalletManager.deriveIdentityKeyPair`, which derives
 * the key of the spec's type in Rust and returns the key's data as the
 * identity will hold it, so this flow hashes and decides nothing.
 * [UnbridgedSlotDeriver] is the default for callers that cannot derive.
 */
object IdentityKeyAdditionFlow {

    /**
     * One key the caller wants to add, described by its DPP attributes —
     * port of Swift's `IdentityKeyAddition.KeySpec`. The keypair itself is
     * derived wallet-side; the caller never supplies private material.
     */
    data class KeySpec(
        val keyType: KeyType,
        val purpose: KeyPurpose,
        val securityLevel: SecurityLevel,
        val contractBounds: ContractBounds? = null,
    )

    /** The derived material for one new key slot. */
    data class DerivedKey(
        /**
         * The key's data as the identity holds it, as Rust gives it: the
         * compressed pubkey, its HASH160 for `ECDSA_HASH160`, a post-quantum
         * public key or its hash.
         */
        val publicKeyData: ByteArray,
        /** The private key (length per key type) — persisted then scrubbed by the flow. */
        val privateKey: ByteArray,
    )

    /** Derives the identity key of [keyType] at `(identityIndex, keyId)`. */
    fun interface SlotKeyDeriver {
        suspend fun derive(identityIndex: Int, keyId: Int, keyType: KeyType): DerivedKey
    }

    /** A [KeySpec] the flow cannot fulfil, with user-facing copy. */
    class KeyAdditionException(message: String) : Exception(message)

    /**
     * The scalar-only slot-derive gap, named precisely — the Android
     * analog of a `notBridged` dialog body (grep `notBridged` under `ui/`).
     */
    object UnbridgedSlotDeriver : SlotKeyDeriver {
        const val EXPORT_NOTE: String =
            "This path does not derive the new key: add keys from the " +
                "identity's Add Key screen, which derives them through " +
                "`PlatformWalletManager.deriveIdentityKeyPair`."

        override suspend fun derive(identityIndex: Int, keyId: Int, keyType: KeyType): DerivedKey =
            throw KeyAdditionException(EXPORT_NOTE)
    }

    /**
     * Auto-assign slots as `max(existingKeyIds) + 1, +2, …` (non-recyclable
     * — disabled keys leave a hole; new keys always extend past the highest
     * ever used, mirroring `AddIdentityKeyView.nextKeyId`).
     */
    fun nextKeyId(existingKeyIds: Collection<Int>): Int =
        (existingKeyIds.maxOrNull() ?: 0) + 1

    /**
     * Validate [spec] against the combinations Drive accepts — the same
     * gating `AddIdentityKeyView` / `IdentityKeyAddition.prepareKeys`
     * enforce before deriving. Returns the user-facing refusal, or null
     * when the spec is submittable.
     */
    fun validationError(spec: KeySpec): String? {
        if (spec.keyType == KeyType.BLS12_381) {
            return "BLS derivation is not yet wired through the FFI for this flow. " +
                "Use ECDSA secp256k1 or ECDSA Hash160."
        }
        val boundsRequired =
            spec.purpose == KeyPurpose.ENCRYPTION || spec.purpose == KeyPurpose.DECRYPTION
        if (boundsRequired && spec.contractBounds == null) {
            return "Encryption / decryption keys must be bound to a contract — " +
                "Drive rejects unbounded keys for those purposes."
        }
        if (!boundsRequired && spec.contractBounds != null) {
            return "Contract bounds are only valid on encryption / decryption keys."
        }
        return null
    }

    /**
     * Derive each requested key, pre-persist its private scalar to
     * Keystore-backed [walletStorage], and build the matching
     * [IdentityPubkey] rows — without broadcasting. Port of
     * `IdentityKeyAddition.prepareKeys`; slots are assigned via
     * [nextKeyId] so they never collide.
     *
     * The on-chain `pubkeyBytes` payload and the Keystore key are both the
     * key's data as Rust derives it for the key type (the HASH160 for
     * [KeyType.ECDSA_HASH160], the compressed pubkey for
     * [KeyType.ECDSA_SECP256K1]): that is what Rust hands
     * `KeystoreSigner.signAsync` as the identity key's public bytes at
     * signing time, so the private key is stored under its hex.
     *
     * @throws KeyAdditionException when a spec fails [validationError] or
     *   the deriver cannot produce the keypair (see [UnbridgedSlotDeriver]).
     */
    suspend fun prepareKeys(
        specs: List<KeySpec>,
        existingKeyIds: Collection<Int>,
        identityIndex: Int,
        walletStorage: WalletStorage,
        walletId: ByteArray,
        identityId: ByteArray,
        deriver: SlotKeyDeriver = UnbridgedSlotDeriver,
    ): List<IdentityPubkey> {
        var freeKeyId = nextKeyId(existingKeyIds)
        val rows = ArrayList<IdentityPubkey>(specs.size)
        // Route the one allowed persist step through the shared store-then-scrub
        // primitive (same discipline registration provisioning uses).
        val persister = IdentityKeyPersistence.PrivateKeyPersister { hex, priv, owner ->
            walletStorage.storePrivateKey(hex, priv, ownerWalletId = owner, forIdentityId = identityId)
        }
        for (spec in specs) {
            validationError(spec)?.let { throw KeyAdditionException(it) }
            val keyId = freeKeyId
            freeKeyId += 1

            val derived = deriver.derive(identityIndex, keyId, spec.keyType)
            // Rust's data for the key type is the on-chain payload as is.
            val pubkeyBytesForChain = derived.publicKeyData
            // Key the Keystore entry by the same bytes: at signing time
            // Rust passes the identity key's on-chain public bytes to the
            // signer, and `KeystoreSigner.storageKeyFor` looks the scalar
            // up by exactly that hex (Swift's metadata.publicKey choice).
            val storageKeyHex = pubkeyBytesForChain.joinToString("") { "%02x".format(it) }
            // Persist then scrub via the shared primitive. ownerWalletId: the
            // key predates its public_keys row (the add-key transition hasn't
            // broadcast yet) — the durable owner index is what lets wallet
            // deletion find it, and the record of [identityId] what lets
            // removing the identity find it.
            IdentityKeyPersistence.storeAndScrub(
                publicKeyHex = storageKeyHex,
                privateKey = derived.privateKey,
                walletId = walletId,
                persister = persister,
            )

            rows.add(
                IdentityPubkey(
                    keyId = keyId,
                    keyType = spec.keyType,
                    purpose = spec.purpose,
                    securityLevel = spec.securityLevel,
                    pubkeyBytes = pubkeyBytesForChain,
                    contractBounds = spec.contractBounds,
                ),
            )
        }
        return rows
    }
}
