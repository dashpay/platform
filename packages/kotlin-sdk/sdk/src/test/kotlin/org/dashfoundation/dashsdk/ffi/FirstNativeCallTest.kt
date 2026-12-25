package org.dashfoundation.dashsdk.ffi

import androidx.room.Room
import androidx.test.core.app.ApplicationProvider
import kotlinx.coroutines.runBlocking
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.funding.ShieldedProver
import org.dashfoundation.dashsdk.identity.DataContractUpdateSource
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.persistence.NativeCanonicalTokenIds
import org.dashfoundation.dashsdk.security.KeystoreSigner
import org.dashfoundation.dashsdk.security.MnemonicResolverAndPersister
import org.dashfoundation.dashsdk.security.WalletStorage
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner

/**
 * Calls that need no native handle may be the first SDK call of a process, so
 * each must load the native library before it reaches a native method. This
 * host JVM has no `libdash_sdk_jni.so`: a call that loads it first fails with
 * the library's name, one that forgot fails with the native method's name. On
 * a device the same path loads the library and goes on.
 */
@RunWith(RobolectricTestRunner::class)
class FirstNativeCallTest {

    private fun assertLoadsTheLibraryFirst(call: () -> Unit) {
        val error = assertThrows(Throwable::class.java) { call() }
        val causes = generateSequence(error) { it.cause }.toList()
        assertTrue(
            "expected the library load to fail, got $causes",
            causes.any { it is UnsatisfiedLinkError && it.message?.contains("dash_sdk_jni") == true },
        )
    }

    @Test
    fun shouldLoadTheLibraryBeforeWarmingUpTheProver() =
        assertLoadsTheLibraryFirst { runBlocking { ShieldedProver.warmUp() } }

    @Test
    fun shouldLoadTheLibraryBeforeAskingWhetherTheProverIsReady() =
        assertLoadsTheLibraryFirst { runBlocking { ShieldedProver.isReady() } }

    @Test
    fun shouldLoadTheLibraryBeforeReadingTheInvitationFloor() =
        assertLoadsTheLibraryFirst { Dashpay.minInvitationDuffs }

    @Test
    fun shouldLoadTheLibraryBeforeReadingTheInvitationCap() =
        assertLoadsTheLibraryFirst { Dashpay.maxInvitationDuffs }

    @Test
    fun shouldLoadTheLibraryBeforeSplittingAContractUpdate() =
        assertLoadsTheLibraryFirst { DataContractUpdateSource.split("{}") }

    @Test
    fun shouldLoadTheLibraryBeforeCalculatingATokenId() =
        assertLoadsTheLibraryFirst { NativeCanonicalTokenIds.canonicalTokenId(ByteArray(32), 0) }

    @Test
    fun shouldLoadTheLibraryBeforeCreatingAMnemonicResolver() =
        assertLoadsTheLibraryFirst {
            MnemonicResolverAndPersister(WalletStorage(ApplicationProvider.getApplicationContext()))
        }

    @Test
    fun shouldLoadTheLibraryBeforeCreatingASigner() {
        val database = Room.inMemoryDatabaseBuilder(
            ApplicationProvider.getApplicationContext(),
            DashDatabase::class.java,
        ).build()
        try {
            assertLoadsTheLibraryFirst {
                KeystoreSigner(
                    storage = WalletStorage(ApplicationProvider.getApplicationContext()),
                    network = Network.TESTNET,
                    biometricGate = null,
                    platformAddressDao = database.platformAddressDao(),
                )
            }
        } finally {
            database.close()
        }
    }
}
