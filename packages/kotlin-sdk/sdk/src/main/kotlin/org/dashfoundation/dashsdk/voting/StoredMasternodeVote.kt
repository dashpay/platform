package org.dashfoundation.dashsdk.voting

import android.database.SQLException
import androidx.room.withTransaction
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import org.dashfoundation.dashsdk.persistence.DashDatabase
import org.dashfoundation.dashsdk.security.MasternodeVotingKeyNotStoredException

/** The stored voting key was refused or no longer belongs to the checked masternode. */
class MasternodeVotingKeyRefusedException(message: String, cause: Throwable? = null) : IllegalStateException(message, cause)

/** Swift KeychainSigner.checkedVotingKey. Only Rust decides whether a record permits a vote. */
internal suspend fun <T> withCheckedVotingKey(
    database: DashDatabase,
    identityId: ByteArray,
    networkRaw: Int,
    identifier: String,
    rules: MasternodeVotingKeyRules,
    checkKey: suspend (ByteArray, MasternodeVotingKeyAddress) -> MasternodeVotingKeyCheck,
    sign: suspend (ByteArray, MasternodeVotingKeyAddress) -> T,
): T {
    val dao = database.identityDao()
    val row = dao.getByIdentityId(identityId)
        ?.takeIf { it.networkRaw == networkRaw && it.votingPrivateKeyIdentifier == identifier }
        ?: throw MasternodeVotingKeyNotStoredException()
    val address = row.storedVotingKeyAddress ?: throw MasternodeVotingKeyNotStoredException()
    val hash = row.masternodeProTxHash?.takeIf { it.size == 32 }
        ?: throw MasternodeVotingKeyRefusedException("Load this masternode again with its ProTxHash and voting key.")
    val use = rules.use(row.recordedVotingKey, address)
    if (!use.canVote) refuseVotingKey()
    if (use.checkBeforeUse) {
        val answer = checkKey(hash.copyOf(), address)
        currentCoroutineContext().ensureActive()
        // Guard the record write in the same transaction. A load or another
        // vote may have recorded a newer refusal while Platform was queried.
        val canVote = try {
            database.withTransaction {
                val current = dao.getByIdentityId(identityId)
                if (current == null || current.networkRaw != networkRaw ||
                    current.votingPrivateKeyIdentifier != identifier ||
                    !hash.contentEquals(current.masternodeProTxHash)
                ) return@withTransaction null
                if (current.votingKeyCheckRevision != row.votingKeyCheckRevision ||
                    current.recordedVotingKey != row.recordedVotingKey
                ) {
                    val latest = rules.use(current.recordedVotingKey, address)
                    if (!latest.canVote) return@withTransaction false
                    if (!latest.checkBeforeUse) {
                        // Keep the concurrent verdict. Our own answer can still veto this vote.
                        return@withTransaction rules.use(MasternodeRecordedVotingKey(answer, address), address).canVote
                    }
                }
                val saved = MasternodeVotingKeyRecords.recordWithRevision(
                    database, identityId, networkRaw, identifier, answer, rules,
                ) ?: return@withTransaction null
                if (saved.outcome.record != null && saved.record != saved.outcome.record) {
                    throw MasternodeVotingKeyRefusedException(SAVE_FAILED)
                }
                rules.use(saved.record, address).canVote
            }
        } catch (e: SQLException) {
            throw MasternodeVotingKeyRefusedException(SAVE_FAILED, e)
        } ?: throw MasternodeVotingKeyRefusedException("The masternode or its voting key changed. Load it again.")
        // Commit any recorded refusal before raising it.
        if (!canVote) refuseVotingKey()
    }
    currentCoroutineContext().ensureActive()
    return sign(hash, address)
}

private fun refuseVotingKey(): Nothing = throw MasternodeVotingKeyRefusedException(
    "This key cannot vote for this masternode. Load it again with its voting key.",
)

private const val SAVE_FAILED = "The voting key check could not be saved. Try again before voting."
