package org.dashfoundation.dashsdk.reactnative

import java.util.UUID
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.Network
import org.dashfoundation.dashsdk.Sdk
import org.dashfoundation.dashsdk.security.KeySecurityPolicy

/** The contract's `DevnetOptions`, as given: the Kotlin SDK checks the name and the URL. */
internal data class DevnetOptions(
    val name: String,
    /** `null`: the Kotlin SDK's own URL for [name], `Sdk.devnetQuorumBaseUrl`. */
    val quorumUrl: String?,
)

/** The arguments of `openManager`, converted from `NativeOpenManagerOptions`. */
internal data class OpenOptions(
    val network: Network,
    /** `null`: the SDK's own default, `Sdk.create(config)`. */
    val contextProvider: Sdk.ContextProviderKind?,
    /** `null`: the SDK's own default, `WalletStorage(context)`. */
    val keySecurityPolicy: KeySecurityPolicy?,
    /** `null`: the Kotlin SDK's own default, which stores no post-quantum address. */
    val storesPostQuantumAddresses: Boolean? = null,
    /** Set exactly when [network] is [Network.DEVNET]. */
    val devnet: DevnetOptions? = null,
) {
    companion object {
        /**
         * Reads the strings of `NativeOpenManagerOptions`; `iosStorePath` is
         * iOS only and not passed. A refusal names the field, not the value.
         */
        fun of(
            network: String,
            contextProvider: String?,
            androidKeySecurityPolicy: String?,
            storesPostQuantumAddresses: Boolean? = null,
            devnet: DevnetOptions? = null,
        ): OpenOptions {
            val opened = network(network, "options.network")
            if (opened == Network.DEVNET && devnet == null) {
                throw BridgeException("options.devnet is missing: network 'devnet' needs the devnet's name")
            }
            if (opened != Network.DEVNET && devnet != null) {
                throw BridgeException("options.devnet is only for network 'devnet'")
            }
            return OpenOptions(
                network = opened,
                contextProvider = when (contextProvider) {
                    null -> null
                    "trusted" -> Sdk.ContextProviderKind.TRUSTED
                    "adaptive" -> Sdk.ContextProviderKind.ADAPTIVE
                    else -> throw BridgeException("options.contextProvider must be 'trusted' or 'adaptive'")
                },
                keySecurityPolicy = when (androidKeySecurityPolicy) {
                    null -> null
                    "authGated" -> KeySecurityPolicy.AUTH_GATED
                    "deviceBound" -> KeySecurityPolicy.DEVICE_BOUND
                    else -> throw BridgeException(
                        "options.androidKeySecurityPolicy must be 'authGated' or 'deviceBound'",
                    )
                },
                storesPostQuantumAddresses = storesPostQuantumAddresses,
                devnet = devnet,
            )
        }

        /** The contract's `Network`: the networks this version supports. */
        fun network(name: String, field: String): Network = when (name) {
            "mainnet" -> Network.MAINNET
            "testnet" -> Network.TESTNET
            "devnet" -> Network.DEVNET
            else -> throw BridgeException("$field must be 'mainnet', 'testnet' or 'devnet'")
        }

        /** [policy] as the contract names it. */
        fun policyName(policy: KeySecurityPolicy): String = when (policy) {
            KeySecurityPolicy.AUTH_GATED -> "authGated"
            KeySecurityPolicy.DEVICE_BOUND -> "deviceBound"
        }
    }
}

/** The module a manager belongs to: it receives the manager's events, and its teardown closes the manager. */
internal interface ManagerOwner {
    /** Set once the module is torn down; a manager that finishes opening after that is closed again. */
    val isTornDown: Boolean

    /** Delivers one event to JavaScript, or nothing once torn down. Must not throw. */
    fun emit(event: Map<String, Any?>)
}

/**
 * What the registry builds and closes. [KotlinSdkBackend] builds the Kotlin
 * SDK's objects; the JVM tests pass a fake.
 *
 * @param S the wallet storage, one per process.
 * @param M an open manager.
 */
