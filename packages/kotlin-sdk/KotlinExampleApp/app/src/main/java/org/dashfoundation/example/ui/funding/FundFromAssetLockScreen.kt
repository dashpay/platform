package org.dashfoundation.example.ui.funding

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.Checkbox
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import org.dashfoundation.dashsdk.persistence.entities.AssetLockEntity
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.deriveP2pqkhAddresses
import org.dashfoundation.dashsdk.wallet.p2pqkhAddresses
import org.dashfoundation.dashsdk.wallet.p2pqkhAddressesToDerive
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.navigation.AddressFundProgress
import org.dashfoundation.example.services.assetlock.AddressFundFromAssetLockController
import org.dashfoundation.example.services.assetlock.FundingPurpose
import org.dashfoundation.example.services.assetlock.RefundNotStartedException
import org.dashfoundation.example.ui.components.ErrorAlertDialog
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.ui.credits.OwnRecipientActions
import org.dashfoundation.example.ui.credits.OwnRecipientAsking
import org.dashfoundation.example.ui.credits.OwnRecipientState
import org.dashfoundation.example.ui.credits.rememberManagedWalletFor
import org.dashfoundation.example.ui.credits.rememberOwnRecipient
import org.dashfoundation.example.util.OwnFundingRecipient
import org.dashfoundation.example.util.PaymentFailure
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex
import org.dashfoundation.example.util.truncateMiddle

