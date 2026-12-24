package org.dashfoundation.example.ui.contracts

import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.lifecycle.SavedStateHandle
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import org.dashfoundation.example.util.paymentMayHaveGoneThrough
import org.dashfoundation.example.util.toHex

/**
 * The broadcast of a data contract registration, shared by the screens that send one
 * ([RegisterContractSourceScreen] and `QuickBasicTokenScreen`) and held by the screen's
 * back-stack entry, so a rotation or a tab switch cannot cancel a paid registration. Back is
 * held while it runs.
 *
 * Every registration takes a new identity nonce and so makes a new contract: one sent again
 * after a broadcast that did land registers, and pays for, a second contract. So a failure
 * that [paymentMayHaveGoneThrough] says may have landed holds Register off for the rest of the
 * screen's life, as [UpdateContractViewModel] holds an unconfirmed update. The hold is saved:
 * the form comes back filled after the process dies, also when it died during the send.
 */
class ContractRegistrationViewModel(private val saved: SavedStateHandle) : ViewModel() {

    /** What the last registration came to. */
    sealed interface Outcome {
        data class Registered(val contractIdHex: String) : Outcome

        /** The registration is not on chain; it may be corrected and sent again. */
        data class Failed(val message: String) : Outcome

        /** The registration may have landed, or may still. */
        data class Unconfirmed(val message: String) : Outcome
    }

    var isSubmitting by mutableStateOf(false)
        private set

    var outcome by mutableStateOf<Outcome?>(null)
        private set

    /** A registration was sent whose outcome is unknown: this screen sends no other. */
    var isHeld by mutableStateOf(saved.get<Boolean>(SENT) ?: false)
        private set

    val canSubmit: Boolean get() = !isSubmitting && !isHeld

    /**
     * Send one registration. [register] is one
     * `platform_wallet_create_data_contract_with_signer` call and returns the contract id.
     */
    fun submit(register: suspend () -> ByteArray) {
        if (!canSubmit) return
        isSubmitting = true
        outcome = null
        // Set before the send, so a process that dies during it comes back held
        saved[SENT] = true
        viewModelScope.launch {
            try {
                val contractId = register()
                saved[SENT] = false
                outcome = Outcome.Registered(contractId.toHex())
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                val message = UpdateContractViewModel.describe(e)
                if (paymentMayHaveGoneThrough(e)) {
                    isHeld = true
                    outcome = Outcome.Unconfirmed(message)
                } else {
                    saved[SENT] = false
                    outcome = Outcome.Failed(message)
                }
            } finally {
                isSubmitting = false
            }
        }
    }

    fun dismissOutcome() {
        outcome = null
    }

    private companion object {
        const val SENT = "contractRegistration.sent"
    }
}

/** Why Register is off, and how to find out what became of the registration. */
internal const val CONTRACT_REGISTRATION_HOLD =
    "A registration was sent and its outcome is unknown: the contract may be registered, or " +
        "may still be. This screen will not send another, because registering again pays for a " +
        "second contract. To find out, refresh the owner identity: its balance falls by the " +
        "registration fee once the contract is registered. An unchanged balance does not prove " +
        "that the registration failed."

/** Shown under Register while [ContractRegistrationViewModel.isHeld]. */
@Composable
internal fun ContractRegistrationHold(testTag: String) {
    Text(
        CONTRACT_REGISTRATION_HOLD,
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.tertiary,
        modifier = Modifier.testTag(testTag),
    )
}

/**
 * The alert for [outcome]; [onDismiss] receives whether the contract is registered. Its text
 * is tagged `<tagPrefix>.successId`, `.failed` or `.unconfirmed`.
 */
@Composable
internal fun ContractRegistrationOutcomeDialog(
    outcome: ContractRegistrationViewModel.Outcome?,
    registeredTitle: String,
    tagPrefix: String,
    onDismiss: (registered: Boolean) -> Unit,
) {
    val (title, message, tag) = when (outcome) {
        null -> return
        is ContractRegistrationViewModel.Outcome.Registered ->
            Triple(registeredTitle, "Contract id:\n${outcome.contractIdHex}", "successId")
        is ContractRegistrationViewModel.Outcome.Failed ->
            Triple("Registration Failed", outcome.message, "failed")
        is ContractRegistrationViewModel.Outcome.Unconfirmed -> Triple(
            "Registration Unconfirmed",
            "$CONTRACT_REGISTRATION_HOLD\n\n${outcome.message}",
            "unconfirmed",
        )
    }
    val registered = outcome is ContractRegistrationViewModel.Outcome.Registered
    AlertDialog(
        onDismissRequest = { onDismiss(registered) },
        title = { Text(title) },
        text = {
            SelectionContainer { Text(message, modifier = Modifier.testTag("$tagPrefix.$tag")) }
        },
        confirmButton = {
            TextButton(onClick = { onDismiss(registered) }) { Text(if (registered) "Done" else "OK") }
        },
    )
}