internal interface ManagerBackend<S, M> {
    /** The key security policy the SDK's storage takes when none is given. */
    fun defaultPolicy(): KeySecurityPolicy

    /** The process's wallet storage: [policy], or the SDK's default when `null`. */
    fun createStorage(policy: KeySecurityPolicy?): S

    /**
     * Builds the manager [options] describe over [storage]. Its events reach
     * [owner] from before this returns: the SDK's sync events keep no
     * history.
     */
    suspend fun open(id: String, options: OpenOptions, storage: S, owner: ManagerOwner): M

    /** Stops [manager]'s events and closes it and what it alone uses. */
    suspend fun close(manager: M)
}

/**
 * The managers this process has open, by the id `openManager` issued.
 * Process-wide rather than per module: a JavaScript reload builds a new
 * module while the old one's managers are still closing.
 *
 * One manager per network: each open creates its own SDK, and the Kotlin SDK
 * refuses a second manager only on the same SDK, so two managers of one
 * network would both run over the one Room database and secrets store. Every
 * devnet is the one network `devnet` there, whatever its name. So:
 *
 * - an open of a network whose manager is open is refused, before anything
 *   is created;
 * - an open of a network whose manager is opening or closing waits for that
 *   to finish, then decides again. A close marks its manager as closing at
 *   once, so an open after `closeManager` or after a module's teardown (a
 *   JavaScript reload) waits for the teardown instead of being refused;
 * - building and closing a manager happen outside the registry's lock, so
 *   other networks are not held up by them.
 *
 * One wallet storage per process, built by the first open and kept for the
 * life of the process, as KotlinExampleApp's container keeps one: the Kotlin
 * SDK's `WalletStorage` serializes key writes and records deleted wallets per
 * instance. Its key security policy is fixed with it: a later open whose
 * policy differs (an omitted one is the SDK's default) is refused.
 *
 * @param teardownScope runs the closes a module's teardown starts.
 * @param report receives failures that no promise can carry.
 */
