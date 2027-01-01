package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.JavaOnlyMap
import org.dashfoundation.dashsdk.wallet.PendingOperation
import org.dashfoundation.dashsdk.wallet.PendingOperationKind
import org.dashfoundation.dashsdk.wallet.PendingOperationStatus
import org.dashfoundation.dashsdk.wallet.PendingOperationStoreStatus
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The wallet's pending operations as the plain shapes of `src/types.ts`, and
 * the arguments that give one up. `tests/pending-operations.test.ts` checks
 * that the iOS module writes the same names.
 */
class PendingOperationMarshalTest {

    private val identityId = ByteArray(32) { 0xBB.toByte() }

    private fun operation(
        kind: PendingOperationKind = PendingOperationKind.IdentityCreditWithdrawal(identityId),
        status: PendingOperationStatus = PendingOperationStatus.Dispatched,
        lastAttemptAt: Long? = 1_766_200_060,
        closedAt: Long? = null,
    ) = PendingOperation(
        id = ByteArray(16) { 0x0A },
        walletId = ByteArray(32) { 0xAA.toByte() },
        kind = kind,
        status = status,
        isOpen = true,
        outcomeApplied = false,
        isStalled = true,
        canAbandon = true,
        createdAtUnixSeconds = 1_766_200_000,
        lastAttemptAtUnixSeconds = lastAttemptAt,
        closedAtUnixSeconds = closedAt,
        rebroadcasts = 3,
    )

    private fun kindOf(kind: PendingOperationKind) = WalletResults.pendingOperation(operation(kind = kind))["kind"]

    private fun statusOf(status: PendingOperationStatus) =
        WalletResults.pendingOperation(operation(status = status))["status"]

    @Test
    fun shouldCopyEveryFieldOfAnOperation() {
        assertEquals(
            mapOf(
                "id" to "0a".repeat(16),
                "walletId" to "aa".repeat(32),
                "kind" to mapOf("kind" to "identityCreditWithdrawal", "identityId" to "bb".repeat(32)),
                "status" to mapOf("kind" to "dispatched"),
                "isOpen" to true,
                "outcomeApplied" to false,
                "isStalled" to true,
                "canAbandon" to true,
                "createdAtUnixSeconds" to "1766200000",
                "lastAttemptAtUnixSeconds" to "1766200060",
                "closedAtUnixSeconds" to null,
                "rebroadcasts" to 3.0,
            ),
            WalletResults.pendingOperation(operation()),
        )
    }

    @Test
    fun shouldSendATimeThatIsNotSetAsNull() {
        val closed = WalletResults.pendingOperation(operation(lastAttemptAt = null, closedAt = 7))
        assertTrue(closed.containsKey("lastAttemptAtUnixSeconds"))
        assertEquals(null, closed["lastAttemptAtUnixSeconds"])
        assertEquals("7", closed["closedAtUnixSeconds"])
    }

    @Test
    fun shouldPassOnEveryKindWithItsIdentities() {
        val identity = "bb".repeat(32)
        assertEquals(
            mapOf("kind" to "identityTopUpFromAddresses", "identityId" to identity),
            kindOf(PendingOperationKind.IdentityTopUpFromAddresses(identityId)),
        )
        assertEquals(
            mapOf("kind" to "identityCreditTransfer", "identityId" to identity, "recipientId" to "cc".repeat(32)),
            kindOf(PendingOperationKind.IdentityCreditTransfer(identityId, ByteArray(32) { 0xCC.toByte() })),
        )
        assertEquals(
            mapOf("kind" to "identityCreditTransferToAddresses", "identityId" to identity),
            kindOf(PendingOperationKind.IdentityCreditTransferToAddresses(identityId)),
        )
        assertEquals(mapOf("kind" to "platformAddressTransfer"), kindOf(PendingOperationKind.PlatformAddressTransfer))
        assertEquals(
            mapOf("kind" to "platformAddressWithdrawal"),
            kindOf(PendingOperationKind.PlatformAddressWithdrawal),
        )
        assertEquals(mapOf("kind" to "shieldFromAddresses"), kindOf(PendingOperationKind.ShieldFromAddresses))
        assertEquals(
            mapOf("kind" to "shieldFromIdentity", "identityId" to identity),
            kindOf(PendingOperationKind.ShieldFromIdentity(identityId)),
        )
    }

