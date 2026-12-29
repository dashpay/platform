package org.dashfoundation.example.ui.wallet

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.repeatOnLifecycle
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.navigation.NavHostController
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.combine
import org.dashfoundation.dashsdk.wallet.PendingOperation
import org.dashfoundation.dashsdk.wallet.PendingOperationStoreStatus
import org.dashfoundation.dashsdk.wallet.PlatformWalletManager
import org.dashfoundation.dashsdk.wallet.abandonPendingOperation
import org.dashfoundation.dashsdk.wallet.pendingOperationStoreStatus
import org.dashfoundation.dashsdk.wallet.pendingOperations
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.ui.components.ErrorAlertDialog
import org.dashfoundation.example.ui.components.SectionHeader
import org.dashfoundation.example.ui.theme.appStatusColors
import org.dashfoundation.example.util.hexToBytes

/** How often the list reads again while an operation is open, or the last read failed, and the screen is shown. */
private const val OPEN_OPERATION_REFRESH_MS = 15_000L

/**
 * The operations of a wallet that were sent with an outcome the wallet did not see, and the
 * ones it closed lately (← `PendingOperationsView.swift` in SwiftExampleApp).
 *
 * Every value shown comes from Rust (`PlatformWalletManager.pendingOperations`): Rust
 * resolves and re-sends the operations by itself and decides what each row may do, and this
 * screen only words them. It reads again when it is shown, on pull to refresh, when Rust
 * reports an operation closed (`lastResolvedPendingOperation`), when Rust writes a row of
 * the network to Room, every 15 s while a row is open or the last read failed, and after
 * **Stop Retrying**.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun PendingOperationsScreen(
    walletIdHex: String,
    navController: NavHostController,
    model: PendingOperationsViewModel = viewModel(),
) {
    val container = LocalAppContainer.current
    val walletId = remember(walletIdHex) { walletIdHex.hexToBytes() }
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()
    val state = model.state
    // The row the user asked to stop retrying, awaiting confirmation.
    var abandonTarget by remember { mutableStateOf<PendingOperation?>(null) }

    val lifecycleOwner = LocalLifecycleOwner.current
    LaunchedEffect(manager, walletIdHex) {
        val current = manager
        if (current == null) {
            model.unavailable()
            return@LaunchedEffect
        }
        val access = pendingOperationsAccess(current, walletId)
        // Reads only while the screen is started; leaving it cancels both loops.
        lifecycleOwner.repeatOnLifecycle(Lifecycle.State.STARTED) {
            // Each emits the value it holds first, which is the read on entering. Room runs
            // its query again after every write to the table, so the list follows a row
            // Rust recorded, replaced or removed without waiting for the next poll.
            // The count only says when to read again. If Room cannot watch it, the list is
            // still read from Rust and polled.
            val rowWrites = container.database.pendingOperationDao()
                .observeCount(current.network.ffiValue)
                .catch { emit(0L) }
            combine(current.lastResolvedPendingOperation, rowWrites) { _, _ -> }.collectLatest {
                model.load(current, access)
                while (true) {
                    delay(OPEN_OPERATION_REFRESH_MS)
                    // A read that failed is tried again: nothing else would read while the
                    // store stays silent, and the screen would keep showing the failure.
                    val shown = model.state
                    if (shown.loadError != null || shown.operations.orEmpty().any { it.isOpen }) {
                        model.load(current, access)
                    }
                }
            }
        }
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Pending Operations") },
                navigationIcon = {
                    IconButton(onClick = { navController.popBackStack() }) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
                    }
                },
            )
        },
    ) { padding ->
        PullToRefreshBox(
            isRefreshing = state.refreshing,
            onRefresh = {
                manager?.let { model.load(it, pendingOperationsAccess(it, walletId), userAsked = true) }
            },
            modifier = Modifier.fillMaxSize().padding(padding),
        ) {
            LazyColumn(
                modifier = Modifier.fillMaxSize().testTag("pendingOperations.list"),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                item { SectionHeader("Store") }
                item { StoreRow(state.storeStatus) }
                state.loadError?.let { message ->
                    item {
                        Text(
                            message,
                            color = MaterialTheme.colorScheme.error,
                            style = MaterialTheme.typography.bodySmall,
                            modifier = Modifier.padding(horizontal = 16.dp)
                                .testTag("pendingOperations.loadError"),
                        )
                    }
                }
                state.operations?.let { operations ->
                    if (operations.isEmpty()) {
                        item {
                            Text(
                                "No pending operations",
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                modifier = Modifier.padding(horizontal = 16.dp)
                                    .testTag("pendingOperations.empty"),
                            )
                        }
                    } else {
                        item { SectionHeader("Operations") }
                        items(operations, key = { it.idHex }) { operation ->
                            OperationRow(
                                operation,
                                // One give-up at a time: a second one would not be started.
                                canStopRetrying = !state.abandoning,
                                onStopRetrying = { abandonTarget = operation },
                            )
                            HorizontalDivider()
                        }
                    }
                }
            }
        }
    }

    abandonTarget?.let { target ->
        AlertDialog(
            onDismissRequest = { abandonTarget = null },
            title = { Text("Stop retrying this operation?") },
            text = { Text(PendingOperationText.ABANDON_WARNING) },
            confirmButton = {
                TextButton(
                    onClick = {
                        abandonTarget = null
                        // The confirmation is the user's acknowledgement.
                        manager?.let { model.abandon(it, pendingOperationsAccess(it, walletId), target.id) }
                    },
                    modifier = Modifier.testTag("pendingOperations.abandon.confirm"),
                ) { Text("Stop Retrying", color = MaterialTheme.colorScheme.error) }
            },
            dismissButton = {
                TextButton(onClick = { abandonTarget = null }) { Text("Keep Retrying") }
            },
        )
    }

    ErrorAlertDialog(
        message = state.abandonError,
        title = "Not stopped",
        onDismiss = { model.dismissAbandonError() },
    )
}

/** The three manager calls the screen makes for [walletId]. */
private fun pendingOperationsAccess(manager: PlatformWalletManager, walletId: ByteArray) =
    PendingOperationsAccess(
        storeStatus = { manager.pendingOperationStoreStatus() },
        operations = { manager.pendingOperations(walletId) },
        abandon = { operationId ->
            manager.abandonPendingOperation(walletId, operationId, acknowledgingPossibleExecution = true)
        },
    )

