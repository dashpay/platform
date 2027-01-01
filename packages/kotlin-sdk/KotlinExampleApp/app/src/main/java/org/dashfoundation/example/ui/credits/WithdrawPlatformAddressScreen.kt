package org.dashfoundation.example.ui.credits

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.CancellationException
import org.dashfoundation.dashsdk.wallet.P2pqkhWithdrawalPreflight
import org.dashfoundation.dashsdk.wallet.WithdrawalFees
import org.dashfoundation.dashsdk.wallet.preflightWithdrawalWithP2pqkh
import org.dashfoundation.dashsdk.wallet.withdrawWithP2pqkh
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.ui.components.ErrorAlertDialog
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.components.PaymentHoldSection
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.ui.components.WithdrawalCoreFeeNote
import org.dashfoundation.example.ui.components.WithdrawalPayoutRows
import org.dashfoundation.example.ui.components.rememberWithdrawalPayout
import org.dashfoundation.example.util.DashAddress
import org.dashfoundation.example.util.DashAddressType
import org.dashfoundation.example.util.formatCredits
import org.dashfoundation.example.util.hexToBytes

/**
 * Wallet-signed withdrawal of Platform-address (DIP-17) credits to a Core
 * L1 address — port of `WithdrawPlatformAddressView.swift` (ADDR-04). Drives
 * [withdrawWithP2pqkh] with the wallet's platform-address signer: Rust draws
 * from the account's post-quantum (P2PQKH) addresses as well as its P2PKH
 * ones. Full-account-balance AUTO withdrawal (no amount field); the Core
 * address is checked with Rust's `Address.validate` for the active network.
 *
 * Submit is gated on a [preflightWithdrawalWithP2pqkh] whose
 * `canWithdraw` flag is authoritative — the preflight re-reads on-chain
 * balances and sizes the same plan the spend would, so the gate can't
 * approve what the spend rejects. The offered fee-per-byte values are the
 * non-zero Fibonacci rates DPP accepts (any other rate deterministically
 * fails structure validation on submit).
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun WithdrawPlatformAddressScreen(walletIdHex: String, navController: NavHostController) {
    val walletId = remember(walletIdHex) { walletIdHex.hexToBytes() }
    val container = LocalAppContainer.current
    val network by LocalAppState.current.currentNetwork.collectAsStateWithLifecycle()
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val wallet = rememberManagedWalletFor(walletId)

    // Source accounts = the accounts holding credits, on either address type.
    val sourceAccounts = rememberPlatformAccountFunds(walletId)
    var sourceAccountIndex by remember { mutableStateOf<Int?>(null) }
    LaunchedEffect(sourceAccounts) {
        if (sourceAccountIndex == null) sourceAccountIndex = sourceAccounts.firstOrNull()?.accountIndex
    }

    var coreFeePerByte by remember { mutableStateOf(WithdrawalFees.defaultCoreFeePerByte) }
    var toAddress by rememberSaveable { mutableStateOf("") }
    var preflight by remember { mutableStateOf<P2pqkhWithdrawalPreflight?>(null) }
    val payment = paymentFormViewModel()

    // Recompute the preflight on appear and on any source/fee change — the
    // gate must reflect what the spend would accept (← Swift recomputePreflight).
    // When the account can't fund a withdrawal it carries Rust's reason.
    // An ended attempt runs it again: it may have been refused for new figures.
    LaunchedEffect(wallet, manager, sourceAccountIndex, coreFeePerByte, payment.attempts) {
        val w = wallet
        val mgr = manager
        val acct = sourceAccountIndex
        preflight = if (w != null && mgr != null && acct != null) {
            runCatching { w.preflightWithdrawalWithP2pqkh(acct, coreFeePerByte, mgr.signerHandle) }.getOrNull()
        } else {
            null
        }
    }

    val trimmedAddr = toAddress.trim()
    // Rust checks the checksum and the network (← Address.validate).
    val addressLooksValid = remember(trimmedAddr, network) {
        DashAddress.parse(trimmedAddr, network) is DashAddressType.Core
    }
    val canSubmit = payment.permitsPayment && wallet != null && manager != null && sourceAccountIndex != null &&
        addressLooksValid && preflight?.canWithdraw == true

    // Leaving would drop the outcome of a running payment.
    BackHandler(enabled = payment.isSubmitting) {}

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Withdraw Platform Credits") },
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
            FormSection(title = "Source Account") {
                if (sourceAccounts.isEmpty()) {
                    Text(
                        "No platform account with a balance. Sync first.",
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                } else {
                    sourceAccounts.forEach { funds ->
                        val index = funds.accountIndex
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            modifier = Modifier
                                .fillMaxWidth()
                                .selectable(
                                    selected = sourceAccountIndex == index,
                                    onClick = { sourceAccountIndex = index },
                                )
                                .testTag("withdrawPlatform.account.$index"),
                        ) {
                            RadioButton(
                                selected = sourceAccountIndex == index,
                                onClick = { sourceAccountIndex = index },
                            )
                            Text("Account $index — ${formatCredits(funds.total)}")
                        }
                    }
                    PostQuantumPart(
                        sourceAccounts.firstOrNull { it.accountIndex == sourceAccountIndex },
                        "withdrawPlatform",
                    )
                }
            }

            FormSection(title = "Destination") {
                OutlinedTextField(
                    value = toAddress,
                    onValueChange = { toAddress = it },
                    label = { Text("Core (L1) Dash address") },
                    singleLine = true,
                    isError = trimmedAddr.isNotEmpty() && !addressLooksValid,
                    supportingText = {
                        if (trimmedAddr.isNotEmpty() && !addressLooksValid) {
                            Text("Not a valid Dash address")
                        }
                    },
                    modifier = Modifier.fillMaxWidth().testTag("withdrawPlatform.address"),
                )
            }

            FormSection(title = "Core fee per byte: $coreFeePerByte duffs") {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    modifier = Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
                ) {
                    fibonacciFeeRates(MAX_FEE_PER_BYTE).forEach { rate ->
                        FilterChip(
                            selected = coreFeePerByte == rate,
                            onClick = { coreFeePerByte = rate },
                            label = { Text(rate.toString()) },
                            modifier = Modifier.testTag("withdrawPlatform.feeRate.$rate"),
                        )
                    }
                }
            }

            FormSection(title = "Preflight") {
                val pf = preflight
                when {
                    pf == null -> LabeledContent("Status", "Estimating…")
                    pf.canWithdraw -> {
                        LabeledContent("Reserved for Core", formatCredits(pf.netWithdrawable))
                        LabeledContent("Platform fee (estimated)", formatCredits(pf.estimatedFee))
                        WithdrawalPayoutRows(
                            pf.netWithdrawable,
                            rememberWithdrawalPayout(pf.netWithdrawable, manager, coreFeePerByte),
                            testTagPrefix = "withdrawPlatform",
                        )
                        WithdrawalCoreFeeNote(coreFeePerByte)
                    }
                    else -> {
                        LabeledContent("Status", "Cannot withdraw from this account right now")
                        pf.reason?.let { reason ->
                            Text(
                                reason,
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                modifier = Modifier.testTag("withdrawPlatform.preflightReason"),
                            )
                        }
                    }
                }
            }

            if (payment.isDone) {
                Text(
                    "Withdrawal submitted. The L1 payout is processed asynchronously " +
                        "by the network and may take a while to appear on-chain.",
                    color = MaterialTheme.colorScheme.primary,
                    modifier = Modifier.testTag("withdrawPlatform.done"),
                )
            }

            payment.failure?.takeIf { it.holdsSlot }?.let {
                PaymentHoldSection("Withdrawal on hold", it, testTagPrefix = "withdrawPlatform", onRelease = payment::release)
            }

            SubmitButton(
                text = "Withdraw Credits",
                isLoading = payment.isSubmitting,
                enabled = canSubmit,
                modifier = Modifier.fillMaxWidth().testTag("withdrawPlatform.submit"),
            ) {
                val shown = preflight ?: return@SubmitButton
                val mgr = manager ?: return@SubmitButton
                val w = wallet ?: return@SubmitButton
                val acct = sourceAccountIndex ?: return@SubmitButton
                val fee = coreFeePerByte
                // Re-run the preflight as a consent guard: the amount and the
                // fee may have drifted while the screen was open (← Swift
                // submit()). It sends nothing, so its failure holds nothing.
                val check: suspend () -> String? = {
                    try {
                        withdrawalChangeNotice(shown, w.preflightWithdrawalWithP2pqkh(acct, fee, mgr.signerHandle))
                    } catch (e: CancellationException) {
                        throw e
                    } catch (e: Exception) {
                        "The withdrawal could not be checked, so nothing was sent: ${e.message}"
                    }
                }
                payment.submit(check) {
                    w.withdrawWithP2pqkh(
                        accountIndex = acct,
                        coreAddress = trimmedAddr,
                        coreFeePerByte = fee,
                        // Rust plans again when it runs: never above the fee shown.
                        maxFeeCredits = shown.estimatedFee,
                    )
                }
            }
        }
    }

    ErrorAlertDialog(message = payment.error, onDismiss = payment::dismissError)
}

/**
 * Why a withdrawal the user saw as [shown] must not go as [recheck] now says
 * it would, or null when nothing changed: the amount and the fee are the ones
 * the user approved.
 */
