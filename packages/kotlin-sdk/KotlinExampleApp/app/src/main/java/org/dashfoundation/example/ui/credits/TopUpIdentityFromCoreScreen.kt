package org.dashfoundation.example.ui.credits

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
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.launch
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.ui.components.ErrorAlertDialog
import org.dashfoundation.example.ui.components.AccessiblePicker
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.components.PaymentHoldSection
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.ui.components.UnfinishedLockWarningSection
import org.dashfoundation.example.util.PaymentFailure
import org.dashfoundation.example.ui.components.collectEachAsStateWithLifecycle
import org.dashfoundation.example.util.formatDuffs
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.AssetLockBuiltOutPoint
import org.dashfoundation.dashsdk.wallet.TrackedAssetLock
import org.dashfoundation.example.services.assetlock.IdentityAssetLockRecovery
import org.dashfoundation.example.services.assetlock.UnfinishedLockRefusal

/**
 * Top up an identity's credit balance by either building a **new Core asset
 * lock** (ID-05) or resuming an existing Rust-tracked type-1/type-2 lock
 * (ID-16) with its exact outpoint — distinct from
 * [TopUpIdentityScreen] (ID-06) which spends already-funded
 * Platform-payment addresses.
 *
 * On submit it draws the asset-lock UTXOs from the wallet's BIP44 standard
 * account 0 (matching `CreateIdentityScreen`'s hardcoded `accountIndex = 0`)
 * and credits the identity through
 * `platform_wallet_top_up_identity_with_funding_signer`
 * ([org.dashfoundation.dashsdk.credits.IdentityCredits.topUpFromCore]). The
 * `IdentityTopUp` transition is signed by the asset lock's Core key via the
 * manager's `MnemonicResolverHandle`, so no identity signer is involved.
 *
 * Amount is entered in **duffs** (Dash * 1e8), matching the create-identity
 * screen's `amountText`.
 *
 * A resume goes through
 * [org.dashfoundation.dashsdk.credits.IdentityCredits.resumeTopUpToRecordedRecipient]
 * (`platform_wallet_resume_identity_top_up_to_recorded_recipient_signer`):
 * the lock pays the identity it is for — a bound lock this identity, an
 * unbound lock the identity its row recorded, possibly someone else's — and
 * never the identity this screen shows by default. Unbound locks recording
 * no identity (flagged `TrackedAssetLock.identityRecipientUnassigned`, or
 * restored as `RECOVERED_FROM_CHAIN`) are listed apart with an "assign
 * identity" action
 * ([org.dashfoundation.dashsdk.credits.IdentityCredits.assignTopUpRecipient]);
 * once assigned they resume like any other (dashpay/platform#5924).
 *
 * A new lock Rust refuses beside an unfinished one of the same identity
 * ([UnfinishedLockRefusal]) shows [UnfinishedLockWarningSection] instead of an
 * error: resume the earlier lock, or pay the refused amount anyway.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun TopUpIdentityFromCoreScreen(identityIdHex: String, navController: NavHostController) {
    val container = LocalAppContainer.current
    val idBytes = remember(identityIdHex) { identityIdHex.hexToBytes() }
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val scope = rememberCoroutineScope()

    val identity by remember(idBytes) {
        container.database.identityDao().observeByIdentityId(idBytes)
    }.collectEachAsStateWithLifecycle(initialValue = null)
    val wallet = rememberManagedWalletFor(identity?.walletId)

    var amountText by rememberSaveable { mutableStateOf("50000000") } // 0.5 DASH in duffs
    var error by remember { mutableStateOf<String?>(null) }
    var isSubmitting by remember { mutableStateOf(false) }
    var newBalance by remember { mutableStateOf<Long?>(null) }
    var mode by rememberSaveable { mutableStateOf(TopUpCoreMode.NEW_LOCK) }
    var recoveryLocks by remember { mutableStateOf(emptyList<TrackedAssetLock>()) }
    var selectedRecoveryLock by remember { mutableStateOf<TrackedAssetLock?>(null) }
    var recoveryLoadError by remember { mutableStateOf<String?>(null) }
    var unassignedLocks by remember { mutableStateOf(emptyList<TrackedAssetLock>()) }
    var selectedUnassignedLock by remember { mutableStateOf<TrackedAssetLock?>(null) }
    var assignIdentityHex by rememberSaveable(identityIdHex) { mutableStateOf(identityIdHex) }
    // True only while the assignment call runs.
    var isAssigning by remember { mutableStateOf(false) }
    var spentRiskAcknowledged by remember { mutableStateOf(false) }
    var paidIdentityHex by remember { mutableStateOf<String?>(null) }
    // Bumped after an assignment so the tracked-lock snapshot is re-read.
    var reloadKey by remember { mutableStateOf(0) }
    // The reload an assignment started when it finished. Until that reload
    // (or a later one) has shown its snapshot, the shown unassigned lock may
    // already be assigned, so assigning stays off. A reload begun earlier
    // (a mode switch while the call ran) does not count.
    var awaitedReloadKey by remember { mutableStateOf<Int?>(null) }
    // The last failed top-up, presented by its payment class: it decides
    // whether anything may be submitted again (a new lock only after a
    // NOT_SENT failure, a resume only of the lock it holds).
    var failure by remember { mutableStateOf<PaymentFailure?>(null) }
    // The last new top-up Rust refused beside unfinished locks, with the
    // amount it asked for. Nothing was sent for it, so it is no failure that
    // holds the form. It stays until the user agreed in its warning or a
    // top-up succeeded: until then only the warning starts a new lock, because
    // the earlier one may settle meanwhile, and Rust would then let a second
    // payment through with no warning.
    var refused by remember { mutableStateOf<RefusedTopUp?>(null) }
    // True while that warning records the user's agreement, which its new lock
    // follows. The funding operation cannot be switched then, nor while a
    // top-up runs: so a resume and an agreement never run side by side, and no
    // recorded agreement is left without its payment.
    var isAgreeing by remember { mutableStateOf(false) }
    // The lock the user chose to resume, in that warning or in the picker: a
    // reload keeps it selected, or selects none when it is gone.
    var lockToResume by remember { mutableStateOf<AssetLockBuiltOutPoint?>(null) }

    LaunchedEffect(manager, wallet, identity?.identityIndex, mode, reloadKey) {
        val loadKey = reloadKey
        recoveryLoadError = null
        val rows = try {
            val mgr = manager
            val currentWallet = wallet
            if (mgr == null || currentWallet == null) emptyList() else {
                mgr.trackedIdentityRecoveryAssetLocks(currentWallet.walletId)
            }
        } catch (e: Exception) {
            recoveryLoadError = e.message ?: "Failed to load tracked identity top-up locks"
            emptyList()
        }
        val currentIdentityIndex = identity?.identityIndex
        recoveryLocks = if (currentIdentityIndex == null) emptyList() else {
            IdentityAssetLockRecovery.topUps(rows, currentIdentityIndex)
        }
        unassignedLocks = IdentityAssetLockRecovery.unassignedTopUps(rows)
        selectedUnassignedLock = unassignedLocks.firstOrNull()
        // Only a reload started after the assignment finished turns assigning
        // back on, so a lock it may already have assigned is never offered again.
        awaitedReloadKey?.let { if (loadKey >= it) awaitedReloadKey = null }
        // A failure holding a lock preselects that lock for its resume, as
        // the warning's Resume does.
        selectedRecoveryLock =
            IdentityAssetLockRecovery.preselect(recoveryLocks, failure?.heldLock ?: lockToResume)
    }

    val amount = amountText.toLongOrNull()
    val resuming = selectedRecoveryLock
        ?.takeIf { mode == TopUpCoreMode.EXISTING_LOCK }
        ?.let { PaymentFailure.outPoint(it.outpointTxid, it.outpointVout) }
    val canSubmit = wallet != null && manager != null && !isSubmitting && newBalance == null &&
        permitsTopUpSubmit(mode, amount, resuming, failure, refused?.refusal)

    // One Rust-authoritative FFI call: either build a new lock of
    // [newLockDuffs] or, when null, resume the selected lock's exact outpoint.
    fun submit(newLockDuffs: Long?) {
        val mgr = manager ?: return
        val w = wallet ?: return
        if (isSubmitting) return
        isSubmitting = true
        // A new lock starts only without a refusal or from its warning.
        if (newLockDuffs != null) refused = null
        scope.launch {
            try {
                val balance = if (newLockDuffs == null) {
                    val lock = selectedRecoveryLock
                        ?: error("No resumable identity top-up lock is selected")
                    val paid = IdentityAssetLockRecovery.submitTopUpResume(lock) {
                        mgr.identityCredits.resumeTopUpToRecordedRecipient(
                            walletHandle = w.handle,
                            lock = it,
                            coreSignerHandle = mgr.mnemonicResolverHandle,
                        )
                    }
                    paidIdentityHex = paid.identityId.toHex()
                    paid.newBalance
                } else {
                    mgr.identityCredits.topUpFromCore(
                        walletHandle = w.handle,
                        identityId = idBytes,
                        amountDuffs = newLockDuffs,
                        accountIndex = 0,
                        coreSignerHandle = mgr.mnemonicResolverHandle,
                    )
                }
                newBalance = balance
                failure = null
                refused = null
            } catch (e: Exception) {
                val refusal = UnfinishedLockRefusal.of(e, UnfinishedLockRefusal.Payment.TOP_UP)
                if (refusal != null && newLockDuffs != null) {
                    refused = RefusedTopUp(refusal, newLockDuffs)
                    failure = null
                    return@launch
                }
                val paymentFailure = PaymentFailure.ofPayment(e)
                error = paymentFailure?.message ?: e.message ?: "Top up failed"
                failure = PaymentFailure.keptAfter(failure, e)
                // A held lock goes on through the existing-lock
                // resume, preselected above; never a new lock.
                if (paymentFailure?.heldLock != null) mode = TopUpCoreMode.EXISTING_LOCK
            } finally {
                isSubmitting = false
            }
        }
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Top Up from Core") },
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
            FormSection(title = "Identity") {
                LabeledContent("Identity", identity?.mainDpnsName ?: identityIdHex.take(16) + "…")
                LabeledContent("Current balance", "${identity?.balance ?: 0} credits")
                newBalance?.let { LabeledContent("New balance", "$it credits") }
                paidIdentityHex?.takeIf { it != identityIdHex }?.let {
                    LabeledContent("Paid identity", it.take(16) + "…")
                }
            }

            FormSection(title = "Funding") {
                AccessiblePicker(
                    label = "Funding operation",
                    options = TopUpCoreMode.entries,
                    selected = mode,
                    optionLabel = { it.label },
                    testTag = "topUpIdentityFromCore.mode",
                    enabled = !isSubmitting && !isAgreeing,
                    onSelected = { mode = it },
                )
                if (mode == TopUpCoreMode.EXISTING_LOCK) {
                    if (recoveryLoadError != null) {
                        Text(
                            recoveryLoadError!!,
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.error,
                            modifier = Modifier.testTag("topUpIdentityFromCore.resume.error"),
                        )
                    } else if (recoveryLocks.isEmpty()) {
                        Text(
                            "No Rust-tracked identity top-up locks are currently resumable.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            modifier = Modifier.testTag("topUpIdentityFromCore.resume.empty"),
                        )
                    } else {
                        AccessiblePicker<TrackedAssetLock?>(
                            label = "Existing asset lock",
                            options = recoveryLocks,
                            selected = selectedRecoveryLock,
                            optionLabel = {
                                it?.let(IdentityAssetLockRecovery::label)
                                    ?: "The lock to resume is no longer listed: pick one"
                            },
                            testTag = "topUpIdentityFromCore.resume.outpoint",
                            onSelected = {
                                selectedRecoveryLock = it
                                lockToResume = it?.let { lock ->
                                    PaymentFailure.outPoint(lock.outpointTxid, lock.outpointVout)
                                }
                            },
                        )
                        Text(
                            "Resumes this exact outpoint to the identity the lock pays. " +
                                "No replacement funding transaction is built.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    if (unassignedLocks.isNotEmpty()) {
                        val selectedLock = selectedUnassignedLock ?: unassignedLocks.first()
                        UnassignedTopUpLocks(
                            locks = unassignedLocks,
                            selected = selectedLock,
                            onSelected = { selectedUnassignedLock = it },
                            identityHex = assignIdentityHex,
                            onIdentityHexChange = { assignIdentityHex = it },
                            isAssigning = isAssigning || awaitedReloadKey != null,
                            spentRiskAcknowledged = spentRiskAcknowledged,
                            onSpentRiskAcknowledgedChange = { spentRiskAcknowledged = it },
                            onAssign = assign@{
                                val mgr = manager ?: return@assign
                                val w = wallet ?: return@assign
                                isAssigning = true
                                scope.launch {
                                    try {
                                        mgr.identityCredits.assignTopUpRecipient(
                                            walletHandle = w.handle,
                                            lock = selectedLock,
                                            identityId = assignIdentityHex.hexToBytes(),
                                            // The user ticked the box under the
                                            // warning that the lock may be spent.
                                            acknowledgeUnknownConsumption = spentRiskAcknowledged,
                                        )
                                    } catch (e: Exception) {
                                        error = e.message ?: "Assigning the identity failed"
                                    } finally {
                                        // Also after a failure: the recipient
                                        // may already be stored, so re-read the
                                        // locks rather than offer a stale one
                                        // with the acknowledgement still ticked.
                                        // The error stays shown. Assigning
                                        // stays off until the reload started
                                        // here has shown its snapshot.
                                        spentRiskAcknowledged = false
                                        reloadKey++
                                        awaitedReloadKey = reloadKey
                                        isAssigning = false
                                    }
                                }
                            },
                        )
                    }
                } else {
                    Text(
                        "Funded by building and broadcasting a new Core asset lock " +
                            "from the wallet's Core balance (BIP44 account 0) — the " +
                            "same mechanism as identity creation.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    OutlinedTextField(
                        value = amountText,
                        onValueChange = { amountText = it.filter(Char::isDigit) },
                        label = { Text("Amount (duffs)") },
                        singleLine = true,
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                        modifier = Modifier.fillMaxWidth().testTag("topUpIdentityFromCore.amount"),
                    )
                }
            }

            // A failure that may have left the wallet with no lock held stays
            // until the user checked the original payment in the history.
            // It says so here: the alert that reported it is gone, and it
            // keeps the button off.
            failure?.takeIf { it.holdsSlot }?.let { f ->
                PaymentHoldSection(
                    title = "Top-up on hold",
                    failure = f,
                    testTagPrefix = "topUpIdentityFromCore",
                ) { failure = null }
            }

            refused?.takeIf { mode == TopUpCoreMode.NEW_LOCK && it.refusal.permitsPayAnyway(failure) }?.let { topUp ->
                UnfinishedLockWarningSection(
                    refusal = topUp.refusal,
                    wallet = wallet,
                    payAnywayLabel = "Pay ${formatDuffs(topUp.amountDuffs)} anyway",
                    onResume = {
                        lockToResume = it.outPoint
                        // Not what an earlier read selected, until the reload.
                        selectedRecoveryLock = IdentityAssetLockRecovery.preselect(recoveryLocks, it.outPoint)
                        mode = TopUpCoreMode.EXISTING_LOCK
                    },
                    onAgreeing = { isAgreeing = it },
                    onAgreed = { submit(newLockDuffs = topUp.amountDuffs) },
                )
            }

            SubmitButton(
                text = if (newBalance != null) "Topped Up" else "Top Up from Core",
                isLoading = isSubmitting,
                enabled = canSubmit,
                modifier = Modifier.fillMaxWidth().testTag("topUpIdentityFromCore.submit"),
            ) {
                when (mode) {
                    TopUpCoreMode.NEW_LOCK -> amount?.let { submit(newLockDuffs = it) }
                    TopUpCoreMode.EXISTING_LOCK -> submit(newLockDuffs = null)
                }
            }
        }
    }

    ErrorAlertDialog(message = error, onDismiss = { error = null })
}

/**
 * Unbound top-up locks that record no identity: Rust refuses to resume them
 * until the user assigns the identity they pay, which is permanent. The id is
 * entered as hex and defaults to the screen's identity. Such a lock was not
 * built with a recipient, so Platform may already have used it: the user
 * must acknowledge that before assigning, and the acknowledgement is what
 * `assignTopUpRecipient` receives.
 */
