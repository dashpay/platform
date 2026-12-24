package org.dashfoundation.example.ui.identity

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import org.dashfoundation.dashsdk.wallet.TrackedAssetLock
import org.dashfoundation.example.services.RegistrationCoordinator
import org.dashfoundation.example.services.RegistrationHold
import org.dashfoundation.example.ui.components.PaymentHoldSection
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.util.PaymentFailure

/**
 * The end of the create-identity form: the Create Identity button and, while
 * the slot of the lock to resume ([resumeLock], null for fresh funding, whose
 * slot the wallet picks among the free ones) holds an earlier registration
 * that refuses that resume, why the button is off and the release that turns
 * it on again.
 */
@Composable
internal fun CreateIdentitySubmitArea(
    coordinator: RegistrationCoordinator,
    walletId: ByteArray?,
    resumeLock: TrackedAssetLock?,
    canSubmit: Boolean,
    isSubmitting: Boolean,
    onSubmit: () -> Unit,
) {
    val hold = if (walletId == null || resumeLock == null) {
        null
    } else {
        registrationHold(coordinator, walletId, resumeLock)
    }
    if (hold != null && walletId != null) {
        PaymentHoldSection(
            title = "Registration on hold",
            failure = hold.failure,
            testTagPrefix = "createIdentity",
            message = hold.message,
        ) { coordinator.release(walletId, hold.identityIndex) }
    }
    SubmitButton(
        text = "Create Identity",
        isLoading = isSubmitting,
        enabled = canSubmit && hold == null,
        modifier = Modifier.fillMaxWidth().testTag("createIdentity.submit"),
        onClick = onSubmit,
    )
}

/** [RegistrationCoordinator.holdAgainst] for resuming [lock], read again when its slot changes. */
@Composable
private fun registrationHold(
    coordinator: RegistrationCoordinator,
    walletId: ByteArray,
    lock: TrackedAssetLock,
): RegistrationHold? {
    val controllers by coordinator.controllers.collectAsStateWithLifecycle()
    val controller = controllers[RegistrationCoordinator.SlotKey.of(walletId, lock.registrationIndex)]
        ?: return null
    // Keyed, so another slot's controller never shows this one's last phase.
    val phase by key(controller) { controller.phase.collectAsStateWithLifecycle() }
    return phase.holdAgainst(PaymentFailure.outPoint(lock.outpointTxid, lock.outpointVout))
        ?.let { RegistrationHold(lock.registrationIndex, it) }
}
