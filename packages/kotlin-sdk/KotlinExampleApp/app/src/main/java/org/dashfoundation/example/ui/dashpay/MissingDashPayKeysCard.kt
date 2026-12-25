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
        text = "This identity lacks keys it needs to send and receive contact requests. " +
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
    ;

    /**
     * What a screen shows where a contact request waits for these keys: it
     * names the card that adds them. Says nothing about whether anything was
     * sent. ← Swift `DashPayKeysKind.addFirstMessage`.
     */
    val addFirstMessage: String
        get() = "This identity needs new keys for this contact request. Add them with " +
            "\"$title\" on the DashPay tab, then try again."
}

/**
 * The kinds of keys to offer, from Rust's two answers (null for a read that
 * failed), each on its own card: neither needs the other.
 */
internal fun missingDashPayKeysToOffer(
    needsClassicalKeys: Boolean?,
    needsKeyExchangeKeys: Boolean?,
): List<MissingDashPayKeys> = listOfNotNull(
    MissingDashPayKeys.CLASSICAL.takeIf { needsClassicalKeys == true },
    MissingDashPayKeys.KEY_EXCHANGE.takeIf { needsKeyExchangeKeys == true },
)

/**
 * The additions of keys running or failed, by identity (its id in hex), kept
 * while the tab shows another identity: one update runs at a time for each.
 */
internal class DashPayKeyAdditions {
    private var running by mutableStateOf(emptyMap<String, MissingDashPayKeys>())
    private var errors by mutableStateOf(emptyMap<Pair<String, MissingDashPayKeys>, String>())

    /** How many additions succeeded: after each one the wallet is asked again. */
    var completed by mutableIntStateOf(0)
        private set

    /** The kind being added to [identity] now, or null. */
    fun running(identity: String): MissingDashPayKeys? = running[identity]

    /** Why the last addition of [keys] to [identity] failed, or null. */
    fun error(identity: String, keys: MissingDashPayKeys): String? = errors[identity to keys]

    /** Starts adding [keys] to [identity]; false while an update for it runs. */
    fun start(identity: String, keys: MissingDashPayKeys): Boolean {
        if (identity in running) return false
        running = running + (identity to keys)
        errors = errors - (identity to keys)
        return true
    }

    /** Ends the addition of [keys] to [identity], with why it failed if it did. */
    fun finish(identity: String, keys: MissingDashPayKeys, succeeded: Boolean, error: String? = null) {
        running = running - identity
        if (succeeded) completed++
        if (error != null) errors = errors + ((identity to keys) to error)
    }
}

/**
 * Offers to add each kind of keys [identityId] lacks for contact requests
 * ([missingDashPayKeysToOffer]), shown only once the wallet said it lacks them
 * (`IdentityRegistration.identityNeedsClassicalDashPayKeys`,
 * `IdentityRegistration.identityNeedsKeyExchangeKeys`). One update runs at a
 * time: Rust picks both kinds' key ids after the identity's highest, so two at
 * once would take the same ones. After one kind is added it asks for both
 * again. A failed read shows nothing; the next visit to the tab asks again.
 * ← Swift `DashPayKeysCard`.
 */
@Composable
fun MissingDashPayKeysCards(
    manager: PlatformWalletManager,
    wallet: ManagedPlatformWallet,
    identityId: ByteArray,
    walletStorage: WalletStorage,
) {
    val scope = rememberCoroutineScope()
    val identityHex = identityId.toHex()
    var offered by remember(manager, wallet, identityHex) { mutableStateOf(emptyList<MissingDashPayKeys>()) }
    // Not keyed by the identity: an update goes on while another one is shown.
    val additions = remember(manager) { DashPayKeyAdditions() }

    LaunchedEffect(manager, wallet, identityHex, additions.completed) {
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

    fun add(missing: MissingDashPayKeys) {
        if (!additions.start(identityHex, missing)) return
        scope.launch {
            var succeeded = false
            var error: String? = null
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
                offered = offered - missing
                succeeded = true
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                error = e.message ?: "The keys could not be added"
            } finally {
                additions.finish(identityHex, missing, succeeded, error)
            }
        }
    }

    offered.forEach { missing ->
        MissingDashPayKeysCard(
            missing = missing,
            error = additions.error(identityHex, missing),
            isAdding = additions.running(identityHex) == missing,
            canAdd = additions.running(identityHex) == null,
            onAdd = { add(missing) },
        )
    }
}

/** The card of one kind of keys. */
@Composable
private fun MissingDashPayKeysCard(
    missing: MissingDashPayKeys,
    error: String?,
    isAdding: Boolean,
    canAdd: Boolean,
    onAdd: () -> Unit,
) {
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
                Button(
                    onClick = onAdd,
                    enabled = canAdd,
                    modifier = Modifier.testTag("${missing.testTag}.add"),
                ) {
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
