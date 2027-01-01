package org.dashfoundation.dashsdk

import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import kotlinx.coroutines.Dispatchers
import org.dashfoundation.dashsdk.batch.TransitionPair
import org.dashfoundation.dashsdk.batch.WaitEvidenceResult
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.evidenceOrThrow
import org.dashfoundation.dashsdk.credits.FundingInput
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.errors.PaymentDelivery
import org.dashfoundation.dashsdk.ffi.AddressHistoryNative
import org.dashfoundation.dashsdk.ffi.AddressPrivateKeyNative
import org.dashfoundation.dashsdk.ffi.AppTransitionNative
import org.dashfoundation.dashsdk.ffi.BatchNative
import org.dashfoundation.dashsdk.ffi.ContractFeeSharesNative
import org.dashfoundation.dashsdk.ffi.ContractModerationNative
import org.dashfoundation.dashsdk.ffi.ContractSaveNative
import org.dashfoundation.dashsdk.ffi.ContractUpdateNative
import org.dashfoundation.dashsdk.ffi.CreditsNative
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.ffi.DashpayNative
import org.dashfoundation.dashsdk.ffi.DpnsContestsNative
import org.dashfoundation.dashsdk.ffi.DpnsGiveUpNative
import org.dashfoundation.dashsdk.ffi.DpnsMarketplaceNative
import org.dashfoundation.dashsdk.ffi.FundingNative
import org.dashfoundation.dashsdk.ffi.HandbackNative
import org.dashfoundation.dashsdk.ffi.IdentityKeyLimitsNative
import org.dashfoundation.dashsdk.ffi.IdentityTokenSyncNative
import org.dashfoundation.dashsdk.ffi.IdentityNative
import org.dashfoundation.dashsdk.ffi.KeyExchangesNative
import org.dashfoundation.dashsdk.ffi.IdentityPrivateKeyMatch
import org.dashfoundation.dashsdk.ffi.IdentityRemovalNative
import org.dashfoundation.dashsdk.ffi.IdentityWithdrawalsNative
import org.dashfoundation.dashsdk.ffi.ManagerSnapshotsNative
import org.dashfoundation.dashsdk.ffi.MasternodeVoteNative
import org.dashfoundation.dashsdk.ffi.MasternodeVotingKeyNative
import org.dashfoundation.dashsdk.ffi.MnemonicNative
import org.dashfoundation.dashsdk.ffi.NativeKeyExchangeSecretStoreBridge
import org.dashfoundation.dashsdk.ffi.NativeMnemonicBridge
import org.dashfoundation.dashsdk.ffi.NativePersistenceBridge
import org.dashfoundation.dashsdk.ffi.P2pqkhNative
import org.dashfoundation.dashsdk.ffi.TrackedMasternodeData
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.ffi.PlatformInfoNative
import org.dashfoundation.dashsdk.ffi.QueriesNative
import org.dashfoundation.dashsdk.ffi.SdkNative
import org.dashfoundation.dashsdk.ffi.TransactionsNative
import org.dashfoundation.dashsdk.ffi.TransitionNative
import org.dashfoundation.dashsdk.ffi.NativeSignerBridge
import org.dashfoundation.dashsdk.ffi.SignerNative
import org.dashfoundation.dashsdk.ffi.WalletDpnsNative
import org.dashfoundation.dashsdk.ffi.TokenGroupQueriesNative
import org.dashfoundation.dashsdk.ffi.TokenHistoryNative
import org.dashfoundation.dashsdk.ffi.TokenPriceTiersNative
import org.dashfoundation.dashsdk.ffi.TokensNative
import org.dashfoundation.dashsdk.ffi.WalletManagerNative
import org.dashfoundation.dashsdk.ffi.WalletUtilitiesNative
import org.dashfoundation.dashsdk.identity.IdentityPubkey
import org.dashfoundation.dashsdk.identity.IdentityPubkeyCodec
import org.dashfoundation.dashsdk.identity.KeyPurpose
import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.identity.SecurityLevel
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.persistence.PlatformWalletPersistenceHandler
import org.dashfoundation.dashsdk.tokens.ContactCodeKind
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddressKind
import org.dashfoundation.dashsdk.tokens.DashPayPaymentAddresses
import org.dashfoundation.dashsdk.tokens.Dashpay
import org.dashfoundation.dashsdk.wallet.WithdrawalFees
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import org.junit.runner.RunWith

/**
 * A-M1 gate: proves the native library loads on-device, JNI_OnLoad ran,
 * symbols resolve, and an SDK handle round-trips create → getNetwork →
 * destroy. No network access is required — `createTrusted` only builds the
 * client; it does not connect.
 */
@RunWith(AndroidJUnit4::class)
class FfiSmokeTest {

    @Test
    fun should_round_trip_opaque_transition_pairs_and_keep_the_native_id() {
        val tx = byteArrayOf(-1, 0, -128)
        val witness = byteArrayOf(0, -1, 1)
        val pair = TransitionPair.fromBytes(tx, witness)
        assertArrayEquals(tx, pair.transaction)
        assertArrayEquals(witness, pair.witness)
        assertEquals(32, pair.id.size)
        for (absent in listOf(null, byteArrayOf())) {
            val pruned = TransitionPair.fromBytes(tx, absent)
            assertNull(pruned.witness)
            assertArrayEquals(pair.id, pruned.id)
        }
        assertThrows(DashSDKException::class.java) { TransitionNative.broadcast(0L, tx, witness) }
        assertThrows(DashSDKException::class.java) { TransitionNative.verifiedReceipt(0L, tx, null) }
    }

    @Test
    fun should_bind_pending_batch_exports_and_reject_invalid_ids_and_slots() {
        NativeLoader.ensureLoaded()
        val id = ByteArray(32)
        val error = arrayOfNulls<String>(1)
        assertEquals(1, assertThrows(DashSDKException::class.java) {
            BatchNative.listPendingBatches(1L, ByteArray(31))
        }.code)
        assertEquals(1, assertThrows(DashSDKException::class.java) {
            BatchNative.resolvePendingBatch(1L, id, ByteArray(33), error)
        }.code)
        assertEquals(1, assertThrows(DashSDKException::class.java) {
            BatchNative.resolvePendingBatch(1L, id, id, emptyArray())
        }.code)
        assertEquals(DashSDKException.CODE_PLATFORM_WALLET_NOT_FOUND, assertThrows(DashSDKException::class.java) {
            BatchNative.listPendingBatches(-1L, id)
        }.code)
        assertEquals(DashSDKException.CODE_PLATFORM_WALLET_NOT_FOUND, assertThrows(DashSDKException::class.java) {
            BatchNative.resolvePendingBatch(-1L, id, id, error)
        }.code)
        assertEquals(DashSDKException.CODE_PLATFORM_WALLET_NOT_FOUND, assertThrows(DashSDKException::class.java) {
            BatchNative.retryPendingBatch(-1L, id, id, error)
        }.code)
        assertNull(error.single())
    }

    @Test
    fun should_bind_batch_exports_and_reject_bad_inputs_before_signing() {
        NativeLoader.ensureLoaded()
        val error = arrayOfNulls<String>(1)
        val sdk = assertThrows(DashSDKException::class.java) {
            BatchNative.executeSdk(0L, ByteArray(32), "[]", 0L, 0L, 0, true, error)
        }
        assertEquals(1, sdk.code)
        val short = assertThrows(DashSDKException::class.java) {
            BatchNative.executeWallet(1L, ByteArray(31), "[]", 0, 1L, error)
        }
        assertEquals(1, short.code)
        val invalidText = assertThrows(DashSDKException::class.java) {
            BatchNative.executeWallet(1L, ByteArray(32), "[\u0000]", 0, 1L, error)
        }
        assertEquals(1, invalidText.code)
        assertNull(error.single())
    }

