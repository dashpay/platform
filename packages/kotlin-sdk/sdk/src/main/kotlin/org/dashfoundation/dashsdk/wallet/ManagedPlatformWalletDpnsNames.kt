package org.dashfoundation.dashsdk.wallet

import org.dashfoundation.dashsdk.dpns.ContestVoteState
import org.dashfoundation.dashsdk.dpns.ContestVoteStateCodec
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.WalletDpnsNative

// An identity's DPNS names and contests on this wallet. Port of the "DPNS
// name cache sync" extension of Swift `ManagedPlatformWallet.swift`
// (`syncDpnsNames(identityId:)`, `fetchContestVoteState(identityId:label:)`),
// kept in its own file. Each call is one `platform-wallet-ffi` call; what is
// fetched, merged and stored is the wallet's.

/**
 * Fetch the DPNS usernames [identityId] (32 bytes) owns from Platform and
 * merge them into the wallet's cache of the identity's names. Returns the
 * number of labels added (0 when the cache already held every name).
 *
 * The merge goes through the wallet's identity changeset, so the identity's
 * stored names (`DashDatabase.dpnsNameDao()`) refresh through the
 * persistence callback, and later reads come from the store without another
 * request. Prefer this over `Sdk.dpns.usernames`, which only reads.
 *
 * Over `platform_wallet_sync_dpns_names`.
 */
suspend fun ManagedPlatformWallet.syncDpnsNames(identityId: ByteArray): Long = gate.op {
    require(identityId.size == 32) { "identityId must be exactly 32 bytes, got ${identityId.size}" }
    mapNativeErrors { WalletDpnsNative.syncDpnsNames(handle, identityId) }
}

/**
 * The current vote state of the DPNS contest for [label] that [identityId]
 * (32 bytes) contends in, or null when there is none (no such contest, the
 * identity does not contend in it, or it is resolved).
 *
 * Ephemeral: never stored. Tallies, the winner and the contenders change
 * throughout the voting period, so read it again when it is needed. Over
 * `platform_wallet_fetch_contest_vote_state`.
 */
suspend fun ManagedPlatformWallet.fetchContestVoteState(
    identityId: ByteArray,
    label: String,
): ContestVoteState? = gate.op {
    require(identityId.size == 32) { "identityId must be exactly 32 bytes, got ${identityId.size}" }
    mapNativeErrors { WalletDpnsNative.fetchContestVoteState(handle, identityId, label) }
        ?.let(ContestVoteStateCodec::decode)
}
