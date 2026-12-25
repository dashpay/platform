package org.dashfoundation.dashsdk.wallet

import android.util.Log
import kotlinx.coroutines.CancellationException
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.persistence.PlatformWalletPersistenceHandler
import org.dashfoundation.dashsdk.persistence.dao.PlatformAddressDao
import org.dashfoundation.dashsdk.security.BiometricGate
import org.dashfoundation.dashsdk.security.IdentityKeySignBookkeeping
import org.dashfoundation.dashsdk.security.KeystoreSigner
import org.dashfoundation.dashsdk.security.KeystoreSignerNative
import org.dashfoundation.dashsdk.security.WalletStorage

/**
 * The one place a [PlatformWalletManager] builds a signer of its wallets'
 * identity keys: its own signer, and the signers it builds for one call (the
 * DashPay drain an unlock starts, the startup sequence). Every signer built
 * here reports what signing learns about a stored copy to [bookkeeping]
 * ([KeystoreSigner.forIdentityKeys]), so none of them drops an invalidation, a
 * refusal or an acceptance the identity keys' own records need, whoever holds
 * it. Each [newSigner] has its own native handle, which its caller closes.
 */
internal class IdentityKeySigners(
    private val storage: WalletStorage,
    private val network: Network,
    private val biometricGate: BiometricGate?,
    private val platformAddressDao: PlatformAddressDao,
    private val bookkeeping: IdentityKeySignBookkeeping,
    private val native: KeystoreSignerNative = KeystoreSignerNative.Jni,
) {
    /** A new signer of the wallets' identity keys, with its own native handle. */
    fun newSigner(): KeystoreSigner = KeystoreSigner.forIdentityKeys(
        storage = storage,
        network = network,
        biometricGate = biometricGate,
        platformAddressDao = platformAddressDao,
        bookkeeping = bookkeeping,
        native = native,
    )
}

/**
 * A [PlatformWalletManager]'s identity-key bookkeeping: what its signers learn
 * about a stored copy is recorded on the identity keys' own rows and in their
 * pending repairs by the persistence handler [handler] returns (read when a
 * sign reports, so the manager may build its handler after its first signer).
 *
 * A failure of the durable records is logged and rethrown: the signer, not
 * this bookkeeping, decides it is not fatal to the sign's completion. What a
 * failure leaves behind:
 *  - a refusal: no rejected marker is written when its rows' records are not
 *    (the rows come first), so the key stays offered, and the next sign Rust
 *    refuses records both. The restart reconstruction does not rebuild a
 *    refusal that was never written;
 *  - an invalidation: the rows keep naming the copy, and the next sign that
 *    meets the invalidated copy records it again;
 *  - a verification: the rows keep their records, so the key is still asked
 *    to be repaired, and the next signature with the copy records it again.
 * A cancellation always propagates.
 *
 * @param isStoredPrivateKeyUsable the reconstruction's test of a stored copy
 *   (`WalletStorage.isStoredCopyDecryptable`), for the invalidation's rebuild.
 */
internal class PersistedIdentityKeyBookkeeping(
    private val handler: () -> PlatformWalletPersistenceHandler,
    private val isStoredPrivateKeyUsable: suspend (pubkeyHex: String) -> Boolean,
) : IdentityKeySignBookkeeping {

    /**
     * Durable invalidation bookkeeping (dashpay/platform#4060): the rows
     * naming the copy lose it and the pending repairs are rebuilt, making a
     * repair reachable even for legacy-alias keys the cheap capability check
     * can never see as broken.
     */
    override suspend fun signingKeyInvalidated(pubkeyHex: String) {
        logged("durable sign-time invalidation bookkeeping FAILED for key ${pubkeyHex.take(16)}…") {
            handler().recordSigningKeyInvalidated(pubkeyHex, isStoredPrivateKeyUsable)
        }
    }

    /**
     * Durable refusal bookkeeping: every row of that key type and data records
     * the refusal, and only those keys are listed as pending repair, now and
     * after a restart, however the shared copy is rewritten for another key
     * meanwhile.
     */
    override suspend fun signingKeyRefused(
        pubkeyHex: String,
        keyType: Int,
        recordInStorage: suspend (whileRecorded: suspend () -> Unit) -> Boolean,
    ): Boolean = logged(
        "durable sign-time refusal bookkeeping FAILED for key type $keyType key ${pubkeyHex.take(16)}…",
    ) {
        handler().recordSigningKeyRefused(pubkeyHex, keyType, recordInStorage)
    }

    /** A signature with the keys' own copy ends their refusal records. */
    override suspend fun signingKeyAccepted(
        pubkeyHex: String,
        keyType: Int,
        isStillStored: suspend () -> Boolean,
    ) {
        logged("sign-time verification bookkeeping FAILED for key type $keyType key ${pubkeyHex.take(16)}…") {
            handler().recordSigningKeyAccepted(pubkeyHex, keyType, isStillStored = isStillStored)
        }
    }

    /** Runs [body]; a failure other than cancellation is logged with [failure] and rethrown. */
    private suspend fun <T> logged(failure: String, body: suspend () -> T): T =
        try {
            body()
        } catch (cancellation: CancellationException) {
            throw cancellation
        } catch (t: Throwable) {
            Log.e(TAG, "$failure: the keys' records are not yet persisted", t)
            throw t
        }

    private companion object {
        const val TAG = "PlatformWalletManager"
    }
}
