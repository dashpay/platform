package org.dashfoundation.example.services

import org.dashfoundation.dashsdk.identity.NewIdentityKeySet
import org.dashfoundation.dashsdk.identity.RegistrationKeySet
import org.dashfoundation.dashsdk.identity.RegistrationKeys
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.example.util.toHex

/**
 * Registration key provisioning: the store → zero → build-rows sequence the
 * create-identity, claim and reclaim flows run before they broadcast.
 * App-level analog of Swift's create path
 * (`ManagedPlatformWallet.prePersistIdentityKeysForRegistration(identityIndex:)`
 * + `IdentityRegistrationKeys.makeDashpayKeyPair` in SwiftExampleApp).
 *
 * The new identity's own keys are Rust's
 * ([org.dashfoundation.dashsdk.identity.IdentityRegistration.newIdentityKeys]):
 * how many, and each key's type, purpose and security level, from the
 * network's protocol version. This helper stores each one's private key and
 * registers its row unchanged, contract bounds included; it adds only the
 * optional classical DashPay pair after them ([RegistrationKeys]), and only
 * where Rust says the network takes it
 * ([NewIdentityKeySet.takesClassicalDashPayKeys]). Where the network has the
 * key exchange contract (protocol version 16 on), Rust's keys already include
 * the two keys for key exchanges and no pair is added.
 *
 * ## Why a dedicated helper rather than reusing `IdentityKeyAdditionFlow`
 *
 * `IdentityKeyAdditionFlow.prepareKeys` adds keys to an *existing* identity:
 * it assigns key IDs as `max(existing) + 1` and builds an update batch from
 * the caller's key specs. Registration takes Rust's rows for the identity's
 * own keys as they come and places the DashPay pair after them. The two share
 * the [IdentityKeyPersistence] store-then-zero step and the
 * [IdentityKeyAdditionFlow.SlotKeyDeriver] that derives a key at a slot.
 */
object DashpayKeyProvisioning {

    /**
     * The [IdentityKeyAdditionFlow.SlotKeyDeriver] of the wallet [walletId]
     * of [manager]: Rust derives the identity key of the asked type at the
     * slot (`PlatformWalletManager.deriveIdentityKeyPair`, resolver-keyed),
     * and the caller zeroes its private key.
     */
    fun slotKeyDeriver(
        manager: PlatformWalletManager,
        walletId: ByteArray,
    ): IdentityKeyAdditionFlow.SlotKeyDeriver =
        IdentityKeyAdditionFlow.SlotKeyDeriver { identityIndex, keyId, keyType ->
            val (privateKey, publicKeyData) = manager.deriveIdentityKeyPair(
                walletId = walletId,
                keyType = keyType,
                identityIndex = identityIndex,
                keyIndex = keyId,
            )
            IdentityKeyAdditionFlow.DerivedKey(publicKeyData = publicKeyData, privateKey = privateKey)
        }

    /**
     * Store each private key of [keys] and, with [includeDashPayKeys] where
     * Rust says the network takes it, of the classical DashPay pair, and
     * return the registration rows tied to the identity HD slot of [keys].
     *
     * Each own key's private key is stored under its public key's hex
     * ([org.dashfoundation.dashsdk.identity.NewIdentityKey.publicKeyHex]), the
     * entry the signer reads when Rust asks it to sign as that key, whatever
     * the key's type (an 80-byte `ML_DSA_65_ECDSA_P384` key, a 112-byte
     * `ML_KEM_768_ECDH_P384` key and a 48-byte `ECDSA_P384` key included).
     * The rows of [keys] are registered
     * unchanged, in key id order, with their contract bounds.
     *
     * [includeDashPayKeys] says whether the calling flow wants the pair (every
     * fresh-funding create and an invitation claim; not an asset-lock
     * resume). The pair is added only when it is set AND
     * [NewIdentityKeySet.takesClassicalDashPayKeys] is true, Rust's answer for
     * the protocol version [keys] were derived at; this decides nothing
     * itself. When both hold, the DashPay ENCRYPTION and DECRYPTION
     * keys are derived by [dashPayKeyDeriver] as
     * [RegistrationKeys.DASHPAY_KEY_TYPE] at `(keys.identityIndex, keyId)` for
     * the two key ids after the own keys ([RegistrationKeys.dashPayFirstKeyId]),
     * stored the same way, and their rows appended.
     *
     * Every private key of [keys] is zeroed before this returns, on success
     * and on every failure ([NewIdentityKeySet.close]); each DashPay private
     * key is zeroed once stored or once its store failed. Only public keys
     * reach the returned rows.
     *
     * @throws IllegalArgumentException when [keys] holds no key.
     */
    suspend fun provision(
        keys: NewIdentityKeySet,
        includeDashPayKeys: Boolean,
        walletId: ByteArray,
        persister: IdentityKeyPersistence.PrivateKeyPersister,
        dashPayKeyDeriver: IdentityKeyAdditionFlow.SlotKeyDeriver,
    ): RegistrationKeySet {
        try {
            require(keys.size > 0) { "Rust returned no keys for the new identity" }
            for (key in keys.keys) {
                IdentityKeyPersistence.storeAndScrub(
                    publicKeyHex = key.publicKeyHex,
                    privateKey = key.privateKey,
                    walletId = walletId,
                    persister = persister,
                )
            }
        } finally {
            // Keys the loop never reached, after a failed store, are zeroed too.
            keys.close()
        }
        val ownRows = keys.registrationRows()
        val dashPayPublicKeys = if (includeDashPayKeys && keys.takesClassicalDashPayKeys) {
            val firstKeyId = RegistrationKeys.dashPayFirstKeyId(ownRows)
            (0 until RegistrationKeys.DASHPAY_KEY_COUNT).map { offset ->
                val derived = dashPayKeyDeriver.derive(
                    identityIndex = keys.identityIndex,
                    keyId = firstKeyId + offset,
                    keyType = RegistrationKeys.DASHPAY_KEY_TYPE,
                )
                IdentityKeyPersistence.storeAndScrub(
                    publicKeyHex = derived.publicKeyData.toHex(),
                    privateKey = derived.privateKey,
                    walletId = walletId,
                    persister = persister,
                )
                derived.publicKeyData
            }
        } else {
            emptyList()
        }
        return RegistrationKeySet(
            identityIndex = keys.identityIndex,
            rows = RegistrationKeys.buildRegistrationRows(ownRows, dashPayPublicKeys),
        )
    }
}
