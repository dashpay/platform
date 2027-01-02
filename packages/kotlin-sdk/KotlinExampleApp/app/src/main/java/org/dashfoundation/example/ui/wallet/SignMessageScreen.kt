package org.dashfoundation.example.ui.wallet

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.unit.dp
import androidx.lifecycle.ViewModel
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewModelScope
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.navigation.NavHostController
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.util.errorMessageWithCode

/**
 * One message signed with the key of one address. The signature shown is
 * always the one of the address and the message shown: an edit clears it, and
 * drops the answer of a signing that still runs.
 */
internal class SignMessageViewModel(address: String) : ViewModel() {
    var address by mutableStateOf(address)
        private set

    /** Signed as it is: spaces and line ends count, so it is never trimmed. */
    var message by mutableStateOf("")
        private set
    var signature by mutableStateOf<String?>(null)
        private set
    var error by mutableStateOf<String?>(null)
        private set
    var isSigning by mutableStateOf(false)
        private set

    private var generation = 0

    fun onAddressChange(text: String) {
        address = text
        forget()
    }

    fun onMessageChange(text: String) {
        message = text
        forget()
    }

    private fun forget() {
        generation++
        signature = null
        error = null
        isSigning = false
    }

    /** Sign with [sign], the wallet's `signMessage` of an address and a message. */
    fun sign(sign: suspend (address: String, message: String) -> String) {
        if (isSigning || address.isBlank()) return
        val started = ++generation
        val signedAddress = address.trim()
        val signedMessage = message
        isSigning = true
        signature = null
        error = null
        viewModelScope.launch {
            try {
                val answer = sign(signedAddress, signedMessage)
                if (started == generation) signature = answer
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                if (started == generation) error = errorMessageWithCode(e) ?: e.javaClass.simpleName
            } finally {
                if (started == generation) isSigning = false
            }
        }
    }
}

/**
 * Sign a message with the private key behind an address of this wallet, a
 * classic Dash signed message, over `ManagedPlatformWallet.signMessage`.
 * Reached from an address ([CoreAddressDetailScreen]), which fills the
 * address in. Rust derives the key, decides which addresses can sign and
 * refuses the others; nothing is sent and the signature is public.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SignMessageScreen(walletIdHex: String, address: String, navController: NavHostController) {
    val container = LocalAppContainer.current
    val context = LocalContext.current
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val model: SignMessageViewModel = viewModel { SignMessageViewModel(address) }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Sign Message") },
                navigationIcon = {
                    IconButton(onClick = { navController.popBackStack() }) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
                    }
                },
            )
        },
    ) { padding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
                .verticalScroll(rememberScrollState())
                .imePadding()
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            FormSection(title = "Message") {
                OutlinedTextField(
                    value = model.address,
                    onValueChange = model::onAddressChange,
                    label = { Text("Address of this wallet") },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(
                        capitalization = KeyboardCapitalization.None,
                        autoCorrectEnabled = false,
                    ),
                    modifier = Modifier.fillMaxWidth().testTag("signMessage.address"),
                )
                OutlinedTextField(
                    value = model.message,
                    onValueChange = model::onMessageChange,
                    label = { Text("Message") },
                    minLines = 3,
                    keyboardOptions = KeyboardOptions(
                        capitalization = KeyboardCapitalization.None,
                        autoCorrectEnabled = false,
                    ),
                    modifier = Modifier.fillMaxWidth().testTag("signMessage.message"),
                )
                Text(
                    "The message is signed exactly as typed, spaces and line ends included. The " +
                        "signature proves that this wallet holds the address's key. Nothing is sent.",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            SubmitButton(
                text = "Sign",
                isLoading = model.isSigning,
                enabled = manager != null && model.address.isNotBlank(),
                modifier = Modifier.fillMaxWidth().testTag("signMessage.submit"),
            ) {
                model.sign { signer, message ->
                    val current = checkNotNull(container.walletManagerStore.activeManager.value) {
                        "No active wallet manager"
                    }
                    val wallet = checkNotNull(current.wallets.value[walletIdHex]) { "The wallet is not loaded." }
                    wallet.signMessage(signer, message, current.mnemonicResolverHandle)
                }
            }
            model.error?.let {
                Text(
                    it,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                    modifier = Modifier.testTag("signMessage.error"),
                )
            }
            model.signature?.let { signature ->
                FormSection(title = "Signature") {
                    SelectionContainer {
                        Text(
                            signature,
                            style = MaterialTheme.typography.bodySmall,
                            fontFamily = FontFamily.Monospace,
                            modifier = Modifier.testTag("signMessage.signature"),
                        )
                    }
                    OutlinedButton(
                        onClick = { copyPlainText(context, "Signature", signature) },
                        modifier = Modifier.fillMaxWidth().testTag("signMessage.copy"),
                    ) { Text("Copy Signature") }
                }
            }
        }
    }
}

/** Copy a public value. A secret goes through `SensitiveClipboard` instead. */
internal fun copyPlainText(context: Context, label: String, text: String) {
    val clipboard = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
    clipboard.setPrimaryClip(ClipData.newPlainText(label, text))
}