    /**
     * The DPNS give-up exports bind with the descriptors
     * `DpnsGiveUpNative` declares: bad input is refused at the JNI boundary
     * (code 1), an unknown wallet handle is not found by Rust, and the pure
     * main-name rule answers without a wallet.
     */
    @Test
    fun dpnsGiveUpSymbolsBindAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        val shortId = assertThrows(DashSDKException::class.java) {
            DpnsGiveUpNative.choices(0L, ByteArray(31), "alice7")
        }
        assertEquals(1, shortId.code)
        assertThrows(DashSDKException::class.java) {
            DpnsGiveUpNative.choices(0L, ByteArray(32), "alice7")
        }
        val badMethod = assertThrows(DashSDKException::class.java) {
            DpnsGiveUpNative.giveUp(0L, ByteArray(32), "alice7", ByteArray(32), 256, 1L, null)
        }
        assertEquals(1, badMethod.code)
        val noSigner = assertThrows(DashSDKException::class.java) {
            DpnsGiveUpNative.giveUp(0L, ByteArray(32), "alice7", ByteArray(32), 0, 0L, null)
        }
        assertEquals(1, noSigner.code)
        assertTrue(DpnsGiveUpNative.clearsMainName("alice7.dash", "Alice7"))
        assertFalse(DpnsGiveUpNative.clearsMainName("Keeper77", "Alice7"))
        assertFalse(DpnsGiveUpNative.clearsMainName(null, "Alice7"))
    }

    /**
     * The wallet utility exports bind with the descriptors Kotlin declares,
     * answer Rust's validation, and refuse out-of-range arguments at the
     * boundary (code 1) before Rust runs.
     */
    @Test
    fun shouldBindTheWalletUtilitySymbols() {
        NativeLoader.ensureLoaded()
        val phrase = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about"
        assertTrue(WalletUtilitiesNative.mnemonicValidate(phrase))
        assertFalse(WalletUtilitiesNative.mnemonicValidate("abandon about"))
        assertFalse(WalletUtilitiesNative.mnemonicValidate("abandon\u0000about"))
        assertFalse(WalletUtilitiesNative.addressValidate("not an address", Network.TESTNET.ffiValue))
        assertThrows(DashSDKException::class.java) { WalletUtilitiesNative.accountXpubToString(ByteArray(0)) }
        val badKind = assertThrows(DashSDKException::class.java) {
            WalletUtilitiesNative.providerKeyAtIndex(0L, 0L, 256, 0, false)
        }
        assertEquals(1, badKind.code)
        val badIndex = assertThrows(DashSDKException::class.java) {
            WalletUtilitiesNative.providerKeyAtIndex(0L, 0L, 10, -1, false)
        }
        assertEquals(1, badIndex.code)
        val shortWallet = assertThrows(DashSDKException::class.java) {
            WalletUtilitiesNative.deriveIdentityKeyAtSlot(Network.TESTNET.ffiValue, ByteArray(31), 0L, 0, 0, 0, null)
        }
        assertEquals(1, shortWallet.code)
        val uneven = assertThrows(DashSDKException::class.java) {
            WalletUtilitiesNative.identityPublicKeyIdForPrivateKey(
                ByteArray(32) { 1 }, intArrayOf(0), IntArray(0), emptyArray(), LongArray(0), Network.TESTNET.ffiValue,
            )
        }
        assertEquals(1, uneven.code)
        assertEquals(
            -1L,
            WalletUtilitiesNative.identityPublicKeyIdForPrivateKey(
                ByteArray(32) { 1 }, IntArray(0), IntArray(0), emptyArray(), LongArray(0), Network.TESTNET.ffiValue,
            ),
        )
    }

    /** The manager snapshot exports bind and refuse a malformed wallet id at the boundary. */
    @Test
    fun shouldBindTheManagerSnapshotSymbols() {
        NativeLoader.ensureLoaded()
        assertThrows(DashSDKException::class.java) { ManagerSnapshotsNative.listWalletIds(0L) }
        assertThrows(DashSDKException::class.java) { ManagerSnapshotsNative.platformAddressSyncConfig(0L) }
        assertThrows(DashSDKException::class.java) { ManagerSnapshotsNative.identitySyncConfig(0L) }
        for (call in listOf<(ByteArray) -> Any?>(
            { ManagerSnapshotsNative.coreWalletState(0L, it) },
            { ManagerSnapshotsNative.identityWalletState(0L, it) },
            { ManagerSnapshotsNative.platformAddressProviderState(0L, it) },
            { ManagerSnapshotsNative.instantSendLockTxids(0L, it) },
            { ManagerSnapshotsNative.identityManagerOutOfWalletIds(0L, it) },
            { ManagerSnapshotsNative.identityManagerWalletIdentities(0L, it) },
        )) {
            val shortId = assertThrows(DashSDKException::class.java) { call(ByteArray(31)) }
            assertEquals(1, shortId.code)
        }
    }

    /** The Platform information exports bind and refuse a null SDK handle. */
    @Test
    fun shouldBindThePlatformInfoSymbols() {
        NativeLoader.ensureLoaded()
        assertThrows(DashSDKException::class.java) { PlatformInfoNative.protocolVersionInfo(0L) }
        assertThrows(DashSDKException::class.java) { PlatformInfoNative.platformStatus(0L) }
        assertThrows(DashSDKException::class.java) {
            PlatformInfoNative.finalizedEpochInfos(0L, null, 0, true)
        }
    }

    /**
     * The DPNS contest, wallet DPNS name and HD-key vote exports bind with the
     * descriptors `DpnsContestsNative`, `WalletDpnsNative` and
     * `MasternodeVoteNative` declare: input outside the FFI's widths, a NUL
     * and a short id are refused at the JNI boundary (code 1) before any
     * network or wallet call.
     */
    @Test
    fun shouldBindTheDpnsContestSymbolsAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        val negativeLimit = assertThrows(DashSDKException::class.java) {
            DpnsContestsNative.allContestedUsernames(0L, -1, null)
        }
        assertEquals(1, negativeLimit.code)
        val nulCursor = assertThrows(DashSDKException::class.java) {
            DpnsContestsNative.allContestedUsernames(0L, 0, "a\u0000b")
        }
        assertEquals(1, nulCursor.code)
        val nulName = assertThrows(DashSDKException::class.java) {
            DpnsContestsNative.contestFundToJoin(0L, "a\u0000b")
        }
        assertEquals(1, nulName.code)
        assertEquals(
            1,
            assertThrows(DashSDKException::class.java) {
                DpnsContestsNative.contestedVoteState(0L, "alice", -1)
            }.code,
        )
        assertEquals(
            1,
            assertThrows(DashSDKException::class.java) {
                DpnsContestsNative.contestedVotersForIdentity(0L, "alice", "a\u0000", 0)
            }.code,
        )
        assertEquals(
            1,
            assertThrows(DashSDKException::class.java) {
                WalletDpnsNative.syncDpnsNames(0L, ByteArray(31))
            }.code,
        )
        assertEquals(
            1,
            assertThrows(DashSDKException::class.java) {
                WalletDpnsNative.fetchContestVoteState(0L, ByteArray(31), "alice")
            }.code,
        )
        val badChoice = assertThrows(DashSDKException::class.java) {
            MasternodeVoteNative.castContestedResourceVote(
                0L, ByteArray(32), ByteArray(32), "c", "domain", "parentNameAndLabel", "[]",
                256, null, false, 0L, 1L,
                null,
            )
        }
        assertEquals(1, badChoice.code)
        val badHint = assertThrows(DashSDKException::class.java) {
            MasternodeVoteNative.castContestedResourceVote(
                0L, ByteArray(32), ByteArray(32), "c", "domain", "parentNameAndLabel", "[]",
                1, null, true, 1L shl 32, 1L,
                null,
            )
        }
        assertEquals(1, badHint.code)
        val noResolver = assertThrows(DashSDKException::class.java) {
            MasternodeVoteNative.castContestedResourceVote(
                0L, ByteArray(32), ByteArray(32), "c", "domain", "parentNameAndLabel", "[]",
                1, null, false, 0L, 0L,
                null,
            )
        }
        assertEquals(1, noResolver.code)
    }

    /**
     * The token history exports bind and refuse a short id, a number outside
     * the FFI byte and a negative limit at the JNI boundary (code 1); the
     * index questions return the wallet's answer without a wallet.
     */
    @Test
    fun shouldBindTheTokenHistorySymbolsAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        fun code(block: () -> Unit): Int = assertThrows(DashSDKException::class.java) { block() }.code
        assertEquals(1, code { TokenHistoryNative.byDate(0L, ByteArray(31), 0, null, 0) })
        assertEquals(1, code { TokenHistoryNative.byDate(0L, ByteArray(32), 256, null, 0) })
        assertEquals(1, code { TokenHistoryNative.byDate(0L, ByteArray(32), 0, null, -1) })
        assertEquals(1, code { TokenHistoryNative.byIdentity(0L, ByteArray(32), 0, -1, ByteArray(32), null, 0) })
        assertEquals(1, code { TokenHistoryNative.emergencyActions(0L, ByteArray(32), 0, ByteArray(3), 0) })
        assertEquals(1, code { TokenHistoryNative.configUpdates(0L, ByteArray(32), 300, null, 0) })
        assertTrue(TokenHistoryNative.kindIsIndexedByDate(0))
        assertFalse(TokenHistoryNative.kindIsIndexedByDate(6))
        assertThrows(DashSDKException::class.java) { TokenHistoryNative.kindIsIndexedByIdentity(0, 2) }
    }

    /** The price tiers export binds and refuses bad input before anything is signed. */
    @Test
    fun shouldBindTheTokenPriceTiersSymbolAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        fun code(block: () -> Unit): Int = assertThrows(DashSDKException::class.java) { block() }.code
        fun call(
            id: ByteArray = ByteArray(32),
            position: Int = 0,
            amounts: LongArray = longArrayOf(1),
            prices: LongArray = longArrayOf(1),
            signer: Long = 1L,
        ) = TokenPriceTiersNative.setPriceTiers(
            0L, id, ByteArray(32), position, amounts, prices, null, 0, 0, null, false, signer, false,
        )
        assertEquals(1, code { call(id = ByteArray(31)) })
        assertEquals(1, code { call(position = 65_536) })
        assertEquals(1, code { call(amounts = longArrayOf(1, 2)) })
        assertEquals(1, code { call(signer = 0L) })
    }

    /**
     * The document, token, contract, DPNS marketplace and Platform address writes take the evidence
     * slot: one that is not a single element is refused (code 1) before anything is signed or sent.
     */
    @Test
    fun shouldRefuseAnEvidenceSlotThatIsNotOneElement() {
        NativeLoader.ensureLoaded()
        val error = assertThrows(DashSDKException::class.java) {
            TransactionsNative.documentEraseAndObserve(
                0L, ByteArray(32), ByteArray(32), "note", ByteArray(32), 0L, arrayOfNulls(2),
            )
        }
        assertEquals(1, error.code)
        val trade = assertThrows(DashSDKException::class.java) {
            DpnsMarketplaceNative.setPrice(0L, ByteArray(32), "alice", 1L, 1L, arrayOfNulls(2))
        }
        assertEquals(1, trade.code)
        val withdrawal = assertThrows(DashSDKException::class.java) {
            P2pqkhNative.withdrawWithinFeeLimit(0L, 0, "yAddress", 144, 1L, 1L, 1L, arrayOfNulls(2))
        }
        assertEquals(1, withdrawal.code)
    }

    /** The token and group query exports bind; a null SDK handle is the FFI's error. */
    @Test
    fun shouldBindTheTokenGroupQuerySymbolsAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        assertThrows(DashSDKException::class.java) { TokenGroupQueriesNative.identitiesTokenBalances(0L, "a", "b") }
        assertThrows(DashSDKException::class.java) { TokenGroupQueriesNative.identityTokenInfos(0L, "a", null) }
        assertThrows(DashSDKException::class.java) { TokenGroupQueriesNative.identitiesTokenInfos(0L, "a", "b") }
        assertThrows(DashSDKException::class.java) { TokenGroupQueriesNative.groupInfos(0L, "a", false, 0, true, 0) }
        val badPosition = assertThrows(DashSDKException::class.java) {
            TokenGroupQueriesNative.groupInfos(0L, "a", true, 65_536, true, 0)
        }
        assertEquals(1, badPosition.code)
        val badLimit = assertThrows(DashSDKException::class.java) {
            QueriesNative.groupGetActions(0L, "a", 0, 0, null, true, 65_536)
        }
        assertEquals(1, badLimit.code)
    }

    /** The identity token sync exports bind and refuse a short id or a ragged token list (code 1). */
    @Test
    fun shouldBindTheIdentityTokenSyncSymbolsAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        fun code(block: () -> Unit): Int = assertThrows(DashSDKException::class.java) { block() }.code
        assertEquals(1, code { IdentityTokenSyncNative.lastSyncUnixSeconds(0L, ByteArray(31)) })
        assertEquals(1, code { IdentityTokenSyncNative.unregisterIdentity(0L, ByteArray(33)) })
        assertEquals(1, code { IdentityTokenSyncNative.updateWatchedTokens(0L, ByteArray(32), ByteArray(33)) })
        assertEquals(1, code { IdentityTokenSyncNative.stateForIdentity(0L, ByteArray(1)) })
        assertThrows(DashSDKException::class.java) { IdentityTokenSyncNative.allRows(0L) }
        assertThrows(DashSDKException::class.java) { IdentityTokenSyncNative.isSyncing(0L) }
    }

    @Test
    fun handbackFailureCarriesTheWalletsClass() {
        NativeLoader.ensureLoaded()
        val failure = assertThrows(DashSDKException::class.java) {
            HandbackNative.throwFailure("the output: unreadable")
        }
        assertEquals(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 5, failure.code)
        assertEquals("the output: unreadable", failure.message)
        assertEquals(PaymentDelivery.MAYBE_SENT, failure.paymentDelivery)
        assertFalse(failure.retryable)
        assertFalse("a handback failure carries no consensus code", failure.platformRefusal)
    }

    /**
     * A typed write's evidence that is missing or unreadable, turned into a failure with
     * [evidenceOrThrow], throws Rust's handback failure, as the votes' `...WithWaitResult` forms
     * did before they returned a [WaitEvidenceResult]: possibly sent, not retryable, not
     * Platform's refusal. No vote is sent; only the native library is needed.
     */
    @Test
    fun evidenceOrThrowThrowsTheHandbackFailure() {
        NativeLoader.ensureLoaded()
        for (none in listOf<WaitEvidenceResult>(
            WalletWriteEvidenceResult.NotWritten,
            WalletWriteEvidenceResult.Unreadable("broken"),
        )) {
            val failure = assertThrows("$none", DashSdkError::class.java) { none.evidenceOrThrow() }
            assertEquals("$none", PaymentDelivery.MAYBE_SENT, failure.delivery)
            assertFalse("$none", failure.isRetryable)
            assertFalse("$none", failure.isPlatformRefusal)
            assertTrue("$none: ${failure.message}", failure.message.orEmpty().contains("wait evidence"))
        }
    }

    /**
     * Loading maps Rust's prepared failures: the handback failure is Rust's
     * (`ErrorSerialization`, MAYBE_SENT, not retryable), and each class falls
     * back where `support::fallback_for` sends it.
     */
    @Test
    fun loadingMapsRustsPreparedFallbacks() {
        NativeLoader.ensureLoaded()
        val handback = checkNotNull(DashSdkError.preparedHandbackFailure)
        assertEquals(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 4, handback.native?.code)
        assertEquals(PaymentDelivery.MAYBE_SENT, handback.delivery)
        assertFalse(handback.isRetryable)
        assertFalse(handback.isPlatformRefusal)
        // One slot per `PlatformWalletFFIPaymentDelivery` class, at its
        // discriminant (None 0 … Unknown 4).
        assertEquals(5, DashSdkError.preparedFallbackSlots)
        for ((delivery, expected) in listOf(0 to null, 1 to null, 2 to handback, 3 to handback)) {
            val native = DashSDKException(1006, "failure", 0, 0, delivery, false)
            assertSame("class $delivery", expected, DashSdkError.preparedFallback(native))
        }
        val unclassified = checkNotNull(
            DashSdkError.preparedFallback(DashSDKException(1099, "failure", 0, 0, 4, false)),
        )
        assertEquals(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 99, unclassified.native?.code)
        assertNull(unclassified.delivery)
        assertFalse(unclassified.isRetryable)
        assertFalse(unclassified.isPlatformRefusal)
        assertNull(DashSdkError.preparedFallback(DashSDKException(3, "network")))
    }

    @Test
    fun documentEraseAndObserveBindsAndRejectsInvalidInput() {
        NativeLoader.ensureLoaded()
        val error = assertThrows(DashSDKException::class.java) {
            TransactionsNative.documentEraseAndObserve(
                0L, ByteArray(32), ByteArray(32), "note", ByteArray(32), 0L, null,
            )
        }
        assertEquals(1003, error.code)
    }

    /**
     * The withdrawal fee-rate getter binds and reads the Rust SDK's default
     * (`DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE`): the default Kotlin's shielded
     * withdrawal passes when its caller omits the rate.
     */
    @Test
    fun shouldBindTheWithdrawalFeeRateGetterAndReadTheRustDefault() {
        assertEquals(144, WithdrawalFees.defaultCoreFeePerByte)
    }

    /** The withdrawal payout binds, refuses a negative amount itself and a missing manager in Rust. */
    @Test
    fun shouldBindTheWithdrawalPayoutAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        val negativeAmount = assertThrows(DashSDKException::class.java) {
            WalletManagerNative.withdrawalPayout(0L, -1L, 144)
        }
        assertEquals(1, negativeAmount.code)
        val noManager = assertThrows(DashSDKException::class.java) {
            WalletManagerNative.withdrawalPayout(0L, 28_360_000L, 144)
        }
        assertEquals(1001, noManager.code)
    }

    @Test
    fun nativeLibraryLoadsAndReportsVersion() {
        NativeLoader.ensureLoaded()
        val version = SdkNative.version()
        assertTrue("version should be non-empty", version.isNotEmpty())
    }

    /**
     * The contract moderation and fee pot reads (protocol version 14) bind with the
     * descriptors `ContractModerationNative` declares: each export reaches its C function,
     * which refuses a null SDK handle, and an argument the C type cannot carry (a list or
     * status byte above 255, a limit that is neither -1 nor a `u32`) is refused by the JNI
     * layer with code 1 before any C call. The reads themselves need a protocol version 14
     * network; their Rust side is covered by the rs-sdk-ffi tests.
     */
    @Test
    fun contractModerationSymbolsBindAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        val contract = "11111111111111111111111111111111"
        val noLimit = ContractModerationNative.NO_LIMIT
        assertThrows(DashSDKException::class.java) {
            ContractModerationNative.getStatus(0L, contract, contract, null)
        }
        assertThrows(DashSDKException::class.java) {
            ContractModerationNative.getStatus(0L, contract, contract, ByteArray(0))
        }
        assertThrows(DashSDKException::class.java) {
            ContractModerationNative.getEntries(0L, contract, 0, null, noLimit)
        }
        assertThrows(DashSDKException::class.java) {
            ContractModerationNative.getDocumentRemovals(0L, contract, "note", null, 20)
        }
        assertThrows(DashSDKException::class.java) {
            ContractModerationNative.getDocumentRemovalsByIds(
                0L, contract, "note", arrayOf(contract),
            )
        }
        assertThrows(DashSDKException::class.java) {
            ContractModerationNative.getTeamActions(0L, contract, 0, null, false, noLimit)
        }
        assertThrows(DashSDKException::class.java) {
            ContractModerationNative.getTeamActionSigners(0L, contract, 1, contract)
        }
        assertThrows(DashSDKException::class.java) {
            ContractModerationNative.getActionCounts(0L, contract)
        }
        assertThrows(DashSDKException::class.java) {
            ContractModerationNative.getFeePots(0L, contract)
        }
        val badList = assertThrows(DashSDKException::class.java) {
            ContractModerationNative.getEntries(0L, contract, 256, null, noLimit)
        }
        assertEquals(1, badList.code)
        val badStatus = assertThrows(DashSDKException::class.java) {
            ContractModerationNative.getTeamActionSigners(0L, contract, -1, contract)
        }
        assertEquals(1, badStatus.code)
        val badLimit = assertThrows(DashSDKException::class.java) {
            ContractModerationNative.getDocumentRemovals(0L, contract, "note", null, -2)
        }
        assertEquals(1, badLimit.code)
    }

    /**
     * The fee share reads and writes (protocol version 16) bind with the descriptors
     * `ContractFeeSharesNative` declares. Each read reaches its C function, which refuses a
     * null SDK handle. Each write reaches its C function, which finds no wallet under handle
     * 0. A number of shares the C type cannot carry is refused by the JNI layer with code 1
     * before any C call, and so is a signer handle of 0. The calls themselves need a protocol
     * version 16 network; their Rust side is covered by the FFI crates' tests.
     */
    @Test
    fun contractFeeSharesSymbolsBindAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        val contract = "11111111111111111111111111111111"
        val id = ByteArray(32)
        val noLimit = ContractModerationNative.NO_LIMIT
        // A live signer that holds no keys: the native functions take a signer pointer, and a
        // made-up one would be undefined behaviour the moment a function read it.
        val signer = SignerNative.createSigner(
            object : NativeSignerBridge() {
                override fun signAsync(pubkeyBytes: ByteArray, keyType: Int, data: ByteArray, completionToken: Long) {
                    SignerNative.completeSign(
                        completionToken,
                        null,
                        SignerNative.SIGNER_ERROR_CODE_KEY_UNAVAILABLE,
                        "test signer holds no keys",
                    )
                }

                override fun canSignWith(pubkeyBytes: ByteArray, keyType: Int): Boolean = false
            },
        )
        assertTrue("createSigner returned a null handle", signer != 0L)
        try {
            feeShareSymbolsBind(contract, id, noLimit, signer)
        } finally {
            SignerNative.destroySigner(signer)
        }
    }

    private fun feeShareSymbolsBind(contract: String, id: ByteArray, noLimit: Long, signer: Long) {
        assertThrows(DashSDKException::class.java) {
            ContractFeeSharesNative.getHolding(0L, contract, contract)
        }
        assertThrows(DashSDKException::class.java) {
            ContractFeeSharesNative.getHolders(0L, contract, null, noLimit)
        }
        assertThrows(DashSDKException::class.java) {
            ContractFeeSharesNative.getOffers(0L, contract, contract, 20)
        }
        assertThrows(DashSDKException::class.java) {
            ContractFeeSharesNative.getOffer(0L, contract, contract)
        }
        val badLimit = assertThrows(DashSDKException::class.java) {
            ContractFeeSharesNative.getHolders(0L, contract, null, -2)
        }
        assertEquals(1, badLimit.code)

        assertThrows(DashSDKException::class.java) {
            ContractFeeSharesNative.transfer(0L, id, id, id, 1, signer, null)
        }
        assertThrows(DashSDKException::class.java) {
            ContractFeeSharesNative.offer(0L, id, id, 1, 1, signer, null)
        }
        assertThrows(DashSDKException::class.java) {
            ContractFeeSharesNative.withdrawOffer(0L, id, id, signer, null)
        }
        assertThrows(DashSDKException::class.java) {
            // The largest price 64 bits hold, as its two's-complement Long.
            ContractFeeSharesNative.purchase(0L, id, id, id, 1, ULong.MAX_VALUE.toLong(), signer, null)
        }
        for (badShares in listOf(-1L, UInt.MAX_VALUE.toLong() + 1)) {
            val refused = assertThrows(DashSDKException::class.java) {
                ContractFeeSharesNative.transfer(0L, id, id, id, badShares, signer, null)
            }
            assertEquals(1, refused.code)
        }
        val noSigner = assertThrows(DashSDKException::class.java) {
            ContractFeeSharesNative.withdrawOffer(0L, id, id, 0L, null)
        }
        assertEquals(1, noSigner.code)
        val shortId = assertThrows(DashSDKException::class.java) {
            ContractFeeSharesNative.offer(0L, ByteArray(31), id, 1, 1, signer, null)
        }
        assertEquals(1, shortId.code)
    }

    @Test
    fun devnetQuorumBaseUrlResolvesANameAndRefusesAReservedOne() {
        NativeLoader.ensureLoaded()
        assertEquals(
            "https://quorums.palmatum.networks.dash.org",
            SdkNative.devnetQuorumBaseUrl("palmatum"),
        )
        assertThrows(DashSDKException::class.java) {
            SdkNative.devnetQuorumBaseUrl("mainnet")
        }
    }

    @Test
    fun spvStartTellsAnEmptyPeerListFromOneWithNoUsablePeer() {
        NativeLoader.ensureLoaded()
        // No manager (handle 0), so nothing starts: the peer check runs
        // before the handle is looked up.
        fun restrictedStart(peers: Array<String>) = assertThrows(DashSDKException::class.java) {
            WalletManagerNative.spvStart(
                managerHandle = 0,
                dataDir = "/nonexistent",
                network = 1,
                userAgent = null,
                peers = peers,
                restrictToConfiguredPeers = true,
                startFromHeight = 0,
                devnetName = null,
                llmqDevnetSize = 0,
                llmqDevnetThreshold = 0,
            )
        }
        // An empty list is an offline start: it passes the peer check and
        // fails on the missing manager (platform-wallet NotFound, 98).
        assertEquals(1098, restrictedStart(emptyArray()).code)
        // A peer that cannot cross as a C string still counts as given, so
        // the start is refused (platform-wallet ErrorInvalidParameter, 2).
        assertEquals(1002, restrictedStart(arrayOf("192.0.2.1:19\u0000999")).code)
    }

    @Test
    fun sdkHandleRoundTrip() {
        NativeLoader.ensureLoaded()
        // Testnet, default DAPI address list, trusted quorum defaults.
        val handle = SdkNative.createTrusted(
            network = 1,
            dapiAddresses = null,
            quorumUrl = null,
            skipAssetLockProofVerification = false,
            requestRetryCount = 3,
            requestTimeoutMs = 30_000,
            platformVersion = 0,
        )
        try {
            assertNotEquals("createTrusted must return a live handle", 0L, handle)
            assertEquals("handle should report testnet", 1, SdkNative.getNetwork(handle))
        } finally {
            SdkNative.destroy(handle)
        }
    }

    @Test
    fun identityPrivateKeySignerKeyTypeSymbolBindsAndNamesTheSigningKeyTypes() {
        NativeLoader.ensureLoaded()
        // ECDSA_SECP256K1, ECDSA_HASH160, ML_DSA_65, SLH_DSA_SHA2_128S,
        // ML_DSA_65_HASH256, ECDSA_P384 (from its 48-byte scalar),
        // ML_DSA_65_ECDSA_P384 (from its 80-byte seed and scalar), ML_DSA_44
        // and ML_DSA_65_ECDSA_P384_HASH256 (from the same 80 bytes).
        for (keyType in listOf(0, 2, 5, 8, 9, 10, 11, 12, 14)) {
            assertTrue("key type $keyType", SignerNative.identityPrivateKeySignsKeyType(keyType))
        }
        // BLS12_381, BIP13_SCRIPT_HASH, EDDSA_25519_HASH160, ML_KEM_768,
        // ML_KEM_1024, ML_KEM_768_ECDH_P384 (which signs nothing, as an
        // ML-KEM key), a number that names no key type, the platform-address
        // tag, and values outside a byte.
        for (keyType in listOf(1, 3, 4, 6, 7, 13, 200, 0xFF, 256, -1)) {
            assertFalse("key type $keyType", SignerNative.identityPrivateKeySignsKeyType(keyType))
        }
    }

    @Test
    fun identityPrivateKeyMatchSymbolBindsAndReturnsRustsVerdict() {
        NativeLoader.ensureLoaded()
        // The secp256k1 private key 1, and its public key: the generator
        // point, compressed.
        val privateKeyOne = ByteArray(32).also { it[31] = 1 }
        val generator = (
            "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798"
        ).chunked(2).map { it.toInt(16).toByte() }.toByteArray()
        val privateKeyTwo = ByteArray(32).also { it[31] = 2 }
        // The raw code the bridge returns, asserted before it is decoded:
        // IdentityPrivateKeyMatch.fromCode reads any unknown code as
        // CANNOT_CHECK, so a decoded assertion alone would let a bridge that
        // returns, say, 99 pass as CANNOT_CHECK. The codes are the bridge
        // contract: 0 matches, 1 does not match, 2 cannot check.
        fun match(keyType: Int, publicKey: ByteArray, privateKey: ByteArray, expectedCode: Int) {
            val code = SignerNative.identityPrivateKeyMatch(keyType, publicKey, privateKey, 1)
            assertEquals("raw verdict code for key type $keyType", expectedCode, code)
            assertEquals(expectedCode, IdentityPrivateKeyMatch.fromCode(code).code)
        }

        match(0, generator, privateKeyOne, expectedCode = 0)
        match(0, generator, privateKeyTwo, expectedCode = 1)
        // A private key of the wrong size.
        match(0, generator, privateKeyOne.copyOf(31), expectedCode = 1)
        // BIP13_SCRIPT_HASH, a number that names no key type, and a value
        // outside a byte: never a mismatch.
        for (keyType in listOf(3, 200, 256, -1)) {
            match(keyType, ByteArray(20) { 1 }, privateKeyOne, expectedCode = 2)
        }
    }

    @Test
    fun mnemonicAndPathSignerSymbolLoadsAndSigns() {
        NativeLoader.ensureLoaded()
        val mnemonicUtf8 = (
            "abandon abandon abandon abandon abandon abandon abandon abandon " +
                "abandon abandon abandon about"
        ).toByteArray(Charsets.UTF_8)
        val signature = try {
            SignerNative.signWithMnemonicAndPathInto(
                mnemonicUtf8 = mnemonicUtf8,
                passphraseUtf8 = null,
                derivationPath = "m/9'/5'/3'/0/0",
                network = Network.TESTNET.ffiValue,
                data = "jni signer smoke".toByteArray(Charsets.UTF_8),
            )
        } finally {
            // JNI copies the phrase into Rust-owned zeroizing memory but
            // deliberately does not mutate the JVM array. Direct callers own
            // this cleanup; the production wrapper applies the same finally.
            mnemonicUtf8.fill(0)
        }

        // Assert only what this smoke test can prove: the native symbol binds
        // and derive-and-sign returns a compact recoverable signature. The
        // array is zeroed by the test's own `finally` above, so asserting it
        // is now zero would only re-check that `fill(0)` works — it would say
        // nothing about JNI, which by contract never scrubs the caller's array.
        assertNotNull("native derive-and-sign should return a signature", signature)
        assertEquals("compact recoverable ECDSA signature", 65, signature!!.size)
    }

    /**
     * DashPay private contact requests (protocol version 15): the
     * `DashpayNative` symbols bind with the descriptors Kotlin declares, and
     * bad input surfaces as a mapped [DashSDKException] rather than a crash.
     * A null resolver is refused before any wallet lookup. The explicit
     * private send and private-reply accept are exported only by a shielded
     * build, so they are probed only there; the sync, the reads and the
     * in-kind accept are exported by every build.
     * The flows themselves need a protocol version 15 network with shielded
     * funds; their Rust side is covered by the platform-wallet and
     * platform-wallet-ffi tests.
     */
    @Test
    fun privateContactRequestSymbolsBindAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        assertThrows(DashSDKException::class.java) {
            DashpayNative.syncPrivateContactRequests(0L, 0L, 1)
        }
        if (Sdk.hasShielded()) {
            for (slot in listOf(null, arrayOfNulls<String>(1))) {
                assertThrows(DashSDKException::class.java) {
                    DashpayNative.sendPrivateContactRequestV2(
                        0L, ByteArray(32), 0L, 0, ByteArray(32), ByteArray(32),
                        0, false, null, null, 0L, slot,
                    )
                }
                assertThrows(DashSDKException::class.java) {
                    DashpayNative.acceptPrivateContactRequestV2(
                        0L, ByteArray(32), 0L, 0, 0L, false, 0L, slot,
                    )
                }
            }
            // An evidence slot that is not one element is refused first, with code 1.
            val badSlot = arrayOfNulls<String>(2)
            assertEquals(
                1,
                assertThrows(DashSDKException::class.java) {
                    DashpayNative.sendPrivateContactRequestV2(
                        0L, ByteArray(32), 0L, 0, ByteArray(32), ByteArray(32),
                        0, false, null, null, 0L, badSlot,
                    )
                }.code,
            )
            assertEquals(
                1,
                assertThrows(DashSDKException::class.java) {
                    DashpayNative.acceptPrivateContactRequestV2(
                        0L, ByteArray(32), 0L, 0, 0L, false, 0L, badSlot,
                    )
                }.code,
            )
        }
        // An unknown wallet handle is NotFound.
        assertThrows(DashSDKException::class.java) {
            DashpayNative.privateContactReadiness(0L, ByteArray(32))
        }
        assertThrows(DashSDKException::class.java) {
            DashpayNative.acceptContactRequestReplyingInKind(
                0L, ByteArray(32), 0L, 0, 0L, false, 0L,
            )
        }
        // The private contact read is benign on a miss (null, as Swift's
        // nil); the pair-hold, public-unconfirmed and restore-failure reads
        // report an unknown wallet handle.
        assertNull(DashpayNative.managedIdentityPrivateContact(0L, ByteArray(32)))
        assertThrows(DashSDKException::class.java) {
            DashpayNative.privatePairHeld(0L, ByteArray(32), ByteArray(32))
        }
        assertThrows(DashSDKException::class.java) {
            DashpayNative.publicContactRequestUnconfirmed(0L, ByteArray(32), ByteArray(32))
        }
        assertThrows(DashSDKException::class.java) {
            DashpayNative.privatePaymentsRestoreFailure(0L, ByteArray(32))
        }
    }

    /**
     * The core address private-key reveal binds, and an unknown wallet handle
     * throws the mapped [DashSDKException] instead of crashing. The reveal on a
     * real wallet is `CoreAddressPrivateKeyRevealTest`.
     */
    @Test
    fun coreAddressPrivateKeySymbolBindsAndRejectsInvalidHandle() {
        NativeLoader.ensureLoaded()
        assertThrows(DashSDKException::class.java) {
            AddressPrivateKeyNative.revealCoreAddressPrivateKey(
                0L, 0L, "yMqShkrgjTRuReBGFpQr7FozEF1QcNBBYA",
            )
        }
    }

    /**
     * The contract update review exports bind with the descriptors
     * `ContractUpdateNative` declares, and `IdentityNative.updateDataContractAtReviewedVersion`
     * with its `expectedCurrentVersion` slot. The split needs no wallet, so it
     * runs for real: a contract JSON object splits into its sections in source
     * order, and text that is not a JSON object is refused by Rust. The preview
     * and the update refuse an unknown wallet handle; an expected version that
     * does not fit a `u32` is refused with code 1 before any C call.
     */
    @Test
    fun contractUpdateReviewSymbolsBindAndSplitASource() {
        NativeLoader.ensureLoaded()
        val documents = """{"note":{"type":"object","properties":{"b":{"type":"string","position":0}}}}"""
        val sections = org.dashfoundation.dashsdk.identity.DataContractUpdateSource.split(
            """{"documents":$documents,"description":"d"}""",
        )
        assertEquals(documents, sections.documents)
        assertEquals("d", sections.description)
        assertNull(sections.tokens)
        assertFalse(sections.carriesSharedDefinitions)
        assertThrows(DashSDKException::class.java) {
            ContractUpdateNative.splitContractUpdateSource("[1,2]")
        }
        assertThrows(DashSDKException::class.java) {
            ContractUpdateNative.previewDataContractUpdate(
                0L, ByteArray(32), ByteArray(32), "{}", null, null, null, null, null,
            )
        }
        val badVersion = assertThrows(DashSDKException::class.java) {
            IdentityNative.updateDataContractAtReviewedVersion(
                0L, ByteArray(32), ByteArray(32), "{}", null, null, null, null, null, -1L, 0L, null,
            )
        }
        assertEquals(1, badVersion.code)
    }

    /**
     * The `ContractSaveNative` export binds and its arguments arrive in order: the plan
     * compares the fetched version with the stored one, and refuses another network's row
     * and an answer older than the version asked for.
     */
    @Test
    fun contractSaveSymbolBindsAndPlansASave() {
        NativeLoader.ensureLoaded()
        val id = "1".repeat(32) // 32 zero bytes
        fun plan(hasStored: Boolean, stored: Long, sameNetwork: Boolean, minimum: Long): String =
            ContractSaveNative.planContractSave(
                "{\"id\":\"$id\",\"version\":2}", ByteArray(32), hasStored, stored, sameNetwork, minimum,
            )
        assertTrue(plan(false, 0, false, 2).contains("\"change\":\"added\""))
        assertTrue(plan(true, 1, true, 0).contains("\"change\":\"updated\""))
        assertTrue(plan(true, 3, true, 0).contains("\"change\":\"keptNewer\""))
        assertThrows(DashSDKException::class.java) { plan(true, 1, false, 0) }
        assertThrows(DashSDKException::class.java) { plan(false, 0, true, 3) }
    }

    /**
     * The four `IdentityKeyLimitsNative` exports bind with their descriptors and their
     * arguments arrive in order, without touching the network: an identity id that is not
     * 32 bytes, a 0 signer handle and a reviewed preview of the wrong shape are refused in
     * the JNI layer (code 1); a well-formed call on a wallet handle Rust does not know
     * reaches its `platform-wallet-ffi` function, which answers `NotFound` (98, shifted by
     * the platform-wallet offset).
     */
    @Test
    fun identityKeyLimitsSymbolsBindAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        fun code(block: () -> Unit): Int = assertThrows(DashSDKException::class.java) { block() }.code
        val id = ByteArray(32) { 7 }
        val unknownWallet = Long.MAX_VALUE

        assertEquals(1, code {
            IdentityKeyLimitsNative.previewKeyLimitsUpdate(1L, ByteArray(31), 2, false, 0L, false, 0L, 1L)
        })
        assertEquals(1, code {
            IdentityKeyLimitsNative.previewKeyLimitsUpdate(1L, id, 2, false, 0L, false, 0L, 0L)
        })
        assertEquals(1000 + 98, code {
            IdentityKeyLimitsNative.previewKeyLimitsUpdate(unknownWallet, id, 2, true, -1L, true, 1L, 1L)
        })

        assertEquals(1, code {
            IdentityKeyLimitsNative.updateKeyLimitsAsReviewed(1L, id, 2, LongArray(5), 1L, false)
        })
        assertEquals(1, code {
            IdentityKeyLimitsNative.updateKeyLimitsAsReviewed(1L, id, 2, longArrayOf(0, 1 shl 4, 0, 0, 0, 0), 1L, false)
        })
        assertEquals(1, code {
            IdentityKeyLimitsNative.updateKeyLimitsAsReviewed(1L, id, 2, LongArray(6), 0L, false)
        })
        assertEquals(1000 + 98, code {
            IdentityKeyLimitsNative.updateKeyLimitsAsReviewed(unknownWallet, id, 2, LongArray(6), 1L, false)
        })

        assertEquals(1, code { IdentityKeyLimitsNative.refreshIdentity(1L, ByteArray(33), 0L) })
        assertEquals(1000 + 98, code { IdentityKeyLimitsNative.refreshIdentity(unknownWallet, id, 0L) })

        assertEquals(1, code { IdentityKeyLimitsNative.latestKeyExpiry(1L, ByteArray(31), 2) })
        assertEquals(1000 + 98, code { IdentityKeyLimitsNative.latestKeyExpiry(unknownWallet, id, 2) })

        assertEquals(1, code { TransactionsNative.identityKeyDisableRefusal(1L, ByteArray(31), 2) })
        assertEquals(1000 + 98, code { TransactionsNative.identityKeyDisableRefusal(unknownWallet, id, 2) })
    }

    /**
     * The three `AppTransitionNative` externals bind with their descriptors and their arguments
     * arrive in order, without touching the network or a signer: a 0 signer handle is a null
     * pointer (3, shifted by the platform-wallet offset), and a wallet handle Rust does not
     * know is `NotFound` (98, shifted), answered before the bytes are read.
     */
    @Test
    fun appTransitionSymbolsBindAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        fun code(block: () -> Unit): Int = assertThrows(DashSDKException::class.java) { block() }.code
        val bytes = byteArrayOf(1, 2, 3)
        val hash = ByteArray(32) { 7 }

        assertEquals(1000 + 3, code { AppTransitionNative.review(0L, bytes, 0L) })
        assertEquals(1000 + 98, code { AppTransitionNative.review(0L, bytes, 1L) })

        assertEquals(1000 + 3, code { AppTransitionNative.sign(0L, bytes, 2, hash, 0L) })
        assertEquals(1000 + 98, code { AppTransitionNative.sign(0L, bytes, 2, hash, 1L) })

        assertEquals(1000 + 98, code { AppTransitionNative.submit(0L, bytes, false) })
        assertEquals(1000 + 98, code { AppTransitionNative.submit(0L, bytes, true) })
    }

    /**
     * `IdentityNative.newIdentityKeys` binds with its descriptor `(JJI)[B` and
     * its arguments arrive in order, without touching the network: a negative
     * identity index is refused in the JNI layer (code 1), a null resolver
     * handle by `platform_wallet_new_identity_keys` (3, shifted by the
     * platform-wallet offset), and a wallet handle Rust does not know with a
     * live resolver is `NotFound` (98, shifted), answered before the resolver
     * or the network is asked.
     */
    @Test
    fun newIdentityKeysSymbolBindsAndRejectsInvalidInput() {
        NativeLoader.ensureLoaded()
        fun code(block: () -> Unit): Int = assertThrows(DashSDKException::class.java) { block() }.code
        val unknownWallet = Long.MAX_VALUE
        var asked = false
        val resolver = MnemonicNative.createResolver(
            object : NativeMnemonicBridge() {
                // A wallet without a BIP-39 passphrase.
                override fun resolvePassphraseInto(walletId: ByteArray, out: ByteArray): Int = 0

                override fun resolveMnemonicInto(walletId: ByteArray, out: ByteArray): Int {
                    asked = true
                    return RESOLVE_NOT_FOUND
                }
            },
        )
        try {
            assertEquals(1, code { IdentityNative.newIdentityKeys(unknownWallet, resolver, -1) })
            assertEquals(1000 + 3, code { IdentityNative.newIdentityKeys(unknownWallet, 0L, 0) })
            assertEquals(1000 + 98, code { IdentityNative.newIdentityKeys(unknownWallet, resolver, 0) })
            assertFalse("the resolver is not asked for an unknown wallet", asked)
        } finally {
            MnemonicNative.destroyResolver(resolver)
        }
    }

    /**
     * The `KeyExchangesNative` exports bind and their arguments arrive in
     * order, without touching the network. The JNI layer refuses an id of
     * another length and a negative account (1). Rust refuses a null resolver
     * and a null store (3, shifted by the platform-wallet offset), and handles
     * it does not know before it asks either: a wallet, an identity or a
     * request is `NotFound` (98, shifted), a manager `InvalidHandle` (1,
     * shifted). The send and the accept exist only in a library built with
     * shielded support.
     */
    @Test
    fun keyExchangeSymbolsBindAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        fun code(block: () -> Unit): Int = assertThrows(DashSDKException::class.java) { block() }.code
        val unknownWallet = Long.MAX_VALUE
        var asked = false
        val resolver = MnemonicNative.createResolver(
            object : NativeMnemonicBridge() {
                override fun resolveMnemonicInto(walletId: ByteArray, out: ByteArray): Int {
                    asked = true
                    return RESOLVE_NOT_FOUND
                }

                override fun resolvePassphraseInto(walletId: ByteArray, out: ByteArray): Int {
                    asked = true
                    return RESOLVE_OTHER
                }
            },
        )
        val store = KeyExchangesNative.createSecretStore(
            object : NativeKeyExchangeSecretStoreBridge() {
                override fun readWrappingKey(walletId: ByteArray, out: ByteArray): Int {
                    asked = true
                    return STORE_NOT_FOUND
                }

                override fun writeWrappingKey(walletId: ByteArray, key: ByteArray): Int {
                    asked = true
                    return STORE_FAILED
                }
            },
        )
        try {
            assertNotEquals(0L, store)
            assertEquals(1000 + 3, code { KeyExchangesNative.syncContactRequests(unknownWallet, 0L, store) })
            assertEquals(1000 + 3, code { KeyExchangesNative.syncContactRequests(unknownWallet, resolver, 0L) })
            assertEquals(1000 + 98, code { KeyExchangesNative.syncContactRequests(unknownWallet, resolver, store) })
            assertEquals(1000 + 98, code { KeyExchangesNative.forgetWrappingKey(unknownWallet) })
            val id = ByteArray(32)
            val shortId = ByteArray(31)
            fun route(identity: ByteArray, contact: ByteArray?) =
                code { KeyExchangesNative.contactRequestRoute(unknownWallet, identity, contact) }
            assertEquals(1, route(shortId, id))
            assertEquals(1, route(id, shortId))
            assertEquals(1000 + 98, route(id, id))
            assertEquals("no contact yet is no error", 1000 + 98, route(id, null))
            fun pending(contact: ByteArray) =
                code { KeyExchangesNative.managedIdentityContactRequestPending(unknownWallet, contact) }
            assertEquals(1, pending(shortId))
            assertEquals(1000 + 98, pending(id))
            if (Sdk.hasShielded()) {
                assertKeyExchangePaymentsRejectInvalidInput(resolver, store)
            }
            fun latest(wallet: ByteArray = id, identity: ByteArray = id, contact: ByteArray = id) =
                code { KeyExchangesNative.latestContactRequests(Long.MAX_VALUE, wallet, identity, contact) }
            assertEquals(1, latest(wallet = shortId))
            assertEquals(1, latest(identity = shortId))
            assertEquals(1, latest(contact = shortId))
            assertEquals("a manager Rust does not know", 1000 + 1, latest())
            fun latestWith(wallet: ByteArray = id, identity: ByteArray = id, contacts: ByteArray = id + id) =
                code { KeyExchangesNative.latestContactRequestsWith(Long.MAX_VALUE, wallet, identity, contacts) }
            assertEquals(1, latestWith(wallet = shortId))
            assertEquals(1, latestWith(identity = shortId))
            assertEquals("no whole number of ids", 1, latestWith(contacts = id + shortId))
            assertEquals("a manager Rust does not know", 1000 + 1, latestWith())
            assertFalse("neither is asked for an unknown handle", asked)
        } finally {
            KeyExchangesNative.destroySecretStore(store)
            KeyExchangesNative.destroySecretStore(0L)
            MnemonicNative.destroyResolver(resolver)
        }
    }

    /**
     * A lookup on an identity snapshot Rust does not know is `ErrorInvalidHandle`
     * (1, shifted by the platform-wallet offset), apart from "there is none",
     * which is 0 with no exception.
     */
    @Test
    fun incomingContactRequestLookupTellsAStaleSnapshot() {
        NativeLoader.ensureLoaded()
        fun code(block: () -> Unit): Int = assertThrows(DashSDKException::class.java) { block() }.code
        val unknown = Long.MAX_VALUE
        assertEquals(1, code { TokensNative.getIncomingContactRequest(unknown, ByteArray(31)) })
        assertEquals(1000 + 1, code { TokensNative.getIncomingContactRequest(unknown, ByteArray(32)) })
    }

    /** The report of a public read: an unknown wallet means that no read ran, never an empty report. */
    @Test
    fun contactRequestSyncReportSymbolBindsAndRejectsAnUnknownWallet() {
        NativeLoader.ensureLoaded()
        val refusal = assertThrows(DashSDKException::class.java) {
            TokensNative.syncContactRequestsReporting(Long.MAX_VALUE)
        }
        assertEquals(1000 + 98, refusal.code)
    }

    /**
     * The wallet reads a scanned code: a code its own encoder makes names its
     * username. One without a key, or whose key was cut, is refused, with nothing
     * of the key in the message.
     */
    @Test
    fun contactCodeIsReadByTheWallet() {
        // A made-up key: 32 bytes of 0x11.
        val key = "111Pb2N2pVA4Sx1kzBmXDkMG8baEwv3aGSFaLQAMaaqxqYFK3v"
        assertEquals("bobspizza", Dashpay.contactCodeUsername("dash:?du=bobspizza&dapk=$key"))
        for (other in listOf("", "bobspizza", "dash:?du=bobspizza", "dash:?du=bobspizza&dapk=${key.take(20)}")) {
            val refusal = assertThrows(other, DashSdkError.PlatformWallet::class.java) {
                Dashpay.contactCodeUsername(other)
            }
            assertFalse(refusal.message, refusal.message.orEmpty().contains(key.take(20)))
        }
    }

    /** Which kind of request a code holds a key for. The second code is the book's example. */
    @Test
    fun contactCodeKindIsReadByTheWallet() {
        val older = "111Pb2N2pVA4Sx1kzBmXDkMG8baEwv3aGSFaLQAMaaqxqYFK3v"
        val throughKeyExchange = "Kzp4YSCoMM7Kw5FaHefUG6QoygkWs4pQfaQi69SG9a2TkmJDr1re"
        fun kind(key: String) = Dashpay.contactCodeKind("dash:?du=bobspizza&dapk=$key")
        assertEquals(ContactCodeKind.OLDER_REQUEST, kind(older))
        assertEquals(ContactCodeKind.KEY_EXCHANGE_REQUEST, kind(throughKeyExchange))
        assertThrows(DashSdkError.PlatformWallet::class.java) { kind(older.take(20)) }
    }

    /** The contact code's natives that ask a wallet or a request bind, and take their arguments in order. */
    @Test
    fun contactCodeSymbolsBindAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        fun code(block: () -> Unit): Int = assertThrows(DashSDKException::class.java) { block() }.code
        val unknown = Long.MAX_VALUE
        val id = ByteArray(32)
        val shortId = ByteArray(31)
        assertEquals(1, code { DashpayNative.showContactCode(unknown, shortId, "bob", 0L) })
        assertEquals("no resolver", 1000 + 3, code { DashpayNative.showContactCode(unknown, id, "bob", 0L) })
        assertEquals(1, code { TokensNative.contactRequestsFromCode(unknown, shortId) })
        assertEquals(1000 + 98, code { TokensNative.contactRequestsFromCode(unknown, id) })
        assertEquals(1000 + 98, code { TokensNative.contactRequestHasContactCodeProof(unknown) })
    }

    /** The payments of [keyExchangeSymbolsBindAndRejectInvalidInput], on a manager Rust does not know. */
    private fun assertKeyExchangePaymentsRejectInvalidInput(resolver: Long, store: Long) {
        val unknown = Long.MAX_VALUE
        val id = ByteArray(32)
        val shortId = ByteArray(31)
        fun failure(block: () -> Unit) = assertThrows(DashSDKException::class.java) { block() }
        fun send(
            walletId: ByteArray = id,
            resolverHandle: Long = resolver,
            storeHandle: Long = store,
            account: Int = 0,
            sender: ByteArray = id,
            recipient: ByteArray = id,
            intent: Int = 0,
            label: String? = null,
            slot: Array<String?>? = null,
        ) = failure {
            KeyExchangesNative.sendContactRequestV2(
                unknown, walletId, resolverHandle, storeHandle, account, sender, recipient, intent, label, slot,
            )
        }
        assertEquals(1, send(slot = arrayOfNulls(2)).code)
        assertEquals(1, send(walletId = shortId).code)
        assertEquals(1, send(account = -1).code)
        assertEquals(1, send(sender = shortId).code)
        assertEquals(1, send(recipient = shortId).code)
        assertEquals(1, send(intent = -1).code)
        assertEquals(1, send(intent = 256).code)
        val refused = listOf(
            send(resolverHandle = 0L) to 3,
            send(storeHandle = 0L) to 3,
            send(intent = 2) to 2,
            send(intent = 1, label = "Main") to 1,
        )
        for ((failure, code) in refused) {
            assertEquals(1000 + code, failure.code)
            assertEquals("refused before any payment", PaymentDelivery.NOT_SENT, failure.paymentDelivery)
        }

        fun sendFromCode(
            walletId: ByteArray = id,
            resolverHandle: Long = resolver,
            storeHandle: Long = store,
            account: Int = 0,
            sender: ByteArray = id,
            recipient: ByteArray = id,
            slot: Array<String?>? = null,
        ) = failure {
            KeyExchangesNative.sendContactRequestFromCodeV2(
                unknown, walletId, resolverHandle, storeHandle, account, sender, recipient, "dash:?du=bob&dapk=x",
                slot,
            )
        }
        assertEquals(1, sendFromCode(slot = arrayOfNulls(2)).code)
        assertEquals(1, sendFromCode(walletId = shortId).code)
        assertEquals(1, sendFromCode(account = -1).code)
        assertEquals(1, sendFromCode(sender = shortId).code)
        assertEquals(1, sendFromCode(recipient = shortId).code)
        for ((failure, code) in listOf(
            sendFromCode(resolverHandle = 0L) to 3,
            sendFromCode(storeHandle = 0L) to 3,
            sendFromCode() to 1,
        )) {
            assertEquals(1000 + code, failure.code)
            assertEquals("refused before any payment", PaymentDelivery.NOT_SENT, failure.paymentDelivery)
        }

        fun accept(
            walletId: ByteArray = id,
            resolverHandle: Long = resolver,
            storeHandle: Long = store,
            account: Int = 0,
            slot: Array<String?>? = null,
        ) = failure {
            KeyExchangesNative.acceptContactRequestV2(
                unknown, walletId, resolverHandle, storeHandle, account, unknown, slot,
            )
        }
        assertEquals(1, accept(slot = arrayOfNulls(2)).code)
        assertEquals(1, accept(walletId = shortId).code)
        assertEquals(1, accept(account = -1).code)
        assertEquals(1000 + 3, accept(resolverHandle = 0L).code)
        assertEquals(1000 + 3, accept(storeHandle = 0L).code)
        assertEquals("the request's handle is read first", 1000 + 98, accept().code)
        assertEquals(PaymentDelivery.NOT_SENT, accept().paymentDelivery)
    }

    /**
     * `IdentityNative.provisionNewIdentity` binds with its descriptor `(JJZ)[B`
     * and its arguments arrive in order, without touching the network: a null
     * resolver handle is refused by
     * `platform_wallet_provision_new_identity_with_private_keys` (3, shifted
     * by the platform-wallet offset), and a wallet handle Rust does not know
     * with a live resolver is `NotFound` (98, shifted), with either value of
     * the pair flag, answered before the resolver or the network is asked.
     * `IdentityNative.releaseProvisionedIdentitySlot` binds with `(JI)Z`.
     */
    @Test
    fun provisionNewIdentitySymbolBindsAndRejectsInvalidInput() {
        NativeLoader.ensureLoaded()
        fun code(block: () -> Unit): Int = assertThrows(DashSDKException::class.java) { block() }.code
        val unknownWallet = Long.MAX_VALUE
        var asked = false
        val resolver = MnemonicNative.createResolver(
            object : NativeMnemonicBridge() {
                // A wallet without a BIP-39 passphrase.
                override fun resolvePassphraseInto(walletId: ByteArray, out: ByteArray): Int = 0

                override fun resolveMnemonicInto(walletId: ByteArray, out: ByteArray): Int {
                    asked = true
                    return RESOLVE_NOT_FOUND
                }
            },
        )
        try {
            for (withClassicalDashPayKeys in listOf(true, false)) {
                assertEquals(
                    1000 + 3,
                    code { IdentityNative.provisionNewIdentity(unknownWallet, 0L, withClassicalDashPayKeys) },
                )
                assertEquals(
                    1000 + 98,
                    code { IdentityNative.provisionNewIdentity(unknownWallet, resolver, withClassicalDashPayKeys) },
                )
            }
            assertFalse("the resolver is not asked for an unknown wallet", asked)
        } finally {
            MnemonicNative.destroyResolver(resolver)
        }
        // `releaseProvisionedIdentitySlot` binds with `(JI)Z`: a negative slot
        // is refused in the JNI layer (1), an unknown wallet by the export (98).
        assertEquals(1, code { IdentityNative.releaseProvisionedIdentitySlot(unknownWallet, -1) })
        assertEquals(1000 + 98, code { IdentityNative.releaseProvisionedIdentitySlot(unknownWallet, 0) })
    }

    /**
     * `IdentityNative.newIdentityFundingMinimum` binds with its descriptor
     * `(JZ)J`, `IdentityNative.newIdentityTakesClassicalDashPayKeys` with
     * `(J)Z`, and `IdentityNative.registerIdentityFromAddressesAuto` with
     * `(JI[BJIJ)[B`, and their arguments arrive in order, without touching
     * the network or signing anything: an unknown wallet handle is `NotFound`
     * (98, shifted by the platform-wallet offset) for the minimum, with
     * either value of the flag, before the network is asked, and so is the
     * classical DashPay pair query; the
     * registration refuses a negative identity index, a negative account
     * index and an amount that is not positive in the JNI layer (code 1,
     * each naming its argument), and, with every argument valid and the key
     * rows decoded, a null signer at the export's pointer check (3, shifted)
     * before any wallet handle is read.
     */
    /**
     * `IdentityNative.keyExchangeKeys` binds with its descriptor `(JJ[B)[B`
     * and `IdentityNative.identityNeedsKeyExchangeKeys` with `(J[B)Z`, and
     * their arguments arrive in order, without touching the network or a
     * seed: an identity id that is not 32 bytes is refused in the JNI layer
     * (code 1); with a 32-byte id, the key call refuses a null resolver at the
     * export's pointer check (3, shifted) and the needs check an unknown
     * wallet handle (98, shifted), before the network is asked.
     */
    @Test
    fun keyExchangeKeySymbolsBindAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        fun refusal(block: () -> Unit): DashSDKException = assertThrows(DashSDKException::class.java) { block() }
        val unknownWallet = Long.MAX_VALUE
        val shortId = ByteArray(31)
        val identityId = ByteArray(32) { 1 }

        assertEquals(1, refusal { IdentityNative.keyExchangeKeys(unknownWallet, 0L, shortId) }.code)
        assertEquals(1, refusal { IdentityNative.identityNeedsKeyExchangeKeys(unknownWallet, shortId) }.code)
        assertEquals(1000 + 3, refusal { IdentityNative.keyExchangeKeys(unknownWallet, 0L, identityId) }.code)
        assertEquals(
            1000 + 98,
            refusal { IdentityNative.identityNeedsKeyExchangeKeys(unknownWallet, identityId) }.code,
        )
    }

    /**
     * `IdentityNative.classicalDashPayKeys` binds with its descriptor
     * `(JJ[B)[B` and `IdentityNative.identityNeedsClassicalDashPayKeys` with
     * `(J[B)Z`, refusing the same input with the same codes as the pair in
     * [keyExchangeKeySymbolsBindAndRejectInvalidInput].
     */
    @Test
    fun classicalDashPayKeySymbolsBindAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        fun refusal(block: () -> Unit): DashSDKException = assertThrows(DashSDKException::class.java) { block() }
        val unknownWallet = Long.MAX_VALUE
        val shortId = ByteArray(31)
        val identityId = ByteArray(32) { 1 }

        assertEquals(1, refusal { IdentityNative.classicalDashPayKeys(unknownWallet, 0L, shortId) }.code)
        assertEquals(1, refusal { IdentityNative.identityNeedsClassicalDashPayKeys(unknownWallet, shortId) }.code)
        assertEquals(1000 + 3, refusal { IdentityNative.classicalDashPayKeys(unknownWallet, 0L, identityId) }.code)
        assertEquals(
            1000 + 98,
            refusal { IdentityNative.identityNeedsClassicalDashPayKeys(unknownWallet, identityId) }.code,
        )
    }

    @Test
    fun newIdentityFundingSymbolsBindAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        fun refusal(block: () -> Unit): DashSDKException = assertThrows(DashSDKException::class.java) { block() }
        val unknownWallet = Long.MAX_VALUE
        for (includeDashpayKeys in listOf(true, false)) {
            assertEquals(
                1000 + 98,
                refusal { IdentityNative.newIdentityFundingMinimum(unknownWallet, includeDashpayKeys) }.code,
            )
        }
        assertEquals(
            1000 + 98,
            refusal { IdentityNative.newIdentityTakesClassicalDashPayKeys(unknownWallet) }.code,
        )

        val keys = IdentityPubkeyCodec.encode(
            listOf(
                IdentityPubkey(
                    keyId = 0,
                    keyType = KeyType.ECDSA_SECP256K1,
                    purpose = KeyPurpose.AUTHENTICATION,
                    securityLevel = SecurityLevel.MASTER,
                    pubkeyBytes = ByteArray(33) { 2 },
                ),
            ),
        )
        fun register(identityIndex: Int, accountIndex: Int, amountCredits: Long) = refusal {
            IdentityNative.registerIdentityFromAddressesAuto(
                unknownWallet,
                identityIndex,
                keys,
                0L,
                accountIndex,
                amountCredits,
            )
        }
        for ((refused, argument) in listOf(
            register(identityIndex = -1, accountIndex = 0, amountCredits = 1L) to "identityIndex",
            register(identityIndex = 0, accountIndex = -1, amountCredits = 1L) to "accountIndex",
            register(identityIndex = 0, accountIndex = 0, amountCredits = 0L) to "amountCredits",
        )) {
            assertEquals(1, refused.code)
            assertTrue("${refused.message}", refused.message.orEmpty().contains(argument))
        }
        assertEquals(1000 + 3, register(identityIndex = 0, accountIndex = 0, amountCredits = 1L).code)
    }

    /**
     * `DashpayNative.invitationMinimumDuffs` binds with its descriptor `(J)J`:
     * an unknown wallet handle is `NotFound` (98, shifted by the
     * platform-wallet offset) before the network is asked.
     */
    @Test
    fun invitationMinimumSymbolBindsAndRejectsAnUnknownWallet() {
        NativeLoader.ensureLoaded()
        val thrown = assertThrows(DashSDKException::class.java) {
            DashpayNative.invitationMinimumDuffs(Long.MAX_VALUE)
        }
        assertEquals(1000 + 98, thrown.code)
    }

    /**
     * `DashpayNative.invitationAmountCheck` and `invitationClaimStatusForThisWallet` bind
     * with their descriptors: an unknown wallet handle is `NotFound` (98), and
     * a malformed link is refused before the wallet is looked up, so neither
     * reaches the network.
     */
    @Test
    fun invitationClaimChecksBindAndRejectBadArguments() {
        NativeLoader.ensureLoaded()
        val unknown = assertThrows(DashSDKException::class.java) {
            DashpayNative.invitationAmountCheck(Long.MAX_VALUE, 300_000L)
        }
        assertEquals(1000 + 98, unknown.code)
        assertThrows(DashSDKException::class.java) {
            DashpayNative.invitationClaimStatusForThisWallet(Long.MAX_VALUE, "https://not-an-invite")
        }
    }

    /**
     * The live-wallet identity removal binds, and an unknown manager handle
     * throws the mapped [DashSDKException] instead of crashing. The removal
     * itself is covered by the platform-wallet and platform-wallet-ffi tests.
     */
    @Test
    fun removeIdentityFromDeviceSymbolBindsAndRejectsInvalidHandle() {
        NativeLoader.ensureLoaded()
        assertThrows(DashSDKException::class.java) {
            IdentityRemovalNative.removeIdentityFromDevice(0L, ByteArray(32))
        }
    }

    /**
     * The #4069 watermark-freeze fault latch surfaced by PR #4314: the
     * `syncFaultDetected` JNI symbol binds, and an invalid manager handle
     * surfaces as the mapped [DashSDKException] rather than a crash. The
     * latch behavior itself (freeze on dropped events / rejected store) is
     * covered by the shared Rust tests in
     * `packages/rs-platform-wallet/src/changeset/core_bridge.rs`.
     */
    @Test
    fun syncFaultDetectedSymbolBindsAndRejectsInvalidHandle() {
        NativeLoader.ensureLoaded()
        val thrown = assertThrows(DashSDKException::class.java) {
            WalletManagerNative.syncFaultDetected(0L)
        }
        // A platform-wallet failure is built through the
        // `(ILjava/lang/String;IIIZ[BZLjava/lang/String;)V` constructor `throw_pwffi_result`
        // names; had the descriptor not resolved, the JNI would have fallen
        // back to a plain RuntimeException. An invalid handle has no wallet
        // error behind it, so it carries no class, no retry and no refusal
        // marker.
        assertNull(thrown.paymentDelivery)
        assertNull(thrown.heldAssetLock)
        assertFalse(thrown.retryable)
        assertFalse(thrown.platformRefusal)
    }

    /**
     * The two vote queries that page without an offset bind with their descriptors, and reach
     * the C functions, which refuse a null SDK handle before any network call.
     */
    @Test
    fun voteQuerySymbolsBindAndRejectANullSdk() {
        NativeLoader.ensureLoaded()
        val id = "4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF"
        assertThrows(DashSDKException::class.java) {
            QueriesNative.contestedResourceIdentityVotes(0L, id, 5, null, true)
        }
        assertThrows(DashSDKException::class.java) {
            QueriesNative.contestedResourceIdentityVotes(0L, id, 5, id, false)
        }
        assertThrows(DashSDKException::class.java) {
            QueriesNative.votingVotePollsByEndDate(0L, 0L, true, 0L, true, 5, true)
        }
    }

    /**
     * The six `AddressHistoryNative` exports bind with their descriptors and their arguments
     * arrive in order, without touching the network: a negative height or count is refused in
     * the JNI layer (code 1); a wallet handle Rust does not know reaches
     * `platform_wallet_get_platform` and comes back as a platform-wallet code; a null SDK
     * handle reaches each rs-sdk-ffi query, which refuses it (`InvalidParameter`, 1); a
     * 31-byte expected hash is refused before the query; and the branch depth comes from Rust
     * (0 for a null handle, within the platform version's 6..9 for a live one).
     */
    @Test
    fun addressHistorySymbolsBindAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        fun code(block: () -> Unit): Int = assertThrows(DashSDKException::class.java) { block() }.code

        assertEquals(1, code { AddressHistoryNative.balanceHistory(1L, false, -1L) })
        assertTrue(code { AddressHistoryNative.balanceHistory(Long.MAX_VALUE, true, 0L) } >= 1000)
        assertEquals(1, code { AddressHistoryNative.recentBalanceChanges(0L, 0L) })
        assertEquals(1, code { AddressHistoryNative.recentBalanceChanges(1L, -1L) })
        assertEquals(1, code { AddressHistoryNative.compactedBalanceChanges(0L, 0L) })
        assertEquals(1, code { AddressHistoryNative.trunkState(0L) })
        assertEquals(1, code { AddressHistoryNative.branchState(0L, byteArrayOf(1), 6, ByteArray(31), 1L) })
        assertEquals(1, code { AddressHistoryNative.branchState(0L, byteArrayOf(1), 6, ByteArray(32), 1L) })
        assertEquals(0, AddressHistoryNative.branchQueryDepth(0L, 0L))

        val sdk = SdkNative.createTrusted(
            network = 1,
            dapiAddresses = null,
            quorumUrl = null,
            skipAssetLockProofVerification = false,
            requestRetryCount = 3,
            requestTimeoutMs = 30_000,
            platformVersion = 0,
        )
        try {
            val depth = AddressHistoryNative.branchQueryDepth(sdk, 0L)
            assertTrue("depth $depth", depth in 6..9)
            assertTrue(AddressHistoryNative.branchQueryDepth(sdk, 1_000_000L) >= depth)
        } finally {
            SdkNative.destroy(sdk)
        }
    }

    /**
     * `identityWithdrawals` binds with the descriptor `(J[B)[B` and its arguments arrive in
     * order: an identity id that is not 32 bytes is refused in the JNI layer (code 1), and a
     * 32-byte id on a wallet handle Rust does not know reaches
     * `platform_wallet_identity_withdrawals`, which answers `NotFound` (98, thrown shifted
     * by the platform-wallet offset). Nothing reaches the network.
     */
    /**
     * The masternode voting key check exports bind with the descriptors
     * `MasternodeVotingKeyNative` declares: bad input is refused at the JNI
     * boundary (code 1), a null SDK handle by the C function
     * (`InvalidParameter`, code 1), and the two pure rules answer Rust's JSON
     * without an SDK. The rules themselves are rs-sdk's and tested there.
     */
    @Test
    fun masternodeVotingKeyCheckSymbolsBindAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        fun code(block: () -> Unit): Int = assertThrows(DashSDKException::class.java) { block() }.code
        val proTxHash = ByteArray(32) { 1 }
        val address = ByteArray(20) { 3 }

        assertEquals(1, code { MasternodeVotingKeyNative.checkVotingKey(0L, ByteArray(31), address) })
        assertEquals(1, code { MasternodeVotingKeyNative.checkVotingKey(0L, proTxHash, ByteArray(19)) })
        assertEquals(1, code { MasternodeVotingKeyNative.checkVotingKey(0L, proTxHash, address) })

        // Valid, same key with a refusal recorded of it: stored, recorded valid.
        val outcome = MasternodeVotingKeyNative.votingKeyCheckOutcome(0, address, 1, 2, address)
        assertNotNull(outcome)
        assertTrue(outcome!!, outcome.contains("\"storeKey\":true"))
        assertTrue(outcome, outcome.contains("03".repeat(20)))
        // Invalid into an empty slot: refused, nothing recorded.
        val refused = MasternodeVotingKeyNative.votingKeyCheckOutcome(1, address, 0, 0, null)
        assertTrue(refused!!, refused.contains("\"storeKey\":false"))
        assertTrue(refused, refused.contains("\"record\":null"))
        assertEquals(1, code { MasternodeVotingKeyNative.votingKeyCheckOutcome(3, address, 0, 0, null) })
        assertEquals(1, code { MasternodeVotingKeyNative.votingKeyCheckOutcome(0, address, 3, 0, null) })
        assertEquals(1, code { MasternodeVotingKeyNative.votingKeyCheckOutcome(0, address, 1, 4, address) })
        assertEquals(1, code { MasternodeVotingKeyNative.votingKeyCheckOutcome(0, address, 1, 1, null) })
        assertEquals(1, code { MasternodeVotingKeyNative.votingKeyCheckOutcome(0, address, 1, 0, address) })

        // Nothing recorded, address read: offered and checked before use.
        val never = MasternodeVotingKeyNative.recordedVotingKeyUse(0, null, address)
        assertTrue(never!!, never.contains("\"canVote\":true"))
        assertTrue(never, never.contains("\"checkBeforeUse\":true"))
        // A refusal of this key: not offered.
        val refusedUse = MasternodeVotingKeyNative.recordedVotingKeyUse(2, address, address)
        assertTrue(refusedUse!!, refusedUse.contains("\"canVote\":false"))
        // A refusal recorded for another key (address A) does not refuse the stored key B: it
        // is offered and checked first, so the stored address crosses JNI as its own argument.
        val otherAddress = ByteArray(20) { 4 }
        val otherKeyUse = MasternodeVotingKeyNative.recordedVotingKeyUse(2, otherAddress, address)
        assertTrue(otherKeyUse!!, otherKeyUse.contains("\"canVote\":true"))
        assertTrue(otherKeyUse, otherKeyUse.contains("\"checkBeforeUse\":true"))
        assertEquals(1, code { MasternodeVotingKeyNative.recordedVotingKeyUse(0, null, ByteArray(21)) })

        // The masternode load for voting (#6099): bad lengths at the JNI boundary, a null SDK
        // handle in the C function; with or without a voting address.
        assertEquals(1, code { MasternodeVotingKeyNative.loadForVoting(0L, ByteArray(31), null) })
        assertEquals(1, code { MasternodeVotingKeyNative.loadForVoting(0L, proTxHash, ByteArray(19)) })
        assertEquals(1, code { MasternodeVotingKeyNative.loadForVoting(0L, proTxHash, null) })
        assertEquals(1, code { MasternodeVotingKeyNative.loadForVoting(0L, proTxHash, address) })

        // The sibling rule: a valid record of another key becomes undetermined; nothing else
        // changes. Bad input is refused at the JNI boundary.
        val sibling = MasternodeVotingKeyNative.siblingVotingKeyRecord(0, address, 1, otherAddress)
        assertTrue(sibling!!, sibling.contains("\"check\":3"))
        assertTrue(sibling, sibling.contains("04".repeat(20)))
        val unchanged = MasternodeVotingKeyNative.siblingVotingKeyRecord(0, address, 1, address)
        assertTrue(unchanged!!, unchanged.contains("\"record\":null"))
        assertEquals(1, code { MasternodeVotingKeyNative.siblingVotingKeyRecord(3, address, 0, null) })
        assertEquals(1, code { MasternodeVotingKeyNative.siblingVotingKeyRecord(0, ByteArray(19), 0, null) })
    }

    @Test
    fun identityWithdrawalsSymbolBindsAndRejectsInvalidInput() {
        NativeLoader.ensureLoaded()
        val shortId = assertThrows(DashSDKException::class.java) {
            IdentityWithdrawalsNative.identityWithdrawals(1L, ByteArray(31))
        }
        assertEquals(1, shortId.code)
        val unknownWallet = assertThrows(DashSDKException::class.java) {
            IdentityWithdrawalsNative.identityWithdrawals(Long.MAX_VALUE, ByteArray(32) { 7 })
        }
        assertEquals(1000 + 98, unknownWallet.code)
    }

    /**
     * The exports KotlinExampleApp uses for a shield from an identity's
     * balance (type 21), its durable records and a top-up from the shielded
     * pool (type 22) bind with the descriptors `FundingNative` declares: an
     * id of the wrong size or a non-positive amount is refused at the JNI
     * boundary (code 1), and an unknown manager handle throws instead of
     * crashing. Nothing reaches the network.
     */
    @Test
    fun identityShieldAndShieldedTopUpSymbolsBindAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        // The four exports exist only in a build with shielded support.
        assumeTrue("the native library has no shielded support", Sdk.hasShielded())
        val id = ByteArray(32) { 7 }
        val shortId = ByteArray(31)
        fun code(block: () -> Unit): Int = assertThrows(DashSDKException::class.java) { block() }.code

        assertEquals(1, code { FundingNative.shieldedShieldFromIdentity(1L, id, 0, shortId, 1L, 1L, null) })
        assertEquals(1, code { FundingNative.shieldedShieldFromIdentity(1L, id, 0, id, 0L, 1L, null) })
        // An evidence slot that is not one element is refused before anything is signed.
        assertEquals(1, code { FundingNative.shieldedShieldFromIdentity(1L, id, 0, id, 1L, 1L, arrayOfNulls(2)) })
        assertEquals(1, code { FundingNative.shieldedIdentityDebitRecoveryRecords(1L, shortId) })
        assertEquals(1, code { FundingNative.shieldedTransferHold(1L, shortId) })
        assertEquals(1, code { FundingNative.releaseShieldedTransferHold(1L, id, 0, shortId, true) })
        assertEquals(1, code { FundingNative.releaseUnreadableShieldedTransferHold(1L, shortId, true) })
        assertEquals(1, code { FundingNative.abandonShieldedIdentityDebit(1L, id, 0, shortId, true) })
        assertEquals(1, code { FundingNative.shieldedIdentityTopUpFromPool(1L, id, 0L, 0, shortId, 1L, false) })
        assertEquals(1, code { FundingNative.shieldedIdentityTopUpFromPool(1L, id, 0L, 0, id, -1L, false) })

        // Valid arguments on an unknown manager reach Rust, which refuses them.
        code { FundingNative.shieldedIdentityDebitRecoveryRecords(Long.MAX_VALUE, id) }
        code { FundingNative.shieldedTransferHold(Long.MAX_VALUE, id) }
        code { FundingNative.releaseShieldedTransferHold(Long.MAX_VALUE, id, 0, id, true) }
        code { FundingNative.releaseUnreadableShieldedTransferHold(Long.MAX_VALUE, id, true) }
        code { FundingNative.abandonShieldedIdentityDebit(Long.MAX_VALUE, id, 0, id, true) }
    }

    /**
     * The four shielded tip exports bind with the descriptors
     * `FundingNative` declares, through the loaded library: the amount
     * parser answers and refuses, text that cannot cross to Rust intact is
     * refused at the JNI boundary (code 1), and review, send and balance
     * throw for an id of the wrong size and for an unknown manager instead
     * of crashing. Nothing reaches the network or the prover.
     */
    @Test
    fun shieldedTipSymbolsBindAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        // The four exports exist only in a build with shielded support.
        assumeTrue("the native library has no shielded support", Sdk.hasShielded())
        val id = ByteArray(32) { 7 }
        val shortId = ByteArray(31)
        val address = ByteArray(43) { 9 }
        val unknownManager = Long.MAX_VALUE
        fun code(block: () -> Unit): Int = assertThrows(DashSDKException::class.java) { block() }.code

        // Rust parses: one optional separator, exact credits.
        assertEquals(150_000_000_000L, FundingNative.parseShieldedTipAmount("1,5"))
        assertEquals(1L, FundingNative.parseShieldedTipAmount("0.00000000001"))
        // Rust refuses: `ErrorInvalidParameter` (2), shifted by the wallet offset.
        assertEquals(1000 + 2, code { FundingNative.parseShieldedTipAmount("-1") })
        assertEquals(1000 + 2, code { FundingNative.parseShieldedTipAmount("") })
        // Refused at the boundary: Rust would otherwise read only "1".
        assertEquals(1, code { FundingNative.parseShieldedTipAmount("1\u00002") })
        // A NUL beside a supplementary character, and an unpaired surrogate.
        assertEquals(1, code { FundingNative.parseShieldedTipAmount("\uD83D\uDE00\u00001") })
        assertEquals(1, code { FundingNative.parseShieldedTipAmount("1\uD83D") })
        // A valid surrogate pair crosses intact; Rust refuses it as an amount.
        val emoji = "\uD83D\uDE00"
        val refusal = assertThrows(DashSDKException::class.java) {
            FundingNative.parseShieldedTipAmount(emoji)
        }
        assertEquals(1000 + 2, refusal.code)
        assertTrue(refusal.message?.contains(emoji) == true)

        assertEquals(1, code { FundingNative.reviewShieldedTip(1L, shortId, null, 0, "alice", null) })
        assertEquals(1, code { FundingNative.reviewShieldedTip(1L, id, null, 0, "ali\u0000ce", null) })
        // A payer of the wrong size or a negative account is refused at the boundary.
        assertEquals(1, code { FundingNative.reviewShieldedTip(1L, id, shortId, 0, "alice", null) })
        assertEquals(1, code { FundingNative.reviewShieldedTip(1L, id, null, -1, "alice", null) })
        assertEquals(1, code { FundingNative.shieldedIdentityBalance(1L, id, shortId) })
        assertEquals(1, code { FundingNative.receivedShieldedPayments(1L, id, shortId) })
        // A contact identity of the wrong size is refused at the boundary too.
        assertEquals(1, code { FundingNative.reviewShieldedTip(1L, id, null, 0, "alice", shortId) })
        assertEquals(1, code {
            FundingNative.sendShieldedTip(1L, id, 1L, null, 0, "alice", id, address, shortId, 1L, null, false)
        })
        assertEquals(1, code {
            FundingNative.sendShieldedTip(1L, id, 1L, null, 0, "alice", id, ByteArray(42), null, 1L, null, false)
        })
        assertEquals(1, code {
            FundingNative.sendShieldedTip(1L, id, 1L, shortId, 0, "alice", id, address, null, 1L, null, false)
        })
        assertEquals(1, code {
            FundingNative.sendShieldedTip(1L, id, 1L, null, 0, "alice", id, address, null, -1L, null, false)
        })
        assertEquals(1, code {
            FundingNative.sendShieldedTip(1L, id, 1L, null, -1, "alice", id, address, null, 1L, null, false)
        })
        // A memo that cannot cross intact is refused, not sent rewritten or dropped.
        assertEquals(1, code {
            FundingNative.sendShieldedTip(
                1L, id, 1L, null, 0, "alice", id, address, null, 1L, "\uD83D\uDE00\u0000",
                false,
            )
        })

        // Valid arguments on an unknown manager reach Rust, which refuses
        // them before any lookup, proof or resolver call. The send is given
        // a null resolver, which Rust refuses first.
        assertTrue(code { FundingNative.reviewShieldedTip(unknownManager, id, id, 0, "alice", id) } >= 1000)
        assertTrue(code { FundingNative.shieldedIdentityBalance(unknownManager, id, id) } >= 1000)
        assertTrue(code { FundingNative.receivedShieldedPayments(unknownManager, id, id) } >= 1000)
        assertTrue(code {
            FundingNative.sendShieldedTip(
                unknownManager, id, 0L, id, 0, "alice", id, address, id, 1L, "thanks",
                false,
            )
        } >= 1000)
    }

    /**
     * The shielded memo text export binds with the descriptor `FundingNative`
     * declares, through the loaded library: the stored memo bytes reach Rust
     * as they are, its text comes back as a Java string and no text as null.
     * The rule itself is tested in Rust.
     */
    @Test
    fun shieldedMemoTextSymbolBindsAndReadsTheMemo() {
        NativeLoader.ensureLoaded()
        // The export exists only in a build with shielded support.
        assumeTrue("the native library has no shielded support", Sdk.hasShielded())
        // A 36-byte memo of `kind` (4 bytes, little-endian) and `text`, zero-padded.
        fun memo(kind: Int, text: String): ByteArray = ByteArray(36).also {
            it[0] = kind.toByte()
            text.toByteArray(Charsets.UTF_8).copyInto(it, destinationOffset = 4)
        }

        assertEquals("qa-ios-a", FundingNative.shieldedMemoText(memo(1, "qa-ios-a")))
        // A supplementary character crosses intact.
        assertEquals("thanks 🍕", FundingNative.shieldedMemoText(memo(1, "thanks 🍕")))
        assertEquals("INV-2026-0042", FundingNative.shieldedMemoText(memo(2, "INV-2026-0042")))
        assertNull(FundingNative.shieldedMemoText(ByteArray(0)))
        assertNull(FundingNative.shieldedMemoText(ByteArray(36)))
        assertNull(FundingNative.shieldedMemoText(memo(1, "qa").copyOf(35)))
        assertNull(FundingNative.shieldedMemoText(memo(9, "qa")))
    }

    /**
     * Linkage and error propagation of the top-up of any identity from
     * Platform addresses: `CreditsNative.topUpIdentityFromAddresses` binds
     * with the descriptor Kotlin declares, its id and funding blob pass the
     * JNI decoding, and a platform-wallet error reaches Kotlin with its code.
     * A null signer is refused by the export's pointer check
     * (`ErrorNullPointer`, 3, surfaced as `PLATFORM_WALLET_CODE_OFFSET + 3`)
     * before any wallet handle is read or anything is signed.
     *
     * It does not prove which export JNI calls: the any-identity and the
     * deprecated managed-only exports share the helper that makes this
     * pointer check, so either would pass. Telling them apart needs a real
     * signer and an identity the wallet does not manage, which is beyond a
     * smoke test; the exports' own behaviour is covered by the
     * platform-wallet-ffi and platform-wallet tests.
     */
    @Test
    fun identityTopUpFromAddressesLinksAndPropagatesNativeErrors() {
        NativeLoader.ensureLoaded()
        val inputs = FundingInput.encode(
            listOf(FundingInput(addressType = 0, hash = ByteArray(20) { 7 }, credits = 1_000)),
        )
        val error = assertThrows(DashSDKException::class.java) {
            CreditsNative.topUpIdentityFromAddresses(0L, ByteArray(32) { 9 }, inputs, 0L, null)
        }
        assertEquals(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 3, error.code)
    }

    /**
     * The private contact request scan state needs every override it
     * depends on, and atomic changesets: JNI wires its slots only for a
     * bridge that overrides the contact upsert native calls, the
     * scan-state store, the scan-state load and the scan-state wallet list
     * (a read position vouches for the requests an inherited no-op contact
     * writer never stored, and a record kept marked after its wallet's
     * removal reaches the wallet only through that list), and
     * the wallet keeps the state only with `ATOMIC_CHANGESETS` too (an
     * un-ignore stores the sender's removal and the position rewind in one
     * changeset). JNI always wires the changeset begin and end callbacks,
     * so the atomic half is the bridge's declaration. A bridge declaring
     * both but leaving any override inherited, or declaring the scan state
     * without atomic rounds, has neither; one implementing all four and
     * declaring both, and the Room handler, keep both.
     */
    @Test
    fun privateContactScanStateCapabilityNeedsEveryOverride() {
        NativeLoader.ensureLoaded()
        val bits = NativePersistenceBridge.CAPABILITY_PRIVATE_CONTACT_REQUEST_SCAN_STATE or
            ATOMIC_CHANGESETS
        fun effective(bridge: NativePersistenceBridge): Boolean =
            WalletManagerNative.nativeEffectivePersistenceCapabilityBits(bridge) and bits == bits

        assertTrue("every override", effective(ScanStateBridge.Full()))
        assertFalse("no contact upsert", effective(ScanStateBridge.WithoutContactUpsert()))
        assertFalse("no scan-state store", effective(ScanStateBridge.WithoutScanStateStore()))
        assertFalse("no scan-state load", effective(ScanStateBridge.WithoutScanStateLoad()))
        assertFalse(
            "no scan-state wallet list",
            effective(ScanStateBridge.WithoutScanStateWalletList()),
        )
        assertFalse(
            "every override, not declared",
            effective(object : ScanStateBridge.Full() {
                override fun persistenceCapabilitiesBits(): Long = 0L
            }),
        )
        assertFalse(
            "every override, no atomic changesets",
            effective(object : ScanStateBridge.Full() {
                override fun persistenceCapabilitiesBits(): Long =
                    NativePersistenceBridge.CAPABILITY_PRIVATE_CONTACT_REQUEST_SCAN_STATE
            }),
        )

        val db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
        try {
            assertTrue(
                "the Room handler",
                effective(PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined)),
            )
        } finally {
            db.close()
        }
    }

    /**
     * The asset-lock operation ids need every override they depend on. JNI
     * wires the two slots only for a bridge that overrides the operation id
     * store, the operation id load and the asset lock upsert (the row an id
     * is stored on), and Rust then attests the capability only when the
     * bridge declares it. A wallet drain reads "no lock carries this id" as
     * "not sent", so a bridge that inherits any of the three no-ops, or does
     * not declare the bit, must not have it; one implementing all three and
     * declaring it has it, and the Room handler has everything a wallet
     * drain requires (`PersistenceCapabilities::WALLET_DRAIN`).
     */
    @Test
    fun assetLockOperationIdCapabilityNeedsEveryOverride() {
        NativeLoader.ensureLoaded()
        val bit = NativePersistenceBridge.CAPABILITY_ASSET_LOCK_OPERATION_IDS
        fun effective(bridge: NativePersistenceBridge): Boolean =
            WalletManagerNative.nativeEffectivePersistenceCapabilityBits(bridge) and bit == bit

        assertTrue("every override", effective(OperationIdBridge.Full()))
        assertFalse("no operation id store", effective(OperationIdBridge.WithoutStore()))
        assertFalse("no operation id load", effective(OperationIdBridge.WithoutLoad()))
        assertFalse("no asset lock upsert", effective(OperationIdBridge.WithoutUpsert()))
        assertFalse(
            "every override, not declared",
            effective(object : OperationIdBridge.Full() {
                override fun persistenceCapabilitiesBits(): Long = TRACKED_ASSET_LOCKS or WALLET_RESTORE
            }),
        )

        val db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
        try {
            val handlerBits = WalletManagerNative.nativeEffectivePersistenceCapabilityBits(
                PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined),
            )
            assertEquals(
                "the Room handler attests everything a wallet drain requires",
                WALLET_DRAIN,
                handlerBits and WALLET_DRAIN,
            )
        } finally {
            db.close()
        }
    }

    /**
     * The asset-lock shielded recipients need every override they depend on,
     * the same way as the operation ids: JNI wires the two slots only for a
     * bridge that overrides the recipient store, the recipient load and the
     * asset lock upsert, and Rust attests the capability only when the
     * bridge declares it. An inherited no-op load would answer "no
     * recipient" for a lock built to pay one, and a resume would accept any.
     */
    @Test
    fun assetLockShieldedRecipientCapabilityNeedsEveryOverride() {
        NativeLoader.ensureLoaded()
        val bit = NativePersistenceBridge.CAPABILITY_ASSET_LOCK_SHIELDED_RECIPIENTS
        fun effective(bridge: NativePersistenceBridge): Boolean =
            WalletManagerNative.nativeEffectivePersistenceCapabilityBits(bridge) and bit == bit

        assertTrue("every override", effective(ShieldedRecipientBridge.Full()))
        assertFalse("no recipient store", effective(ShieldedRecipientBridge.WithoutStore()))
        assertFalse("no recipient load", effective(ShieldedRecipientBridge.WithoutLoad()))
        assertFalse("no asset lock upsert", effective(ShieldedRecipientBridge.WithoutUpsert()))
        assertFalse(
            "every override, not declared",
            effective(object : ShieldedRecipientBridge.Full() {
                override fun persistenceCapabilitiesBits(): Long = TRACKED_ASSET_LOCKS or WALLET_RESTORE
            }),
        )

        val db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
        try {
            val handlerBits = WalletManagerNative.nativeEffectivePersistenceCapabilityBits(
                PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined),
            )
            assertEquals("the Room handler attests it", bit, handlerBits and bit)
        } finally {
            db.close()
        }
    }

    /**
     * The asset-lock identity recipients need every override they depend on,
     * the same way as the shielded recipients: JNI wires the two slots only
     * for a bridge that overrides the recipient store, the recipient load
     * and the asset lock upsert, and Rust attests the capability only when
     * the bridge declares it. An inherited no-op store would acknowledge an
     * assignment it never kept, and an inherited load would answer "no
     * recipient" for an unbound top-up built to pay one identity.
     */
    @Test
    fun assetLockIdentityRecipientCapabilityNeedsEveryOverride() {
        NativeLoader.ensureLoaded()
        val bit = NativePersistenceBridge.CAPABILITY_ASSET_LOCK_IDENTITY_RECIPIENTS
        fun effective(bridge: NativePersistenceBridge): Boolean =
            WalletManagerNative.nativeEffectivePersistenceCapabilityBits(bridge) and bit == bit

        assertTrue("every override", effective(IdentityRecipientBridge.Full()))
        assertFalse("no recipient store", effective(IdentityRecipientBridge.WithoutStore()))
        assertFalse("no recipient load", effective(IdentityRecipientBridge.WithoutLoad()))
        assertFalse("no asset lock upsert", effective(IdentityRecipientBridge.WithoutUpsert()))
        assertFalse(
            "every override, not declared",
            effective(object : IdentityRecipientBridge.Full() {
                override fun persistenceCapabilitiesBits(): Long = TRACKED_ASSET_LOCKS or WALLET_RESTORE
            }),
        )

        val db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
        try {
            val handlerBits = WalletManagerNative.nativeEffectivePersistenceCapabilityBits(
                PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined),
            )
            assertEquals("the Room handler attests it", bit, handlerBits and bit)
        } finally {
            db.close()
        }
    }

    /**
     * The Platform-address recipients need every override they depend on, as
     * the identity recipients do, and atomic rounds besides: the row and its
     * recipients arrive in separate callbacks, and a store that kept one
     * without the other would reload someone else's payment as an owned
     * funding.
     */
    @Test
    fun assetLockPlatformAddressRecipientsCapabilityNeedsEveryOverrideAndAtomicRounds() {
        NativeLoader.ensureLoaded()
        val bit = NativePersistenceBridge.CAPABILITY_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS
        fun effective(bridge: NativePersistenceBridge): Boolean =
            WalletManagerNative.nativeEffectivePersistenceCapabilityBits(bridge) and bit == bit

        assertTrue("every override", effective(PlatformAddressRecipientsBridge.Full()))
        assertFalse("no recipient store", effective(PlatformAddressRecipientsBridge.WithoutStore()))
        assertFalse("no recipient load", effective(PlatformAddressRecipientsBridge.WithoutLoad()))
        assertFalse("no asset lock upsert", effective(PlatformAddressRecipientsBridge.WithoutUpsert()))
        assertFalse(
            "no atomic rounds",
            effective(object : PlatformAddressRecipientsBridge.Full() {
                override fun persistenceCapabilitiesBits(): Long = bit or TRACKED_ASSET_LOCKS or WALLET_RESTORE
            }),
        )
        assertFalse(
            "every override, not declared",
            effective(object : PlatformAddressRecipientsBridge.Full() {
                override fun persistenceCapabilitiesBits(): Long =
                    ATOMIC_CHANGESETS or TRACKED_ASSET_LOCKS or WALLET_RESTORE
            }),
        )

        val db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
        try {
            val handlerBits = WalletManagerNative.nativeEffectivePersistenceCapabilityBits(
                PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined),
            )
            assertEquals("the Room handler attests it", bit, handlerBits and bit)
        } finally {
            db.close()
        }
    }

    /**
     * Tracked masternodes are attested as kept across a restart only for a
     * bridge that stores and loads the set and declares the capability. JNI
     * wires the three slots only for a bridge that overrides both callbacks:
     * one that inherits either no-op would acknowledge a set it never kept,
     * so it must not have the capability, and tracking then ends with the
     * process. The Room handler has it.
     */
    @Test
    fun trackedMasternodeCapabilityNeedsBothOverrides() {
        NativeLoader.ensureLoaded()
        val bit = NativePersistenceBridge.CAPABILITY_TRACKED_MASTERNODES
        fun effective(bridge: NativePersistenceBridge): Boolean =
            WalletManagerNative.nativeEffectivePersistenceCapabilityBits(bridge) and bit == bit

        assertTrue("both overrides", effective(TrackedMasternodesBridge.Full()))
        assertFalse("no store", effective(TrackedMasternodesBridge.WithoutStore()))
        assertFalse("no load", effective(TrackedMasternodesBridge.WithoutLoad()))
        assertFalse(
            "both overrides, not declared",
            effective(object : TrackedMasternodesBridge.Full() {
                override fun persistenceCapabilitiesBits(): Long = 0L
            }),
        )

        val db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
        try {
            val handler = PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined)
            val handlerBits = WalletManagerNative.nativeEffectivePersistenceCapabilityBits(handler)
            assertEquals("the Room handler attests it", bit, handlerBits and bit)
            assertNull(
                "every bridge method resolves",
                WalletManagerNative.nativeVerifyPersistenceBridgeDescriptors(handler),
            )
        } finally {
            db.close()
        }
    }

    /**
     * Rust↔Kotlin persistence-descriptor lockstep. The trampolines resolve
     * each bridge method by (name, descriptor) only when its slot first
     * fires — for the invitation upsert that would be mid-way through a
     * live, funded `create_invitation`. Resolving the whole table up front
     * turns a descriptor typo into a CI failure instead.
     */
    /**
     * The DashPay profile payment address exports bind with the descriptors
     * `DashpayNative` declares. The pure conversions answer without a
     * wallet: stored Core bytes render as a testnet address that converts
     * back to the same bytes, the same address is refused on mainnet and in
     * the Platform field, stored Platform bytes of either length render as
     * their bech32m text, and bytes that are not an address render as null.
     * The support read and the profile write reach their C functions, which
     * refuse an unknown wallet and a null signer.
     */
    @Test
    fun profilePaymentAddressSymbolsBindAndConvert() {
        NativeLoader.ensureLoaded()
        val stored = byteArrayOf(0x00) + ByteArray(20) { 0x22 }
        val text = DashPayPaymentAddresses.string(DashPayPaymentAddressKind.CORE, stored, Network.TESTNET)
        assertNotNull(text)
        assertArrayEquals(
            stored,
            DashPayPaymentAddresses.bytes(DashPayPaymentAddressKind.CORE, text!!, Network.TESTNET),
        )
        assertThrows(DashSDKException::class.java) {
            DashpayNative.paymentAddressFromString(0, text, Network.MAINNET.ffiValue)
        }
        assertThrows(DashSDKException::class.java) {
            DashpayNative.paymentAddressFromString(1, text, Network.TESTNET.ffiValue)
        }
        assertThrows(DashSDKException::class.java) {
            DashpayNative.paymentAddressFromString(0, "not an address", Network.TESTNET.ffiValue)
        }
        // The strings of `PlatformAddressTextBindingTest`: an address of either length.
        for ((address, storage) in listOf(
            "tdash1kqg3zyg3zyg3zyg3zyg3zyg3zyg3zyg3zy6dv7vl" to byteArrayOf(0x00) + ByteArray(20) { 0x11 },
            "tdash1qqenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenxvenx2m592q" to
                byteArrayOf(0x02) + ByteArray(32) { 0x33 },
        )) {
            assertEquals(
                address,
                DashPayPaymentAddresses.string(DashPayPaymentAddressKind.PLATFORM, storage, Network.TESTNET),
            )
        }
        assertNull(DashpayNative.paymentAddressToString(1, byteArrayOf(9, 1), Network.TESTNET.ffiValue))
        assertNull(DashpayNative.paymentAddressToString(0, ByteArray(21) { 0x02 }, Network.TESTNET.ffiValue))
        assertNull(DashpayNative.paymentAddressToString(2, ByteArray(0), Network.TESTNET.ffiValue))
        assertThrows(DashSDKException::class.java) {
            DashpayNative.paymentAddressToString(3, stored, Network.TESTNET.ffiValue)
        }
        assertThrows(DashSDKException::class.java) {
            DashpayNative.paymentAddressSupport(0L)
        }
        val noSigner = assertThrows(DashSDKException::class.java) {
            DashpayNative.createOrUpdateProfileWithAddressesV2(
                0L, ByteArray(32), "name", null, null, null,
                1, stored, 2, null, 0, null,
                false, 0L, null,
            )
        }
        assertNotEquals(0, noSigner.code)
    }

    /**
     * The DashPay calls a host wallet makes besides the cached reads bind
     * with the descriptors `DashpayNative` declares and reach their C
     * functions, which refuse what they are given here: the name resolve an
     * unknown wallet, the contact address reservation a null resolver, and
     * the network profile read an unknown manager. An id of the wrong length
     * is refused before the C call. The reads themselves need a network and
     * the reservation an established contact; their Rust side is covered by
     * the platform-wallet and platform-wallet-ffi tests.
     */
    @Test
    fun dashPayHostWalletSymbolsBindAndRejectInvalidInput() {
        NativeLoader.ensureLoaded()
        assertThrows(DashSDKException::class.java) {
            DashpayNative.resolveDpnsName(0L, "alice")
        }
        assertThrows(DashSDKException::class.java) {
            DashpayNative.reservePaymentAddress(0L, ByteArray(32), ByteArray(32), 0L)
        }
        assertThrows(DashSDKException::class.java) {
            DashpayNative.walletManagerFetchDashPayProfile(0L, ByteArray(32))
        }
        assertThrows(DashSDKException::class.java) {
            DashpayNative.walletManagerFetchDashPayProfile(0L, ByteArray(31))
        }
    }

    @Test
    fun persistenceBridgeDescriptorsAllResolve() {
        NativeLoader.ensureLoaded()
        val db = DashDatabase.createInMemory(ApplicationProvider.getApplicationContext())
        try {
            val handler = PlatformWalletPersistenceHandler(db, Dispatchers.Unconfined)
            val firstMismatch =
                WalletManagerNative.nativeVerifyPersistenceBridgeDescriptors(handler)
            assertNull(
                "bridge method failed to resolve (Rust descriptor vs Kotlin " +
                    "signature drift): $firstMismatch",
                firstMismatch,
            )
        } finally {
            db.close()
        }
    }
}

