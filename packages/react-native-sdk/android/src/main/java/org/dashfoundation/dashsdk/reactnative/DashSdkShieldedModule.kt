package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReadableMap
import kotlinx.coroutines.flow.first
import org.dashfoundation.dashsdk.funding.ShieldedProver
import org.dashfoundation.dashsdk.wallet.WalletDrainRules
import org.dashfoundation.dashsdk.wallet.WithdrawalFees
import org.dashfoundation.dashsdk.wallet.shieldedFundFromWalletDrain
import org.dashfoundation.dashsdk.wallet.shieldedFundFromWalletDrainWithWaitResult
import org.dashfoundation.dashsdk.wallet.shieldedTokenBurnFromPoolFromIdentity
import org.dashfoundation.dashsdk.wallet.shieldedTokenBurnFromPoolFromIdentityWithWaitResult
import org.dashfoundation.dashsdk.wallet.shieldedTokenMintToPoolFromIdentity
import org.dashfoundation.dashsdk.wallet.shieldedTokenMintToPoolFromIdentityWithWaitResult
import org.dashfoundation.dashsdk.wallet.shieldedTokenPurchaseToPoolFromIdentity
import org.dashfoundation.dashsdk.wallet.shieldedTokenPurchaseToPoolFromIdentityWithWaitResult
import org.dashfoundation.dashsdk.wallet.shieldedTokenShieldFromIdentity
import org.dashfoundation.dashsdk.wallet.shieldedTokenShieldFromIdentityWithWaitResult
import org.dashfoundation.dashsdk.wallet.shieldedTokenTransferFromIdentity
import org.dashfoundation.dashsdk.wallet.shieldedTokenTransferFromIdentityWithWaitResult
import org.dashfoundation.dashsdk.wallet.shieldedTokenUnshieldFromIdentity
import org.dashfoundation.dashsdk.wallet.shieldedTokenUnshieldFromIdentityWithWaitResult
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

    // ── The wallet's hold after a shielded transfer of unknown outcome ─

    /** `PlatformWalletManager.shieldedTransferHold(walletId)`. */
    override fun shieldedTransferHold(managerId: String?, walletId: String?, promise: Promise) =
        calls.run(promise) {
            val wallet = walletIdBytes(walletId)
            map(ShieldedMarshal.transferHold(manager(managerId).shieldedTransferHold(wallet)))
        }

    /** `PlatformWalletManager.releaseShieldedTransferHold(walletId, accountIndex, activityId, acknowledgePossibleExecution)`. */
    override fun releaseShieldedTransferHold(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = argsOf(args)
            val walletId = given.hex("walletId", ByteLength.WALLET_ID)
            val account = given.uint("account")
            val activityId = given.hex("activityId", ByteLength.IDENTITY_ID)
            val acknowledged = given.bool("acknowledgePossibleExecution")
            manager(managerId).releaseShieldedTransferHold(walletId, account, activityId, acknowledged)
            null
        }

    /** `PlatformWalletManager.releaseUnreadableShieldedTransferHold(walletId, acknowledgePossibleExecution)`. */
    override fun releaseUnreadableShieldedTransferHold(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = argsOf(args)
            val walletId = given.hex("walletId", ByteLength.WALLET_ID)
            val acknowledged = given.bool("acknowledgePossibleExecution")
            manager(managerId).releaseUnreadableShieldedTransferHold(walletId, acknowledged)
            null
        }

    // ── Funding the pool from Core ─────────────────────────────────────

    /**
     * `PlatformWalletManager.shieldedFundFromAssetLock(walletId, recipientRaw43, amountDuffs, fundingAccountIndex, surplusOutput, onAssetLockBuilt)`.
     * The built lock's outpoint is sent as a `shieldedAssetLockBuilt` event,
     * from the SDK's worker thread before the lock is stored or sent.
     */
    override fun shieldedFundFromAssetLock(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedFundFromAssetLock(managerId, args, wantWaitResult = false) }

    /**
     * [shieldedFundFromAssetLock] with `PlatformWalletManager.shieldedFundFromAssetLockWithWaitResult`: the
     * `WalletWriteEvidenceResult` alone, as the plain form returns nothing.
     */
    override fun shieldedFundFromAssetLockWithWaitResult(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedFundFromAssetLock(managerId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.shieldedFundFromAssetLock(
        managerId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val given = argsOf(args)
        val walletId = given.hex("walletId", ByteLength.WALLET_ID)
        val fundingAccount = given.count("fundingAccount")
        val amountDuffs = given.decimal("amountDuffs")
        val recipient = given.hex("recipient", ByteLength.SHIELDED_ADDRESS)
        val surplus = given.optBytes("surplusOutput")
        val operationId = given.optString("operationId")
        val id = Marshal.present(managerId, "managerId")
        val manager = manager(managerId)
        if (!wantWaitResult) {
            manager.shieldedFundFromAssetLock(
                walletId = walletId,
                recipientRaw43 = recipient,
                amountDuffs = amountDuffs,
                fundingAccountIndex = fundingAccount,
                surplusOutput = surplus,
                onAssetLockBuilt = { outPoint ->
                    events.emit(ShieldedMarshal.assetLockBuiltEvent(id, walletId, operationId, outPoint))
                },
            )
            return null
        }
        val evidence = manager.shieldedFundFromAssetLockWithWaitResult(
            walletId = walletId,
            recipientRaw43 = recipient,
            amountDuffs = amountDuffs,
            fundingAccountIndex = fundingAccount,
            surplusOutput = surplus,
            onAssetLockBuilt = { outPoint ->
                events.emit(ShieldedMarshal.assetLockBuiltEvent(id, walletId, operationId, outPoint))
            },
        )
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    /**
     * `PlatformWalletManager.shieldedResumeFundFromAssetLock(walletId, outPointTxid, outPointVout, recipientRaw43, surplusOutput)`,
     * the display-order `txid` reversed to the wire order the SDK takes.
     */
    override fun shieldedResumeFundFromAssetLock(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedResumeFundFromAssetLock(managerId, args, wantWaitResult = false) }

    /**
     * [shieldedResumeFundFromAssetLock] with `PlatformWalletManager.shieldedResumeFundFromAssetLockWithWaitResult`: the
     * `WalletWriteEvidenceResult` alone, as the plain form returns nothing.
     */
    override fun shieldedResumeFundFromAssetLockWithWaitResult(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedResumeFundFromAssetLock(managerId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.shieldedResumeFundFromAssetLock(
        managerId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val given = argsOf(args)
        val walletId = given.hex("walletId", ByteLength.WALLET_ID)
        val txid = given.txid("txid")
        val vout = given.count("vout")
        val recipient = given.hex("recipient", ByteLength.SHIELDED_ADDRESS)
        val surplus = given.optBytes("surplusOutput")
        val manager = manager(managerId)
        if (!wantWaitResult) {
            manager.shieldedResumeFundFromAssetLock(
                walletId = walletId,
                outPointTxid = txid,
                outPointVout = vout,
                recipientRaw43 = recipient,
                surplusOutput = surplus,
            )
            return null
        }
        val evidence = manager.shieldedResumeFundFromAssetLockWithWaitResult(
            walletId = walletId,
            outPointTxid = txid,
            outPointVout = vout,
            recipientRaw43 = recipient,
            surplusOutput = surplus,
        )
        return map(BatchMarshal.walletWriteEvidence(evidence))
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
    override fun seedShieldedPoolNotes(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { seedShieldedPoolNotes(managerId, args, wantWaitResult = false) }

    /**
     * [seedShieldedPoolNotes] with `PlatformWalletManager.seedShieldedPoolNotesWithWaitResult`: the
     * `WalletWriteEvidenceResult` alone, as the plain form returns nothing.
     */
    override fun seedShieldedPoolNotesWithWaitResult(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { seedShieldedPoolNotes(managerId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.seedShieldedPoolNotes(
        managerId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val given = argsOf(args)
        val walletId = given.hex("walletId", ByteLength.WALLET_ID)
        val account = given.count("account")
        val target = given.decimal("targetTotalNotes")
        val fundingAccount = given.count("fundingAccount")
        val operationId = given.optString("operationId")
        val id = Marshal.present(managerId, "managerId")
        val manager = manager(managerId)
        if (!wantWaitResult) {
            manager.seedShieldedPoolNotes(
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
            return null
        }
        val evidence = manager.seedShieldedPoolNotesWithWaitResult(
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
        return map(BatchMarshal.walletWriteEvidence(evidence))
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
        calls.run(promise) { shieldedFundFromWalletDrain(managerId, args, wantWaitResult = false) }

    /**
     * [shieldedFundFromWalletDrain] with `PlatformWalletManager.shieldedFundFromWalletDrainWithWaitResult`:
     * the plain outcome beside its evidence, `null` whenever the outcome carries an error. A
     * drain never throws for a failure, and the pair the SDK returns after running out of memory
     * (a pending outcome with no evidence) is passed on as it came.
     */
    override fun shieldedFundFromWalletDrainWithWaitResult(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedFundFromWalletDrain(managerId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.shieldedFundFromWalletDrain(
        managerId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val given = argsOf(args)
        val walletId = given.hex("walletId", ByteLength.WALLET_ID)
        val operationId = given.uuid("operationId")
        val fundingAccount = given.count("fundingAccount")
        val recipient = given.hex("recipient", ByteLength.SHIELDED_ADDRESS)
        val minimumLock = given.optDecimal("minimumLockDuffs")
        val minimumRecipient = given.optDecimal("minimumRecipientCredits")
        val manager = manager(managerId)
        if (!wantWaitResult) {
            val outcome = manager.shieldedFundFromWalletDrain(
                walletId = walletId,
                operationId = operationId,
                fundingAccountIndex = fundingAccount,
                recipientRaw43 = recipient,
                minimumLockDuffs = minimumLock,
                minimumRecipientCredits = minimumRecipient,
            )
            return map(ShieldedMarshal.drainOutcome(outcome))
        }
        val written = manager.shieldedFundFromWalletDrainWithWaitResult(
            walletId = walletId,
            operationId = operationId,
            fundingAccountIndex = fundingAccount,
            recipientRaw43 = recipient,
            minimumLockDuffs = minimumLock,
            minimumRecipientCredits = minimumRecipient,
        )
        return map(ShieldedMarshal.drainWithEvidence(written))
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
    override fun shieldedTokenTransfer(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedTokenTransfer(managerId, args, wantWaitResult = false) }

    /**
     * [shieldedTokenTransfer] with `PlatformWalletManager.shieldedTokenTransferWithWaitResult`: the
     * `WalletWriteEvidenceResult` alone, as the plain form returns nothing.
     */
    override fun shieldedTokenTransferWithWaitResult(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedTokenTransfer(managerId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.shieldedTokenTransfer(
        managerId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val given = argsOf(args)
        val walletId = given.hex("walletId", ByteLength.WALLET_ID)
        val account = given.count("account")
        val contract = given.hex("contractId", ByteLength.IDENTITY_ID)
        val position = given.count("tokenPosition")
        val recipient = given.hex("recipient", ByteLength.SHIELDED_ADDRESS)
        val amount = given.ulong("amount")
        val manager = manager(managerId)
        if (!wantWaitResult) {
            manager.shieldedTokenTransfer(walletId, contract, position, recipient, amount, account)
            return null
        }
        val evidence = manager.shieldedTokenTransferWithWaitResult(walletId, contract, position, recipient, amount, account)
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    /** `PlatformWalletManager.shieldedTokenUnshield(walletId, contractId, tokenPosition, recipientIdentityId, amount, account)`. */
    override fun shieldedTokenUnshield(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedTokenUnshield(managerId, args, wantWaitResult = false) }

    /**
     * [shieldedTokenUnshield] with `PlatformWalletManager.shieldedTokenUnshieldWithWaitResult`: the
     * `WalletWriteEvidenceResult` alone, as the plain form returns nothing.
     */
    override fun shieldedTokenUnshieldWithWaitResult(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedTokenUnshield(managerId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.shieldedTokenUnshield(
        managerId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val given = argsOf(args)
        val walletId = given.hex("walletId", ByteLength.WALLET_ID)
        val account = given.count("account")
        val contract = given.hex("contractId", ByteLength.IDENTITY_ID)
        val position = given.count("tokenPosition")
        val recipient = given.hex("recipientIdentityId", ByteLength.IDENTITY_ID)
        val amount = given.ulong("amount")
        val manager = manager(managerId)
        if (!wantWaitResult) {
            manager.shieldedTokenUnshield(walletId, contract, position, recipient, amount, account)
            return null
        }
        val evidence = manager.shieldedTokenUnshieldWithWaitResult(walletId, contract, position, recipient, amount, account)
        return map(BatchMarshal.walletWriteEvidence(evidence))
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
        calls.run(promise) { shieldedTokenPurchaseFromPool(managerId, args, wantWaitResult = false) }

    /**
     * [shieldedTokenPurchaseFromPool] with `PlatformWalletManager.shieldedTokenPurchaseFromPoolWithWaitResult`: the
     * `WalletWriteEvidenceResult` alone, as the plain form returns nothing.
     */
    override fun shieldedTokenPurchaseFromPoolWithWaitResult(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedTokenPurchaseFromPool(managerId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.shieldedTokenPurchaseFromPool(
        managerId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val given = argsOf(args)
        val walletId = given.hex("walletId", ByteLength.WALLET_ID)
        val account = given.count("account")
        val contract = given.hex("contractId", ByteLength.IDENTITY_ID)
        val position = given.count("tokenPosition")
        val count = given.ulong("tokenCount")
        val price = given.ulong("totalAgreedPrice")
        val manager = manager(managerId)
        if (!wantWaitResult) {
            manager.shieldedTokenPurchaseFromPool(walletId, contract, position, count, price, account)
            return null
        }
        val evidence = manager.shieldedTokenPurchaseFromPoolWithWaitResult(walletId, contract, position, count, price, account)
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    /** `PlatformWalletManager.shieldedTokenTransferFromIdentity(walletId, identityId, contractId, tokenPosition, recipientRaw43, amount, account)`. */
    override fun shieldedTokenTransferFromIdentity(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedTokenTransferFromIdentity(managerId, args, wantWaitResult = false) }

    /**
     * [shieldedTokenTransferFromIdentity] with `PlatformWalletManager.shieldedTokenTransferFromIdentityWithWaitResult`: the
     * `WalletWriteEvidenceResult` alone, as the plain form returns nothing.
     */
    override fun shieldedTokenTransferFromIdentityWithWaitResult(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedTokenTransferFromIdentity(managerId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.shieldedTokenTransferFromIdentity(
        managerId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val given = argsOf(args)
        val walletId = given.hex("walletId", ByteLength.WALLET_ID)
        val account = given.count("account")
        val identity = given.hex("identityId", ByteLength.IDENTITY_ID)
        val contract = given.hex("contractId", ByteLength.IDENTITY_ID)
        val position = given.count("tokenPosition")
        val recipient = given.hex("recipient", ByteLength.SHIELDED_ADDRESS)
        val amount = given.ulong("amount")
        val manager = manager(managerId)
        if (!wantWaitResult) {
            manager.shieldedTokenTransferFromIdentity(
                walletId = walletId,
                identityId = identity,
                contractId = contract,
                tokenPosition = position,
                recipientRaw43 = recipient,
                amount = amount,
                account = account,
            )
            return null
        }
        val evidence = manager.shieldedTokenTransferFromIdentityWithWaitResult(
            walletId = walletId,
            identityId = identity,
            contractId = contract,
            tokenPosition = position,
            recipientRaw43 = recipient,
            amount = amount,
            account = account,
        )
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    /** `PlatformWalletManager.shieldedTokenUnshieldFromIdentity(walletId, identityId, contractId, tokenPosition, recipientIdentityId, amount, account)`. */
    override fun shieldedTokenUnshieldFromIdentity(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedTokenUnshieldFromIdentity(managerId, args, wantWaitResult = false) }

    /**
     * [shieldedTokenUnshieldFromIdentity] with `PlatformWalletManager.shieldedTokenUnshieldFromIdentityWithWaitResult`: the
     * `WalletWriteEvidenceResult` alone, as the plain form returns nothing.
     */
    override fun shieldedTokenUnshieldFromIdentityWithWaitResult(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedTokenUnshieldFromIdentity(managerId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.shieldedTokenUnshieldFromIdentity(
        managerId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val given = argsOf(args)
        val walletId = given.hex("walletId", ByteLength.WALLET_ID)
        val account = given.count("account")
        val identity = given.hex("identityId", ByteLength.IDENTITY_ID)
        val contract = given.hex("contractId", ByteLength.IDENTITY_ID)
        val position = given.count("tokenPosition")
        val recipient = given.hex("recipientIdentityId", ByteLength.IDENTITY_ID)
        val amount = given.ulong("amount")
        val manager = manager(managerId)
        if (!wantWaitResult) {
            manager.shieldedTokenUnshieldFromIdentity(
                walletId = walletId,
                identityId = identity,
                contractId = contract,
                tokenPosition = position,
                recipientIdentityId = recipient,
                amount = amount,
                account = account,
            )
            return null
        }
        val evidence = manager.shieldedTokenUnshieldFromIdentityWithWaitResult(
            walletId = walletId,
            identityId = identity,
            contractId = contract,
            tokenPosition = position,
            recipientIdentityId = recipient,
            amount = amount,
            account = account,
        )
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    /** `PlatformWalletManager.shieldedTokenBurnFromPoolFromIdentity(walletId, identityId, contractId, tokenPosition, amount, account)`. */
    override fun shieldedTokenBurnFromPoolFromIdentity(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedTokenBurnFromPoolFromIdentity(managerId, args, wantWaitResult = false) }

    /**
     * [shieldedTokenBurnFromPoolFromIdentity] with `PlatformWalletManager.shieldedTokenBurnFromPoolFromIdentityWithWaitResult`: the
     * `WalletWriteEvidenceResult` alone, as the plain form returns nothing.
     */
    override fun shieldedTokenBurnFromPoolFromIdentityWithWaitResult(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedTokenBurnFromPoolFromIdentity(managerId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.shieldedTokenBurnFromPoolFromIdentity(
        managerId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val given = argsOf(args)
        val walletId = given.hex("walletId", ByteLength.WALLET_ID)
        val account = given.count("account")
        val identity = given.hex("identityId", ByteLength.IDENTITY_ID)
        val contract = given.hex("contractId", ByteLength.IDENTITY_ID)
        val position = given.count("tokenPosition")
        val amount = given.ulong("amount")
        val manager = manager(managerId)
        if (!wantWaitResult) {
            manager.shieldedTokenBurnFromPoolFromIdentity(
                walletId = walletId,
                identityId = identity,
                contractId = contract,
                tokenPosition = position,
                amount = amount,
                account = account,
            )
            return null
        }
        val evidence = manager.shieldedTokenBurnFromPoolFromIdentityWithWaitResult(
            walletId = walletId,
            identityId = identity,
            contractId = contract,
            tokenPosition = position,
            amount = amount,
            account = account,
        )
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    /** `PlatformWalletManager.shieldedTokenShieldFromIdentity(walletId, identityId, contractId, tokenPosition, amount, shieldedAccount)`: the identity's proved token balance. */
    override fun shieldedTokenShieldFromIdentity(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedTokenShieldFromIdentity(managerId, args, wantWaitResult = false) }

    /**
     * [shieldedTokenShieldFromIdentity] with `PlatformWalletManager.shieldedTokenShieldFromIdentityWithWaitResult`:
     * the balance, as the plain form returns it, beside the `WalletWriteEvidenceResult`.
     */
    override fun shieldedTokenShieldFromIdentityWithWaitResult(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedTokenShieldFromIdentity(managerId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.shieldedTokenShieldFromIdentity(
        managerId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val given = argsOf(args)
        val walletId = given.hex("walletId", ByteLength.WALLET_ID)
        val shieldedAccount = given.count("shieldedAccount")
        val identity = given.hex("identityId", ByteLength.IDENTITY_ID)
        val contract = given.hex("contractId", ByteLength.IDENTITY_ID)
        val position = given.count("tokenPosition")
        val amount = given.ulong("amount")
        val manager = manager(managerId)
        if (!wantWaitResult) {
            val balance = manager.shieldedTokenShieldFromIdentity(
                walletId = walletId,
                identityId = identity,
                contractId = contract,
                tokenPosition = position,
                amount = amount,
                shieldedAccount = shieldedAccount,
            )
            return balance.toString()
        }
        val written = manager.shieldedTokenShieldFromIdentityWithWaitResult(
            walletId = walletId,
            identityId = identity,
            contractId = contract,
            tokenPosition = position,
            amount = amount,
            shieldedAccount = shieldedAccount,
        )
        return map(BatchMarshal.walletWriteResult(written.value.toString(), written.evidence))
    }

    /** `PlatformWalletManager.shieldedTokenPurchaseToPoolFromIdentity(walletId, identityId, contractId, tokenPosition, tokenCount, totalAgreedPrice, shieldedAccount)`. */
    override fun shieldedTokenPurchaseToPoolFromIdentity(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedTokenPurchaseToPoolFromIdentity(managerId, args, wantWaitResult = false) }

    /**
     * [shieldedTokenPurchaseToPoolFromIdentity] with `PlatformWalletManager.shieldedTokenPurchaseToPoolFromIdentityWithWaitResult`: the
     * `WalletWriteEvidenceResult` alone, as the plain form returns nothing.
     */
    override fun shieldedTokenPurchaseToPoolFromIdentityWithWaitResult(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedTokenPurchaseToPoolFromIdentity(managerId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.shieldedTokenPurchaseToPoolFromIdentity(
        managerId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val given = argsOf(args)
        val walletId = given.hex("walletId", ByteLength.WALLET_ID)
        val shieldedAccount = given.count("shieldedAccount")
        val identity = given.hex("identityId", ByteLength.IDENTITY_ID)
        val contract = given.hex("contractId", ByteLength.IDENTITY_ID)
        val position = given.count("tokenPosition")
        val count = given.ulong("tokenCount")
        val price = given.ulong("totalAgreedPrice")
        val manager = manager(managerId)
        if (!wantWaitResult) {
            manager.shieldedTokenPurchaseToPoolFromIdentity(
                walletId = walletId,
                identityId = identity,
                contractId = contract,
                tokenPosition = position,
                tokenCount = count,
                totalAgreedPrice = price,
                shieldedAccount = shieldedAccount,
            )
            return null
        }
        val evidence = manager.shieldedTokenPurchaseToPoolFromIdentityWithWaitResult(
            walletId = walletId,
            identityId = identity,
            contractId = contract,
            tokenPosition = position,
            tokenCount = count,
            totalAgreedPrice = price,
            shieldedAccount = shieldedAccount,
        )
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    /** `PlatformWalletManager.shieldedTokenMintToPoolFromIdentity(walletId, identityId, contractId, tokenPosition, amount, publicNote, shieldedAccount)`. */
    override fun shieldedTokenMintToPoolFromIdentity(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedTokenMintToPoolFromIdentity(managerId, args, wantWaitResult = false) }

    /**
     * [shieldedTokenMintToPoolFromIdentity] with `PlatformWalletManager.shieldedTokenMintToPoolFromIdentityWithWaitResult`: the
     * `WalletWriteEvidenceResult` alone, as the plain form returns nothing.
     */
    override fun shieldedTokenMintToPoolFromIdentityWithWaitResult(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { shieldedTokenMintToPoolFromIdentity(managerId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.shieldedTokenMintToPoolFromIdentity(
        managerId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val given = argsOf(args)
        val walletId = given.hex("walletId", ByteLength.WALLET_ID)
        val shieldedAccount = given.count("shieldedAccount")
        val identity = given.hex("identityId", ByteLength.IDENTITY_ID)
        val contract = given.hex("contractId", ByteLength.IDENTITY_ID)
        val position = given.count("tokenPosition")
        val amount = given.ulong("amount")
        val note = given.optString("publicNote")
        val manager = manager(managerId)
        if (!wantWaitResult) {
            manager.shieldedTokenMintToPoolFromIdentity(
                walletId = walletId,
                identityId = identity,
                contractId = contract,
                tokenPosition = position,
                amount = amount,
                publicNote = note,
                shieldedAccount = shieldedAccount,
            )
            return null
        }
        val evidence = manager.shieldedTokenMintToPoolFromIdentityWithWaitResult(
            walletId = walletId,
            identityId = identity,
            contractId = contract,
            tokenPosition = position,
            amount = amount,
            publicNote = note,
            shieldedAccount = shieldedAccount,
        )
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    companion object {
        const val NAME = NativeDashSdkShieldedSpec.NAME

        /** `AssetLockShieldedAddressTopUp`: the funding type the SDK stores every shielded-pool funding lock under. */
        internal const val SHIELDED_FUNDING_TYPE = 5
    }
}
