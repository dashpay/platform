package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.security.MasternodeVotingKeyStore
import org.dashfoundation.dashsdk.voting.MasternodeIdentityType
import org.dashfoundation.dashsdk.voting.MasternodeLoadedIdentityStore
import org.dashfoundation.dashsdk.voting.MasternodeVotingKeyAddress
import org.dashfoundation.dashsdk.voting.MasternodeVotingLoad
import org.dashfoundation.dashsdk.voting.MasternodeVotingLoadedIdentity
import org.dashfoundation.dashsdk.voting.recordRefusedLoad
import org.dashfoundation.dashsdk.voting.storeLoadedIdentity

/** What [loadAndStoreMasternodeIdentity] did. */
sealed interface MasternodeIdentityLoadStore {
    /** Rust loaded [identity]; [store] says what became of its row and voting key. */
    data class Loaded(
        val identity: MasternodeVotingLoadedIdentity,
        val store: MasternodeLoadedIdentityStore,
    ) : MasternodeIdentityLoadStore

    /**
     * The load refused ([refusal]); no row or key was stored. [recorded] is true when the
     * refusal was recorded on the voter identity's row holding the same key
     * ([MasternodeVotingKeyStore.recordRefusedLoad]).
     */
    data class Refused(
        val refusal: MasternodeVotingLoad.Refused,
        val recorded: Boolean,
    ) : MasternodeIdentityLoadStore
}

/**
 * Load the masternode [proTxHash] with the voting key [votingPrivateKey] and store what Rust
 * loaded, as one operation of this manager that its close waits for (the manager's teardown
 * gate): Rust forms the key's voting address, `Voting.loadMasternodeForVoting` decides which
 * identity is loaded and checks the key, then [MasternodeVotingKeyStore.storeLoadedIdentity]
 * stores the loaded identity's row on this manager's network with its voting key (or
 * [MasternodeVotingKeyStore.recordRefusedLoad] records a refusal on a stored row holding the
 * same key). A host that writes no rows of its own can then vote with
 * [PlatformWalletManager.withStoredMasternodeVotingKey] by identity id.
 *
 * The Android counterpart of what Swift's Load Identity does through
 * `SDK.loadMasternodeForVoting` and `KeychainManager.storeLoadedIdentity`; on Android the steps
 * run under the gate so `closeSuspending` does not return while this still writes to the
 * process-wide database and secrets store. [votingPrivateKey] stays the caller's to zero.
 *
 * @param proTxHash the masternode's 32-byte pro_tx_hash in wire order; recorded on the row.
 * @param alias the row's alias; null keeps the stored one.
 * @throws IllegalStateException once the manager is closing (nothing is loaded or stored), or
 *   as [MasternodeVotingKeyStore.storeLoadedIdentity] throws; and whatever the load throws when
 *   nothing could be proved.
 */
suspend fun PlatformWalletManager.loadAndStoreMasternodeIdentity(
    proTxHash: ByteArray,
    identityType: MasternodeIdentityType,
    votingPrivateKey: ByteArray,
    alias: String? = null,
): MasternodeIdentityLoadStore = teardownGate.withOp {
    val keys = MasternodeVotingKeyStore(walletStorage)
    val address = checkNotNull(MasternodeVotingKeyAddress.of(keys.votingAddress(votingPrivateKey))) {
        "Rust formed a voting address that is not 20 bytes"
    }
    when (val load = sdk.voting.loadMasternodeForVoting(proTxHash, address)) {
        is MasternodeVotingLoad.Refused -> MasternodeIdentityLoadStore.Refused(
            load,
            keys.recordRefusedLoad(database, load, network.ffiValue, votingPrivateKey),
        )
        is MasternodeVotingLoad.Loaded -> MasternodeIdentityLoadStore.Loaded(
            load.identity,
            keys.storeLoadedIdentity(
                database = database,
                loaded = load.identity,
                proTxHash = proTxHash,
                identityType = identityType,
                networkRaw = network.ffiValue,
                votingPrivateKey = votingPrivateKey,
                alias = alias,
            ),
        )
    }
}