/** `PersistenceCapabilities::TRACKED_ASSET_LOCKS`. */
private const val TRACKED_ASSET_LOCKS: Long = 1L shl 9

/** `PersistenceCapabilities::WALLET_RESTORE`. */
private const val WALLET_RESTORE: Long = 1L shl 7

/**
 * `PersistenceCapabilities::WALLET_DRAIN` (0x2285): atomic changesets,
 * asset-lock funding indices, wallet restore, tracked asset locks and
 * asset-lock operation ids.
 */
private const val WALLET_DRAIN: Long = 0x2285

/**
 * Bridges declaring the asset-lock operation ids with some of the overrides
 * they depend on, for [FfiSmokeTest.assetLockOperationIdCapabilityNeedsEveryOverride].
 * Each concrete class declares exactly the overrides its name says.
 */
private abstract class OperationIdBridge : NativePersistenceBridge() {
    override fun persistenceCapabilitiesVersion(): Int = 1

    override fun persistenceCapabilitiesBits(): Long =
        CAPABILITY_ASSET_LOCK_OPERATION_IDS or TRACKED_ASSET_LOCKS or WALLET_RESTORE

    open class Full : OperationIdBridge() {
        @Suppress("LongParameterList")
        override fun onPersistAssetLockUpsert(
            walletId: ByteArray,
            outPoint: ByteArray,
            transactionBytes: ByteArray,
            accountIndex: Int,
            fundingType: Byte,
            identityIndex: Int,
            amountDuffs: Long,
            status: Byte,
            proofBytes: ByteArray?,
        ): Int = 0

