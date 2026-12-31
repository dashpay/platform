package org.dashfoundation.dashsdk.batch

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Each step a `...WithWaitResult` form of the key update, DPNS, proposal, moderation, masternode,
 * fee share, Platform address, shielded, token pool, asset-lock shielded and DashPay writes
 * (public and paid from the shielded pool) can return is a step this SDK knows, never [WriteStep.Other], and is a name the wallet writes
 * (`platform_wallet::WriteStep::name`). The steps per form are the ones the wallet's write builds
 * (`packages/rs-platform-wallet/src/wallet/`).
 */
class WalletWriteFormStepsTest {
    @Test
    fun `should know every step these wallet write forms return`() {
        val rust = wallet()
        for ((form, steps) in STEPS_BY_FORM) {
            for (step in steps) {
                val read = WriteStep.named(step.name)
                assertEquals("$form: ${step.name}", step, read)
                assertTrue("$form: ${step.name} is not a known step", read !is WriteStep.Other)
                assertTrue("$form: the wallet writes no step ${step.name}", step.name in rust)
            }
        }
    }

    /** A step read from the text Rust writes is the known object, with its wait beside it. */
    @Test
    fun `should read each of these steps from the wallet's text as the known step`() {
        for (step in STEPS_BY_FORM.values.flatten().toSet()) {
            val text = WalletWriteEvidenceFixtures.WAITED.replace("\"token_mint\"", "\"${step.name}\"")
            val evidence = walletWriteEvidenceOf(text)
            assertTrue("$evidence", evidence is WalletWriteEvidenceResult.Available)
            val read = (evidence as WalletWriteEvidenceResult.Available).evidence.steps.single()
            assertEquals(step, read.step)
            assertTrue(read.wait is StepWait.Waited)
        }
    }

