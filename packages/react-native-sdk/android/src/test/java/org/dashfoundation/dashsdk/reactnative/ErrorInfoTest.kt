package org.dashfoundation.dashsdk.reactnative

import java.security.GeneralSecurityException
import java.security.InvalidKeyException
import org.dashfoundation.dashsdk.batch.BatchError
import org.dashfoundation.dashsdk.batch.BatchException
import org.dashfoundation.dashsdk.batch.BatchIntent
import org.dashfoundation.dashsdk.batch.BatchRefusal
import org.dashfoundation.dashsdk.batch.BatchResponseMetadata
import org.dashfoundation.dashsdk.batch.BatchStateBeforeBlock
import org.dashfoundation.dashsdk.batch.RefusalStateAroundBlock
import org.dashfoundation.dashsdk.batch.StateBeforeBlockVerification
import org.dashfoundation.dashsdk.batch.VerifiedTransactionReceipt
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.ffi.DashSDKException
import org.dashfoundation.dashsdk.security.DeviceLockState
import org.dashfoundation.dashsdk.security.KeySecurityPolicyUnavailableException
import org.dashfoundation.dashsdk.security.KeystoreDeviceLockedException
import org.dashfoundation.dashsdk.voting.MasternodeVotingKeyRefusedException
import org.dashfoundation.dashsdk.wallet.WalletCreateRollbackException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ErrorInfoTest {
    @Test
    fun shouldReportAStoredVotingKeyRefusalLikeTheKeychainSigner() {
        val refusal = MasternodeVotingKeyRefusedException("Reload the voting key.")
        assertEquals(
            ErrorInfo("keystore", null, null, null, null, false, "Reload the voting key."),
            ErrorInfo.of(refusal),
        )
    }

    /**
     * A wallet code crosses as Rust numbers it, with Rust's delivery class
     * and retry, and the SDK's text for people (which for code 18 adds its
     * own warning to Rust's message).
     */
    @Test
    fun shouldPassAWalletErrorOnAsRustReportedIt() {
        val maybeSent = wallet(18, "spend unconfirmed", delivery = MAYBE_SENT, retryable = false)
        assertEquals(
            ErrorInfo("wallet", 18, null, null, "maybeSent", false, maybeSent.userMessage),
            ErrorInfo.of(maybeSent),
        )
        assertTrue(maybeSent.userMessage.startsWith("spend unconfirmed"))

        val notSent = wallet(85, "tip pending", delivery = NOT_SENT, retryable = true)
        assertEquals(ErrorInfo("wallet", 85, null, null, "notSent", true, "tip pending"), ErrorInfo.of(notSent))

        // The refusals of a tip's recipient: another identity than the contact,
        // a missing name, a missing address, and a change since the review.
        for (code in listOf(86, 95, 96, 97)) {
            assertEquals(
                ErrorInfo("wallet", code, null, null, "notSent", false, "tip refused"),
                ErrorInfo.of(wallet(code, "tip refused", delivery = NOT_SENT, retryable = false)),
            )
        }

        // Why a key exchange was not written (`KEY_EXCHANGE_ERROR_CODES` in `src/errors.ts`), each with
        // the retry Rust's wallet classes it with (`PlatformWalletError::class`). 126 has both: it is
        // final only for a recipient with more keys than the wallet reads.
        val refusals = listOf(
            120 to false, 121 to true, 122 to false, 123 to false, 124 to false, 125 to false,
            126 to true, 126 to false, 127 to false, 128 to false,
        )
        for ((code, retryable) in refusals) {
            assertEquals(
                ErrorInfo("wallet", code, null, null, "notSent", retryable, "exchange refused"),
                ErrorInfo.of(wallet(code, "exchange refused", delivery = NOT_SENT, retryable = retryable)),
            )
        }

        // A payment refused for an earlier shielded transfer that is not settled
        // (`SHIELDED_TRANSFER_UNRESOLVED_ERROR_CODE` in `src/errors.ts`).
        assertEquals(
            ErrorInfo("wallet", 133, null, null, "notSent", false, "an earlier one is not settled"),
            ErrorInfo.of(wallet(133, "an earlier one is not settled", delivery = NOT_SENT, retryable = false)),
        )

        // Code 71 is another request's when it was not sent, and this one's when it may have been.
        for ((delivery, name) in listOf(NOT_SENT to "notSent", MAYBE_SENT to "maybeSent")) {
            val pending = ErrorInfo.of(wallet(71, "request pending", delivery = delivery, retryable = false))
            assertEquals(71, pending.code)
            assertEquals(name, pending.delivery)
            assertFalse(pending.retryable)
        }

        val lockHeld = wallet(20, "lock held", delivery = LOCK_HELD, retryable = false)
        assertEquals("lockHeld", ErrorInfo.of(lockHeld).delivery)

        val unclassified = wallet(6, "operation failed", delivery = UNKNOWN, retryable = false)
        assertEquals(
            ErrorInfo("wallet", 6, null, null, null, false, "operation failed"),
            ErrorInfo.of(unclassified),
        )

        // Wallet codes 7 and 8 map to the SDK's top-level NotFound; the code
        // still crosses as the wallet's.
        assertEquals("wallet" to 7, ErrorInfo.of(wallet(7, "no identity", UNKNOWN, false)).let { it.domain to it.code })
    }

    /**
     * A `lockHeld` failure crosses with the outpoint of the lock it holds, as
     * the SDK error names it, its txid in the display order of `outPointHex`.
     */
    @Test
    fun shouldPassTheHeldAssetLockOnWithALockHeldDelivery() {
        val txid = ByteArray(32) { it.toByte() }
        val raw = txid + byteArrayOf(1, 0, 0, 0)
        val held = DashSdkError.fromNative(
            DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 20, "lock held", 0, 0, LOCK_HELD, false, raw),
        )

        val info = ErrorInfo.of(held)

        assertEquals("lockHeld", info.delivery)
        assertEquals(
            mapOf(
                "txid" to Marshal.hex(txid.reversedArray()),
                "vout" to 1.0,
                "outPointHex" to "${Marshal.hex(txid.reversedArray())}:1",
            ),
            info.heldAssetLock,
        )
        assertEquals(info.heldAssetLock, info.toMap()["heldAssetLock"])
        val maybeSent = ErrorInfo.of(wallet(18, "spend unconfirmed", MAYBE_SENT, false))
        assertNull(maybeSent.heldAssetLock)
        assertTrue(maybeSent.toMap().containsKey("heldAssetLock"))
    }

    /** A new payment refused beside unfinished asset locks names every one of them, in the display order. */
    @Test
    fun shouldPassEveryLockOnThatRefusedANewPayment() {
        val first = "${"0".repeat(62)}ab:3"
        val second = "${"cd".repeat(32)}:0"
        val refused = wallet(132, """{"outPoints":["$first","$second"]}""", NOT_SENT, false)

        val info = ErrorInfo.of(refused)

        assertEquals(132, info.code)
        assertEquals("notSent", info.delivery)
        assertEquals(
            listOf(
                mapOf("txid" to "${"0".repeat(62)}ab", "vout" to 3.0, "outPointHex" to first),
                mapOf("txid" to "cd".repeat(32), "vout" to 0.0, "outPointHex" to second),
            ),
            info.unfinishedAssetLocks,
        )
        assertEquals(info.unfinishedAssetLocks, info.toMap()["unfinishedAssetLocks"])
        assertNull(ErrorInfo.of(wallet(6, "operation failed", NOT_SENT, false)).unfinishedAssetLocks)
    }

    /** An rs-sdk-ffi code crosses as it is, with the retry the SDK states for its type. */
    @Test
    fun shouldPassAnSdkErrorOnAsTheSdkReportedIt() {
        val network = DashSdkError.fromNative(DashSDKException(3, "unreachable"))
        assertEquals(
            ErrorInfo("sdk", 3, null, null, null, network.isRetryable, "unreachable"),
            ErrorInfo.of(network),
        )
        val internal = DashSdkError.fromNative(DashSDKException(99, "internal"))
        assertEquals(ErrorInfo("sdk", 99, null, null, null, false, "internal"), ErrorInfo.of(internal))
    }

    /** A consensus rejection crosses with its code and family, from either Rust enum. */
    @Test
    fun shouldPassTheConsensusRejectionOn() {
        val families = mapOf(1 to "basic", 2 to "signature", 3 to "fee", 4 to "state", 9 to "unknown")
        for ((kind, name) in families) {
            val sdk = DashSdkError.fromNative(DashSDKException(5, "refused", 40722, kind))
            val info = ErrorInfo.of(sdk)
            assertEquals(40722, info.consensusCode)
            assertEquals(name, info.consensusKind)
        }
        val walletRefusal = DashSdkError.fromNative(
            DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 6, "refused", 10411, 2, NOT_SENT, false),
        )
        assertEquals(
            ErrorInfo("wallet", 6, 10411, "signature", "notSent", false, "refused"),
            ErrorInfo.of(walletRefusal),
        )
    }

    /**
     * Platform's refusal crosses as the SDK error marks it, beside its
     * consensus code and its `maybeSent` class; the module decides nothing
     * from the code or the class.
     */
    @Test
    fun shouldPassThePlatformRefusalMarkerOnAsTheSdkErrorCarriesIt() {
        val refused = DashSdkError.fromNative(
            DashSDKException(
                DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 99, "refused", 40706, 4, MAYBE_SENT, false, null, true,
            ),
        )
        val info = ErrorInfo.of(refused)
        assertTrue(info.platformRefusal)
        assertEquals(true, info.toMap()["platformRefusal"])
        assertEquals("maybeSent", info.delivery)
        assertEquals(40706, info.consensusCode)

        val unmarked = DashSdkError.fromNative(
            DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 99, "refused", 40706, 4, MAYBE_SENT, false),
        )
        assertFalse(ErrorInfo.of(unmarked).platformRefusal)
        assertFalse(ErrorInfo.of(DashSdkError.fromNative(DashSDKException(5, "refused", 40706, 4))).platformRefusal)
        assertFalse(ErrorInfo.of(IllegalStateException("bridge")).platformRefusal)
    }

    /**
     * The receipt of a refusal crosses as the SDK error carries it, the
     * 64-bit numbers as decimal strings, on a settled refusal beside its
     * consensus code and on an unconfirmed one without a code; the module
     * decides nothing from it.
     */
    @Test
    fun shouldPassTheRefusalReceiptOnAsTheSdkErrorCarriesIt() {
        val json = "{\"block_height\":42,\"code\":41107,\"gas_used\":4321}"
        val receipt = mapOf("blockHeight" to "42", "code" to 41107.0, "gasUsed" to "4321")
        val settled = ErrorInfo.of(DashSdkError.fromNative(DashSDKException(5, "refused", 41107, 4, null, json)))
        assertEquals(receipt, settled.refusalReceipt)
        assertEquals(receipt, settled.toMap()["refusalReceipt"])
        assertEquals(41107, settled.consensusCode)

        val unconfirmed = ErrorInfo.of(DashSdkError.fromNative(DashSDKException(11, "unconfirmed", 0, 0, null, json)))
        assertEquals(receipt, unconfirmed.refusalReceipt)
        assertNull(unconfirmed.consensusCode)
        assertEquals(11, unconfirmed.code)

        assertNull(ErrorInfo.of(DashSdkError.fromNative(DashSDKException(5, "refused", 41107, 4))).refusalReceipt)
        assertTrue(ErrorInfo.of(IllegalStateException("bridge")).toMap().containsKey("refusalReceipt"))
    }

    /**
     * The state around a refusal's block crosses as the SDK error carries it,
     * each side as the state before a block crosses, on a settled refusal and
     * on an unconfirmed one; the module decides nothing from it.
     */
    @Test
    fun shouldPassTheStateAroundTheRefusalsBlockOnAsTheSdkErrorCarriesIt() {
        val idHex = "bb".repeat(32)
        val id = TokensBase58.encode(Marshal.bytes(idHex, "id"))
        val receiptJson = "{\"block_height\":42,\"code\":41107,\"gas_used\":4321}"
        fun side(height: Int, balance: Int) = "{\"type\":\"verified_identity\",\"tag\":4," +
            "\"identity\":{\"identity_id\":\"$id\",\"balance\":$balance,\"revision\":null}," +
            "\"owner_balance\":null,\"metadata\":{\"height\":$height,\"core_chain_locked_height\":7," +
            "\"epoch\":3,\"time_ms\":1,\"protocol_version\":16,\"chain_id\":\"c\"}}"
        val pairJson = "{\"before\":${side(41, 10000)},\"after\":${side(42, 5679)}}"
        fun crossed(height: Int, balance: Int): Map<String, Any?> = mapOf(
            "type" to "verifiedIdentity",
            "identity" to mapOf("identityId" to idHex, "balance" to balance.toString(), "revision" to null),
            "ownerBalance" to null,
            "metadata" to mapOf(
                "height" to height.toString(),
                "coreChainLockedHeight" to 7.0,
                "epoch" to 3.0,
                "timeMs" to "1",
                "protocolVersion" to 16.0,
                "chainId" to "c",
            ),
        )
        val pair = mapOf("before" to crossed(41, 10000), "after" to crossed(42, 5679))

        val settled = ErrorInfo.of(
            DashSdkError.fromNative(DashSDKException(5, "refused", 41107, 4, null, receiptJson, pairJson)),
        )
        assertEquals(pair, settled.refusalStateAroundBlock)
        assertEquals(pair, settled.toMap()["refusalStateAroundBlock"])
        assertEquals(41107, settled.consensusCode)

        val unconfirmed = ErrorInfo.of(
            DashSdkError.fromNative(DashSDKException(11, "unconfirmed", 0, 0, null, receiptJson, pairJson)),
        )
        assertEquals(pair, unconfirmed.refusalStateAroundBlock)
        assertNull(unconfirmed.consensusCode)
        assertEquals(11, unconfirmed.code)

        assertNull(
            ErrorInfo.of(
                DashSdkError.fromNative(DashSDKException(5, "refused", 41107, 4, null, receiptJson)),
            ).refusalStateAroundBlock,
        )
        assertTrue(ErrorInfo.of(IllegalStateException("bridge")).toMap().containsKey("refusalStateAroundBlock"))
    }

    /**
     * A native exception the SDK did not map (the manager's constructor
     * throws a native refusal as it is) goes through the SDK's own mapping
     * first.
     */
    @Test
    fun shouldMapANativeExceptionThroughTheSdk() {
        val refusal = "another SPV client already serves this SDK's quorum keys"
        val raw = DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 2, refusal)
        assertEquals(ErrorInfo("wallet", 2, null, null, null, false, refusal), ErrorInfo.of(raw))
    }

    /** An error the Kotlin SDK raised itself keeps its family's domain and has no code. */
    @Test
    fun shouldReportAnErrorTheKotlinSdkRaisedWithoutACode() {
        assertEquals(
            ErrorInfo("sdk", null, null, null, null, false, "Unknown shielded tip recipient change 9"),
            ErrorInfo.of(DashSdkError.SerializationError("Unknown shielded tip recipient change 9")),
        )
        val walletRaised = DashSdkError.PlatformWallet.WalletOperation("decoded nothing")
        assertEquals(
            ErrorInfo("wallet", null, null, null, null, false, "decoded nothing"),
            ErrorInfo.of(walletRaised),
        )
    }

    @Test
    fun shouldReportKeystoreErrorsInTheKeystoreDomain() {
        val locked = KeystoreDeviceLockedException("master", "createWallet", DeviceLockState(true, true))
        assertEquals(
            ErrorInfo("keystore", null, null, null, null, false, locked.message.orEmpty()),
            ErrorInfo.of(locked),
        )
        val unavailable = KeySecurityPolicyUnavailableException("no secure lock screen")
        assertEquals(
            ErrorInfo("keystore", null, null, null, null, false, "no secure lock screen"),
            ErrorInfo.of(unavailable),
        )
        // Any other failure of the secret store, as the SDK rethrows a
        // mnemonic store failure as it is (the Keystore's own exceptions,
        // UserNotAuthenticatedException among them, are InvalidKeyExceptions).
        assertEquals(
            ErrorInfo("keystore", null, null, null, null, false, "key not authenticated"),
            ErrorInfo.of(InvalidKeyException("key not authenticated")),
        )
        assertEquals("keystore", ErrorInfo.of(GeneralSecurityException("AEADBadTagException")).domain)
    }

    /**
     * A create whose rollback also failed crosses with the fields of the
     * failure it wraps and its own message, which says what was left behind.
     */
    @Test
    fun shouldReportAFailedRollbackWithTheFailureItWraps() {
        val storeFailed = KeystoreDeviceLockedException("master", "encrypt", DeviceLockState(true, true))
        val rollback = WalletCreateRollbackException(
            walletId = ByteArray(32),
            mnemonicStored = true,
            mnemonic = null,
            message = "createWallet failed and its rollback could not delete the persisted rows for wallet 00",
            cause = storeFailed,
        )
        assertEquals(
            ErrorInfo("keystore", null, null, null, null, false, rollback.message.orEmpty()),
            ErrorInfo.of(rollback),
        )

        val walletFailed = wallet(98, "not found", UNKNOWN, false)
        val nativeRollback = WalletCreateRollbackException(ByteArray(32), true, null, "rows survive", walletFailed)
        assertEquals(ErrorInfo("wallet", 98, null, null, null, false, "rows survive"), ErrorInfo.of(nativeRollback))
    }

    /** An SDK precondition and the glue's own refusals are bridge errors, never retryable. */
    @Test
    fun shouldReportPreconditionsAndTheGluesRefusalsInTheBridgeDomain() {
        assertEquals(
            ErrorInfo("bridge", null, null, null, null, false, "amount must be positive, got 0"),
            ErrorInfo.of(IllegalArgumentException("amount must be positive, got 0")),
        )
        assertEquals(
            ErrorInfo("bridge", null, null, null, null, false, "Unknown manager id 'x'"),
            ErrorInfo.of(BridgeException("Unknown manager id 'x'")),
        )
        assertEquals("java.lang.IllegalStateException", ErrorInfo.of(IllegalStateException()).message)
    }

    /** Only an exception's message crosses: a failed create's rollback can hold the mnemonic in a field. */
    @Test
    fun shouldNeverPassAnExceptionsFieldsOn() {
        val mnemonic = "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about"
        val rollback = WalletCreateRollbackException(
            walletId = ByteArray(32),
            mnemonicStored = false,
            mnemonic = mnemonic,
            message = "createWallet failed and its rollback could not delete the persisted rows",
            cause = IllegalStateException("room"),
        )
        val map = ErrorInfo.of(rollback).toMap()
        assertEquals(
            setOf(
                "domain", "code", "consensusCode", "consensusKind", "delivery", "heldAssetLock", "retryable",
                "platformRefusal", "message", "batchIntent", "batchMayStillExecute", "documentActionNotPermitted",
                "refusalReceipt", "refusalStateAroundBlock", "unfinishedAssetLocks",
            ),
            map.keys,
        )
        assertEquals(false, map["platformRefusal"])
        assertFalse(map.values.any { it.toString().contains("abandon") })
        assertEquals("bridge", map["domain"])
        assertEquals(rollback.message, map["message"])
    }

    // ── Batch errors ───────────────────────────────────────────────────

    private val intentId = "ab".repeat(32)
    private val unresolved = BatchIntent(
        intentId = intentId,
        attempts = listOf(BatchIntent.Attempt(intentId, "split")),
        state = BatchIntent.State.Unresolved,
    )

    /** `BatchException`'s constructor is internal to the Kotlin SDK; the module only ever receives one. */
    private fun batchException(
        error: BatchError,
        underlying: DashSdkError,
        isRecovery: Boolean = false,
    ): BatchException =
        BatchException::class.java
            .getDeclaredConstructor(
                BatchError::class.java, DashSdkError::class.java, String::class.java, Boolean::class.java,
            )
            .newInstance(error, underlying, null, isRecovery)

    /**
     * A batch that may still execute crosses with its signed record and the
     * SDK's verdict beside the fields of the error it wraps, so a host never
     * signs it again.
     */
    @Test
    fun shouldPassAFailedBatchOnWithItsSignedRecordAndWhetherItMayStillExecute() {
        val underlying = wallet(6, "timeout", delivery = UNKNOWN, retryable = false)
        val failure = batchException(BatchError.FailedAfterSigning("timeout", unresolved), underlying)

        val info = ErrorInfo.of(failure)

        assertEquals(
            ErrorInfo(
                "wallet", 6, null, null, null, false, "timeout",
                batchIntent = BatchMarshal.intent(unresolved),
                batchMayStillExecute = true,
            ),
            info,
        )
        assertEquals(true, info.toMap()["batchMayStillExecute"])
        assertEquals(intentId, (info.toMap()["batchIntent"] as Map<*, *>)["intentId"])
    }

    /**
     * Without a record the verdict still crosses: an outcome the SDK could
     * not read, and a wrapped `maybeSent` error, may still execute.
     */
    @Test
    fun shouldSayABatchWithoutARecordMayStillExecuteWhenTheSdkSaysSo() {
        val unreadable = ErrorInfo.of(
            batchException(BatchError.UnreadableOutcome("bad"), wallet(6, "bad", UNKNOWN, false)),
        )
        assertNull(unreadable.batchIntent)
        assertEquals(true, unreadable.batchMayStillExecute)

        val maybeSent = ErrorInfo.of(
            batchException(BatchError.SdkError("lost"), wallet(6, "lost", MAYBE_SENT, false)),
        )
        assertEquals("maybeSent", maybeSent.delivery)
        assertEquals(true, maybeSent.batchMayStillExecute)
    }

    @Test
    fun shouldForwardOnlyCompleteDocumentRefusalsWithTwo32ByteIds() {
        val zero = "1".repeat(32)
        val one = "4vJ9JU1bJJE96FWSJKvHsmmFADCg4gpZQff4P3bkLKi"
        val vectors = listOf(
            "" to null, "0" to null, "l" + one.drop(1) to null,
            "1".repeat(31) to null, zero to "00".repeat(32), "1".repeat(33) to null,
            "1thX6LZfHDZZKUs92febYZhYRcXddmzfzF2NvTkPNE" to
                "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f",
            one to "01".repeat(32),
        )
        val receipt = VerifiedTransactionReceipt(42uL, 40156u, 1200)
        val settled = unresolved.copy(
            state = BatchIntent.State.Included(intentId, receipt), mayStillExecute = false,
        )
        val refusal = BatchRefusal(receipt, true, BatchRefusal.Hints(40156u, "state", "refused", 1u))
        fun errors(detail: String?): Pair<ErrorInfo, ErrorInfo> {
            val native = DashSDKException(1099, "refused", 40156, 4, NOT_SENT, false, null, false, detail)
            val underlying = DashSdkError.fromNative(native)
            val batch = batchException(BatchError.Refused(refusal, settled), underlying)
            return ErrorInfo.of(underlying) to ErrorInfo.of(batch)
        }
        val (ordinary, batch) = errors(null)
        for ((text, hex) in vectors) {
            for (document in listOf(false, true)) {
                val documentId = if (document) text else one
                val actorId = if (document) one else text
                val reason = if (document) "FieldsNotGranted" else "NotPermitted"
                val (plain, grouped) = errors(
                    """{"type":"documentActionNotPermitted","documentId":"$documentId",
                        "actorId":"$actorId","documentTypeName":"page","action":"replace","reason":"$reason"}""",
                )
                val expected = hex?.let {
                    mapOf(
                        "documentId" to if (document) it else "01".repeat(32),
                        "actorId" to if (document) "01".repeat(32) else it,
                        "documentTypeName" to "page", "action" to "replace", "reason" to reason,
                    )
                }
                assertEquals(ordinary.copy(documentActionNotPermitted = expected), plain)
                assertEquals(batch.copy(documentActionNotPermitted = expected), grouped)
                for (info in listOf(plain, grouped)) {
                    assertEquals(expected, info.toMap().getValue("documentActionNotPermitted"))
                }
            }
        }
    }

    /** A refusal a receipt settled cannot execute again; the record says so and the verdict is `false`. */
    @Test
    fun shouldSayASettledRefusalCannotExecute() {
        val receipt = VerifiedTransactionReceipt(42uL, 40722u, 1200)
        val settled = unresolved.copy(
            state = BatchIntent.State.Included(intentId, receipt), mayStillExecute = false,
        )
        val refusal = BatchRefusal(receipt, true, BatchRefusal.Hints(40722u, "state", "refused", 1u))
        val underlying = DashSdkError.fromNative(
            DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 6, "refused", 40722, 4, MAYBE_SENT, false),
        )

        val info = ErrorInfo.of(batchException(BatchError.Refused(refusal, settled), underlying))

        assertEquals(false, info.batchMayStillExecute)
        assertEquals(false, info.batchIntent?.get("mayStillExecute"))
        assertEquals(40722, info.consensusCode)
        assertEquals("the class stays: the batch was sent", "maybeSent", info.delivery)

        val resolution = ErrorInfo.of(
            batchException(
                BatchError.FailedAfterSigning("refused", settled.copy(mayStillExecute = true)), underlying,
                isRecovery = true,
            ),
        )
        assertEquals("a failed resolution settles nothing", true, resolution.batchMayStillExecute)
        assertEquals(true, resolution.batchIntent?.get("mayStillExecute"))
    }

    /** A batch Rust classed as never sent crosses as one that cannot execute, as on iOS. */
    @Test
    fun shouldSayABatchSignedAndNeverSentCannotExecute() {
        val info = ErrorInfo.of(
            batchException(
                BatchError.FailedAfterSigning("disk full", unresolved.copy(mayStillExecute = false, neverSent = true)),
                wallet(6, "disk full", NOT_SENT, true),
            ),
        )
        assertEquals(false, info.batchMayStillExecute)
        assertEquals(true, info.batchIntent?.get("neverSent"))
        assertEquals(true, info.retryable)
    }

    /**
     * The receipt a refused batch carries crosses as `refusalReceipt`, for a
     * refusal with its consensus detail and for one without; a batch error
     * without a receipt, and any other batch error, crosses none.
     */
    @Test
    fun shouldPassTheReceiptOfARefusedBatchOn() {
        val receipt = VerifiedTransactionReceipt(42uL, 40722u, 1200)
        val crossed = mapOf("blockHeight" to "42", "code" to 40722.0, "gasUsed" to "1200")
        val hints = BatchRefusal.Hints(40722u, "state", "refused", 1u)
        val underlying = DashSdkError.fromNative(
            DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 6, "refused", 40722, 4, NOT_SENT, false),
        )
        fun info(error: BatchError) = ErrorInfo.of(batchException(error, underlying))

        val refused = info(BatchError.Refused(BatchRefusal(receipt, true, hints), unresolved))
        assertEquals(crossed, refused.refusalReceipt)
        assertEquals(crossed, refused.toMap()["refusalReceipt"])
        assertEquals(
            crossed,
            info(BatchError.MissingDetail(40722u, "refused", 1u, receipt, true, unresolved)).refusalReceipt,
        )
        assertNull(info(BatchError.Refused(BatchRefusal(null, false, hints), unresolved)).refusalReceipt)
        assertNull(info(BatchError.MissingDetail(40722u, "refused", null, null, false, null)).refusalReceipt)
        assertNull(info(BatchError.FailedAfterSigning("timeout", unresolved)).refusalReceipt)
    }

    /**
     * The state around a refused batch's block crosses as
     * `refusalStateAroundBlock`, each side as the state before a block
     * crosses, for a refusal with its consensus detail and for one without;
     * a refusal without one, and any other batch error, crosses none.
     */
    @Test
    fun shouldPassTheStateAroundARefusedBatchsBlockOn() {
        val receipt = VerifiedTransactionReceipt(42uL, 40722u, 1200)
        val hints = BatchRefusal.Hints(40722u, "state", "refused", 1u)
        val underlying = DashSdkError.fromNative(
            DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + 6, "refused", 40722, 4, NOT_SENT, false),
        )
        fun info(error: BatchError) = ErrorInfo.of(batchException(error, underlying))
        fun side(height: Int, balance: Int) = StateBeforeBlockVerification.Verified(
            BatchStateBeforeBlock(
                emptyList(), emptyList(), balance.toULong(),
                BatchResponseMetadata(height.toULong(), 7u, 3u, 1u, 16u, "c"),
            ),
        )
        fun crossed(height: Int, balance: Int): Map<String, Any?> = mapOf(
            "type" to "verified",
            "items" to emptyList<Any?>(),
            "batchEntries" to emptyList<Any?>(),
            "ownerBalance" to balance.toString(),
            "metadata" to mapOf(
                "height" to height.toString(),
                "coreChainLockedHeight" to 7.0,
                "epoch" to 3.0,
                "timeMs" to "1",
                "protocolVersion" to 16.0,
                "chainId" to "c",
            ),
        )
        val state = RefusalStateAroundBlock(side(41, 10000), side(42, 9991))
        val expected = mapOf("before" to crossed(41, 10000), "after" to crossed(42, 9991))

        val refused = info(BatchError.Refused(BatchRefusal(receipt, true, hints, state), unresolved))
        assertEquals(expected, refused.refusalStateAroundBlock)
        assertEquals(expected, refused.toMap()["refusalStateAroundBlock"])
        assertEquals(
            expected,
            info(
                BatchError.MissingDetail(40722u, "refused", 1u, receipt, true, unresolved, state),
            ).refusalStateAroundBlock,
        )
        assertNull(info(BatchError.Refused(BatchRefusal(receipt, true, hints), unresolved)).refusalStateAroundBlock)
        assertNull(info(BatchError.FailedAfterSigning("timeout", unresolved)).refusalStateAroundBlock)
    }

    /** Every other error says nothing about a batch. */
    @Test
    fun shouldLeaveTheBatchFieldsNullForAnyOtherError() {
        val info = ErrorInfo.of(wallet(18, "spend unconfirmed", MAYBE_SENT, false))
        assertNull(info.batchIntent)
        assertNull(info.batchMayStillExecute)
        assertTrue(info.toMap().containsKey("batchIntent"))
        assertTrue(info.toMap().containsKey("batchMayStillExecute"))
    }

    private fun wallet(code: Int, message: String, delivery: Int, retryable: Boolean): DashSdkError =
        DashSdkError.fromNative(
            DashSDKException(DashSdkError.PLATFORM_WALLET_CODE_OFFSET + code, message, 0, 0, delivery, retryable),
        )

    private companion object {
        // `PlatformWalletFFIPaymentDelivery` discriminants.
        const val NOT_SENT = 1
        const val MAYBE_SENT = 2
        const val LOCK_HELD = 3
        const val UNKNOWN = 4
    }
}