/**
 * Fund a Platform address from an asset lock — port of
 * `FundFromAssetLockPlatformAddressView.swift`. It asks Rust which of the
 * wallet's own addresses the network credits ([OwnFundingTarget]): from
 * protocol version 16 the next unused post-quantum one, below it a fresh
 * unused (zero-balance) P2PKH one. That address is the fee-absorbing
 * remainder recipient of a funding driven through the dismissal-safe
 * [org.dashfoundation.example.services.assetlock.AddressFundFromAssetLockCoordinator],
 * whose body invokes the now-bridged
 * `platform_address_wallet_fund_from_asset_lock_signer_typed`
 * ([ManagedPlatformWallet.fundFromAssetLockToDestinations]) with the manager's
 * platform-address signer + core mnemonic resolver. After start it navigates
 * to the live progress screen.
 *
 * RESUME mode (ADDR-03, ← the Swift view's `resumeFromLock` parameter): when
 * [resumeOutPointHex] is non-null the screen hides the Amount section (the
 * lock + amount were fixed at original build time). The
 * [PendingAssetLocksList] orphan surface opens the screen in this mode. What
 * it then does depends on whom the lock pays:
 *
 * - A lock that records its recipients is a payment to someone else. The
 *   screen shows them and completes the payment through
 *   [ManagedPlatformWallet.resumeFundFromAssetLockToRecordedRecipients]. It
 *   picks no address of this wallet. When the network can no longer make that
 *   payment, the form offers to take the money back instead
 *   ([ManagedPlatformWallet.refundUnpayableExternalFunding]), once the user
 *   confirmed that the payees will not be paid.
 * - Any other lock may still be such a payment, one tracked before recipients
 *   were recorded. Only once the user confirmed it was not does the screen
 *   pick a fresh recipient and route Submit to
 *   [ManagedPlatformWallet.resumeFundFromAssetLockToDestinations], seeded with the parsed
 *   outpoint.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun FundFromAssetLockScreen(
    walletIdHex: String,
    navController: NavHostController,
    resumeOutPointHex: String? = null,
) {
    // A new lock can also pay someone else's address, which has a form of its own.
    var paysOther by rememberSaveable { mutableStateOf(false) }
    if (paysOther && resumeOutPointHex == null) {
        FundExternalAddressScreen(walletIdHex, navController, onPayOwn = { paysOther = false })
        return
    }
    val walletId = remember(walletIdHex) { walletIdHex.hexToBytes() }
    val container = LocalAppContainer.current
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val wallet = rememberManagedWalletFor(walletId)
    val isResume = resumeOutPointHex != null

    // An attempt of this session to complete the payment to someone else that
    // the lock records, or to take it back. While it runs, and when its
    // outcome is unknown, the payment may not run again.
    val fundings by container.addressFundCoordinator.controllers.collectAsStateWithLifecycle()
    val recordedAttempt = remember(fundings, resumeOutPointHex) {
        resumeOutPointHex?.let { container.addressFundCoordinator.recordedPayment(walletId, it) }
    }
    val recordedPhase = recordedAttempt?.phase?.collectAsStateWithLifecycle()?.value

    // In resume mode, load the tracked lock so we can show its amount +
    // status. The row is keyed by `outPointHex` (primary key); a null result
    // means the lock was swept between opening the list and this screen. Read
    // again when an attempt changes its phase: a completed one consumed it.
    val resumeLock by produceState<AssetLockEntity?>(initialValue = null, resumeOutPointHex, recordedPhase) {
        value = resumeOutPointHex?.let {
            container.database.assetLockDao().getByOutPointHex(it)
        }
    }
    val network by container.appState.currentNetwork.collectAsStateWithLifecycle()

    // A payment to someone else: read whom the lock pays before it can be
    // completed. The read waits for the wallet and runs again on Retry.
    val isRecordedPayment = resumeLock?.paysRecordedRecipients == true
    var recordedPayees by remember(resumeOutPointHex) {
        mutableStateOf<RecordedPayeesLoad>(RecordedPayeesLoad.WaitingForWallet)
    }
    var payeesAttempt by remember(resumeOutPointHex) { mutableIntStateOf(0) }
    LaunchedEffect(isRecordedPayment, wallet, payeesAttempt) {
        if (!isRecordedPayment || resumeOutPointHex == null) return@LaunchedEffect
        if (wallet != null) recordedPayees = RecordedPayeesLoad.Loading
        recordedPayees = readRecordedPayees(
            resumeOutPointHex,
            wallet?.let { it::assetLockPlatformAddressRecipients },
        )
    }

    // Whether that payment can still be made, asked once its payees are shown.
    val payeesLoaded = recordedPayees is RecordedPayeesLoad.Loaded
    val isOpenPayment = isRecordedPayment && resumeLock?.isVisibleAsResumable == true
    var paymentCheck by remember(resumeOutPointHex) { mutableStateOf<PaymentCheck>(PaymentCheck.Checking) }
    var checkAttempt by remember(resumeOutPointHex) { mutableIntStateOf(0) }
    LaunchedEffect(isOpenPayment, payeesLoaded, wallet, checkAttempt) {
        if (!isOpenPayment || !payeesLoaded || resumeOutPointHex == null || wallet == null) return@LaunchedEffect
        paymentCheck = PaymentCheck.Checking
        paymentCheck = checkRecordedPayment(resumeOutPointHex, wallet::externalFundingIsUnpayable)
    }
    val offersRefund = offersRefund(
        resumeLock, recordedPayees, paymentCheck, recordedAttempt?.purpose, recordedPhase,
    )
    // Not saved: each opened form asks again.
    var refundConfirmation by remember(resumeOutPointHex) { mutableStateOf<RefundConfirmation?>(null) }

    // The lock the user confirmed was not a payment to someone else. Not
    // saved: each opened form asks again (← Swift `confirmedOwnOutPoint`).
    var confirmedOwnOutPoint by remember(resumeOutPointHex) { mutableStateOf<String?>(null) }

    // The address of this wallet to credit. Crediting an orphan lock to this
    // wallet reuses the exact same recipient logic; a payment to someone else
    // uses none of it.
    val platformAddresses by container.database.platformAddressDao()
        .observeByWallet(walletId)
        .collectAsStateWithLifecycle(initialValue = emptyList())
    val lockToConfirm = resumeLock?.takeUnless { it.paysRecordedRecipients }
    // Never for a lock that pays, or may pay, someone else.
    val creditsThisWallet = !isResume || lockToConfirm?.allowsOwnedResume(confirmedOwnOutPoint) == true
    val ownRecipient = rememberOwnRecipient(walletId, enabled = creditsThisWallet)
    val recipient = remember(ownRecipient.recipient, platformAddresses) {
        OwnFundingTarget.of(ownRecipient.recipient, platformAddresses)
    }

    var amountText by rememberSaveable { mutableStateOf("") }
    var error by remember { mutableStateOf<String?>(null) }

    val amount = amountText.toLongOrNull()
    val canSubmit = wallet != null && manager != null && if (offersRefund) {
        canSubmitRefund(resumeLock, recordedPayees, refundConfirmation, recordedPhase)
    } else {
        canSubmitFunding(
            isResume = isResume,
            lock = resumeLock,
            payees = recordedPayees,
            confirmedOutPointHex = confirmedOwnOutPoint,
            hasOwnAddress = recipient != null,
            amountDuffs = amount,
            recordedPhase = recordedPhase,
        )
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = {
                    Text(
                        when {
                            offersRefund -> "Take Back Payment"
                            resumeLock?.isRefunded == true -> "Payment Taken Back"
                            isRecordedPayment -> "Complete External Payment"
                            isResume -> "Resume Asset Lock"
                            else -> "Fund from Asset Lock"
                        },
                    )
                },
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
            FormSection(title = "Wallet") {
                Text(
                    walletIdHex.take(16) + "…",
                    style = MaterialTheme.typography.bodyMedium,
                )
            }

            if (!isResume) FundingModeSection(paysOther = false, enabled = true) { paysOther = it }

            if (isResume) {
                // Read-only summary of the lock being resumed — replaces the
                // Amount section (the locked amount is fixed by the original
                // build). ← Swift `resumeFromAssetLockSection`.
                FormSection(title = "Resuming") {
                    val lock = resumeLock
                    if (lock == null) {
                        Text(
                            "This asset lock is no longer tracked. Return to the " +
                                "Pending Platform Top Ups list.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.error,
                            modifier = Modifier.testTag("fundFromAssetLock.resume.missing"),
                        )
                    } else {
                        Text(
                            "Asset Lock ${lock.shortOutPointDisplay}",
                            style = MaterialTheme.typography.bodyMedium,
                            modifier = Modifier.testTag("fundFromAssetLock.resume.outpoint"),
                        )
                        Text(
                            "${lock.amountDuffs} duffs · ${lock.statusLabel}",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                        Text(
                            when {
                                lock.canFundIdentity ->
                                    "The asset lock already reached a usable proof state."
                                lock.statusRaw == 0 ->
                                    "The asset lock may not have been sent yet. Resuming sends the " +
                                        "same transaction again, then waits for finality."
                                lock.isVisibleAsResumable ->
                                    "The asset lock is broadcast and still awaiting InstantSend / " +
                                        "ChainLock finality. Resuming waits for finality first."
                                lock.isRefunded ->
                                    "The payment could not be made and was taken back: the money was " +
                                        "returned to this wallet."
                                else -> "This asset lock is already used, so there is nothing to resume."
                            },
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }

            if (isRecordedPayment) {
                RecordedPayeesSection(
                    recordedPayees,
                    payeesIntro(resumeLock, offersRefund),
                    network,
                    onRetry = { payeesAttempt++ },
                )
                val check = paymentCheck
                if (offersRefund) {
                    val mayRefund = recordedPhase?.permitsSubmit(resuming = null, FundingPurpose.Refund) != false
                    if (!mayRefund) CompletionHeldNote(recordedAttempt?.purpose, recordedPhase)
                    RefundSection(
                        lastFailure = (recordedPhase as? AddressFundFromAssetLockController.Phase.Failed)
                            ?.refund?.message,
                        confirmed = refundConfirmation?.covers(resumeLock?.outPointHex, recordedPayees) == true,
                        enabled = mayRefund,
                        onConfirmedChange = { confirmed ->
                            val shown = recordedPayees as? RecordedPayeesLoad.Loaded
                            val lock = resumeLock
                            refundConfirmation = if (confirmed && shown != null && lock != null) {
                                RefundConfirmation(lock.outPointHex, shown.payees)
                            } else {
                                null
                            }
                        },
                    )
                } else {
                    if (!permitsCompletion(resumeLock?.outPointHex, recordedPhase)) {
                        CompletionHeldNote(recordedAttempt?.purpose, recordedPhase)
                    }
                    if (isOpenPayment && check is PaymentCheck.Failed) {
                        PaymentCheckFailedSection(check.message, onRetry = { checkAttempt++ })
                    }
                }
            } else if (lockToConfirm != null) {
                UnknownPayeeSection(
                    confirmed = lockToConfirm.allowsOwnedResume(confirmedOwnOutPoint),
                    onConfirmedChange = { confirmed ->
                        confirmedOwnOutPoint = lockToConfirm.outPointHex.takeIf { confirmed }
                    },
                )
            }

            if (creditsThisWallet) OwnTargetSection(recipient, ownRecipient)

            if (!isResume) {
                FormSection(title = "Amount") {
                    Text(
                        "Builds an asset-lock transaction from the wallet's Core " +
                            "balance and credits a Platform address once the lock proves.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    OutlinedTextField(
                        value = amountText,
                        onValueChange = { amountText = it.filter(Char::isDigit) },
                        label = { Text("Amount (duffs)") },
                        singleLine = true,
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                        modifier = Modifier.fillMaxWidth().testTag("fundFromAssetLock.amount"),
                    )
                }
            }

            // Nothing is left to do with a payment that was taken back.
            if (resumeLock?.isRefunded != true) SubmitButton(
                text = when {
                    offersRefund -> "Take Back the Money"
                    isRecordedPayment -> "Complete External Payment"
                    isResume -> "Resume Top Up"
                    else -> "Fund Platform Address"
                },
                isLoading = false,
                enabled = canSubmit,
                modifier = Modifier.fillMaxWidth().testTag(
                    if (offersRefund) "fundFromAssetLock.refund.submit" else "fundFromAssetLock.submit",
                ),
            ) {
                val mgr = manager ?: return@SubmitButton
                val w = wallet ?: return@SubmitButton
                val resumed = resumeLock?.let { lock ->
                    val parsed = parseOutPoint(lock.outPointHex)
                    if (parsed == null) {
                        error = "Could not parse asset lock outpoint: ${lock.outPointHex}"
                        return@SubmitButton
                    }
                    parsed
                }
                if (isRecordedPayment) {
                    // Before anything below picks an address of this wallet:
                    // the SDK reads the payees shown above from the lock.
                    val (txid, vout) = resumed ?: return@SubmitButton
                    val lock = PaymentFailure.outPoint(txid, vout)
                    if (offersRefund) {
                        val confirmation = refundConfirmation ?: return@SubmitButton
                        container.addressFundCoordinator.refundRecordedPayment(walletId, lock) {
                            // Looked up on every run: Try Again can come after
                            // the manager was replaced.
                            val loaded = container.walletManagerStore.activeManager.value
                            val own = loaded?.wallet(walletId)
                                ?: throw RefundNotStartedException("The wallet is not loaded.")
                            refundConfirmedPayment(
                                confirmation,
                                missingAddresses = { own.p2pqkhAddressesToDerive() },
                                deriveAddresses = { own.deriveP2pqkhAddresses(loaded.mnemonicResolverHandle) },
                            ) { payees ->
                                own.refundUnpayableExternalFunding(
                                    outPointTxid = txid,
                                    outPointVout = vout,
                                    confirmedRecipients = payees,
                                    signerHandle = loaded.signerHandle,
                                    coreSignerHandle = loaded.mnemonicResolverHandle,
                                )
                            }
                        }
                        navController.navigate(
                            AddressFundProgress(
                                walletIdHex,
                                recordedLockOutPointHex = lock.outPointHex,
                                isRefund = true,
                            ),
                        )
                        return@SubmitButton
                    }
                    container.addressFundCoordinator.completeRecordedPayment(walletId, lock) {
                        w.resumeFundFromAssetLockToRecordedRecipients(
                            outPointTxid = txid,
                            outPointVout = vout,
                            signerHandle = mgr.signerHandle,
                            coreSignerHandle = mgr.mnemonicResolverHandle,
                        )
                    }
                    navController.navigate(
                        AddressFundProgress(walletIdHex, recordedLockOutPointHex = lock.outPointHex),
                    )
                    return@SubmitButton
                }
                val rcpt = recipient ?: return@SubmitButton
                val recipientHash = rcpt.hash
                val platformAccountIndex = rcpt.accountIndex
                val recipientType = rcpt.type

                if (isResume) {
                    val (txid, vout) = resumed ?: return@SubmitButton

                    container.addressFundCoordinator.startFunding(
                        walletId = walletId,
                        platformAccountIndex = platformAccountIndex,
                        recipientHash = recipientHash,
                        recipientType = recipientType,
                        // Names the lock this body resumes, so a slot whose
                        // failure holds that lock may restart through it.
                        resuming = PaymentFailure.outPoint(txid, vout),
                    ) {
                        val updates = w.resumeFundFromAssetLockToDestinations(
                            outPointTxid = txid,
                            outPointVout = vout,
                            platformAccountIndex = platformAccountIndex,
                            destinations = rcpt.fundings,
                            signerHandle = mgr.signerHandle,
                            coreSignerHandle = mgr.mnemonicResolverHandle,
                        )
                        rcpt.balanceAfter(updates) { w.p2pqkhAddresses() }
                    }
                } else {
                    val amt = amount ?: return@SubmitButton
                    container.addressFundCoordinator.startFunding(
                        walletId = walletId,
                        platformAccountIndex = platformAccountIndex,
                        recipientHash = recipientHash,
                        recipientType = recipientType,
                    ) {
                        // Single remainder recipient (credits = null) absorbs the
                        // whole asset-lock value, matching Swift's submit body.
                        val updates = w.fundFromAssetLockToDestinations(
                            amountDuffs = amt,
                            fundingAccountIndex = 0,
                            platformAccountIndex = platformAccountIndex,
                            destinations = rcpt.fundings,
                            signerHandle = mgr.signerHandle,
                            coreSignerHandle = mgr.mnemonicResolverHandle,
                        )
                        rcpt.balanceAfter(updates) { w.p2pqkhAddresses() }
                    }
                }

                navController.navigate(
                    AddressFundProgress(
                        walletIdHex = walletIdHex,
                        platformAccountIndex = platformAccountIndex,
                        recipientHashHex = recipientHash.toHex(),
                    ),
                )
            }
        }
    }

    ErrorAlertDialog(message = error, onDismiss = { error = null })
}

/**
 * The address of this wallet the funding credits, or why there is none.
 * ← Swift `recipientSection`.
 */
