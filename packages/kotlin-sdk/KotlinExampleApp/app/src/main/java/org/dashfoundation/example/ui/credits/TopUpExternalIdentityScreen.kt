package org.dashfoundation.example.ui.credits

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.flow.MutableStateFlow
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet.AssetLockBuiltOutPoint
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.TrackedAssetLock
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.ui.components.AccessiblePicker
import org.dashfoundation.example.ui.components.ErrorAlertDialog
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.components.PaymentHoldSection
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.ui.components.manualRecipient
import org.dashfoundation.example.ui.wallet.formatCreditsExact
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.PaymentFailure
import org.dashfoundation.example.util.formatDuffs
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.parseDashToCredits
import org.dashfoundation.example.util.parseDashToDuffs
import org.dashfoundation.example.util.toHex

/** Where a top-up of someone else's identity is paid from. */
internal enum class ExternalTopUpSource(val label: String) {
    CORE("Core balance"),
    PLATFORM_ADDRESSES("Platform addresses"),
}

/** A top-up of the identity [identityIdHex], with its amount in the unit its source is paid in. */
internal sealed interface ExternalTopUp {
    val identityIdHex: String

    data class FromCore(
        override val identityIdHex: String,
        val duffs: Long,
        /** The highest Core miner fee the lock may pay; null for no limit. */
        val maxFeeDuffs: Long?,
    ) : ExternalTopUp

    data class FromAddresses(
        override val identityIdHex: String,
        val accountIndex: Int,
        val credits: Long,
    ) : ExternalTopUp
}

/**
 * The top-up the form's fields describe, or null while one is missing. The
 * id is base58 or hex. Whether Platform knows the identity, the smallest
 * amount and what the source covers are Rust's to refuse.
 */
internal fun externalTopUp(
    identityText: String,
    amountText: String,
    source: ExternalTopUpSource,
    accountIndex: Int?,
    maxFeeText: String = "",
): ExternalTopUp? {
    val identityIdHex = manualRecipient(identityText, excludeIdentityIdHex = null)?.identityIdHex ?: return null
    return when (source) {
        ExternalTopUpSource.CORE -> {
            val duffs = parseDashToDuffs(amountText) ?: return null
            // A limit that does not read is never taken for no limit.
            val maxFee = if (maxFeeText.isBlank()) null else parseDashToDuffs(maxFeeText) ?: return null
            ExternalTopUp.FromCore(identityIdHex, duffs, maxFee)
        }
        ExternalTopUpSource.PLATFORM_ADDRESSES -> parseDashToCredits(amountText)?.let { credits ->
            accountIndex?.let { ExternalTopUp.FromAddresses(identityIdHex, it, credits) }
        }
    }
}

/** A top-up as the user confirms it, with the wallet that pays: neither changes after that. */
internal data class ConfirmedTopUp(val walletIdHex: String, val topUp: ExternalTopUp)

/** The whole payment in words: who gets it, how much and from where. */
internal fun externalTopUpConfirmation(asked: ConfirmedTopUp): String {
    val identity = Base58.encode(asked.topUp.identityIdHex.hexToBytes())
    val wallet = asked.walletIdHex.take(12)
    val payment = when (val topUp = asked.topUp) {
        is ExternalTopUp.FromCore -> {
            val limit = topUp.maxFeeDuffs?.let { ", with a Core fee of at most ${formatDuffs(it)}" }.orEmpty()
            "Lock ${formatDuffs(topUp.duffs)} from the Core balance of wallet $wallet…$limit"
        }
        is ExternalTopUp.FromAddresses ->
            "Pay ${formatCreditsExact(topUp.credits)} from Platform account ${topUp.accountIndex} of wallet $wallet…"
    }
    return "$payment, for the identity\n\n$identity\n\nA payment to a wrong identity cannot be taken back."
}

/** What the lock a failed top-up holds pays, as the wallet stored it. */
private data class HeldTopUp(val identityIdBase58: String?, val amountDuffs: Long)

