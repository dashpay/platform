package org.dashfoundation.example

import android.content.Intent
import android.os.Bundle
import android.view.WindowManager
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.testTagsAsResourceId
import androidx.fragment.app.FragmentActivity
import org.dashfoundation.example.di.AppContainer
import org.dashfoundation.example.di.LocalAppContainer
import org.dashfoundation.example.di.LocalAppState
import org.dashfoundation.example.di.LocalAppUiState
import org.dashfoundation.example.services.auth.AuthPrompt
import org.dashfoundation.example.ui.AppRoot
import org.dashfoundation.example.ui.components.LocalSecureWindowHolds
import org.dashfoundation.example.ui.components.SecureWindowHolds
import org.dashfoundation.example.ui.theme.ExampleTheme
import org.dashfoundation.example.util.SensitiveClipboard

/**
 * [FragmentActivity] (not plain ComponentActivity) because androidx
 * BiometricPrompt requires one — the [AuthPrompt] gate is bound to this
 * activity's lifecycle.
 */
class MainActivity : FragmentActivity() {
    private val secureWindowHolds = SecureWindowHolds(::setSecureScreen)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Before any wallet code runs: Rust reads what this sets once.
        DebugLaunchHooks.apply(intent, savedInstanceState)
        enableEdgeToEdge()

        val container: AppContainer = (application as ExampleApplication).container

        // Bind the Activity-bound biometric prompt into the app-scoped
        // delegating gate (KeystoreSigner + the seed/recovery flows all
        // route through it). Re-binding on recreation is intentional.
        container.biometricGate.delegate = AuthPrompt(this)

        // Cold-start deep link (`dashpay://invite` / legacy applink) — the
        // analog of iOS `.onOpenURL`. Parked in AppUiState until the claim
        // sheet can consume it (survives a walletless fresh install).
        captureInviteIntent(intent, container)

        setContent {
            // Expose Compose testTags as uiautomator resource-ids so the
            // TEST_PLAN's on-device flows are drivable via adb (the Android
            // analog of iOS's accessibility identifiers being queryable).
            androidx.compose.foundation.layout.Box(
                androidx.compose.ui.Modifier.semantics { testTagsAsResourceId = true },
            ) {
            ExampleTheme {
                CompositionLocalProvider(
                    LocalAppContainer provides container,
                    LocalAppState provides container.appState,
                    LocalAppUiState provides container.appUiState,
                    LocalSecureWindowHolds provides secureWindowHolds,
                ) {
                    AppRoot()
                }
            }
            }
        }
    }

    override fun onStart() {
        super.onStart()
        (application as ExampleApplication).container.p2pqkhDiscoveryCoordinator.setInBackground(false)
    }

    /** This is the app's only activity: stopped, and not to be recreated, the app is in the background. */
    override fun onStop() {
        super.onStop()
        if (!isChangingConfigurations) {
            (application as ExampleApplication).container.p2pqkhDiscoveryCoordinator.setInBackground(true)
        }
    }

    /** Retry a clipboard clear that fell due while the app was unfocused. */
    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) SensitiveClipboard.onFocusGained(this)
    }

    /** Warm-start deep link (launchMode=singleTop). */
    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        captureInviteIntent(intent, (application as ExampleApplication).container)
    }

    /**
     * Park an invitation link from a VIEW intent. Accepts the custom
     * `dashpay://invite` scheme and the legacy AppsFlyer
     * `https://invitations.dashpay.io/applink` host (both parsed leniently
     * Rust-side). The URI is a bearer credential — never log it. The intent
     * is consumed one-shot: its data is scrubbed after capture so an
     * Activity recreation (rotation, process restore) can't re-park a link
     * that was already claimed.
     */
    private fun captureInviteIntent(intent: Intent?, container: AppContainer) {
        if (intent?.action != Intent.ACTION_VIEW) return
        val uri = intent.data ?: return
        val isInviteScheme = uri.scheme == "dashpay" && uri.host == "invite"
        val isLegacyApplink = uri.scheme == "https" &&
            uri.host == "invitations.dashpay.io" && uri.path == "/applink"
        if (isInviteScheme || isLegacyApplink) {
            container.appUiState.pendingInviteUri.value = uri.toString()
        }
        intent.data = null
        setIntent(intent)
    }

    private fun setSecureScreen(secure: Boolean) {
        if (secure) {
            window.setFlags(
                WindowManager.LayoutParams.FLAG_SECURE,
                WindowManager.LayoutParams.FLAG_SECURE,
            )
        } else {
            window.clearFlags(WindowManager.LayoutParams.FLAG_SECURE)
        }
    }
}
