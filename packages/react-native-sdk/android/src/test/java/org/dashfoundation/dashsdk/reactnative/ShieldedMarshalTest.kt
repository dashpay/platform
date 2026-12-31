package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.JavaOnlyArray
import com.facebook.react.bridge.JavaOnlyMap
import org.dashfoundation.dashsdk.batch.AbsentWait
import org.dashfoundation.dashsdk.batch.BatchResponseMetadata
import org.dashfoundation.dashsdk.batch.EntryState
import org.dashfoundation.dashsdk.batch.ProofGuarantee
import org.dashfoundation.dashsdk.batch.StateBeforeBlockVerification
import org.dashfoundation.dashsdk.batch.StateEntry
import org.dashfoundation.dashsdk.batch.StateKey
import org.dashfoundation.dashsdk.batch.StepEvidence
import org.dashfoundation.dashsdk.batch.StepWait
import org.dashfoundation.dashsdk.batch.WaitEvidence
import org.dashfoundation.dashsdk.batch.WalletWriteEvidence
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.WriteStep
import org.dashfoundation.dashsdk.errors.DashSdkError
import org.dashfoundation.dashsdk.funding.ShieldedProver
import org.dashfoundation.dashsdk.identity.ContractBounds
import org.dashfoundation.dashsdk.identity.KeyPurpose
import org.dashfoundation.dashsdk.identity.KeyType
import org.dashfoundation.dashsdk.identity.SecurityLevel
import org.dashfoundation.dashsdk.persistence.entities.AssetLockEntity
import org.dashfoundation.dashsdk.wallet.ShieldedIdentityDebitRecoveryRecord
import org.dashfoundation.dashsdk.wallet.ShieldedIdentityDebitRecoveryStatus
import org.dashfoundation.dashsdk.wallet.ShieldedTokenPoolBalance
import org.dashfoundation.dashsdk.wallet.ShieldedTokenPoolSpendKind
import org.dashfoundation.dashsdk.wallet.ShieldedTokenPurchaseAvailability
import org.dashfoundation.dashsdk.wallet.ShieldedTokenSpendPreview
import org.dashfoundation.dashsdk.wallet.ShieldedTransferHold
import org.dashfoundation.dashsdk.wallet.UnresolvedShieldedTransfer
import org.dashfoundation.dashsdk.wallet.WalletDrainLockListing
import org.dashfoundation.dashsdk.wallet.WalletDrainOutcome
import org.dashfoundation.dashsdk.wallet.WalletDrainOutpoint
import org.dashfoundation.dashsdk.wallet.WalletDrainPreview
import org.dashfoundation.dashsdk.wallet.WalletDrainRecoveryAction
import org.dashfoundation.dashsdk.wallet.WalletDrainStatusRead
import org.dashfoundation.dashsdk.wallet.WalletDrainWithEvidence
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.util.Date
import java.util.UUID

/**
 * The shielded area's conversions: its argument reader over the bad inputs
 * JavaScript can pass, the contract's names of the SDK's enums, and the
 * plain shapes of its results and events.
 */
class ShieldedMarshalTest {

    private fun args(vararg keysAndValues: Any?) = ShieldedArgs(JavaOnlyMap.of(*keysAndValues), "args")

    private fun assertRefused(title: String, expected: String, block: () -> Unit) {
        try {
            block()
            fail("$title: expected a refusal")
        } catch (error: BridgeException) {
            assertTrue("$title: ${error.message}", error.message!!.startsWith(expected))
        }
    }

    @Test
    fun shouldReadBooleansAndRefuseEveryOtherType() {
        assertTrue(args("flag", true).bool("flag"))
        assertFalse(args("flag", false).bool("flag"))
        assertRefused("a number", "args.flag must be a boolean") { args("flag", 1.0).bool("flag") }
        assertRefused("a string", "args.flag must be a boolean") { args("flag", "true").bool("flag") }
        assertRefused("null", "args.flag is missing") { args("flag", null).bool("flag") }
        assertRefused("missing", "args.flag is missing") { args().bool("flag") }
    }