internal fun withdrawalChangeNotice(shown: P2pqkhWithdrawalPreflight, recheck: P2pqkhWithdrawalPreflight): String? = when {
    !recheck.canWithdraw ->
        "Withdrawal no longer available for this account. ${recheck.reason.orEmpty()}".trim()
    recheck != shown ->
        "The amount or the fee changed since it was shown. Review the new figures and confirm again. Nothing was sent."
    else -> null
}

/**
 * App-side ceiling for the offered Fibonacci fee rates (← Swift `maxFeePerByte`,
 * 10,000: about 70× the default, well above any legitimate manual override).
 * The protocol also caps the rate from version 14 (`max_core_fee_per_byte`,
 * 6,765). It stays above the SDK's default rate, which the picker starts at.
 */
private const val MAX_FEE_PER_BYTE = 10_000

/**
 * The non-zero Fibonacci fee rates up to [ceiling] — port of Swift's
 * `WithdrawalCoreFeeRates.rates`. DPP's address-credit-withdrawal structure
 * validation rejects any non-Fibonacci `core_fee_per_byte`, so the UI only
 * offers these. Generated by a Fibonacci walk (not hardcoded) to stay in
 * lockstep with the protocol's definition.
 */
private fun fibonacciFeeRates(ceiling: Int): List<Int> {
    if (ceiling < 1) return emptyList()
    val rates = ArrayList<Int>()
    var previous = 1
    var current = 1
    while (previous <= ceiling) {
        if (rates.lastOrNull() != previous) rates.add(previous)
        val next = previous + current
        previous = current
        current = next
    }
    return rates
}
