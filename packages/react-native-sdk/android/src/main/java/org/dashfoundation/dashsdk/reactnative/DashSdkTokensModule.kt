package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import kotlinx.coroutines.flow.first
import org.dashfoundation.dashsdk.batch.executeBatch
import org.dashfoundation.dashsdk.batch.listPendingBatches
import org.dashfoundation.dashsdk.batch.resolvePendingBatch
import org.dashfoundation.dashsdk.persistence.persistProvenTokenBalances
import org.dashfoundation.dashsdk.queries.identitiesTokenBalances
import org.dashfoundation.dashsdk.queries.identitiesTokenInfos
import org.dashfoundation.dashsdk.queries.identityTokenInfos
import org.dashfoundation.dashsdk.queries.infos
import org.dashfoundation.dashsdk.tokens.Groups
import org.dashfoundation.dashsdk.tokens.TokenHistoryRole
import org.dashfoundation.dashsdk.tokens.TokenPriceTier
import org.dashfoundation.dashsdk.tokens.TokenProposedConfigChange
import org.dashfoundation.dashsdk.tokens.configUpdateHistory
import org.dashfoundation.dashsdk.tokens.emergencyActionHistory
import org.dashfoundation.dashsdk.tokens.history
import org.dashfoundation.dashsdk.tokens.setPriceTiers
import org.dashfoundation.dashsdk.tokens.setPriceTiersWithWaitResult
import org.dashfoundation.dashsdk.tokens.updateConfig
import org.dashfoundation.dashsdk.tokens.updateConfigWithWaitResult
import org.dashfoundation.dashsdk.wallet.allIdentityTokenSyncRows
import org.dashfoundation.dashsdk.wallet.identityTokenSyncState
import org.dashfoundation.dashsdk.wallet.isIdentityTokenSyncing
import org.dashfoundation.dashsdk.wallet.lastIdentityTokenSyncUnixSeconds
import org.dashfoundation.dashsdk.wallet.setIdentityTokenSyncInterval
import org.dashfoundation.dashsdk.wallet.unregisterIdentityForTokenSync
import org.dashfoundation.dashsdk.wallet.updateWatchedTokensForTokenSync

/**
 * The tokens area's module, `DashSdkTokens`: the codegen spec of
 * `src/NativeDashSdkTokens.ts` over the Kotlin SDK, built as
 * [DashSdkWalletModule] describes. Every argument is read first
 * ([TokensArgs], [TokensMarshal]), then one SDK call is made and its result
 * converted. Token actions sign with the manager's `signerHandle`, on the
 * loaded wallet the call names.
 *
 * An argument the Kotlin SDK has no parameter for is refused with a
 * `bridge` error saying so ([Unavailable]). Positions and page counts are
 * read as the `Int` the Kotlin SDK takes ([Marshal.count]); the SDK refuses
 * one Platform cannot hold.
 */
class DashSdkTokensModule(reactContext: ReactApplicationContext) : NativeDashSdkTokensSpec(reactContext) {

    private val calls = ModuleCalls(reactContext)

    /** Cancels the calls in flight, whose promises reject. */
    override fun invalidate() {
        calls.close()
        super.invalidate()
    }

    private fun unavailable(call: String, sdkCall: String): Nothing =
        throw BridgeException(Unavailable.onAndroid(call, sdkCall))

    /** The fields every token action has: the acting identity, the contract and the token's position. */
    private class Target(args: TokensArgs) {
        val identityId = args.id("identityId")
        val contractId = args.id("contractId")
        val tokenPosition = args.count("tokenPosition")
    }

    // ── Identity token sync ────────────────────────────────────────────

    /** `PlatformWalletManager.startIdentitySync()`. */
    override fun startIdentityTokenSync(managerId: String?, promise: Promise) = calls.run(promise) {
        manager(managerId).startIdentitySync()
        null
    }

    /** `PlatformWalletManager.stopIdentitySync()`. */
    override fun stopIdentityTokenSync(managerId: String?, promise: Promise) = calls.run(promise) {
        manager(managerId).stopIdentitySync()
        null
    }

    /** `PlatformWalletManager.isIdentitySyncRunning()`. */
    override fun isIdentityTokenSyncRunning(managerId: String?, promise: Promise) = calls.run(promise) {
        manager(managerId).isIdentitySyncRunning()
    }

    /** `PlatformWalletManager.isIdentityTokenSyncing()`. */
    override fun isIdentityTokenSyncing(managerId: String?, promise: Promise) = calls.run(promise) {
        manager(managerId).isIdentityTokenSyncing()
    }

    /** `PlatformWalletManager.setIdentityTokenSyncInterval(seconds)`. */
    override fun setIdentityTokenSyncInterval(managerId: String?, seconds: String?, promise: Promise) =
        calls.run(promise) {
            val interval = TokensMarshal.ulong(Marshal.present(seconds, "seconds"), "seconds")
            manager(managerId).setIdentityTokenSyncInterval(interval)
            null
        }

    /** `PlatformWalletManager.lastIdentityTokenSyncUnixSeconds(identityId)`, in decimal. */
    override fun lastIdentityTokenSyncUnixSeconds(managerId: String?, identityId: String?, promise: Promise) =
        calls.run(promise) {
            val identity = identityIdBytes(identityId, "identityId")
            manager(managerId).lastIdentityTokenSyncUnixSeconds(identity).toString()
        }

    /** `PlatformWalletManager.syncIdentityTokensNow()`. */
    override fun syncIdentityTokensNow(managerId: String?, promise: Promise) = calls.run(promise) {
        manager(managerId).syncIdentityTokensNow()
        null
    }