    @Test
    fun shouldReadArraysOfObjectsByIndex() {
        val keys = JavaOnlyArray.of(JavaOnlyMap.of("keyId", 0.0), JavaOnlyMap.of("keyId", 1.0))
        assertEquals(listOf(0, 1), args("keys", keys).objects("keys").map { it.count("keyId") })
        assertRefused("not an array", "args.keys must be an array") { args("keys", 1.0).objects("keys") }
        assertRefused("an element that is not an object", "args.keys[1] must be an object") {
            args("keys", JavaOnlyArray.of(JavaOnlyMap.of("keyId", 0.0), "key")).objects("keys")
        }
        assertRefused("a bad field of an element", "args.keys[0].keyId must be a number") {
            args("keys", JavaOnlyArray.of(JavaOnlyMap.of("keyId", "0"))).objects("keys").first().count("keyId")
        }
        assertNull(args().optObj("contractBounds"))
        assertNull(args("contractBounds", null).optObj("contractBounds"))
    }

    @Test
    fun shouldReadUnsignedSixtyFourBitValuesWhole() {
        assertEquals(18_446_744_073_709_551_615uL, ShieldedMarshal.ulong("18446744073709551615", "amount"))
        assertEquals(0uL, ShieldedMarshal.ulong("0", "amount"))
        assertRefused("too large", "amount does not fit") { ShieldedMarshal.ulong("18446744073709551616", "amount") }
        assertRefused("a sign", "amount is not an unsigned decimal string") { ShieldedMarshal.ulong("-1", "amount") }
        assertRefused("empty", "amount is not an unsigned decimal string") { ShieldedMarshal.ulong("", "amount") }
        assertRefused("other digits", "amount is not an unsigned decimal string") {
            ShieldedMarshal.ulong("١", "amount")
        }
    }

    @Test
    fun shouldReadOnlyCanonicalUuids() {
        val text = "6f1c2b0e-8d3a-4b5c-9e7f-0a1b2c3d4e5f"
        assertEquals(UUID.fromString(text), ShieldedMarshal.uuid(text, "operationId"))
        assertEquals(UUID.fromString(text), ShieldedMarshal.uuid(text.uppercase(), "operationId"))
        for (bad in listOf("1-1-1-1-1", "6f1c2b0e8d3a4b5c9e7f0a1b2c3d4e5f", "", "6f1c2b0e-8d3a-4b5c-9e7f-0a1b2c3d4e5g")) {
            assertRefused(bad, "operationId must be a UUID in its canonical text form") {
                ShieldedMarshal.uuid(bad, "operationId")
            }
        }
    }

    @Test
    fun shouldNameEveryFeeKindAndSpendKindAsTheContractDoes() {
        val kinds = mapOf(
            "transfer" to ShieldedProver.FeeKind.TransferOrShield,
            "unshield" to ShieldedProver.FeeKind.Unshield,
            "withdrawal" to ShieldedProver.FeeKind.Withdrawal,
            "shieldFromIdentity" to ShieldedProver.FeeKind.ShieldFromIdentity,
            "identityTopUpFromPool" to ShieldedProver.FeeKind.IdentityTopUpFromPool,
            "tokenPurchaseFromPool" to ShieldedProver.FeeKind.TokenPurchaseFromPool,
        )
        kinds.forEach { (name, kind) -> assertEquals(kind, ShieldedMarshal.feeKind(name, "kind")) }
        assertEquals(ShieldedProver.FeeKind.entries.toSet(), kinds.values.toSet())
        assertRefused("unknown", "kind must be transfer") { ShieldedMarshal.feeKind("Transfer", "kind") }

        assertEquals(
            ShieldedTokenPoolSpendKind.ShieldedTransfer,
            ShieldedMarshal.tokenSpendKind("shieldedTransfer", "args.kind"),
        )
        assertEquals(ShieldedTokenPoolSpendKind.Unshield, ShieldedMarshal.tokenSpendKind("unshield", "args.kind"))
        assertRefused("unknown", "args.kind must be shieldedTransfer or unshield") {
            ShieldedMarshal.tokenSpendKind("transfer", "args.kind")
        }
    }

