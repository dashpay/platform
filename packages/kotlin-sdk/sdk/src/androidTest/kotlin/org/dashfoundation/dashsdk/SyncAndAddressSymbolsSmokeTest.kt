package org.dashfoundation.dashsdk

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.MasternodesNative
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.ffi.P2pqkhFundingNative
import org.dashfoundation.dashsdk.ffi.P2pqkhNative
import org.dashfoundation.dashsdk.ffi.PlatformAddressAmountsNative
import org.dashfoundation.dashsdk.ffi.ShieldP2pqkhNative
import org.dashfoundation.dashsdk.ffi.SyncStatusNative
import org.dashfoundation.dashsdk.ffi.WalletManagerNative
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assume.assumeTrue
import org.junit.Test
import org.junit.runner.RunWith

/**
 * The JNI symbols of the sync, masternode and Platform address calls bind
 * with the descriptors their Kotlin `external` declarations name, and refuse
 * bad input at the boundary (code 1) before any wallet is looked up. A
 * descriptor mismatch fails here with `UnsatisfiedLinkError` or
 * `NoSuchMethodError`, which a JVM test can not see.
 */
@RunWith(AndroidJUnit4::class)
class SyncAndAddressSymbolsSmokeTest {

    @Test
    fun shouldBindTheMasternodeSymbolsAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        val shortWallet = assertThrows(DashSDKException::class.java) {
            MasternodesNative.list(0L, ByteArray(31))
        }
        assertEquals(1, shortWallet.code)
        val badHint = assertThrows(DashSDKException::class.java) {
            MasternodesNative.withdrawalKeys(0L, ByteArray(32), ByteArray(32), true, -1L)
        }
        assertEquals(1, badHint.code)
        val negativeAmount = assertThrows(DashSDKException::class.java) {
            MasternodesNative.withdraw(0L, ByteArray(32), ByteArray(32), -1L, false, null, false, 0L, 1L)
        }
        assertEquals(1, negativeAmount.code)
        val noResolver = assertThrows(DashSDKException::class.java) {
            MasternodesNative.withdraw(0L, ByteArray(32), ByteArray(32), 1L, false, "yAddress", false, 0L, 0L)
        }
        assertEquals(1, noResolver.code)
    }

    @Test
    fun shouldBindThePlatformAddressAmountSymbolsAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        assertThrows(DashSDKException::class.java) { PlatformAddressAmountsNative.totalCredits(0L) }
        val negativeAmount = assertThrows(DashSDKException::class.java) {
            PlatformAddressAmountsNative.preflightWithdrawalAmount(0L, 0, -1L, 144)
        }
        assertEquals(1, negativeAmount.code)
        val negativeAccount = assertThrows(DashSDKException::class.java) {
            PlatformAddressAmountsNative.withdrawAmount(0L, -1, 1L, "yAddress", 144, 1L)
        }
        assertEquals(1, negativeAccount.code)
        val noSigner = assertThrows(DashSDKException::class.java) {
            PlatformAddressAmountsNative.withdrawAmount(0L, 0, 1L, "yAddress", 144, 0L)
        }
        assertEquals(1, noSigner.code)
        // The fee ceiling is read before the recipients: a negative one is
        // refused at the boundary, never read as a huge ceiling.
        val negativeCeiling = assertThrows(DashSDKException::class.java) {
            WalletManagerNative.walletFundFromAssetLock(0L, 100_000L, true, -1L, 0, 0, ByteArray(4), 0L, 0L)
        }
        assertEquals(1, negativeCeiling.code)
    }

    @Test
    fun shouldBindTheP2pqkhSymbolsAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        val defaults = P2pqkhNative.defaults()
        assertEquals(2, defaults.size)
        assertThrows(DashSDKException::class.java) { P2pqkhNative.addresses(0L) }
        assertThrows(DashSDKException::class.java) { P2pqkhNative.balance(0L) }
        assertThrows(DashSDKException::class.java) { P2pqkhNative.awaitingStorage(0L) }
        val badKeyType = assertThrows(DashSDKException::class.java) {
            P2pqkhNative.receiveAddress(0L, 0, 256)
        }
        assertEquals(1, badKeyType.code)
        val badAccount = assertThrows(DashSDKException::class.java) {
            P2pqkhNative.receiveAddress(0L, -1, 5)
        }
        assertEquals(1, badAccount.code)
        assertEquals(1, assertThrows(DashSDKException::class.java) { P2pqkhNative.addressesToDerive(0L, -1) }.code)
        assertEquals(1, assertThrows(DashSDKException::class.java) { P2pqkhNative.derive(0L, 5, 0L) }.code)
        assertEquals(1, assertThrows(DashSDKException::class.java) { P2pqkhNative.refresh(0L, ByteArray(31)) }.code)
        assertEquals(
            1,
            assertThrows(DashSDKException::class.java) {
                P2pqkhNative.transfer(0L, 0, null, ByteArray(4), 1L, 0L)
            }.code,
        )
        assertEquals(
            1,
            assertThrows(DashSDKException::class.java) {
                P2pqkhNative.withdraw(0L, 0, null, "yAddress", 144, 0L, 1L)
            }.code,
        )
        assertEquals(
            1,
            assertThrows(DashSDKException::class.java) {
                P2pqkhNative.withdrawWithinFeeLimit(0L, 0, "yAddress", 144, -1L, 1L, 1L)
            }.code,
        )
        assertEquals(
            1,
            assertThrows(DashSDKException::class.java) {
                P2pqkhNative.withdrawAmount(0L, 0, -1L, "yAddress", 144, 1L, 1L)
            }.code,
        )
        assertEquals(
            1,
            assertThrows(DashSDKException::class.java) {
                P2pqkhNative.preflightWithdrawal(0L, 0, 144, 0L)
            }.code,
        )
        assertEquals(
            1,
            assertThrows(DashSDKException::class.java) {
                P2pqkhNative.preflightWithdrawalAmount(0L, 0, -1L, 144, 1L)
            }.code,
        )
    }

    @Test
    fun shouldBindTheP2pqkhFundingSymbolsAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        fun refused(call: () -> Unit) = assertEquals(1, assertThrows(DashSDKException::class.java) { call() }.code)
        val id = ByteArray(32)
        refused { P2pqkhFundingNative.topUpIdentity(0L, ByteArray(31), 0, 1L, 0L, 1L, 1L) }
        refused { P2pqkhFundingNative.topUpIdentity(0L, id, -1, 1L, 0L, 1L, 1L) }
        refused { P2pqkhFundingNative.topUpIdentity(0L, id, 0, 1L, -1L, 1L, 1L) }
        refused { P2pqkhFundingNative.topUpIdentity(0L, id, 0, 1L, 0L, 1L, 0L) }
        refused { P2pqkhFundingNative.registerIdentity(0L, -1, ByteArray(4), 1L, 1L, 0, 1L) }
        refused { P2pqkhFundingNative.registerIdentity(0L, 0, ByteArray(4), 1L, 0L, 0, 1L) }
        refused { P2pqkhFundingNative.registerIdentity(0L, 0, ByteArray(4), 1L, 1L, 0, 1L) }
    }

    @Test
    fun shouldBindTheShieldFromP2pqkhSymbolsAndRejectInvalidInput() {
        Sdk.initialize()
        assumeTrue("a shielded build", Sdk.hasShielded())
        fun refused(call: () -> Unit) = assertEquals(1, assertThrows(DashSDKException::class.java) { call() }.code)
        val id = ByteArray(32)
        refused { ShieldP2pqkhNative.preflight(0L, ByteArray(31), 0) }
        refused { ShieldP2pqkhNative.preflight(0L, id, -1) }
        refused { ShieldP2pqkhNative.shield(0L, id, 0, 0, -1L, false, 0L, 1L, 1L) }
        // A negative limit is refused, never read as a huge one.
        refused { ShieldP2pqkhNative.shield(0L, id, 0, 0, 1L, true, -1L, 1L, 1L) }
        refused { ShieldP2pqkhNative.shield(0L, id, 0, 0, 1L, false, 0L, 1L, 0L) }
    }

    @Test
    fun shouldBindTheSyncStatusSymbolsAndRejectAnUnknownManager() {
        NativeLoader.ensureLoaded()
        assertThrows(DashSDKException::class.java) {
            SyncStatusNative.lastShieldedSyncUnixSeconds(0L)
        }
    }
}