@Composable
private fun UnassignedTopUpLocks(
    locks: List<TrackedAssetLock>,
    selected: TrackedAssetLock,
    onSelected: (TrackedAssetLock) -> Unit,
    identityHex: String,
    onIdentityHexChange: (String) -> Unit,
    isAssigning: Boolean,
    spentRiskAcknowledged: Boolean,
    onSpentRiskAcknowledgedChange: (Boolean) -> Unit,
    onAssign: () -> Unit,
) {
    Text(
        "Unassigned top-up locks",
        style = MaterialTheme.typography.titleSmall,
        modifier = Modifier.testTag("topUpIdentityFromCore.unassigned.header"),
    )
    Text(
        "These locks do not record which identity they top up. " +
            "Assign one (permanently) before resuming it.",
        style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.onSurfaceVariant,
    )
    AccessiblePicker(
        label = "Unassigned asset lock",
        options = locks,
        selected = selected,
        optionLabel = IdentityAssetLockRecovery::label,
        testTag = "topUpIdentityFromCore.unassigned.outpoint",
        onSelected = onSelected,
    )
    OutlinedTextField(
        value = identityHex,
        onValueChange = { onIdentityHexChange(it.trim().lowercase()) },
        label = { Text("Identity id (hex)") },
        singleLine = true,
        modifier = Modifier.fillMaxWidth().testTag("topUpIdentityFromCore.unassigned.identity"),
    )
    Row(verticalAlignment = Alignment.CenterVertically) {
        Checkbox(
            checked = spentRiskAcknowledged,
            onCheckedChange = onSpentRiskAcknowledgedChange,
            modifier = Modifier.testTag("topUpIdentityFromCore.unassigned.acknowledge"),
        )
        Text(
            "I understand Platform may already have used this lock and its funds may already " +
                "be spent. If so, the resume is refused and nothing is paid twice.",
            style = MaterialTheme.typography.bodySmall,
        )
    }
    SubmitButton(
        text = "Assign identity",
        isLoading = isAssigning,
        enabled = !isAssigning && spentRiskAcknowledged && isIdentityIdHex(identityHex),
        modifier = Modifier.fillMaxWidth().testTag("topUpIdentityFromCore.unassigned.assign"),
        onClick = onAssign,
    )
}