@Composable
private fun OwnTargetSection(target: OwnFundingTarget?, ownRecipient: OwnRecipientState) {
    FormSection(title = "Recipient") {
        val answer = ownRecipient.recipient
        if (target != null) {
            val kind = if (target.isPostQuantum) "post-quantum address" else "address"
            Text(
                "Your next unused $kind, account ${target.accountIndex}",
                style = MaterialTheme.typography.bodyMedium,
            )
            Text(
                truncateMiddle(target.text, 18, 10),
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.testTag(
                    if (target.isPostQuantum) {
                        "fundPlatformAddress.postQuantumRecipient"
                    } else {
                        "fundPlatformAddress.recipient"
                    },
                ),
            )
        } else if (answer == OwnFundingRecipient.Asking) {
            OwnRecipientAsking("fundPlatformAddress")
        } else {
            Text(
                (answer as? OwnFundingRecipient.Unavailable)
                    ?.let { "The wallet has no post-quantum Platform address to fund: ${it.message}" }
                    ?: "No unused Platform-payment address available. Sync platform addresses first.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.error,
                modifier = Modifier.testTag("fundPlatformAddress.recipientError"),
            )
            OwnRecipientActions(ownRecipient, "fundPlatformAddress")
        }
    }
}

/**
 * A lock whose row does not say whom it pays. Nothing is credited to this
 * wallet until the user confirms it was not a payment to someone else.
 * ← Swift `unknownPayeeSection`.
 */
