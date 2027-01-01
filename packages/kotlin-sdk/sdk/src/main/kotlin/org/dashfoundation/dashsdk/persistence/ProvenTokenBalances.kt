package org.dashfoundation.dashsdk.persistence

import androidx.room.withTransaction
import java.util.Date
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.persistence.entities.TokenBalanceEntity

/**
 * Upsert a batch of proof-verified `(identityId, balance)` pairs for one token
 * into the `token_balances` rows hosts observe. Port of Swift
 * `SDK.persistProvenTokenBalances(contractId:tokenPosition:tokenRelationshipKey:balances:in:)`
 * (`FFI/TokenBalanceRefresh.swift`).
 *
 * This is the persist half of the balance refresh after a token action: a
 * transfer, mint or burn already returns the affected identities'
 * proof-verified balances in its broadcast result, and the caller passes
 * them here, so no follow-up balance query is needed. It is a pure persist
 * bridge: it writes rows from values Rust already returned and decides
 * nothing beyond which token they belong to.
 *
 * Rows are keyed as the identity-token sync's persister keys them: the
 * canonical base58 token id (Rust's `calculateTokenId` of [contractId] and
 * [tokenPosition]), the identity id and this SDK's network. An existing row
 * is updated, a missing one created. Each row is linked to the stored token
 * row [tokenRowId] (`tokens.id`, the 36-byte local key, not the token id)
 * when that row is the token at [tokenPosition] of [contractId], stored for
 * this SDK's network, and the balance row has no token link yet (a row that
 * is not that token is never linked, so deleting it removes no balance of
 * this token), and to the
 * stored identity when one exists (the identity link is a foreign key, so an
 * identity that is not stored keeps its balance by `identityId` alone).
 *
 * An empty [balances] writes nothing. Throws when the token id cannot be
 * computed or a database write fails; nothing of the batch is written then.
 * A host that calls this after an action already broadcast decides itself
 * whether to surface the error.
 */
suspend fun Sdk.persistProvenTokenBalances(
    database: DashDatabase,
    contractId: ByteArray,
    tokenPosition: Int,
    tokenRowId: ByteArray,
    balances: List<Pair<ByteArray, ULong>>,
) {
    if (balances.isEmpty()) return
    val canonicalTokenId = checkNotNull(
        tokenQueries.calculateTokenId(base58Encode(contractId), tokenPosition),
    ) { "the token id of the contract and position could not be computed" }
    persistProvenTokenBalanceRows(
        database, canonicalTokenId, network.ffiValue, contractId, tokenPosition, tokenRowId, balances,
    )
}

/**
 * The rows [persistProvenTokenBalances] writes for the token [canonicalTokenId]
 * (the token at [tokenPosition] of [contractId]) on [networkRaw], in one
 * transaction.
 */
internal suspend fun persistProvenTokenBalanceRows(
    database: DashDatabase,
    canonicalTokenId: String,
    networkRaw: Int,
    contractId: ByteArray,
    tokenPosition: Int,
    tokenRowId: ByteArray,
    balances: List<Pair<ByteArray, ULong>>,
) {
    val tokens = database.tokenDao()
    val identities = database.identityDao()
    database.withTransaction {
        val tokenRow = tokens.getTokenOfContractOnNetwork(tokenRowId, contractId, tokenPosition, networkRaw)
        val now = Date()
        for ((identityId, balance) in balances) {
            require(identityId.size == 32) { "identityId must be 32 bytes, got ${identityId.size}" }
            val existing = tokens.getBalanceOnNetwork(canonicalTokenId, identityId, networkRaw)
            val identityRef = existing?.identityRef
                ?: identityId.takeIf { identities.getByIdentityId(it) != null }
            val tokenRef = existing?.tokenRef ?: tokenRow?.id
            if (existing == null) {
                tokens.insertBalance(
                    TokenBalanceEntity(
                        tokenId = canonicalTokenId,
                        identityId = identityId,
                        balance = UInt64Value(balance),
                        createdAt = now,
                        lastUpdated = now,
                        lastSyncedAt = now,
                        networkRaw = networkRaw,
                        identityRef = identityRef,
                        tokenRef = tokenRef,
                    ),
                )
            } else {
                tokens.updateBalance(
                    existing.copy(
                        balance = UInt64Value(balance),
                        lastUpdated = now,
                        lastSyncedAt = now,
                        identityRef = identityRef,
                        tokenRef = tokenRef,
                    ),
                )
            }
        }
    }
}
