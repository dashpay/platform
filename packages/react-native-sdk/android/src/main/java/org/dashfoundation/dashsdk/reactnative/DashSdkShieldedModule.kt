package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReadableMap
import kotlinx.coroutines.flow.first
import org.dashfoundation.dashsdk.funding.ShieldedProver
import org.dashfoundation.dashsdk.wallet.WalletDrainRules
import org.dashfoundation.dashsdk.wallet.WithdrawalFees
import org.dashfoundation.dashsdk.wallet.shieldedFundFromWalletDrain
import org.dashfoundation.dashsdk.wallet.shieldedTokenBurnFromPoolFromIdentity
import org.dashfoundation.dashsdk.wallet.shieldedTokenMintToPoolFromIdentity
import org.dashfoundation.dashsdk.wallet.shieldedTokenPurchaseToPoolFromIdentity
import org.dashfoundation.dashsdk.wallet.shieldedTokenShieldFromIdentity
import org.dashfoundation.dashsdk.wallet.shieldedTokenTransferFromIdentity
import org.dashfoundation.dashsdk.wallet.shieldedTokenUnshieldFromIdentity
import org.dashfoundation.dashsdk.wallet.shieldedWalletDrainPreview
import org.dashfoundation.dashsdk.wallet.shieldedWalletDrainStatus

/**
 * The shielded area's module, `DashSdkShielded`: the codegen spec of
 * `src/NativeDashSdkShielded.ts` over the Kotlin SDK.
 *
 * Each call reads every argument first ([ShieldedArgs] for an object
 * argument), then makes one call on the manager's `PlatformWalletManager`
 * (the drain and identity-funded token pool calls are its extension
 * functions), which holds its own signers and mnemonic resolver.
 */
class DashSdkShieldedModule(reactContext: ReactApplicationContext) : NativeDashSdkShieldedSpec(reactContext) {

    private val calls = ModuleCalls(reactContext)

    private val events = calls.eventGate { map -> emitOnEvent(map) }

    /** Stops the events first, then cancels the calls in flight, whose promises reject. */
    override fun invalidate() {
        events.close()
        calls.close()
        super.invalidate()
    }

    private fun argsOf(map: ReadableMap?) = ShieldedArgs.of(map, "args")

    // ── Prover and fees ────────────────────────────────────────────────

    /** `ShieldedProver.isReady()`. */
    override fun isShieldedProverReady(promise: Promise) = calls.run(promise) {
        ShieldedProver.isReady()
    }

    /** `ShieldedProver.warmUp()`. */
    override fun warmUpShieldedProver(promise: Promise) = calls.run(promise) {
        ShieldedProver.warmUp()
        null
    }

    /** `PlatformWalletManager.estimateShieldedFee(kind, numActions)`. */
    override fun estimateShieldedFee(managerId: String?, kind: String?, numActions: Double?, promise: Promise) =
        calls.run(promise) {
            val feeKind = ShieldedMarshal.feeKind(Marshal.present(kind, "kind"), "kind")
            val actions = Marshal.count(numActions, "numActions")
            Marshal.decimal(manager(managerId).estimateShieldedFee(feeKind, actions))
        }

    // ── Spends from the pool ───────────────────────────────────────────

    /** `PlatformWalletManager.shieldedUnshield(walletId, toPlatformAddress, amount, account)`. */
    override fun shieldedUnshield(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedUnshield(managerId, args, wantWaitResult = false) }