    /** `PlatformWalletManager.registerIdentityForTokenSync(identityId, tokenIds)`. */
    override fun registerIdentityForTokenSync(
        managerId: String?,
        identityId: String?,
        tokenIds: ReadableArray?,
        promise: Promise,
    ) = calls.run(promise) {
        val identity = identityIdBytes(identityId, "identityId")
        val tokens = tokensIdList(tokenIds, "tokenIds")
        manager(managerId).registerIdentityForTokenSync(identity, tokens)
        null
    }

    /** `PlatformWalletManager.unregisterIdentityForTokenSync(identityId)`. */
    override fun unregisterIdentityForTokenSync(managerId: String?, identityId: String?, promise: Promise) =
        calls.run(promise) {
            val identity = identityIdBytes(identityId, "identityId")
            manager(managerId).unregisterIdentityForTokenSync(identity)
            null
        }

    /** `PlatformWalletManager.updateWatchedTokensForTokenSync(identityId, tokenIds)`. */
    override fun updateWatchedTokensForTokenSync(
        managerId: String?,
        identityId: String?,
        tokenIds: ReadableArray?,
        promise: Promise,
    ) = calls.run(promise) {
        val identity = identityIdBytes(identityId, "identityId")
        val tokens = tokensIdList(tokenIds, "tokenIds")
        manager(managerId).updateWatchedTokensForTokenSync(identity, tokens)
        null
    }

    /** `PlatformWalletManager.identityTokenSyncState(identityId)`; `null` where the SDK has none. */
    override fun identityTokenSyncState(managerId: String?, identityId: String?, promise: Promise) =
        calls.run(promise) {
            val identity = identityIdBytes(identityId, "identityId")
            manager(managerId).identityTokenSyncState(identity)?.let { map(TokensMarshal.syncSnapshot(it)) }
        }

    /** `PlatformWalletManager.allIdentityTokenSyncRows()`. */
    override fun allIdentityTokenSyncRows(managerId: String?, promise: Promise) = calls.run(promise) {
        array(manager(managerId).allIdentityTokenSyncRows().map(TokensMarshal::syncRow))
    }

    // ── Stored rows ────────────────────────────────────────────────────

    /** `TokenDao.getTokensByNetwork(networkRaw)` of the manager's network. */
    override fun storedTokens(managerId: String?, promise: Promise) = calls.run(promise) {
        val entry = entry(managerId)
        array(entry.database.tokenDao().getTokensByNetwork(entry.network.ffiValue).map(TokensMarshal::storedToken))
    }

    /** `TokenDao.observeBalancesByIdentity(identityId)`, its first value, the rows of the manager's network. */
    override fun storedTokenBalances(managerId: String?, identityId: String?, promise: Promise) = calls.run(promise) {
        val identity = identityIdBytes(identityId, "identityId")
        val entry = entry(managerId)
        val rows = entry.database.tokenDao().observeBalancesByIdentity(identity).first()
        array(rows.filter { it.networkRaw == entry.network.ffiValue }.map(TokensMarshal::storedBalance))
    }

    /** `TokenDao.observeHistoryByTokenOnNetwork(tokenId, networkRaw)` of the manager's network, its first value. */
    override fun storedTokenHistoryEvents(managerId: String?, tokenRowId: String?, promise: Promise) =
        calls.run(promise) {
            val row = Marshal.bytes(Marshal.present(tokenRowId, "tokenRowId"), "tokenRowId")
            val entry = entry(managerId)
            val rows = entry.database.tokenDao().observeHistoryByTokenOnNetwork(row, entry.network.ffiValue).first()
            array(rows.map(TokensMarshal::storedHistoryEvent))
        }

    // ── Token ids ──────────────────────────────────────────────────────

    /** `Sdk.tokenQueries.calculateTokenId(contractId, position)`, its base58 answer as hex. */
    override fun calculateTokenId(managerId: String?, contractId: String?, position: Double?, promise: Promise) =
        calls.run(promise) {
            val contract = Marshal.bytes(Marshal.present(contractId, "contractId"), "contractId", TokensMarshal.ID_LENGTH)
            val tokenPosition = Marshal.count(position, "position")
            entry(managerId).sdk.tokenQueries.calculateTokenId(TokensMarshal.base58(contract), tokenPosition)
                ?.let { TokensMarshal.hexOfBase58(it, "the token id") }
        }

    // ── Token actions ──────────────────────────────────────────────────