        override fun onPersistAssetLockOperationId(
            walletId: ByteArray,
            outPoint: ByteArray,
            operationId: ByteArray,
        ): Int = 0

        override fun onLoadAssetLockOperationId(walletId: ByteArray, outPoint: ByteArray): ByteArray? =
            null
    }

    class WithoutStore : OperationIdBridge() {
        @Suppress("LongParameterList")
        override fun onPersistAssetLockUpsert(
            walletId: ByteArray,
            outPoint: ByteArray,
            transactionBytes: ByteArray,
            accountIndex: Int,
            fundingType: Byte,
            identityIndex: Int,
            amountDuffs: Long,
            status: Byte,
            proofBytes: ByteArray?,
        ): Int = 0

        override fun onLoadAssetLockOperationId(walletId: ByteArray, outPoint: ByteArray): ByteArray? =
            null
    }

    class WithoutLoad : OperationIdBridge() {
        @Suppress("LongParameterList")
        override fun onPersistAssetLockUpsert(
            walletId: ByteArray,
            outPoint: ByteArray,
            transactionBytes: ByteArray,
            accountIndex: Int,
            fundingType: Byte,
            identityIndex: Int,
            amountDuffs: Long,
            status: Byte,
            proofBytes: ByteArray?,
        ): Int = 0

