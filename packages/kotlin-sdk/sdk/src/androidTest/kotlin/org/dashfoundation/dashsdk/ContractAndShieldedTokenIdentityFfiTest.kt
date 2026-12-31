package org.dashfoundation.dashsdk

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.dashfoundation.dashsdk.ffi.AssetLockBuiltBridge
import org.dashfoundation.dashsdk.ffi.ContractModerationNative
import org.dashfoundation.dashsdk.ffi.ContractQueriesNative
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.FundingNative
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.ffi.ShieldedTokenIdentityNative
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assume.assumeTrue
import org.junit.Test
import org.junit.runner.RunWith

/**
 * The exports added for the Kotlin SDK's parity with the Swift SDK's contract and shielded
 * token calls bind with the descriptors their `*Native` objects declare, through the loaded
 * library: the wallet's contract fee claims and moderation writes
 * (`rs-unified-sdk-jni/src/contract_moderation_wallet.rs`), the contract history and
 * many-fetch reads (`contract_queries.rs`), the identity-funded token pool calls
 * (`shielded_token_identity.rs`) and the asset-lock-built callback of shielded funding
 * (`funding.rs`). Each is called with an argument the C type cannot carry, so the JNI layer
 * refuses it with code 1 before any C call: nothing is signed and nothing reaches the network.
 * The Rust tests of those files check the parameter lists against the Kotlin declarations.
 */
@RunWith(AndroidJUnit4::class)
class ContractAndShieldedTokenIdentityFfiTest {

    private val id = ByteArray(32) { 7 }
    private val shortId = ByteArray(31)
    private val recipient = ByteArray(43) { 1 }

    private fun code(block: () -> Unit): Int = assertThrows(DashSDKException::class.java) { block() }.code

    @Test
    fun shouldBindTheContractModerationWalletSymbolsAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        assertEquals(1, code { ContractModerationNative.feeClaimEligibility(1L, shortId) })
        assertEquals(1, code { ContractModerationNative.moderationOffer(1L, shortId) })
        assertEquals(1, code { ContractModerationNative.feeClaim(1L, id, id, 256, 1L, null) })
        assertEquals(1, code { ContractModerationNative.feeClaim(1L, id, id, 0, 0L, null) })
        assertEquals(
            1,
            code {
                ContractModerationNative.userModerate(1L, id, id, id, -1, false, 0L, "", null, 1L, null)
            },
        )
        assertEquals(
            1,
            code {
                ContractModerationNative.userModerate(1L, id, id, id, 0, false, 0L, "", shortId, 1L, null)
            },
        )
        assertEquals(
            1,
            code { ContractModerationNative.documentDelete(1L, id, id, "post", shortId, "", null, 1L, null) },
        )
        assertEquals(
            1,
            code { ContractModerationNative.documentRestore(1L, id, shortId, "post", byteArrayOf(1), 1L, null) },
        )
        assertEquals(
            1,
            code {
                ContractModerationNative.documentChangeFields(1L, id, id, "post", id, "{\u0000}", "", null, 1L, null)
            },
        )
        assertEquals(
            1,
            code {
                ContractModerationNative.documentProposeSettledDeletion(1L, id, id, "post", id, "", null, 0L, null)
            },
        )
        assertEquals(1, code { ContractModerationNative.teamActionApprove(1L, id, id, shortId, 1L, null) })
    }

    @Test
    fun shouldBindTheContractQuerySymbolsAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        val contract = "11111111111111111111111111111111"
        assertEquals(1, code { ContractQueriesNative.dataContractFetchHistory(0L, contract, -1L, 0L, 0L) })
        assertEquals(1, code { ContractQueriesNative.dataContractFetchHistory(0L, contract, 0L, 1L shl 32, 0L) })
        // Valid arguments reach rs-sdk-ffi, which refuses a null SDK handle.
        code { ContractQueriesNative.dataContractFetchHistory(0L, contract, 100L, 0L, 0L) }
        code { ContractQueriesNative.dataContractsFetchMany(0L, arrayOf(contract)) }
    }

    @Test
    fun shouldBindTheShieldedTokenIdentitySymbolsAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        // The exports exist only in a build with shielded support.
        assumeTrue("the native library has no shielded support", Sdk.hasShielded())
        assertEquals(
            1,
            code {
                ShieldedTokenIdentityNative.transferFromIdentityV2(1L, id, 1L, -1, id, id, 0, recipient, 1L, 1L, false)
            },
        )
        assertEquals(
            1,
            code {
                ShieldedTokenIdentityNative.unshieldFromIdentityV2(1L, id, 1L, 0, id, id, 65_536, id, 1L, 1L, false)
            },
        )
        assertEquals(
            1,
            code { ShieldedTokenIdentityNative.burnFromPoolFromIdentityV2(1L, id, 1L, 0, shortId, id, 0, 1L, 1L, false) },
        )
        assertEquals(
            1,
            code { ShieldedTokenIdentityNative.shieldFromIdentityV2(1L, id, 0, id, id, 0, 1L, 0L, null) },
        )
        // An evidence slot that is not one element is refused before anything is signed.
        assertEquals(
            1,
            code { ShieldedTokenIdentityNative.shieldFromIdentityV2(1L, id, 0, id, id, 0, 1L, 1L, arrayOfNulls(2)) },
        )
        assertEquals(
            1,
            code { ShieldedTokenIdentityNative.purchaseToPoolFromIdentityV2(1L, id, -1, id, id, 0, 1L, 1L, 1L, false) },
        )
        assertEquals(
            1,
            code {
                ShieldedTokenIdentityNative.mintToPoolFromIdentityV2(1L, id, 0, id, id, 0, 1L, "a\u0000b", 1L, false)
            },
        )
    }

    @Test
    fun shouldBindShieldedFundFromAssetLockWithTheBuiltCallback() {
        NativeLoader.ensureLoaded()
        assumeTrue("the native library has no shielded support", Sdk.hasShielded())
        val bridge = AssetLockBuiltBridge { }
        assertEquals(
            1,
            code { FundingNative.shieldedFundFromAssetLockV2(1L, id, 0, 0L, recipient, null, 1L, bridge, false) },
        )
        assertEquals(
            1,
            code { FundingNative.shieldedFundFromAssetLockV2(1L, id, -1, 1L, recipient, null, 1L, null, false) },
        )
    }
}
