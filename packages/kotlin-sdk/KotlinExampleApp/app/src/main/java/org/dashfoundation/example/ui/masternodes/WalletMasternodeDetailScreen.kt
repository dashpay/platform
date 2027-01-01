package org.dashfoundation.example.ui.masternodes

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
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.navigation.NavHostController
import org.dashfoundation.dashsdk.wallet.MasternodeWithdrawalKeys
import org.dashfoundation.dashsdk.wallet.PlatformMasternode
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.GatedBottomSheet
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.components.ReleasePaymentHoldButton
import org.dashfoundation.example.ui.components.SubmitButton
import org.dashfoundation.example.ui.components.WithdrawalCoreFeeNote
import org.dashfoundation.example.ui.components.WithdrawalPayoutRows
import org.dashfoundation.example.ui.components.rememberWithdrawalPayout
import org.dashfoundation.example.ui.credits.PaymentFormViewModel
import org.dashfoundation.example.ui.credits.paymentFormViewModel
import org.dashfoundation.example.util.KeyLimitsFormatting
import org.dashfoundation.example.util.hexToBytes
import org.dashfoundation.example.util.toHex

/**
 * One masternode a loaded wallet owns: its record, the masternodes that vote
 * with its voting key, and the claim of an evonode's Platform credits signed
 * inside the wallet. Port of `MasternodeDetailView.swift` (SwiftExampleApp),
 * over `PlatformWalletManager.masternodes`, `masternodeProTxHashes`,
 * `masternodeWithdrawalKeys` and `masternodeWithdraw`.
 *
 * Unlike iOS, a claim whose outcome is not known is released by the person
 * and never by a balance read, as `CORE-47` does: an evonode's balance
 * changes for other reasons too.
 *
 * [proTxHashHex] is the proTxHash in wire order, as the records carry it.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun WalletMasternodeDetailScreen(walletIdHex: String, proTxHashHex: String, navController: NavHostController) {
    val container = LocalAppContainer.current
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val sdk by LocalAppState.current.sdk.collectAsStateWithLifecycle()
    val model: WalletMasternodeDetailViewModel =
        viewModel { WalletMasternodeDetailViewModel(walletIdHex.hexToBytes(), proTxHashHex.hexToBytes()) }
    val claim = paymentFormViewModel()

    LaunchedEffect(manager, sdk) {
        val activeSdk = sdk
        model.bind(
            manager = manager,
            calls = manager?.let { ManagerWalletMasternodeCalls(it, container.database) },
            sdk = activeSdk,
            readBalance = activeSdk?.let { read -> { identityId -> read.identities.fetchBalance(identityId) } },
        )
    }
    DisposableEffect(model) { onDispose { model.screenLeft() } }
    // Leaving would forget a running claim, and a second one could then be submitted.
    BackHandler(enabled = claim.isSubmitting) {}

    val record = model.record
    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text(record?.let { WalletMasternode(walletIdHex, it).title } ?: "Masternode") },
                navigationIcon = {
                    IconButton(onClick = { navController.popBackStack() }, enabled = !claim.isSubmitting) {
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
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            when {
                record != null -> {
                    SummarySection(record)
                    KeysSection(model, record)
                    if (record.isEvonode) BalanceSection(model, claim)
                }
                !model.loaded -> CircularProgressIndicator()
                else -> Note(
                    model.recordError ?: "No loaded wallet on the active network owns this masternode.",
                    Modifier.testTag("masternodeDetail.notFound"),
                )
            }
        }
    }

    val keys = model.keys
    if (model.formOpen && keys != null) ClaimSheet(model, claim, keys)
}

@Composable
private fun SummarySection(record: PlatformMasternode) {
    FormSection {
        LabeledContent(
            MasternodeDisplay.typeName(record.isEvonode),
            MasternodeDisplay.statusName(record.status),
            modifier = Modifier.testTag("masternodeDetail.status"),
        )
        LabeledContent("Service", record.serviceAddress ?: "Unknown")
        CopyableValue("proTxHash", record.proTxHashHex)
        LabeledContent(
            "Registration",
            if (record.hasRegistration) "Height ${record.registrationHeight}" else "Not in wallet history",
        )
        LabeledContent("Provider TXs", record.txCount.toString())
        collateralText(record)?.let { CopyableValue("Collateral", it) }
        if (record.revoked) LabeledContent("Revocation Reason", record.revocationReason.toString())
    }
}

@Composable
private fun KeysSection(model: WalletMasternodeDetailViewModel, record: PlatformMasternode) {
    // Public values only: addresses, key hashes and public keys of the masternode.
    FormSection(title = "Keys") {
        record.ownerAddress?.let { CopyableValue("Owner Address", it) }
        record.ownerKeyHash?.let { CopyableValue("Owner Key Hash", it.toHex()) }
        record.votingAddress?.let { CopyableValue("Voting Address", it) }
        record.votingKeyHash?.let {
            CopyableValue("Voting Key Hash", it.toHex())
            VotingKeyMasternodes(model)
        }
        record.operatorPublicKey?.let { CopyableValue("Operator Key (BLS)", it.toHex()) }
        record.platformNodeId?.let { CopyableValue("Platform Node ID", it.toHex()) }
        record.payoutAddress?.let { CopyableValue("Payout Address", it) }
    }
}

/** The masternodes that vote with this one's voting key, asked for on a tap. */
@Composable
private fun VotingKeyMasternodes(model: WalletMasternodeDetailViewModel) {
    val found = model.votingKeyMasternodes
    OutlinedButton(
        onClick = model::loadVotingKeyMasternodes,
        enabled = !model.votingKeyLoading,
        modifier = Modifier.fillMaxWidth().testTag("masternodeDetail.votingKeyMasternodes"),
    ) {
        Text(
            "Masternodes Using This Voting Key" + when {
                model.votingKeyLoading -> " …"
                found != null -> " (${found.size})"
                else -> ""
            },
        )
    }
    found?.let {
        if (it.isEmpty()) {
            Note(
                "No masternodes on the local list use this voting key.",
                Modifier.testTag("masternodeDetail.votingKeyMasternodes.empty"),
            )
        } else {
            Column(Modifier.testTag("masternodeDetail.votingKeyMasternodes.result")) {
                it.forEach { hash -> CopyableValue("ProTxHash", hash) }
            }
        }
    }
    model.votingKeyError?.let { ErrorText(it, "masternodeDetail.votingKeyMasternodes.error") }
}