    @Test
    fun shouldRoundTripTheDrainStatesAndPreviewStatuses() {
        for (state in WalletDrainOutcome.State.entries) {
            assertEquals(state, ShieldedMarshal.drainState(ShieldedMarshal.drainStateName(state), "state"))
        }
        for (status in WalletDrainPreview.Status.entries) {
            val name = ShieldedMarshal.drainPreview(preview(status))["status"] as String
            assertEquals(status, ShieldedMarshal.drainPreviewStatus(name, "status"))
        }
        assertRefused("unknown state", "state must be notSent, pending or completed") {
            ShieldedMarshal.drainState("sent", "state")
        }
        assertRefused("unknown status", "status must be ready") {
            ShieldedMarshal.drainPreviewStatus("Ready", "status")
        }
    }

    @Test
    fun shouldReadAStatusReadOfEitherKind() {
        assertEquals(
            WalletDrainStatusRead.Reported(WalletDrainOutcome.State.Pending),
            ShieldedMarshal.drainStatusRead(args("kind", "reported", "state", "pending"), "args.read"),
        )
        assertEquals(WalletDrainStatusRead.Failed, ShieldedMarshal.drainStatusRead(args("kind", "failed"), "args.read"))
        assertRefused("a reported read without its state", "args.state is missing") {
            ShieldedMarshal.drainStatusRead(args("kind", "reported"), "args.read")
        }
        assertRefused("an unknown kind", "args.read.kind must be reported or failed") {
            ShieldedMarshal.drainStatusRead(args("kind", "ok"), "args.read")
        }
    }

    @Test
    fun shouldNameEveryRecoveryActionAndLockListing() {
        assertEquals(
            listOf("inProgress", "resume", "checkAgain"),
            WalletDrainRecoveryAction.entries.map(ShieldedMarshal::recoveryActionName),
        )
        assertEquals(
            listOf("unaffected", "hidden", "offered"),
            WalletDrainLockListing.entries.map(ShieldedMarshal::lockListingName),
        )
        assertEquals(
            listOf("available", "noShieldedPool", "configurationUnreadable"),
            ShieldedTokenPurchaseAvailability.entries.map(ShieldedMarshal::purchaseAvailability),
        )
    }

    @Test
    fun shouldBuildAnIdentityKeyWithItsBoundsAndLimits() {
        val contract = "cc".repeat(32)
        val key = ShieldedMarshal.identityPubkey(
            args(
                "keyId", 2.0, "keyType", 0.0, "purpose", 1.0, "securityLevel", 2.0,
                "publicKey", "02" + "11".repeat(32), "readOnly", true,
                "contractBounds", JavaOnlyMap.of("kind", "singleContractDocumentType", "contractId", contract,
                    "documentType", "contactRequest"),
                "totalBudget", "5000", "expiresAt", "1700000000000",
            ),
            "args.keys[0]",
        )
        assertEquals(2, key.keyId)
        assertEquals(KeyType.ECDSA_SECP256K1, key.keyType)
        assertEquals(KeyPurpose.ENCRYPTION, key.purpose)
        assertEquals(SecurityLevel.HIGH, key.securityLevel)
        assertArrayEquals(Marshal.bytes("02" + "11".repeat(32), "publicKey"), key.pubkeyBytes)
        assertTrue(key.readOnly)
        assertEquals(
            ContractBounds.SingleContractDocumentType(Marshal.bytes(contract, "contractId"), "contactRequest"),
            key.contractBounds,
        )
        assertEquals(5000L, key.totalBudget)
        assertEquals(1_700_000_000_000L, key.expiresAt)

        val plain = ShieldedMarshal.identityPubkey(
            args("keyId", 0.0, "keyType", 0.0, "purpose", 0.0, "securityLevel", 0.0, "publicKey", "02", "readOnly", false),
            "args.keys[0]",
        )
        assertNull(plain.contractBounds)
        assertNull(plain.totalBudget)
        assertNull(plain.expiresAt)
    }

