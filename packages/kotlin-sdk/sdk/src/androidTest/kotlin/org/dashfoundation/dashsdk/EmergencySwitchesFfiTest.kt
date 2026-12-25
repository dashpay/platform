package org.dashfoundation.dashsdk

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.EmergencySwitchesNative
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.ffi.SdkNative
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * How the three emergency switch exports read `switchName` on a device. They read it with
 * `decision_proposals::read_cstring`, the strict UTF-16 reader: a name with an unpaired
 * surrogate or a NUL is refused at the JNI boundary with InvalidParameter (1), and a
 * well-formed name crosses intact. rs-sdk-ffi reads the switch name before anything else
 * (before the voter's key or signer and before the network), so every call here is
 * refused offline. `createTrusted` prefetches quorums in the background, so the fixture
 * points it at an unused loopback port.
 */
@RunWith(AndroidJUnit4::class)
class EmergencySwitchesFfiTest {

    private val proTxHash = ByteArray(32) { 0x11 }
    private val votingKey = ByteArray(32) { 0x22 }
    private val votingAddress = ByteArray(20) { 0x33 }

    private var handle = 0L

    @Before
    fun createSdk() {
        NativeLoader.ensureLoaded()
        handle = SdkNative.createTrusted(
            network = 1,
            dapiAddresses = null,
            quorumUrl = "https://127.0.0.1:1",
            skipAssetLockProofVerification = false,
            requestRetryCount = 3,
            requestTimeoutMs = 30_000,
            platformVersion = 0,
        )
        assertNotEquals("createTrusted must return a live handle", 0L, handle)
    }

    @After
    fun destroySdk() {
        SdkNative.destroy(handle)
    }

    /** Each export, called with [name]. */
    private fun exports(name: String): Map<String, () -> Unit> = mapOf(
        "getFlips" to { EmergencySwitchesNative.getFlips(handle, name, null, 0) },
        "vote" to {
            EmergencySwitchesNative.vote(handle, name, true, proTxHash, votingKey, 1, false)
        },
        // The signer handle is never used: the name is refused before the voter is read.
        "voteWithSigner" to {
            EmergencySwitchesNative.voteWithSigner(handle, name, true, proTxHash, votingAddress, 0L, false)
        },
    )

    @Test
    fun shouldRefuseASwitchNameWithAnUnpairedSurrogate() {
        for (name in listOf("a\uD800b", "\uDC00", "pay\uD83D")) {
            for ((export, call) in exports(name)) {
                val error = assertCode(1, export, call)
                val message = error.message.orEmpty()
                assertTrue("$export: $message", message.contains(
                    "switchName is not well-formed UTF-16",
                ))
            }
        }
    }

    @Test
    fun shouldRefuseASwitchNameWithANul() {
        for ((export, call) in exports("a\u0000b")) {
            val error = assertCode(1, export, call)
            val message = error.message.orEmpty()
            assertTrue("$export: $message", message.contains(
                "switchName contained an interior NUL",
            ))
        }
    }

    /**
     * A well-formed name with a supplementary character reaches rs-sdk-ffi unchanged: it
     * names no switch, and the refusal quotes it back. Replaced or shortened text would not
     * match.
     */
    @Test
    fun shouldPassAWellFormedSwitchNameThroughIntact() {
        val name = "stop😀"
        for ((export, call) in exports(name)) {
            val message = assertCode(1, export, call).message.orEmpty()
            assertTrue("$export: $message", message.contains("not an emergency switch"))
            assertTrue("$export: $message", message.contains("`$name`"))
        }
    }

    private fun assertCode(code: Int, export: String, call: () -> Unit): DashSDKException {
        val error = assertThrows(export, DashSDKException::class.java) { call() }
        assertEquals("$export: ${error.message}", code, error.code)
        return error
    }
}
