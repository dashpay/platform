package org.dashfoundation.dashsdk.wallet

import java.io.File
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Source-scanning guard: every typed-destination method that moves funds,
 * every wallet write that hands out the evidence of its waits (identity
 * credits, tokens, documents, data contracts and the contract fee claim) and
 * its `...WithWaitResult` twin, every send and accept of a contact request of
 * DashPay's older types, and `Dashpay.sendPayment`, runs its blocking
 * JNI call through
 * `opReturningCompletedResult`, so a transfer, funding or payment that
 * completed natively after its caller was cancelled still hands its result
 * back instead of a `CancellationException`. Dropping it would hide a
 * completed payment, and a retry would move the funds again (a fresh nonce,
 * a second Core lock, or a second Core payment).
 *
 * The facades call native bridges unit tests cannot load, so the opener is
 * checked in the source, as [GateCoverageLintTest] checks the gate.
 * `IdentityCredits.transferToDestinations`,
 * `IdentityRegistration.registerFromAddressesAuto` and `Dashpay.sendPayment`
 * also have behavioural tests (`IdentityTransferToDestinationsTest`,
 * `NewIdentityKeysTest`, `DashpaySendPaymentCancellationTest`).
 */
class TypedPaymentCompletedResultLintTest {

    @Test
    fun everyTypedPaymentReturnsACompletedResultToACancelledCaller() {
        val root = findSdkMainSources()
        val violations = mutableListOf<String>()
        for ((path, names) in TYPED_PAYMENTS) {
            val src = File(root, path).readText()
            for (name in names) {
                // A member, or an extension with its receiver (`Tokens.setPriceTiers`).
                val header = Regex("""suspend fun (?:\w+\.)?$name\(""").find(src)
                if (header == null) {
                    violations += "$path: suspend fun $name not found"
                    continue
                }
                // Walk to the matching close paren of the parameter list.
                var depth = 1
                var i = header.range.last + 1
                while (depth > 0 && i < src.length) {
                    when (src[i]) {
                        '(' -> depth++
                        ')' -> depth--
                    }
                    i++
                }
                val opener = src.substring(i, minOf(i + 160, src.length))
                if (!COMPLETED_RESULT_OPENER.containsMatchIn(opener)) {
                    violations += "$path: suspend fun $name does not open with " +
                        "gate.opReturningCompletedResult"
                }
            }
        }
        assertTrue(
            "Typed payments that can hide a completed payment on cancellation:\n" +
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
        val COMPLETED_RESULT_OPENER =
            Regex("""^\s*:\s*[\w<>?, ]+\s*=\s*(?:gate|teardownGate)\.opReturningCompletedResult \{""")

        /** Source file (under the SDK root) to its fund-moving methods. */
        val TYPED_PAYMENTS = mapOf(
            "tokens/Dashpay.kt" to listOf(
                "sendPayment",
                "sendContactRequest",
                "sendContactRequestFromQr",
                "acceptContactRequest",
                "acceptIncomingRequest",
            ),
            "wallet/PlatformWalletManager.kt" to listOf(
                "sendPrivateContactRequest",
                "acceptPrivateContactRequest",
                "acceptContactRequestReplyingInKind",
            ),
            "credits/IdentityCredits.kt" to listOf(
                "transfer",
                "transferWithWaitResult",
                "transferToDestinations",
                "transferToDestinationsWithWaitResult",
                "withdraw",
                "withdrawWithWaitResult",
                "topUpIdentityFromAddresses",
                "topUpIdentityFromAddressesWithWaitResult",
                "topUpIdentityFromAccountAddresses",
                "topUpIdentityFromAccountAddressesWithWaitResult",
                "topUpFromCore",
                "topUpFromCoreWithWaitResult",
                "resumeTopUpWithExistingAssetLock",
                "resumeTopUpWithExistingAssetLockWithWaitResult",
                "reclaimInvitationAsTopUp",
                "reclaimInvitationAsTopUpWithWaitResult",
                "resumeTopUpToRecordedRecipient",
                "resumeTopUpToRecordedRecipientWithWaitResult",
            ),
            "identity/IdentityRegistration.kt" to listOf(
                "registerFromAddressesAuto",
                "registerFromAccountAddresses",
                "registerFromAccountAddressesWithWaitResult",
                "registerWithWalletFunding",
                "registerWithWalletFundingWithWaitResult",
                "resumeWithExistingAssetLock",
                "resumeWithExistingAssetLockWithWaitResult",
                "reclaimInvitationAsNewIdentity",
                "reclaimInvitationAsNewIdentityWithWaitResult",
            ),
            "tokens/Tokens.kt" to listOf(
                "mint",
                "mintWithWaitResult",
                "burn",
                "burnWithWaitResult",
                "transfer",
                "transferWithWaitResult",
                "freeze",
                "freezeWithWaitResult",
                "unfreeze",
                "unfreezeWithWaitResult",
                "destroyFrozenFunds",
                "destroyFrozenFundsWithWaitResult",
                "pause",
                "pauseWithWaitResult",
                "resume",
                "resumeWithWaitResult",
                "setPrice",
                "setPriceWithWaitResult",
                "purchase",
                "purchaseWithWaitResult",
                "claim",
                "claimWithWaitResult",
                "updateConfigTagged",
                "updateConfigTaggedWithWaitResult",
            ),
            "tokens/TokenPriceTiers.kt" to listOf("setPriceTiers", "setPriceTiersWithWaitResult"),
            "documents/DocumentTransactions.kt" to listOf(
                "purchase",
                "purchaseWithWaitResult",
                "setPrice",
                "setPriceWithWaitResult",
                "create",
                "createWithWaitResult",
                "replace",
                "replaceWithWaitResult",
                "delete",
                "deleteWithWaitResult",
                "eraseAndObserve",
                "eraseAndObserveWithWaitResult",
                "transfer",
                "transferWithWaitResult",
                "deleteByValues",
            ),
            "identity/DataContracts.kt" to listOf(
                "create",
                "createWithWaitResult",
                "update",
                "updateWithWaitResult",
            ),
            "wallet/ManagedPlatformWalletContractFeeClaims.kt" to listOf(
                "claimContractFees",
                "claimContractFeesWithWaitResult",
            ),
            "wallet/ManagedPlatformWallet.kt" to listOf(
                "fundFromAssetLockToDestinations",
                "resumeFundFromAssetLockToDestinations",
                "fundFromAssetLockExternalToDestinations",
                "resumeFundFromAssetLockExternalToDestinations",
                "resumeFundFromAssetLockToRecordedRecipients",
                "refundUnpayableExternalFunding",
                "transferCreditsToDestinations",
            ),
        )
    }
}