    @Test
    fun shouldRefuseKeyNumbersAndBoundsTheKotlinSdkHasNoValueFor() {
        fun key(vararg extra: Any?) = args(
            "keyId", 0.0, "keyType", 0.0, "purpose", 0.0, "securityLevel", 0.0, "publicKey", "02", "readOnly", false,
            *extra,
        )
        assertRefused("key type", "args.keys[0].keyType is not a key type the Kotlin SDK has") {
            ShieldedMarshal.identityPubkey(key("keyType", 99.0), "args.keys[0]")
        }
        assertRefused("purpose", "args.keys[0].purpose is not a key purpose the Kotlin SDK has") {
            ShieldedMarshal.identityPubkey(key("purpose", 7.0), "args.keys[0]")
        }
        assertRefused("security level", "args.keys[0].securityLevel is not a security level the Kotlin SDK has") {
            ShieldedMarshal.identityPubkey(key("securityLevel", 4.0), "args.keys[0]")
        }
        assertRefused("bounds kind", "args.keys[0].contractBounds.kind must be singleContract") {
            ShieldedMarshal.identityPubkey(key("contractBounds", JavaOnlyMap.of("kind", "any")), "args.keys[0]")
        }
        assertEquals(
            ContractBounds.ContractGroup(Marshal.bytes("dd".repeat(32), "id")),
            ShieldedMarshal.contractBounds(args("kind", "contractGroup", "contractGroupId", "dd".repeat(32)), "b"),
        )
    }

    @Test
    fun shouldWriteARecoveryRecordWithItsMissingFieldsNull() {
        val activity = ByteArray(32) { 0xab.toByte() }
        val full = ShieldedMarshal.recoveryRecord(
            ShieldedIdentityDebitRecoveryRecord(
                1u, activity, ByteArray(32) { 1 }, 18_446_744_073_709_551_615uL, 100_000uL,
                ShieldedIdentityDebitRecoveryStatus.PARKED,
            ),
        )
        assertEquals(1.0, full["account"])
        assertEquals("ab".repeat(32), full["activityId"])
        assertEquals("01".repeat(32), full["identityId"])
        assertEquals("18446744073709551615", full["nonce"])
        assertEquals("100000", full["amount"])
        assertEquals("parked", full["status"])

        val unreadable = ShieldedMarshal.recoveryRecord(
            ShieldedIdentityDebitRecoveryRecord(0u, activity, null, null, null, ShieldedIdentityDebitRecoveryStatus.UNKNOWN),
        )
        assertNull(unreadable["identityId"])
        assertNull(unreadable["nonce"])
        assertNull(unreadable["amount"])
        assertEquals("unknown", unreadable["status"])
    }

    @Test
    fun shouldWriteATransferHoldWithEveryUnsignedValueWholeAndWhatIsNotReadNull() {
        val hold = ShieldedMarshal.transferHold(
            ShieldedTransferHold(
                listOf(
                    UnresolvedShieldedTransfer(
                        4_294_967_295u, ByteArray(32) { 0xab.toByte() }, ByteArray(43) { 0x0d },
                        18_446_744_073_709_551_615uL, 150_000_000uL, 9_223_372_036_854_775_808uL, 4_294_967_295u,
                    ),
                    UnresolvedShieldedTransfer(0u, ByteArray(32), null, null, null, null, 0u),
                ),
                unreadable = true,
            ),
        )
        assertEquals(
            mapOf(
                "transfers" to listOf(
                    mapOf(
                        "account" to 4_294_967_295.0,
                        "activityId" to "ab".repeat(32),
                        "recipient" to "0d".repeat(43),
                        "amount" to "18446744073709551615",
                        "fee" to "150000000",
                        "startedAtMs" to "9223372036854775808",
                        "rebroadcasts" to 4_294_967_295.0,
                    ),
                    // Each absent value is a key with null, as iOS sends it
                    mapOf(
                        "account" to 0.0,
                        "activityId" to "00".repeat(32),
                        "recipient" to null,
                        "amount" to null,
                        "fee" to null,
                        "startedAtMs" to null,
                        "rebroadcasts" to 0.0,
                    ),
                ),
                "unreadable" to true,
            ),
            hold,
        )
        assertEquals(
            mapOf("transfers" to emptyList<Any>(), "unreadable" to false),
            ShieldedMarshal.transferHold(ShieldedTransferHold(emptyList(), unreadable = false)),
        )
    }

