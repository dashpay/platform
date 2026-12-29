package org.dashfoundation.example.services

import kotlinx.coroutines.CancellationException

/**
 * Run each wallet sync's start or stop on its own: a failure is reported to
 * [onError] and never keeps the syncs after it from theirs. Port of
 * `WalletSyncCoordinatorLifecycle.swift`.
 */
internal suspend fun runWalletSyncOperationsBestEffort(
    vararg operations: Pair<String, suspend () -> Unit>,
    onError: (name: String, error: Exception) -> Unit,
) {
    for ((name, perform) in operations) {
        try {
            perform()
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            onError(name, e)
        }
    }
}
