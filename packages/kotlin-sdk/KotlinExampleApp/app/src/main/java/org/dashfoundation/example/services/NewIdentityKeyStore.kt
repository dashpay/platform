package org.dashfoundation.example.services

import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.identity.NewIdentityKeySet
import org.dashfoundation.dashsdk.identity.RegistrationKeySet

/**
 * The Keystore step of a new identity's registration: the store → zero →
 * rows sequence the create-identity, claim and reclaim flows run before they
 * broadcast. App-level analog of the persister Swift hands
 * `ManagedPlatformWallet.provisionNewIdentity(withClassicalDashPayKeys:)`.
 *
 * The wallet decides everything else in Rust: the slot and the keys of a new
 * identity
 * ([org.dashfoundation.dashsdk.identity.IdentityRegistration.provisionNewIdentity],
 * the classical DashPay pair included where it was asked for and the network
 * takes it), or the keys at a tracked asset lock's slot for a resume
 * ([org.dashfoundation.dashsdk.identity.IdentityRegistration.newIdentityKeys]).
 * This step stores each private key, the one write Rust cannot make, and
 * hands the rows on unchanged.
 *
 * A slot the wallet provisioned is held for the attempt until a registration,
 * claim, reclaim or creation from the shielded pool runs there. An attempt
 * that gives up before any of them (a key it could not store, a check of the
 * app's own) gives the slot back ([giveBack]), so abandoned attempts leave no
 * gap in the wallet's identity indices.
 */
object NewIdentityKeyStore {

    /**
     * Gives a provisioned slot back to the wallet:
     * `IdentityRegistration.releaseProvisionedIdentitySlot` for the wallet the
     * slot was provisioned in.
     */
    fun interface SlotRelease {
        suspend fun release(identityIndex: Int)
    }

    /**
     * Store each private key of [keys] and return its registration rows tied
     * to [NewIdentityKeySet.identityIndex], the slot they register at.
     *
     * Each private key is stored under its public key's hex
     * ([org.dashfoundation.dashsdk.identity.NewIdentityKey.publicKeyHex]),
     * owned by [walletId], the entry the signer reads when Rust asks it to
     * sign as that key, whatever the key's type (an 80-byte
     * `ML_DSA_65_ECDSA_P384` key, a 112-byte `ML_KEM_768_ECDH_P384` key and a
     * 48-byte `ECDSA_P384` key included). The rows are registered unchanged,
     * in key id order, with their contract bounds.
     *
     * Every private key of [keys] is zeroed before this returns, on success
     * and on every failure ([NewIdentityKeySet.close]). Only public keys reach
     * the returned rows.
     *
     * @throws IllegalArgumentException when [keys] holds no key.
     */
    suspend fun store(
        keys: NewIdentityKeySet,
        walletId: ByteArray,
        persister: IdentityKeyPersistence.PrivateKeyPersister,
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
        return RegistrationKeySet(
            identityIndex = keys.identityIndex,
            rows = keys.registrationRows(),
        )
    }

    /**
     * [store] for a set `IdentityRegistration.provisionNewIdentity` returned:
     * when a store fails, or the attempt is cancelled during it, the slot the
     * wallet provisioned is given back through [releaseSlot] ([giveBack])
     * before the failure is rethrown, since nothing will register there.
     */
    suspend fun storeProvisioned(
        keys: NewIdentityKeySet,
        walletId: ByteArray,
        persister: IdentityKeyPersistence.PrivateKeyPersister,
        releaseSlot: SlotRelease,
    ): RegistrationKeySet {
        val slot = keys.identityIndex
        try {
            return store(keys, walletId, persister)
        } catch (failure: Throwable) {
            giveBack(slot, releaseSlot)
            throw failure
        }
    }

    /**
     * Gives [slot] back through [releaseSlot] for an attempt that ends before
     * any registration call, a cancelled one included. A release that fails
     * leaves the slot held until the process ends (a gap, never a shared
     * slot), so it never replaces the attempt's own failure.
     */
    suspend fun giveBack(slot: Int, releaseSlot: SlotRelease) {
        withContext(NonCancellable) {
            try {
                releaseSlot.release(slot)
            } catch (_: Exception) {
                // Held until the process ends.
            }
        }
    }
}