    /** `ManagedPlatformWallet.tokens.transfer(...)`. */
    override fun tokenTransfer(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { tokenTransfer(managerId, walletId, args, wantWaitResult = false) }

    /** [tokenTransfer] with `tokens.transferWithWaitResult`: `WalletWriteResult`. */
    override fun tokenTransferWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { tokenTransfer(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.tokenTransfer(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val given = TokensArgs.of(args, "args")
        val target = Target(given)
        val recipient = given.id("recipientId")
        val amount = given.ulong("amount")
        val note = given.optString("publicNote")
        val keyId = given.count("signingKeyId")
        val entry = entry(managerId)
        val tokens = entry.wallet(walletBytes).tokens
        if (!wantWaitResult) {
            val json = tokens.transfer(
                identityId = target.identityId,
                tokenContractId = target.contractId,
                tokenPosition = target.tokenPosition,
                recipientId = recipient,
                amount = amount,
                publicNote = note,
                signingKeyId = keyId,
                signerHandle = entry.manager.signerHandle,
            )
            return TokensMarshal.balances(json)?.let { map(it) }
        }
        val written = tokens.transferWithWaitResult(
            identityId = target.identityId,
            tokenContractId = target.contractId,
            tokenPosition = target.tokenPosition,
            recipientId = recipient,
            amount = amount,
            publicNote = note,
            signingKeyId = keyId,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteResult(TokensMarshal.balances(written.value), written.evidence))
    }

    /** `tokens.mint(...)`. */
    override fun tokenMint(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { tokenMint(managerId, walletId, args, wantWaitResult = false) }

    /** [tokenMint] with `tokens.mintWithWaitResult`: `WalletWriteResult`. */
    override fun tokenMintWithWaitResult(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { tokenMint(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.tokenMint(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val given = TokensArgs.of(args, "args")
        val target = Target(given)
        val recipient = given.optId("recipientId")
        val amount = given.ulong("amount")
        val note = given.optString("publicNote")
        val group = TokensMarshal.optionalGroupAction(given)
        val keyId = given.count("signingKeyId")
        val entry = entry(managerId)
        val tokens = entry.wallet(walletBytes).tokens
        if (!wantWaitResult) {
            val json = tokens.mint(
                identityId = target.identityId,
                tokenContractId = target.contractId,
                tokenPosition = target.tokenPosition,
                amount = amount,
                issuedToIdentityId = recipient,
                publicNote = note,
                groupAction = group,
                signingKeyId = keyId,
                signerHandle = entry.manager.signerHandle,
            )
            return TokensMarshal.balances(json)?.let { map(it) }
        }
        val written = tokens.mintWithWaitResult(
            identityId = target.identityId,
            tokenContractId = target.contractId,
            tokenPosition = target.tokenPosition,
            amount = amount,
            issuedToIdentityId = recipient,
            publicNote = note,
            groupAction = group,
            signingKeyId = keyId,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteResult(TokensMarshal.balances(written.value), written.evidence))
    }

    /** `tokens.burn(...)`. */
    override fun tokenBurn(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { tokenBurn(managerId, walletId, args, wantWaitResult = false) }

    /** [tokenBurn] with `tokens.burnWithWaitResult`: `WalletWriteResult`. */
    override fun tokenBurnWithWaitResult(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { tokenBurn(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.tokenBurn(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val given = TokensArgs.of(args, "args")
        val target = Target(given)
        val amount = given.ulong("amount")
        val note = given.optString("publicNote")
        val group = TokensMarshal.optionalGroupAction(given)
        val keyId = given.count("signingKeyId")
        val entry = entry(managerId)
        val tokens = entry.wallet(walletBytes).tokens
        if (!wantWaitResult) {
            val json = tokens.burn(
                identityId = target.identityId,
                tokenContractId = target.contractId,
                tokenPosition = target.tokenPosition,
                amount = amount,
                publicNote = note,
                groupAction = group,
                signingKeyId = keyId,
                signerHandle = entry.manager.signerHandle,
            )
            return TokensMarshal.balances(json)?.let { map(it) }
        }
        val written = tokens.burnWithWaitResult(
            identityId = target.identityId,
            tokenContractId = target.contractId,
            tokenPosition = target.tokenPosition,
            amount = amount,
            publicNote = note,
            groupAction = group,
            signingKeyId = keyId,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteResult(TokensMarshal.balances(written.value), written.evidence))
    }

    /** The arguments of freeze, unfreeze and destroy frozen funds. */
    private class FrozenIdentity(args: ReadableMap?) {
        private val given = TokensArgs.of(args, "args")
        val target = Target(given)
        val frozenIdentityId = given.id("frozenIdentityId")
        val note = given.optString("publicNote")
        val group = TokensMarshal.optionalGroupAction(given)
        val keyId = given.count("signingKeyId")
    }

    /** `tokens.freeze(...)`. */
    override fun tokenFreeze(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { tokenFreeze(managerId, walletId, args, wantWaitResult = false) }

    /** [tokenFreeze] with `tokens.freezeWithWaitResult`: the evidence alone, as the plain form returns nothing. */
    override fun tokenFreezeWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { tokenFreeze(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.tokenFreeze(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val input = FrozenIdentity(args)
        val entry = entry(managerId)
        val tokens = entry.wallet(walletBytes).tokens
        if (!wantWaitResult) {
            tokens.freeze(
                identityId = input.target.identityId,
                tokenContractId = input.target.contractId,
                tokenPosition = input.target.tokenPosition,
                frozenIdentityId = input.frozenIdentityId,
                publicNote = input.note,
                groupAction = input.group,
                signingKeyId = input.keyId,
                signerHandle = entry.manager.signerHandle,
            )
            return null
        }
        val evidence = tokens.freezeWithWaitResult(
            identityId = input.target.identityId,
            tokenContractId = input.target.contractId,
            tokenPosition = input.target.tokenPosition,
            frozenIdentityId = input.frozenIdentityId,
            publicNote = input.note,
            groupAction = input.group,
            signingKeyId = input.keyId,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    /** `tokens.unfreeze(...)`. */
    override fun tokenUnfreeze(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { tokenUnfreeze(managerId, walletId, args, wantWaitResult = false) }

    /** [tokenUnfreeze] with `tokens.unfreezeWithWaitResult`: the evidence alone, as the plain form returns nothing. */
    override fun tokenUnfreezeWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { tokenUnfreeze(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.tokenUnfreeze(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val input = FrozenIdentity(args)
        val entry = entry(managerId)
        val tokens = entry.wallet(walletBytes).tokens
        if (!wantWaitResult) {
            tokens.unfreeze(
                identityId = input.target.identityId,
                tokenContractId = input.target.contractId,
                tokenPosition = input.target.tokenPosition,
                frozenIdentityId = input.frozenIdentityId,
                publicNote = input.note,
                groupAction = input.group,
                signingKeyId = input.keyId,
                signerHandle = entry.manager.signerHandle,
            )
            return null
        }
        val evidence = tokens.unfreezeWithWaitResult(
            identityId = input.target.identityId,
            tokenContractId = input.target.contractId,
            tokenPosition = input.target.tokenPosition,
            frozenIdentityId = input.frozenIdentityId,
            publicNote = input.note,
            groupAction = input.group,
            signingKeyId = input.keyId,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    /** `tokens.destroyFrozenFunds(...)`. */
    override fun tokenDestroyFrozenFunds(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { tokenDestroyFrozenFunds(managerId, walletId, args, wantWaitResult = false) }

    /**
     * [tokenDestroyFrozenFunds] with `tokens.destroyFrozenFundsWithWaitResult`: the evidence alone, as the plain
     * form returns nothing.
     */
    override fun tokenDestroyFrozenFundsWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { tokenDestroyFrozenFunds(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.tokenDestroyFrozenFunds(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val input = FrozenIdentity(args)
        val entry = entry(managerId)
        val tokens = entry.wallet(walletBytes).tokens
        if (!wantWaitResult) {
            tokens.destroyFrozenFunds(
                identityId = input.target.identityId,
                tokenContractId = input.target.contractId,
                tokenPosition = input.target.tokenPosition,
                frozenIdentityId = input.frozenIdentityId,
                publicNote = input.note,
                groupAction = input.group,
                signingKeyId = input.keyId,
                signerHandle = entry.manager.signerHandle,
            )
            return null
        }
        val evidence = tokens.destroyFrozenFundsWithWaitResult(
            identityId = input.target.identityId,
            tokenContractId = input.target.contractId,
            tokenPosition = input.target.tokenPosition,
            frozenIdentityId = input.frozenIdentityId,
            publicNote = input.note,
            groupAction = input.group,
            signingKeyId = input.keyId,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    /** The arguments of pause and resume. */
    private class Emergency(args: ReadableMap?) {
        private val given = TokensArgs.of(args, "args")
        val target = Target(given)
        val note = given.optString("publicNote")
        val group = TokensMarshal.optionalGroupAction(given)
        val keyId = given.count("signingKeyId")
    }

    /** `tokens.pause(...)`. */
    override fun tokenPause(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { tokenPause(managerId, walletId, args, wantWaitResult = false) }

    /** [tokenPause] with `tokens.pauseWithWaitResult`: the evidence alone, as the plain form returns nothing. */
    override fun tokenPauseWithWaitResult(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { tokenPause(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.tokenPause(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val input = Emergency(args)
        val entry = entry(managerId)
        val tokens = entry.wallet(walletBytes).tokens
        if (!wantWaitResult) {
            tokens.pause(
                identityId = input.target.identityId,
                tokenContractId = input.target.contractId,
                tokenPosition = input.target.tokenPosition,
                publicNote = input.note,
                groupAction = input.group,
                signingKeyId = input.keyId,
                signerHandle = entry.manager.signerHandle,
            )
            return null
        }
        val evidence = tokens.pauseWithWaitResult(
            identityId = input.target.identityId,
            tokenContractId = input.target.contractId,
            tokenPosition = input.target.tokenPosition,
            publicNote = input.note,
            groupAction = input.group,
            signingKeyId = input.keyId,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    /** `tokens.resume(...)`. */
    override fun tokenResume(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { tokenResume(managerId, walletId, args, wantWaitResult = false) }

    /** [tokenResume] with `tokens.resumeWithWaitResult`: the evidence alone, as the plain form returns nothing. */
    override fun tokenResumeWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { tokenResume(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.tokenResume(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val input = Emergency(args)
        val entry = entry(managerId)
        val tokens = entry.wallet(walletBytes).tokens
        if (!wantWaitResult) {
            tokens.resume(
                identityId = input.target.identityId,
                tokenContractId = input.target.contractId,
                tokenPosition = input.target.tokenPosition,
                publicNote = input.note,
                groupAction = input.group,
                signingKeyId = input.keyId,
                signerHandle = entry.manager.signerHandle,
            )
            return null
        }
        val evidence = tokens.resumeWithWaitResult(
            identityId = input.target.identityId,
            tokenContractId = input.target.contractId,
            tokenPosition = input.target.tokenPosition,
            publicNote = input.note,
            groupAction = input.group,
            signingKeyId = input.keyId,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    /** `tokens.claim(...)`. */
    override fun tokenClaim(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { tokenClaim(managerId, walletId, args, wantWaitResult = false) }

    /** [tokenClaim] with `tokens.claimWithWaitResult`: the evidence alone, as the plain form returns nothing. */
    override fun tokenClaimWithWaitResult(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { tokenClaim(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.tokenClaim(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val given = TokensArgs.of(args, "args")
        val target = Target(given)
        val distribution = TokensMarshal.distributionType(given.string("distributionType"), "args.distributionType")
        val note = given.optString("publicNote")
        val keyId = given.count("signingKeyId")
        val entry = entry(managerId)
        val tokens = entry.wallet(walletBytes).tokens
        if (!wantWaitResult) {
            tokens.claim(
                identityId = target.identityId,
                tokenContractId = target.contractId,
                tokenPosition = target.tokenPosition,
                distributionType = distribution,
                publicNote = note,
                signingKeyId = keyId,
                signerHandle = entry.manager.signerHandle,
            )
            return null
        }
        val evidence = tokens.claimWithWaitResult(
            identityId = target.identityId,
            tokenContractId = target.contractId,
            tokenPosition = target.tokenPosition,
            distributionType = distribution,
            publicNote = note,
            signingKeyId = keyId,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    /** `tokens.setPrice(...)`. */
    override fun tokenSetPrice(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { tokenSetPrice(managerId, walletId, args, wantWaitResult = false) }

    /** [tokenSetPrice] with `tokens.setPriceWithWaitResult`: the evidence alone, as the plain form returns nothing. */
    override fun tokenSetPriceWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { tokenSetPrice(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.tokenSetPrice(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val given = TokensArgs.of(args, "args")
        val target = Target(given)
        val price = given.ulong("pricePerToken")
        val note = given.optString("publicNote")
        val group = TokensMarshal.optionalGroupAction(given)
        val keyId = given.count("signingKeyId")
        val entry = entry(managerId)
        val tokens = entry.wallet(walletBytes).tokens
        if (!wantWaitResult) {
            tokens.setPrice(
                identityId = target.identityId,
                tokenContractId = target.contractId,
                tokenPosition = target.tokenPosition,
                pricePerToken = price,
                publicNote = note,
                groupAction = group,
                signingKeyId = keyId,
                signerHandle = entry.manager.signerHandle,
            )
            return null
        }
        val evidence = tokens.setPriceWithWaitResult(
            identityId = target.identityId,
            tokenContractId = target.contractId,
            tokenPosition = target.tokenPosition,
            pricePerToken = price,
            publicNote = note,
            groupAction = group,
            signingKeyId = keyId,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    /** `tokens.setPriceTiers(...)`: the tiers in the order given. */
    override fun tokenSetPriceTiers(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { tokenSetPriceTiers(managerId, walletId, args, wantWaitResult = false) }

    /**
     * [tokenSetPriceTiers] with `tokens.setPriceTiersWithWaitResult`: the evidence alone, as the plain form
     * returns nothing.
     */
    override fun tokenSetPriceTiersWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { tokenSetPriceTiers(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.tokenSetPriceTiers(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val given = TokensArgs.of(args, "args")
        val target = Target(given)
        val tiers = given.objList("tiers").map { tier ->
            TokenPriceTier(minimumAmount = tier.ulong("minimumAmount"), pricePerToken = tier.ulong("pricePerToken"))
        }
        val note = given.optString("publicNote")
        val group = TokensMarshal.optionalGroupAction(given)
        val entry = entry(managerId)
        val tokens = entry.wallet(walletBytes).tokens
        if (!wantWaitResult) {
            tokens.setPriceTiers(
                identityId = target.identityId,
                tokenContractId = target.contractId,
                tokenPosition = target.tokenPosition,
                tiers = tiers,
                publicNote = note,
                groupAction = group,
                signerHandle = entry.manager.signerHandle,
            )
            return null
        }
        val evidence = tokens.setPriceTiersWithWaitResult(
            identityId = target.identityId,
            tokenContractId = target.contractId,
            tokenPosition = target.tokenPosition,
            tiers = tiers,
            publicNote = note,
            groupAction = group,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    /** `tokens.purchase(...)`. */
    override fun tokenPurchase(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { tokenPurchase(managerId, walletId, args, wantWaitResult = false) }

    /** [tokenPurchase] with `tokens.purchaseWithWaitResult`: the evidence alone, as the plain form returns nothing. */
    override fun tokenPurchaseWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { tokenPurchase(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.tokenPurchase(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val given = TokensArgs.of(args, "args")
        val target = Target(given)
        val amount = given.ulong("amount")
        val cost = given.ulong("expectedTotalCost")
        val keyId = given.count("signingKeyId")
        val entry = entry(managerId)
        val tokens = entry.wallet(walletBytes).tokens
        if (!wantWaitResult) {
            tokens.purchase(
                identityId = target.identityId,
                tokenContractId = target.contractId,
                tokenPosition = target.tokenPosition,
                amount = amount,
                expectedTotalCost = cost,
                signingKeyId = keyId,
                signerHandle = entry.manager.signerHandle,
            )
            return null
        }
        val evidence = tokens.purchaseWithWaitResult(
            identityId = target.identityId,
            tokenContractId = target.contractId,
            tokenPosition = target.tokenPosition,
            amount = amount,
            expectedTotalCost = cost,
            signingKeyId = keyId,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteEvidence(evidence))
    }

    /** `tokens.updateConfig(...)` with the [TokensMarshal.configChange] the arguments name. */
    override fun tokenUpdateConfig(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { tokenUpdateConfig(managerId, walletId, args, wantWaitResult = false) }

    /** [tokenUpdateConfig] with `tokens.updateConfigWithWaitResult`: `WalletWriteResult`. */
    override fun tokenUpdateConfigWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { tokenUpdateConfig(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.tokenUpdateConfig(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val given = TokensArgs.of(args, "args")
        val target = Target(given)
        val change = TokensMarshal.configChange(given.obj("change"))
        val note = given.optString("publicNote")
        val group = TokensMarshal.optionalGroupAction(given)
        val keyId = given.count("signingKeyId")
        val entry = entry(managerId)
        val tokens = entry.wallet(walletBytes).tokens
        if (!wantWaitResult) {
            val outcome = tokens.updateConfig(
                identityId = target.identityId,
                tokenContractId = target.contractId,
                tokenPosition = target.tokenPosition,
                change = change,
                publicNote = note,
                groupAction = group,
                signingKeyId = keyId,
                signerHandle = entry.manager.signerHandle,
            )
            return map(TokensMarshal.configOutcome(outcome))
        }
        val written = tokens.updateConfigWithWaitResult(
            identityId = target.identityId,
            tokenContractId = target.contractId,
            tokenPosition = target.tokenPosition,
            change = change,
            publicNote = note,
            groupAction = group,
            signingKeyId = keyId,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteResult(TokensMarshal.configOutcome(written.value), written.evidence))
    }

    /** `tokens.updateConfig(...)` in its co-sign form, the proposed change sent back as Rust gave it. */
    override fun tokenCoSignConfigUpdate(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) { tokenCoSignConfigUpdate(managerId, walletId, args, wantWaitResult = false) }

    /** [tokenCoSignConfigUpdate] with `tokens.updateConfigWithWaitResult` in its co-sign form: `WalletWriteResult`. */
    override fun tokenCoSignConfigUpdateWithWaitResult(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) { tokenCoSignConfigUpdate(managerId, walletId, args, wantWaitResult = true) }

    private suspend fun ModuleCalls.tokenCoSignConfigUpdate(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        wantWaitResult: Boolean,
    ): Any? {
        val walletBytes = walletIdBytes(walletId)
        val given = TokensArgs.of(args, "args")
        val target = Target(given)
        val proposed = given.obj("proposedChange")
        val change = TokenProposedConfigChange(ffiTag = proposed.uint8("ffiTag"), payloadJson = proposed.string("payloadJson"))
        val note = given.optString("publicNote")
        val groupPosition = given.count("groupPosition")
        val actionId = given.id("actionId")
        val entry = entry(managerId)
        val tokens = entry.wallet(walletBytes).tokens
        if (!wantWaitResult) {
            val outcome = tokens.updateConfig(
                identityId = target.identityId,
                tokenContractId = target.contractId,
                tokenPosition = target.tokenPosition,
                proposedChange = change,
                publicNote = note,
                groupPosition = groupPosition,
                actionId = actionId,
                signerHandle = entry.manager.signerHandle,
            )
            return map(TokensMarshal.configOutcome(outcome))
        }
        val written = tokens.updateConfigWithWaitResult(
            identityId = target.identityId,
            tokenContractId = target.contractId,
            tokenPosition = target.tokenPosition,
            proposedChange = change,
            publicNote = note,
            groupPosition = groupPosition,
            actionId = actionId,
            signerHandle = entry.manager.signerHandle,
        )
        return map(BatchMarshal.walletWriteResult(TokensMarshal.configOutcome(written.value), written.evidence))
    }

    /** `Sdk.persistProvenTokenBalances(...)` into the manager's database, as iOS persists into its main context. */
    override fun persistProvenTokenBalances(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = TokensArgs.of(args, "args")
            val contract = given.id("contractId")
            val position = given.count("tokenPosition")
            val row = given.bytes("tokenRowId")
            val balances = given.entries("balances") { balances, identity ->
                Marshal.bytes(identity, "${balances.path} key", TokensMarshal.ID_LENGTH) to balances.ulong(identity)
            }.map { it.second }
            val entry = entry(managerId)
            entry.sdk.persistProvenTokenBalances(entry.database, contract, position, row, balances)
            null
        }

    // ── Group actions ──────────────────────────────────────────────────

    /** `ManagedPlatformWallet.groups.pendingActions(...)`; an omitted limit is the SDK's own default, 0. */
    override fun tokenPendingGroupActions(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = TokensArgs.of(args, "args")
            val contract = given.id("contractId")
            val position = given.count("groupContractPosition")
            val status = walletStatus(given.string("status"))
            val start = given.optId("startAtActionId")
            val limit = given.optCount("limit") ?: 0
            val json = entry(managerId).wallet(walletBytes).groups.pendingActions(
                tokenContractId = contract, groupContractPosition = position, status = status,
                startAtActionId = start, limit = limit,
            )
            array(TokensMarshal.groupActions(json))
        }

    /** `groups.actionSigners(...)`. */
    override fun tokenGroupActionSigners(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = TokensArgs.of(args, "args")
            val contract = given.id("contractId")
            val position = given.count("groupContractPosition")
            val status = walletStatus(given.string("status"))
            val action = given.id("actionId")
            val json = entry(managerId).wallet(walletBytes).groups.actionSigners(
                tokenContractId = contract, groupContractPosition = position, status = status, actionId = action,
            )
            array(TokensMarshal.groupActionSigners(json))
        }

    private fun walletStatus(text: String): Groups.Status =
        if (TokensMarshal.groupStatus(text, "args.status") == 0) Groups.Status.ACTIVE else Groups.Status.CLOSED

    // ── Token history ──────────────────────────────────────────────────

    /** The paging fields of a history read. An omitted limit is the Kotlin SDK's own default, 0. */
    private class Paging(given: TokensArgs) {
        val startAfter = given.optId("startAfter")
        val limit = given.optCount("limit") ?: 0
    }

    /** `ManagedPlatformWallet.tokens.history(tokenId, kind, startAfter, limit)`. */
    override fun tokenHistory(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = TokensArgs.of(args, "args")
            val token = given.id("tokenId")
            val kind = TokensMarshal.historyKind(given.string("kind"), "args.kind")
            val paging = Paging(given)
            val page = entry(managerId).wallet(walletBytes).tokens.history(
                tokenId = token, kind = kind, startAfter = paging.startAfter, limit = paging.limit,
            )
            map(TokensMarshal.historyPage(page))
        }

    /** `tokens.history(tokenId, kind, role, identityId, startAfter, limit)`. */
    override fun tokenHistoryByIdentity(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = TokensArgs.of(args, "args")
            val token = given.id("tokenId")
            val kind = TokensMarshal.historyKind(given.string("kind"), "args.kind")
            val role = TokensMarshal.historyRole(given.string("role"), "args.role")
            val identity = given.id("identityId")
            val paging = Paging(given)
            val page = entry(managerId).wallet(walletBytes).tokens.history(
                tokenId = token, kind = kind, role = role, identityId = identity,
                startAfter = paging.startAfter, limit = paging.limit,
            )
            map(TokensMarshal.historyPage(page))
        }

    /** `tokens.emergencyActionHistory(tokenId, action, startAfter, limit)`. */
    override fun tokenEmergencyActionHistory(
        managerId: String?,
        walletId: String?,
        args: ReadableMap?,
        promise: Promise,
    ) = calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = TokensArgs.of(args, "args")
            val token = given.id("tokenId")
            val action = TokensMarshal.emergencyAction(given.string("action"), "args.action")
            val paging = Paging(given)
            val page = entry(managerId).wallet(walletBytes).tokens.emergencyActionHistory(
                tokenId = token, action = action, startAfter = paging.startAfter, limit = paging.limit,
            )
            map(TokensMarshal.historyPage(page))
        }

    /** `tokens.configUpdateHistory(tokenId, changeItemType, startAfter, limit)`. */
    override fun tokenConfigUpdateHistory(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = TokensArgs.of(args, "args")
            val token = given.id("tokenId")
            val item = given.uint8("changeItemType")
            val paging = Paging(given)
            val page = entry(managerId).wallet(walletBytes).tokens.configUpdateHistory(
                tokenId = token, changeItemType = item, startAfter = paging.startAfter, limit = paging.limit,
            )
            map(TokensMarshal.historyPage(page))
        }

    /** `TokenHistoryKind.isIndexedByDate()` and `isIndexedByIdentity(role)`, the Rust wallet's answers. */
    override fun tokenHistoryKindIndexes(kind: String?, promise: Promise) = calls.run(promise) {
        val historyKind = TokensMarshal.historyKind(Marshal.present(kind, "kind"), "kind")
        map(
            mapOf(
                "byDate" to historyKind.isIndexedByDate(),
                "byActor" to historyKind.isIndexedByIdentity(TokenHistoryRole.ACTOR),
                "bySubject" to historyKind.isIndexedByIdentity(TokenHistoryRole.SUBJECT),
            ),
        )
    }

    // ── Token and group queries ────────────────────────────────────────

    private fun base58List(ids: List<ByteArray>) = ids.map(TokensMarshal::base58)

    /** `Sdk.tokenQueries.identityTokenBalances(identityId, tokenIds)`, its JSON text unchanged. */
    override fun getIdentityTokenBalances(managerId: String?, identityId: String?, tokenIds: ReadableArray?, promise: Promise) =
        calls.run(promise) {
            val identity = identityIdBytes(identityId, "identityId")
            val tokens = tokensIdList(tokenIds, "tokenIds")
            entry(managerId).sdk.tokenQueries.identityTokenBalances(TokensMarshal.base58(identity), base58List(tokens))
        }

    /** `tokenQueries.identitiesTokenBalances(identityIds, tokenId)`, its JSON text unchanged. */
    override fun getIdentitiesTokenBalances(managerId: String?, identityIds: ReadableArray?, tokenId: String?, promise: Promise) =
        calls.run(promise) {
            val identities = tokensIdList(identityIds, "identityIds")
            val token = Marshal.bytes(Marshal.present(tokenId, "tokenId"), "tokenId", TokensMarshal.ID_LENGTH)
            entry(managerId).sdk.tokenQueries.identitiesTokenBalances(base58List(identities), TokensMarshal.base58(token))
        }

    /**
     * `tokenQueries.identityTokenInfos(identityId, tokenIds)`, its JSON text
     * unchanged. Platform's query takes no page and the Kotlin call has no
     * `limit` or `offset`, so either one given is refused as not available
     * on Android (the Swift SDK refuses them too).
     */
    override fun getIdentityTokenInfos(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = TokensArgs.of(args, "args")
        val identity = given.id("identityId")
        val tokens = given.optIdList("tokenIds")
        for (key in listOf("limit", "offset")) {
            if (given.optCount(key) != null) {
                unavailable(
                    "getIdentityTokenInfos with args.$key",
                    "$key for identityTokenInfos (Platform's identity token infos query takes no page)",
                )
            }
        }
        entry(managerId).sdk.tokenQueries.identityTokenInfos(TokensMarshal.base58(identity), tokens?.let(::base58List))
    }

    /** `tokenQueries.identitiesTokenInfos(identityIds, tokenId)`, its JSON text unchanged. */
    override fun getIdentitiesTokenInfos(managerId: String?, identityIds: ReadableArray?, tokenId: String?, promise: Promise) =
        calls.run(promise) {
            val identities = tokensIdList(identityIds, "identityIds")
            val token = Marshal.bytes(Marshal.present(tokenId, "tokenId"), "tokenId", TokensMarshal.ID_LENGTH)
            entry(managerId).sdk.tokenQueries.identitiesTokenInfos(base58List(identities), TokensMarshal.base58(token))
        }

    /** `tokenQueries.statuses(tokenIds)`, its JSON text unchanged. */
    override fun getTokenStatuses(managerId: String?, tokenIds: ReadableArray?, promise: Promise) = calls.run(promise) {
        val tokens = tokensIdList(tokenIds, "tokenIds")
        entry(managerId).sdk.tokenQueries.statuses(base58List(tokens))
    }

    /** `tokenQueries.directPurchasePrices(tokenIds)`, its JSON text unchanged. */
    override fun getTokenDirectPurchasePrices(managerId: String?, tokenIds: ReadableArray?, promise: Promise) =
        calls.run(promise) {
            val tokens = tokensIdList(tokenIds, "tokenIds")
            entry(managerId).sdk.tokenQueries.directPurchasePrices(base58List(tokens))
        }

    /** `tokenQueries.perpetualDistributionLastClaim(tokenId, identityId)`, its JSON text unchanged. */
    override fun getTokenPerpetualDistributionLastClaim(
        managerId: String?,
        identityId: String?,
        tokenId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val identity = identityIdBytes(identityId, "identityId")
        val token = Marshal.bytes(Marshal.present(tokenId, "tokenId"), "tokenId", TokensMarshal.ID_LENGTH)
        entry(managerId).sdk.tokenQueries.perpetualDistributionLastClaim(
            TokensMarshal.base58(token),
            TokensMarshal.base58(identity),
        )
    }

    /** `tokenQueries.totalSupply(tokenId)`: Rust's decimal text. */
    override fun getTokenTotalSupply(managerId: String?, tokenId: String?, promise: Promise) = calls.run(promise) {
        val token = Marshal.bytes(Marshal.present(tokenId, "tokenId"), "tokenId", TokensMarshal.ID_LENGTH)
        entry(managerId).sdk.tokenQueries.totalSupply(TokensMarshal.base58(token))
    }

    /**
     * `tokenQueries.preProgrammedDistributions(...)`, its JSON text unchanged.
     * Omitted paging fields are the Kotlin SDK's own defaults for them (0, no
     * recipient, `true`, 0), the same as the Swift SDK's. `startTimeMs` is an
     * unsigned 64-bit value, as both SDKs take it.
     */
    override fun getTokenPreProgrammedDistributions(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = TokensArgs.of(args, "args")
            val token = given.id("tokenId")
            val startTimeMs = given.optULong("startTimeMs") ?: 0uL
            val startRecipient = given.optId("startRecipient")
            val included = given.optBool("startRecipientIncluded") ?: true
            val limit = given.optCount("limit") ?: 0
            entry(managerId).sdk.tokenQueries.preProgrammedDistributions(
                tokenId = TokensMarshal.base58(token),
                startTimeMs = startTimeMs,
                startRecipient = startRecipient?.let(TokensMarshal::base58),
                startRecipientIncluded = included,
                limit = limit,
            )
        }

    /** `Sdk.groups.info(contractId, groupContractPosition)`, its JSON text unchanged. */
    override fun getGroupInfo(managerId: String?, contractId: String?, groupContractPosition: Double?, promise: Promise) =
        calls.run(promise) {
            val contract = Marshal.bytes(Marshal.present(contractId, "contractId"), "contractId", TokensMarshal.ID_LENGTH)
            val position = Marshal.count(groupContractPosition, "groupContractPosition")
            entry(managerId).sdk.groups.info(TokensMarshal.base58(contract), position)
        }

    /**
     * `groups.infos(...)`, its JSON text unchanged. An omitted start position
     * starts at the contract's first group; an omitted count is the SDK's own
     * default, 0 (Platform's).
     */
    override fun getGroupInfos(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = TokensArgs.of(args, "args")
        val contract = given.id("contractId")
        val start = given.optCount("startAtGroupContractPosition")
        val included = given.bool("startGroupContractPositionIncluded")
        val count = given.optCount("count") ?: 0
        entry(managerId).sdk.groups.infos(
            contractId = TokensMarshal.base58(contract),
            startAtGroupContractPosition = start,
            startGroupContractPositionIncluded = included,
            limit = count,
        )
    }

    /** `groups.actions(...)`, its JSON text unchanged. An omitted count is the SDK's own default, 0. */
    override fun getGroupActions(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = TokensArgs.of(args, "args")
        val contract = given.id("contractId")
        val position = given.count("groupContractPosition")
        val status = TokensMarshal.groupStatus(given.string("status"), "args.status")
        val start = given.optId("startActionId")
        val included = given.bool("startActionIdIncluded")
        val count = given.optCount("count") ?: 0
        entry(managerId).sdk.groups.actions(
            contractId = TokensMarshal.base58(contract),
            groupContractPosition = position,
            status = status,
            startAtActionId = start?.let(TokensMarshal::base58),
            limit = count,
            startAtActionIdIncluded = included,
        )
    }

    /** `groups.actionSigners(...)`, its JSON text unchanged. */
    override fun getGroupActionSigners(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = TokensArgs.of(args, "args")
        val contract = given.id("contractId")
        val position = given.count("groupContractPosition")
        val status = TokensMarshal.groupStatus(given.string("status"), "args.status")
        val action = given.id("actionId")
        entry(managerId).sdk.groups.actionSigners(
            contractId = TokensMarshal.base58(contract),
            groupContractPosition = position,
            status = status,
            actionId = TokensMarshal.base58(action),
        )
    }

    /** `groups.contractGroupInfo(contractGroupId)`, ids as hex; `null` where the SDK returns none. */
    override fun getContractGroupInfo(managerId: String?, contractGroupId: String?, promise: Promise) =
        calls.run(promise) {
            val group = Marshal.bytes(
                Marshal.present(contractGroupId, "contractGroupId"),
                "contractGroupId",
                TokensMarshal.ID_LENGTH,
            )
            entry(managerId).sdk.groups.contractGroupInfo(TokensMarshal.base58(group))
                ?.let { map(TokensMarshal.contractGroupInfo(it)) }
        }

    // ── Batch transactions ─────────────────────────────────────────────

    /**
     * `PlatformWalletManager.executeBatch(walletId, identityId, items, userFeeIncrease)`.
     * A batch that went through resolves with its result, or with the reason
     * its outcome could not be read ([BatchMarshal.outcome]).
     * A failure is the SDK's `BatchException`, whose signed batch and
     * `mayStillExecute` the rejection carries ([ErrorInfo.ofBatch]).
     */
    override fun executeBatch(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = TokensArgs.of(args, "args")
            val identity = given.id("identityId")
            val items = BatchMarshal.items(given)
            val feeIncrease = given.optUInt16("userFeeIncrease")
            val manager = manager(managerId)
            // An omitted fee increase leaves the Kotlin SDK's own default.
            val outcome = if (feeIncrease == null) {
                manager.executeBatch(walletBytes, identity, items)
            } else {
                manager.executeBatch(walletBytes, identity, items, feeIncrease.toUShort())
            }
            map(BatchMarshal.outcome(outcome))
        }

    /** `PlatformWalletManager.listPendingBatches(walletId, identityId)`. */
    override fun listPendingBatches(managerId: String?, walletId: String?, identityId: String?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val identity = identityIdBytes(identityId, "identityId")
            array(manager(managerId).listPendingBatches(walletBytes, identity).map(BatchMarshal::intent))
        }

    /** `PlatformWalletManager.resolvePendingBatch(walletId, identityId, intentId)`, the intent id as hex. */
    override fun resolvePendingBatch(
        managerId: String?,
        walletId: String?,
        identityId: String?,
        intentId: String?,
        promise: Promise,
    ) = calls.run(promise) {
        val walletBytes = walletIdBytes(walletId)
        val identity = identityIdBytes(identityId, "identityId")
        val intent = Marshal.bytes(Marshal.present(intentId, "intentId"), "intentId", TokensMarshal.ID_LENGTH)
        map(BatchMarshal.intent(manager(managerId).resolvePendingBatch(walletBytes, identity, Marshal.hex(intent))))
    }

    companion object {
        const val NAME = NativeDashSdkTokensSpec.NAME
    }
}
