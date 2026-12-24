package org.dashfoundation.example.ui.identity

import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.cancel
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.wallet.TrackedAssetLock
import org.dashfoundation.example.services.RegistrationCoordinator
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * The end of the create-identity form when the slot of the lock to resume
 * holds a registration that may have gone through (TEST_PLAN ID-01): the
 * form says so and offers the release, instead of a Create Identity tap that
 * sends nothing and shows the old failure again.
 */
@RunWith(RobolectricTestRunner::class)
class CreateIdentitySubmitAreaTest {

    @get:Rule
    val compose = createComposeRule()

    private val scope = CoroutineScope(Dispatchers.Unconfined)
    private val coordinator = RegistrationCoordinator(scope)
    private val walletId = ByteArray(32) { 0xAA.toByte() }
    private var resumeLock by mutableStateOf<TrackedAssetLock?>(null)
    private var submits = 0

    @After
    fun tearDown() = scope.cancel()

    private fun lock(slot: Int) = TrackedAssetLock(
        outpointTxid = ByteArray(32) { 7 },
        outpointVout = 0,
        fundingType = TrackedAssetLock.FundingType.IDENTITY_REGISTRATION,
        status = TrackedAssetLock.Status.INSTANT_SEND_LOCKED,
        registrationIndex = slot,
        instantLockPresent = true,
        chainLockHeight = 0,
        identityRecipient = null,
        identityRecipientUnassigned = false,
    )

    /** A registration at slot 0 that ended "May have gone through" (MAYBE_SENT). */
    private fun failUnconfirmedAtSlotZero() {
        coordinator.startRegistration(
            walletId, 0,
            body = {
                throw DashSdkError.fromNative(
                    DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 6, "no answer", 0, 0, 2, false, null),
                )
            },
        )
    }

    private fun show() = compose.setContent {
        Column {
            CreateIdentitySubmitArea(
                coordinator = coordinator,
                walletId = walletId,
                resumeLock = resumeLock,
                canSubmit = true,
                isSubmitting = false,
                onSubmit = { submits++ },
            )
        }
    }

    @Test
    fun `should say why a resume cannot start and allow it after the release`() {
        failUnconfirmedAtSlotZero()
        resumeLock = lock(slot = 0)
        show()

        compose.onNodeWithTag("createIdentity.hold").assertIsDisplayed()
            .assertTextContains("release the earlier registration", substring = true)
        compose.onNodeWithTag("createIdentity.submit").assertIsNotEnabled().performClick()
        assertEquals("a held slot submits nothing", 0, submits)

        compose.onNodeWithTag("createIdentity.release").performClick()
        compose.onNodeWithTag("createIdentity.release.confirm").performClick()

        compose.onNodeWithTag("createIdentity.hold").assertDoesNotExist()
        assertNull(coordinator.controller(walletId, 0))
        compose.onNodeWithTag("createIdentity.submit").assertIsEnabled().performClick()
        assertEquals(1, submits)
    }

    @Test
    fun `should follow the chosen lock's slot and leave fresh funding alone`() {
        failUnconfirmedAtSlotZero()
        show()
        compose.onNodeWithTag("createIdentity.submit").assertIsEnabled()

        resumeLock = lock(slot = 0)
        compose.onNodeWithTag("createIdentity.submit").assertIsNotEnabled()

        resumeLock = lock(slot = 1)
        compose.onNodeWithTag("createIdentity.hold").assertDoesNotExist()
        compose.onNodeWithTag("createIdentity.submit").assertIsEnabled()
    }

    @Test
    fun `should say so when the slot becomes held while the form is open`() {
        resumeLock = lock(slot = 0)
        show()
        compose.onNodeWithTag("createIdentity.submit").assertIsEnabled()

        compose.runOnIdle { failUnconfirmedAtSlotZero() }

        compose.onNodeWithTag("createIdentity.hold").assertIsDisplayed()
        compose.onNodeWithTag("createIdentity.submit").assertIsNotEnabled()
    }
}