@Composable
private fun StoreRow(status: PendingOperationStoreStatus?) {
    val kept = status == PendingOperationStoreStatus.DATABASE || status == PendingOperationStoreStatus.FILE
    Text(
        PendingOperationText.storeLabel(status),
        style = MaterialTheme.typography.bodySmall,
        color = when {
            status == null -> MaterialTheme.colorScheme.onSurfaceVariant
            kept -> MaterialTheme.colorScheme.onSurface
            else -> appStatusColors.warning
        },
        modifier = Modifier.padding(horizontal = 16.dp).then(
            when {
                status == null -> Modifier
                kept -> Modifier.testTag("pendingOperations.store.kept")
                else -> Modifier.testTag("pendingOperations.store.inMemory")
            },
        ),
    )
}

@Composable
private fun OperationRow(operation: PendingOperation, canStopRetrying: Boolean, onStopRetrying: () -> Unit) {
    Column(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 16.dp, vertical = 4.dp)
            .testTag("pendingOperations.row.${operation.idHex}"),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(
                PendingOperationText.kindLabel(operation.kind),
                style = MaterialTheme.typography.bodyMedium,
                modifier = Modifier.weight(1f),
            )
            Text(
                PendingOperationText.statusLabel(operation),
                style = MaterialTheme.typography.bodySmall,
                color = if (operation.isOpen) {
                    appStatusColors.warning
                } else {
                    MaterialTheme.colorScheme.onSurfaceVariant
                },
            )
        }
        SelectionContainer {
            Text(
                operation.idHex,
                style = MaterialTheme.typography.labelSmall,
                fontFamily = FontFamily.Monospace,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        if (operation.isOpen) {
            Text(
                PendingOperationText.openNote(operation),
                style = MaterialTheme.typography.labelSmall,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        if (operation.canAbandon) {
            TextButton(
                onClick = onStopRetrying,
                enabled = canStopRetrying,
                modifier = Modifier.testTag("pendingOperations.abandon.${operation.idHex}"),
            ) { Text("Stop Retrying", color = MaterialTheme.colorScheme.error) }
        }
    }
}
