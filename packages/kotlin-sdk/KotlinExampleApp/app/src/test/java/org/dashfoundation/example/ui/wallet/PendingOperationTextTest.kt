package org.dashfoundation.example.ui.wallet

import org.dashfoundation.dashsdk.wallet.PendingOperation
import org.dashfoundation.dashsdk.wallet.PendingOperationKind
import org.dashfoundation.dashsdk.wallet.PendingOperationStatus
import org.dashfoundation.dashsdk.wallet.PendingOperationStoreStatus
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The wording of [PendingOperationsScreen] and of the Delete Wallet confirmation. The
 * delete-message cases are those of Swift's `DeleteWalletMessageTests`.
 */
class PendingOperationTextTest {

    @Test
    fun shouldSayWhereTheStoreKeepsTheOperations() {
        assertEquals(
            "Kept in memory; a restart forgets them",
            PendingOperationText.storeLabel(PendingOperationStoreStatus.IN_MEMORY),
        )
        assertEquals(
            "Kept on this device; a restart resumes them",
            PendingOperationText.storeLabel(PendingOperationStoreStatus.DATABASE),
        )
        assertEquals(
            "Kept on this device; a restart resumes them",
            PendingOperationText.storeLabel(PendingOperationStoreStatus.FILE),
        )
        assertEquals("Reading…", PendingOperationText.storeLabel(null))
    }

    @Test
    fun shouldNameEachKindWithTheStartOfItsIdentityInBase58() {
        // 32 zero bytes are 32 ones in Base58.
        val identity = ByteArray(32)
        assertEquals(
            "Identity top-up from addresses → 11111111…",
            PendingOperationText.kindLabel(PendingOperationKind.IdentityTopUpFromAddresses(identity)),
        )
        assertEquals(
            "Identity credit withdrawal ← 11111111…",
            PendingOperationText.kindLabel(PendingOperationKind.IdentityCreditWithdrawal(identity)),
        )
        // 32 bytes of 0x02 start with "8qbHbw2B" in Base58.
        assertEquals(
            "Identity credit transfer → 8qbHbw2B… (from 11111111…)",
            PendingOperationText.kindLabel(
                PendingOperationKind.IdentityCreditTransfer(identity, recipientId = ByteArray(32) { 2 }),
            ),
        )
        assertEquals(
            "Identity credit transfer to Platform address ← 11111111…",
            PendingOperationText.kindLabel(PendingOperationKind.IdentityCreditTransferToAddresses(identity)),
        )
        assertEquals(
            "Shield from identity ← 11111111…",
            PendingOperationText.kindLabel(PendingOperationKind.ShieldFromIdentity(identity)),
        )
        assertEquals(
            "Platform address transfer",
            PendingOperationText.kindLabel(PendingOperationKind.PlatformAddressTransfer),
        )
        assertEquals(
            "Platform address withdrawal to Core",
            PendingOperationText.kindLabel(PendingOperationKind.PlatformAddressWithdrawal),
        )
        assertEquals(
            "Shield from Platform addresses",
            PendingOperationText.kindLabel(PendingOperationKind.ShieldFromAddresses),
        )
        assertEquals(
            "Unknown operation (kind 9)",
            PendingOperationText.kindLabel(PendingOperationKind.Unknown(9)),
        )
    }

    @Test
    fun shouldWordEveryStatus() {
        fun label(status: PendingOperationStatus, stalled: Boolean = false) =
            PendingOperationText.statusLabel(operation(status = status, isStalled = stalled))

        assertEquals("Signing", label(PendingOperationStatus.Recorded))
        assertEquals("Sent, outcome unknown", label(PendingOperationStatus.Dispatched))
        assertEquals("Sent, outcome unknown (stalled)", label(PendingOperationStatus.Dispatched, stalled = true))
        assertEquals("Executed by block 1234", label(PendingOperationStatus.Landed(1234)))
        assertEquals("Failed (code 40001) at block 1234", label(PendingOperationStatus.FailedPaid(1234, 40001)))
        assertEquals("Did not execute", label(PendingOperationStatus.CannotLand))
        assertEquals("Inputs used by block 77", label(PendingOperationStatus.Unattributed(77)))
        assertEquals("Stopped by you", label(PendingOperationStatus.Abandoned))
        assertEquals("Unreadable by this version", label(PendingOperationStatus.Unreadable))
        assertEquals("Unknown status (8)", label(PendingOperationStatus.Unknown(8)))
    }