    @Test
    fun shouldWriteAStoredAssetLockAsStored() {
        val lock = ShieldedMarshal.assetLock(
            AssetLockEntity(
                outPointHex = "ee".repeat(32) + ":1",
                walletId = ByteArray(32),
                transactionBytes = ByteArray(0),
                fundingTypeRaw = 5,
                identityIndexRaw = 0,
                accountIndexRaw = 2,
                amountDuffs = 100_000L,
                statusRaw = 3,
                operationId = ByteArray(16) { 7 },
                createdAt = Date(1_700_000_000_000L),
                updatedAt = Date(1_700_000_000_500L),
                shieldedRecipientRaw43 = ByteArray(43) { 0x0d },
            ),
        )
        assertEquals(
            mapOf(
                "outPoint" to "ee".repeat(32) + ":1",
                "status" to 3.0,
                "amountDuffs" to "100000",
                "account" to 2.0,
                "recipient" to "0d".repeat(43),
                "operationId" to "07".repeat(16),
                "createdAtMs" to "1700000000000",
                "updatedAtMs" to "1700000000500",
            ),
            lock,
        )
    }

    @Test
    fun shouldWriteADrainOutcomeWithItsOutpointAndError() {
        val error = DashSdkError.PlatformWallet.WalletOperation("drain not finished")
        val outcome = ShieldedMarshal.drainOutcome(
            WalletDrainOutcome(WalletDrainOutcome.State.Pending, WalletDrainOutpoint(ByteArray(32) { it.toByte() }, 0), error),
        )
        assertEquals("pending", outcome["state"])
        // `txidWire` in display order, as `shieldedAssetLocks` keys the same lock.
        assertEquals(mapOf("txid" to (31 downTo 0).joinToString("") { "%02x".format(it) }, "vout" to 0.0), outcome["outpoint"])
        assertEquals(ErrorInfo.of(error).toMap(), outcome["error"])
        assertEquals("wallet", (outcome["error"] as Map<*, *>)["domain"])

        val done = ShieldedMarshal.drainOutcome(WalletDrainOutcome(WalletDrainOutcome.State.Completed, null))
        assertEquals(mapOf("state" to "completed", "outpoint" to null, "error" to null), done)
    }

    /**
     * The drain's `...WithWaitResult` shape: the plain outcome unchanged beside its evidence,
     * `null` for a drain whose outcome carries an error, and `unreadable` (never a failed drain)
     * for evidence the module cannot convert.
     */
    @Test
    fun shouldWriteTheDrainOutcomeBesideItsEvidence() {
        val error = DashSdkError.PlatformWallet.WalletOperation("drain not finished")
        val failed = WalletDrainOutcome(WalletDrainOutcome.State.Pending, WalletDrainOutpoint(ByteArray(32) { 1 }, 2), error)
        assertEquals(
            mapOf("outcome" to ShieldedMarshal.drainOutcome(failed), "evidence" to null),
            ShieldedMarshal.drainWithEvidence(WalletDrainWithEvidence(failed, null)),
        )

        val done = WalletDrainOutcome(WalletDrainOutcome.State.Completed, WalletDrainOutpoint(ByteArray(32) { 3 }, 0))
        val proved = WalletWriteEvidenceResult.Available(
            WalletWriteEvidence(listOf(StepEvidence(WriteStep.ShieldFromAssetLock, StepWait.Absent(AbsentWait.EffectProvedByLaterRead)))),
        )
        assertEquals(
            mapOf(
                "outcome" to ShieldedMarshal.drainOutcome(done),
                "evidence" to mapOf(
                    "kind" to "available",
                    "steps" to listOf(
                        mapOf(
                            "step" to "shield_from_asset_lock",
                            "wait" to mapOf("kind" to "absent", "reason" to mapOf("type" to "effectProvedByLaterRead")),
                        ),
                    ),
                ),
            ),
            ShieldedMarshal.drainWithEvidence(WalletDrainWithEvidence(done, proved)),
        )
        assertEquals(
            mapOf("kind" to "notWritten"),
            ShieldedMarshal.drainWithEvidence(WalletDrainWithEvidence(done, WalletWriteEvidenceResult.NotWritten))["evidence"],
        )

        // A token id that is not base58 cannot convert: the evidence is unreadable, the outcome stands.
        val broken = WalletWriteEvidenceResult.Available(
            WalletWriteEvidence(
                listOf(
                    StepEvidence(
                        WriteStep.ShieldFromAssetLock,
                        StepWait.Waited(
                            WaitEvidence(
                                guarantee = ProofGuarantee.AffectedState,
                                executionProved = true,
                                ownerBalance = null,
                                metadata = BatchResponseMetadata(9u, 7u, 3u, 1_800_000_000_009uL, 16u, "dash-test-1"),
                                receipt = null,
                                stateBeforeBlock = StateBeforeBlockVerification.VerifiedEntries(
                                    listOf(StateEntry(StateKey.TokenPoolState("0OIl0OIl"), EntryState.Absent)),
                                    null,
                                    BatchResponseMetadata(8u, 7u, 3u, 1_800_000_000_008uL, 16u, "dash-test-1"),
                                ),
                            ),
                        ),
                    ),
                ),
            ),
        )
        val written = ShieldedMarshal.drainWithEvidence(WalletDrainWithEvidence(done, broken))
        assertEquals(ShieldedMarshal.drainOutcome(done), written["outcome"])
        assertEquals("unreadable", (written["evidence"] as Map<*, *>)["kind"])
    }

