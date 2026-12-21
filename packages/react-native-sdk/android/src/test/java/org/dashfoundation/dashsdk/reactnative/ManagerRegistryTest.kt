package org.dashfoundation.dashsdk.reactnative

import java.util.Collections
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.security.KeySecurityPolicy
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

class ManagerRegistryTest {

    private class FakeStorage(val policy: KeySecurityPolicy?)

    private class FakeManager(val id: String, val network: Network) {
        @Volatile
        var closed = false
    }

    /** Builds fakes; [openGate] and [closeGate], when set, hold an open or a close until completed. */
    private class FakeBackend : ManagerBackend<FakeStorage, FakeManager> {
        val storages: MutableList<FakeStorage> = Collections.synchronizedList(mutableListOf())
        val opened: MutableList<FakeManager> = Collections.synchronizedList(mutableListOf())

        @Volatile
        var openGate: CompletableDeferred<Unit>? = null

        @Volatile
        var closeGate: CompletableDeferred<Unit>? = null

        @Volatile
        var openFailure: Throwable? = null

        override fun defaultPolicy() = KeySecurityPolicy.AUTH_GATED

        override fun createStorage(policy: KeySecurityPolicy?) = FakeStorage(policy).also { storages += it }

        override suspend fun open(id: String, options: OpenOptions, storage: FakeStorage, owner: ManagerOwner): FakeManager {
            openGate?.await()
            openFailure?.let { throw it }
            return FakeManager(id, options.network).also { opened += it }
        }

        override suspend fun close(manager: FakeManager) {
            closeGate?.await()
            manager.closed = true
        }
    }

    private class FakeOwner : ManagerOwner {
        @Volatile
        override var isTornDown = false

        override fun emit(event: Map<String, Any?>) = Unit
    }

    private val backend = FakeBackend()
    private val reports: MutableList<String> = Collections.synchronizedList(mutableListOf())
    private val registry = ManagerRegistry(
        backend,
        CoroutineScope(SupervisorJob() + Dispatchers.Default),
        report = { message, _ -> reports += message },
    )
    private val owner = FakeOwner()

    private fun options(network: String, policy: String? = null) = OpenOptions.of(network, null, policy)

    @Test
    fun shouldRefuseASecondOpenOfANetworkThatHasAnOpenManager() = runBlocking<Unit> {
        val testnet = registry.open(options("testnet"), owner)
        assertBridgeError("testnet already has an open manager ($testnet)") {
            registry.open(options("testnet"), owner)
        }
        registry.open(options("mainnet"), owner)
        assertEquals(2, backend.opened.size)
    }

    @Test
    fun shouldOpenANetworkAgainAfterItsManagerClosed() = runBlocking<Unit> {
        val first = registry.open(options("testnet"), owner)
        val firstManager = registry.get(first)
        registry.close(first)
        assertTrue(firstManager.closed)
        assertBridgeError("managerId names no open manager") { registry.get(first) }
        assertBridgeError("managerId names no open manager") { registry.close(first) }

        val second = registry.open(options("testnet"), owner)
        assertNotEquals(first, second)
        assertFalse(registry.get(second).closed)
    }

    /** An open of a network whose manager is closing waits for the close instead of being refused. */
    @Test
    fun shouldMakeAnOpenWaitForACloseOfItsNetwork() = runBlocking<Unit> {
        val first = registry.open(options("testnet"), owner)
        val gate = CompletableDeferred<Unit>().also { backend.closeGate = it }
        val closing = launch(Dispatchers.Default) { registry.close(first) }
        waitUntil { runCatching { registry.get(first) }.isFailure }

        val reopening = async(Dispatchers.Default) { registry.open(options("testnet"), owner) }
        // Another network is not held up by the close.
        withTimeout(5_000) { registry.open(options("mainnet"), owner) }
        delay(100)
        assertFalse("the open must wait for the close", reopening.isCompleted)

        gate.complete(Unit)
        val second = withTimeout(5_000) { reopening.await() }
        closing.join()
        assertNotEquals(first, second)
    }

