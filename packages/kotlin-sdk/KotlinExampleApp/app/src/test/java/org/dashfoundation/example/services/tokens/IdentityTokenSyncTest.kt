package org.dashfoundation.example.services.tokens

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.launch
import kotlinx.coroutines.test.runTest
import org.dashfoundation.dashsdk.persistence.entities.TokenEntity
import org.dashfoundation.example.util.Base58
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * What [IdentityTokenSync] registers with the wallet's token sync: every
 * stored identity with the canonical ids of every saved token. Rust starts
 * every manager with an empty registry, so a balance follows a transfer only
 * for what is registered here. Token ids come from the injected native
 * calculation; the test only checks they are passed through.
 */
class IdentityTokenSyncTest {

    private val identityId = ByteArray(32) { 7 }
    private val otherIdentityId = ByteArray(32) { 8 }

    private fun token(contractTag: Int, position: Int) = TokenEntity(
        id = ByteArray(32) { contractTag.toByte() } + byteArrayOf(0, 0, 0, position.toByte()),
        contractId = ByteArray(32) { contractTag.toByte() },
        position = position,
        name = "Token $contractTag/$position",
        baseSupply = "1000",
    )

    /** A stand-in native id, distinct per (contract, position): the contract id with byte 0 = position. */
    private fun fakeTokenId(contractIdBase58: String, position: Int): ByteArray {
        val contract = Base58.decodeIdentifier(contractIdBase58)!!
        return contract.copyOf().also { it[0] = (position + 100).toByte() }
    }

    private val calculate: suspend (String, Int) -> String? = { contract, position ->
        Base58.encode(fakeTokenId(contract, position))
    }

    private class Recorder {
        val calls = mutableListOf<String>()
        val registered = mutableListOf<Pair<ByteArray, List<ByteArray>>>()
        val register: suspend (ByteArray, List<ByteArray>) -> Unit = { id, tokens ->
            calls += "register"
            registered += id to tokens
        }

        fun tokensFor(id: ByteArray): List<ByteArray> =
            registered.last { it.first.contentEquals(id) }.second
    }

    private suspend fun refresh(
        recorder: Recorder,
        identityIds: List<ByteArray> = listOf(identityId),
        tokens: List<TokenEntity> = listOf(token(1, 0)),
        watched: List<Pair<ByteArray, ByteArray>> = emptyList(),
        calculateTokenId: suspend (String, Int) -> String? = calculate,
        register: suspend (ByteArray, List<ByteArray>) -> Unit = recorder.register,
    ) = IdentityTokenSync.refresh({ identityIds }, { tokens }, { watched }, calculateTokenId, register)

    private fun tokenIdOf(token: TokenEntity) =
        fakeTokenId(Base58.encode(token.contractId), token.position)

    @Test
    fun shouldWatchEverySavedTokenForEveryStoredIdentity() = runTest {
        val tokens = listOf(token(1, 0), token(1, 1), token(2, 0))
        val recorder = Recorder()

        assertTrue(refresh(recorder, listOf(identityId, otherIdentityId), tokens))

        assertEquals(2, recorder.registered.size)
        for (id in listOf(identityId, otherIdentityId)) {
            val watched = recorder.tokensFor(id)
            assertEquals(tokens.size, watched.size)
            tokens.zip(watched).forEach { (token, got) -> assertArrayEquals(tokenIdOf(token), got) }
        }
    }

    @Test
    fun shouldLeaveAnIdentityWithAnUnchangedWatchAlone() = runTest {
        val token = token(1, 0)
        val recorder = Recorder()

        val changed = refresh(
            recorder, listOf(identityId, otherIdentityId), listOf(token),
            watched = listOf(identityId to tokenIdOf(token)),
        )

        assertTrue(changed)
        assertArrayEquals(otherIdentityId, recorder.registered.single().first)
    }

    @Test
    fun shouldReportNoChangeWhenEverythingIsWatchedAlready() = runTest {
        val tokens = listOf(token(1, 0), token(2, 0))
        val recorder = Recorder()

        val changed = refresh(
            recorder, tokens = tokens, watched = tokens.reversed().map { identityId to tokenIdOf(it) },
        )

        assertFalse(changed)
        assertTrue(recorder.calls.isEmpty())
    }

    @Test
    fun shouldStopTheWatchWhenNoTokenIsSavedAnyMore() = runTest {
        val recorder = Recorder()

        val changed = refresh(
            recorder, tokens = emptyList(), watched = listOf(identityId to tokenIdOf(token(1, 0))),
        )

        assertTrue(changed)
        assertTrue(recorder.tokensFor(identityId).isEmpty())
    }

