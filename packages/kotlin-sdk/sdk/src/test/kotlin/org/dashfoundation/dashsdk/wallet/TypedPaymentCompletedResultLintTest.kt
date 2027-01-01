package org.dashfoundation.dashsdk.wallet

import java.io.File
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Source-scanning guard: every typed-destination method that moves funds,
 * every wallet write that hands out the evidence of its waits (identity
 * credits, tokens, documents, data contracts, the contract fee claim, identity
 * key updates, DPNS registration, marketplace and give-up, proposals, contract
 * moderation, masternode votes and withdrawals, fee shares, the Platform address
 * writes, the shielded spends and shields, the writes of a token's shielded pool
 * and the shielded writes that hold an asset lock, the DashPay writes that
 * publish a document or claim an invitation, the DashPay writes paid from the shielded pool)
 * and its `...WithWaitResult` twin,
 * every send and accept of a contact request of DashPay's older types, the
 * payments without a twin (the Core sends, the older fixed-row address fundings
 * and transfers, an invitation, the shields without P2PQKH inputs) and
 * `Dashpay.sendPayment`, runs its blocking
 * JNI call through
 * `opReturningCompletedResult`, so a transfer, funding or payment that
 * completed natively after its caller was cancelled still hands its result
 * back instead of a `CancellationException`. Dropping it would hide a
 * completed payment, and a retry would move the funds again (a fresh nonce,
 * a second Core lock, or a second Core payment).
 *
 * The facades call native bridges unit tests cannot load, so the opener is
 * checked in the source, as [GateCoverageLintTest] checks the gate. A method
 * opens with it either as its expression body (`= gate.opReturningCompletedResult {`)
 * or, in a block body that checks its arguments first, as its first gate call
 * (`return gate.opReturningCompletedResult {`); the manager's methods use
 * `teardownGate`.
 * `IdentityCredits.transferToDestinations`,
 * `IdentityRegistration.registerFromAddressesAuto` and `Dashpay.sendPayment`
 * also have behavioural tests (`IdentityTransferToDestinationsTest`,
 * `NewIdentityKeysTest`, `DashpaySendPaymentCancellationTest`), and so do four
 * of the payments without a twin (`PaymentsWithoutTwinCancellationTest`).
 */
class TypedPaymentCompletedResultLintTest {

    @Test
    fun everyTypedPaymentReturnsACompletedResultToACancelledCaller() {
        val root = findSdkMainSources()
        val violations = mutableListOf<String>()
        for ((path, names) in TYPED_PAYMENTS) {
            val src = File(root, path).readText()
            for (name in names) {
                // A member, or an extension with its receiver (`Tokens.setPriceTiers`). Every
                // overload of the name is held to it (`withdrawWithP2pqkh` has four).
                val headers = Regex("""suspend fun (?:\w+\.)?$name\(""").findAll(src).toList()
                if (headers.isEmpty()) {
                    violations += "$path: suspend fun $name not found"
                    continue
                }
                for (header in headers) {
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
                    val rest = src.substring(i)
                    if (!COMPLETED_RESULT_OPENER.containsMatchIn(rest.take(160)) && !blockBodyOpensCompletedResult(rest)) {
                        val line = src.substring(0, header.range.first).count { it == '\n' } + 1
                        violations += "$path:$line: suspend fun $name does not open with " +
                            "gate.opReturningCompletedResult"
                    }
                }
            }
        }
        assertTrue(
            "Typed payments that can hide a completed payment on cancellation:\n" +
                violations.joinToString("\n"),
            violations.isEmpty(),
        )
    }

