package org.dashfoundation.example.ui.dashpay

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.security.WalletStorage
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.example.services.AddedIdentityKeysSetup
import org.dashfoundation.example.services.IdentityKeyPersistence
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.util.toHex

/**
 * The keys the DashPay tab offers to add to an identity that lacks them, with
 * what their card says. [testTag] is the prefix of the card's test tags.
 */
enum class MissingDashPayKeys(val title: String, val text: String, val testTag: String) {
    /** The keys a `contactRequest` and a `privateContactRequest` are encrypted with and to. */
    CLASSICAL(
        title = "Turn on contact requests",
        text = "This identity needs two more keys to send and receive contact requests. " +
            "Adding them is paid from the identity's credits.",
        testTag = "dashpay.classicalKeys",
    ),

    /** The keys a key exchange is written to and signed with (protocol version 16). */
    KEY_EXCHANGE(
        title = "Get ready for private key exchanges",
        text = "This identity needs new keys to receive contact requests through a key exchange. " +
            "Adding them is paid from the identity's credits.",
        testTag = "dashpay.keyExchangeKeys",
    ),
}

/**
 * The one kind of keys to offer, from Rust's two answers (null for a read that
 * failed): the classical keys first, and the key exchange keys only once Rust
 * said the classical ones are not missing. Never both: Rust gives both kinds
 * the same key ids until one update has landed.
 */
internal fun missingDashPayKeysToOffer(
    needsClassicalKeys: Boolean?,
    needsKeyExchangeKeys: Boolean?,
): MissingDashPayKeys? = when {
    needsClassicalKeys == true -> MissingDashPayKeys.CLASSICAL
    needsClassicalKeys == false && needsKeyExchangeKeys == true -> MissingDashPayKeys.KEY_EXCHANGE
    else -> null
}

/**
 * Offers to add the keys [identityId] lacks for contact requests
 * ([missingDashPayKeysToOffer]), one kind at a time, shown only once the
 * wallet said it lacks them
 * (`IdentityRegistration.identityNeedsClassicalDashPayKeys`,
 * `IdentityRegistration.identityNeedsKeyExchangeKeys`). After one kind is
 * added it asks for both again. A failed read shows nothing; the next visit to
 * the tab asks again.
 * ← Swift `DashPayKeysCard`.
 */
@Composable
fun MissingDashPayKeysCard(
    manager: PlatformWalletManager,
    wallet: ManagedPlatformWallet,
    identityId: ByteArray,
    walletStorage: WalletStorage,
) {
    val scope = rememberCoroutineScope()
    val identityHex = identityId.toHex()
    var offered by remember(manager, wallet, identityHex) { mutableStateOf<MissingDashPayKeys?>(null) }
    var additions by remember(manager, wallet, identityHex) { mutableIntStateOf(0) }
    var isAdding by remember(manager, wallet, identityHex) { mutableStateOf(false) }
    var error by remember(manager, wallet, identityHex) { mutableStateOf<String?>(null) }

    LaunchedEffect(manager, wallet, identityHex, additions) {
        val registration = manager.identityRegistration
        offered = missingDashPayKeysToOffer(
            needsClassicalKeys = answerOrNull {
                registration.identityNeedsClassicalDashPayKeys(wallet.handle, identityId)
            },
            needsKeyExchangeKeys = answerOrNull {
                registration.identityNeedsKeyExchangeKeys(wallet.handle, identityId)
            },
        )
    }
    val missing = offered ?: return

    fun add() {
        isAdding = true
        error = null
        scope.launch {
            try {
                val registration = manager.identityRegistration
                AddedIdentityKeysSetup.add(
                    keys = when (missing) {
                        MissingDashPayKeys.CLASSICAL -> registration.classicalDashPayKeys(
                            walletHandle = wallet.handle,
                            mnemonicResolverHandle = manager.mnemonicResolverHandle,
                            identityId = identityId,
                        )
                        MissingDashPayKeys.KEY_EXCHANGE -> registration.keyExchangeKeys(
                            walletHandle = wallet.handle,
                            mnemonicResolverHandle = manager.mnemonicResolverHandle,
                            identityId = identityId,
                        )
                    },
                    walletId = wallet.walletId,
                    persister = IdentityKeyPersistence.PrivateKeyPersister { hex, privateKey, owner ->
                        walletStorage.storePrivateKey(hex, privateKey, ownerWalletId = owner)
                    },
                    update = { rows ->
                        manager.identityUpdates.update(
                            walletHandle = wallet.handle,
                            identityId = identityId,
                            addPublicKeys = rows,
                            signerHandle = manager.signerHandle,
                        )
                    },
                )
                offered = null
                additions++
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                error = e.message ?: "The keys could not be added"
            } finally {
                isAdding = false
            }
        }
    }

    FormSection(title = missing.title) {
        Column(
            modifier = Modifier.fillMaxWidth().padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(missing.text, style = MaterialTheme.typography.bodySmall)
            error?.let {
                Text(
                    it,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                    modifier = Modifier.testTag("${missing.testTag}.error"),
                )
            }
            if (isAdding) {
                CircularProgressIndicator(modifier = Modifier.testTag("${missing.testTag}.busy"))
            } else {
                Button(onClick = ::add, modifier = Modifier.testTag("${missing.testTag}.add")) {
                    Text("Add Keys")
                }
            }
        }
    }
}

/** Rust's answer to [ask], or null when the read failed. */
private suspend fun answerOrNull(ask: suspend () -> Boolean): Boolean? = try {
    ask()
} catch (e: CancellationException) {
    throw e
} catch (_: Exception) {
    null
}
