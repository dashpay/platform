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
import org.dashfoundation.dashsdk.wallet.KeyExchangeRequestIntent
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.services.NewIdentityKeyStore
import org.dashfoundation.example.ui.components.EmissionKey
import org.dashfoundation.example.ui.components.collectEachAsStateWithLifecycle
import org.dashfoundation.example.ui.dashpay.KeyExchangeRequestCoordinator.Key
import org.dashfoundation.example.ui.dashpay.KeyExchangeRequestCoordinator.Kind
import org.dashfoundation.example.ui.dashpay.KeyExchangeRequestCoordinator.Request
import org.dashfoundation.example.ui.shielded.rememberProverReady
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.errorMessageWithCode
import org.dashfoundation.example.util.toHex

/**
 * The "Add <username>?" question after a claim: who the inviter is and how the
 * new identity reaches them, so that it says when the request is paid for.
 */
private class InviterPrompt(
    val username: String,
    val newIdentityId: ByteArray,
    val inviterId: ByteArray,
    val route: Dashpay.ContactRequestRoute,
)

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
 * send contact requests immediately. From protocol version 16
 * the own keys already include the two keys for key exchanges and no pair is
 * added. On success, a link that carried a `du` username resolves the inviter
 * via DPNS, asks Rust how the new identity reaches them
 * ([readContactRequestRoute]) and prompts "Add <username>?", saying when the
 * request is private and paid for. Confirm asks for the route again and sends
 * the request it names. Where the new identity lacks keys for it, the sheet
 * names the card that adds them instead of asking. One through a key exchange
 * runs in [KeyExchangeRequestCoordinator]: should the device turn, which closes
 * the sheet, the DashPay tab says how it ended.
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
    // The contact request to the inviter is being sent, after the claim: an
    // older one here, or the one through a key exchange [submitted].
    var isAddingOlder by remember { mutableStateOf(false) }
    val coordinator = container.keyExchangeRequestCoordinator
    val requests by coordinator.state.collectAsStateWithLifecycle()
    var submitted by remember { mutableStateOf<Key?>(null) }
    val isAdding = isAddingOlder || submitted in requests.running
    val isBusy = isClaiming || isAdding
    var errorMessage by remember { mutableStateOf<String?>(null) }
    var contactPrompt by remember { mutableStateOf<InviterPrompt?>(null) }
    // The request to the inviter may be on its way or paid for, or they have it
    // already: the sheet only offers to close.
    var closingNotice by remember { mutableStateOf<ContactRequestClosingNotice?>(null) }
    val submittedEnd = submitted?.let { requests.ended[it] }
    LaunchedEffect(submittedEnd?.number) {
        val ended = submittedEnd ?: return@LaunchedEffect
        coordinator.told(submitted ?: return@LaunchedEffect)
        closingNotice = ended.end.closingNotice
        when {
            ended.end == KeyExchangeRequestEnd.Sent -> onClose()
            closingNotice == null ->
                errorMessage = ended.end.failure?.let(ContactRequestSubmissionOutcome::afterClaim)
        }
    }
    // The first proof does not wait for the prover's key then.
    rememberProverReady(
        active = container.shieldedService.isAvailable &&
            contactPrompt?.route == Dashpay.ContactRequestRoute.KEY_EXCHANGE,
    )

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

    // Asks whether to add the inviter, once it is known who that is and how they
    // are reached. The identity is claimed by now, so whatever stops this is
    // shown and changes nothing about it. ← Swift `offerContact`.
    suspend fun offerContact(
        username: String,
        newIdentityId: ByteArray,
        wallet: ManagedPlatformWallet,
        mgr: PlatformWalletManager,
    ) {
        try {
            // The link carries the inviter's username, not their identity id.
            val inviterId = wallet.dashpay.resolveDpnsName(username)
            if (inviterId == null) {
                errorMessage = "Identity claimed, but $username couldn't be found to add."
                return
            }
            when (val state = readContactRequestRoute(wallet, mgr, newIdentityId, inviterId)) {
                is ContactRequestRouteState.Failed ->
                    errorMessage = "Identity claimed, but $username can't be added now: ${state.message}"
                is ContactRequestRouteState.Loaded -> {
                    val missing = state.route.missingKeys
                    if (missing == null) {
                        contactPrompt = InviterPrompt(username, newIdentityId, inviterId, state.route)
                    } else {
                        errorMessage = "Identity claimed, but $username can't be added yet. Choose the new " +
                            "identity on the DashPay tab. ${missing.addFirstMessage}"
                    }
                }
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            errorMessage = "Identity claimed, but $username could not be looked up, so no contact request " +
                "was sent. ${errorMessageWithCode(e).orEmpty()}"
        }
    }

    val canClaim = !isBusy && claimWallet != null && closingNotice == null &&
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
                    offerContact(username, newIdentityId, wallet, mgr)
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

    fun sendContact(prompt: InviterPrompt) {
        val wallet = claimWallet ?: return
        val mgr = manager ?: return
        // The sheet stays until this ends, to say how it ended.
        errorMessage = null
        if (prompt.route == Dashpay.ContactRequestRoute.KEY_EXCHANGE) {
            val key = Key(prompt.newIdentityId.toHex(), prompt.inviterId.toHex())
            val hasStarted = coordinator.startThenSync(
                key = key,
                request = Request(Kind.FIRST, prompt.username),
                scope = container.applicationScope,
                manager = mgr,
            ) {
                appUiState.invitationClaimInFlight.value = true
                try {
                    sendThroughKeyExchange(
                        wallet,
                        mgr,
                        prompt.newIdentityId,
                        prompt.inviterId,
                        KeyExchangeRequestIntent.FIRST,
                    )
                } finally {
                    appUiState.invitationClaimInFlight.value = false
                }
            }
            // Another page sends to them already: how that one ends is not this sheet's to tell.
            if (hasStarted) {
                submitted = key
            } else {
                errorMessage = ContactRequestSubmissionOutcome.afterClaim(
                    "One to ${prompt.username} was being sent already, so nothing new was sent.",
                )
            }
            return
        }
        isAddingOlder = true
        appUiState.invitationClaimInFlight.value = true
        container.applicationScope.launch {
            // The route the send takes, once it is one
            var sendingOn: Dashpay.ContactRequestRoute? = null
            try {
                val step = readContactRequestRoute(wallet, mgr, prompt.newIdentityId, prompt.inviterId)
                    .nextStep(agreedTo = prompt.route)
                if (step is ContactRequestStep.Stop) {
                    errorMessage = ContactRequestSubmissionOutcome.afterClaim(step.message)
                    return@launch
                }
                sendingOn = prompt.route
                wallet.dashpay.sendContactRequest(
                    senderIdentityId = prompt.newIdentityId,
                    recipientIdentityId = prompt.inviterId,
                    signerHandle = mgr.signerHandle,
                    coreSignerHandle = mgr.mnemonicResolverHandle,
                ).close()
                onClose()
            } catch (e: CancellationException) {
                throw e
            } catch (t: Throwable) {
                // One that may have gone through (18, 20), is paid for and not
                // read back (71), or that the wallet refused while an earlier
                // one is not settled (71, 76, 124) is not a failure: a sync
                // settles it. ← Swift `ClaimInvitationSheet.sendContact`.
                val outcome = ContactRequestSubmissionOutcome.of(t, sendingOn)
                closingNotice = ContactRequestClosingNotice.after(
                    outcome,
                    t,
                    ContactRequestSubmissionOutcome.PUBLIC_REQUEST_UNCONFIRMED_MESSAGE,
                )
                when (outcome) {
                    ContactRequestSubmissionOutcome.MayHaveGoneThrough,
                    ContactRequestSubmissionOutcome.PaidNotReadBack,
                    -> kickDashPaySync(container.applicationScope, mgr)
                    ContactRequestSubmissionOutcome.PublicRequestUnconfirmed -> {
                        kickDashPaySync(container.applicationScope, mgr)
                        errorMessage = ContactRequestSubmissionOutcome.afterClaim(outcome.text(t))
                    }
                    ContactRequestSubmissionOutcome.PrivateRequestPending,
                    ContactRequestSubmissionOutcome.KeyExchangePending,
                    ContactRequestSubmissionOutcome.PrivatePaymentsNotRestored,
                    ContactRequestSubmissionOutcome.PrivateStoreNotRead,
                    is ContactRequestSubmissionOutcome.Failed,
                    -> errorMessage = ContactRequestSubmissionOutcome.afterClaim(outcome.text(t))
                }
            } finally {
                isAddingOlder = false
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

    closingNotice?.let { notice ->
        AlertDialog(
            onDismissRequest = onClose,
            title = { Text(notice.title) },
            text = { Text("Identity claimed. ${notice.message}") },
            confirmButton = {
                TextButton(
                    onClick = onClose,
                    modifier = Modifier.testTag("dashpay.invite.claim.contactNotice.done"),
                ) { Text("Done") }
            },
        )
    }

    contactPrompt?.let { prompt ->
        AlertDialog(
            onDismissRequest = { /* explicit choice required */ },
            title = { Text("Add ${prompt.username}?") },
            text = {
                Text(
                    listOfNotNull(
                        "Send a contact request to the person who invited you.",
                        prompt.route.note,
                    ).joinToString(" "),
                )
            },
            confirmButton = {
                TextButton(onClick = {
                    contactPrompt = null
                    sendContact(prompt)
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