    /**
     * [shieldedUnshield] with `PlatformWalletManager.shieldedUnshieldWithWaitResult`: the
     * `WalletWriteEvidenceResult` alone, as the plain form returns nothing.
     */
    override fun shieldedUnshieldWithWaitResult(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedUnshield(managerId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.shieldedUnshield(managerId: String?, args: ReadableMap?, wantWaitResult: Boolean): Any? {
        val given = argsOf(args)
        val walletId = given.hex("walletId", ByteLength.WALLET_ID)
        val account = given.count("account")
        val address = given.string("toPlatformAddress")
        val amount = given.decimal("amount")
        val manager = manager(managerId)
        if (!wantWaitResult) {
            manager.shieldedUnshield(walletId = walletId, toPlatformAddress = address, amount = amount, account = account)
            return null
        }
        val evidence = manager.shieldedUnshieldWithWaitResult(
            walletId = walletId,
            toPlatformAddress = address,
            amount = amount,
            account = account,
        )
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    /**
     * `PlatformWalletManager.shieldedWithdraw(walletId, toCoreAddress, amount, coreFeePerByte, account)`;
     * an omitted fee rate is the SDK parameter's own default, `WithdrawalFees.defaultCoreFeePerByte`.
     */
    override fun shieldedWithdraw(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedWithdraw(managerId, args, wantWaitResult = false) }

    /**
     * [shieldedWithdraw] with `PlatformWalletManager.shieldedWithdrawWithWaitResult`: the
     * `WalletWriteEvidenceResult` alone, as the plain form returns nothing.
     */
    override fun shieldedWithdrawWithWaitResult(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedWithdraw(managerId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.shieldedWithdraw(managerId: String?, args: ReadableMap?, wantWaitResult: Boolean): Any? {
        val given = argsOf(args)
        val walletId = given.hex("walletId", ByteLength.WALLET_ID)
        val account = given.count("account")
        val address = given.string("toCoreAddress")
        val amount = given.decimal("amount")
        val feeRate = given.optCount("coreFeePerByte") ?: WithdrawalFees.defaultCoreFeePerByte
        val manager = manager(managerId)
        if (!wantWaitResult) {
            manager.shieldedWithdraw(
                walletId = walletId,
                toCoreAddress = address,
                amount = amount,
                coreFeePerByte = feeRate,
                account = account,
            )
            return null
        }
        val evidence = manager.shieldedWithdrawWithWaitResult(
            walletId = walletId,
            toCoreAddress = address,
            amount = amount,
            coreFeePerByte = feeRate,
            account = account,
        )
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    /** `PlatformWalletManager.shieldedIdentityTopUpFromPool(walletId, identityId, amount, account)`. */
    override fun shieldedIdentityTopUpFromPool(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedIdentityTopUpFromPool(managerId, args, wantWaitResult = false) }

    /**
     * [shieldedIdentityTopUpFromPool] with `PlatformWalletManager.shieldedIdentityTopUpFromPoolWithWaitResult`:
     * the `WalletWriteEvidenceResult` alone, as the plain form returns nothing.
     */
    override fun shieldedIdentityTopUpFromPoolWithWaitResult(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedIdentityTopUpFromPool(managerId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.shieldedIdentityTopUpFromPool(
        managerId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val given = argsOf(args)
        val walletId = given.hex("walletId", ByteLength.WALLET_ID)
        val account = given.count("account")
        val identityId = given.hex("identityId", ByteLength.IDENTITY_ID)
        val amount = given.decimal("amount")
        val manager = manager(managerId)
        if (!wantWaitResult) {
            manager.shieldedIdentityTopUpFromPool(
                walletId = walletId,
                identityId = identityId,
                amount = amount,
                account = account,
            )
            return null
        }
        val evidence = manager.shieldedIdentityTopUpFromPoolWithWaitResult(
            walletId = walletId,
            identityId = identityId,
            amount = amount,
            account = account,
        )
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    /** `PlatformWalletManager.shieldedIdentityCreateFromPool(walletId, identityIndex, keys, denomination, fallbackAddress, account)`. */
    override fun shieldedIdentityCreateFromPool(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedIdentityCreateFromPool(managerId, args, wantWaitResult = false) }

    /** [shieldedIdentityCreateFromPool] with `PlatformWalletManager.shieldedIdentityCreateFromPoolWithWaitResult`: `WalletWriteResult`. */
    override fun shieldedIdentityCreateFromPoolWithWaitResult(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedIdentityCreateFromPool(managerId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.shieldedIdentityCreateFromPool(
        managerId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val given = argsOf(args)
        val walletId = given.hex("walletId", ByteLength.WALLET_ID)
        val account = given.count("account")
        val identityIndex = given.count("identityIndex")
        val keys = given.objects("keys").mapIndexed { index, key ->
            ShieldedMarshal.identityPubkey(key, "args.keys[$index]")
        }
        val denomination = given.decimal("denomination")
        val fallback = given.bytes("fallbackAddress")
        val manager = manager(managerId)
        if (!wantWaitResult) {
            val identityId = manager.shieldedIdentityCreateFromPool(
                walletId = walletId,
                identityIndex = identityIndex,
                keys = keys,
                denomination = denomination,
                fallbackAddress = fallback,
                account = account,
            )
            return Marshal.hex(identityId)
        }
        val written = manager.shieldedIdentityCreateFromPoolWithWaitResult(
            walletId = walletId,
            identityIndex = identityIndex,
            keys = keys,
            denomination = denomination,
            fallbackAddress = fallback,
            account = account,
        )
        return map(BatchMarshal.walletWriteResult(Marshal.hex(written.value), written.evidence))
    }

    // ── Identity debit recovery ────────────────────────────────────────

    /** `PlatformWalletManager.shieldedIdentityDebitRecoveryRecords(walletId)`. */
    override fun shieldedIdentityDebitRecoveryRecords(managerId: String?, walletId: String?, promise: Promise) =
        calls.run(promise) {
            val wallet = walletIdBytes(walletId)
            array(manager(managerId).shieldedIdentityDebitRecoveryRecords(wallet).map(ShieldedMarshal::recoveryRecord))
        }

    /** `PlatformWalletManager.abandonShieldedIdentityDebit(walletId, accountIndex, activityId, acknowledgePossibleExecution)`. */
    override fun abandonShieldedIdentityDebit(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = argsOf(args)
            val walletId = given.hex("walletId", ByteLength.WALLET_ID)
            val account = given.uint("account")
            val activityId = given.hex("activityId", ByteLength.IDENTITY_ID)
            val acknowledged = given.bool("acknowledgePossibleExecution")
            manager(managerId).abandonShieldedIdentityDebit(walletId, account, activityId, acknowledged)
            null
        }

    // ── Funding the pool from Core ─────────────────────────────────────

    /**
     * `PlatformWalletManager.shieldedFundFromAssetLock(walletId, recipientRaw43, amountDuffs, fundingAccountIndex, surplusOutput, onAssetLockBuilt)`.
     * The built lock's outpoint is sent as a `shieldedAssetLockBuilt` event,
     * from the SDK's worker thread before the lock is stored or sent.
     */
    override fun shieldedFundFromAssetLock(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = argsOf(args)
            val walletId = given.hex("walletId", ByteLength.WALLET_ID)
            val fundingAccount = given.count("fundingAccount")
            val amountDuffs = given.decimal("amountDuffs")
            val recipient = given.hex("recipient", ByteLength.SHIELDED_ADDRESS)
            val surplus = given.optBytes("surplusOutput")
            val operationId = given.optString("operationId")
            val id = Marshal.present(managerId, "managerId")
            manager(managerId).shieldedFundFromAssetLock(
                walletId = walletId,
                recipientRaw43 = recipient,
                amountDuffs = amountDuffs,
                fundingAccountIndex = fundingAccount,
                surplusOutput = surplus,
                onAssetLockBuilt = { outPoint ->
                    events.emit(ShieldedMarshal.assetLockBuiltEvent(id, walletId, operationId, outPoint))
                },
            )
            null
        }

    /**
     * `PlatformWalletManager.shieldedResumeFundFromAssetLock(walletId, outPointTxid, outPointVout, recipientRaw43, surplusOutput)`,
     * the display-order `txid` reversed to the wire order the SDK takes.
     */
    override fun shieldedResumeFundFromAssetLock(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = argsOf(args)
            val walletId = given.hex("walletId", ByteLength.WALLET_ID)
            val txid = given.txid("txid")
            val vout = given.count("vout")
            val recipient = given.hex("recipient", ByteLength.SHIELDED_ADDRESS)
            val surplus = given.optBytes("surplusOutput")
            manager(managerId).shieldedResumeFundFromAssetLock(
                walletId = walletId,
                outPointTxid = txid,
                outPointVout = vout,
                recipientRaw43 = recipient,
                surplusOutput = surplus,
            )
            null
        }

    /** `AssetLockDao.observeByWalletAndFundingType(walletId, 5)`, its current value. */
    override fun shieldedAssetLocks(managerId: String?, walletId: String?, promise: Promise) = calls.run(promise) {
        val wallet = walletIdBytes(walletId)
        val rows = entry(managerId).database.assetLockDao()
            .observeByWalletAndFundingType(wallet, SHIELDED_FUNDING_TYPE).first()
        array(rows.map(ShieldedMarshal::assetLock))
    }

    /**
     * `PlatformWalletManager.seedShieldedPoolNotes(walletId, targetTotalNotes, account, fundingAccountIndex, onProgress)`,
     * each progress report sent as a `shieldedSeedProgress` event.
     */
    override fun seedShieldedPoolNotes(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = argsOf(args)
        val walletId = given.hex("walletId", ByteLength.WALLET_ID)
        val account = given.count("account")
        val target = given.decimal("targetTotalNotes")
        val fundingAccount = given.count("fundingAccount")
        val operationId = given.optString("operationId")
        val id = Marshal.present(managerId, "managerId")
        manager(managerId).seedShieldedPoolNotes(
            walletId = walletId,
            targetTotalNotes = target,
            account = account,
            fundingAccountIndex = fundingAccount,
            onProgress = { batchIndex, batchesTotalEstimate, poolNotesNow, targetNotes ->
                events.emit(
                    ShieldedMarshal.seedProgressEvent(
                        id, walletId, operationId, batchIndex, batchesTotalEstimate, poolNotesNow, targetNotes,
                    ),
                )
            },
        )
        null
    }

    // ── Wallet drains ──────────────────────────────────────────────────

    /** `PlatformWalletManager.shieldedWalletDrainPreview(walletId, fundingAccountIndex)`. */
    override fun shieldedWalletDrainPreview(
        managerId: String?,
        walletId: String?,
        fundingAccount: Double?,
        promise: Promise,
    ) = calls.run(promise) {
        val wallet = walletIdBytes(walletId)
        val account = Marshal.count(fundingAccount, "fundingAccount")
        map(ShieldedMarshal.drainPreview(manager(managerId).shieldedWalletDrainPreview(wallet, account)))
    }

    /**
     * `PlatformWalletManager.shieldedFundFromWalletDrain(walletId, operationId, fundingAccountIndex, recipientRaw43, minimumLockDuffs, minimumRecipientCredits)`.
     * The SDK call returns a failed drain as an outcome; it is passed on as one.
     */
    override fun shieldedFundFromWalletDrain(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = argsOf(args)
            val walletId = given.hex("walletId", ByteLength.WALLET_ID)
            val operationId = given.uuid("operationId")
            val fundingAccount = given.count("fundingAccount")
            val recipient = given.hex("recipient", ByteLength.SHIELDED_ADDRESS)
            val minimumLock = given.optDecimal("minimumLockDuffs")
            val minimumRecipient = given.optDecimal("minimumRecipientCredits")
            val outcome = manager(managerId).shieldedFundFromWalletDrain(
                walletId = walletId,
                operationId = operationId,
                fundingAccountIndex = fundingAccount,
                recipientRaw43 = recipient,
                minimumLockDuffs = minimumLock,
                minimumRecipientCredits = minimumRecipient,
            )
            map(ShieldedMarshal.drainOutcome(outcome))
        }

    /** `PlatformWalletManager.shieldedWalletDrainStatus(walletId, operationId)`. */
    override fun shieldedWalletDrainStatus(
        managerId: String?,
        walletId: String?,
        operationId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val wallet = walletIdBytes(walletId)
        val id = ShieldedMarshal.uuid(Marshal.present(operationId, "operationId"), "operationId")
        map(ShieldedMarshal.drainOutcome(manager(managerId).shieldedWalletDrainStatus(wallet, id)))
    }

    /** `WalletDrainRules.startOffered(network)`. */
    override fun walletDrainStartOffered(network: String?, promise: Promise) = calls.run(promise) {
        WalletDrainRules.startOffered(OpenOptions.network(Marshal.present(network, "network"), "network"))
    }

    /** `WalletDrainRules.previewAllowsStart(status)`. */
    override fun walletDrainPreviewAllowsStart(status: String?, promise: Promise) = calls.run(promise) {
        WalletDrainRules.previewAllowsStart(
            ShieldedMarshal.drainPreviewStatus(Marshal.present(status, "status"), "status"),
        )
    }

    /** `WalletDrainRules.attemptFinished(state)`. */
    override fun walletDrainAttemptFinished(state: String?, promise: Promise) = calls.run(promise) {
        WalletDrainRules.attemptFinished(ShieldedMarshal.drainState(Marshal.present(state, "state"), "state"))
    }

    /** `WalletDrainRules.recoveryAction(attemptInFlight, lastRead, readNamedAssetLock)`. */
    override fun walletDrainRecoveryAction(args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = argsOf(args)
        val attemptInFlight = given.bool("attemptInFlight")
        val lastRead = given.optObj("lastRead")?.let { ShieldedMarshal.drainStatusRead(it, "args.lastRead") }
        val readNamedAssetLock = given.bool("readNamedAssetLock")
        ShieldedMarshal.recoveryActionName(
            WalletDrainRules.recoveryAction(attemptInFlight, lastRead, readNamedAssetLock),
        )
    }

    /** `WalletDrainRules.keepsStoredId(read, attemptOverlappedRead)`. */
    override fun walletDrainKeepsStoredId(args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = argsOf(args)
        val read = ShieldedMarshal.drainStatusRead(given.obj("read"), "args.read")
        val overlapped = given.bool("attemptOverlappedRead")
        WalletDrainRules.keepsStoredId(read, overlapped)
    }

    /** `WalletDrainRules.lockListingOrNull(fundingTypeRaw, statusRaw, hasOperationId, hostHoldsStoredId)`. */
    override fun walletDrainLockListing(args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = argsOf(args)
        val fundingType = given.count("fundingType")
        val status = given.count("status")
        val hasOperationId = given.bool("hasOperationId")
        val hostHoldsStoredId = given.bool("hostHoldsStoredId")
        WalletDrainRules.lockListingOrNull(fundingType, status, hasOperationId, hostHoldsStoredId)
            ?.let(ShieldedMarshal::lockListingName)
    }

    // ── Token shielded pools ───────────────────────────────────────────

    /** `PlatformWalletManager.shieldedTokenPoolBalances(walletId)`. */
    override fun shieldedTokenPoolBalances(managerId: String?, walletId: String?, promise: Promise) =
        calls.run(promise) {
            val wallet = walletIdBytes(walletId)
            array(manager(managerId).shieldedTokenPoolBalances(wallet).map(ShieldedMarshal::tokenPoolBalance))
        }

    /** `PlatformWalletManager.shieldedTokenPoolWatch(walletId, contractId, tokenPosition)`. */
    override fun shieldedTokenPoolWatch(
        managerId: String?,
        walletId: String?,
        contractId: String?,
        tokenPosition: Double?,
        promise: Promise,
    ) = calls.run(promise) {
        val wallet = walletIdBytes(walletId)
        val contract = Marshal.bytes(Marshal.present(contractId, "contractId"), "contractId", ByteLength.IDENTITY_ID)
        val position = Marshal.count(tokenPosition, "tokenPosition")
        Marshal.hex(manager(managerId).shieldedTokenPoolWatch(wallet, contract, position))
    }

    /** `PlatformWalletManager.shieldedTokenPoolUnwatch(walletId, tokenId)`. */
    override fun shieldedTokenPoolUnwatch(managerId: String?, walletId: String?, tokenId: String?, promise: Promise) =
        calls.run(promise) {
            val wallet = walletIdBytes(walletId)
            val token = Marshal.bytes(Marshal.present(tokenId, "tokenId"), "tokenId", ByteLength.IDENTITY_ID)
            manager(managerId).shieldedTokenPoolUnwatch(wallet, token)
            null
        }

    /** `PlatformWalletManager.shieldedTokenSpendPreview(walletId, contractId, tokenPosition, kind, amount, account)`. */
    override fun shieldedTokenSpendPreview(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = argsOf(args)
            val walletId = given.hex("walletId", ByteLength.WALLET_ID)
            val account = given.count("account")
            val contract = given.hex("contractId", ByteLength.IDENTITY_ID)
            val position = given.count("tokenPosition")
            val kind = ShieldedMarshal.tokenSpendKind(given.string("kind"), "args.kind")
            val amount = given.ulong("amount")
            map(
                ShieldedMarshal.tokenSpendPreview(
                    manager(managerId).shieldedTokenSpendPreview(walletId, contract, position, kind, amount, account),
                ),
            )
        }

    /** `PlatformWalletManager.shieldedTokenTransfer(walletId, contractId, tokenPosition, recipientRaw43, amount, account)`. */
    override fun shieldedTokenTransfer(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = argsOf(args)
        val walletId = given.hex("walletId", ByteLength.WALLET_ID)
        val account = given.count("account")
        val contract = given.hex("contractId", ByteLength.IDENTITY_ID)
        val position = given.count("tokenPosition")
        val recipient = given.hex("recipient", ByteLength.SHIELDED_ADDRESS)
        val amount = given.ulong("amount")
        manager(managerId).shieldedTokenTransfer(walletId, contract, position, recipient, amount, account)
        null
    }

    /** `PlatformWalletManager.shieldedTokenUnshield(walletId, contractId, tokenPosition, recipientIdentityId, amount, account)`. */
    override fun shieldedTokenUnshield(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = argsOf(args)
        val walletId = given.hex("walletId", ByteLength.WALLET_ID)
        val account = given.count("account")
        val contract = given.hex("contractId", ByteLength.IDENTITY_ID)
        val position = given.count("tokenPosition")
        val recipient = given.hex("recipientIdentityId", ByteLength.IDENTITY_ID)
        val amount = given.ulong("amount")
        manager(managerId).shieldedTokenUnshield(walletId, contract, position, recipient, amount, account)
        null
    }

    /** `PlatformWalletManager.shieldedTokenPurchaseAvailability(contractId, tokenPosition)`. */
    override fun shieldedTokenPurchaseAvailability(
        managerId: String?,
        contractId: String?,
        tokenPosition: Double?,
        promise: Promise,
    ) = calls.run(promise) {
        val contract = Marshal.bytes(Marshal.present(contractId, "contractId"), "contractId", ByteLength.IDENTITY_ID)
        val position = Marshal.count(tokenPosition, "tokenPosition")
        ShieldedMarshal.purchaseAvailability(manager(managerId).shieldedTokenPurchaseAvailability(contract, position))
    }

    /** `PlatformWalletManager.shieldedTokenPurchaseFromPool(walletId, contractId, tokenPosition, tokenCount, totalAgreedPrice, account)`. */
    override fun shieldedTokenPurchaseFromPool(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = argsOf(args)
            val walletId = given.hex("walletId", ByteLength.WALLET_ID)
            val account = given.count("account")
            val contract = given.hex("contractId", ByteLength.IDENTITY_ID)
            val position = given.count("tokenPosition")
            val count = given.ulong("tokenCount")
            val price = given.ulong("totalAgreedPrice")
            manager(managerId).shieldedTokenPurchaseFromPool(walletId, contract, position, count, price, account)
            null
        }

    /** `PlatformWalletManager.shieldedTokenTransferFromIdentity(walletId, identityId, contractId, tokenPosition, recipientRaw43, amount, account)`. */
    override fun shieldedTokenTransferFromIdentity(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = argsOf(args)
            val walletId = given.hex("walletId", ByteLength.WALLET_ID)
            val account = given.count("account")
            val identity = given.hex("identityId", ByteLength.IDENTITY_ID)
            val contract = given.hex("contractId", ByteLength.IDENTITY_ID)
            val position = given.count("tokenPosition")
            val recipient = given.hex("recipient", ByteLength.SHIELDED_ADDRESS)
            val amount = given.ulong("amount")
            manager(managerId).shieldedTokenTransferFromIdentity(
                walletId = walletId,
                identityId = identity,
                contractId = contract,
                tokenPosition = position,
                recipientRaw43 = recipient,
                amount = amount,
                account = account,
            )
            null
        }

    /** `PlatformWalletManager.shieldedTokenUnshieldFromIdentity(walletId, identityId, contractId, tokenPosition, recipientIdentityId, amount, account)`. */
    override fun shieldedTokenUnshieldFromIdentity(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = argsOf(args)
            val walletId = given.hex("walletId", ByteLength.WALLET_ID)
            val account = given.count("account")
            val identity = given.hex("identityId", ByteLength.IDENTITY_ID)
            val contract = given.hex("contractId", ByteLength.IDENTITY_ID)
            val position = given.count("tokenPosition")
            val recipient = given.hex("recipientIdentityId", ByteLength.IDENTITY_ID)
            val amount = given.ulong("amount")
            manager(managerId).shieldedTokenUnshieldFromIdentity(
                walletId = walletId,
                identityId = identity,
                contractId = contract,
                tokenPosition = position,
                recipientIdentityId = recipient,
                amount = amount,
                account = account,
            )
            null
        }

    /** `PlatformWalletManager.shieldedTokenBurnFromPoolFromIdentity(walletId, identityId, contractId, tokenPosition, amount, account)`. */
    override fun shieldedTokenBurnFromPoolFromIdentity(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = argsOf(args)
            val walletId = given.hex("walletId", ByteLength.WALLET_ID)
            val account = given.count("account")
            val identity = given.hex("identityId", ByteLength.IDENTITY_ID)
            val contract = given.hex("contractId", ByteLength.IDENTITY_ID)
            val position = given.count("tokenPosition")
            val amount = given.ulong("amount")
            manager(managerId).shieldedTokenBurnFromPoolFromIdentity(
                walletId = walletId,
                identityId = identity,
                contractId = contract,
                tokenPosition = position,
                amount = amount,
                account = account,
            )
            null
        }

    /** `PlatformWalletManager.shieldedTokenShieldFromIdentity(walletId, identityId, contractId, tokenPosition, amount, shieldedAccount)`: the identity's proved token balance. */
    override fun shieldedTokenShieldFromIdentity(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = argsOf(args)
            val walletId = given.hex("walletId", ByteLength.WALLET_ID)
            val shieldedAccount = given.count("shieldedAccount")
            val identity = given.hex("identityId", ByteLength.IDENTITY_ID)
            val contract = given.hex("contractId", ByteLength.IDENTITY_ID)
            val position = given.count("tokenPosition")
            val amount = given.ulong("amount")
            val balance = manager(managerId).shieldedTokenShieldFromIdentity(
                walletId = walletId,
                identityId = identity,
                contractId = contract,
                tokenPosition = position,
                amount = amount,
                shieldedAccount = shieldedAccount,
            )
            balance.toString()
        }

    /** `PlatformWalletManager.shieldedTokenPurchaseToPoolFromIdentity(walletId, identityId, contractId, tokenPosition, tokenCount, totalAgreedPrice, shieldedAccount)`. */
    override fun shieldedTokenPurchaseToPoolFromIdentity(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = argsOf(args)
            val walletId = given.hex("walletId", ByteLength.WALLET_ID)
            val shieldedAccount = given.count("shieldedAccount")
            val identity = given.hex("identityId", ByteLength.IDENTITY_ID)
            val contract = given.hex("contractId", ByteLength.IDENTITY_ID)
            val position = given.count("tokenPosition")
            val count = given.ulong("tokenCount")
            val price = given.ulong("totalAgreedPrice")
            manager(managerId).shieldedTokenPurchaseToPoolFromIdentity(
                walletId = walletId,
                identityId = identity,
                contractId = contract,
                tokenPosition = position,
                tokenCount = count,
                totalAgreedPrice = price,
                shieldedAccount = shieldedAccount,
            )
            null
        }

    /** `PlatformWalletManager.shieldedTokenMintToPoolFromIdentity(walletId, identityId, contractId, tokenPosition, amount, publicNote, shieldedAccount)`. */
    override fun shieldedTokenMintToPoolFromIdentity(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = argsOf(args)
            val walletId = given.hex("walletId", ByteLength.WALLET_ID)
            val shieldedAccount = given.count("shieldedAccount")
            val identity = given.hex("identityId", ByteLength.IDENTITY_ID)
            val contract = given.hex("contractId", ByteLength.IDENTITY_ID)
            val position = given.count("tokenPosition")
            val amount = given.ulong("amount")
            val note = given.optString("publicNote")
            manager(managerId).shieldedTokenMintToPoolFromIdentity(
                walletId = walletId,
                identityId = identity,
                contractId = contract,
                tokenPosition = position,
                amount = amount,
                publicNote = note,
                shieldedAccount = shieldedAccount,
            )
            null
        }

    companion object {
        const val NAME = NativeDashSdkShieldedSpec.NAME

        /** `AssetLockShieldedAddressTopUp`: the funding type the SDK stores every shielded-pool funding lock under. */
        internal const val SHIELDED_FUNDING_TYPE = 5
    }
}
