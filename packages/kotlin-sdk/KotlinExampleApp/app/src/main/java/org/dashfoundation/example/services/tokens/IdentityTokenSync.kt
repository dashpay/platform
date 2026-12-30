package org.dashfoundation.example.services.tokens

import android.util.Log
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import org.dashfoundation.dashsdk.persistence.entities.TokenEntity
import org.dashfoundation.example.util.Base58
import org.dashfoundation.example.util.toHex

/**
 * Tells the wallet's token sync which token balances to follow. A pass stores
 * them through `onPersistTokenBalanceUpsert` in the `token_balances` rows the
 * Tokens list and the token action forms read.
 *
 * Platform has no query for "every token an identity holds", so Rust reads
 * only the identities and tokens the app registered, and it forgets them when
 * the app ends. [refresh] therefore registers every stored wallet identity of
 * the active network with every locally saved token on it. `AppContainer` runs
 * it for each manager it activates and whenever either set changes, and the
 * token screens run it when they open. Port of `IdentityTokenWatch.swift`.
 *
 * Registrations run one at a time. Removing an identity or a wallet from the
 * device and deleting a contract take the same lock ([withWatchLock], [clear]),
 * and [refresh] reads the stored rows under it, so it never watches again what
 * was just removed.
 */
object IdentityTokenSync {

    private const val TAG = "IdentityTokenSync"

    /** Serializes registrations and removals, first come first served. */
    private val mutex = Mutex()

    /**
     * Canonical 32-byte token ids for [tokens], deduplicated in first-seen
     * order. Tokens whose position is outside the u16 range, or whose id the
     * native call cannot compute, are skipped, as in Swift.
     */
    suspend fun watchedTokenIds(
        tokens: List<TokenEntity>,
        calculateTokenId: suspend (contractIdBase58: String, position: Int) -> String?,
    ): List<ByteArray> {
        val seen = LinkedHashMap<String, ByteArray>()
        for (token in tokens) {
            if (token.position !in 0..UShort.MAX_VALUE.toInt()) continue
            val tokenIdBase58 = try {
                calculateTokenId(Base58.encode(token.contractId), token.position)
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                null
            } ?: continue
            val tokenId = Base58.decodeIdentifier(tokenIdBase58) ?: continue
            seen.putIfAbsent(tokenIdBase58, tokenId)
        }
        return seen.values.toList()
    }

    /**
     * Register each identity [readIdentityIds] returns with the ids of the
     * tokens [readTokens] returns. Both are read under the lock. An identity
     * [readWatched] says is already watched with the same tokens is left
     * alone: registering it again would reset what Rust holds for it. Returns
     * whether anything was registered; false too when a call failed, which is
     * logged. Never throws except on cancellation.
     */
    suspend fun refresh(
        readIdentityIds: suspend () -> List<ByteArray>,
        readTokens: suspend () -> List<TokenEntity>,
        readWatched: suspend () -> List<Pair<ByteArray, ByteArray>>,
        calculateTokenId: suspend (contractIdBase58: String, position: Int) -> String?,
        register: suspend (identityId: ByteArray, tokenIds: List<ByteArray>) -> Unit,
    ): Boolean = mutex.withLock {
        try {
            val tokenIds = watchedTokenIds(readTokens(), calculateTokenId)
            val wanted = tokenIds.mapTo(HashSet()) { it.toHex() }
            val watched = readWatched()
                .groupBy({ it.first.toHex() }, { it.second.toHex() })
                .mapValues { it.value.toSet() }
            var changed = false
            for (identityId in readIdentityIds()) {
                if (watched[identityId.toHex()].orEmpty() == wanted) continue
                register(identityId, tokenIds)
                changed = true
            }
            changed
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            runCatching { Log.w(TAG, "identity token watch refresh failed", e) }
            false
        }
    }

    /**
     * Register each identity [readIdentityIds] returns, read under the lock,
     * with no tokens, without a sync pass, and
     * then, still under the lock, run [then]. Contract deletion and Data
     * Management delete their rows in [then]: a pass already reading those
     * tokens cannot store their balances after the delete (platform-wallet
     * stores a result only for tokens still watched), and a refresh queued
     * meanwhile runs after the delete and leaves the deleted rows out. The caller runs a
     * [refresh] afterwards to watch the remaining tokens again. Returns false,
     * without running [then], when registration failed.
     */
    suspend fun clear(
        readIdentityIds: suspend () -> List<ByteArray>,
        register: suspend (identityId: ByteArray, tokenIds: List<ByteArray>) -> Unit,
        then: suspend () -> Unit = {},
    ): Boolean = mutex.withLock {
        val cleared = try {
            for (identityId in readIdentityIds()) register(identityId, emptyList())
            true
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            runCatching { Log.w(TAG, "identity token watch clear failed", e) }
            false
        }
        if (cleared) then()
        cleared
    }

    /**
     * Run [block] under the lock refreshes take, so it is ordered against
     * them: identity and wallet removal run here, and a refresh queued behind
     * one then sees the identities gone.
     */
    suspend fun <T> withWatchLock(block: suspend () -> T): T = mutex.withLock { block() }
}
