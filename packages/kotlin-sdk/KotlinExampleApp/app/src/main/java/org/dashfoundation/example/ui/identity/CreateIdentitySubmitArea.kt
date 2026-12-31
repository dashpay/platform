package org.dashfoundation.example.ui.identity

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.AssetLockBuiltOutPoint
import org.dashfoundation.example.services.RegistrationCoordinator
import org.dashfoundation.example.services.RegistrationHold
import org.dashfoundation.example.ui.components.PaymentHoldSection
import org.dashfoundation.example.ui.components.SubmitButton

/**
 * The end of the create-identity form: the Create Identity button and, while
 * the slot [identityIndex] holds an earlier registration that refuses this
 * one, why the button is off and the release that turns it on again. The slot
 * is the one of the lock to resume ([resuming]), or, for fresh funding, one
 * the wallet picked and the coordinator refused; null while none is known.
 */
@Composable
internal fun CreateIdentitySubmitArea(
    coordinator: RegistrationCoordinator,
    walletId: ByteArray?,
    identityIndex: Int?,
    resuming: AssetLockBuiltOutPoint?,
    canSubmit: Boolean,
    isSubmitting: Boolean,
    onSubmit: () -> Unit,
) {
    val hold = if (walletId == null || identityIndex == null) {
        null
    } else {
        registrationHold(coordinator, walletId, identityIndex, resuming)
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

/** [RegistrationCoordinator.holdAgainst], read again when the slot changes. */
@Composable
private fun registrationHold(
    coordinator: RegistrationCoordinator,
    walletId: ByteArray,
    identityIndex: Int,
    resuming: AssetLockBuiltOutPoint?,
): RegistrationHold? {
    val controllers by coordinator.controllers.collectAsStateWithLifecycle()
    val controller = controllers[RegistrationCoordinator.SlotKey.of(walletId, identityIndex)]
        ?: return null
    // Keyed, so another slot's controller never shows this one's last phase.
    val phase by key(controller) { controller.phase.collectAsStateWithLifecycle() }
    return phase.holdAgainst(resuming)?.let { RegistrationHold(identityIndex, it) }
}
