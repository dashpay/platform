package org.dashfoundation.example.ui.identity

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Dns
import androidx.compose.material.icons.filled.Person
import androidx.compose.material.icons.filled.Visibility
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavHostController
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import org.dashfoundation.dashsdk.persistence.entities.IdentityEntity
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.navigation.CreateIdentity
import org.dashfoundation.example.navigation.IdentityDetail
import org.dashfoundation.example.navigation.LoadIdentity
import org.dashfoundation.example.navigation.SearchWalletsForIdentities
import org.dashfoundation.example.navigation.StateTransitions
import org.dashfoundation.example.navigation.TopUpExternalIdentity
import org.dashfoundation.example.navigation.TrackedMasternodes
import org.dashfoundation.example.navigation.WalletMasternodes
import org.dashfoundation.example.ui.components.BackArrowUnlessTab
import org.dashfoundation.example.ui.components.EntityRow
import org.dashfoundation.example.ui.components.ErrorAlertDialog
import org.dashfoundation.example.ui.components.SectionHeader
import org.dashfoundation.example.ui.components.collectEachAsStateWithLifecycle
import org.dashfoundation.example.ui.funding.PendingAssetLocksList
import org.dashfoundation.example.ui.funding.resumableTopUpsAcrossWallets
import org.dashfoundation.example.ui.wallet.toHexString
import org.dashfoundation.example.util.toHex

