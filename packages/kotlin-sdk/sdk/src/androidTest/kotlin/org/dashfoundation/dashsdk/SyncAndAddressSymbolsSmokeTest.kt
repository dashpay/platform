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
import org.dashfoundation.dashsdk.ffi.TrackedMasternodesNative
import org.dashfoundation.dashsdk.ffi.WalletManagerNative
import org.dashfoundation.dashsdk.wallet.P2pqkhDiscoveryStop
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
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
        val negativeBalance = assertThrows(DashSDKException::class.java) {
            MasternodesNative.withdrawalAmounts(0L, -1L)
        }
        assertEquals(1, negativeBalance.code)
        val noManager = assertThrows(DashSDKException::class.java) {
            MasternodesNative.withdrawalAmounts(0L, 1L)
        }
        assertEquals(1001, noManager.code)
        val negativeAmount = assertThrows(DashSDKException::class.java) {
            MasternodesNative.withdraw(0L, ByteArray(32), ByteArray(32), -1L, false, null, false, 0L, 1L, null)
        }
        assertEquals(1, negativeAmount.code)
        val noResolver = assertThrows(DashSDKException::class.java) {
            MasternodesNative.withdraw(0L, ByteArray(32), ByteArray(32), 1L, false, "yAddress", false, 0L, 0L, null)
        }
        assertEquals(1, noResolver.code)
    }

    /**
     * The tracked masternode and locator symbols. Bad input is refused at the
     * boundary (code 1) before any manager is looked up; with good input and
     * no manager, Rust answers its invalid-handle code (1001). The capability
     * call needs no manager, and its answer is Rust's.
     */
    @Test
    fun shouldBindTheTrackedMasternodeSymbolsAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        val hash = ByteArray(32)
        fun code(block: () -> Unit): Int = assertThrows(DashSDKException::class.java) { block() }.code

        assertEquals(1, code { TrackedMasternodesNative.track(0L, ByteArray(31), null) })
        assertEquals(1, code { TrackedMasternodesNative.untrack(0L, ByteArray(31)) })
        assertEquals(1, code { TrackedMasternodesNative.setLabel(0L, ByteArray(31), "label") })
        assertEquals(1, code { TrackedMasternodesNative.refresh(0L, ByteArray(31)) })
        assertEquals(1, code { TrackedMasternodesNative.capabilities(256) })
        assertEquals(1, code { TrackedMasternodesNative.capabilities(-1) })
        val key = "0".repeat(64).toByteArray()
        assertEquals(1, code { TrackedMasternodesNative.withdraw(0L, hash, -1L, 0, key, null, null) })
        assertEquals(1, code { TrackedMasternodesNative.withdraw(0L, hash, 1L, 256, key, null, null) })
        assertEquals(1, code { TrackedMasternodesNative.withdraw(0L, hash, 1L, 0, byteArrayOf(0x31, 0), null, null) })
        assertEquals(1, code { TrackedMasternodesNative.locate(0L, byteArrayOf(0x31, 0), false) })
        assertEquals(1, code { TrackedMasternodesNative.verifyKey(0L, ByteArray(31), 0, key) })
        assertEquals(1, code { TrackedMasternodesNative.verifyKey(0L, hash, 256, key) })
        assertEquals(1, code { TrackedMasternodesNative.verifyKey(0L, hash, 0, byteArrayOf(0x31, 0)) })

        val invalidHandle = 1001
        assertEquals(invalidHandle, code { TrackedMasternodesNative.track(0L, hash, "label") })
        assertEquals(invalidHandle, code { TrackedMasternodesNative.untrack(0L, hash) })
        assertEquals(invalidHandle, code { TrackedMasternodesNative.setLabel(0L, hash, null) })
        assertEquals(invalidHandle, code { TrackedMasternodesNative.list(0L) })
        assertEquals(invalidHandle, code { TrackedMasternodesNative.refresh(0L, hash) })
        assertEquals(invalidHandle, code { TrackedMasternodesNative.locate(0L, "1.2.3.4".toByteArray(), false) })
        assertEquals(invalidHandle, code { TrackedMasternodesNative.verifyKey(0L, hash, 0, key) })
        // A role Rust does not know is its invalid-parameter code, before the manager is looked up.
        assertEquals(1002, code { TrackedMasternodesNative.verifyKey(0L, hash, 42, key) })

        assertEquals(0, TrackedMasternodesNative.capabilities(0))
        // The owner key (role 0) and the payout address key (role 4) each withdraw.
        assertEquals(1, TrackedMasternodesNative.capabilities(1))
        assertEquals(1, TrackedMasternodesNative.capabilities(1 shl 4))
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
        assertThrows(DashSDKException::class.java) { P2pqkhNative.addressForms(0L, ByteArray(32)) }
        assertEquals(1, assertThrows(DashSDKException::class.java) { P2pqkhNative.addressForms(0L, ByteArray(31)) }.code)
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
                P2pqkhNative.withdrawWithinFeeLimit(0L, 0, "yAddress", 144, -1L, 1L, 1L, null)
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

        // The search for the wallet's addresses and its stop. Bad input is
        // refused at the boundary (code 1) before the manager, the stop or
        // the resolver is looked at.
        val keyType = defaults[0].toInt()
        val walletId = ByteArray(32)
        fun refused(call: () -> Unit) = assertEquals(1, assertThrows(DashSDKException::class.java) { call() }.code)
        refused { P2pqkhNative.discover(0L, walletId, 256, 1L, 0L) }
        refused { P2pqkhNative.discover(0L, walletId, -1, 1L, 0L) }
        refused { P2pqkhNative.discover(0L, ByteArray(31), keyType, 1L, 0L) }
        refused { P2pqkhNative.discover(0L, walletId, keyType, 0L, 0L) }

        // A stop is made, used and freed without a search. Freeing it twice
        // is ignored; stopping a freed one, or none, is Rust's `NotFound`.
        val notFound = 1098
        val stop = P2pqkhNative.discoveryStopCreate()
        assertNotEquals(0L, stop)
        assertNotEquals(stop, P2pqkhNative.discoveryStopCreate().also(P2pqkhNative::discoveryStopDestroy))
        P2pqkhNative.discoveryStop(stop)
        P2pqkhNative.discoveryStop(stop)
        P2pqkhNative.discoveryStopDestroy(stop)
        P2pqkhNative.discoveryStopDestroy(stop)
        P2pqkhNative.discoveryStopDestroy(0L)
        assertEquals(notFound, assertThrows(DashSDKException::class.java) { P2pqkhNative.discoveryStop(stop) }.code)
        assertEquals(notFound, assertThrows(DashSDKException::class.java) { P2pqkhNative.discoveryStop(0L) }.code)

        // The Kotlin owner of a stop: stopping and closing it in any order,
        // more than once, never throws.
        P2pqkhDiscoveryStop().use { owned ->
            owned.stop()
            owned.close()
            owned.stop()
        }
    }

    @Test
    fun shouldBindTheP2pqkhFundingSymbolsAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        fun refused(call: () -> Unit) = assertEquals(1, assertThrows(DashSDKException::class.java) { call() }.code)
        val id = ByteArray(32)
        refused { P2pqkhFundingNative.topUpIdentity(0L, ByteArray(31), 0, 1L, 0L, 1L, 1L, null) }
        refused { P2pqkhFundingNative.topUpIdentity(0L, id, -1, 1L, 0L, 1L, 1L, null) }
        refused { P2pqkhFundingNative.topUpIdentity(0L, id, 0, 1L, -1L, 1L, 1L, null) }
        refused { P2pqkhFundingNative.topUpIdentity(0L, id, 0, 1L, 0L, 1L, 0L, null) }
        // An evidence slot that is not a one-element array is refused before anything is sent.
        refused { P2pqkhFundingNative.topUpIdentity(0L, id, 0, 1L, 0L, 1L, 1L, arrayOfNulls(2)) }
        refused { P2pqkhFundingNative.registerIdentity(0L, -1, ByteArray(4), 1L, 1L, 0, 1L, null) }
        refused { P2pqkhFundingNative.registerIdentity(0L, 0, ByteArray(4), 1L, 0L, 0, 1L, null) }
        refused { P2pqkhFundingNative.registerIdentity(0L, 0, ByteArray(4), 1L, 1L, 0, 1L, null) }
    }

    @Test
    fun shouldBindTheShieldFromP2pqkhSymbolsAndRejectInvalidInput() {
        Sdk.initialize()
        assumeTrue("a shielded build", Sdk.hasShielded())
        fun refused(call: () -> Unit) = assertEquals(1, assertThrows(DashSDKException::class.java) { call() }.code)
        val id = ByteArray(32)
        refused { ShieldP2pqkhNative.preflight(0L, ByteArray(31), 0) }
        refused { ShieldP2pqkhNative.preflight(0L, id, -1) }
        refused { ShieldP2pqkhNative.shield(0L, id, 0, 0, -1L, false, 0L, 1L, 1L, false) }
        // A negative limit is refused, never read as a huge one.
        refused { ShieldP2pqkhNative.shield(0L, id, 0, 0, 1L, true, -1L, 1L, 1L, false) }
        refused { ShieldP2pqkhNative.shield(0L, id, 0, 0, 1L, false, 0L, 1L, 0L, false) }
        // Only the shield within a fee limit hands out evidence: asking without one is refused.
        refused { ShieldP2pqkhNative.shield(0L, id, 0, 0, 1L, false, 0L, 1L, 1L, true) }
    }

    @Test
    fun shouldBindTheSyncStatusSymbolsAndRejectAnUnknownManager() {
        NativeLoader.ensureLoaded()
        assertThrows(DashSDKException::class.java) {
            SyncStatusNative.lastShieldedSyncUnixSeconds(0L)
        }
    }
}
