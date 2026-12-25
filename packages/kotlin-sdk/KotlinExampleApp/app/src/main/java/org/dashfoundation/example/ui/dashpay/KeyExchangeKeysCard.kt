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
import org.dashfoundation.example.services.IdentityKeyPersistence
import org.dashfoundation.example.services.KeyExchangeKeysSetup
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.util.toHex

/**
 * Offers to add the keys [identityId] lacks for contact requests on a network
 * that takes them only through a key exchange: one key is what others write
 * to, the other signs what the identity writes. Shown only once the wallet
 * said it lacks one (`IdentityRegistration.identityNeedsKeyExchangeKeys`): an
 * identity created at protocol version 16 has them. A failed read shows
 * nothing; the next visit to the tab asks again.
 * ← Swift `KeyExchangeKeysCard`.
 */
@Composable
fun KeyExchangeKeysCard(
    manager: PlatformWalletManager,
    wallet: ManagedPlatformWallet,
    identityId: ByteArray,
    walletStorage: WalletStorage,
) {
    val scope = rememberCoroutineScope()
    val identityHex = identityId.toHex()
    var needsKeys by remember(manager, wallet, identityHex) { mutableStateOf(false) }
    var isAdding by remember(manager, wallet, identityHex) { mutableStateOf(false) }
    var error by remember(manager, wallet, identityHex) { mutableStateOf<String?>(null) }

    LaunchedEffect(manager, wallet, identityHex) {
        needsKeys = try {
            manager.identityRegistration.identityNeedsKeyExchangeKeys(wallet.handle, identityId)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            false
        }
    }
    if (!needsKeys) return

    fun add() {
        isAdding = true
        error = null
        scope.launch {
            try {
                KeyExchangeKeysSetup.add(
                    keys = manager.identityRegistration.keyExchangeKeys(
                        walletHandle = wallet.handle,
                        mnemonicResolverHandle = manager.mnemonicResolverHandle,
                        identityId = identityId,
                    ),
                    walletId = wallet.walletId,
                    persister = IdentityKeyPersistence.PrivateKeyPersister { hex, privateKey, owner ->
                        walletStorage.storePrivateKey(
                            hex,
                            privateKey,
                            ownerWalletId = owner,
                            forIdentityId = identityId,
                        )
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
                needsKeys = false
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                error = e.message ?: "The keys could not be added"
            } finally {
                isAdding = false
            }
        }
    }

    FormSection(title = "Turn on contact requests") {
        Column(
            modifier = Modifier.fillMaxWidth().padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(
                "This identity needs new keys to make contacts on this network. " +
                    "Adding them is paid from the identity's credits.",
                style = MaterialTheme.typography.bodySmall,
            )
            error?.let {
                Text(
                    it,
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.error,
                    modifier = Modifier.testTag("dashpay.keyExchangeKeys.error"),
                )
            }
            if (isAdding) {
                CircularProgressIndicator(modifier = Modifier.testTag("dashpay.keyExchangeKeys.busy"))
            } else {
                Button(onClick = ::add, modifier = Modifier.testTag("dashpay.keyExchangeKeys.add")) {
                    Text("Add Keys")
                }
            }
        }
    }
}
