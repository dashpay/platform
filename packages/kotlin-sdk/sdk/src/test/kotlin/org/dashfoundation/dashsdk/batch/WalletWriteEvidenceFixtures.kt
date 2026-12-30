package org.dashfoundation.dashsdk.batch

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue

/**
 * Stand-ins for a wallet write's evidence as its native call hands it back, for the tests of
 * the `...WithWaitResult` forms. JVM tests never load the native library.
 */
internal object WalletWriteEvidenceFixtures {
    /** One step that executed with no wait of this call, as Rust writes it. */
    const val PROVED_LATER: String =
        """{"steps":[{"step":"identity_top_up","wait_result":null,""" +
            """"absent":{"type":"proved_by_later_read","tag":1}}]}"""

    /** [PROVED_LATER] read. */
    val provedLater = WalletWriteEvidenceResult.Available(
        WalletWriteEvidence(
            listOf(StepEvidence(WriteStep.IdentityTopUp, StepWait.Absent(AbsentWait.ProvedByLaterRead))),
        ),
    )

    /** What a stand-in hands back, and what the method must make of it. */
    class Case(val text: String?, val expect: (WalletWriteEvidenceResult) -> Unit)

    /** Evidence written, none written (a bug Rust logs), and text that is not the object. */
    val cases: List<Case> = listOf(
        Case(PROVED_LATER) { assertEquals(provedLater, it) },
        Case(null) { assertEquals(WalletWriteEvidenceResult.NotWritten, it) },
        Case("""{"steps":[{"step":"identity_top_up","wait_result":null}]}""") {
            assertTrue("$it", it is WalletWriteEvidenceResult.Unreadable)
        },
    )

    /** What a stand-in native call was handed, and the text it puts into the slot. */
    class Slot(private val text: String?) {
        val seen = mutableListOf<Array<String?>?>()

        fun fill(out: Array<String?>?) {
            seen += out
            out?.set(0, text)
        }

        /** The plain form passed no slot, the evidence form one of one element. */
        fun assertPlainThenAsked() {
            assertEquals(2, seen.size)
            assertNull("the plain form asks for no evidence", seen[0])
            assertEquals(1, seen[1]?.size)
        }
    }

    /** What a stand-in for a write that returns nothing was asked, and the text it returns. */
    class Flag(private val text: String?) {
        val seen = mutableListOf<Boolean>()

        fun answer(wanted: Boolean): String? {
            seen += wanted
            return if (wanted) text else null
        }

        fun assertPlainThenAsked() {
            assertEquals(listOf(false, true), seen)
        }
    }
}
