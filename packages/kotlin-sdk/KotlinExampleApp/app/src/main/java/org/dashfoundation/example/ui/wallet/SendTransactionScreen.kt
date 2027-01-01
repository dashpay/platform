package org.dashfoundation.example.ui.wallet

import androidx.activity.compose.BackHandler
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
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.QrCodeScanner
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.wallet.shieldedShieldWithP2pqkh
import org.dashfoundation.example.services.shielded.ShieldedIdentityPaymentCoordinator
import org.dashfoundation.example.services.shielded.ShieldedTransferCoordinator
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.funding.ShieldedProver
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.ShieldedSpendKind
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.navigation.QrScanner
import org.dashfoundation.example.ui.components.AccessiblePicker
import org.dashfoundation.example.ui.components.ErrorAlertDialog
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.ui.components.WithdrawalCoreFeeNote
import org.dashfoundation.example.ui.components.WithdrawalPayoutRows
import org.dashfoundation.example.ui.components.WithdrawalPayoutText
import org.dashfoundation.example.ui.components.rememberWithdrawalPayout
import org.dashfoundation.example.ui.credits.paymentFormViewModel
import org.dashfoundation.example.ui.credits.rememberPlatformAccountFunds
import org.dashfoundation.example.ui.dashpay.ContactRequestReads
import org.dashfoundation.example.ui.dashpay.confirmedPrivateAddress
import org.dashfoundation.example.ui.dashpay.latestContactRequests
import org.dashfoundation.example.ui.shielded.IdentityShieldMessages
import org.dashfoundation.example.ui.shielded.ShieldedPaymentOutcome
import org.dashfoundation.example.ui.shielded.ShieldedPlanRequest
import org.dashfoundation.example.ui.shielded.ShieldedPlanRows
import org.dashfoundation.example.ui.shielded.rememberShieldedPlan
import org.dashfoundation.example.ui.shielded.rememberProverReady
import org.dashfoundation.example.ui.tokens.displayLabel
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.DashAddress
import org.dashfoundation.example.util.DashAddressType
import org.dashfoundation.example.util.KeyLimitsFormatting
import org.dashfoundation.example.util.PaymentFailure
import org.dashfoundation.example.util.ScannedPayment
import org.dashfoundation.example.util.formatCredits
import org.dashfoundation.example.util.formatDuffs
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.parseDashToCredits
import org.dashfoundation.example.util.parseDashToDuffs
import org.dashfoundation.example.util.toHex

/**
 * The send flows this screen routes — the Android-bridged subset of iOS
 * `SendFlow` (SendViewModel.swift:6). The three shielded OUTFLOW spends
 * (types 16/17/19) ride the manager wrappers, as do the shields from the
 * Platform balance (type 15) and from an identity's balance (type 21);
 * `coreToShielded` lives on its dedicated screen (`ShieldedFundScreen`), and
 * `platformToPlatform` has the dedicated `TransferPlatformAddressScreen`.
 */
private enum class SendFlow(val displayName: String) {
    CORE_TO_CORE("Core Payment"),
    PLATFORM_TO_SHIELDED("Shield Credits"),
    SHIELDED_TO_SHIELDED("Shielded Transfer"),
    SHIELDED_TO_PLATFORM("Unshield"),
    SHIELDED_TO_CORE("Withdrawal to Core"),
    IDENTITY_TO_SHIELDED("Shield from Identity"),
}

/** Fund source for sending (← iOS `FundSource`, SendViewModel.swift:58). */
private enum class FundSource(val label: String) {
    CORE("Core"),
    PLATFORM("Platform"),
    SHIELDED("Shielded"),
    IDENTITY("Identity"),
}

/**
 * An extra Core output beyond the primary recipient (← iOS `CoreRecipient`,
 * SendViewModel.swift:91). Only the CORE_TO_CORE flow appends these; each
 * field is observable so a row edit recomposes just that row. Held in a plain
 * `mutableStateListOf` (not `rememberSaveable`) — transient like the iOS
 * `@Published` array, and the primary row still round-trips a saved single
 * recipient.
 */
private class AdditionalRecipient {
    var address by mutableStateOf("")
    var amountText by mutableStateOf("")
}

/**
 * One of the wallet's identities as the Identity source shows it, copied out
 * of Room: entities compare by id only, so a balance update would not
 * recompose a list of them.
 */
private data class IdentitySourceOption(
    val idHex: String,
    val base58: String,
    val label: String,
    val balance: Long,
    val index: Int,
)

/**
 * Maximum UTF-8 byte length of a shielded memo (the 32-byte payload of the
 * 36-byte `DashMemo`) — mirrors `SendViewModel.memoByteLimit` /
 * `dpp::shielded::MEMO_PAYLOAD_SIZE`. Rust re-validates.
 */
private const val MEMO_BYTE_LIMIT = 32

/**
 * The shielded account this screen spends from. The balance it shows for the
 * shielded source is this account's, so the two always name the same money.
 */
private const val SHIELDED_SEND_ACCOUNT = 0

/** The Platform payment account a shield from the Platform balance spends (← `platformShieldPaymentAccount`). */
private const val PLATFORM_SHIELD_ACCOUNT = 0

