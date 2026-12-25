package org.dashfoundation.dashsdk

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.ffi.QueriesNative
import org.dashfoundation.dashsdk.ffi.SdkNative
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertThrows
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/**
 * Round trips of `QueriesNative.identityFetchPublicKeysWithBlockTime`
 * (`rs-unified-sdk-jni/src/identity_public_keys.rs`) through platform-wallet-ffi's
 * `platform_wallet_fetch_identity_public_keys` on a device: the symbol name, the method
 * descriptor, the argument marshalling and the error code Kotlin maps. Every call here is
 * refused before anything reaches the network, so `createTrusted` only builds the client.
 */
@RunWith(AndroidJUnit4::class)
class FetchedIdentityPublicKeysFfiTest {

    private var handle = 0L

    @Before
    fun createSdk() {
        NativeLoader.ensureLoaded()
        handle = SdkNative.createTrusted(
            network = 1,
            dapiAddresses = null,
            quorumUrl = null,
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

    /** A null SDK handle has no inner `Sdk`; platform-wallet-ffi refuses it with InvalidParameter (1). */
    @Test
    fun shouldRefuseANullSdkHandle() {
        assertCode(1) { QueriesNative.identityFetchPublicKeysWithBlockTime(0L, ByteArray(32)) }
    }

    /** The JNI layer refuses an identity id that is not 32 bytes before the C function reads it. */
    @Test
    fun shouldRefuseAnIdentityIdThatIsNot32BytesBeforeTheNetwork() {
        for (size in listOf(0, 31, 33)) {
            assertCode(1) { QueriesNative.identityFetchPublicKeysWithBlockTime(handle, ByteArray(size)) }
        }
    }

    private fun assertCode(code: Int, call: () -> Unit): DashSDKException {
        val error = assertThrows(DashSDKException::class.java) { call() }
        assertEquals(error.message, code, error.code)
        return error
    }
}