    @Test
    fun shouldSayWhatTheWalletIsDoingAboutAnOpenOperation() {
        assertEquals(
            "Sent again 3 time(s); the wallet keeps looking for its outcome.",
            PendingOperationText.openNote(operation(rebroadcasts = 3)),
        )
        assertEquals(
            "The wallet stopped sending it again and still looks for its outcome.",
            PendingOperationText.openNote(operation(isStalled = true)),
        )
    }

    @Test
    fun shouldNotSayTheWalletIsLookingForAnOperationItCannotRead() {
        for (status in listOf(PendingOperationStatus.Unreadable, PendingOperationStatus.Unknown(8))) {
            // Stalled or not, the note does not claim the wallet looks for it.
            for (stalled in listOf(false, true)) {
                val note = PendingOperationText.openNote(operation(status = status, isStalled = stalled))
                assertFalse(note, note.contains("looks for its outcome"))
                assertFalse(note, note.contains("keeps looking"))
                assertTrue(note, note.contains("may have executed or may still execute"))
            }
        }
    }

    @Test
    fun shouldSayThatStoppingIsNotACancel() {
        val warning = PendingOperationText.ABANDON_WARNING
        assertTrue(warning.startsWith("This is not a cancel."))
        assertTrue(warning.contains("the addresses or the identity it spends from"))
        assertTrue(warning.contains("you would pay twice"))
        assertTrue(warning.endsWith("Check the balance before you send again."))
    }

    @Test
    fun shouldNotMentionPendingOperationsWhenDeletingAWalletWithNone() {
        val message = PendingOperationText.deleteWalletMessage(0)
        assertTrue(message.contains("cannot be undone"))
        assertFalse(message.contains("pending operation"))
    }

    @Test
    fun shouldSayThatDeletingAWalletOnlyRemovesTheRecordsOfItsOpenOperations() {
        for (count in listOf(1, 3)) {
            val message = PendingOperationText.deleteWalletMessage(count)
            assertTrue(message.contains("cannot be undone"))
            assertTrue(message, message.contains("$count pending operation"))
            assertTrue(message.contains("may already have executed or may still execute"))
            assertTrue(message.contains("only removes the records"))
        }
        assertTrue(PendingOperationText.deleteWalletMessage(1).contains("1 pending operation whose"))
        assertTrue(PendingOperationText.deleteWalletMessage(3).contains("3 pending operations whose"))
    }

    @Test
    fun shouldKeepTheWarningWhenThePendingOperationsCouldNotBeRead() {
        val message = PendingOperationText.deleteWalletMessage(null)
        assertTrue(message.contains("cannot be undone"))
        assertTrue(message.contains("could not be read"))
        assertTrue(message.contains("may already have executed or may still execute"))
    }
}

/** An open top-up that was sent, changed by the arguments. */
internal fun operation(
    id: Byte = 0x0a,
    kind: PendingOperationKind = PendingOperationKind.IdentityTopUpFromAddresses(ByteArray(32) { 2 }),
    status: PendingOperationStatus = PendingOperationStatus.Dispatched,
    isOpen: Boolean = true,
    isStalled: Boolean = false,
    canAbandon: Boolean = false,
    rebroadcasts: Long = 0,
) = PendingOperation(
    id = ByteArray(16) { id },
    walletId = ByteArray(32) { 1 },
    kind = kind,
    status = status,
    isOpen = isOpen,
    outcomeApplied = false,
    isStalled = isStalled,
    canAbandon = canAbandon,
    createdAtUnixSeconds = 1_700_000_000,
    lastAttemptAtUnixSeconds = null,
    closedAtUnixSeconds = null,
    rebroadcasts = rebroadcasts,
)
