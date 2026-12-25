package org.dashfoundation.example.ui.dashpay

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.tokens.InvitationAmountCheck
import org.dashfoundation.dashsdk.tokens.InvitationPreview
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.services.NewIdentityKeyStore
import org.dashfoundation.example.ui.components.EmissionKey
import org.dashfoundation.example.ui.components.collectEachAsStateWithLifecycle
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.toHex

/**
 * Claim-invitation sheet — port of `ClaimInvitationSheet.swift`. Paste (or
 * deep-link-seed) a `dashpay://invite` link, preview it off-chain
 * ([InvitationPreview] — the only gate is structural validity; the legacy link
 * doesn't carry the amount, so the sheet asks the network for it and only warns
 * when Rust says it may be too small), then register a
 * brand-new identity for the invitee funded by the imported voucher — the
 * fresh-onboarding path: works with **no** pre-existing identity and no L1
 * Dash on this side.
 *
 * Claim wallet selection pins the iOS rule: the active identity's wallet,
 * else the first loaded wallet (a fresh invitee has no identity yet).
 * The wallet provisions the new identity
 * (`IdentityRegistration.provisionNewIdentity`): it picks the next free
 * identity slot and holds it, and decides the keys, the set for the
 * network's protocol version plus, where the network takes it (no key
 * exchange contract, below protocol version 16), the classical DashPay
 * ENCRYPTION/DECRYPTION pair at the next two key ids, so the new identity can
 * send contact requests immediately. From protocol version 16 the own keys
 * already include the two keys for key exchanges and no pair is added. On
 * success, a link that carried a `du` username prompts "Add <username>?":
 * confirm resolves the inviter via DPNS, checks `Dashpay.contactRequestRoute`
 * and sends through a key exchange (paid from shielded funds) or through the
 * classical contact request send.
 *
 * The URI is a bearer credential; it is never logged. The claim runs in
 * the application scope (dismissal-safe); back/dismiss is gated while
 * claiming, and [org.dashfoundation.example.state.AppUiState.invitationClaimInFlight]
 * defers any second deep link until this one resolves.
 */
