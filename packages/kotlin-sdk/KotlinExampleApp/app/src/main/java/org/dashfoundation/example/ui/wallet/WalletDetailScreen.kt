package org.dashfoundation.example.ui.wallet

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.List
import androidx.compose.material.icons.filled.ArrowDownward
import androidx.compose.material.icons.filled.ArrowUpward
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.History
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.repeatOnLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.security.BiometricGate
import org.dashfoundation.dashsdk.wallet.ManagedPlatformWallet
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.ShieldedTransferHold
import org.dashfoundation.dashsdk.wallet.pendingOperations
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.navigation.FundFromAssetLock
import org.dashfoundation.example.navigation.PendingOperations
import org.dashfoundation.example.navigation.SeedShieldedPool
import org.dashfoundation.example.navigation.SendTransaction
import org.dashfoundation.example.navigation.ShieldedActivity
import org.dashfoundation.example.navigation.ShieldedTokens
import org.dashfoundation.example.navigation.ShieldedFund
import org.dashfoundation.example.navigation.TransferPlatformAddress
import org.dashfoundation.example.navigation.WalletTransactions
import org.dashfoundation.example.navigation.PlatformBalanceHistory
import org.dashfoundation.example.navigation.PostQuantumAddresses
import org.dashfoundation.example.navigation.WithdrawPlatformAddress
import androidx.compose.ui.text.font.FontWeight
import org.dashfoundation.example.services.tokens.IdentityTokenSync
import org.dashfoundation.example.ui.components.ErrorAlertDialog
import org.dashfoundation.example.ui.components.FormSection
import org.dashfoundation.example.ui.components.LabeledContent
import org.dashfoundation.example.ui.components.collectEachAsStateWithLifecycle
import org.dashfoundation.example.ui.credits.rememberOwnRecipient
import org.dashfoundation.example.ui.shielded.UnfinishedWalletDrainsList
import org.dashfoundation.example.ui.theme.appStatusColors
import org.dashfoundation.example.util.PostQuantumBalance
import org.dashfoundation.example.util.formatCredits
import org.dashfoundation.example.util.formatDate
import org.dashfoundation.example.util.formatDuffs
import org.dashfoundation.example.util.toHex
import java.util.Date

/**
 * Wallet detail — full port of `WalletDetailView.swift`: network chip,
 * balance card (Core / Platform / Shielded rows), Send/Receive actions,
 * transactions link with count badge, accounts section, and the
 * WalletInfoView responsibilities that survive on Android (overview
 * fields, biometric-gated View Seed Phrase, Verify Identity Keys).
 *
 * Core balance reads `ManagedPlatformWallet.balance()` (Rust in-memory
 * state) on a 2 s poll while visible; Platform / Shielded balances are
 * live Room flows, matching the SwiftData `@Query` sums.
 */