@Composable
private fun BalanceSection(model: WalletMasternodeDetailViewModel, claim: PaymentFormViewModel) {
    val balance = model.balance
    FormSection(title = "Claimable Balance") {
        when {
            model.balanceLoading -> Note("Fetching…")
            balance != null -> {
                LabeledContent("Claimable", "$balance credits", modifier = Modifier.testTag("masternode.balance"))
                LabeledContent("≈ DASH", KeyLimitsFormatting.dash(balance.toULong()))
            }
        }
        model.balanceError?.let { ErrorText(it, "masternode.balanceError") }
        OutlinedButton(
            onClick = model::refreshBalance,
            enabled = !model.balanceLoading && !claim.isSubmitting,
            modifier = Modifier.fillMaxWidth().testTag("masternode.refreshBalance"),
        ) { Text("Refresh") }
        if (model.canClaim && !claim.isDone) {
            SubmitButton(
                text = "Claim",
                isLoading = claim.isSubmitting,
                modifier = Modifier.fillMaxWidth().testTag("masternode.claimButton"),
                onClick = model::openForm,
            )
        }
        if (claim.isDone) {
            // After the process was ended the amounts are gone, but not that it went through.
            Text(
                model.claimResult ?: "The withdrawal was submitted.",
                style = MaterialTheme.typography.bodySmall,
                color = MaterialTheme.colorScheme.primary,
                modifier = Modifier.testTag("masternode.claim.result"),
            )
            Note("Open this masternode again to claim more.")
        }
        if (!model.formOpen) ClaimHold(claim)
        model.keys?.let { Note(withdrawalKeysNote(it), Modifier.testTag("masternode.withdrawalKeysNote")) }
        model.keysError?.let { ErrorText(it, "masternode.withdrawalKeysError") }
    }
}