        override fun onPersistAssetLockOperationId(
            walletId: ByteArray,
            outPoint: ByteArray,
            operationId: ByteArray,
        ): Int = 0
    }

    class WithoutUpsert : OperationIdBridge() {
        override fun onPersistAssetLockOperationId(
            walletId: ByteArray,
            outPoint: ByteArray,
            operationId: ByteArray,
        ): Int = 0

        override fun onLoadAssetLockOperationId(walletId: ByteArray, outPoint: ByteArray): ByteArray? =
            null
    }
}

/**
 * Bridges declaring the asset-lock shielded recipients with some of the
 * overrides they depend on, for
 * [FfiSmokeTest.assetLockShieldedRecipientCapabilityNeedsEveryOverride].
 * Each concrete class declares exactly the overrides its name says.
 */
private abstract class ShieldedRecipientBridge : NativePersistenceBridge() {
    override fun persistenceCapabilitiesVersion(): Int = 1

    override fun persistenceCapabilitiesBits(): Long =
        CAPABILITY_ASSET_LOCK_SHIELDED_RECIPIENTS or TRACKED_ASSET_LOCKS or WALLET_RESTORE

    open class Full : ShieldedRecipientBridge() {
        @Suppress("LongParameterList")
        override fun onPersistAssetLockUpsert(
            walletId: ByteArray,
            outPoint: ByteArray,
            transactionBytes: ByteArray,
            accountIndex: Int,
            fundingType: Byte,
            identityIndex: Int,
            amountDuffs: Long,
            status: Byte,
            proofBytes: ByteArray?,
        ): Int = 0