@Composable
private fun UnknownPayeeSection(confirmed: Boolean, onConfirmedChange: (Boolean) -> Unit) {
    FormSection(title = "Unknown Recipient") {
        Text(
            "This lock does not record who it pays. It may be a payment to someone else that was " +
                "never completed. Resuming credits the whole lock to an address of this wallet, " +
                "and that payment can then no longer be made.",
            style = MaterialTheme.typography.bodySmall,
        )
        Row(verticalAlignment = Alignment.CenterVertically) {
            Checkbox(
                checked = confirmed,
                onCheckedChange = onConfirmedChange,
                modifier = Modifier.testTag("platformTopUp.resume.confirmOwn"),
            )
            Text(
                "This was not a payment to someone else",
                style = MaterialTheme.typography.bodyMedium,
            )
        }
    }
}

/**
 * Parse a persisted `<txid display hex>:<vout>` outpoint back into the
 * 32-byte WIRE-order (little-endian) txid + vout that
 * [ManagedPlatformWallet.resumeFundFromAssetLock] requires. Inverse of the
 * SDK's `encodeOutPointHex` — the display hex is byte-reversed relative to
 * wire order, so we reverse the decoded 32 bytes. ← Swift `parseOutPoint`
 * (`Data(bytes.reversed())`) and the SDK-internal `decodeOutPointHex`.
 * Returns null on any malformed input.
 */
internal fun parseOutPoint(hex: String): Pair<ByteArray, Int>? {
    val sep = hex.indexOf(':')
    if (sep < 0) return null
    val txidDisplay = hex.substring(0, sep)
    val vout = hex.substring(sep + 1).toUIntOrNull()?.toInt() ?: return null
    if (txidDisplay.length != 64) return null
    val displayBytes = ByteArray(32)
    for (i in 0 until 32) {
        val hi = Character.digit(txidDisplay[i * 2], 16)
        val lo = Character.digit(txidDisplay[i * 2 + 1], 16)
        if (hi < 0 || lo < 0) return null
        displayBytes[i] = ((hi shl 4) or lo).toByte()
    }
    // Reverse display order → wire (little-endian) order for the FFI.
    val txid = ByteArray(32)
    for (i in 0 until 32) txid[i] = displayBytes[31 - i]
    return txid to vout
}