/** The lock of [locks] at [outPoint], with the identity it records; null when it is not among them. */
internal fun heldTopUpLock(locks: List<TrackedAssetLock>, outPoint: AssetLockBuiltOutPoint): TrackedAssetLock? =
    locks.firstOrNull { PaymentFailure.outPoint(it.outpointTxid, it.outpointVout) == outPoint }

/**
 * Top up an identity this wallet does not manage: from its Core balance
 * (`IdentityCredits.topUpExternalIdentityFromCore`, a new asset lock) or from
 * its Platform addresses (`topUpIdentityFromAccountAddresses`, which takes any
 * identity). [TopUpIdentityFromCoreScreen] and [TopUpIdentityScreen] pay the
 * identity they were opened for.
 *
 * The wallet records the identity with the asset lock before it is sent, so a
 * lock a failure leaves behind pays that identity and no other. It is resumed
 * here, and after a restart from Top Up from Core (`ID-30`). An outcome that
 * is not known holds the form until the user released it.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun TopUpExternalIdentityScreen(navController: NavHostController) {
    val container = LocalAppContainer.current
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val wallets by remember(manager) {
        manager?.wallets ?: MutableStateFlow(emptyMap())
    }.collectAsStateWithLifecycle()
    val payment = paymentFormViewModel()

    var pickedWallet by rememberSaveable { mutableStateOf<String?>(null) }
    var identityText by rememberSaveable { mutableStateOf("") }
    var source by rememberSaveable { mutableStateOf(ExternalTopUpSource.CORE) }
    var amountText by rememberSaveable { mutableStateOf("") }
    var maxFeeText by rememberSaveable { mutableStateOf("") }
    var pickedAccount by rememberSaveable { mutableStateOf<Int?>(null) }
    var newBalance by rememberSaveable { mutableStateOf<Long?>(null) }
    var confirming by remember { mutableStateOf<ConfirmedTopUp?>(null) }

    val walletIdHexes = wallets.keys.sorted()
    val walletIdHex = pickedWallet.takeIf { it in walletIdHexes } ?: walletIdHexes.firstOrNull()
    val accounts = rememberPlatformAccountFunds(remember(walletIdHex) { walletIdHex?.hexToBytes() })
    val account = accounts.firstOrNull { it.accountIndex == pickedAccount } ?: accounts.firstOrNull()
    val topUp = externalTopUp(identityText, amountText, source, account?.accountIndex, maxFeeText)
    // The fields describe a new payment: none is made while one is held.
    val idle = !payment.isSubmitting && payment.failure?.holdsSlot != true
    val heldOutPoint = payment.failure?.heldLock
    val heldLock by produceState<HeldTopUp?>(null, heldOutPoint, walletIdHex) {
        value = heldOutPoint?.let { outPoint ->
            container.database.assetLockDao().getByOutPointHex(outPoint.outPointHex)
                ?.takeIf { it.walletId.toHex() == walletIdHex }
                ?.let { HeldTopUp(it.identityRecipientId?.let(Base58::encode), it.amountDuffs) }
        }
    }

    fun pay(asked: ConfirmedTopUp) {
        val current = manager ?: return
        payment.submit { newBalance = current.topUpExternal(asked.walletIdHex, asked.topUp) }
    }

    // Leaving would drop the outcome of a running payment.
    BackHandler(enabled = payment.isSubmitting) {}

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Top Up Another Identity") },
                navigationIcon = {
                    IconButton(onClick = { navController.popBackStack() }, enabled = !payment.isSubmitting) {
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
                val invalid = identityText.isNotBlank() && manualRecipient(identityText, null) == null
                OutlinedTextField(
                    value = identityText,
                    onValueChange = { identityText = it },
                    label = { Text("Identity id (base58 or hex)") },
                    singleLine = true,
                    enabled = idle,
                    isError = invalid,
                    supportingText = { if (invalid) Text("Not an identity id") },
                    keyboardOptions = KeyboardOptions(
                        capitalization = KeyboardCapitalization.None,
                        autoCorrectEnabled = false,
                    ),
                    modifier = Modifier.fillMaxWidth().testTag("topUpExternal.identityId"),
                )
            }
            FormSection(title = "Pay From") {
                if (walletIdHex == null) {
                    Note("No wallet is loaded.")
                } else {
                    AccessiblePicker(
                        label = "Wallet",
                        options = walletIdHexes,
                        selected = walletIdHex,
                        optionLabel = { it.take(12) + "…" },
                        testTag = "topUpExternal.wallet",
                        // A held lock belongs to the wallet that built it.
                        enabled = idle,
                        onSelected = { pickedWallet = it },
                    )
                }
                AccessiblePicker(
                    label = "Source",
                    options = ExternalTopUpSource.entries,
                    selected = source,
                    optionLabel = { it.label },
                    testTag = "topUpExternal.source",
                    optionTestTag = { "topUpExternal.source.${it.name}" },
                    enabled = idle,
                    onSelected = { source = it },
                )
                if (source == ExternalTopUpSource.PLATFORM_ADDRESSES) {
                    if (account == null) {
                        Note("No Platform account of this wallet holds credits. Sync first.")
                    } else {
                        AccessiblePicker(
                            label = "Platform account",
                            options = accounts,
                            selected = account,
                            optionLabel = { "Account ${it.accountIndex}: ${formatCreditsExact(it.total)}" },
                            testTag = "topUpExternal.account",
                            enabled = idle,
                            onSelected = { pickedAccount = it.accountIndex },
                        )
                    }
                }
                OutlinedTextField(
                    value = amountText,
                    onValueChange = { amountText = it },
                    label = { Text("Amount (DASH)") },
                    singleLine = true,
                    enabled = idle,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal),
                    modifier = Modifier.fillMaxWidth().testTag("topUpExternal.amount"),
                )
                if (source == ExternalTopUpSource.CORE) {
                    OutlinedTextField(
                        value = maxFeeText,
                        onValueChange = { maxFeeText = it },
                        label = { Text("Highest Core fee (DASH, optional)") },
                        singleLine = true,
                        enabled = idle,
                        isError = maxFeeText.isNotBlank() && parseDashToDuffs(maxFeeText) == null,
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal),
                        modifier = Modifier.fillMaxWidth().testTag("topUpExternal.maxFee"),
                    )
                }
                Note(
                    when (source) {
                        ExternalTopUpSource.CORE ->
                            "Locks the amount on Core and credits it to the identity, less the Platform fee."
                        ExternalTopUpSource.PLATFORM_ADDRESSES ->
                            "The identity gets the amount; the addresses pay the Platform fee on top."
                    },
                )
            }
            if (payment.isDone) {
                Column(Modifier.testTag("topUpExternal.result")) {
                    Text("Topped up.", color = MaterialTheme.colorScheme.primary)
                    newBalance?.let { LabeledContent("The identity's new balance", formatCreditsExact(it)) }
                    Note("Open this screen again to make another payment.")
                }
            }
            payment.failure?.takeIf { it.holdsSlot }?.let { failure ->
                PaymentHoldSection(
                    title = "Top-up on hold",
                    failure = failure,
                    testTagPrefix = "topUpExternal",
                    message = if (source == ExternalTopUpSource.CORE) {
                        "${failure.message}\n\n$FINISH_NOTE"
                    } else {
                        failure.message
                    },
                    onRelease = payment::release,
                )
                failure.heldLock?.let { outPoint ->
                    FormSection(title = "Held Lock") {
                        LabeledContent(
                            "Pays",
                            heldLock?.identityIdBase58 ?: "The identity the lock records",
                            modifier = Modifier.testTag("topUpExternal.held.identityId"),
                        )
                        LabeledContent(
                            "Locked",
                            heldLock?.let { formatDuffs(it.amountDuffs) } ?: "Unknown",
                            modifier = Modifier.testTag("topUpExternal.held.amount"),
                        )
                        Note("Resuming pays this lock, whatever the fields above say.")
                    }
                    SubmitButton(
                        text = "Resume This Lock",
                        isLoading = payment.isSubmitting,
                        // Not before the form shows whom the lock pays and how much.
                        enabled = manager != null && walletIdHex != null && heldLock != null,
                        modifier = Modifier.fillMaxWidth().testTag("topUpExternal.resume"),
                    ) {
                        val current = manager ?: return@SubmitButton
                        val payer = walletIdHex ?: return@SubmitButton
                        payment.submit(
                            resuming = outPoint,
                            stillListed = { current.heldTopUpLockOf(payer, outPoint) != null },
                        ) { newBalance = current.resumeTopUp(payer, outPoint) }
                    }
                }
            }
            SubmitButton(
                text = "Top Up",
                isLoading = payment.isSubmitting,
                enabled = topUp != null && manager != null && walletIdHex != null && payment.permitsPayment,
                modifier = Modifier.fillMaxWidth().testTag("topUpExternal.submit"),
            ) { if (topUp != null && walletIdHex != null) confirming = ConfirmedTopUp(walletIdHex, topUp) }
        }
    }

    confirming?.let { asked ->
        AlertDialog(
            onDismissRequest = { confirming = null },
            title = { Text("Top up this identity?") },
            text = {
                Text(externalTopUpConfirmation(asked), modifier = Modifier.testTag("topUpExternal.confirm.text"))
            },
            confirmButton = {
                TextButton(
                    onClick = {
                        confirming = null
                        pay(asked)
                    },
                    modifier = Modifier.testTag("topUpExternal.confirm"),
                ) { Text("Top Up") }
            },
            dismissButton = { TextButton(onClick = { confirming = null }) { Text("Cancel") } },
        )
    }

    ErrorAlertDialog(message = payment.error, title = "Not confirmed", onDismiss = payment::dismissError)
}

private const val FINISH_NOTE =
    "If the lock was built, it pays this identity only. It is also listed on an identity of this wallet under " +
        "Top Up from Core, Resume existing asset lock."

/** Pay [asked] from the wallet [walletIdHex]; the identity's new balance. */
private suspend fun PlatformWalletManager.topUpExternal(walletIdHex: String, asked: ExternalTopUp): Long {
    val wallet = checkNotNull(wallets.value[walletIdHex]) { "The wallet is not loaded." }
    val identityId = asked.identityIdHex.hexToBytes()
    return when (asked) {
        is ExternalTopUp.FromCore -> identityCredits.topUpExternalIdentityFromCore(
            walletHandle = wallet.handle,
            identityId = identityId,
            amountDuffs = asked.duffs,
            accountIndex = 0,
            coreSignerHandle = mnemonicResolverHandle,
            maxFeeDuffs = asked.maxFeeDuffs,
            // The wallet records the identity with the lock: nothing to keep here.
            onAssetLockBuilt = {},
        )
        is ExternalTopUp.FromAddresses -> identityCredits.topUpIdentityFromAccountAddresses(
            walletHandle = wallet.handle,
            identityId = identityId,
            accountIndex = asked.accountIndex,
            amountCredits = asked.credits,
        )
    }
}

/** The lock at [outPoint] while the wallet still lists it as one to resume. */
private suspend fun PlatformWalletManager.heldTopUpLockOf(
    walletIdHex: String,
    outPoint: AssetLockBuiltOutPoint,
): TrackedAssetLock? =
    heldTopUpLock(trackedIdentityRecoveryAssetLocks(walletIdHex.hexToBytes()), outPoint)

/** Finish the top-up of the lock at [outPoint], to the identity it records; that identity's new balance. */
private suspend fun PlatformWalletManager.resumeTopUp(walletIdHex: String, outPoint: AssetLockBuiltOutPoint): Long {
    val wallet = checkNotNull(wallets.value[walletIdHex]) { "The wallet is not loaded." }
    val lock = checkNotNull(heldTopUpLockOf(walletIdHex, outPoint)) {
        "The wallet does not list this lock. Look for it under Top Up from Core, Resume existing asset lock."
    }
    return identityCredits.resumeTopUpToRecordedRecipient(wallet.handle, lock, mnemonicResolverHandle).newBalance
}

@Composable
private fun Note(text: String) {
    Text(text, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
}