    @Test
    fun shouldWriteThePreviewAmountsUnsigned() {
        val written = ShieldedMarshal.drainPreview(
            WalletDrainPreview(
                candidateInputCount = 3,
                candidateBalanceDuffs = 250_000,
                poolFeeCredits = 5_000_000,
                estimatedL1FeeDuffs = null,
                estimatedRecipientCredits = -1L,
                status = WalletDrainPreview.Status.InputLimitMayBeExceeded,
                estimatedLockDuffs = 249_774,
            ),
        )
        assertEquals("inputLimitMayBeExceeded", written["status"])
        assertEquals("3", written["candidateInputCount"])
        assertEquals("250000", written["candidateBalanceDuffs"])
        assertEquals("5000000", written["poolFeeCredits"])
        assertNull(written["estimatedL1FeeDuffs"])
        assertEquals("18446744073709551615", written["estimatedRecipientCredits"])
        assertEquals("249774", written["estimatedLockDuffs"])
    }

    @Test
    fun shouldWriteTokenPoolBalancesAndPreviews() {
        val balance = ShieldedMarshal.tokenPoolBalance(
            ShieldedTokenPoolBalance(
                tokenId = ByteArray(32) { 0x0c },
                dataContractId = ByteArray(32) { 0x0a },
                tokenContractPosition = 1,
                accountIndex = 0,
                balance = 500uL,
                unspentNoteCount = 2u,
                reservedBalance = 18_446_744_073_709_551_615uL,
                scannedNoteCount = 1024uL,
                poolNoteCount = null,
                scannedHeight = 120_000uL,
                lastError = "lagging node",
            ),
        )
        assertEquals(
            mapOf(
                "tokenId" to "0c".repeat(32),
                "dataContractId" to "0a".repeat(32),
                "tokenPosition" to 1.0,
                "account" to 0.0,
                "balance" to "500",
                "unspentNoteCount" to 2.0,
                "reservedBalance" to "18446744073709551615",
                "scannedNoteCount" to "1024",
                "poolNoteCount" to null,
                "scannedHeight" to "120000",
                "lastError" to "lagging node",
            ),
            balance,
        )
        assertEquals(
            mapOf("tokenNotes" to 1.0, "feeNotes" to 2.0, "fee" to "7000000"),
            ShieldedMarshal.tokenSpendPreview(ShieldedTokenSpendPreview(1u, 2u, 7_000_000uL)),
        )
    }

    @Test
    fun shouldWriteTheSeedProgressEventWithUnsignedCounters() {
        assertEquals(
            mapOf(
                "type" to "shieldedSeedProgress",
                "managerId" to "manager-1",
                "walletId" to "00".repeat(32),
                "operationId" to null,
                "batchIndex" to "0",
                "batchesTotalEstimate" to "16",
                "poolNotesNow" to "18446744073709551615",
                "target" to "250",
            ),
            ShieldedMarshal.seedProgressEvent("manager-1", ByteArray(32), null, 0, 16, -1, 250),
        )
    }

    private fun preview(status: WalletDrainPreview.Status) = WalletDrainPreview(
        candidateInputCount = 0,
        candidateBalanceDuffs = 0,
        poolFeeCredits = 0,
        estimatedL1FeeDuffs = null,
        estimatedRecipientCredits = null,
        status = status,
    )
}