/**
 * Identities tab root — port of `IdentitiesContentView.swift`: a
 * pending-registrations section (live controllers from the coordinator), the
 * network-scoped identity list (Room), a toolbar menu for Create / Load /
 * Search, and the row that opens the tracked masternodes. The resumable-asset-lock section is deferred with the asset-lock
 * funding path (see B-M3 deferrals).
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun IdentitiesHomeScreen(navController: NavHostController) {
    val container = LocalAppContainer.current
    val appState = LocalAppState.current
    val network by appState.currentNetwork.collectAsStateWithLifecycle()
    val coordinator = container.registrationCoordinator
    val manager by container.walletManagerStore.activeManager.collectAsStateWithLifecycle()

    val identitiesFlow = remember(network) {
        container.database.identityDao().observeByNetwork(network.ffiValue)
    }
    val identities by identitiesFlow.collectEachAsStateWithLifecycle(initialValue = emptyList())
    val controllers by coordinator.controllers.collectAsStateWithLifecycle()
    val addressFundControllers by container.addressFundCoordinator.controllers
        .collectAsStateWithLifecycle()
    var menuExpanded by remember { mutableStateOf(false) }
    // Remove from Device (← `identityPendingRemoval` in IdentitiesContentView.swift).
    val scope = rememberCoroutineScope()
    var pendingRemoval by remember { mutableStateOf<IdentityEntity?>(null) }
    var removalMessage by remember { mutableStateOf<String?>(null) }

    // DB-backed resumable orphan asset locks (ADDR-03), merged into the
    // "Pending Platform Top Ups" surface below alongside the in-flight
    // controllers. The Identities tab is network-scoped (not wallet-scoped),
    // so we observe resumable top-up locks across EVERY loaded wallet and tag
    // each with its owning wallet id for the Resume navigation.
    // ← the DB-backed orphan half of `PendingPlatformFundFromAssetLocksList.swift`.
    //
    // BOTH top-up funding types are observed (see
    // `RESUMABLE_TOP_UP_FUNDING_TYPES`). This used to call
    // `observeResumableAddressTopUps`, which pins `fundingTypeRaw = 4`, so a
    // stalled or RecoveredFromChain SHIELDED top-up (`5`) was returned by no
    // query this screen — or any other production surface — ran, and the
    // funds it represents were unreachable from the UI entirely.
    val loadedWallets by (manager?.wallets
        ?: MutableStateFlow(emptyMap())).collectAsStateWithLifecycle()
    val walletIdHexes = loadedWallets.keys.sorted()
    val resumableLocks by remember(walletIdHexes) {
        resumableTopUpsAcrossWallets(
            walletIdHexes = walletIdHexes,
            observe = container.database.assetLockDao()::observeByWalletAndFundingType,
            markedOperationIds = container.walletDrainCoordinator.markedOperationIds,
        )
    }.collectAsStateWithLifecycle(initialValue = emptyList())

    pendingRemoval?.let { identity ->
        RemoveIdentityDialog(
            displayName = identity.displayName(),
            onConfirm = {
                pendingRemoval = null
                scope.launch {
                    removalMessage = removeIdentityFromDeviceMessage(manager, identity.identityId)
                }
            },
            onDismiss = { pendingRemoval = null },
        )
    }
    ErrorAlertDialog(message = removalMessage, title = "Remove from Device") { removalMessage = null }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Identities") },
                navigationIcon = { BackArrowUnlessTab(navController) },
                actions = {
                    IconButton(
                        onClick = { menuExpanded = true },
                        modifier = Modifier.testTag("identities.addMenu"),
                    ) {
                        Icon(Icons.Default.Add, contentDescription = "Identity actions")
                    }
                    DropdownMenu(expanded = menuExpanded, onDismissRequest = { menuExpanded = false }) {
                        DropdownMenuItem(
                            text = { Text("Create Identity") },
                            modifier = Modifier.testTag("identities.createIdentity"),
                            onClick = {
                                menuExpanded = false
                                navController.navigate(CreateIdentity)
                            },
                        )
                        DropdownMenuItem(
                            text = { Text("Load Identity") },
                            modifier = Modifier.testTag("identities.loadIdentity"),
                            onClick = {
                                menuExpanded = false
                                navController.navigate(LoadIdentity)
                            },
                        )
                        DropdownMenuItem(
                            text = { Text("Search Wallets for Identities") },
                            modifier = Modifier.testTag("identities.searchWallets"),
                            onClick = {
                                menuExpanded = false
                                navController.navigate(SearchWalletsForIdentities)
                            },
                        )
                        DropdownMenuItem(
                            text = { Text("Top Up Another Identity") },
                            modifier = Modifier.testTag("identities.topUpExternal"),
                            onClick = {
                                menuExpanded = false
                                navController.navigate(TopUpExternalIdentity)
                            },
                        )
                        DropdownMenuItem(
                            text = { Text("State Transitions") },
                            modifier = Modifier.testTag("identities.stateTransitions"),
                            onClick = {
                                menuExpanded = false
                                navController.navigate(StateTransitions)
                            },
                        )
                    }
                },
            )
        },
    ) { padding ->
        LazyColumn(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding),
            contentPadding = PaddingValues(16.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            val active = coordinator.activeControllers()
            if (active.isNotEmpty()) {
                item { SectionHeader("Pending Registrations") }
                items(active, key = { it.slotRowId }) { controller ->
                    PendingRegistrationRow(controller, navController)
                }
            }

            val activeFundings = container.addressFundCoordinator.activeControllers()
            if (activeFundings.isNotEmpty() || resumableLocks.isNotEmpty()) {
                item {
                    PendingAssetLocksList(
                        controllers = activeFundings,
                        navController = navController,
                        resumableLocks = resumableLocks,
                        // Per-wallet double-consume guard: an in-flight funding on
                        // a wallet might be driving one of that wallet's orphan
                        // outpoints, so suppress Resume on every orphan of a wallet
                        // that has any InFlight controller. ← Swift hasActiveFunding.
                        hasActiveFundingFor = { walletIdHex ->
                            activeFundings.any {
                                it.walletId.toHex() == walletIdHex && it.phase.value.isActive
                            }
                        },
                    )
                }
            }

            if (identities.isEmpty() && active.isEmpty()) {
                item {
                    Column(
                        modifier = Modifier
                            .fillMaxSize()
                            .padding(top = 48.dp, start = 24.dp, end = 24.dp),
                        verticalArrangement = Arrangement.spacedBy(12.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                    ) {
                        Box(
                            modifier = Modifier
                                .size(72.dp)
                                .clip(CircleShape)
                                .background(MaterialTheme.colorScheme.primaryContainer),
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(
                                Icons.Filled.Person,
                                contentDescription = null,
                                tint = MaterialTheme.colorScheme.onPrimaryContainer,
                                modifier = Modifier.size(36.dp),
                            )
                        }
                        Text("No Identities", style = MaterialTheme.typography.titleLarge)
                        Text(
                            "Register or load an identity on ${network.displayName}.",
                            style = MaterialTheme.typography.bodyMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            } else {
                if (identities.isNotEmpty()) {
                    item { SectionHeader("Identities") }
                }
                items(identities, key = { it.identityId.toHexString() }) { identity ->
                    RemovableIdentityRow(onRemoveRequested = { pendingRemoval = identity }) {
                        EntityRow(
                            icon = Icons.Filled.Person,
                            title = identity.displayName(),
                            subtitle = if (identity.isLocal) {
                                "${identity.balance} credits"
                            } else {
                                "${identity.balance} credits · loaded"
                            },
                            onClick = {
                                navController.navigate(IdentityDetail(identity.identityId.toHexString()))
                            },
                            modifier = Modifier.testTag(
                                "identities.row.${identity.identityId.toHexString()}",
                            ),
                        )
                    }
                }
            }

            // The way in to the masternodes the loaded wallets own. iOS lists them in a
            // segment of this tab (`masternodesSection` in IdentitiesContentView.swift).
            item {
                EntityRow(
                    icon = Icons.Filled.Dns,
                    title = "Masternodes",
                    onClick = { navController.navigate(WalletMasternodes) },
                    modifier = Modifier.testTag("identities.masternodes"),
                )
            }

            // The way in to the masternodes followed without owning them. Always
            // there: tracking one needs no identity and no wallet masternode
            // (← `trackedMasternodesSection` in IdentitiesContentView.swift, dashpay/platform#7743).
            item {
                EntityRow(
                    icon = Icons.Filled.Visibility,
                    title = "Tracked Masternodes",
                    onClick = { navController.navigate(TrackedMasternodes) },
                    modifier = Modifier.testTag("identities.trackedMasternodes"),
                )
            }
        }
    }
}

/** The name a row and the removal dialog show for [this] identity. */
private fun IdentityEntity.displayName(): String =
    mainDpnsName ?: alias ?: identityId.toHexString().take(16)