    /**
     * The step names `write_evidence.rs` writes, read from its `WriteStep::name` match. rustfmt
     * puts a name too long for its line in a block (`Self::TokenShieldedTransferWithShieldedFee =>
     * { "..." }`), which is read too.
     */
    private fun wallet(): Set<String> {
        var dir: File? = File(System.getProperty("user.dir") ?: ".")
        while (dir != null) {
            val candidate = File(dir, "packages/rs-platform-wallet/src/write_evidence.rs")
            if (candidate.isFile) {
                return Regex("""Self::\w+ => \{?\s*"(\w+)"""").findAll(candidate.readText()).map { it.groupValues[1] }.toSet()
            }
            dir = dir.parentFile
        }
        error("could not locate packages/rs-platform-wallet/src/write_evidence.rs from ${System.getProperty("user.dir")}")
    }

    private companion object {
        val STEPS_BY_FORM: Map<String, List<WriteStep>> = mapOf(
            "IdentityUpdates.updateWithWaitResult" to listOf(WriteStep.IdentityUpdate),
            "IdentityUpdates.updateKeyLimitsAsReviewedWithWaitResult" to listOf(WriteStep.IdentityKeyLimitsUpdate),
            "IdentityRegistration.registerDpnsNameWithWaitResult" to listOf(
                WriteStep.DpnsExpiringPreorderDelete,
                WriteStep.DpnsPreorder,
                WriteStep.DpnsDomain,
            ),
            "DpnsMarketplace.setPriceWithWaitResult" to listOf(WriteStep.DocumentSetPrice),
            "DpnsMarketplace.delistWithWaitResult" to listOf(WriteStep.DocumentTransfer),
            "DpnsMarketplace.transferWithWaitResult" to listOf(WriteStep.DocumentTransfer),
            "DpnsMarketplace.purchaseWithWaitResult" to listOf(WriteStep.DocumentPurchase),
            "DpnsMarketplace.giveUpNameWithWaitResult" to listOf(WriteStep.DpnsNameDelete, WriteStep.DpnsNameTombstone),
            "DecisionProposalTransactions.createWithWaitResult" to listOf(WriteStep.DocumentCreate),
            "DecisionProposalTransactions.editWithWaitResult" to listOf(WriteStep.DocumentReplace),
            "MultipleChoiceProposalTransactions.createWithWaitResult" to listOf(WriteStep.DocumentCreate),
            "MultipleChoiceProposalTransactions.editWithWaitResult" to listOf(WriteStep.DocumentReplace),
            "MultipleChoiceProposalTransactions.enterChoiceWithWaitResult" to listOf(WriteStep.DocumentCreate),
            "moderateContractUserWithWaitResult" to listOf(WriteStep.ContractUserModeration),
            "deleteContractDocumentWithWaitResult" to listOf(WriteStep.ContractUserModeration),
            "restoreContractDocumentWithWaitResult" to listOf(WriteStep.ContractUserModeration),
            "changeContractDocumentFieldsWithWaitResult" to listOf(WriteStep.ContractUserModeration),
            "proposeSettledContractDocumentDeletionWithWaitResult" to listOf(WriteStep.ContractUserModeration),
            "approveContractTeamActionWithWaitResult" to listOf(WriteStep.ContractUserModeration),
            "castMasternodeContestedResourceVoteWithWaitResult" to listOf(WriteStep.MasternodeVote),
            "masternodeWithdrawWithWaitResult" to listOf(WriteStep.IdentityCreditWithdrawal),
            "trackedMasternodeWithdrawWithWaitResult" to listOf(WriteStep.IdentityCreditWithdrawal),
            "transferFeeSharesWithWaitResult" to listOf(WriteStep.FeeShareTransfer),
            "offerFeeSharesWithWaitResult" to listOf(WriteStep.FeeShareOffer),
            "withdrawFeeShareOfferWithWaitResult" to listOf(WriteStep.FeeShareOfferWithdrawal),
            "purchaseFeeSharesWithWaitResult" to listOf(WriteStep.FeeSharePurchase),
            "ManagedPlatformWallet.fundFromAssetLockToDestinationsWithWaitResult" to
                listOf(WriteStep.AddressFundingFromAssetLock),
            "ManagedPlatformWallet.resumeFundFromAssetLockToDestinationsWithWaitResult" to
                listOf(WriteStep.AddressFundingFromAssetLock),
            "ManagedPlatformWallet.resumeFundFromAssetLockToRecordedRecipientsWithWaitResult" to
                listOf(WriteStep.AddressFundingFromAssetLock),
            // Or no step at all, for a refund retried after its record could not be stored.
            "ManagedPlatformWallet.refundUnpayableExternalFundingWithWaitResult" to
                listOf(WriteStep.AddressFundingFromAssetLock),
            "withdrawWithP2pqkhWithWaitResult" to listOf(WriteStep.AddressCreditWithdrawal),
            "PlatformWalletManager.shieldedTransferWithWaitResult (both forms)" to listOf(WriteStep.ShieldedTransfer),
            "PlatformWalletManager.shieldedUnshieldWithWaitResult" to listOf(WriteStep.Unshield),
            "PlatformWalletManager.shieldedWithdrawWithWaitResult" to listOf(WriteStep.ShieldedWithdrawal),
            "PlatformWalletManager.shieldedIdentityTopUpFromPoolWithWaitResult" to
                listOf(WriteStep.IdentityTopUpFromShieldedPool),
            // A tip is paid as a shielded transfer.
            "PlatformWalletManager.sendShieldedTipWithWaitResult" to listOf(WriteStep.ShieldedTransfer),
            "PlatformWalletManager.shieldedShieldFromIdentityWithWaitResult" to listOf(WriteStep.ShieldFromIdentity),
            "PlatformWalletManager.shieldedIdentityCreateFromPoolWithWaitResult" to
                listOf(WriteStep.IdentityCreateFromShieldedPool),
            "shieldedShieldWithP2pqkhWithWaitResult" to listOf(WriteStep.Shield),
            "PlatformWalletManager.shieldedTokenPurchaseFromPoolWithWaitResult" to
                listOf(WriteStep.TokenPurchaseFromShieldedPool),
            "PlatformWalletManager.shieldedTokenTransferWithWaitResult" to
                listOf(WriteStep.TokenShieldedTransferWithShieldedFee),
            "PlatformWalletManager.shieldedTokenUnshieldWithWaitResult" to listOf(WriteStep.TokenUnshieldWithShieldedFee),
            "shieldedTokenShieldFromIdentityWithWaitResult" to listOf(WriteStep.TokenShield),
            "shieldedTokenPurchaseToPoolFromIdentityWithWaitResult" to listOf(WriteStep.TokenDirectPurchaseToPool),
            "shieldedTokenMintToPoolFromIdentityWithWaitResult" to listOf(WriteStep.TokenMintToPool),
            "shieldedTokenTransferFromIdentityWithWaitResult" to listOf(WriteStep.TokenShieldedTransfer),
            "shieldedTokenUnshieldFromIdentityWithWaitResult" to listOf(WriteStep.TokenUnshield),
            "shieldedTokenBurnFromPoolFromIdentityWithWaitResult" to listOf(WriteStep.TokenBurnFromPool),
            "PlatformWalletManager.shieldedFundFromAssetLockWithWaitResult" to listOf(WriteStep.ShieldFromAssetLock),
            "PlatformWalletManager.shieldedResumeFundFromAssetLockWithWaitResult" to
                listOf(WriteStep.ShieldFromAssetLock),
            // One step per batch, every one of this name.
            "PlatformWalletManager.seedShieldedPoolNotesWithWaitResult" to listOf(WriteStep.ShieldFromAssetLock),
            "shieldedFundFromWalletDrainWithWaitResult" to listOf(WriteStep.ShieldFromAssetLock),
            // Or no step, where the wallet tracked the request already.
            "Dashpay.sendContactRequestWithWaitResult" to listOf(WriteStep.DashPayContactRequest),
            "Dashpay.sendContactRequestFromQrWithWaitResult" to listOf(WriteStep.DashPayContactRequest),
            // An accept sends its reply as a contact request, or no step where the wallet tracked one.
            "Dashpay.acceptContactRequestWithWaitResult" to listOf(WriteStep.DashPayContactRequest),
            "Dashpay.acceptIncomingRequestWithWaitResult" to listOf(WriteStep.DashPayContactRequest),
            // Or no step, where nothing was published.
            "Dashpay.setContactInfoWithWaitResult" to
                listOf(WriteStep.DashPayContactInfoCreate, WriteStep.DashPayContactInfoReplace),
            "Dashpay.createOrUpdateProfileWithWaitResult" to
                listOf(WriteStep.DashPayProfileCreate, WriteStep.DashPayProfileReplace),
            "IdentityRegistration.claimInvitationWithWaitResult" to listOf(WriteStep.IdentityCreate),
            // Or a public request a proved read of this call returned, adopted, or no step where the
            // wallet tracked the request already.
            "PlatformWalletManager.sendPrivateContactRequestWithWaitResult" to
                listOf(WriteStep.DashPayPrivateContactRequest, WriteStep.DashPayContactRequest),
            "PlatformWalletManager.acceptPrivateContactRequestWithWaitResult" to
                listOf(WriteStep.DashPayPrivateContactRequest, WriteStep.DashPayContactRequest),
            // Or no step where the wallet had sent the request.
            "sendKeyExchangeContactRequestWithWaitResult" to listOf(WriteStep.DashPayKeyExchangeContactRequest),
            "sendKeyExchangeContactRequestFromCodeWithWaitResult" to listOf(WriteStep.DashPayKeyExchangeContactRequest),
            "acceptContactRequestThroughKeyExchangeWithWaitResult" to
                listOf(WriteStep.DashPayKeyExchangeContactRequest, WriteStep.DashPayContactRequest),
            "createPrivateDocumentEntryWithWaitResult" to listOf(WriteStep.PrivateDocumentCreate),
        )
    }
}