    /**
     * Whether a block body ([rest] starts right after the parameter list) makes its first gate
     * call a `opReturningCompletedResult` whose result the method returns (or, for a write that
     * returns nothing, runs as a statement).
     */
    private fun blockBodyOpensCompletedResult(rest: String): Boolean {
        if (!BLOCK_BODY_OPENER.containsMatchIn(rest.take(160))) return false
        val end = NEXT_DECLARATION.find(rest)?.range?.first ?: rest.length
        val body = rest.substring(0, end)
        val firstGate = GATE_CALL.find(body) ?: return false
        val lineStart = body.lastIndexOf('\n', firstGate.range.first) + 1
        val lineEnd = body.indexOf('\n', firstGate.range.first).let { if (it < 0) body.length else it }
        return COMPLETED_RESULT_STATEMENT.matches(body.substring(lineStart, lineEnd))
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
            Regex("""^\s*:\s*[\w<>?,. ]+\s*=\s*(?:gate|teardownGate)\.opReturningCompletedResult \{""")

        /** A block body: an optional return type, then `{`. */
        val BLOCK_BODY_OPENER = Regex("""^\s*(?::\s*[\w<>?,. ]+\s*)?\{""")

        /** Any call into a teardown gate. */
        val GATE_CALL = Regex("""\b(?:gate|teardownGate)\.op\w*\b""")

        /** The line of a block body's first gate call, when it returns a completed result. */
        val COMPLETED_RESULT_STATEMENT =
            Regex("""^\s*(?:return\s+)?(?:gate|teardownGate)\.opReturningCompletedResult \{\s*$""")

        /** Where the next declaration of a file or a class starts: the end of a method's body. */
        val NEXT_DECLARATION =
            Regex("""\n {0,4}(?:/\*\*|@\w|(?:(?:internal|private|public|override) )*(?:suspend )?fun |\})""")

        /** Source file (under the SDK root) to its fund-moving methods. */
        val TYPED_PAYMENTS = mapOf(
            "tokens/Dashpay.kt" to listOf(
                "sendPayment",
                "createInvitation",
                "sendContactRequest",
                "sendContactRequestWithWaitResult",
                "sendContactRequestFromQr",
                "sendContactRequestFromQrWithWaitResult",
                "acceptContactRequest",
                "acceptContactRequestWithWaitResult",
                "acceptIncomingRequest",
                "acceptIncomingRequestWithWaitResult",
                "setContactInfo",
                "setContactInfoWithWaitResult",
                "createOrUpdateProfile",
                "createOrUpdateProfileWithWaitResult",
            ),
            "wallet/PlatformWalletManager.kt" to listOf(
                "sendPrivateContactRequest",
                "sendPrivateContactRequestWithWaitResult",
                "acceptPrivateContactRequest",
                "acceptPrivateContactRequestWithWaitResult",
                "acceptContactRequestReplyingInKind",
                "shieldedTransfer",
                "shieldedTransferWithWaitResult",
                "shieldedUnshield",
                "shieldedUnshieldWithWaitResult",
                "shieldedIdentityTopUpFromPool",
                "shieldedIdentityTopUpFromPoolWithWaitResult",
                "shieldedWithdraw",
                "shieldedWithdrawWithWaitResult",
                "sendShieldedTip",
                "sendShieldedTipWithWaitResult",
                "shieldedShieldFromIdentity",
                "shieldedShieldFromIdentityWithWaitResult",
                "shieldedIdentityCreateFromPool",
                "shieldedIdentityCreateFromPoolWithWaitResult",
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
                "shieldedFundFromCoinJoinDrain",
                "shieldedShield",
                "seedShieldedPoolNotes",
                "seedShieldedPoolNotesWithWaitResult",
            ),
            "wallet/PlatformWalletManagerShieldedTokenIdentity.kt" to listOf(
                "shieldedTokenTransferFromIdentity",
                "shieldedTokenTransferFromIdentityWithWaitResult",
                "shieldedTokenUnshieldFromIdentity",
                "shieldedTokenUnshieldFromIdentityWithWaitResult",
                "shieldedTokenBurnFromPoolFromIdentity",
                "shieldedTokenBurnFromPoolFromIdentityWithWaitResult",
                "shieldedTokenShieldFromIdentity",
                "shieldedTokenShieldFromIdentityWithWaitResult",
                "shieldedTokenPurchaseToPoolFromIdentity",
                "shieldedTokenPurchaseToPoolFromIdentityWithWaitResult",
                "shieldedTokenMintToPoolFromIdentity",
                "shieldedTokenMintToPoolFromIdentityWithWaitResult",
            ),
            // `shieldedFundFromWalletDrain` and its twin both run this one body, which opens the
            // gate; they add only the evidence slot and never throw for a failed drain.
            "wallet/PlatformWalletManagerWalletDrain.kt" to listOf("walletDrain"),
            "wallet/PlatformWalletManagerKeyExchangeContactRequests.kt" to listOf(
                "sendKeyExchangeContactRequest",
                "sendKeyExchangeContactRequestWithWaitResult",
                "sendKeyExchangeContactRequestFromCode",
                "sendKeyExchangeContactRequestFromCodeWithWaitResult",
                "acceptContactRequestThroughKeyExchange",
                "acceptContactRequestThroughKeyExchangeWithWaitResult",
            ),
            "wallet/PlatformWalletManagerPrivateDocuments.kt" to listOf(
                "createPrivateDocumentEntry",
                "createPrivateDocumentEntryWithWaitResult",
            ),
            "credits/IdentityCredits.kt" to listOf(
                "transfer",
                "transferWithWaitResult",
                "transferToAddresses",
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
                "registerFromAddresses",
                "registerFromAddressesAuto",
                "registerFromAccountAddresses",
                "registerFromAccountAddressesWithWaitResult",
                "registerWithWalletFunding",
                "registerWithWalletFundingWithWaitResult",
                "resumeWithExistingAssetLock",
                "resumeWithExistingAssetLockWithWaitResult",
                "reclaimInvitationAsNewIdentity",
                "reclaimInvitationAsNewIdentityWithWaitResult",
                "registerDpnsName",
                "registerDpnsNameWithWaitResult",
                "claimInvitation",
                "claimInvitationWithWaitResult",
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
            "wallet/ManagedPlatformWalletContractFeeShares.kt" to listOf(
                "transferFeeShares",
                "transferFeeSharesWithWaitResult",
                "offerFeeShares",
                "offerFeeSharesWithWaitResult",
                "withdrawFeeShareOffer",
                "withdrawFeeShareOfferWithWaitResult",
                "purchaseFeeShares",
                "purchaseFeeSharesWithWaitResult",
            ),
            "wallet/ManagedPlatformWalletContractModeration.kt" to listOf(
                "moderateContractUser",
                "moderateContractUserWithWaitResult",
                "deleteContractDocument",
                "deleteContractDocumentWithWaitResult",
                "restoreContractDocument",
                "restoreContractDocumentWithWaitResult",
                "changeContractDocumentFields",
                "changeContractDocumentFieldsWithWaitResult",
                "proposeSettledContractDocumentDeletion",
                "proposeSettledContractDocumentDeletionWithWaitResult",
                "approveContractTeamAction",
                "approveContractTeamActionWithWaitResult",
            ),
            "voting/DecisionProposals.kt" to listOf(
                "create",
                "createWithWaitResult",
                "edit",
                "editWithWaitResult",
            ),
            "voting/MultipleChoiceProposals.kt" to listOf(
                "create",
                "createWithWaitResult",
                "edit",
                "editWithWaitResult",
                "enterChoice",
                "enterChoiceWithWaitResult",
            ),
            "dpns/DpnsMarketplace.kt" to listOf(
                "setPrice",
                "setPriceWithWaitResult",
                "delist",
                "delistWithWaitResult",
                "transfer",
                "transferWithWaitResult",
                "purchase",
                "purchaseWithWaitResult",
                "giveUpName",
                "giveUpNameWithWaitResult",
            ),
            "identity/IdentityUpdates.kt" to listOf(
                "update",
                "updateWithWaitResult",
                "updateKeyLimits",
                "updateKeyLimitsAsReviewed",
                "updateKeyLimitsAsReviewedWithWaitResult",
            ),
            "wallet/PlatformWalletManagerMasternodeVote.kt" to listOf(
                "castMasternodeContestedResourceVote",
                "castMasternodeContestedResourceVoteWithWaitResult",
            ),
            "wallet/PlatformWalletManagerMasternodes.kt" to listOf(
                "masternodeWithdraw",
                "masternodeWithdrawWithWaitResult",
            ),
            "wallet/PlatformWalletManagerShieldFromP2pqkh.kt" to listOf(
                "shieldedShieldWithP2pqkh",
                "shieldedShieldWithP2pqkhWithWaitResult",
            ),
            "wallet/ManagedPlatformWalletP2pqkh.kt" to listOf(
                "transferWithP2pqkh",
                "withdrawWithP2pqkh",
                "withdrawWithP2pqkhWithWaitResult",
            ),
            "wallet/PlatformWalletManagerTrackedMasternodes.kt" to listOf(
                "trackedMasternodeWithdraw",
                "trackedMasternodeWithdrawWithWaitResult",
            ),
            "wallet/ManagedPlatformWallet.kt" to listOf(
                "sendToAddresses",
                "broadcastSigned",
                "fundFromAssetLock",
                "resumeFundFromAssetLock",
                "fundFromAssetLockExternal",
                "resumeFundFromAssetLockExternal",
                "fundFromAssetLockToDestinations",
                "fundFromAssetLockToDestinationsWithWaitResult",
                "resumeFundFromAssetLockToDestinations",
                "resumeFundFromAssetLockToDestinationsWithWaitResult",
                "fundFromAssetLockExternalToDestinations",
                "resumeFundFromAssetLockExternalToDestinations",
                "resumeFundFromAssetLockToRecordedRecipients",
                "resumeFundFromAssetLockToRecordedRecipientsWithWaitResult",
                "refundUnpayableExternalFunding",
                "refundUnpayableExternalFundingWithWaitResult",
                "transferCreditsToDestinations",
            ),
        )
    }
}