/**
 * Send form — port of `SendTransactionView.swift` + `SendViewModel.swift`:
 * recipient with address-family detection (Core / Platform / Shielded via
 * [DashAddress.parse]), a "Send From" source selector, and per-flow routing:
 *
 * - **Core → Core** — `ManagedPlatformWallet.sendToAddresses` (drives the
 *   `CoreTransactionBuilder` steps + broadcast; returns the txid).
 * - **Platform → Shielded** (Type 15, SH-03) —
 *   `PlatformWalletManager.shieldedShieldWithP2pqkh`, from P2PKH and
 *   post-quantum addresses alike. The fee and the maximum shown are Rust's
 *   preflight of the account, and the fee shown is the shield's limit.
 * - **Shielded → Shielded** (Type 16, SH-05) —
 *   `PlatformWalletManager.shieldedTransfer`, optional ≤32-byte UTF-8 memo.
 * - **Shielded → Platform** (Type 17, SH-06) —
 *   `PlatformWalletManager.shieldedUnshield` (bech32m string parsed Rust-side),
 *   to a Platform address of any type; which types the network credits is
 *   Rust's refusal to make.
 * - **Shielded → Core** (Type 19, SH-08) —
 *   `PlatformWalletManager.shieldedWithdraw` at the SDK's default Core fee
 *   rate (`WithdrawalFees.defaultCoreFeePerByte`).
 * - **Identity → Shielded** (Type 21, SH-21):
 *   `PlatformWalletManager.shieldedShieldFromIdentity`, signed with the
 *   identity's TRANSFER key, into this wallet's own shielded address. Rust
 *   reads the identity's proved balance and refuses an amount plus fee it
 *   does not cover before anything is saved; a call that returns is only
 *   "submitted", and one that may have gone through is listed under
 *   In-Progress Identity Shields in Shielded Activity (SH-23).
 *
 * A shield whose recipient is not this wallet's own default shielded address
 * pays that address directly (SH-35): `shieldedShieldToRecipient` from the
 * Platform account's P2PKH addresses, or `shieldedShieldFromIdentityToRecipient`,
 * with an optional memo. The form says so before it can be sent
 * ([ShieldRecipient]).
 *
 * The shielded flows settle in credits (1 DASH = 1e11) and block through a
 * ~30s Halo 2 proof; their consensus-pinned fee comes from
 * `PlatformWalletManager.estimateShieldedFee` (computed at the manager's
 * network-tracked platform version). A `ShieldedSpendUnconfirmed` outcome is
 * surfaced through the SUCCESS path ("may have gone through — do not
 * retry"), mirroring iOS SendViewModel.swift:790.
 *
 * A shielded transfer belongs to `ShieldedTransferCoordinator` and not to this
 * form: it goes on when the form is left or made anew. One that may have been
 * sent holds its wallet, and that hold is the wallet's own
 * (`PlatformWalletManager.shieldedTransferHold`): the form shows it
 * ([ShieldedTransferHoldSection]) with its confirmed release, keeps Send off
 * for another shielded transfer while it is on, and keeps no record. The
 * wallet also refuses a payment into the pool for the recipient of such a
 * transfer, unless that is this wallet itself, which the shield routes
 * report as not sent.
 *
 * With [contact], from the contact's page, the form pays that contact at the
 * private address its latest request carries, from the shielded balance.
 * Neither can be changed here.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SendTransactionScreen(
    walletIdHex: String,
    navController: NavHostController,
    contact: PaidContact? = null,
) {
    val container = LocalAppContainer.current
    val appState = LocalAppState.current

    val scope = rememberCoroutineScope()
    val network by appState.currentNetwork.collectAsStateWithLifecycle()
    val walletId = remember(walletIdHex) { walletIdHex.hexToBytes() }

    var recipient by rememberSaveable { mutableStateOf("") }
    var amountText by rememberSaveable { mutableStateOf("") }
    var memoText by rememberSaveable { mutableStateOf("") }
    // The flow "the most the notes allow" was asked for: it is planned as that,
    // not as the amount it filled in, until the amount is edited or the flow
    // is another one.
    var sweepFlow by rememberSaveable { mutableStateOf<String?>(null) }
    // Extra Core outputs beyond the primary recipient (CORE_TO_CORE only, ←
    // SendViewModel.additionalCoreRecipients). Empty until "Add recipient".
    val additionalRecipients = remember { mutableStateListOf<AdditionalRecipient>() }
    // A contact is paid from the shielded balance only: the other sources of a
    // shielded address pay into this wallet's own.
    var selectedSource by rememberSaveable {
        mutableStateOf(if (contact != null) FundSource.SHIELDED else FundSource.CORE)
    }
    // Whether [selectedSource] is the user's own pick, and the kind of the
    // last recipient that parsed; see the source selection below.
    var sourceChosenByUser by rememberSaveable { mutableStateOf(false) }
    var lastRecipientKind by rememberSaveable { mutableStateOf<String?>(null) }
    var error by remember { mutableStateOf<String?>(null) }
    var isSending by remember { mutableStateOf(false) }
    var sentTxidHex by remember { mutableStateOf<String?>(null) }
    // A send that failed in the SDK, presented by its payment class: never
    // shown as a success, and "failed" only where nothing was sent. One that
    // holds its slot stays stored after its alert, so Send stays refused
    // (sendPermittedAfter) until the user leaves the form.
    var paymentFailure by remember { mutableStateOf<PaymentFailure?>(null) }
    // A shield from the Platform balance, an unshield and a withdrawal run in
    // this form's view model: a rotation or a tab switch neither drops their
    // outcome nor lets the restored form pay again, and a payment the process
    // ended in comes back as one that may have gone through.
    val formPayment = paymentFormViewModel()
    // The identity an identity shield debits (its id is public, not key
    // material) (← SendViewModel.selectedIdentityId).
    var selectedIdentityHex by rememberSaveable { mutableStateOf<String?>(null) }

    // Result hand-back from the QR scanner (← QRScannerView's onScan).
    val savedStateHandle = navController.currentBackStackEntry?.savedStateHandle
    LaunchedEffect(savedStateHandle) {
        // The recipient of a contact's form is fixed.
        if (contact != null) return@LaunchedEffect
        savedStateHandle
            ?.getStateFlow<String?>(QrScanner.RESULT_KEY, null)
            ?.collect { raw ->
                if (raw != null) {
                    val parsed = ScannedPayment.parse(raw)
                    if (parsed == null) {
                        error = "The scanned code doesn't contain a Dash address."
                    } else {
                        recipient = parsed.address
                        parsed.amount?.let {
                            amountText = it
                            sweepFlow = null
                        }
                    }
                    savedStateHandle[QrScanner.RESULT_KEY] = null
                }
            }
    }

    // Spendable Core balance from the live wallet handle.
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val walletsMap by remember(manager) {
        manager?.wallets ?: MutableStateFlow(emptyMap<String, ManagedPlatformWallet>())
    }.collectAsStateWithLifecycle()
    val managed = walletsMap[walletIdHex]
    // The contact's private address as the wallet had it when this form was
    // opened, kept when the form is made anew: one that is newer at the tap on
    // Send is told, never paid in its place.
    var contactAddressHex by rememberSaveable { mutableStateOf<String?>(null) }
    var isContactAddressRead by remember { mutableStateOf(false) }
    var contactRefusal by remember { mutableStateOf<ContactPaymentRefusal?>(null) }
    suspend fun readContactAddress(): ByteArray? {
        if (contact == null || managed == null) return null
        val identityId = contact.identityIdHex.hexToBytes()
        val contactId = contact.contactIdHex.hexToBytes()
        val identity = container.database.identityDao().getByIdentityId(identityId) ?: return null
        return confirmedPrivateAddress(
            container.contactRequestReads.state.value.of(ContactRequestReads.Key.of(identity)),
            readLatest = { latestContactRequests(manager, managed, identityId, contactId) },
            readContact = { managed.dashpay.privateContact(identityId, contactId) },
        )
    }
    LaunchedEffect(managed) {
        if (contact == null || managed == null || contactAddressHex != null) return@LaunchedEffect
        contactAddressHex = try {
            readContactAddress()?.toHex()
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            null
        }
        isContactAddressRead = true
    }
    var balance by remember { mutableStateOf<ManagedPlatformWallet.Balance?>(null) }
    LaunchedEffect(managed) {
        while (managed != null && !managed.isClosed) {
            balance = runCatching { managed.balance() }.getOrNull()
            delay(2_000)
        }
    }

    // Ordinary shielded sends spend account zero, so the shielded source is
    // what Rust says that account can spend now. Until a local snapshot is
    // known (null) the source is not offered.
    val hasShielded = remember { Sdk.hasShielded() }
    val shieldedSpendable by remember(walletIdHex) {
        container.shieldedService.accountBalance(walletId, SHIELDED_SEND_ACCOUNT)
    }.collectAsStateWithLifecycle(initialValue = null)
    val shieldedBalance = shieldedSpendable ?: 0L
    // What payments that are not settled yet hold of that account.
    val shieldedHeld by remember(walletIdHex) {
        container.shieldedService.accountReservedCredits(walletId, SHIELDED_SEND_ACCOUNT)
    }.collectAsStateWithLifecycle(initialValue = 0L)

    // Credits of the Platform payment account a shield (Type 15) spends from,
    // on P2PKH and post-quantum addresses alike.
    val platformFunds = rememberPlatformAccountFunds(walletId)
        .firstOrNull { it.accountIndex == PLATFORM_SHIELD_ACCOUNT }
    val platformBalance = platformFunds?.total ?: 0L

    // This wallet's identities with a balance: one of them funds an identity
    // shield (← SendTransactionView.eligibleIdentities).
    val walletIdentities by remember(walletIdHex) {
        container.database.identityDao().observeByWallet(walletId).map { rows ->
            rows.map {
                IdentitySourceOption(
                    idHex = it.identityId.toHex(),
                    base58 = Base58.encode(it.identityId),
                    label = it.displayLabel(),
                    balance = it.balance,
                    index = it.identityIndex,
                )
            }
        }
    }.collectAsStateWithLifecycle(initialValue = emptyList())
    val eligibleIdentities = remember(walletIdentities) {
        walletIdentities.filter { it.balance > 0 }.sortedBy { it.index }
    }
    val selectedIdentity = eligibleIdentities.firstOrNull { it.idHex == selectedIdentityHex }

    // An identity shield runs on the application scope, so a rotation or a
    // tab switch while it proves neither drops its outcome nor allows a
    // second one; this screen shows what the coordinator holds for the
    // wallet (← SendViewModel.isSending, which the view model outlives).
    val paymentCoordinator = container.shieldedIdentityPaymentCoordinator
    val paymentStates by paymentCoordinator.states.collectAsStateWithLifecycle()
    val walletKeyHex = remember(walletIdHex) { walletId.toHex() }
    val identityShieldStates = paymentStates.filterKeys {
        it.kind == ShieldedIdentityPaymentCoordinator.Kind.SHIELD_FROM_IDENTITY &&
            it.walletIdHex == walletKeyHex
    }
    val identityShieldRunning =
        identityShieldStates.values.any { it is ShieldedIdentityPaymentCoordinator.State.InFlight }
    // A shielded transfer outlives this form too. What holds the wallet
    // after one that may have been sent is the wallet's answer, read on
    // open, on resume, after a shielded sync and after every send.
    val transferCoordinator = container.shieldedTransferCoordinator
    val transfers by transferCoordinator.states.collectAsStateWithLifecycle()
    val transfer = transfers[walletKeyHex]
    val isBusy = isSending || formPayment.isSubmitting || identityShieldRunning || transfer is ShieldedTransferCoordinator.State.InFlight
    val transferHold = rememberShieldedTransferHold(manager, walletId, transfer, isBusy)
    val earlierVersionHold = rememberEarlierVersionHold(walletId)

    // ── Address detection + flow routing (← SendViewModel.detectAddressType /
    //    updateFlow) ────────────────────────────────────────────────────
    val contactAddress = remember(contactAddressHex, network) {
        contactAddressHex?.let { DashAddress.encodeOrchard(it.hexToBytes(), network) }
    }
    val trimmedRecipient = if (contact != null) contactAddress.orEmpty() else recipient.trim()
    val addressType = remember(trimmedRecipient, network) {
        DashAddress.parse(trimmedRecipient, network)
    }

    // Which sources can fund a send to this recipient family — the
    // Android-bridged subset of iOS `availableSources` (SendViewModel
    // .swift:374): the Shielded source appears once the pool holds notes;
    // Core stays first (and always offered) for Core recipients so the
    // plain L1 flow is the default.
    val hasIdentitySource = hasShielded && eligibleIdentities.isNotEmpty()
    val availableSources = remember(
        addressType,
        hasShielded,
        shieldedBalance,
        platformBalance,
        hasIdentitySource,
    ) {
        val shieldedSource =
            if (hasShielded && shieldedBalance > 0) listOf(FundSource.SHIELDED) else emptyList()
        // Shield-from-Platform (Type 15, SH-03) funds a shielded recipient
        // from the transparent Platform-Payment balance — it needs no
        // existing pool notes, but is only offered when that balance is
        // non-zero, so an empty Platform balance can't auto-select a flow
        // that shows 0 spendable yet still enables submit
        // (← iOS SendViewModel.availableSources gates .platform on
        // platformBalance > 0 for an .orchard recipient).
        val platformShieldSource =
            if (hasShielded && platformBalance > 0) listOf(FundSource.PLATFORM) else emptyList()
        // Shield from an identity's balance (Type 21, SH-21), offered once an
        // identity of this wallet holds credits; last, so the private
        // shielded → shielded path stays the default (← SendViewModel
        // .availableSources).
        val identitySource = if (hasIdentitySource) listOf(FundSource.IDENTITY) else emptyList()
        when (addressType) {
            is DashAddressType.Core -> listOf(FundSource.CORE) + shieldedSource
            is DashAddressType.Orchard ->
                if (contact != null) shieldedSource else shieldedSource + platformShieldSource + identitySource
            is DashAddressType.Platform -> shieldedSource
            DashAddressType.Unknown -> emptyList()
        }
    }
    // A source the user picked is never replaced by another one: moving a
    // send the user set to Shielded onto Core would turn a private payment
    // into a public one. When that source stops being offered (its balance
    // went away, or is not known for a moment) it stays selected and Send
    // stays disabled until it is offered again or the user picks another.
    // The choice ends when the recipient changes to another kind.
    val recipientKind = when (addressType) {
        is DashAddressType.Core -> "core"
        is DashAddressType.Orchard -> "orchard"
        is DashAddressType.Platform -> "platform"
        DashAddressType.Unknown -> null
    }
    LaunchedEffect(recipientKind) {
        if (recipientKind != null) {
            if (lastRecipientKind != null && lastRecipientKind != recipientKind) {
                sourceChosenByUser = false
            }
            lastRecipientKind = recipientKind
        }
    }
    // Without a choice of the user's, follow the offered sources: the
    // first one is the default, also when it only appears later (Shielded
    // once its balance is known) while another one was the default until
    // then (← SendTransactionView's source reconciliation).
    LaunchedEffect(availableSources, sourceChosenByUser) {
        if (!sourceChosenByUser) {
            availableSources.firstOrNull()?.let { selectedSource = it }
        }
    }

    val flow: SendFlow? = when (addressType) {
        is DashAddressType.Core ->
            if (selectedSource == FundSource.SHIELDED) SendFlow.SHIELDED_TO_CORE
            else SendFlow.CORE_TO_CORE
        is DashAddressType.Orchard ->
            when (selectedSource) {
                FundSource.SHIELDED -> SendFlow.SHIELDED_TO_SHIELDED
                FundSource.PLATFORM -> SendFlow.PLATFORM_TO_SHIELDED
                FundSource.IDENTITY -> SendFlow.IDENTITY_TO_SHIELDED
                else -> null
            }
        is DashAddressType.Platform ->
            if (selectedSource == FundSource.SHIELDED) SendFlow.SHIELDED_TO_PLATFORM else null
        DashAddressType.Unknown -> null
    }
    val isShieldedFlow = flow != null && flow != SendFlow.CORE_TO_CORE

    // Whose the shielded recipient of a shield is. The two calls differ: one
    // takes no recipient and credits this wallet, the other pays someone else.
    val recipientRaw = (addressType as? DashAddressType.Orchard)?.raw43
    val isShieldFlow = flow == SendFlow.PLATFORM_TO_SHIELDED || flow == SendFlow.IDENTITY_TO_SHIELDED
    // Asked again once the wallet's shielded account is ready and on resume.
    val isShieldedBound by container.shieldedService.isBound.collectAsStateWithLifecycle()
    var feeReadEpoch by remember { mutableIntStateOf(0) }
    LifecycleResumeEffect(Unit) {
        feeReadEpoch++
        onPauseOrDispose {}
    }
    val shownShieldRecipient by produceState(
        ShieldRecipient.NOT_KNOWN, manager, trimmedRecipient, isShieldFlow, isShieldedBound, feeReadEpoch,
    ) {
        value = if (isShieldFlow) shieldRecipient(manager, walletId, recipientRaw) else ShieldRecipient.NOT_KNOWN
        // A wallet whose shielded account is still being set up cannot say yet, and nothing tells
        // the form when a wallet other than the first one can.
        while (isShieldFlow && manager != null && value == ShieldRecipient.NOT_KNOWN) {
            delay(2_000)
            value = shieldRecipient(manager, walletId, recipientRaw)
        }
    }
    val shieldsToSomeoneElse = isShieldFlow && shownShieldRecipient == ShieldRecipient.SOMEONE_ELSE

    // Amount in the flow's settlement unit: Core/L1 settles in duffs (1e8),
    // every shielded flow settles in credits (1e11) — mirroring
    // `SendViewModel.amount` vs `amountCredits`.
    val amountDuffs = parseDashToDuffs(amountText)
    val amountCredits = parseDashToCredits(amountText)

    // Memo of a payment to somebody: UTF-8 BYTE length, like Rust. A shield
    // into this wallet takes none.
    val carriesMemo = flow == SendFlow.SHIELDED_TO_SHIELDED || shieldsToSomeoneElse
    val trimmedMemo = memoText.trim()
    val memoByteCount = trimmedMemo.toByteArray(Charsets.UTF_8).size
    val memoOverLimit = memoByteCount > MEMO_BYTE_LIMIT

    // Halo 2 prover readiness + consensus-pinned fee for the active
    // shielded flow (← ShieldedFundScreen's prover panel; iOS resolves the
    // same estimator in SendViewModel.estimateFee(for:)). Warms the prover
    // on first entry to a shielded flow so the spend doesn't pay the ~30s
    // key build inline.
    val proverReady by rememberProverReady(active = isShieldedFlow)
    // Re-key on the published protocol version too: the SDK learns the
    // network's version on a background refresh after the manager exists,
    // so an estimate produced before the ratchet completed was computed at
    // the seed version (← iOS SendTransactionView re-resolves on
    // `platformState.platformProtocolVersion` the same way).
    val protocolVersion by appState.platformProtocolVersion.collectAsStateWithLifecycle()
    // ...and re-read on every resume, because the flow alone can go stale:
    // that refresh republishes the unchanged seed when its proven fetch
    // fails, and the SDK independently ratchets its version from ANY
    // proof-verified query's response metadata without publishing at all.
    // The estimate is a pure handle lookup, so re-reading is free.
    val shieldedFeeEstimate by produceState<Long?>(
        initialValue = null,
        flow,
        shieldsToSomeoneElse,
        manager,
        protocolVersion,
        feeReadEpoch,
    ) {
        val activeManager = manager
        val kind = when (flow) {
            SendFlow.SHIELDED_TO_SHIELDED -> ShieldedProver.FeeKind.TransferOrShield
            SendFlow.SHIELDED_TO_PLATFORM -> ShieldedProver.FeeKind.Unshield
            SendFlow.SHIELDED_TO_CORE -> ShieldedProver.FeeKind.Withdrawal
            // The fee floor the identity must hold on top of the amount.
            SendFlow.IDENTITY_TO_SHIELDED -> ShieldedProver.FeeKind.ShieldFromIdentity
            // A shield from the Platform balance into this wallet has its own
            // preflight below; the SDK has none for one to someone else.
            SendFlow.PLATFORM_TO_SHIELDED ->
                if (shieldsToSomeoneElse) ShieldedProver.FeeKind.TransferOrShield else null
            SendFlow.CORE_TO_CORE, null -> null
        }
        value = if (activeManager != null && kind != null) {
            runCatching { activeManager.estimateShieldedFee(kind, 2) }.getOrNull()
        } else {
            null
        }
    }

    // What Rust says the Platform account can shield now, read again when its
    // balance changes and after a refused shield. Cached balances only: no
    // mnemonic is read (← SendViewModel.resolvePlatformShieldQuote).
    val shieldQuote by produceState<PlatformShieldQuote?>(
        initialValue = null,
        flow == SendFlow.PLATFORM_TO_SHIELDED,
        manager,
        platformBalance,
        protocolVersion,
        // A refused shield may have been refused for a new fee.
        formPayment.attempts,
    ) {
        val m = manager
        value = null
        if (flow == SendFlow.PLATFORM_TO_SHIELDED && m != null) value = PlatformShieldQuote.read(m, walletId)
    }

    val recipientKnown = addressType != DashAddressType.Unknown

    // Validated Core batch for CORE_TO_CORE: the ordered output list (primary
    // row + each additional row, in display order) or null if ANY row is
    // invalid (← SendViewModel.coreRecipientPlan / coreRecipients). "Valid"
    // per row = the address parses as a Core address on this network AND its
    // duffs amount is > 0. Built atomically so a single bad extra row blocks
    // the whole send rather than silently dropping an output.
    val coreRecipients: List<Pair<String, Long>>? = run {
        if (flow != SendFlow.CORE_TO_CORE) return@run null
        val out = ArrayList<Pair<String, Long>>(1 + additionalRecipients.size)
        val primaryDuffs = amountDuffs
        if (addressType !is DashAddressType.Core || primaryDuffs == null || primaryDuffs <= 0L) {
            return@run null
        }
        out.add(trimmedRecipient to primaryDuffs)
        for (row in additionalRecipients) {
            val addr = row.address.trim()
            val duffs = parseDashToDuffs(row.amountText)
            if (DashAddress.parse(addr, network) !is DashAddressType.Core ||
                duffs == null || duffs <= 0L
            ) {
                return@run null
            }
            out.add(addr to duffs)
        }
        out
    }
    val coreSendTotalDuffs = coreRecipients?.sumOf { it.second } ?: 0L

    // A restored form can still name a source that is not offered now (the
    // shielded source before its balance is known, for one). The flow is
    // derived from the selection, so it must not be sendable until the
    // source is offered again.
    val sourceOffered = selectedSource in availableSources
    // The exact fee and notes of a spend from the shielded balance, which runs
    // that plan only. Asked again when the balance moved or an attempt ended.
    val sweepsAll = sweepFlow != null && sweepFlow == flow?.name
    val planRequest = if (!sourceOffered || isBusy || (amountCredits == null && !sweepsAll)) null else {
        val credits = amountCredits.takeUnless { sweepsAll }
        when (flow) {
            SendFlow.SHIELDED_TO_SHIELDED ->
                ShieldedPlanRequest(walletKeyHex, ShieldedSpendKind.Transfer, credits, SHIELDED_SEND_ACCOUNT)
            SendFlow.SHIELDED_TO_PLATFORM ->
                ShieldedPlanRequest(walletKeyHex, ShieldedSpendKind.Unshield, credits, SHIELDED_SEND_ACCOUNT)
            SendFlow.SHIELDED_TO_CORE -> ShieldedPlanRequest(
                walletKeyHex, ShieldedSpendKind.Withdrawal, credits, SHIELDED_SEND_ACCOUNT,
                toCoreAddress = trimmedRecipient,
            )
            SendFlow.CORE_TO_CORE, SendFlow.PLATFORM_TO_SHIELDED, SendFlow.IDENTITY_TO_SHIELDED, null -> null
        }
    }
    val shieldedPlan =
        rememberShieldedPlan(planRequest, manager, shieldedSpendable, protocolVersion, formPayment.attempts)
    val spendPlan = shieldedPlan.planFor(planRequest)
    LaunchedEffect(spendPlan, sweepsAll) {
        if (sweepsAll && spendPlan != null) amountText = KeyLimitsFormatting.dashNumber(spendPlan.amount.toULong())
    }
    val canSend = sendPermittedAfter(paymentFailure) && formPayment.permitsPayment && sourceOffered && when (flow) {
        SendFlow.CORE_TO_CORE -> coreRecipients != null
        SendFlow.SHIELDED_TO_SHIELDED ->
            shieldedTransferOffered(transfer, transferHold, earlierVersionHold) &&
                spendPlan != null && !memoOverLimit
        SendFlow.PLATFORM_TO_SHIELDED -> (amountCredits ?: 0) > 0 && when (shownShieldRecipient) {
            ShieldRecipient.OWN ->
                shieldQuote is PlatformShieldQuote.Known && shieldQuote?.refusal(amountCredits) == null
            // Paid from the account's P2PKH addresses.
            ShieldRecipient.SOMEONE_ELSE -> (platformFunds?.classical ?: 0) > 0 && !memoOverLimit
            ShieldRecipient.NOT_KNOWN -> false
        }
        SendFlow.SHIELDED_TO_PLATFORM, SendFlow.SHIELDED_TO_CORE -> spendPlan != null
        // An identity is picked and the fee floor is known. Whether the
        // identity covers amount plus fee is Rust's check against its
        // proved balance, made before anything is saved.
        SendFlow.IDENTITY_TO_SHIELDED ->
            selectedIdentity != null && (amountCredits ?: 0) > 0 && shieldedFeeEstimate != null &&
                shownShieldRecipient != ShieldRecipient.NOT_KNOWN && !(shieldsToSomeoneElse && memoOverLimit)
        null -> false
    }

    // A shielded spend proves for tens of seconds; leaving the screen would
    // drop its result and allow a second one (← interactiveDismissDisabled).
    BackHandler(enabled = isBusy) {}

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Send Dash") },
                navigationIcon = {
                    IconButton(onClick = { navController.popBackStack() }, enabled = !isBusy) {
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
            // First, so that it is seen without scrolling.
            ShieldedTransferHoldSection(
                transferHold,
                network,
                isRunning = transfer is ShieldedTransferCoordinator.State.InFlight,
                earlier = earlierVersionHold,
                // The routes the wallet can refuse for it.
                tellsReadFailure = flow == SendFlow.SHIELDED_TO_SHIELDED ||
                    flow == SendFlow.PLATFORM_TO_SHIELDED || flow == SendFlow.IDENTITY_TO_SHIELDED,
            )

            if (contact != null) {
                ContactRecipientSection(contact, contactAddress, isRead = isContactAddressRead)
            } else FormSection(title = "Recipient") {
                OutlinedTextField(
                    value = recipient,
                    onValueChange = { recipient = it },
                    label = { Text("Dash address") },
                    singleLine = true,
                    isError = trimmedRecipient.isNotEmpty() && !recipientKnown,
                    supportingText = {
                        // Address-family badge (← AddressTypeBadge).
                        if (trimmedRecipient.isNotEmpty()) {
                            Text(
                                when (addressType) {
                                    is DashAddressType.Core -> "Core Address"
                                    is DashAddressType.Platform -> "Platform Address"
                                    is DashAddressType.Orchard -> "Shielded Address"
                                    DashAddressType.Unknown -> "Not a valid Dash address"
                                },
                                modifier = Modifier.testTag("send.addressTypeBadge"),
                            )
                        }
                    },
                    trailingIcon = {
                        IconButton(
                            onClick = { navController.navigate(QrScanner) },
                            modifier = Modifier.testTag("send.scanQrButton"),
                        ) {
                            Icon(Icons.Default.QrCodeScanner, contentDescription = "Scan QR code")
                        }
                    },
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(vertical = 8.dp)
                        .testTag("send.recipientField"),
                )
            }

            FormSection(title = "Amount") {
                OutlinedTextField(
                    value = amountText,
                    onValueChange = {
                        amountText = it
                        sweepFlow = null
                    },
                    label = { Text("Amount (DASH)") },
                    singleLine = true,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal),
                    isError = amountText.isNotBlank() &&
                        (if (isShieldedFlow) amountCredits else amountDuffs) == null,
                    supportingText = {
                        if (amountText.isNotBlank()) {
                            if (isShieldedFlow && amountCredits == null) {
                                Text("Enter a positive amount with at most 11 decimals")
                            } else if (!isShieldedFlow && amountDuffs == null) {
                                Text("Enter a positive amount with at most 8 decimals")
                            }
                        }
                    },
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(vertical = 8.dp)
                        .testTag("send.amountField"),
                )
                if (isShieldedFlow) {
                    amountCredits?.let { LabeledContent("Credits", it.toString()) }
                    if (contact != null) BelowFeeHint(amountCredits, fee = shieldedFeeEstimate)
                } else {
                    amountDuffs?.let { LabeledContent("Duffs", it.toString()) }
                }
            }

            // Additional recipients (CORE_TO_CORE only, ← the iOS
            // `additionalRecipientsSection`): extra address/amount rows the
            // batch appends as extra outputs of the same L1 tx (CORE-10). Each
            // row has its own Core-address + amount validation via
            // `coreRecipients`; the Rust coin-selector handles any output count.
            if (flow == SendFlow.CORE_TO_CORE) {
                FormSection(title = "Additional Recipients") {
                    additionalRecipients.forEachIndexed { index, row ->
                        Row(
                            modifier = Modifier.fillMaxWidth().padding(vertical = 4.dp),
                            verticalAlignment = Alignment.Top,
                        ) {
                            Column(modifier = Modifier.weight(1f)) {
                                OutlinedTextField(
                                    value = row.address,
                                    onValueChange = { row.address = it },
                                    label = { Text("Dash address") },
                                    singleLine = true,
                                    isError = row.address.trim().isNotEmpty() &&
                                        DashAddress.parse(row.address.trim(), network)
                                        !is DashAddressType.Core,
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .testTag("send.extraRecipient.$index.address"),
                                )
                                OutlinedTextField(
                                    value = row.amountText,
                                    onValueChange = { row.amountText = it },
                                    label = { Text("Amount (DASH)") },
                                    singleLine = true,
                                    keyboardOptions = KeyboardOptions(
                                        keyboardType = KeyboardType.Decimal,
                                    ),
                                    isError = row.amountText.isNotBlank() &&
                                        (parseDashToDuffs(row.amountText)?.let { it <= 0L } ?: true),
                                    modifier = Modifier
                                        .fillMaxWidth()
                                        .padding(top = 4.dp)
                                        .testTag("send.extraRecipient.$index.amount"),
                                )
                            }
                            IconButton(
                                onClick = { additionalRecipients.removeAt(index) },
                                modifier = Modifier.testTag("send.extraRecipient.$index.remove"),
                            ) {
                                Icon(Icons.Default.Close, contentDescription = "Remove recipient")
                            }
                        }
                    }
                    TextButton(
                        onClick = { additionalRecipients.add(AdditionalRecipient()) },
                        modifier = Modifier.testTag("send.addRecipient"),
                    ) {
                        Icon(Icons.Default.Add, contentDescription = null)
                        Text("Add recipient", modifier = Modifier.padding(start = 8.dp))
                    }
                }
            }

            // Send From (← the iOS "Send From" section) — only shown once
            // the recipient resolves and more than one source can fund it.
            // Also shown when the user's own source is not offered now, so
            // another one can be picked.
            if (contact != null) ContactSourceSection()
            val chosenSourceNotOffered = sourceChosenByUser && !sourceOffered
            if (availableSources.size > 1 || (chosenSourceNotOffered && availableSources.isNotEmpty())) {
                FormSection(title = "Send From") {
                    if (chosenSourceNotOffered) {
                        Text(
                            "${selectedSource.label} is not available right now. Send is " +
                                "off until it is, or pick another source.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                    SingleChoiceSegmentedButtonRow(modifier = Modifier.fillMaxWidth()) {
                        availableSources.forEachIndexed { index, source ->
                            SegmentedButton(
                                selected = selectedSource == source,
                                onClick = {
                                    selectedSource = source
                                    sourceChosenByUser = true
                                },
                                shape = SegmentedButtonDefaults.itemShape(
                                    index,
                                    availableSources.size,
                                ),
                                modifier = Modifier.testTag("send.source.${source.label.lowercase()}"),
                            ) { Text(source.label) }
                        }
                    }
                }
            }

            // Source identity (identity → shielded only, ← SendTransactionView
            // .identitySourceSection): this wallet's identities with a balance.
            if (flow == SendFlow.IDENTITY_TO_SHIELDED) {
                FormSection(title = "Source Identity") {
                    AccessiblePicker(
                        label = "Identity",
                        options = listOf<String?>(null) + eligibleIdentities.map { it.idHex },
                        selected = selectedIdentity?.idHex,
                        optionLabel = { hex ->
                            eligibleIdentities.firstOrNull { it.idHex == hex }
                                ?.let { "${it.label}: ${formatCreditsExact(it.balance)}" }
                                ?: "Select…"
                        },
                        modifier = Modifier.fillMaxWidth().padding(vertical = 8.dp),
                        testTag = "send.identitySourcePicker",
                        // The identity that pays is captured at the tap.
                        enabled = !isBusy,
                        optionTestTag = { hex ->
                            eligibleIdentities.firstOrNull { it.idHex == hex }
                                ?.let { "send.identitySource.identity.${it.base58}" }
                                ?: "send.identitySource.none"
                        },
                    ) { selectedIdentityHex = it }
                    if (shieldedFeeEstimate == null) {
                        Text(
                            IdentityShieldMessages.FEE_FLOOR_UNAVAILABLE,
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.tertiary,
                        )
                    }
                    Text(
                        IdentityShieldMessages.FOOTER,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }

            // Memo (← SendTransactionView's Memo section): the on-chain note
            // carries an optional 32-byte UTF-8 memo. Not for a shield into
            // this wallet, which would drop it.
            if (carriesMemo) {
                FormSection(title = "Memo (optional)") {
                    OutlinedTextField(
                        value = memoText,
                        onValueChange = { memoText = it },
                        label = { Text("Note for the recipient") },
                        singleLine = true,
                        isError = memoOverLimit,
                        supportingText = {
                            Text(
                                "$memoByteCount/$MEMO_BYTE_LIMIT bytes",
                                color = if (memoOverLimit) {
                                    MaterialTheme.colorScheme.error
                                } else {
                                    MaterialTheme.colorScheme.onSurfaceVariant
                                },
                            )
                        },
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(vertical = 8.dp)
                            .testTag("send.memoField"),
                    )
                }
            }

            FormSection(title = "Summary") {
                flow?.let {
                    LabeledContent("Transaction type", it.displayName)
                }
                if (shieldsToSomeoneElse) {
                    Text(
                        shieldToSomeoneElseNotice(fromIdentity = flow == SendFlow.IDENTITY_TO_SHIELDED),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.testTag("shieldToRecipient.notice"),
                    )
                }
                LabeledContent(
                    "Spendable",
                    when (selectedSource) {
                        FundSource.CORE -> balance?.let { formatDuffs(it.confirmed) } ?: "—"
                        FundSource.PLATFORM -> formatCredits(
                            if (shieldsToSomeoneElse) platformFunds?.classical ?: 0L else platformBalance,
                        )
                        FundSource.SHIELDED ->
                            shieldedSpendable?.let { formatCredits(it) } ?: "—"
                        FundSource.IDENTITY ->
                            selectedIdentity?.let { formatCreditsExact(it.balance) } ?: "Unknown"
                    },
                )
                // Shown whatever the source: with every note held, the
                // shielded source is not offered at all.
                if (hasShielded && shieldedHeld > 0) {
                    LabeledContent(
                        "Shielded, held by an unsettled payment",
                        formatCredits(shieldedHeld),
                        modifier = Modifier.testTag("send.shieldedHeld"),
                    )
                }
                // Multi-output batch total (← the iOS "Outputs" summary's
                // Total row): the sum across every output of this one L1 tx.
                if (flow == SendFlow.CORE_TO_CORE && (coreRecipients?.size ?: 0) > 1) {
                    LabeledContent(
                        "Total to send (${coreRecipients?.size} outputs)",
                        formatDuffs(coreSendTotalDuffs),
                    )
                }
                if (flow == SendFlow.PLATFORM_TO_SHIELDED && !shieldsToSomeoneElse) {
                    PlatformShieldQuoteRows(shieldQuote, amountCredits)
                    LabeledContent("Halo 2 prover", if (proverReady) "Ready" else "Preparing…")
                } else if (isShieldedFlow) {
                    // Consensus-pinned flat shielded fee in credits (2-action
                    // single-note spend with change), from the Rust estimator:
                    // what is known before a spend of the pool is planned.
                    if (spendPlan == null) {
                        LabeledContent(
                            if (isShieldFlow) "Fee (at least)" else "Estimated fee",
                            shieldedFeeEstimate?.let { formatCredits(it) } ?: "—",
                        )
                    }
                    if (!isShieldFlow) ShieldedPlanRows(shieldedPlan, planRequest, onMax = { sweepFlow = flow?.name })
                    LabeledContent(
                        "Halo 2 prover",
                        if (proverReady) "Ready" else "Preparing…",
                    )
                    if (flow == SendFlow.SHIELDED_TO_CORE) {
                        // ← SendTransactionView's shielded→Core rows, at the
                        // SDK default rate Rust owns.
                        WithdrawalPayoutRows(
                            amountCredits,
                            rememberWithdrawalPayout(amountCredits, manager),
                            testTagPrefix = "send",
                        )
                        WithdrawalCoreFeeNote()
                    }
                } else {
                    // Static Core fee estimate (← SendFlow.coreToCore.estimatedFee).
                    LabeledContent("Estimated fee", formatDuffs(500_000))
                }
            }

            if (trimmedRecipient.isNotEmpty() && recipientKnown && availableSources.isEmpty()) {
                // The funding advice is for a balance known to be zero. While
                // the shielded balance has not been read yet, say that.
                val shieldedNotKnown = hasShielded && shieldedSpendable == null
                Text(
                    when (addressType) {
                        is DashAddressType.Orchard, is DashAddressType.Platform ->
                            if (shieldedNotKnown) {
                                "The shielded balance is not known yet."
                            } else {
                                "No spendable shielded balance to fund this send — " +
                                    "shield funds first (Wallet → Shielded Balance → Fund Shielded)." +
                                    if (addressType is DashAddressType.Platform) {
                                        " To pay it from the Platform balance, use Wallet → " +
                                            "Platform Balance → Transfer."
                                    } else {
                                        ""
                                    }
                            }
                        else -> "No spendable balance to fund this send."
                    },
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }

            SubmitButton(
                text = "Send",
                isLoading = isBusy,
                enabled = canSend && !isBusy,
                modifier = Modifier
                    .fillMaxWidth()
                    .testTag("send.submitButton"),
            ) {
                // A failure that may have left the wallet or holds a lock
                // stays stored: never pay again from this form.
                if (!sendPermittedAfter(paymentFailure) || !formPayment.permitsPayment) return@SubmitButton
                val activeManager = manager
                if (activeManager == null || flow == null || !sourceOffered) {
                    error = "Wallet is not ready. Try again in a moment."
                    return@SubmitButton
                }
                // The identity selected at the tap pays, and only while it is
                // still the selected one (← SendViewModel.identityToSend).
                val tappedIdentityHex = selectedIdentityHex
                // The fee on screen at the tap is the one the user approved.
                val tappedShieldQuote = (shieldQuote as? PlatformShieldQuote.Known)?.preflight
                // So is the plan: it is spent as it was shown, or not at all.
                val tappedPlan = spendPlan
                isSending = true
                paymentFailure = null
                // What the form said of the recipient at the tap; the wallet is
                // asked again before the shield (← SendViewModel.shieldRecipient).
                val tappedShieldRecipient = shownShieldRecipient
                scope.launch {
                    try {
                        // The values this handler captured are those of the
                        // last composition. A balance update can land after
                        // it and before this tap is handled, so a shielded
                        // spend reads the balance as it is now.
                        if (selectedSource == FundSource.SHIELDED) {
                            val spendableNow = container.shieldedService
                                .accountBalance(walletId, SHIELDED_SEND_ACCOUNT)
                                .first()
                            if (spendableNow == null || spendableNow <= 0L) {
                                error = "The shielded balance changed. Check the " +
                                    "source and tap Send again."
                                return@launch
                            }
                        }
                        when (flow) {
                            SendFlow.CORE_TO_CORE -> {
                                val wallet = managed
                                val outputs = coreRecipients
                                if (wallet == null || outputs == null) {
                                    error = "Wallet is not ready. Try again in a moment."
                                    return@launch
                                }
                                // One L1 tx, N outputs (primary + additionals) —
                                // the batch is already fully validated (CORE-10).
                                sentTxidHex = wallet.sendToAddresses(
                                    recipients = outputs,
                                    network = network,
                                    coreSignerHandle = activeManager.mnemonicResolverHandle,
                                )
                            }

                            SendFlow.PLATFORM_TO_SHIELDED -> {
                                val credits = amountCredits
                                if (credits == null) {
                                    error = "Invalid recipient or amount"
                                    return@launch
                                }
                                // Shield from Platform balance (Type 15): into
                                // this wallet (SH-03), or straight to someone
                                // else's shielded address (SH-35).
                                val to = shieldRecipient(activeManager, walletId, recipientRaw)
                                shieldRecipientRefusal(to, tappedShieldRecipient)?.let {
                                    error = it
                                    return@launch
                                }
                                if (to == ShieldRecipient.SOMEONE_ELSE && recipientRaw != null) {
                                    val memo = trimmedMemo.ifEmpty { null }
                                    formPayment.submitWithNote(failureOf = ShieldedTransferHoldText::poolPaymentFailure) {
                                        activeManager.shieldedShieldToRecipient(
                                            walletId = walletId,
                                            recipientRaw43 = recipientRaw,
                                            amount = credits,
                                            paymentAccount = PLATFORM_SHIELD_ACCOUNT,
                                            memo = memo,
                                        )
                                        SHIELDED_TO_SOMEONE_ELSE
                                    }
                                    return@launch
                                }
                                // The fee the screen shows is the limit: Rust
                                // plans the inputs again and refuses, before
                                // signing, a shield that would keep more.
                                if (tappedShieldQuote == null) {
                                    error = "The fee of this shield is not known yet, so nothing was sent."
                                    return@launch
                                }
                                // A refusal shows the new fee; a second tap accepts it.
                                formPayment.submitWithNote(failureOf = ShieldedTransferHoldText::poolPaymentFailure) {
                                    activeManager.shieldedShieldWithP2pqkh(
                                        walletId = walletId,
                                        amount = credits,
                                        paymentAccount = PLATFORM_SHIELD_ACCOUNT,
                                        maxFeeCredits = tappedShieldQuote.feeReserveCredits,
                                    )
                                    "Shielding complete"
                                }
                            }

                            SendFlow.SHIELDED_TO_SHIELDED -> {
                                if (recipientRaw == null || tappedPlan == null) {
                                    error = "Invalid recipient or amount"
                                    return@launch
                                }
                                if (contact != null) {
                                    val refusal = contactPaymentRefusal(recipientRaw) { readContactAddress() }
                                    if (refusal != null) {
                                        contactRefusal = refusal
                                        return@launch
                                    }
                                }
                                // The call and its outcome belong to the
                                // coordinator, not to this form.
                                val started = transferCoordinator.start(walletKeyHex) {
                                    activeManager.shieldedTransfer(
                                        walletId = walletId,
                                        recipientRaw43 = recipientRaw,
                                        amount = tappedPlan.amount,
                                        account = SHIELDED_SEND_ACCOUNT,
                                        memo = trimmedMemo.ifEmpty { null },
                                        plan = tappedPlan,
                                    )
                                }
                                if (!started) error = ShieldedTransferHoldText.NOT_STARTED
                            }

                            SendFlow.SHIELDED_TO_PLATFORM -> {
                                if (tappedPlan == null) {
                                    error = "Invalid amount"
                                    return@launch
                                }
                                // The bech32m string is forwarded as-is —
                                // Rust parses + network-checks it.
                                formPayment.submitWithNote {
                                    activeManager.shieldedUnshield(
                                        walletId = walletId,
                                        toPlatformAddress = trimmedRecipient,
                                        amount = tappedPlan.amount,
                                        account = SHIELDED_SEND_ACCOUNT,
                                        plan = tappedPlan,
                                    )
                                    "Unshield complete"
                                }
                            }

                            SendFlow.SHIELDED_TO_CORE -> {
                                if (tappedPlan == null) {
                                    error = "Invalid amount"
                                    return@launch
                                }
                                formPayment.submitWithNote {
                                    activeManager.shieldedWithdraw(
                                        walletId = walletId,
                                        toCoreAddress = trimmedRecipient,
                                        amount = tappedPlan.amount,
                                        coreFeePerByte = tappedPlan.coreFeePerByte,
                                        account = SHIELDED_SEND_ACCOUNT,
                                        plan = tappedPlan,
                                    )
                                    WithdrawalPayoutText.submitted(tappedPlan.amount, activeManager)
                                }
                            }

                            SendFlow.IDENTITY_TO_SHIELDED -> {
                                val credits = amountCredits
                                if (credits == null) {
                                    error = "Invalid amount"
                                    return@launch
                                }
                                val to = shieldRecipient(activeManager, walletId, recipientRaw)
                                shieldRecipientRefusal(to, tappedShieldRecipient)?.let {
                                    error = it
                                    return@launch
                                }
                                val other = recipientRaw.takeIf { to == ShieldRecipient.SOMEONE_ELSE }
                                val identityHex = tappedIdentityHex
                                if (identityHex == null || identityHex != selectedIdentityHex) {
                                    error = IdentityShieldMessages.IDENTITY_CHANGED
                                    return@launch
                                }
                                // Signed with the identity's TRANSFER key by
                                // the manager's identity signer. The call and
                                // its outcome belong to the coordinator, not
                                // to this screen.
                                val key = ShieldedIdentityPaymentCoordinator.Key(
                                    ShieldedIdentityPaymentCoordinator.Kind.SHIELD_FROM_IDENTITY,
                                    walletKeyHex,
                                    identityHex,
                                )
                                val started = paymentCoordinator.start(key, credits) {
                                    try {
                                        if (other != null) {
                                            activeManager.shieldedShieldFromIdentityToRecipient(
                                                walletId = walletId,
                                                identityId = identityHex.hexToBytes(),
                                                recipientRaw43 = other,
                                                amount = credits,
                                                memo = trimmedMemo.ifEmpty { null },
                                            )
                                        } else {
                                            activeManager.shieldedShieldFromIdentity(
                                                walletId = walletId,
                                                identityId = identityHex.hexToBytes(),
                                                amount = credits,
                                            )
                                        }
                                        IdentityShieldMessages.outcome(null)
                                    } catch (e: Exception) {
                                        IdentityShieldMessages.outcome(e)
                                    }
                                }
                                if (!started) error = IdentityShieldMessages.ALREADY_RUNNING
                            }
                        }
                    } catch (t: Throwable) {
                        // Every flow (Core, Platform, shielded) presents an SDK
                        // failure by its payment class (← SendViewModel.swift);
                        // anything else is this screen's own input check.
                        val failure = PaymentFailure.ofPayment(t)
                        if (failure != null) {
                            paymentFailure = failure
                        } else {
                            error = t.message ?: "Failed to send the transaction."
                        }
                    } finally {
                        isSending = false
                    }
                }
            }
        }
    }

    sentTxidHex?.let { txid ->
        androidx.compose.material3.AlertDialog(
            onDismissRequest = {
                sentTxidHex = null
                navController.popBackStack()
            },
            title = { Text("Payment Sent") },
            text = {
                Text(
                    "Your transaction was signed and broadcast.\n\nTxid:\n$txid",
                    modifier = Modifier.testTag("send.successTxid"),
                )
            },
            confirmButton = {
                androidx.compose.material3.TextButton(
                    onClick = {
                        sentTxidHex = null
                        navController.popBackStack()
                    },
                ) { Text("Done") }
            },
        )
    }

    // Shielded-flow outcome (no txid to show — the transition settles on
    // Platform; the note/balance change arrives on the next shielded sync).
    val doneMessage = if (formPayment.isDone) formPayment.doneNote ?: "The payment went through." else null
    doneMessage?.let { message ->
        androidx.compose.material3.AlertDialog(
            onDismissRequest = { navController.popBackStack() },
            title = { Text("Success") },
            text = {
                Text(message, modifier = Modifier.testTag("send.successMessage"))
            },
            confirmButton = {
                androidx.compose.material3.TextButton(
                    onClick = { navController.popBackStack() },
                ) { Text("Done") }
            },
        )
    }

    ShieldedTransferOutcome(
        transfer,
        onTold = { transferCoordinator.told(walletKeyHex) },
        onLeave = { navController.popBackStack() },
    )
    contactRefusal?.let { refusal ->
        ContactPaymentRefusalDialog(refusal) {
            contactRefusal = null
            navController.popBackStack()
        }
    }

    (paymentFailure ?: formPayment.failure)?.let { failure ->
        // A failure that holds its slot closes the form and stays stored (it
        // may have left the wallet, or holds a lock); a NOT_SENT one is
        // cleared, leaving the form open for a corrected request.
        val acknowledge: () -> Unit = {
            if (failure.holdsSlot) {
                navController.popBackStack()
            } else {
                paymentFailure = null
                formPayment.dismissError()
                formPayment.release()
            }
        }
        androidx.compose.material3.AlertDialog(
            onDismissRequest = acknowledge,
            title = { Text(failure.title) },
            text = {
                // The view model words a fee above the shown limit itself.
                Text(
                    formPayment.error?.takeIf { paymentFailure == null } ?: failure.message,
                    modifier = Modifier.testTag("send.paymentFailure"),
                )
            },
            confirmButton = {
                androidx.compose.material3.TextButton(onClick = acknowledge) { Text("OK") }
            },
        )
    }
    // An identity shield is never reported as a success: a returned call is
    // submitted, and one that may have gone through is not confirmed yet
    // (← SendTransactionView's "Submitted" / "Not Confirmed Yet" alerts).
    identityShieldStates.entries
        .firstOrNull { it.value is ShieldedIdentityPaymentCoordinator.State.Done }
        ?.let { (key, state) ->
            val outcome = (state as ShieldedIdentityPaymentCoordinator.State.Done).outcome
            if (outcome is ShieldedPaymentOutcome.Failed) {
                ErrorAlertDialog(
                    message = outcome.message,
                    onDismiss = { paymentCoordinator.acknowledge(key) },
                )
            } else {
                val submitted = outcome == ShieldedPaymentOutcome.Submitted
                val close = {
                    paymentCoordinator.acknowledge(key)
                    navController.popBackStack()
                    Unit
                }
                androidx.compose.material3.AlertDialog(
                    onDismissRequest = close,
                    title = { Text(if (submitted) "Submitted" else "Not Confirmed Yet") },
                    text = {
                        Text(
                            if (submitted) {
                                IdentityShieldMessages.SUBMITTED
                            } else {
                                IdentityShieldMessages.MAY_HAVE_GONE_THROUGH
                            },
                            modifier = Modifier.testTag(
                                if (submitted) "send.submittedMessage" else "send.unconfirmedMessage",
                            ),
                        )
                    },
                    confirmButton = { TextButton(onClick = close) { Text("Done") } },
                )
            }
        }

    ErrorAlertDialog(
        // A failure of the payment itself has its own alert above.
        message = error ?: formPayment.error?.takeIf { formPayment.failure == null },
        onDismiss = {
            error = null
            formPayment.dismissError()
        },
    )
}

/**
 * Whether Send may submit after [failure], the last one this form stored:
 * never while it holds its slot ([PaymentFailure.holdsSlot]).
 * ← Swift `SendViewModel.isHeldByPaymentFailure`.
 */
internal fun sendPermittedAfter(failure: PaymentFailure?): Boolean = PaymentFailure.permitsFreshPayment(failure)

