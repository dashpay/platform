package org.dashfoundation.dashsdk.wallet

import java.io.File
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Source-scanning guard: every write listed here calls JNI exports that a native library built
 * without shielded support does not have, so its first statement is [requireShieldedLibrary],
 * which refuses that library with `DashSdkError.InvalidState` before anything else runs. Without
 * it the call would throw the JVM's `UnsatisfiedLinkError`, which `mapNativeErrors` does not
 * turn into an SDK error. The manager's writes cannot run on the JVM, so the check is read from
 * the source, as [TypedPaymentCompletedResultLintTest] reads the gate; the shared bodies of the
 * DashPay writes paid from the pool are also driven in `ShieldedDashPayWritesWaitResultTest`.
 */
class ShieldedLibraryCheckLintTest {

    @Test
    fun `every shielded write refuses a library without shielded support first`() {
        val root = findSdkMainSources()
        val violations = mutableListOf<String>()
        for ((path, names) in CHECKED) {
            val src = File(root, path).readText()
            for (name in names) {
                val headers = Regex("""fun (?:\w+\.)?$name\(""").findAll(src).toList()
                if (headers.isEmpty()) {
                    violations += "$path: fun $name not found"
                    continue
                }
                for (header in headers) {
                    // Walk to the matching close paren of the parameter list, then to the body's
                    // (or the gate's) opening brace: its first statement is the check.
                    var depth = 1
                    var i = header.range.last + 1
                    while (depth > 0 && i < src.length) {
                        when (src[i]) {
                            '(' -> depth++
                            ')' -> depth--
                        }
                        i++
                    }
                    val open = src.indexOf("{\n", i)
                    val first = src.substring(open + 2).lineSequence().firstOrNull { it.isNotBlank() }?.trim()
                    if (first == null || !first.startsWith("requireShieldedLibrary(")) {
                        val line = src.substring(0, header.range.first).count { it == '\n' } + 1
                        violations += "$path:$line: fun $name opens with `$first`"
                    }
                }
            }
        }
        assertTrue(
            "Shielded writes that do not refuse a library without shielded support first:\n" +
                violations.joinToString("\n"),
            violations.isEmpty(),
        )
    }

    private fun findSdkMainSources(): File {
        var dir: File? = File(System.getProperty("user.dir") ?: ".")
        while (dir != null) {
            for (candidate in listOf(
                File(dir, "src/main/kotlin/org/dashfoundation/dashsdk"),
                File(dir, "sdk/src/main/kotlin/org/dashfoundation/dashsdk"),
                File(dir, "packages/kotlin-sdk/sdk/src/main/kotlin/org/dashfoundation/dashsdk"),
            )) {
                if (candidate.isDirectory) return candidate
            }
            dir = dir.parentFile
        }
        error("could not locate the SDK main source set from ${System.getProperty("user.dir")}")
    }

    private companion object {
        /** Source file (under the SDK root) to its writes that need shielded support; every overload is held to it. */
        val CHECKED = mapOf(
            "wallet/PlatformWalletManager.kt" to listOf(
                "shieldedTransfer",
                "shieldedTransferWithWaitResult",
                "shieldedUnshield",
                "shieldedUnshieldWithWaitResult",
                "shieldedWithdraw",
                "shieldedWithdrawWithWaitResult",
                "shieldedIdentityTopUpFromPool",
                "shieldedIdentityTopUpFromPoolWithWaitResult",
                "sendShieldedTip",
                "sendShieldedTipWithWaitResult",
                "shieldedShieldFromIdentity",
                "shieldedShieldFromIdentityWithWaitResult",
                "shieldedShieldFromIdentityToRecipient",
                "shieldedIdentityCreateFromPool",
                "shieldedIdentityCreateFromPoolWithWaitResult",
                "shieldedShield",
                "shieldedShieldToRecipient",
                "shieldedTokenPurchaseFromPool",
                "shieldedTokenPurchaseFromPoolWithWaitResult",
                "shieldedTokenTransfer",
                "shieldedTokenTransferWithWaitResult",
                "shieldedTokenUnshield",
                "shieldedTokenUnshieldWithWaitResult",
                "shieldedFundFromAssetLock",
                "shieldedFundFromAssetLockWithWaitResult",
                "shieldedResumeFundFromAssetLock",
                "shieldedResumeFundFromAssetLockWithWaitResult",
                "seedShieldedPoolNotes",
                "seedShieldedPoolNotesWithWaitResult",
                "shieldedFundFromCoinJoinDrain",
            ),
            // The DashPay writes paid from the shielded pool check in their shared bodies, which
            // their plain and evidence forms both run.
            "wallet/ShieldedDashPayWrites.kt" to listOf(
                "privateContactRequestSend",
                "privateContactRequestAccept",
                "privateDocumentEntryCreate",
            ),
            "wallet/PlatformWalletManagerKeyExchangeContactRequests.kt" to listOf(
                "keyExchangeContactRequestSend",
                "keyExchangeContactRequestSendFromCode",
                "keyExchangeContactRequestAccept",
            ),
        )
    }
}