    @Test
    fun shouldPassOnAKindTheSdkHasNoCaseForWithItsTag() {
        assertEquals(mapOf("kind" to "unknown", "tag" to 3.0), kindOf(PendingOperationKind.Unknown(3)))
    }

    @Test
    fun shouldPassOnEveryStatusWithItsFields() {
        assertEquals(mapOf("kind" to "recorded"), statusOf(PendingOperationStatus.Recorded))
        assertEquals(mapOf("kind" to "landed", "height" to "1234"), statusOf(PendingOperationStatus.Landed(1234)))
        assertEquals(
            mapOf("kind" to "failedPaid", "height" to "1234", "code" to 40001.0),
            statusOf(PendingOperationStatus.FailedPaid(1234, 40001)),
        )
        assertEquals(mapOf("kind" to "cannotLand"), statusOf(PendingOperationStatus.CannotLand))
        // A u64 above Long.MAX_VALUE crosses JNI as a negative Long.
        assertEquals(
            mapOf("kind" to "unattributed", "height" to "18446744073709551615"),
            statusOf(PendingOperationStatus.Unattributed(-1)),
        )
        assertEquals(mapOf("kind" to "abandoned"), statusOf(PendingOperationStatus.Abandoned))
        assertEquals(mapOf("kind" to "unreadable"), statusOf(PendingOperationStatus.Unreadable))
        assertEquals(mapOf("kind" to "unknown", "raw" to 8.0), statusOf(PendingOperationStatus.Unknown(8)))
    }

    @Test
    fun shouldNameTheStore() {
        assertEquals(
            listOf("inMemory", "file", "database"),
            PendingOperationStoreStatus.entries.map(WalletResults::pendingOperationStoreStatus),
        )
    }

    @Test
    fun shouldSendAResolvedOperationAsAnEventThatHoldsTheListsRow() {
        val closed = operation(status = PendingOperationStatus.Landed(9), closedAt = 10)
        assertEquals(
            mapOf(
                "type" to "pendingOperationResolved",
                "managerId" to "manager-1",
                "operation" to WalletResults.pendingOperation(closed),
            ),
            Events.pendingOperationResolved("manager-1", closed),
        )
    }

    @Test
    fun shouldPassTheAcknowledgementOnAsGiven() {
        for (acknowledged in listOf(true, false)) {
            val read = WalletArgs.abandonPendingOperation(
                JavaOnlyMap.of("operationId", "0A".repeat(16), "acknowledgePossibleExecution", acknowledged),
            )
            assertArrayEquals(ByteArray(16) { 0x0A }, read.operationId)
            assertEquals(acknowledged, read.acknowledged)
        }
    }

    /** There is no default: a missing acknowledgement never becomes one. */
    @Test
    fun shouldRefuseAbandonArgumentsThatAreMissingOrOfAnotherType() {
        val id = "0a".repeat(16)
        assertRefused("args is missing", null)
        assertRefused("args.operationId is missing", JavaOnlyMap.of("acknowledgePossibleExecution", true))
        assertRefused(
            "args.operationId must be 16 bytes, got 32",
            JavaOnlyMap.of("operationId", "0a".repeat(32), "acknowledgePossibleExecution", true),
        )
        assertRefused("args.acknowledgePossibleExecution is missing", JavaOnlyMap.of("operationId", id))
        assertRefused(
            "args.acknowledgePossibleExecution must be a boolean",
            JavaOnlyMap.of("operationId", id, "acknowledgePossibleExecution", "true"),
        )
    }

    private fun assertRefused(message: String, args: JavaOnlyMap?) {
        val error = assertThrows(BridgeException::class.java) { WalletArgs.abandonPendingOperation(args) }
        assertEquals(message, error.message)
    }
}
