package org.dashfoundation.example.ui.contracts

import androidx.compose.material3.Text
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.navigation.compose.NavHost
import androidx.navigation.compose.composable
import androidx.navigation.compose.rememberNavController
import org.dashfoundation.example.navigation.Diagnostics
import org.dashfoundation.example.navigation.DpnsTest
import org.dashfoundation.example.navigation.QueriesList
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/** The two diagnostics of plan row SYS-04 open from the query list, their only way in. */
@RunWith(RobolectricTestRunner::class)
class QueriesListNavigationTest {

    @get:Rule
    val compose = createComposeRule()

    private fun open(row: String) {
        compose.setContent {
            val navController = rememberNavController()
            NavHost(navController, startDestination = QueriesList) {
                composable<QueriesList> { QueriesListScreen(navController) }
                composable<Diagnostics> { Text("diagnostics opened") }
                composable<DpnsTest> { Text("dpns test opened") }
            }
        }
        compose.onNodeWithTag("queries.row.$row").performScrollTo().performClick()
    }

    @Test
    fun should_open_the_dpns_test_screen() {
        open("testDPNSQueries")
        compose.onNodeWithText("dpns test opened").assertIsDisplayed()
    }

    @Test
    fun should_open_the_diagnostics_screen() {
        open("runAllQueries")
        compose.onNodeWithText("diagnostics opened").assertIsDisplayed()
    }
}