@Composable
fun ClaimInvitationSheet(
    initialUri: String? = null,
    preferredWalletIdHex: String? = null,
    onScanRequest: (() -> Unit)? = null,
    onClaimStarted: () -> Unit = {},
    onClose: () -> Unit,
) {
    val container = LocalAppContainer.current
    val appState = LocalAppState.current
    val appUiState = container.appUiState
    val network by appState.currentNetwork.collectAsStateWithLifecycle()
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val walletsMap by remember(manager) {
        manager?.wallets ?: kotlinx.coroutines.flow.MutableStateFlow(
            emptyMap<String, org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet>(),
        )
    }.collectAsStateWithLifecycle()
    val walletOwned by remember(network) {
        container.database.identityDao().observeWalletOwnedByNetwork(network.ffiValue)
    }.collectEachAsStateWithLifecycle(emptyList())

    var uriText by remember { mutableStateOf(initialUri.orEmpty()) }
    var preview by remember { mutableStateOf(InvitationPreview.INVALID) }
    // The exact URI the displayed preview was parsed from. The submit gate
    // and claim() both key off THIS, never off the live field text — edits
    // after a valid parse would otherwise leave a stale-valid preview
    // enabling a claim of the newly typed, unvalidated URI.
    var previewedUri by remember { mutableStateOf<String?>(null) }
    var isClaiming by remember { mutableStateOf(false) }
    // The contact request to the inviter is being sent, after the claim.
    var isAdding by remember { mutableStateOf(false) }
    val isBusy = isClaiming || isAdding
    var errorMessage by remember { mutableStateOf<String?>(null) }
    // Post-claim "Add <username>?" prompt payload: (username, new identity id,
    // how the request goes out, null when that could not be read).
    var contactPrompt by remember {
        mutableStateOf<Triple<String, ByteArray, Dashpay.ContactRequestRoute?>?>(null)
    }

    // Claim wallet: the DashPay tab's ACTIVE identity's wallet (passed by
    // the host — the user's actual selection, matching iOS), else the first
    // wallet-owned identity's wallet, else the first loaded wallet — a
    // fresh invitee with no identity can still claim.
    val claimWallet = remember(EmissionKey(walletOwned), walletsMap, preferredWalletIdHex) {
        preferredWalletIdHex?.let { walletsMap[it] }
            ?: walletOwned.firstOrNull {
                it.walletId != null && walletsMap.containsKey(it.walletId!!.toHex())
            }?.walletId?.let { walletsMap[it.toHex()] }
            ?: walletsMap.values.firstOrNull()
    }

    // Keyed on claimWallet too: a deep-link-seeded sheet can compose before
    // the wallet flows emit, and the preview must re-parse once one exists.
    LaunchedEffect(uriText, claimWallet) {
        val trimmed = uriText.trim()
        val parsed = if (trimmed.isEmpty()) {
            InvitationPreview.INVALID
        } else {
            claimWallet?.dashpay?.let { runCatching { it.parseInvitation(trimmed) }.getOrNull() }
                ?: InvitationPreview.INVALID
        }
        preview = parsed
        previewedUri = trimmed.takeIf { parsed.structurallyValid }
    }

    // Shown only: no answer here ever stops a claim.
    var amount by remember { mutableStateOf<InvitationAmount>(InvitationAmount.Loading) }
    LaunchedEffect(previewedUri, claimWallet) {
        amount = InvitationAmount.Loading
        val uri = previewedUri ?: return@LaunchedEffect
        val dashpay = claimWallet?.dashpay ?: return@LaunchedEffect
        amount = try {
            val duffs = dashpay.invitationClaimStatusForThisWallet(uri).amountDuffs
            val check = try {
                dashpay.invitationAmountCheck(duffs)
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                null
            }
            InvitationAmount.Known(duffs, check)
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            InvitationAmount.Unavailable
        }
    }

    val canClaim = !isBusy && claimWallet != null &&
        previewedUri != null && previewedUri == uriText.trim()

    fun claim() {
        if (!canClaim || isClaiming) return
        val wallet = claimWallet ?: return
        val mgr = manager ?: return
        // Submit only the URI the displayed preview validated.
        val uri = previewedUri ?: return
        isClaiming = true
        appUiState.invitationClaimInFlight.value = true
        // The claim owns the URI from here — release the parked copy.
        onClaimStarted()
        errorMessage = null
        container.applicationScope.launch {
            try {
                val newIdentityId = withContext(NonCancellable) {
                    // The wallet picks the slot (one past every identity it
                    // stores, every unconsumed registration lock it tracks and
                    // every slot an earlier provisioning holds) and decides
                    // the full fresh-registration set: the own keys for the
                    // network's protocol version, then the classical DashPay
                    // enc/dec pair where the network takes it. Every key is
                    // pre-persisted before the broadcast, and the rows are
                    // registered as they come.
                    val keySet = mgr.identityRegistration.provisionNewIdentity(
                        walletHandle = wallet.handle,
                        mnemonicResolverHandle = mgr.mnemonicResolverHandle,
                        withClassicalDashPayKeys = true,
                    ).use { provisioned ->
                        // A failed store gives the slot back: nothing
                        // registers there. Otherwise the claim runs next and
                        // ends the hold itself when nothing is sent.
                        NewIdentityKeyStore.storeProvisioned(
                            keys = provisioned,
                            walletId = wallet.walletId,
                            persister = { keyHex, priv, owner ->
                                container.walletStorage.storePrivateKey(
                                    keyHex, priv, ownerWalletId = owner,
                                )
                            },
                            releaseSlot = { slot ->
                                mgr.identityRegistration.releaseProvisionedIdentitySlot(wallet.handle, slot)
                            },
                        )
                    }
                    try {
                        mgr.identityRegistration.claimInvitation(
                            walletHandle = wallet.handle,
                            uri = uri,
                            identityIndex = keySet.identityIndex,
                            keys = keySet,
                            signerHandle = mgr.signerHandle,
                        )
                    } catch (e: DashSdkError.PlatformWallet.InvitationClaimedByThisWallet) {
                        // The invitation's identity is this wallet's. When the
                        // wallet already lists it, the claim continues with it;
                        // otherwise the outer handler points to a rescan.
                        val claimedId = Base58.decodeIdentifier(e.identityId) ?: throw e
                        walletOwned.firstOrNull {
                            it.walletId?.contentEquals(wallet.walletId) == true &&
                                it.identityId.contentEquals(claimedId)
                        }?.identityId ?: throw e
                    }
                }
                val username = preview.inviterUsername
                if (username != null) {
                    // A route that cannot be read is read again on Add.
                    val route = try {
                        wallet.dashpay.contactRequestRoute(newIdentityId)
                    } catch (e: CancellationException) {
                        throw e
                    } catch (_: Exception) {
                        null
                    }
                    if (route == Dashpay.ContactRequestRoute.KEY_EXCHANGE_KEYS_MISSING) {
                        errorMessage = "Identity claimed. " +
                            ContactRequestSubmissionOutcome.KEY_EXCHANGE_KEYS_MISSING_MESSAGE
                    } else {
                        contactPrompt = Triple(username, newIdentityId, route)
                    }
                } else {
                    onClose()
                }
            } catch (t: Throwable) {
                errorMessage = when (t) {
                    is DashSdkError.PlatformWallet.InvitationClaimedByThisWallet ->
                        "This invitation already created identity ${t.identityId} in this wallet. " +
                            "Run Search Wallets for Identities to load it."
                    is DashSdkError.PlatformWallet.InvitationVoucherTooSmall ->
                        invitationTooSmallMessage(t.amountDuffs.toLong(), t.requiredDuffs.toLong())
                    else -> t.message ?: "Claiming the invitation failed."
                }
            } finally {
                isClaiming = false
                appUiState.invitationClaimInFlight.value = false
            }
        }
    }

    fun sendContact(username: String, newIdentityId: ByteArray) {
        val wallet = claimWallet ?: return
        val mgr = manager ?: return
        // The sheet stays until this ends: only the sheet can say how it ended.
        isAdding = true
        appUiState.invitationClaimInFlight.value = true
        container.applicationScope.launch {
            var route: Dashpay.ContactRequestRoute? = null
            try {
                // The link carries the inviter's username, not their identity
                // id. ← Swift `ClaimInvitationSheet.sendContact`.
                val inviterId = wallet.dashpay.resolveDpnsName(username)
                if (inviterId == null) {
                    errorMessage = "Identity claimed, but $username couldn't be found to add."
                    return@launch
                }
                val resolvedRoute = wallet.dashpay.contactRequestRoute(newIdentityId, inviterId)
                route = resolvedRoute
                when (resolvedRoute) {
                    Dashpay.ContactRequestRoute.CLASSICAL -> {
                        wallet.dashpay.sendContactRequest(
                            senderIdentityId = newIdentityId,
                            recipientIdentityId = inviterId,
                            signerHandle = mgr.signerHandle,
                            coreSignerHandle = mgr.mnemonicResolverHandle,
                        ).close()
                    }
                    Dashpay.ContactRequestRoute.KEY_EXCHANGE -> {
                        mgr.sendKeyExchangeContactRequest(
                            walletId = wallet.walletId,
                            senderIdentityId = newIdentityId,
                            recipientIdentityId = inviterId,
                        ).close()
                    }
                    Dashpay.ContactRequestRoute.KEY_EXCHANGE_KEYS_MISSING -> {
                        errorMessage = "Identity claimed. " +
                            ContactRequestSubmissionOutcome.KEY_EXCHANGE_KEYS_MISSING_MESSAGE
                        return@launch
                    }
                }
                onClose()
            } catch (t: Throwable) {
                if (t is CancellationException) throw t
                // One that may have gone through (18, 20), or that the wallet
                // refused while an earlier one awaits its outcome (76) or is
                // pending (71, 124), is not a failure to retry.
                // ← Swift `ClaimInvitationSheet.sendContact`.
                errorMessage = "Identity claimed. " + when (val outcome = ContactRequestSubmissionOutcome.of(t)) {
                    ContactRequestSubmissionOutcome.MayHaveGoneThrough -> {
                        kickDashPaySync(container.applicationScope, mgr)
                        if (route == Dashpay.ContactRequestRoute.KEY_EXCHANGE) {
                            ContactRequestSubmissionOutcome.PRIVATE_MAY_HAVE_GONE_THROUGH_MESSAGE
                        } else {
                            ContactRequestSubmissionOutcome.PUBLIC_REQUEST_UNCONFIRMED_MESSAGE
                        }
                    }
                    ContactRequestSubmissionOutcome.PublicRequestUnconfirmed -> {
                        kickDashPaySync(container.applicationScope, mgr)
                        ContactRequestSubmissionOutcome.PUBLIC_REQUEST_UNCONFIRMED_MESSAGE
                    }
                    ContactRequestSubmissionOutcome.PrivateRequestPending ->
                        ContactRequestSubmissionOutcome.PRIVATE_REQUEST_PENDING_MESSAGE
                    ContactRequestSubmissionOutcome.KeyExchangePending ->
                        ContactRequestSubmissionOutcome.KEY_EXCHANGE_PENDING_MESSAGE
                    ContactRequestSubmissionOutcome.PrivatePaymentsNotRestored ->
                        ContactRequestSubmissionOutcome.SETTING_UP_PRIVATE_PAYMENTS_MESSAGE
                    ContactRequestSubmissionOutcome.PrivateStoreNotRead ->
                        ContactRequestSubmissionOutcome.PRIVATE_STORE_NOT_READ_MESSAGE
                    is ContactRequestSubmissionOutcome.Failed ->
                        outcome.message
                }
            } finally {
                isAdding = false
                appUiState.invitationClaimInFlight.value = false
            }
        }
    }

    Column(
        modifier = Modifier.fillMaxWidth().padding(16.dp).testTag("dashpay.invite.claim"),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Text("Claim Invitation", style = MaterialTheme.typography.titleLarge)
        Text("Paste an invitation link", style = MaterialTheme.typography.labelLarge)
        Text(
            "From a friend's “Invite a friend”. It funds a brand-new " +
                "identity for you.",
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        OutlinedTextField(
            value = uriText,
            onValueChange = { uriText = it },
            label = { Text("dashpay://invite…") },
            enabled = !isBusy,
            singleLine = true,
            modifier = Modifier.fillMaxWidth().testTag("dashpay.invite.claim.uriField"),
        )
        if (onScanRequest != null) {
            TextButton(
                onClick = { if (!isBusy) onScanRequest() },
                enabled = !isBusy,
                modifier = Modifier.fillMaxWidth().testTag("dashpay.invite.claim.scan"),
            ) { Text("Scan QR code") }
        }
        if (uriText.isNotBlank()) {
            if (preview.structurallyValid) {
                Text(
                    "Amount: ${invitationAmountText(amount)}",
                    modifier = Modifier.testTag("dashpay.invite.claim.amount"),
                )
                invitationAmountWarning(amount)?.let {
                    Text(
                        it,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.error,
                        modifier = Modifier.testTag("dashpay.invite.claim.amountWarning"),
                    )
                }
                preview.inviterUsername?.let { Text("From: $it") }
                if (!preview.isInstant) {
                    Text(
                        "ChainLock invitation (no InstantSend lock in the link).",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            } else {
                Text("Invalid invitation link.", color = MaterialTheme.colorScheme.error)
            }
        }
        if (claimWallet == null) {
            Text(
                "Create a wallet to claim this invitation.",
                color = MaterialTheme.colorScheme.error,
            )
        }
        errorMessage?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        Button(
            onClick = { claim() },
            enabled = canClaim,
            modifier = Modifier.fillMaxWidth().testTag("dashpay.invite.claim.submit"),
        ) {
            if (isClaiming) {
                CircularProgressIndicator(Modifier.size(18.dp))
                Text("  Claiming…")
            } else if (isAdding) {
                CircularProgressIndicator(Modifier.size(18.dp))
                Text("  Sending the contact request…")
            } else {
                Text("Claim")
            }
        }
        TextButton(
            onClick = { if (!isBusy) onClose() },
            enabled = !isBusy,
            modifier = Modifier.fillMaxWidth(),
        ) { Text("Cancel") }
    }

    contactPrompt?.let { (username, newIdentityId, route) ->
        AlertDialog(
            onDismissRequest = { /* explicit choice required */ },
            title = { Text("Add $username?") },
            text = {
                Text(
                    "Send a contact request to the person who invited you." +
                        when (route) {
                            Dashpay.ContactRequestRoute.CLASSICAL -> ""
                            null -> " It may be paid from your shielded balance."
                            else -> " It is private and paid from your shielded balance."
                        },
                )
            },
            confirmButton = {
                TextButton(onClick = {
                    contactPrompt = null
                    sendContact(username, newIdentityId)
                }) { Text("Add") }
            },
            dismissButton = {
                TextButton(onClick = {
                    contactPrompt = null
                    onClose()
                }) { Text("Not now") }
            },
        )
    }
}

/** What the network said about the pasted invitation's amount. */
internal sealed interface InvitationAmount {
    /** Not asked, or not answered yet. */
    data object Loading : InvitationAmount

    /** The voucher's amount, and Rust's [check] of it (null when it could not be made). */
    data class Known(val duffs: Long, val check: InvitationAmountCheck?) : InvitationAmount

    /** The amount could not be read. */
    data object Unavailable : InvitationAmount
}

/** The amount row's value. */
internal fun invitationAmountText(amount: InvitationAmount): String = when (amount) {
    InvitationAmount.Loading -> "asking the network…"
    is InvitationAmount.Known -> "${bareDash(amount.duffs)} DASH"
    InvitationAmount.Unavailable -> "could not be read"
}

/** The warning for a voucher Rust says may be too small, else null. */
internal fun invitationAmountWarning(amount: InvitationAmount): String? {
    val check = (amount as? InvitationAmount.Known)?.check?.takeIf { it.mayBeTooSmall } ?: return null
    return "This invitation may be too small: creating an identity can take up to " +
        "${bareDash(check.estimatedDuffs)} DASH. You can still try to claim it. If Platform " +
        "refuses because the amount is too small, this attempt will not consume the invitation."
}

/** What to show when Platform refused a claim because the voucher is too small. */
internal fun invitationTooSmallMessage(amountDuffs: Long, requiredDuffs: Long): String =
    "This invitation holds ${bareDash(amountDuffs)} DASH, but a new identity needs " +
        "${bareDash(requiredDuffs)} DASH. This attempt did not consume the invitation. Ask the sender for a larger invitation."