    /**
     * A module's teardown marks all its managers as closing at once, so an
     * open after a JavaScript reload waits for its network's teardown, also
     * for the manager closed last.
     */
    @Test
    fun shouldLetAnOpenAfterATeardownWaitForIt() = runBlocking<Unit> {
        registry.open(options("testnet"), owner)
        registry.open(options("mainnet"), owner)
        val gate = CompletableDeferred<Unit>().also { backend.closeGate = it }

        owner.isTornDown = true
        registry.closeAllOwnedBy(owner)

        val reloaded = FakeOwner()
        val reopening = async(Dispatchers.Default) { registry.open(options("mainnet"), reloaded) }
        delay(100)
        assertFalse(reopening.isCompleted)
        gate.complete(Unit)
        withTimeout(5_000) { reopening.await() }
        waitUntil { backend.opened.take(2).all { it.closed } }
        assertEquals(emptyList<String>(), reports)
    }

    /** A manager whose open ends after its module's teardown is closed again, and its network freed. */
    @Test
    fun shouldCloseAManagerThatFinishedOpeningAfterTeardown() = runBlocking<Unit> {
        val gate = CompletableDeferred<Unit>().also { backend.openGate = it }
        val opening = async(Dispatchers.Default) { runCatching { registry.open(options("testnet"), owner) } }
        delay(50)
        owner.isTornDown = true
        registry.closeAllOwnedBy(owner)
        gate.complete(Unit)

        val result = withTimeout(5_000) { opening.await() }
        assertTrue(result.exceptionOrNull() is BridgeException)
        assertTrue(backend.opened.single().closed)
        backend.openGate = null
        registry.open(options("testnet"), FakeOwner())
    }

    @Test
    fun shouldFreeTheNetworkWhenAnOpenFails() = runBlocking<Unit> {
        backend.openFailure = IllegalStateException("another SPV client already serves this SDK's quorum keys")
        val failed = runCatching { registry.open(options("testnet"), owner) }
        assertEquals("another SPV client already serves this SDK's quorum keys", failed.exceptionOrNull()?.message)
        backend.openFailure = null
        registry.open(options("testnet"), owner)
    }

    /** One wallet storage per process, of one policy; an omitted policy is the SDK's default. */
    @Test
    fun shouldKeepOneStorageAndRefuseAnotherPolicy() = runBlocking<Unit> {
        registry.open(options("testnet", "deviceBound"), owner)
        assertBridgeError(
            "androidKeySecurityPolicy 'authGated' differs from 'deviceBound', the policy of this " +
                "process's wallet storage: the policy is fixed per process",
        ) {
            registry.open(options("mainnet"), owner)
        }
        assertBridgeError("androidKeySecurityPolicy 'authGated' differs from 'deviceBound'") {
            registry.open(options("mainnet", "authGated"), owner)
        }
        registry.open(options("mainnet", "deviceBound"), owner)
        assertEquals(1, backend.storages.size)
    }

    @Test
    fun shouldTakeAnOmittedPolicyAsTheSdkDefault() = runBlocking<Unit> {
        registry.open(options("testnet"), owner)
        val mainnet = registry.open(options("mainnet", "authGated"), owner)
        assertEquals(1, backend.storages.size)
        assertEquals(null, backend.storages.single().policy)
        // The storage outlives its managers: the policy stays fixed.
        registry.close(mainnet)
        assertBridgeError("androidKeySecurityPolicy 'deviceBound' differs from 'authGated'") {
            registry.open(options("mainnet", "deviceBound"), owner)
        }
    }

    private suspend fun assertBridgeError(expected: String, block: suspend () -> Unit) {
        try {
            block()
            fail("expected a BridgeException containing '$expected'")
        } catch (error: BridgeException) {
            assertTrue("'${error.message}' should contain '$expected'", error.message.orEmpty().contains(expected))
        }
    }

    private suspend fun waitUntil(condition: () -> Boolean) = withTimeout(5_000) {
        while (!condition()) delay(10)
    }
}
