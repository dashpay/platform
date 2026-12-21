package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.keywallet.KeyValidation
import org.dashfoundation.dashsdk.persistence.toBase58String
import org.dashfoundation.dashsdk.persistence.toHex
import org.dashfoundation.dashsdk.security.IdentityKeyPrivateKeyDeriver

/**
 * What [PlatformWalletManager.importIdentityPrivateKey] stored.
 *
 * @property keyId the id of the identity key the private key belongs to.
 * @property keyType that key's type number (`KeyType.ffiValue`).
 * @property publicKeyData that key's data.
 * @property storageIdentifier the stored copy's identifier
 *   (`privkey.<publicKeyHex>`), the one the key's row now names.
 */
class ImportedIdentityPrivateKey(
    val keyId: Int,
    val keyType: Int,
    val publicKeyData: ByteArray,
    val storageIdentifier: String,
)

/**
 * Import a typed private key for the stored identity [identityId] and link it
 * to the stored row of the key it belongs to: the Kotlin counterpart of
 * SwiftExampleApp's Load Identity private keys (`LoadIdentityView.swift`),
 * moved into the SDK so a host writes no key rows of its own.
 *
 * Rust does every step that decides something: it reads [privateKeyText] (64
 * hex characters or WIF, [KeyValidation.privateKeyBytesFromText]) and picks
 * the identity key the private key belongs to among the identity's stored
 * keys ([KeyValidation.matchPrivateKeyToPublicKeys]: an enabled key first,
 * then the lowest key id). The private key is then stored in the manager's
 * [org.dashfoundation.dashsdk.security.WalletStorage] under that key's data,
 * owned by the identity's wallet when a wallet holds it, and every stored
 * row of that key type and data that waited for a verified copy is recorded
 * as having one, as a signature with the copy records it: the row names the
 * copy, and its refusal and "left unchecked" records are cleared.
 *
 * Tied to this manager's network: the identity's stored row must be on
 * [PlatformWalletManager.network].
 *
 * @return what was stored, or null when no stored key of the identity holds
 *   the private key (nothing is written then).
 * @throws DashSdkError.NotFound when no row is stored for [identityId]
 * @throws IllegalArgumentException when the stored identity is on another
 *   network, or [identityId] is not 32 bytes
 * @throws DashSdkError with Rust's reason when the text is not a private key
 *   (the reason never contains the text)
 */
suspend fun PlatformWalletManager.importIdentityPrivateKey(
    identityId: ByteArray,
    privateKeyText: String,
): ImportedIdentityPrivateKey? {
    require(identityId.size == 32) { "identityId must be 32 bytes, got ${identityId.size}" }
    return teardownGate.op {
        val row = database.identityDao().getByIdentityId(identityId)
            ?: throw DashSdkError.NotFound("identity ${identityId.toBase58String()} is not stored")
        requireIdentityOnNetwork(row.networkRaw, network)
        val keys = database.publicKeyDao().getByIdentityId(identityId.toBase58String())
        val secret = KeyValidation.privateKeyBytesFromText(privateKeyText)
        try {
            val candidates = keys.mapNotNull { key ->
                key.keyType.toIntOrNull()?.let { type ->
                    KeyValidation.PublicKeyCandidate(key.keyId, type, key.publicKeyData, key.disabledAt)
                }
            }
            val keyId = KeyValidation.matchPrivateKeyToPublicKeys(secret, candidates, network)
                ?: return@op null
            val matched = candidates.first { it.id == keyId }
            val pubkeyHex = matched.data.toHex()
            val storedBlob = walletStorage.storePrivateKeyReturningBlob(pubkeyHex, secret, ownerWalletId = row.walletId)
            // Rust's match is a verdict on this write only: the check that the
            // entry still holds it and the record run under the private-key
            // exclusion, so no other write of the copy lands between them.
            persistenceHandler.recordSigningKeyAccepted(
                pubkeyHex,
                matched.keyType,
                holdStoredEntry = { record -> walletStorage.withPrivateKeyExclusion { record() } },
            ) {
                walletStorage.holdsStoredBlob(pubkeyHex, storedBlob)
            }
            ImportedIdentityPrivateKey(
                keyId = matched.id,
                keyType = matched.keyType,
                publicKeyData = matched.data,
                storageIdentifier = IdentityKeyPrivateKeyDeriver.PRIVKEY_IDENTIFIER_PREFIX + pubkeyHex,
            )
        } finally {
            secret.fill(0)
        }
    }
}

/**
 * Throws [IllegalArgumentException] unless the stored identity row's
 * [storedNetworkRaw] is [network]: an identity row is keyed by its id alone in
 * the database every manager of the process shares, so a manager acts only on
 * the rows of its own network.
 */
internal fun requireIdentityOnNetwork(storedNetworkRaw: Int, network: Network) {
    require(storedNetworkRaw == network.ffiValue) {
        val stored = Network.entries.firstOrNull { it.ffiValue == storedNetworkRaw }?.networkName
            ?: "network $storedNetworkRaw"
        "the identity is stored for $stored, not for this ${network.networkName} manager; " +
            "use that network's manager"
    }
}
