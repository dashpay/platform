package org.dashfoundation.dashsdk.reactnative

import com.facebook.react.bridge.Promise
import com.facebook.react.bridge.ReactApplicationContext
import com.facebook.react.bridge.ReadableArray
import com.facebook.react.bridge.ReadableMap
import kotlinx.coroutines.flow.first
import org.dashfoundation.dashsdk.batch.executeBatch
import org.dashfoundation.dashsdk.batch.listPendingBatches
import org.dashfoundation.dashsdk.batch.resolvePendingBatch
import org.dashfoundation.dashsdk.tokens.Groups
import org.dashfoundation.dashsdk.tokens.TokenConfigChange

/**
 * The tokens area's module, `DashSdkTokens`: the codegen spec of
 * `src/NativeDashSdkTokens.ts` over the Kotlin SDK, built as
 * [DashSdkWalletModule] describes. Every argument is read first
 * ([TokensArgs], [TokensMarshal]), then one SDK call is made and its result
 * converted. Token actions sign with the manager's `signerHandle`, on the
 * loaded wallet the call names.
 *
 * A call the Kotlin SDK has no method for still reads its arguments, then
 * rejects with a `bridge` error saying so ([Unavailable]): the React Native
 * app on Android then matches KotlinExampleApp, which lacks it too.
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
        val tokenPosition = args.uint16("tokenPosition")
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

    override fun isIdentityTokenSyncing(managerId: String?, promise: Promise) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        unavailable("isIdentityTokenSyncing", "isIdentityTokenSyncing")
    }

    override fun setIdentityTokenSyncInterval(managerId: String?, seconds: String?, promise: Promise) =
        calls.run(promise) {
            Marshal.present(managerId, "managerId")
            TokensMarshal.ulong(Marshal.present(seconds, "seconds"), "seconds")
            unavailable("setIdentityTokenSyncInterval", "setIdentityTokenSyncInterval")
        }

    override fun lastIdentityTokenSyncUnixSeconds(managerId: String?, identityId: String?, promise: Promise) =
        calls.run(promise) {
            Marshal.present(managerId, "managerId")
            identityIdBytes(identityId, "identityId")
            unavailable("lastIdentityTokenSyncUnixSeconds", "lastIdentityTokenSyncUnixSeconds")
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

    override fun unregisterIdentityForTokenSync(managerId: String?, identityId: String?, promise: Promise) =
        calls.run(promise) {
            Marshal.present(managerId, "managerId")
            identityIdBytes(identityId, "identityId")
            unavailable("unregisterIdentityForTokenSync", "unregisterIdentityForTokenSync")
        }

    override fun updateWatchedTokensForTokenSync(
        managerId: String?,
        identityId: String?,
        tokenIds: ReadableArray?,
        promise: Promise,
    ) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        identityIdBytes(identityId, "identityId")
        tokensIdList(tokenIds, "tokenIds")
        unavailable("updateWatchedTokensForTokenSync", "updateWatchedTokensForTokenSync")
    }

    override fun identityTokenSyncState(managerId: String?, identityId: String?, promise: Promise) =
        calls.run(promise) {
            Marshal.present(managerId, "managerId")
            identityIdBytes(identityId, "identityId")
            unavailable("identityTokenSyncState", "identityTokenSyncState")
        }

    override fun allIdentityTokenSyncRows(managerId: String?, promise: Promise) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        unavailable("allIdentityTokenSyncRows", "allIdentityTokenSyncRows")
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

    /**
     * `TokenDao.observeHistoryByToken(tokenId)`, its first value, when the
     * token row is on the manager's network ([TokensMarshal.storedTokenOnNetwork]
     * over `TokenDao.getTokenById` and `DataContractDao.getById`); no rows
     * otherwise. The Kotlin SDK's history query is not scoped to a network.
     */
    override fun storedTokenHistoryEvents(managerId: String?, tokenRowId: String?, promise: Promise) =
        calls.run(promise) {
            val row = Marshal.bytes(Marshal.present(tokenRowId, "tokenRowId"), "tokenRowId")
            val entry = entry(managerId)
            val tokens = entry.database.tokenDao()
            val token = tokens.getTokenById(row)
            val contract = token?.let { entry.database.dataContractDao().getById(it.contractId) }
            val rows = if (TokensMarshal.storedTokenOnNetwork(token, contract, entry.network.ffiValue)) {
                tokens.observeHistoryByToken(row).first()
            } else {
                emptyList()
            }
            array(rows.map(TokensMarshal::storedHistoryEvent))
        }

    // ── Token ids ──────────────────────────────────────────────────────

    /** `Sdk.tokenQueries.calculateTokenId(contractId, position)`, its base58 answer as hex. */
    override fun calculateTokenId(managerId: String?, contractId: String?, position: Double?, promise: Promise) =
        calls.run(promise) {
            val contract = Marshal.bytes(Marshal.present(contractId, "contractId"), "contractId", TokensMarshal.ID_LENGTH)
            val tokenPosition = TokensMarshal.uint16(position, "position")
            entry(managerId).sdk.tokenQueries.calculateTokenId(TokensMarshal.base58(contract), tokenPosition)
                ?.let { TokensMarshal.hexOfBase58(it, "the token id") }
        }

    // ── Token actions ──────────────────────────────────────────────────

    /** `ManagedPlatformWallet.tokens.transfer(...)`. */
    override fun tokenTransfer(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = TokensArgs.of(args, "args")
            val target = Target(given)
            val recipient = given.id("recipientId")
            val amount = given.ulong("amount")
            val note = given.optString("publicNote")
            val keyId = given.count("signingKeyId")
            val entry = entry(managerId)
            val json = entry.wallet(walletBytes).tokens.transfer(
                identityId = target.identityId, tokenContractId = target.contractId,
                tokenPosition = target.tokenPosition, recipientId = recipient, amount = amount, publicNote = note,
                signingKeyId = keyId, signerHandle = entry.manager.signerHandle,
            )
            TokensMarshal.balances(json)?.let { map(it) }
        }

    /** `tokens.mint(...)`. */
    override fun tokenMint(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = TokensArgs.of(args, "args")
            val target = Target(given)
            val recipient = given.optId("recipientId")
            val amount = given.ulong("amount")
            val note = given.optString("publicNote")
            val group = TokensMarshal.optionalGroupAction(given)
            val keyId = given.count("signingKeyId")
            val entry = entry(managerId)
            val json = entry.wallet(walletBytes).tokens.mint(
                identityId = target.identityId, tokenContractId = target.contractId,
                tokenPosition = target.tokenPosition, amount = amount, issuedToIdentityId = recipient,
                publicNote = note, groupAction = group, signingKeyId = keyId,
                signerHandle = entry.manager.signerHandle,
            )
            TokensMarshal.balances(json)?.let { map(it) }
        }

    /** `tokens.burn(...)`. */
    override fun tokenBurn(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = TokensArgs.of(args, "args")
            val target = Target(given)
            val amount = given.ulong("amount")
            val note = given.optString("publicNote")
            val group = TokensMarshal.optionalGroupAction(given)
            val keyId = given.count("signingKeyId")
            val entry = entry(managerId)
            val json = entry.wallet(walletBytes).tokens.burn(
                identityId = target.identityId, tokenContractId = target.contractId,
                tokenPosition = target.tokenPosition, amount = amount, publicNote = note, groupAction = group,
                signingKeyId = keyId, signerHandle = entry.manager.signerHandle,
            )
            TokensMarshal.balances(json)?.let { map(it) }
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
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val input = FrozenIdentity(args)
            val entry = entry(managerId)
            entry.wallet(walletBytes).tokens.freeze(
                identityId = input.target.identityId, tokenContractId = input.target.contractId,
                tokenPosition = input.target.tokenPosition, frozenIdentityId = input.frozenIdentityId,
                publicNote = input.note, groupAction = input.group, signingKeyId = input.keyId,
                signerHandle = entry.manager.signerHandle,
            )
            null
        }

    /** `tokens.unfreeze(...)`. */
    override fun tokenUnfreeze(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val input = FrozenIdentity(args)
            val entry = entry(managerId)
            entry.wallet(walletBytes).tokens.unfreeze(
                identityId = input.target.identityId, tokenContractId = input.target.contractId,
                tokenPosition = input.target.tokenPosition, frozenIdentityId = input.frozenIdentityId,
                publicNote = input.note, groupAction = input.group, signingKeyId = input.keyId,
                signerHandle = entry.manager.signerHandle,
            )
            null
        }

    /** `tokens.destroyFrozenFunds(...)`. */
    override fun tokenDestroyFrozenFunds(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val input = FrozenIdentity(args)
            val entry = entry(managerId)
            entry.wallet(walletBytes).tokens.destroyFrozenFunds(
                identityId = input.target.identityId, tokenContractId = input.target.contractId,
                tokenPosition = input.target.tokenPosition, frozenIdentityId = input.frozenIdentityId,
                publicNote = input.note, groupAction = input.group, signingKeyId = input.keyId,
                signerHandle = entry.manager.signerHandle,
            )
            null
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
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val input = Emergency(args)
            val entry = entry(managerId)
            entry.wallet(walletBytes).tokens.pause(
                identityId = input.target.identityId, tokenContractId = input.target.contractId,
                tokenPosition = input.target.tokenPosition, publicNote = input.note, groupAction = input.group,
                signingKeyId = input.keyId, signerHandle = entry.manager.signerHandle,
            )
            null
        }

    /** `tokens.resume(...)`. */
    override fun tokenResume(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val input = Emergency(args)
            val entry = entry(managerId)
            entry.wallet(walletBytes).tokens.resume(
                identityId = input.target.identityId, tokenContractId = input.target.contractId,
                tokenPosition = input.target.tokenPosition, publicNote = input.note, groupAction = input.group,
                signingKeyId = input.keyId, signerHandle = entry.manager.signerHandle,
            )
            null
        }

    /** `tokens.claim(...)`. */
    override fun tokenClaim(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = TokensArgs.of(args, "args")
            val target = Target(given)
            val distribution = TokensMarshal.distributionType(given.string("distributionType"), "args.distributionType")
            val note = given.optString("publicNote")
            val keyId = given.count("signingKeyId")
            val entry = entry(managerId)
            entry.wallet(walletBytes).tokens.claim(
                identityId = target.identityId, tokenContractId = target.contractId,
                tokenPosition = target.tokenPosition, distributionType = distribution, publicNote = note,
                signingKeyId = keyId, signerHandle = entry.manager.signerHandle,
            )
            null
        }

    /** `tokens.setPrice(...)`. */
    override fun tokenSetPrice(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = TokensArgs.of(args, "args")
            val target = Target(given)
            val price = given.ulong("pricePerToken")
            val note = given.optString("publicNote")
            val group = TokensMarshal.optionalGroupAction(given)
            val keyId = given.count("signingKeyId")
            val entry = entry(managerId)
            entry.wallet(walletBytes).tokens.setPrice(
                identityId = target.identityId, tokenContractId = target.contractId,
                tokenPosition = target.tokenPosition, pricePerToken = price, publicNote = note, groupAction = group,
                signingKeyId = keyId, signerHandle = entry.manager.signerHandle,
            )
            null
        }

    /** Not available: the Kotlin SDK has no price tiers. The arguments are read first, as on iOS. */
    override fun tokenSetPriceTiers(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            Marshal.present(managerId, "managerId")
            walletIdBytes(walletId)
            val given = TokensArgs.of(args, "args")
            Target(given)
            given.objList("tiers").forEach { tier ->
                tier.ulong("minimumAmount")
                tier.ulong("pricePerToken")
            }
            given.optString("publicNote")
            TokensMarshal.optionalGroupAction(given)
            unavailable("tokenSetPriceTiers", "price tiers (Tokens.setPrice takes one price)")
        }

    /** `tokens.purchase(...)`. */
    override fun tokenPurchase(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = TokensArgs.of(args, "args")
            val target = Target(given)
            val amount = given.ulong("amount")
            val cost = given.ulong("expectedTotalCost")
            val keyId = given.count("signingKeyId")
            val entry = entry(managerId)
            entry.wallet(walletBytes).tokens.purchase(
                identityId = target.identityId, tokenContractId = target.contractId,
                tokenPosition = target.tokenPosition, amount = amount, expectedTotalCost = cost,
                signingKeyId = keyId, signerHandle = entry.manager.signerHandle,
            )
            null
        }

    /**
     * `tokens.updateConfig(...)` with `TokenConfigChange.MaxSupply`, the only
     * change the Kotlin SDK has. Every other kind is read as on iOS and then
     * refused.
     */
    override fun tokenUpdateConfig(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = TokensArgs.of(args, "args")
            val target = Target(given)
            val (kind, maxSupply) = TokensMarshal.configChange(given.obj("change"))
            val note = given.optString("publicNote")
            val group = TokensMarshal.optionalGroupAction(given)
            val keyId = given.count("signingKeyId")
            if (kind != "maxSupply") {
                Marshal.present(managerId, "managerId")
                unavailable("tokenUpdateConfig of a $kind change", "TokenConfigChange for it (only MaxSupply)")
            }
            val entry = entry(managerId)
            val outcome = entry.wallet(walletBytes).tokens.updateConfig(
                identityId = target.identityId, tokenContractId = target.contractId,
                tokenPosition = target.tokenPosition, change = TokenConfigChange.MaxSupply(maxSupply),
                publicNote = note, groupAction = group, signingKeyId = keyId,
                signerHandle = entry.manager.signerHandle,
            )
            map(TokensMarshal.configOutcome(outcome))
        }

    /** Not available: the Kotlin SDK cannot send a proposed change back. The arguments are read first, as on iOS. */
    override fun tokenCoSignConfigUpdate(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            Marshal.present(managerId, "managerId")
            walletIdBytes(walletId)
            val given = TokensArgs.of(args, "args")
            Target(given)
            val proposed = given.obj("proposedChange")
            proposed.uint8("ffiTag")
            proposed.string("payloadJson")
            given.optString("publicNote")
            given.uint16("groupPosition")
            given.id("actionId")
            unavailable("tokenCoSignConfigUpdate", "co-signing of a proposed TokenConfigChange")
        }

    /** Not available: the Kotlin SDK has no persistProvenTokenBalances. The arguments are read first, as on iOS. */
    override fun persistProvenTokenBalances(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            Marshal.present(managerId, "managerId")
            val given = TokensArgs.of(args, "args")
            given.id("contractId")
            given.uint16("tokenPosition")
            given.bytes("tokenRowId")
            given.entries("balances") { balances, identity ->
                Marshal.bytes(identity, "${balances.path} key", TokensMarshal.ID_LENGTH)
                balances.ulong(identity)
            }
            unavailable("persistProvenTokenBalances", "persistProvenTokenBalances")
        }

    // ── Group actions ──────────────────────────────────────────────────

    /** `ManagedPlatformWallet.groups.pendingActions(...)`; an omitted limit is the SDK's own default, 0. */
    override fun tokenPendingGroupActions(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val walletBytes = walletIdBytes(walletId)
            val given = TokensArgs.of(args, "args")
            val contract = given.id("contractId")
            val position = given.uint16("groupContractPosition")
            val status = walletStatus(given.string("status"))
            val start = given.optId("startAtActionId")
            val limit = given.optUInt16("limit") ?: 0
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
            val position = given.uint16("groupContractPosition")
            val status = walletStatus(given.string("status"))
            val action = given.id("actionId")
            val json = entry(managerId).wallet(walletBytes).groups.actionSigners(
                tokenContractId = contract, groupContractPosition = position, status = status, actionId = action,
            )
            array(TokensMarshal.groupActionSigners(json))
        }

    private fun walletStatus(text: String): Groups.Status =
        if (TokensMarshal.groupStatus(text, "args.status") == 0) Groups.Status.ACTIVE else Groups.Status.CLOSED

    // ── Token history: not in the Kotlin SDK ───────────────────────────

    private fun historyArgs(managerId: String?, walletId: String?, args: ReadableMap?): TokensArgs {
        Marshal.present(managerId, "managerId")
        calls.walletIdBytes(walletId)
        val given = TokensArgs.of(args, "args")
        given.id("tokenId")
        given.optId("startAfter")
        given.optCount("limit")
        return given
    }

    /** The history kind, checked against the names iOS knows, as iOS checks it. */
    private fun historyKind(given: TokensArgs) =
        TokensMarshal.namedCase(given.string("kind"), "args.kind", TokensMarshal.HISTORY_KINDS)

    override fun tokenHistory(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            historyKind(historyArgs(managerId, walletId, args))
            unavailable("tokenHistory", "token history")
        }

    override fun tokenHistoryByIdentity(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = historyArgs(managerId, walletId, args)
            historyKind(given)
            TokensMarshal.namedCase(given.string("role"), "args.role", TokensMarshal.HISTORY_ROLES)
            given.id("identityId")
            unavailable("tokenHistoryByIdentity", "token history")
        }

    override fun tokenEmergencyActionHistory(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = historyArgs(managerId, walletId, args)
            TokensMarshal.namedCase(given.string("action"), "args.action", TokensMarshal.HISTORY_EMERGENCY_ACTIONS)
            unavailable("tokenEmergencyActionHistory", "token history")
        }

    override fun tokenConfigUpdateHistory(managerId: String?, walletId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            historyArgs(managerId, walletId, args).uint8("changeItemType")
            unavailable("tokenConfigUpdateHistory", "token history")
        }

    override fun tokenHistoryKindIndexes(kind: String?, promise: Promise) = calls.run(promise) {
        TokensMarshal.namedCase(Marshal.present(kind, "kind"), "kind", TokensMarshal.HISTORY_KINDS)
        unavailable("tokenHistoryKindIndexes", "token history")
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

    override fun getIdentitiesTokenBalances(managerId: String?, identityIds: ReadableArray?, tokenId: String?, promise: Promise) =
        calls.run(promise) {
            Marshal.present(managerId, "managerId")
            tokensIdList(identityIds, "identityIds")
            Marshal.bytes(Marshal.present(tokenId, "tokenId"), "tokenId", TokensMarshal.ID_LENGTH)
            unavailable("getIdentitiesTokenBalances", "identities token balances query")
        }

    override fun getIdentityTokenInfos(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        val given = TokensArgs.of(args, "args")
        given.id("identityId")
        given.optIdList("tokenIds")
        given.optCount("limit")
        given.optCount("offset")
        unavailable("getIdentityTokenInfos", "identity token infos query")
    }

    override fun getIdentitiesTokenInfos(managerId: String?, identityIds: ReadableArray?, tokenId: String?, promise: Promise) =
        calls.run(promise) {
            Marshal.present(managerId, "managerId")
            tokensIdList(identityIds, "identityIds")
            Marshal.bytes(Marshal.present(tokenId, "tokenId"), "tokenId", TokensMarshal.ID_LENGTH)
            unavailable("getIdentitiesTokenInfos", "identities token infos query")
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
     * recipient, `true`, 0), the same as the Swift SDK's. The Kotlin SDK
     * takes `startTimeMs` as a signed `Long`, so a value above 2^63 - 1 is
     * refused with a `bridge` error naming that limit
     * ([TokensMarshal.signedLong]); the Swift SDK takes the full `UInt64`.
     */
    override fun getTokenPreProgrammedDistributions(managerId: String?, args: ReadableMap?, promise: Promise) =
        calls.run(promise) {
            val given = TokensArgs.of(args, "args")
            val token = given.id("tokenId")
            val startTimeMs = given.optLong("startTimeMs") ?: 0L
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

    // Group positions and the group action page size are read as whole
    // numbers from 0 to 65535: the Kotlin SDK takes them as `Int` and its
    // JNI layer narrows them to `u16`, so a larger number would silently ask
    // for a different group or page.

    /** `Sdk.groups.info(contractId, groupContractPosition)`, its JSON text unchanged. */
    override fun getGroupInfo(managerId: String?, contractId: String?, groupContractPosition: Double?, promise: Promise) =
        calls.run(promise) {
            val contract = Marshal.bytes(Marshal.present(contractId, "contractId"), "contractId", TokensMarshal.ID_LENGTH)
            val position = TokensMarshal.uint16(groupContractPosition, "groupContractPosition")
            entry(managerId).sdk.groups.info(TokensMarshal.base58(contract), position)
        }

    override fun getGroupInfos(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        Marshal.present(managerId, "managerId")
        val given = TokensArgs.of(args, "args")
        given.id("contractId")
        given.optUInt16("startAtGroupContractPosition")
        given.bool("startGroupContractPositionIncluded")
        given.optCount("count")
        unavailable("getGroupInfos", "group infos query")
    }

    /**
     * `groups.actions(...)`, its JSON text unchanged. `startActionIdIncluded`
     * must be `true`: the Kotlin call has no such parameter and always
     * includes the start action, so `false` is refused. An omitted count is
     * the SDK's own default, 0.
     */
    override fun getGroupActions(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = TokensArgs.of(args, "args")
        val contract = given.id("contractId")
        val position = given.uint16("groupContractPosition")
        val status = TokensMarshal.groupStatus(given.string("status"), "args.status")
        val start = given.optId("startActionId")
        val count = given.optUInt16("count") ?: 0
        TokensMarshal.startAlwaysIncluded(
            given, "startActionIdIncluded", "getGroupActions",
            "paging that leaves the start action out (groups.actions always includes startAtActionId)",
        )
        entry(managerId).sdk.groups.actions(
            contractId = TokensMarshal.base58(contract),
            groupContractPosition = position,
            status = status,
            startAtActionId = start?.let(TokensMarshal::base58),
            limit = count,
        )
    }

    /** `groups.actionSigners(...)`, its JSON text unchanged. */
    override fun getGroupActionSigners(managerId: String?, args: ReadableMap?, promise: Promise) = calls.run(promise) {
        val given = TokensArgs.of(args, "args")
        val contract = given.id("contractId")
        val position = given.uint16("groupContractPosition")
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
            val result = if (feeIncrease == null) {
                manager.executeBatch(walletBytes, identity, items)
            } else {
                manager.executeBatch(walletBytes, identity, items, feeIncrease.toUShort())
            }
            map(BatchMarshal.result(result))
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