/** How the last claim failed and, while its outcome is not known, its confirmed release. */
@Composable
private fun ClaimHold(claim: PaymentFormViewModel) {
    val failure = claim.failure
    if (failure == null) {
        // Not an SDK error, so no claim was attempted.
        claim.error?.let { ErrorText(it, "masternode.claim.error") }
        return
    }
    ErrorText(claimFailureText(failure), "masternode.claim.error")
    if (!claim.isSubmitting) {
        ReleasePaymentHoldButton(
            failure = failure,
            testTagPrefix = "masternode.claim",
            label = MasternodeCredits.RELEASE_LABEL,
            dialogTitle = MasternodeCredits.RELEASE_DIALOG_TITLE,
            dialogText = MasternodeCredits.RELEASE_DIALOG_TEXT,
            onRelease = claim::release,
        )
    }
}

/** The claim form. It cannot be closed while a claim runs: its outcome must land on a form that is there. */
@Composable
private fun ClaimSheet(
    model: WalletMasternodeDetailViewModel,
    claim: PaymentFormViewModel,
    keys: MasternodeWithdrawalKeys,
) {
    GatedBottomSheet(busy = { claim.isSubmitting }, onDismiss = model::closeForm) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .verticalScroll(rememberScrollState())
                .imePadding()
                .padding(horizontal = 16.dp)
                .padding(bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text("Claim Credits", style = MaterialTheme.typography.titleLarge)
            FormSection(title = "Amount") {
                OutlinedTextField(
                    value = model.amountText,
                    onValueChange = { model.amountText = it },
                    label = { Text("Amount (DASH)") },
                    singleLine = true,
                    enabled = !claim.isSubmitting,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal),
                    modifier = Modifier.fillMaxWidth().testTag("masternode.claim.amountField"),
                )
                val credits = model.amountCredits
                if (credits != null) {
                    LabeledContent("Credits", credits.toString())
                    WithdrawalPayoutRows(
                        credits,
                        rememberWithdrawalPayout(credits, source = model, read = model::payout),
                        testTagPrefix = "masternode.claim",
                    )
                } else {
                    model.amounts?.let {
                        Note(MasternodeCredits.amountNote(it), Modifier.testTag("masternode.claim.amountNote"))
                    }
                }
                model.amountsError?.let { ErrorText(it, "masternode.claim.amountsError") }
                WithdrawalCoreFeeNote()
            }
            FormSection(title = "Destination") {
                if (keys.canChooseDestination) {
                    OutlinedTextField(
                        value = model.destinationText,
                        onValueChange = { model.destinationText = it },
                        label = { Text("Dash address") },
                        singleLine = true,
                        enabled = !claim.isSubmitting,
                        keyboardOptions = KeyboardOptions(
                            capitalization = KeyboardCapitalization.None,
                            autoCorrectEnabled = false,
                        ),
                        modifier = Modifier.fillMaxWidth().testTag("masternode.claim.destinationField"),
                    )
                    Note("Leave empty to pay the registered payout address.")
                } else {
                    LabeledContent("Payout Address", keys.payoutAddress ?: "Registered payout address")
                    Note("The owner key can only pay the registered payout address.")
                }
            }
            FormSection(title = "Signing Key") { LabeledContent("Key", claimSigningKeyLabel(keys)) }
            ClaimHold(claim)
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                OutlinedButton(
                    onClick = model::closeForm,
                    enabled = !claim.isSubmitting,
                    modifier = Modifier.weight(1f).testTag("masternode.claim.cancel"),
                ) { Text("Cancel") }
                SubmitButton(
                    text = "Confirm",
                    isLoading = claim.isSubmitting,
                    enabled = claim.permitsPayment && !model.balanceLoading && model.amountCredits != null,
                    modifier = Modifier.weight(1f).testTag("masternode.claim.confirm"),
                ) { model.claim()?.let { pay -> claim.submit(pay = pay) } }
            }
        }
    }
}