        override fun onPersistAssetLockShieldedRecipient(
            walletId: ByteArray,
            outPoint: ByteArray,
            recipientRaw43: ByteArray,
        ): Int = 0

        override fun onLoadAssetLockShieldedRecipient(walletId: ByteArray, outPoint: ByteArray): ByteArray? =
            null
    }

    class WithoutStore : ShieldedRecipientBridge() {
        @Suppress("LongParameterList")
        override fun onPersistAssetLockUpsert(
            walletId: ByteArray,
            outPoint: ByteArray,
            transactionBytes: ByteArray,
            accountIndex: Int,
            fundingType: Byte,
            identityIndex: Int,
            amountDuffs: Long,
            status: Byte,
            proofBytes: ByteArray?,
        ): Int = 0

        override fun onLoadAssetLockShieldedRecipient(walletId: ByteArray, outPoint: ByteArray): ByteArray? =
            null
    }

    class WithoutLoad : ShieldedRecipientBridge() {
        @Suppress("LongParameterList")
        override fun onPersistAssetLockUpsert(
            walletId: ByteArray,
            outPoint: ByteArray,
            transactionBytes: ByteArray,
            accountIndex: Int,
            fundingType: Byte,
            identityIndex: Int,
            amountDuffs: Long,
            status: Byte,
            proofBytes: ByteArray?,
        ): Int = 0