    @Test
    fun shouldNotWatchAnIdentityRemovedWhileTheRefreshWasQueued() = runTest {
        val stored = mutableListOf(identityId, otherIdentityId)
        val removalStarted = CompletableDeferred<Unit>()
        val releaseRemoval = CompletableDeferred<Unit>()
        val recorder = Recorder()

        val removal = launch {
            IdentityTokenSync.withWatchLock {
                removalStarted.complete(Unit)
                releaseRemoval.await()
                stored.remove(identityId)
            }
        }
        removalStarted.await()
        val refresh = launch {
            IdentityTokenSync.refresh(
                { stored.toList() }, { listOf(token(1, 0)) }, { emptyList() }, calculate, recorder.register,
            )
        }
        testScheduler.advanceUntilIdle()
        assertTrue("the refresh waits behind the removal", recorder.calls.isEmpty())

        releaseRemoval.complete(Unit)
        removal.join()
        refresh.join()

        assertArrayEquals(otherIdentityId, recorder.registered.single().first)
    }

    @Test
    fun shouldClearEveryIdentityWithoutASyncPassBeforeAContractIsDeleted() = runTest {
        val recorder = Recorder()

        val cleared = IdentityTokenSync.clear({ listOf(identityId, otherIdentityId) }, recorder.register)

        assertTrue(cleared)
        assertEquals(listOf("register", "register"), recorder.calls)
        assertTrue(recorder.registered.all { it.second.isEmpty() })
    }

    @Test
    fun shouldDeleteUnderTheLockOnlyAfterTheWatchesAreCleared() = runTest {
        val recorder = Recorder()
        var deleted = false

        val ok = IdentityTokenSync.clear({ listOf(identityId) }, recorder.register) {
            assertEquals("cleared before the delete", listOf("register"), recorder.calls)
            deleted = true
        }

        assertTrue(ok)
        assertTrue(deleted)
    }

    @Test
    fun shouldHoldARefreshQueuedDuringADeleteUntilTheContractIsGone() = runTest {
        val kept = token(1, 0)
        val saved = mutableListOf(kept, token(2, 0))
        val deleteStarted = CompletableDeferred<Unit>()
        val releaseDelete = CompletableDeferred<Unit>()
        val recorder = Recorder()

        val deletion = launch {
            IdentityTokenSync.clear({ listOf(identityId) }, recorder.register) {
                deleteStarted.complete(Unit)
                releaseDelete.await()
                saved.removeAt(1)
            }
        }
        deleteStarted.await()
        val refresh = launch {
            IdentityTokenSync.refresh(
                { listOf(identityId) }, { saved.toList() }, { emptyList() }, calculate, recorder.register,
            )
        }
        testScheduler.advanceUntilIdle()
        assertEquals("the refresh waits behind the delete", listOf("register"), recorder.calls)

        releaseDelete.complete(Unit)
        deletion.join()
        refresh.join()

        assertArrayEquals(tokenIdOf(kept), recorder.tokensFor(identityId).single())
    }

    @Test
    fun shouldKeepTheContractWhenClearingFails() = runTest {
        var deleted = false

        val ok = IdentityTokenSync.clear({ listOf(identityId) }, { _, _ -> error("dead manager") }) {
            deleted = true
        }

        assertFalse(ok)
        assertFalse(deleted)
    }

    @Test
    fun shouldSkipTokensWhoseIdCannotBeCalculated() = runTest {
        val good = token(1, 0)
        val failing = token(2, 0)
        val failingContract = Base58.encode(failing.contractId)
        val recorder = Recorder()

        refresh(
            recorder, tokens = listOf(good, failing),
            calculateTokenId = { contract, position ->
                if (contract == failingContract) error("native failure") else calculate(contract, position)
            },
        )

        assertArrayEquals(tokenIdOf(good), recorder.tokensFor(identityId).single())
    }

    @Test
    fun shouldSkipPositionsOutsideTheU16Range() = runTest {
        val tokenIds = IdentityTokenSync.watchedTokenIds(
            listOf(token(1, -1), token(1, 65_536), token(1, 65_535)),
            calculate,
        )

        assertEquals(1, tokenIds.size)
    }

    @Test
    fun shouldWatchEachTokenIdOnce() = runTest {
        val tokenIds = IdentityTokenSync.watchedTokenIds(
            listOf(token(1, 0), token(1, 0)),
            calculate,
        )

        assertEquals(1, tokenIds.size)
    }

    @Test
    fun shouldReportNoChangeWithoutThrowingWhenTheNativeCallFails() = runTest {
        assertFalse(refresh(Recorder(), register = { _, _ -> error("dead manager") }))
    }
}