@OptIn(ExperimentalMaterial3Api::class, ExperimentalStdlibApi::class)
@Composable
fun WalletDetailScreen(
    walletIdHex: String,
    navController: NavHostController,
) {
    val container = LocalAppContainer.current
    val appState = LocalAppState.current
    val scope = rememberCoroutineScope()
    val walletId = remember(walletIdHex) { walletIdHex.hexToByteArray() }
    val network by appState.currentNetwork.collectAsStateWithLifecycle()

    val walletFlow = remember(walletIdHex) {
        container.database.walletDao().observeByWalletId(walletId)
    }
    val wallet by walletFlow.collectEachAsStateWithLifecycle(initialValue = null)

    // The live Rust-side wallet handle (for the lock-free balance read).
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val walletsMap by remember(manager) {
        manager?.wallets ?: MutableStateFlow(emptyMap<String, ManagedPlatformWallet>())
    }.collectAsStateWithLifecycle()
    val managed = walletsMap[walletIdHex]

    // How many of the wallet's pending operations Rust lists as open; null
    // when they could not be listed, which is not the same as none. Read
    // again whenever this screen is shown (a give-up on the Pending
    // Operations screen raises no event) and when Rust reports one closed.
    // Null until read for this manager and wallet: not read is not none, so
    // Delete Wallet keeps its warning until the count is known.
    var openPendingOperations by remember(manager, walletIdHex) { mutableStateOf<Int?>(null) }
    // Reads can overlap (entering the screen, an event, Delete Wallet): only the one
    // started last may set the count, so an older answer never replaces a newer question.
    val countReads = remember(manager, walletIdHex) { LatestRead() }
    val lifecycleOwner = LocalLifecycleOwner.current
    LaunchedEffect(manager, walletIdHex) {
        val current = manager
        if (current == null) {
            openPendingOperations = null
            return@LaunchedEffect
        }
        lifecycleOwner.repeatOnLifecycle(Lifecycle.State.STARTED) {
            current.lastResolvedPendingOperation.collectLatest {
                val read = countReads.begin()
                val count = openPendingOperationCount(current, walletId)
                if (countReads.isLatest(read)) openPendingOperations = count
            }
        }
    }

    var coreBalance by remember { mutableStateOf<ManagedPlatformWallet.Balance?>(null) }
    LaunchedEffect(managed) {
        while (managed != null && !managed.isClosed) {
            coreBalance = runCatching { managed.balance() }.getOrNull()
            delay(2_000)
        }
    }

    // Platform credits — BLAST-synced address balances (BalanceCardView's
    // PersistentPlatformAddress sum).
    val platformBalance by remember(walletIdHex) {
        container.database.platformAddressDao().observeByWallet(walletId)
            .map { rows -> rows.sumOf { it.balance } }
    }.collectAsStateWithLifecycle(initialValue = 0L)

    // Credits at the wallet's post-quantum addresses, null until the first
    // read. Shown apart from the Platform Balance, as in Swift.
    val postQuantum by remember(walletIdHex) {
        container.database.platformP2pqkhAddressDao().observeByWallet(walletId).map(PostQuantumBalance::of)
    }.collectAsStateWithLifecycle(initialValue = null)
    // Below protocol version 16 Rust says the network has no such addresses:
    // they hold nothing, and the card stays without them.
    val ownRecipient = rememberOwnRecipient(walletId).recipient

    // Shielded credits: the wallet's shielded balance as Rust computes it
    // (spendable credits of its ordinary accounts; identity accounts are
    // left out). Null until a local snapshot is known, and always null when
    // shielded support is not compiled in.
    val hasShielded = remember { Sdk.hasShielded() }
    val shieldedBalance by remember(walletIdHex) {
        container.shieldedService.ordinaryBalance(walletId)
    }.collectAsStateWithLifecycle(initialValue = null)

    // Shielded credits held by payments that are not settled yet, which the
    // balance above leaves out.
    val shieldedHeld by remember(walletIdHex) {
        container.shieldedService.ordinaryReservedCredits(walletId)
    }.collectAsStateWithLifecycle(initialValue = 0L)

    // Whether the wallet holds any unspent shielded note, in any account.
    // Only the empty-wallet check reads it: notes in an identity's shielded
    // account leave the shielded balance at 0, and a balance not known yet
    // is null, but either way the wallet is not empty.
    val hasShieldedNotes by remember(walletIdHex) {
        if (hasShielded) {
            container.database.shieldedDao().observeUnspentNotesByWallet(walletId)
                .map { notes -> notes.isNotEmpty() }
        } else {
            MutableStateFlow(false)
        }
        // Null until the first query result: not yet known to hold none.
    }.collectAsStateWithLifecycle(initialValue = null)

    // What the transaction list shows (WalletDetailView's transactionCount).
    val transactionCount by remember(walletIdHex) {
        container.database.transactionDao().countWalletTransactions(walletId)
    }.collectAsStateWithLifecycle(initialValue = 0)

    var showReceiveSheet by remember { mutableStateOf(false) }
    var showKeyHealthSheet by remember { mutableStateOf(false) }
    var revealedMnemonic by remember { mutableStateOf<String?>(null) }
    var isAuthorizingSeed by remember { mutableStateOf(false) }
    var showDeleteConfirmation by remember { mutableStateOf(false) }
    // What the Delete Wallet confirmation says of the wallet's shielded transfers: whether one
    // was being sent, and the wallet's hold, both taken at the tap and kept while the dialog is
    // open. Until the hold is read, and where it cannot be, the warning stays: not read is not none.
    var shieldedTransferAtDelete by remember(manager, walletIdHex) { mutableStateOf(ShieldedTransferAtDelete()) }
    val sessionShieldedTransfers by container.shieldedTransferCoordinator.states.collectAsStateWithLifecycle()
    val sessionShieldedTransfer = sessionShieldedTransfers[walletId.toHex()]
    val holdReads = remember(manager, walletIdHex) { LatestRead() }
    var isDeleting by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text(wallet?.name?.takeIf { it.isNotBlank() } ?: "Wallet") },
                navigationIcon = {
                    IconButton(onClick = { navController.popBackStack() }) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
                    }
                },
            )
        },
    ) { padding ->
        val current = wallet
        if (current == null) {
            Column(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(padding)
                    .padding(24.dp),
                verticalArrangement = Arrangement.Center,
                horizontalAlignment = Alignment.CenterHorizontally,
            ) { CircularProgressIndicator() }
            return@Scaffold
        }

        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
                .verticalScroll(rememberScrollState())
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            // Prominent balance header + network caption (← BalanceCardView hero).
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(vertical = 8.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Text(
                    "BALANCE",
                    style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.primary,
                )
                Text(
                    formatDuffs(coreBalance?.confirmed ?: 0),
                    style = MaterialTheme.typography.headlineMedium,
                    fontWeight = FontWeight.Bold,
                )
                val incoming = coreBalance?.unconfirmed ?: 0
                if (incoming > 0) {
                    Text(
                        "+${formatDuffs(incoming)} incoming",
                        style = MaterialTheme.typography.bodyMedium,
                        color = appStatusColors.success,
                    )
                }
                Text(
                    "Network: ${network.displayName}",
                    style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }

            // Balance breakdown (← BalanceCardView): Core / Platform / Shielded,
            // each shown in DASH. The Platform row's actions (Top Up from Core,
            // Transfer, Withdraw) live in its trailing overflow menu, iOS-style —
            // no separate "Platform Credits" section.
            FormSection(title = "Balances") {
                val core = coreBalance
                // Empty-wallet placeholder (← WalletDetailView.swift:1085-1094
                // allZero branch): a wallet with zero Core + Platform +
                // Shielded shows the single label instead of three zero rows.
                // Includes immature (a row this screen renders that the
                // Swift surface doesn't) so mined-but-unmatured funds are
                // never hidden behind the placeholder. A wallet holding any
                // unspent shielded note is not empty even when its ordinary
                // shielded balance is 0 (all its notes sit in identity
                // accounts), so the shielded row and its actions stay shown.
                // A shielded balance that is not known is not zero: with
                // shielded support the wallet reads as empty only once Rust
                // has announced a balance of 0.
                val shieldedKnownEmpty = !hasShielded || shieldedBalance == 0L
                val allZero = (core?.confirmed ?: 0) == 0L &&
                    (core?.unconfirmed ?: 0) == 0L &&
                    (core?.immature ?: 0) == 0L &&
                    platformBalance == 0L &&
                    // An address no proof has spoken for may hold credits.
                    postQuantum?.holdsNothing(ownRecipient) == true &&
                    shieldedKnownEmpty &&
                    hasShieldedNotes == false
                if (allZero) {
                    Text(
                        "Empty Wallet",
                        style = MaterialTheme.typography.headlineMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        modifier = Modifier.testTag("walletDetail.emptyWallet"),
                    )
                    // A drained wallet still has a Platform balance history (ADDR-10);
                    // keep the way to it when the Platform row is hidden.
                    TextButton(
                        onClick = { navController.navigate(PlatformBalanceHistory(walletIdHex)) },
                        modifier = Modifier.testTag("balanceCard.platform.history"),
                    ) { Text("Balance History") }
                    // From protocol version 16 a new wallet receives its
                    // first credits at one of these (ADDR-13).
                    TextButton(
                        onClick = { navController.navigate(PostQuantumAddresses(walletIdHex)) },
                        modifier = Modifier.testTag("balanceCard.platform.postQuantum"),
                    ) { Text("Post-Quantum Addresses") }
                    // Tokens in watched token shielded pools are not part of
                    // these balances (Rust keeps them in the shielded store):
                    // a wallet holding only those must still reach them, and
                    // Watch a Token Pool, as Swift's always-shown link does.
                    if (hasShielded) {
                        TextButton(
                            onClick = { navController.navigate(ShieldedTokens(walletIdHex)) },
                            modifier = Modifier.testTag("walletDetail.shieldedTokensLink"),
                        ) { Text("Shielded Tokens") }
                    }
                    return@FormSection
                }
                LabeledContent("Core Balance", formatDuffs(core?.confirmed ?: 0))
                if ((core?.unconfirmed ?: 0) > 0) {
                    LabeledContent("Incoming", "+${formatDuffs(core!!.unconfirmed)}")
                }
                if ((core?.immature ?: 0) > 0) {
                    LabeledContent("Immature", formatDuffs(core!!.immature))
                }
                PlatformBalanceRow(
                    value = formatCredits(platformBalance),
                    onTopUp = { navController.navigate(FundFromAssetLock(walletIdHex)) },
                    onTransfer = { navController.navigate(TransferPlatformAddress(walletIdHex)) },
                    onWithdraw = { navController.navigate(WithdrawPlatformAddress(walletIdHex)) },
                    onHistory = { navController.navigate(PlatformBalanceHistory(walletIdHex)) },
                    onPostQuantum = { navController.navigate(PostQuantumAddresses(walletIdHex)) },
                )
                postQuantum?.takeIf { it.isShown(ownRecipient) }?.let { balance ->
                    LabeledContent(
                        "Post-Quantum Addresses",
                        balance.shownAmount?.let(::formatCredits) ?: "—",
                        modifier = Modifier.testTag("balanceCard.postQuantumBalance"),
                    )
                    Text(
                        if (balance.isComplete) {
                            "These credits are counted apart from the Platform Balance above. Transfer, " +
                                "Withdraw, shielding and identity funding spend both."
                        } else {
                            "Some balances are unknown. Only proven credits are shown, apart from " +
                                "the Platform Balance above."
                        },
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                if (hasShielded) {
                    ShieldedBalanceRow(
                        value = shieldedBalance?.let { formatCredits(it) } ?: "—",
                        onSeedPool = { navController.navigate(SeedShieldedPool(walletIdHex)) },
                        onFund = { navController.navigate(ShieldedFund(walletIdHex)) },
                        onActivity = { navController.navigate(ShieldedActivity(walletIdHex)) },
                        onTokens = { navController.navigate(ShieldedTokens(walletIdHex)) },
                    )
                    if (shieldedHeld > 0) {
                        LabeledContent(
                            "Shielded, Held",
                            formatCredits(shieldedHeld),
                            modifier = Modifier.testTag("balanceCard.shieldedHeld"),
                        )
                        Text(
                            "Held by a payment that is not settled yet. The shielded sync settles " +
                                "it. Do not pay it again.",
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }

            // Action buttons (← the Send / Receive strip).
            Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                Button(
                    onClick = { navController.navigate(SendTransaction(walletIdHex)) },
                    modifier = Modifier
                        .weight(1f)
                        .testTag("walletDetail.sendButton"),
                ) {
                    Icon(Icons.Default.ArrowUpward, contentDescription = null)
                    Spacer(Modifier.width(8.dp))
                    Text("Send")
                }
                OutlinedButton(
                    onClick = { showReceiveSheet = true },
                    modifier = Modifier
                        .weight(1f)
                        .testTag("walletDetail.receiveButton"),
                ) {
                    Icon(Icons.Default.ArrowDownward, contentDescription = null)
                    Spacer(Modifier.width(8.dp))
                    Text("Receive")
                }
            }

            // Transactions (← "View All Transactions" row + count badge).
            FormSection(title = "Transactions") {
                TextButton(
                    onClick = { navController.navigate(WalletTransactions(walletIdHex)) },
                    modifier = Modifier
                        .fillMaxWidth()
                        .testTag("walletDetail.transactionsLink"),
                ) {
                    Icon(Icons.AutoMirrored.Filled.List, contentDescription = null)
                    Spacer(Modifier.width(8.dp))
                    Text("View All Transactions")
                    if (transactionCount > 0) {
                        Spacer(Modifier.width(4.dp))
                        Text("($transactionCount)")
                    }
                }
            }

            // Pending Operations (← WalletDetailView's Pending Operations
            // row): the operations Rust sent with an outcome it did not see.
            // The count is of the open ones, "?" when they could not be read.
            FormSection(title = "Pending Operations") {
                TextButton(
                    onClick = { navController.navigate(PendingOperations(walletIdHex)) },
                    modifier = Modifier
                        .fillMaxWidth()
                        .testTag("walletDetail.pendingOperations.link"),
                ) {
                    Icon(Icons.Default.History, contentDescription = null)
                    Spacer(Modifier.width(8.dp))
                    Text("Pending Operations")
                    if (openPendingOperations != 0) {
                        Spacer(Modifier.width(4.dp))
                        Text(
                            "(${openPendingOperations ?: "?"})",
                            modifier = Modifier.testTag("walletDetail.pendingOperations.count"),
                        )
                    }
                }
            }

            // Saved Core to shielded Max transfers (← WalletDetailView's
            // `UnfinishedWalletDrainsList`). Renders nothing when this
            // wallet has none. Above the accounts, whose list is long: an
            // unfinished transfer must not sit below the fold.
            if (hasShielded) {
                UnfinishedWalletDrainsList(
                    walletIdHex = walletIdHex,
                    walletId = walletId,
                    network = network,
                    manager = manager,
                    navController = navController,
                )
            }

            // Accounts (← the Accounts header + AccountListView).
            FormSection(title = "Accounts") {
                AccountListSection(
                    walletIdHex = walletIdHex,
                    walletId = walletId,
                    navController = navController,
                )
            }

            // Overview (← WalletInfoView's Information section).
            FormSection(title = "Overview") {
                LabeledContent("Wallet ID", walletIdHex.take(16) + "…")
                LabeledContent("Birth height", current.birthHeight.toString())
                LabeledContent("Synced height", current.syncedHeight.toString())
                LabeledContent(
                    "Last synced",
                    if (current.lastSynced == 0L) "Never" else formatDate(Date(current.lastSynced * 1000)),
                )
                LabeledContent("Imported", if (current.isImported) "Yes" else "No")
                LabeledContent("Created", formatDate(current.createdAt))
            }

            // Security (← WalletInfoView's View Seed Phrase + Verify
            // Identity Keys sections).
            FormSection(title = "Security") {
                TextButton(
                    onClick = {
                        if (isAuthorizingSeed) return@TextButton
                        scope.launch {
                            isAuthorizingSeed = true
                            when (
                                container.biometricGate.authenticate(
                                    title = "View Seed Phrase",
                                    subtitle = "Reveal your wallet's recovery phrase.",
                                )
                            ) {
                                BiometricGate.AuthOutcome.AUTHORIZED -> {
                                    val phrase = runCatching {
                                        container.walletStorage.retrieveMnemonic(walletId)
                                    }.getOrNull()
                                    if (phrase.isNullOrBlank()) {
                                        error = "This wallet's recovery phrase isn't stored on this device."
                                    } else {
                                        revealedMnemonic = phrase
                                    }
                                }

                                BiometricGate.AuthOutcome.DENIED -> Unit

                                BiometricGate.AuthOutcome.UNAVAILABLE ->
                                    error = "Authentication is unavailable on this device."

                                BiometricGate.AuthOutcome.FAILED ->
                                    error = "Authorization failed."
                            }
                            isAuthorizingSeed = false
                        }
                    },
                    enabled = !isAuthorizingSeed,
                    modifier = Modifier
                        .fillMaxWidth()
                        .testTag("walletInfo.viewSeedPhraseButton"),
                ) {
                    if (isAuthorizingSeed) {
                        CircularProgressIndicator(modifier = Modifier.padding(end = 8.dp))
                    }
                    Text("View Seed Phrase")
                }

                TextButton(
                    onClick = { showKeyHealthSheet = true },
                    modifier = Modifier
                        .fillMaxWidth()
                        .testTag("walletInfo.verifyIdentityKeysButton"),
                ) { Text("Verify Identity Keys") }
            }

            // Danger zone (← WalletInfoView's destructive "Delete Wallet"
            // section, kept last so the destructive action stays at the
            // bottom). Fully wipes this wallet's Rust / Room / Keystore
            // footprint (CORE-17).
            FormSection(title = "Danger Zone") {
                Button(
                    onClick = {
                        // An operation can have started since the count was read (a top-up
                        // from another screen raises no event here). The confirmation keeps
                        // its warning until the count is read again. Beginning a read here
                        // also drops the answer of one still running from before the tap.
                        val read = countReads.begin()
                        openPendingOperations = null
                        showDeleteConfirmation = true
                        manager?.let { current ->
                            scope.launch {
                                val count = openPendingOperationCount(current, walletId)
                                if (countReads.isLatest(read)) openPendingOperations = count
                            }
                        }
                        // The same for a shielded transfer that may have been sent: the
                        // wallet keeps its record through the deletion and stays held when
                        // it is added again, which the confirmation says from this read.
                        // A build without shielded support has nothing to read it with.
                        if (hasShielded) {
                            val holdRead = holdReads.begin()
                            // A transfer this session is sending has no record yet while it proves.
                            shieldedTransferAtDelete = ShieldedTransferAtDelete.atTap(sessionShieldedTransfer)
                            manager?.let { current ->
                                scope.launch {
                                    val hold = shieldedTransferHoldOrNull(current, walletId)
                                    if (holdReads.isLatest(holdRead)) {
                                        shieldedTransferAtDelete = shieldedTransferAtDelete.answered(hold)
                                    }
                                }
                            }
                        }
                    },
                    enabled = !isDeleting,
                    colors = ButtonDefaults.buttonColors(
                        containerColor = MaterialTheme.colorScheme.error,
                        contentColor = MaterialTheme.colorScheme.onError,
                    ),
                    modifier = Modifier
                        .fillMaxWidth()
                        .testTag("walletDetail.deleteWalletButton"),
                ) {
                    if (isDeleting) {
                        CircularProgressIndicator(
                            modifier = Modifier.padding(end = 8.dp),
                            color = MaterialTheme.colorScheme.onError,
                        )
                    } else {
                        Icon(Icons.Default.Delete, contentDescription = null)
                        Spacer(Modifier.width(8.dp))
                    }
                    Text("Delete Wallet")
                }
            }
        }
    }

    if (showReceiveSheet) {
        ReceiveAddressSheet(
            walletId = walletId,
            onDismiss = { showReceiveSheet = false },
        )
    }

    if (showKeyHealthSheet) {
        WalletKeyHealthSheet(
            walletId = walletId,
            onDismiss = { showKeyHealthSheet = false },
        )
    }

    revealedMnemonic?.let { phrase ->
        SeedPhraseRevealSheet(
            mnemonic = phrase,
            clipboardScope = container.applicationScope,
            onDismiss = { revealedMnemonic = null },
        )
    }

    // Delete-wallet confirmation (← WalletInfoView's destructive alert).
    // On confirm: the manager's removeWallet handles the full wipe (Rust
    // unregister → Keystore key sweep → Room cascade → mnemonic delete),
    // then we pop back to the Wallets list.
    // The transfer that was being sent at the tap ended while the confirmation is open. It may
    // still go through, and the read from the tap may be from before the wallet saved its record:
    // the hold is read again, and until that answer the confirmation says that it is not known.
    LaunchedEffect(showDeleteConfirmation, sessionShieldedTransfer, manager) {
        if (!showDeleteConfirmation) return@LaunchedEffect
        val after = shieldedTransferAtDelete.afterTransferBecame(sessionShieldedTransfer)
        if (after == shieldedTransferAtDelete) return@LaunchedEffect
        val holdRead = holdReads.begin()
        shieldedTransferAtDelete = after
        val hold = manager?.let { shieldedTransferHoldOrNull(it, walletId) }
        if (holdReads.isLatest(holdRead)) shieldedTransferAtDelete = shieldedTransferAtDelete.answered(hold)
    }

    if (showDeleteConfirmation) {
        AlertDialog(
            onDismissRequest = { if (!isDeleting) showDeleteConfirmation = false },
            title = { Text("Delete Wallet") },
            text = {
                Text(
                    PendingOperationText.deleteWalletMessage(
                        openPendingOperations,
                        // A build without shielded support has nothing to read the hold with.
                        shieldedTransferAtDelete.paragraph.takeIf { hasShielded },
                    ),
                    modifier = Modifier.testTag("walletDetail.deleteWalletMessage"),
                )
            },
            confirmButton = {
                TextButton(
                    enabled = !isDeleting,
                    onClick = {
                        val mgr = manager
                        if (mgr == null) {
                            error = "Wallet manager is not available."
                            showDeleteConfirmation = false
                            return@TextButton
                        }
                        scope.launch {
                            isDeleting = true
                            // Under the token-watch lock, so a refresh queued
                            // now sees the wallet's identities gone.
                            val result = runCatching {
                                IdentityTokenSync.withWatchLock { mgr.removeWallet(walletId) }
                            }
                            isDeleting = false
                            showDeleteConfirmation = false
                            result.fold(
                                onSuccess = { navController.popBackStack() },
                                onFailure = { error = "Failed to delete wallet: ${it.message}" },
                            )
                        }
                    },
                    colors = ButtonDefaults.textButtonColors(
                        contentColor = MaterialTheme.colorScheme.error,
                    ),
                    modifier = Modifier.testTag("walletDetail.deleteWalletConfirm"),
                ) { Text("Delete") }
            },
            dismissButton = {
                TextButton(
                    enabled = !isDeleting,
                    onClick = { showDeleteConfirmation = false },
                ) { Text("Cancel") }
            },
        )
    }

    ErrorAlertDialog(message = error, onDismiss = { error = null })
}

/**
 * Platform Balance row — the DASH value with a trailing overflow menu:
 * Top Up (Core→Platform), Transfer, Withdraw to Core. Mirrors the iOS
 * `BalanceCardView` Platform row and replaces the old "Platform Credits"
 * section; the transfer/withdraw testTags carry over for UAT parity.
 */
@Composable
private fun PlatformBalanceRow(
    value: String,
    onTopUp: () -> Unit,
    onTransfer: () -> Unit,
    onWithdraw: () -> Unit,
    onHistory: () -> Unit,
    onPostQuantum: () -> Unit,
) {
    var menuOpen by remember { mutableStateOf(false) }
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 7.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            "Platform Balance",
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurface,
        )
        Text(
            value,
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            textAlign = TextAlign.End,
            modifier = Modifier
                .weight(1f)
                .padding(end = 4.dp),
        )
        Box {
            IconButton(
                onClick = { menuOpen = true },
                modifier = Modifier
                    .size(28.dp)
                    .testTag("walletDetail.platformBalanceMenu"),
            ) {
                Icon(
                    Icons.Default.MoreVert,
                    contentDescription = "Platform Balance actions",
                    tint = MaterialTheme.colorScheme.primary,
                )
            }
            DropdownMenu(expanded = menuOpen, onDismissRequest = { menuOpen = false }) {
                DropdownMenuItem(
                    text = { Text("Top Up from Core") },
                    onClick = {
                        menuOpen = false
                        onTopUp()
                    },
                    modifier = Modifier.testTag("walletDetail.topUpPlatformButton"),
                )
                DropdownMenuItem(
                    text = { Text("Transfer") },
                    onClick = {
                        menuOpen = false
                        onTransfer()
                    },
                    modifier = Modifier.testTag("walletDetail.transferPlatformButton"),
                )
                DropdownMenuItem(
                    text = { Text("Withdraw to Core") },
                    onClick = {
                        menuOpen = false
                        onWithdraw()
                    },
                    modifier = Modifier.testTag("walletDetail.withdrawPlatformButton"),
                )
                // Platform address balance change history (ADDR-10).
                DropdownMenuItem(
                    text = { Text("Balance History") },
                    onClick = {
                        menuOpen = false
                        onHistory()
                    },
                    modifier = Modifier.testTag("balanceCard.platform.history"),
                )
                // The wallet's own post-quantum addresses (ADDR-13).
                DropdownMenuItem(
                    text = { Text("Post-Quantum Addresses") },
                    onClick = {
                        menuOpen = false
                        onPostQuantum()
                    },
                    modifier = Modifier.testTag("balanceCard.platform.postQuantum"),
                )
            }
        }
    }
}

/**
 * Shielded Balance row — the DASH value with a trailing overflow menu:
 * Fund Shielded (Core → pool), Seed Pool Notes, Shielded Activity, Shielded
 * Tokens (the wallet's tokens in watched token shielded pools). Wires up
 * the Orchard shielded screens (← iOS `BalanceCardView` Shielded row and the
 * SeedShieldedPool / ShieldedActivity affordances). Only rendered on a
 * shielded build.
 */
@Composable
private fun ShieldedBalanceRow(
    value: String,
    onSeedPool: () -> Unit,
    onFund: () -> Unit,
    onActivity: () -> Unit,
    onTokens: () -> Unit,
) {
    var menuOpen by remember { mutableStateOf(false) }
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(vertical = 7.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(
            "Shielded Balance",
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurface,
        )
        Text(
            value,
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            textAlign = TextAlign.End,
            modifier = Modifier
                .weight(1f)
                .padding(end = 4.dp),
        )
        Box {
            IconButton(
                onClick = { menuOpen = true },
                modifier = Modifier
                    .size(28.dp)
                    .testTag("walletDetail.shieldedBalanceMenu"),
            ) {
                Icon(
                    Icons.Default.MoreVert,
                    contentDescription = "Shielded Balance actions",
                    tint = MaterialTheme.colorScheme.primary,
                )
            }
            DropdownMenu(expanded = menuOpen, onDismissRequest = { menuOpen = false }) {
                DropdownMenuItem(
                    text = { Text("Fund Shielded") },
                    onClick = {
                        menuOpen = false
                        onFund()
                    },
                    modifier = Modifier.testTag("walletDetail.fundShieldedButton"),
                )
                DropdownMenuItem(
                    text = { Text("Seed Pool Notes") },
                    onClick = {
                        menuOpen = false
                        onSeedPool()
                    },
                    modifier = Modifier.testTag("walletDetail.seedShieldedPoolButton"),
                )
                DropdownMenuItem(
                    text = { Text("Shielded Activity") },
                    onClick = {
                        menuOpen = false
                        onActivity()
                    },
                    modifier = Modifier.testTag("walletDetail.shieldedActivityButton"),
                )
                DropdownMenuItem(
                    text = { Text("Shielded Tokens") },
                    onClick = {
                        menuOpen = false
                        onTokens()
                    },
                    modifier = Modifier.testTag("walletDetail.shieldedTokensLink"),
                )
            }
        }
    }
}

/**
 * How many of the wallet's pending operations Rust lists as open; null when they could not
 * be listed, which is not the same as none.
 */
private suspend fun openPendingOperationCount(manager: PlatformWalletManager, walletId: ByteArray): Int? =
    try {
        manager.pendingOperations(walletId).count { it.isOpen }
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        null
    }

/** What holds the wallet's shielded transfers, as the wallet says it; null when it could not be read. */
private suspend fun shieldedTransferHoldOrNull(manager: PlatformWalletManager, walletId: ByteArray): ShieldedTransferHold? =
    try {
        manager.shieldedTransferHold(walletId)
    } catch (e: CancellationException) {
        throw e
    } catch (e: Exception) {
        null
    }

/**
 * Tells the read started last from the ones before it. Used from the main thread only.
 */
internal class LatestRead {
    private var latest = 0

    /** A read starts; what it returns identifies it. */
    fun begin(): Int = ++latest

    /** Whether no read started after [read]. */
    fun isLatest(read: Int): Boolean = read == latest
}