        override fun onPersistAssetLockShieldedRecipient(
            walletId: ByteArray,
            outPoint: ByteArray,
            recipientRaw43: ByteArray,
        ): Int = 0
    }

    class WithoutUpsert : ShieldedRecipientBridge() {
        override fun onPersistAssetLockShieldedRecipient(
            walletId: ByteArray,
            outPoint: ByteArray,
            recipientRaw43: ByteArray,
        ): Int = 0

        override fun onLoadAssetLockShieldedRecipient(walletId: ByteArray, outPoint: ByteArray): ByteArray? =
            null
    }
}

/**
 * Bridges declaring the private contact request scan state with some of the
 * overrides it depends on, for
 * [FfiSmokeTest.privateContactScanStateCapabilityNeedsEveryOverride]. Each
 * concrete class declares exactly the overrides its name says.
 */
private abstract class ScanStateBridge : NativePersistenceBridge() {
    override fun persistenceCapabilitiesVersion(): Int = 1

    override fun persistenceCapabilitiesBits(): Long =
        CAPABILITY_PRIVATE_CONTACT_REQUEST_SCAN_STATE or ATOMIC_CHANGESETS

    open class Full : ScanStateBridge() {
        @Suppress("LongParameterList")
        override fun onPersistContactUpsert(
            walletId: ByteArray,
            ownerId: ByteArray,
            contactId: ByteArray,
            isOutgoing: Boolean,
            senderKeyIndex: Int,
            recipientKeyIndex: Int,
            accountReference: Int,
            encryptedPublicKey: ByteArray,
            encryptedAccountLabel: ByteArray?,
            autoAcceptProof: ByteArray?,
            coreHeightCreatedAt: Int,
            createdAt: Long,
            paymentChannelBroken: Boolean,
            alias: String?,
            note: String?,
            isHidden: Boolean,
            contactAccountLabel: String?,
            acceptedAccounts: IntArray,
            hasExternalAccountReference: Boolean,
            externalAccountReference: Int,
        ): Int = 0