internal class ManagerRegistry<S, M>(
    private val backend: ManagerBackend<S, M>,
    private val teardownScope: CoroutineScope,
    private val report: (String, Throwable) -> Unit,
) {
    private class Entry<M>(val id: String, val network: Network, val owner: ManagerOwner, val value: M)

    /** A network's manager: [entry] once open; [busy] while it opens or closes, completed when that ends. */
    private class Slot<M> {
        var entry: Entry<M>? = null
        var busy: CompletableDeferred<Unit>? = null
    }

    private class Reservation<S, M>(val slot: Slot<M>, val done: CompletableDeferred<Unit>, val storage: S)

    private class HeldStorage<S>(val policy: KeySecurityPolicy, val storage: S)

    // All read and written under [lock], which is never held across a suspension.
    private val lock = Any()
    private val slots = HashMap<Network, Slot<M>>()
    private val entries = HashMap<String, Entry<M>>()
    private var storage: HeldStorage<S>? = null

    /** The open manager [managerId] names. */
    fun get(managerId: String): M =
        synchronized(lock) { entries[managerId]?.value } ?: throw unknown()

    /**
     * Opens a manager for [options] and returns its new id. Not cancellable
     * once started: a cancellation part way would leave native objects no
     * entry holds. If [owner] was torn down meanwhile, the manager is closed
     * again and this throws.
     */
    suspend fun open(options: OpenOptions, owner: ManagerOwner): String = withContext(NonCancellable) {
        val reservation = reserve(options)
        val id = UUID.randomUUID().toString()
        val value = try {
            backend.open(id, options, reservation.storage, owner)
        } catch (error: Throwable) {
            release(options.network, reservation.done)
            throw error
        }
        val accepted = synchronized(lock) {
            if (owner.isTornDown) {
                false
            } else {
                val entry = Entry(id, options.network, owner, value)
                reservation.slot.entry = entry
                reservation.slot.busy = null
                entries[id] = entry
                true
            }
        }
        if (!accepted) {
            try {
                backend.close(value)
            } finally {
                release(options.network, reservation.done)
            }
            throw BridgeException("The React Native module was torn down while the manager opened")
        }
        reservation.done.complete(Unit)
        id
    }

    /**
     * Closes the manager [managerId] names. The id is unknown from the moment
     * this starts, and an open of its network waits until it ends. Not
     * cancellable once started, as the SDK's own teardown is not.
     */
    suspend fun close(managerId: String) {
        val (entry, done) = synchronized(lock) {
            val entry = entries[managerId] ?: throw unknown()
            entry to beginClose(entry)
        }
        finishClose(entry, done)
    }

    /**
     * Closes every manager [owner] opened. Called from the module's
     * `invalidate`, which must not block: each manager is marked as closing
     * here, before this returns, and closed in the background. A manager
     * whose open is still running sees [ManagerOwner.isTornDown] when it
     * finishes and closes itself.
     */
    fun closeAllOwnedBy(owner: ManagerOwner) {
        val closing = synchronized(lock) {
            entries.values.filter { it.owner === owner }.map { it to beginClose(it) }
        }
        for ((entry, done) in closing) {
            teardownScope.launch {
                try {
                    finishClose(entry, done)
                } catch (error: Throwable) {
                    report("Closing manager ${entry.id} failed", error)
                }
            }
        }
    }

    /** Reserves [options]' network, waiting for an open or close of it to end. */
    private suspend fun reserve(options: OpenOptions): Reservation<S, M> {
        while (true) {
            val wait = synchronized(lock) {
                val slot = slots[options.network]
                if (slot == null) {
                    val walletStorage = storageFor(options.keySecurityPolicy)
                    val done = CompletableDeferred<Unit>()
                    val reserved = Slot<M>().also { it.busy = done }
                    slots[options.network] = reserved
                    return Reservation(reserved, done, walletStorage)
                }
                slot.busy ?: throw BridgeException(
                    "${options.network.networkName} already has an open manager (${slot.entry?.id}); " +
                        "close it before opening another",
                )
            }
            wait.await()
        }
    }

    /**
     * The process's storage, built on first use; refuses a request of another
     * policy. Under [lock]. The check lasts as long as the process: after a
     * restart the first open may name another policy, and identity keys
     * stored under the earlier one can then no longer be decrypted.
     */
    private fun storageFor(request: KeySecurityPolicy?): S {
        val requested = request ?: backend.defaultPolicy()
        val held = storage
        if (held != null) {
            if (held.policy != requested) {
                throw BridgeException(
                    "androidKeySecurityPolicy '${OpenOptions.policyName(requested)}' differs from " +
                        "'${OpenOptions.policyName(held.policy)}', the policy of this process's wallet " +
                        "storage: the policy is fixed per process",
                )
            }
            return held.storage
        }
        val created = backend.createStorage(request)
        storage = HeldStorage(requested, created)
        return created
    }

    /** Marks [entry] as closing: its id is unknown and its network busy. Under [lock]. */
    private fun beginClose(entry: Entry<M>): CompletableDeferred<Unit> {
        entries.remove(entry.id)
        val done = CompletableDeferred<Unit>()
        slots[entry.network]?.busy = done
        return done
    }

    private suspend fun finishClose(entry: Entry<M>, done: CompletableDeferred<Unit>) {
        withContext(NonCancellable) {
            try {
                backend.close(entry.value)
            } finally {
                release(entry.network, done)
            }
        }
    }

    /** Frees [network] and wakes the opens waiting for it. */
    private fun release(network: Network, done: CompletableDeferred<Unit>) {
        synchronized(lock) { slots.remove(network) }
        done.complete(Unit)
    }

    private fun unknown() = BridgeException("managerId names no open manager")
}
