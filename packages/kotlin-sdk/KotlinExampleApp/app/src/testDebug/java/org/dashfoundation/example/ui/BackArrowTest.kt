package org.dashfoundation.example.ui

import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.navigation.NavGraph.Companion.findStartDestination
import androidx.navigation.NavHostController
import androidx.navigation.compose.NavHost
import androidx.navigation.compose.composable
import androidx.navigation.compose.rememberNavController
import androidx.navigation.toRoute
import org.dashfoundation.example.di.AppContainer
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.di.LocalAppUiState
import org.dashfoundation.example.navigation.AddressFundProgress
import org.dashfoundation.example.navigation.ContractsHome
import org.dashfoundation.example.navigation.DashPayHome
import org.dashfoundation.example.navigation.DashPayInvitations
import org.dashfoundation.example.navigation.IdentitiesHome
import org.dashfoundation.example.navigation.RegistrationProgress
import org.dashfoundation.example.navigation.SettingsHome
import org.dashfoundation.example.navigation.ShieldedFundProgress
import org.dashfoundation.example.navigation.SyncHome
import org.dashfoundation.example.navigation.TransitionDetailRoute
import org.dashfoundation.example.navigation.WalletsHome
import org.dashfoundation.example.ui.contracts.ContractsHomeScreen
import org.dashfoundation.example.ui.dashpay.DashPayTabScreen
import org.dashfoundation.example.ui.dashpay.InvitationsScreen
import org.dashfoundation.example.ui.funding.AddressFundProgressScreen
import org.dashfoundation.example.ui.identity.IdentitiesHomeScreen
import org.dashfoundation.example.ui.identity.RegistrationProgressScreen
import org.dashfoundation.example.ui.shielded.ShieldedFundProgressScreen
import org.dashfoundation.example.ui.transitions.TransitionDetailScreen
import org.dashfoundation.example.ui.wallet.WalletsScreen
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment

/** A screen opened from another one has a Back arrow, and the same screen shown as a tab has none. */
@RunWith(RobolectricTestRunner::class)
class BackArrowTest {

    @get:Rule
    val compose = createComposeRule()

    private lateinit var navController: NavHostController
    private val walletId = "00".repeat(32)

    /** The screens in the app's graph, on its start destination; Settings stands for the opener. */
    private fun show() {
        val container = AppContainer(RuntimeEnvironment.getApplication())
        compose.setContent {
            CompositionLocalProvider(
                LocalAppContainer provides container,
                LocalAppState provides container.appState,
                LocalAppUiState provides container.appUiState,
            ) { Graph() }
        }
    }

    @Composable
    private fun Graph() {
        navController = rememberNavController()
        NavHost(navController, startDestination = SyncHome) {
            composable<SyncHome> { Text("start") }
            composable<SettingsHome> { Text("opener") }
            composable<WalletsHome> { WalletsScreen(navController) }
            composable<IdentitiesHome> { IdentitiesHomeScreen(navController) }
            composable<DashPayHome> { DashPayTabScreen(navController) }
            composable<ContractsHome> { ContractsHomeScreen(navController) }
            composable<DashPayInvitations> { InvitationsScreen(navController) }
            composable<RegistrationProgress> { RegistrationProgressScreen(walletId, 0, navController) }
            composable<AddressFundProgress> { AddressFundProgressScreen(it.toRoute(), navController) }
            composable<ShieldedFundProgress> { ShieldedFundProgressScreen(walletId, "00".repeat(43), navController) }
            composable<TransitionDetailRoute> {
                TransitionDetailScreen(it.toRoute<TransitionDetailRoute>().transitionKey, navController)
            }
        }
    }

    /** As `MainScreen` selects a tab. */
    private fun selectTab(route: Any) = compose.runOnIdle {
        navController.navigate(route) {
            popUpTo(navController.graph.findStartDestination().id) { saveState = true }
            launchSingleTop = true
            restoreState = true
        }
    }

    private fun assertBackLeadsToTheOpener(route: Any) {
        show()
        selectTab(SettingsHome)
        compose.runOnIdle { navController.navigate(route) }
        compose.onNodeWithContentDescription("Back").assertIsDisplayed().performClick()
        compose.onNodeWithText("opener").assertIsDisplayed()
    }

    private fun assertNoArrowAsTab(route: Any, title: String) {
        show()
        selectTab(route)
        compose.onNodeWithText(title).assertIsDisplayed()
        compose.onNodeWithContentDescription("Back").assertDoesNotExist()
    }

    @Test
    fun `should lead back from DashPay`() = assertBackLeadsToTheOpener(DashPayHome)

    /** The screen that leaves can still be tapped while it fades out. */
    @Test
    fun `should go back one screen on a double tap`() {
        show()
        selectTab(SettingsHome)
        compose.runOnIdle { navController.navigate(ContractsHome) }
        val tap = compose.onNodeWithContentDescription("Back").fetchSemanticsNode()
            .config[SemanticsActions.OnClick].action!!
        compose.runOnIdle { repeat(2) { tap() } }
        compose.onNodeWithText("opener").assertIsDisplayed()
    }

    @Test
    fun `should lead back from Wallets`() = assertBackLeadsToTheOpener(WalletsHome)

    @Test
    fun `should lead back from Identities`() = assertBackLeadsToTheOpener(IdentitiesHome)

    @Test
    fun `should lead back from Contracts`() = assertBackLeadsToTheOpener(ContractsHome)

    @Test
    fun `should lead back from Sent Invitations`() = assertBackLeadsToTheOpener(DashPayInvitations(null))

    @Test
    fun `should lead back from the progress of a registration`() =
        assertBackLeadsToTheOpener(RegistrationProgress(walletId, 0))

    @Test
    fun `should lead back from the progress of a Platform top up`() =
        assertBackLeadsToTheOpener(AddressFundProgress(walletId, recipientHashHex = "00".repeat(20)))

    @Test
    fun `should lead back from the progress of a shield`() =
        assertBackLeadsToTheOpener(ShieldedFundProgress(walletId, "00".repeat(43)))

    @Test
    fun `should lead back from an unknown transition`() =
        assertBackLeadsToTheOpener(TransitionDetailRoute("no such transition"))

    @Test
    fun `should show no arrow on the DashPay tab`() = assertNoArrowAsTab(DashPayHome, "DashPay")

    @Test
    fun `should show no arrow on the Wallets tab`() = assertNoArrowAsTab(WalletsHome, "Wallets")

    @Test
    fun `should show no arrow on the Identities tab`() = assertNoArrowAsTab(IdentitiesHome, "Identities")
}