/** A 32-byte identity id as 64 hex characters. */
internal fun isIdentityIdHex(value: String): Boolean =
    value.length == 64 && value.all { it in '0'..'9' || it in 'a'..'f' }

/** A new top-up of [amountDuffs] Rust refused beside unfinished asset locks. */
private data class RefusedTopUp(val refusal: UnfinishedLockRefusal, val amountDuffs: Long)

/**
 * Whether the form's own button may start: in [TopUpCoreMode.NEW_LOCK] with an
 * amount and no [refusal] waiting for the user's decision in its warning, in
 * [TopUpCoreMode.EXISTING_LOCK] with a lock to resume ([resuming]), and never
 * against the last [failure] ([PaymentFailure.permitsRestart]).
 */
internal fun permitsTopUpSubmit(
    mode: TopUpCoreMode,
    amountDuffs: Long?,
    resuming: AssetLockBuiltOutPoint?,
    failure: PaymentFailure?,
    refusal: UnfinishedLockRefusal?,
): Boolean = when (mode) {
    TopUpCoreMode.NEW_LOCK -> amountDuffs != null && amountDuffs > 0 && refusal == null
    TopUpCoreMode.EXISTING_LOCK -> resuming != null
} && failure?.permitsRestart(resuming) != false

internal enum class TopUpCoreMode(val label: String) {
    NEW_LOCK("Build new asset lock"),
    EXISTING_LOCK("Resume existing asset lock"),
}