        override fun onPersistPrivateContactScanState(
            walletId: ByteArray,
            positions: ByteArray,
            addresses: ByteArray,
            removedAddresses: ByteArray,
            clearedIdentities: ByteArray,
        ): Int = 0

        override fun onLoadPrivateContactScanState(walletId: ByteArray): Array<ByteArray> =
            arrayOf(ByteArray(0), ByteArray(0))

        override fun onLoadPrivateContactScanStateWallets(): ByteArray = ByteArray(0)
    }

    class WithoutContactUpsert : ScanStateBridge() {
        override fun onPersistPrivateContactScanState(
            walletId: ByteArray,
            positions: ByteArray,
            addresses: ByteArray,
            removedAddresses: ByteArray,
            clearedIdentities: ByteArray,
        ): Int = 0

        override fun onLoadPrivateContactScanState(walletId: ByteArray): Array<ByteArray> =
            arrayOf(ByteArray(0), ByteArray(0))

        override fun onLoadPrivateContactScanStateWallets(): ByteArray = ByteArray(0)
    }

    class WithoutScanStateStore : ScanStateBridge() {
        @Suppress("LongParameterList")
        override fun onPersistContactUpsert(
            walletId: ByteArray,
            ownerId: ByteArray,
            contactId: ByteArray,
            isOutgoing: Boolean,
            senderKeyIndex: Int,
            recipientKeyIndex: Int,
            accountReference: Int,
            encryptedPublicKey: ByteArray,
            encryptedAccountLabel: ByteArray?,
            autoAcceptProof: ByteArray?,
            coreHeightCreatedAt: Int,
            createdAt: Long,
            paymentChannelBroken: Boolean,
            alias: String?,
            note: String?,
            isHidden: Boolean,
            contactAccountLabel: String?,
            acceptedAccounts: IntArray,
            hasExternalAccountReference: Boolean,
            externalAccountReference: Int,
        ): Int = 0

        override fun onLoadPrivateContactScanState(walletId: ByteArray): Array<ByteArray> =
            arrayOf(ByteArray(0), ByteArray(0))

        override fun onLoadPrivateContactScanStateWallets(): ByteArray = ByteArray(0)
    }

    class WithoutScanStateLoad : ScanStateBridge() {
        @Suppress("LongParameterList")
        override fun onPersistContactUpsert(
            walletId: ByteArray,
            ownerId: ByteArray,
            contactId: ByteArray,
            isOutgoing: Boolean,
            senderKeyIndex: Int,
            recipientKeyIndex: Int,
            accountReference: Int,
            encryptedPublicKey: ByteArray,
            encryptedAccountLabel: ByteArray?,
            autoAcceptProof: ByteArray?,
            coreHeightCreatedAt: Int,
            createdAt: Long,
            paymentChannelBroken: Boolean,
            alias: String?,
            note: String?,
            isHidden: Boolean,
            contactAccountLabel: String?,
            acceptedAccounts: IntArray,
            hasExternalAccountReference: Boolean,
            externalAccountReference: Int,
        ): Int = 0

        override fun onPersistPrivateContactScanState(
            walletId: ByteArray,
            positions: ByteArray,
            addresses: ByteArray,
            removedAddresses: ByteArray,
            clearedIdentities: ByteArray,
        ): Int = 0

        override fun onLoadPrivateContactScanStateWallets(): ByteArray = ByteArray(0)
    }

    class WithoutScanStateWalletList : ScanStateBridge() {
        @Suppress("LongParameterList")
        override fun onPersistContactUpsert(
            walletId: ByteArray,
            ownerId: ByteArray,
            contactId: ByteArray,
            isOutgoing: Boolean,
            senderKeyIndex: Int,
            recipientKeyIndex: Int,
            accountReference: Int,
            encryptedPublicKey: ByteArray,
            encryptedAccountLabel: ByteArray?,
            autoAcceptProof: ByteArray?,
            coreHeightCreatedAt: Int,
            createdAt: Long,
            paymentChannelBroken: Boolean,
            alias: String?,
            note: String?,
            isHidden: Boolean,
            contactAccountLabel: String?,
            acceptedAccounts: IntArray,
            hasExternalAccountReference: Boolean,
            externalAccountReference: Int,
        ): Int = 0

        override fun onPersistPrivateContactScanState(
            walletId: ByteArray,
            positions: ByteArray,
            addresses: ByteArray,
            removedAddresses: ByteArray,
            clearedIdentities: ByteArray,
        ): Int = 0

        override fun onLoadPrivateContactScanState(walletId: ByteArray): Array<ByteArray> =
            arrayOf(ByteArray(0), ByteArray(0))
    }
}

/** `PersistenceCapabilities::ATOMIC_CHANGESETS` (bit 0). */
private const val ATOMIC_CHANGESETS: Long = 1L

/**
 * Bridges declaring the asset-lock identity recipients with some of the
 * overrides they depend on, for
 * [FfiSmokeTest.assetLockIdentityRecipientCapabilityNeedsEveryOverride].
 * Each concrete class declares exactly the overrides its name says.
 */
private abstract class IdentityRecipientBridge : NativePersistenceBridge() {
    override fun persistenceCapabilitiesVersion(): Int = 1

    override fun persistenceCapabilitiesBits(): Long =
        CAPABILITY_ASSET_LOCK_IDENTITY_RECIPIENTS or TRACKED_ASSET_LOCKS or WALLET_RESTORE

    open class Full : IdentityRecipientBridge() {
        @Suppress("LongParameterList")
        override fun onPersistAssetLockUpsert(
            walletId: ByteArray,
            outPoint: ByteArray,
            transactionBytes: ByteArray,
            accountIndex: Int,
            fundingType: Byte,
            identityIndex: Int,
            amountDuffs: Long,
            status: Byte,
            proofBytes: ByteArray?,
        ): Int = 0

        override fun onPersistAssetLockIdentityRecipient(
            walletId: ByteArray,
            outPoint: ByteArray,
            identityId: ByteArray,
        ): Int = 0

        override fun onLoadAssetLockIdentityRecipient(walletId: ByteArray, outPoint: ByteArray): ByteArray? =
            null
    }

    class WithoutStore : IdentityRecipientBridge() {
        @Suppress("LongParameterList")
        override fun onPersistAssetLockUpsert(
            walletId: ByteArray,
            outPoint: ByteArray,
            transactionBytes: ByteArray,
            accountIndex: Int,
            fundingType: Byte,
            identityIndex: Int,
            amountDuffs: Long,
            status: Byte,
            proofBytes: ByteArray?,
        ): Int = 0

        override fun onLoadAssetLockIdentityRecipient(walletId: ByteArray, outPoint: ByteArray): ByteArray? =
            null
    }

    class WithoutLoad : IdentityRecipientBridge() {
        @Suppress("LongParameterList")
        override fun onPersistAssetLockUpsert(
            walletId: ByteArray,
            outPoint: ByteArray,
            transactionBytes: ByteArray,
            accountIndex: Int,
            fundingType: Byte,
            identityIndex: Int,
            amountDuffs: Long,
            status: Byte,
            proofBytes: ByteArray?,
        ): Int = 0

        override fun onPersistAssetLockIdentityRecipient(
            walletId: ByteArray,
            outPoint: ByteArray,
            identityId: ByteArray,
        ): Int = 0
    }

    class WithoutUpsert : IdentityRecipientBridge() {
        override fun onPersistAssetLockIdentityRecipient(
            walletId: ByteArray,
            outPoint: ByteArray,
            identityId: ByteArray,
        ): Int = 0

        override fun onLoadAssetLockIdentityRecipient(walletId: ByteArray, outPoint: ByteArray): ByteArray? =
            null
    }
}

/**
 * Bridges declaring the Platform-address recipients with some of the
 * overrides they depend on, for
 * [FfiSmokeTest.assetLockPlatformAddressRecipientsCapabilityNeedsEveryOverrideAndAtomicRounds].
 * Each concrete class declares exactly the overrides its name says.
 */
private abstract class PlatformAddressRecipientsBridge : NativePersistenceBridge() {
    override fun persistenceCapabilitiesVersion(): Int = 1

    override fun persistenceCapabilitiesBits(): Long =
        CAPABILITY_ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS or ATOMIC_CHANGESETS or
            TRACKED_ASSET_LOCKS or WALLET_RESTORE

    open class Full : PlatformAddressRecipientsBridge() {
        @Suppress("LongParameterList")
        override fun onPersistAssetLockUpsert(
            walletId: ByteArray,
            outPoint: ByteArray,
            transactionBytes: ByteArray,
            accountIndex: Int,
            fundingType: Byte,
            identityIndex: Int,
            amountDuffs: Long,
            status: Byte,
            proofBytes: ByteArray?,
        ): Int = 0

        override fun onPersistAssetLockPlatformAddressRecipients(
            walletId: ByteArray,
            outPoint: ByteArray,
            recipients: ByteArray,
        ): Int = 0

        override fun onLoadAssetLockPlatformAddressRecipients(
            walletId: ByteArray,
            outPoint: ByteArray,
        ): ByteArray? = null
    }

    class WithoutStore : PlatformAddressRecipientsBridge() {
        @Suppress("LongParameterList")
        override fun onPersistAssetLockUpsert(
            walletId: ByteArray,
            outPoint: ByteArray,
            transactionBytes: ByteArray,
            accountIndex: Int,
            fundingType: Byte,
            identityIndex: Int,
            amountDuffs: Long,
            status: Byte,
            proofBytes: ByteArray?,
        ): Int = 0

        override fun onLoadAssetLockPlatformAddressRecipients(
            walletId: ByteArray,
            outPoint: ByteArray,
        ): ByteArray? = null
    }

    class WithoutLoad : PlatformAddressRecipientsBridge() {
        @Suppress("LongParameterList")
        override fun onPersistAssetLockUpsert(
            walletId: ByteArray,
            outPoint: ByteArray,
            transactionBytes: ByteArray,
            accountIndex: Int,
            fundingType: Byte,
            identityIndex: Int,
            amountDuffs: Long,
            status: Byte,
            proofBytes: ByteArray?,
        ): Int = 0

        override fun onPersistAssetLockPlatformAddressRecipients(
            walletId: ByteArray,
            outPoint: ByteArray,
            recipients: ByteArray,
        ): Int = 0
    }

    class WithoutUpsert : PlatformAddressRecipientsBridge() {
        override fun onPersistAssetLockPlatformAddressRecipients(
            walletId: ByteArray,
            outPoint: ByteArray,
            recipients: ByteArray,
        ): Int = 0

        override fun onLoadAssetLockPlatformAddressRecipients(
            walletId: ByteArray,
            outPoint: ByteArray,
        ): ByteArray? = null
    }
}

/**
 * Bridges that declare the tracked-masternode capability with or without the
 * overrides it depends on, for
 * [FfiSmokeTest.trackedMasternodeCapabilityNeedsBothOverrides]. Each concrete
 * class declares exactly the overrides its name says.
 */
private abstract class TrackedMasternodesBridge : NativePersistenceBridge() {
    override fun persistenceCapabilitiesVersion(): Int = 1

    override fun persistenceCapabilitiesBits(): Long = CAPABILITY_TRACKED_MASTERNODES

    open class Full : TrackedMasternodesBridge() {
        override fun onPersistTrackedMasternodes(
            network: String,
            proTxHashes: ByteArray,
            labels: Array<String?>,
            addedAts: LongArray,
            snapshots: Array<String>,
        ): Int = 0

        override fun onLoadTrackedMasternodes(network: String): Array<TrackedMasternodeData> = emptyArray()
    }

    class WithoutStore : TrackedMasternodesBridge() {
        override fun onLoadTrackedMasternodes(network: String): Array<TrackedMasternodeData> = emptyArray()
    }

    class WithoutLoad : TrackedMasternodesBridge() {
        override fun onPersistTrackedMasternodes(
            network: String,
            proTxHashes: ByteArray,
            labels: Array<String?>,
            addedAts: LongArray,
            snapshots: Array<String>,
        ): Int = 0
    }
}
