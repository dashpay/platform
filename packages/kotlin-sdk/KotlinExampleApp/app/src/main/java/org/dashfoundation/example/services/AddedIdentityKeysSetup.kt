package org.dashfoundation.example.services

import org.dashfoundation.dashsdk.identity.AddedIdentityKeySet
import org.dashfoundation.dashsdk.identity.IdentityPubkey

/**
 * Adds keys an identity lacks: the classical DashPay keys or the keys for key
 * exchanges. The wallet says which it lacks and derives them
 * (`IdentityRegistration.classicalDashPayKeys`,
 * `IdentityRegistration.keyExchangeKeys`); this stores each private key, the
 * one write Rust cannot make, and passes the rows on unchanged.
 * ← Swift `DashPayKeysSetup` (`DashPayKeysCard.swift`).
 */
object AddedIdentityKeysSetup {
    /**
     * Store every private key of [keys] for [walletId], then add the rows with
     * [update]: the signer proves it holds each key from its stored private
     * key. No key given means none is needed, so nothing is updated.
     * Every private key of [keys] is zeroed before this returns or [update]
     * runs, on every failure too. A key stored before a failure stays: the
     * update may have landed, and trying again derives the ones still missing.
     */
    suspend fun add(
        keys: AddedIdentityKeySet,
        walletId: ByteArray,
        persister: IdentityKeyPersistence.PrivateKeyPersister,
        update: suspend (List<IdentityPubkey>) -> Unit,
    ) {
        val rows = keys.use { set ->
            for (key in set.keys) {
                IdentityKeyPersistence.storeAndScrub(
                    publicKeyHex = key.publicKeyHex,
                    privateKey = key.privateKey,
                    walletId = walletId,
                    persister = persister,
                )
            }
            set.identityUpdateRows()
        }
        if (rows.isNotEmpty()) update(rows)
    }
}
