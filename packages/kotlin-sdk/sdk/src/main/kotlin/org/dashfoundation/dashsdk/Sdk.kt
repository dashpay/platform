package org.dashfoundation.dashsdk

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import org.dashfoundation.dashsdk.config.SdkConfig
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.ffi.NativeCleaner
import org.dashfoundation.dashsdk.ffi.NativeLoader
import org.dashfoundation.dashsdk.ffi.SdkNative
import org.dashfoundation.dashsdk.wallet.op
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.net.HttpURLConnection
import java.net.URI
import java.net.URL
import java.util.concurrent.Callable
import java.util.concurrent.ExecutionException
import java.util.concurrent.FutureTask
import java.util.concurrent.Semaphore
import java.util.concurrent.TimeUnit
import java.util.concurrent.TimeoutException
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong

/**
 * Kotlin wrapper for the Dash Platform SDK — port of
 * `SwiftDashSDK/SDK.swift`.
 *
 * One instance wraps one native `SDKHandle`, locked to a [network] at
 * creation. Network switching means closing this instance and creating a
 * new one (see `WalletManagerStore`).
 *
 * Instances are created with [create]; the handle is released by [close]
 * (owners should use `use {}` or tie it to a lifecycle), with a [NativeCleaner]
 * backstop for leaked instances.
 */
class Sdk private constructor(
    handle: Long,
    val network: Network,
    // Test-only observability: runs exactly once when the cleanup fires
    // (lifecycle tests assert cleanup executed despite cancellation).
    onCleanup: (() -> Unit)? = null,
) : AutoCloseable {

    private val handleRef = AtomicLong(handle)

    private val cleanable =
        NativeCleaner.register(this, HandleCleanup(handleRef, onCleanup))

    /** Identity queries — mirrors Swift's `sdk.identities`. */
    val identities: org.dashfoundation.dashsdk.queries.Identities by lazy {
        org.dashfoundation.dashsdk.queries.Identities(this)
    }

    /** DPNS name queries. */
    val dpns: org.dashfoundation.dashsdk.queries.Dpns by lazy {
        org.dashfoundation.dashsdk.queries.Dpns(this)
    }

    /** Data contract queries. */
    val contracts: org.dashfoundation.dashsdk.queries.Contracts by lazy {
        org.dashfoundation.dashsdk.queries.Contracts(this)
    }

    /** Document queries. */
    val documents: org.dashfoundation.dashsdk.queries.Documents by lazy {
        org.dashfoundation.dashsdk.queries.Documents(this)
    }

    /** Read-only token queries (balances, statuses, contract info, id calc). */
    val tokenQueries: org.dashfoundation.dashsdk.queries.TokenQueries by lazy {
        org.dashfoundation.dashsdk.queries.TokenQueries(this)
    }

    /** Platform address queries (balance + nonce). */
    val addresses: org.dashfoundation.dashsdk.queries.Addresses by lazy {
        org.dashfoundation.dashsdk.queries.Addresses(this)
    }

    /** Contested-resource and voting read queries. */
    val voting: org.dashfoundation.dashsdk.queries.Voting by lazy {
        org.dashfoundation.dashsdk.queries.Voting(this)
    }

    /**
     * Decision proposal reads and the masternode vote on them (protocol version 15);
     * mirrors the Swift SDK's `SDK+DecisionProposals.swift`. Creating and editing a
     * proposal go through `PlatformWalletManager.decisionProposals`.
     */
    val decisionProposals: org.dashfoundation.dashsdk.voting.DecisionProposals by lazy {
        org.dashfoundation.dashsdk.voting.DecisionProposals(this)
    }

    /**
     * Multiple choice proposal reads, the amounts a proposal and a choice cost, and the
     * masternode vote among a proposal's choices (protocol version 15); mirrors the Swift
     * SDK's `SDK+MultipleChoiceProposals.swift`. Creating and editing a proposal and
     * entering a choice go through `PlatformWalletManager.multipleChoiceProposals`.
     */
    val multipleChoiceProposals: org.dashfoundation.dashsdk.voting.MultipleChoiceProposals by lazy {
        org.dashfoundation.dashsdk.voting.MultipleChoiceProposals(this)
    }

    /**
     * Emergency switch reads and the evonode vote that flips a switch (protocol version 16);
     * mirrors the Swift SDK's `SDK+EmergencySwitches.swift`.
     */
    val emergencySwitches: org.dashfoundation.dashsdk.voting.EmergencySwitches by lazy {
        org.dashfoundation.dashsdk.voting.EmergencySwitches(this)
    }

    /**
     * Reads about contracts with code and the evonode vote in a poll about one (protocol
     * version 17); mirrors the Swift SDK's `SDK+SmartContracts.swift`.
     */
    val smartContracts: org.dashfoundation.dashsdk.contracts.SmartContracts by lazy {
        org.dashfoundation.dashsdk.contracts.SmartContracts(this)
    }

    /**
     * Contract moderation and fee pot reads (protocol version 14); mirrors the Swift SDK's
     * `SDK+ContractModeration.swift`.
     */
    val contractModeration: org.dashfoundation.dashsdk.moderation.ContractModeration by lazy {
        org.dashfoundation.dashsdk.moderation.ContractModeration(this)
    }

    /**
     * Contract fee share reads (protocol version 16): holdings, holders and offers; mirrors
     * the Swift SDK's `SDK+ContractFeeShares.swift`.
     */
    val contractFeeShares: org.dashfoundation.dashsdk.feeshares.ContractFeeShares by lazy {
        org.dashfoundation.dashsdk.feeshares.ContractFeeShares(this)
    }

    /** Evonode proposed-epoch-block queries. */
    val evonodes: org.dashfoundation.dashsdk.queries.Evonodes by lazy {
        org.dashfoundation.dashsdk.queries.Evonodes(this)
    }

    /** System / protocol / epoch queries (GroveDB, credits, quorums). */
    val system: org.dashfoundation.dashsdk.queries.SystemQueries by lazy {
        org.dashfoundation.dashsdk.queries.SystemQueries(this)
    }

    /** Group (multi-party control) read queries. */
    val groups: org.dashfoundation.dashsdk.queries.Groups by lazy {
        org.dashfoundation.dashsdk.queries.Groups(this)
    }

    /**
     * Blocks with their state transitions and a transition's status by hash (protocol
     * version 15) — mirrors Swift's `SDK.getBlocks` and its siblings.
     */
    val blocks: org.dashfoundation.dashsdk.queries.PlatformBlocks by lazy {
        org.dashfoundation.dashsdk.queries.PlatformBlocks(this)
    }

    /**
     * A subscription to committed state transitions that match any of [filters]
     * (`subscribeToEvents`, protocol version 16), over `dash_sdk_subscription_open` and its
     * siblings in `rs-sdk-ffi`. Nothing is sent until its
     * [events][org.dashfoundation.dashsdk.subscriptions.EventSubscription.events] are
     * collected; see [org.dashfoundation.dashsdk.subscriptions.EventSubscription] for the
     * threads, cancellation, errors and the resume height.
     *
     * @param filters 1 to 16 filters, as the Rust SDK allows; it refuses any other count, and
     *   every other rule on them, with its own error when the subscription opens
     * @param fromBlockHeight scan from this height (inclusive), typically a saved
     *   [resume height][org.dashfoundation.dashsdk.subscriptions.EventSubscription.resumeHeight];
     *   null for a live start from the block after the newest one a proved read shows
     * @param config settings to change, null for the SDK's defaults
     * @throws org.dashfoundation.dashsdk.errors.DashSdkError.InvalidParameter when a where
     *   clause or price value in [filters] is not JSON
     */
    fun subscribeToEvents(
        filters: List<org.dashfoundation.dashsdk.subscriptions.SubscriptionFilter>,
        fromBlockHeight: ULong? = null,
        config: org.dashfoundation.dashsdk.subscriptions.SubscriptionConfig? = null,
    ): org.dashfoundation.dashsdk.subscriptions.EventSubscription =
        org.dashfoundation.dashsdk.subscriptions.EventSubscription(
            filtersJson = org.dashfoundation.dashsdk.subscriptions.SubscriptionFilter.encode(filters),
            fromBlockHeight = fromBlockHeight,
            config = config,
            // Held while the subscription opens, so a close waits for the open to return.
            lease = { block -> queryGate.op { block(handle) } },
            native = org.dashfoundation.dashsdk.subscriptions.SubscriptionNativeApi.Jni,
        )

    /**
     * The raw native handle for FFI calls. Throws if the SDK was closed —
     * matching the Swift SDK where a nil handle is a programmer error.
     */
    val handle: Long
        get() = handleRef.get().also {
            check(it != 0L) { "SDK instance has been closed" }
        }

    val isClosed: Boolean get() = handleRef.get() == 0L

    /**
     * The source proof verification asks first for quorum keys, as the
     * native SDK's context provider reports it — port of `SDK.quorumSource`
     * (`SwiftDashSDK/SDK.swift`). Fixed for a trusted SDK; for an adaptive
     * one in [QuorumMode.AUTO] it follows SPV readiness, and a key SPV
     * cannot serve still comes from the trusted service while this reports
     * [QuorumSource.SPV]. Reading it can wait on the SPV client.
     */
    suspend fun quorumSource(): QuorumSource = queryGate.op {
        when (SdkNative.quorumSource(handle)) {
            0 -> QuorumSource.TRUSTED
            1 -> QuorumSource.SPV
            else -> QuorumSource.CUSTOM
        }
    }

    /**
     * Set the quorum mode of the native SDK's context provider without
     * replacing it — port of `SDK.setQuorumMode` (`SwiftDashSDK/SDK.swift`).
     * Only an adaptive SDK has one; any other refuses with a
     * [org.dashfoundation.dashsdk.errors.DashSdkError].
     */
    suspend fun setQuorumMode(mode: QuorumMode): Unit = queryGate.op {
        mapNativeErrors { SdkNative.setQuorumMode(handle, mode.ffiValue) }
    }

    /**
     * Lease fence for in-flight queries: every [org.dashfoundation.dashsdk.queries]
     * entry point runs under it, and [closeSuspending] awaits it before
     * freeing the native SDK (`dash_sdk_destroy` is a raw, non-refcounted
     * `Box::from_raw`). Same primitive as the wallet manager's teardown
     * fence.
     */
    internal val queryGate = org.dashfoundation.dashsdk.wallet.TeardownGate()

    /**
     * Suspending close — the production path (`AppState.initializeSdk`
     * replaces the SDK on a network switch): rejects new queries, awaits
     * every in-flight one, then destroys the native handle. Without this,
     * a query mid-JNI-call could keep dereferencing the freed pointer.
     */
    suspend fun closeSuspending() {
        // NonCancellable for the same reason as PlatformWalletManager's
        // teardown: closeAndAwait is a cancellable suspension, and a caller
        // cancelled mid-close would otherwise skip cleanable.clean() —
        // stranding the native SDK until the GC-driven Cleaner backstop.
        kotlinx.coroutines.withContext(kotlinx.coroutines.NonCancellable) {
            queryGate.closeAndAwait()
            cleanable.clean()
        }
    }

    /**
     * Blocking close for non-suspend contexts (tests, `use {}`). Delegates
     * through [closeSuspending] so even this path awaits in-flight leased
     * queries before the native free — mirroring
     * `PlatformWalletManager.close()`. Never call on the main thread.
     * (The [NativeCleaner] backstop still frees the raw handle directly
     * when the instance is GC'd unreferenced.)
     */
    override fun close() {
        kotlinx.coroutines.runBlocking { closeSuspending() }
    }

    /** Runs on [NativeCleaner] or [close]; destroys the handle exactly once. */
    private class HandleCleanup(
        private val handleRef: AtomicLong,
        private val onCleanup: (() -> Unit)? = null,
    ) : Runnable {
        override fun run() {
            val handle = handleRef.getAndSet(0)
            if (handle != 0L) {
                SdkNative.destroy(handle)
            }
            onCleanup?.invoke()
        }
    }

    enum class LogLevel(val value: Int) {
        ERROR(0), WARN(1), INFO(2), DEBUG(3), TRACE(4)
    }

    /**
     * The context provider the native SDK is built with, for its lifetime —
     * port of `SDK.ContextProviderKind`. Contracts and tokens resolve
     * locally with each of them.
     */
    enum class ContextProviderKind {
        /** Quorum keys from the trusted quorum service only. */
        TRUSTED,

        /**
         * Quorum keys routed by a [QuorumMode] that can change at run time,
         * starting in [QuorumMode.AUTO]. The default.
         */
        ADAPTIVE,
    }

    /**
     * Where an adaptive SDK takes quorum keys from — port of
     * `SDK.QuorumMode`. [ffiValue] is the native `ContextProviderMode`.
     */
    enum class QuorumMode(val ffiValue: Int) {
        /**
         * SPV first while it is synced, with the trusted quorum service
         * serving any key SPV cannot, such as a quorum SPV has not caught up
         * with; the trusted service alone whenever SPV is not synced. Every
         * key comes from one of the two, so Auto is only as strong as the
         * trusted service: whoever controls it and a node can have a proof
         * accepted that names a quorum SPV does not hold, and cutting the
         * client off from its SPV peers moves every key onto it. Use [SPV]
         * when proofs must never be verified with its keys.
         */
        AUTO(0),

        /** SPV only; proofs fail whenever SPV is not synced. */
        SPV(1),

        /** The trusted quorum service only. */
        TRUSTED(2),
    }

    /** Which quorum-key source proof verification asks first — port of `SDK.QuorumSource`. */
    enum class QuorumSource {
        TRUSTED,
        SPV,

        /** The SDK's context provider does not say where its keys come from. */
        CUSTOM,
    }

    /**
     * Outcome of [installFileLogging]. The native installer returns a
     * single boolean whose `false` conflates its two failure modes —
     * field logs showed exactly that: "NOT installed (subscriber already
     * set or dir unwritable)" with no way to tell which. This type keeps
     * them apart so the failure is diagnosable from a log line.
     */
    enum class FileLoggingInstall {
        /** This call installed the file-logging subscriber. */
        INSTALLED,

        /**
         * A process-global tracing subscriber was already set (first init
         * wins — e.g. console logging via [enableLogging] ran first, or
         * another in-process library installed one). The `tracing` API has
         * no way to attach layers to an already-installed subscriber, so
         * file logging cannot be added after the fact; install file
         * logging FIRST if both are wanted.
         */
        ALREADY_SET,

        /**
         * The session root — or one of the fixed log destinations the
         * native installer creates/opens under it (`dash_sdk/run.log`,
         * `build_info.txt`, …) — could not be created or written; file
         * logging was not attempted (the native installer would have
         * failed on the same path). The blocked path is named in the
         * logged warning.
         */
        SESSION_ROOT_UNWRITABLE,
    }

    @Serializable
    private data class MasternodesEnvelope(
        val success: Boolean,
        val data: List<MasternodeEntry> = emptyList(),
    )

    /**
     * One `/masternodes` entry. Wire keys are camelCase; optional fields
     * mirror the Swift decoder's tolerance (`SDK.swift`
     * `discoverActiveMasternodes`) — a single strict field would fail the
     * whole devnet discovery.
     */
    // `internal`, not public: this is a wire-format DTO for the `/masternodes`
    // response, touched only by the `private` [MasternodesEnvelope] and
    // `internal` [parseActiveMasternodes] — never returned by a public function
    // (public discovery returns the non-@Serializable [ActiveMasternode]). Keeping
    // it out of the public ABI means its generated `serializer()` isn't public
    // API, so consumers of the published coordinate don't need
    // kotlinx-serialization on their compile classpath and it can stay
    // `implementation`.
    @Serializable
    internal data class MasternodeEntry(
        val address: String,
        val status: String = "",
        val platformHTTPPort: Int? = null,
        val versionCheck: String? = null,
    )

    /** A discovered active masternode: SPV peer address + DAPI URL. */
    data class ActiveMasternode(val spvPeer: String, val dapiUrl: String)

    companion object {
        /**
         * Native-free instance for JVM lifecycle tests: handle 0 makes
         * [HandleCleanup] skip `SdkNative.destroy`, so the queryGate /
         * closeSuspending semantics are testable without the .so loaded.
         */
        internal fun forLifecycleTest(onCleanup: (() -> Unit)? = null): Sdk =
            Sdk(0L, Network.TESTNET, onCleanup)

        private val json = Json { ignoreUnknownKeys = true }

        private const val LOG_TAG = "DashSdk"

        /** One-time native library load + `dash_sdk_init`. Idempotent. */
        fun initialize() = NativeLoader.ensureLoaded()

        /**
         * Best-effort record of which call is KNOWN to have claimed the
         * process-global tracing subscriber, for the
         * [ALREADY_SET][FileLoggingInstall.ALREADY_SET] diagnostic. Only
         * [installFileLogging] can assert this: its native installer
         * reports whether THIS call installed the subscriber. In-process
         * bookkeeping only — a subscriber installed outside this companion
         * (another library) is invisible here, so a `null` value means
         * "not through this API", not "none".
         */
        @Volatile
        private var subscriberClaimedBy: String? = null

        /**
         * Best-effort record of the first [enableLogging] call, kept apart
         * from [subscriberClaimedBy] because it is only an ATTEMPT: the
         * native console installer returns nothing and deliberately
         * swallows a lost `try_init()` race, so the call proves the console
         * path ran — not that it won the subscriber slot. A library outside
         * this API may already have held it.
         */
        @Volatile
        private var subscriberAttemptedBy: String? = null

        /** Enable console (logcat) logging for SDK operations. */
        fun enableLogging(level: LogLevel = LogLevel.DEBUG) {
            initialize()
            SdkNative.enableLogging(level.value)
            // First-wins bookkeeping, recorded as an ATTEMPT only, never as
            // the claimant: console logging installs a subscriber when the
            // slot is free — the most common reason a later
            // enableFileLogging finds it taken — but the native call cannot
            // report whether it actually won, so asserting a claim here
            // would name the wrong claimant whenever another library got in
            // first.
            if (subscriberAttemptedBy == null) {
                subscriberAttemptedBy = "console logging (enableLogging)"
            }
        }

        /**
         * Route the global tracing subscriber to per-bucket files under
         * [sessionRoot]. Returns true only when THIS call installed it —
         * boolean-compat wrapper around [installFileLogging], which callers
         * should prefer: it reports WHICH condition failed (subscriber
         * already set vs. session root unwritable, with the path) instead
         * of an undiagnosable false.
         */
        fun enableFileLogging(level: LogLevel = LogLevel.DEBUG, sessionRoot: String): Boolean =
            installFileLogging(level, sessionRoot) == FileLoggingInstall.INSTALLED

        /**
         * [enableFileLogging] with a diagnosable outcome. On failure the
         * distinguishing condition is also logged as a warning (tag
         * `DashSdk`), so field logs no longer show the ambiguous
         * "NOT installed (subscriber already set or dir unwritable)":
         *
         * - [FileLoggingInstall.SESSION_ROOT_UNWRITABLE] — [sessionRoot],
         *   or one of the fixed log destinations the native installer
         *   creates/opens under it, could not be created/written; checked
         *   BEFORE touching the native installer, and the logged warning
         *   names the exact blocked path.
         * - [FileLoggingInstall.ALREADY_SET] — every fixed log destination
         *   IS writable, yet the native installer reported failure. With
         *   its I/O legs ruled out up front, that is attributed to a global
         *   tracing subscriber already existing (first init wins). The
         *   `tracing` API cannot re-route an installed subscriber, so the
         *   fix is ordering: install file logging before [enableLogging].
         *   The warning names the in-process claimant when the subscriber
         *   verifiably went through this API, or the first in-process
         *   ATTEMPT ([enableLogging]) as "most likely". Diagnosed by
         *   elimination, not reported by the native boundary (a bare
         *   boolean): an I/O failure racing in between the probe and the
         *   install — or a destination a future native version adds —
         *   would still be misattributed here.
         */
        fun installFileLogging(
            level: LogLevel = LogLevel.DEBUG,
            sessionRoot: String,
        ): FileLoggingInstall {
            val root = File(sessionRoot)
            val blocked = firstUnwritableLogDestination(root)
            if (blocked != null) {
                android.util.Log.w(
                    LOG_TAG,
                    "SDK file logging NOT installed: session-root log " +
                        "destination cannot be created/written: " +
                        blocked.absolutePath,
                )
                return FileLoggingInstall.SESSION_ROOT_UNWRITABLE
            }
            initialize()
            return if (SdkNative.enableFileLogging(level.value, sessionRoot)) {
                subscriberClaimedBy = "file logging (enableFileLogging)"
                FileLoggingInstall.INSTALLED
            } else {
                val blame = when {
                    subscriberClaimedBy != null -> "by $subscriberClaimedBy"
                    subscriberAttemptedBy != null ->
                        "most likely by $subscriberAttemptedBy — recorded as " +
                            "an attempt only (its native installer cannot " +
                            "report whether it won the slot), so an earlier " +
                            "claim from outside this API is also possible"
                    else -> "by something outside this API (another " +
                        "in-process library, or a subscriber surviving " +
                        "from an earlier init)"
                }
                android.util.Log.w(
                    LOG_TAG,
                    "SDK file logging NOT installed at ${root.absolutePath}: every " +
                        "fixed log destination is writable, so a global tracing " +
                        "subscriber was already set — $blame. First init wins and " +
                        "the tracing API cannot re-route an installed subscriber; " +
                        "call enableFileLogging before enableLogging to get file logs.",
                )
                FileLoggingInstall.ALREADY_SET
            }
        }

        /**
         * The fixed destinations `platform_wallet_enable_file_logging`
         * creates/opens under the session root — keep in sync with
         * `packages/rs-platform-wallet-ffi/src/logging.rs`. Probed by
         * [firstUnwritableLogDestination] BEFORE the native call so that a
         * native `false` can be attributed to the subscriber slot rather
         * than to I/O: probing only the root was not enough (e.g. a regular
         * FILE at `$root/dash_sdk` fails the native `create_dir_all` while
         * the root itself probes writable — previously misreported as
         * [FileLoggingInstall.ALREADY_SET]).
         */
        private val NATIVE_LOG_DESTINATIONS = listOf(
            "dash_sdk/run.log",
            "dash_sdk/metrics.log",
            "platform_wallet/run.log",
            "platform_wallet/metrics.log",
            "dash_spv/run.log",
            "key_wallet/run.log",
            "grpc/run.log",
            "build_info.txt",
        )

        /**
         * Whether [root] — and every fixed log destination under it — can
         * be created/written. Boolean wrapper around
         * [firstUnwritableLogDestination]; `internal` so the pre-native
         * gate is JVM-testable.
         */
        internal fun sessionRootWritable(root: File): Boolean =
            firstUnwritableLogDestination(root) == null

        /**
         * The first path the native installer needs that cannot be
         * created/written, or `null` when the whole fixed destination set
         * probes writable. Parent directories are pre-created exactly as
         * the native `create_dir_all` would (behavior-identical, not an
         * extra side effect). Writability is probed with a real
         * create-and-delete of a UNIQUELY named temp file: a fixed probe
         * name could destroy a caller-owned entry of the same name in the
         * caller-selected session root, and concurrent probes would delete
         * each other's file and misreport a writable directory — only the
         * file this invocation created is ever deleted.
         */
        internal fun firstUnwritableLogDestination(root: File): File? {
            if (!directoryWritable(root)) return root
            for (relative in NATIVE_LOG_DESTINATIONS) {
                val destination = File(root, relative)
                val parent = destination.parentFile ?: root
                if (!directoryWritable(parent)) return parent
                // The native open is create(true).append(true): an existing
                // entry must be a writable regular file (a directory, or an
                // unwritable file, at the path fails that open).
                if (destination.exists() && !(destination.isFile && destination.canWrite())) {
                    return destination
                }
            }
            return null
        }

        private fun directoryWritable(dir: File): Boolean = try {
            dir.mkdirs()
            if (!dir.isDirectory) {
                false
            } else {
                val probe = File.createTempFile(".dash_sdk_write_probe", null, dir)
                probe.delete()
                true
            }
        } catch (_: Exception) {
            false
        }

        /**
         * Create an SDK instance with the adaptive context provider, in
         * [QuorumMode.AUTO] — port of `SDK.init(network:platformVersion:)`
         * (`SwiftDashSDK/SDK.swift`),
         * whose `contextProvider` defaults to `.adaptive`. Proofs are
         * verified with the trusted quorum service's keys until a
         * [org.dashfoundation.dashsdk.wallet.PlatformWalletManager] built on
         * this SDK runs SPV and it has synced, then with SPV's keys, and
         * still with the trusted service's for any key SPV cannot serve. An
         * SDK no manager serves verifies like a trusted one. Only one manager
         * serves an SDK: building a second on it while the first is open
         * throws, so close a manager before building another on the same
         * SDK.
         *
         * Same as `create(config, ContextProviderKind.ADAPTIVE)`.
         */
        suspend fun create(config: SdkConfig): Sdk = create(config, ContextProviderKind.ADAPTIVE)

        /**
         * Create an SDK instance with [contextProvider] — port of
         * `SDK.init(network:platformVersion:contextProvider:)`
         * (`SwiftDashSDK/SDK.swift`) including the
         * override gating and devnet auto-discovery policy:
         *
         * - Regtest: DAPI/quorum overrides applied unconditionally (Rust
         *   has no built-in defaults for regtest).
         * - Devnet: quorum URL required; the DAPI list is ALWAYS
         *   auto-discovered fresh from `{quorumUrl}/masternodes` so the
         *   path self-heals when nodes churn.
         * - Mainnet/testnet: overrides only under [SdkConfig.useDockerSetup];
         *   otherwise Rust picks canonical seeds and quorum endpoints.
         */
        suspend fun create(
            config: SdkConfig,
            contextProvider: ContextProviderKind,
        ): Sdk = withContext(Dispatchers.IO) {
            initialize()

            val network = config.network
            val useOverrides = network == Network.REGTEST ||
                network == Network.DEVNET ||
                config.useDockerSetup
            val quorumUrl = if (useOverrides) config.quorumUrl?.takeIf { it.isNotEmpty() } else null

            val dapiAddresses: String? = when {
                network == Network.DEVNET ->
                    quorumUrl?.let { discoverDapiAddresses(it, defaultDapiPort(network)) }
                useOverrides ->
                    config.dapiAddresses?.takeIf { it.isNotEmpty() }
                        ?: SdkConfig.DEFAULT_LOCAL_DAPI
                else -> null
            }

            val createNative = when (contextProvider) {
                ContextProviderKind.TRUSTED -> SdkNative::createTrusted
                ContextProviderKind.ADAPTIVE -> SdkNative::createAdaptive
            }
            val handle = mapNativeErrors {
                createNative(
                    network.ffiValue,
                    dapiAddresses,
                    quorumUrl,
                    config.skipAssetLockProofVerification,
                    config.requestRetryCount,
                    config.requestTimeoutMs,
                    config.platformVersion,
                )
            }
            Sdk(handle, network)
        }

        /**
         * Fetch `{quorumBase}/masternodes` and return active nodes —
         * port of `SDK.discoverActiveMasternodes`. Both the DAPI list and
         * the SPV peer list derive from this. Filters to
         * `status == ENABLED && versionCheck == success` to match the Rust
         * trusted-context provider's active-node policy. Returns null on
         * any failure (timeout, JSON shape mismatch, no active nodes).
         *
         * Compatibility overload retaining the original public JVM descriptor
         * `(Ljava/lang/String;)Ljava/util/List;`. Mainnet's standard HTTPS
         * port remains the legacy default; network-aware callers use the
         * explicit two-argument overload below.
         */
        fun discoverActiveMasternodes(quorumBase: String): List<ActiveMasternode>? =
            discoverActiveMasternodes(quorumBase, 443)

        fun discoverActiveMasternodes(
            quorumBase: String,
            defaultDapiPort: Int,
        ): List<ActiveMasternode>? {
            val base = quorumBase.trimEnd('/')
            val url = try {
                URI("$base/masternodes").toURL()
            } catch (_: Exception) {
                return null
            }
            val body = fetchBounded(url) ?: return null
            return parseActiveMasternodes(body, defaultDapiPort)
        }

        /**
         * GET [url] and return the body as UTF-8, or null on any failure, a
         * body over [maxBytes], or a request not finished [deadlineMs] after
         * it started (headers included).
         */
        internal fun fetchBounded(
            url: URL,
            deadlineMs: Long = MASTERNODES_DEADLINE_MS,
            maxBytes: Int = MASTERNODES_MAX_BYTES,
        ): String? {
            val deadlineNanos = System.nanoTime() + deadlineMs * 1_000_000
            return try {
                val connection = url.openConnection() as HttpURLConnection
                connection.connectTimeout = 5_000
                connection.readTimeout = 5_000
                connection.requestMethod = "GET"
                // The read timeout bounds each read only, and opening the
                // stream resolves the host and waits for the response
                // headers before the body loop checks its deadline: the
                // caller stops waiting at the deadline wherever the request
                // is stuck. Disconnecting can itself wait for a read in
                // progress, so it never runs on the caller's thread.
                withDeadline(deadlineMs, abort = connection::disconnect) {
                    try {
                        connection.inputStream.use { readBounded(it, maxBytes, deadlineNanos) }
                    } finally {
                        connection.disconnect()
                    }
                }
            } catch (_: Exception) {
                null
            }
        }

        /**
         * Largest `/masternodes` body read, far above a mainnet-sized list.
         * The endpoint may be a user-entered devnet URL, so a larger body is
         * refused rather than buffered.
         */
        private const val MASTERNODES_MAX_BYTES = 16 * 1024 * 1024

        /**
         * Overall time allowed for a `/masternodes` lookup. The read timeout
         * bounds each read only, so a server trickling bytes would otherwise
         * keep the lookup open indefinitely.
         */
        private const val MASTERNODES_DEADLINE_MS = 15_000L

        /**
         * Run [block] and return its result, or throw an [IOException] once
         * [timeoutMs] have passed. [block] runs on its own daemon thread, so
         * the caller returns at the deadline even when [block] is stuck in a
         * call nothing can interrupt, such as a host name lookup. [abort]
         * is then called to make [block] end soon, such as by disconnecting
         * the connection it reads from; its thread is left to finish.
         * [abort] runs on a thread of its own too, since it may block.
         * Also throws when [MAX_OUTSTANDING_REQUESTS] blocks are running.
         */
        internal fun <T> withDeadline(timeoutMs: Long, abort: () -> Unit, block: () -> T): T {
            // A slot is held until [block], and an [abort] started for it,
            // have really ended, not until the caller stopped waiting.
            if (!requestSlots.tryAcquire()) {
                throw IOException("$MAX_OUTSTANDING_REQUESTS earlier requests are still running")
            }
            val threads = AtomicInteger(1)
            fun leave() {
                if (threads.decrementAndGet() == 0) requestSlots.release()
            }
            fun startAbort() {
                // Nothing is left to abort once the request has ended.
                while (true) {
                    val running = threads.get()
                    if (running == 0) return
                    if (threads.compareAndSet(running, running + 1)) break
                }
                startOrLeave("dash-sdk-bounded-request-abort", ::leave) { abort() }
            }
            val task = FutureTask(Callable { block() })
            startOrLeave("dash-sdk-bounded-request", ::leave, task)
            try {
                return task.get(timeoutMs, TimeUnit.MILLISECONDS)
            } catch (e: ExecutionException) {
                throw e.cause ?: e
            } catch (_: TimeoutException) {
                startAbort()
                throw IOException("the request did not finish in $timeoutMs ms")
            } catch (e: InterruptedException) {
                startAbort()
                Thread.currentThread().interrupt()
                throw e
            }
        }

        /**
         * How many [withDeadline] requests may be running at once, counting
         * those whose caller already gave up on them and their aborts:
         * retries against a host that never answers cannot pile up threads.
         */
        internal const val MAX_OUTSTANDING_REQUESTS = 4
        private val requestSlots = Semaphore(MAX_OUTSTANDING_REQUESTS)

        /**
         * Run [task] on a daemon thread and call [leave] when it ends, or at
         * once if the thread cannot be started.
         */
        private fun startOrLeave(name: String, leave: () -> Unit, task: Runnable) {
            val thread = Thread(
                {
                    try {
                        task.run()
                    } finally {
                        leave()
                    }
                },
                name,
            ).apply { isDaemon = true }
            try {
                thread.start()
            } catch (e: Throwable) {
                leave()
                throw e
            }
        }

        /**
         * [input] as UTF-8, or null once it passes [maxBytes] or a read
         * returns after [deadlineNanos] (on the [System.nanoTime] clock).
         * A read in progress is bounded by the connection's read timeout.
         */
        internal fun readBounded(
            input: InputStream,
            maxBytes: Int,
            deadlineNanos: Long,
            nanoTime: () -> Long = System::nanoTime,
        ): String? {
            val out = ByteArrayOutputStream()
            val buffer = ByteArray(8 * 1024)
            while (true) {
                if (nanoTime() - deadlineNanos > 0) return null
                val read = input.read(buffer)
                if (read < 0) return out.toByteArray().decodeToString()
                if (out.size() + read > maxBytes) return null
                out.write(buffer, 0, read)
            }
        }

        /**
         * Parse a `/masternodes` response body into active nodes. Split
         * from the fetch for testability; filtering rules documented on
         * [discoverActiveMasternodes].
         */
        internal fun parseActiveMasternodes(
            body: String,
            defaultDapiPort: Int = 443,
        ): List<ActiveMasternode>? {
            val envelope = try {
                json.decodeFromString<MasternodesEnvelope>(body)
            } catch (_: Exception) {
                return null
            }
            if (!envelope.success) return null

            val active = envelope.data.mapNotNull { mn ->
                if (mn.status != "ENABLED" || mn.versionCheck != "success") return@mapNotNull null
                val host = endpointHost(mn.address) ?: return@mapNotNull null
                val urlHost = if (':' in host) "[$host]" else host
                val dapiPort = mn.platformHTTPPort ?: defaultDapiPort
                ActiveMasternode(spvPeer = mn.address, dapiUrl = "https://$urlHost:$dapiPort")
            }
            return active.ifEmpty { null }
        }

        private fun discoverDapiAddresses(quorumBase: String, defaultDapiPort: Int): String? =
            discoverActiveMasternodes(quorumBase, defaultDapiPort)
                ?.joinToString(",") { it.dapiUrl }

        private fun defaultDapiPort(network: Network): Int =
            if (network == Network.MAINNET) 443 else 1443

        private fun endpointHost(address: String): String? {
            if (address.startsWith('[')) {
                val closing = address.indexOf(']')
                return address.substring(1, closing.takeIf { it > 1 } ?: return null)
            }
            val separator = address.lastIndexOf(':')
            if (separator <= 0 || ':' in address.substring(0, separator)) return null
            return address.substring(0, separator)
        }

        /** Whether the native library was built with shielded (Orchard) support. */
        fun hasShielded(): Boolean {
            initialize()
            return SdkNative.hasShielded()
        }

        /**
         * The quorum service base URL of the devnet named [devnetName],
         * `https://quorums.<name>.networks.dash.org`, as the Rust trusted
         * context provider resolves it.
         *
         * @throws org.dashfoundation.dashsdk.errors.DashSdkError for a name
         *   the provider refuses: empty, characters other than letters,
         *   digits and hyphens, a leading or trailing hyphen, or a reserved
         *   network name such as `mainnet`
         */
        fun devnetQuorumBaseUrl(devnetName: String): String {
            initialize()
            return mapNativeErrors { SdkNative.devnetQuorumBaseUrl(devnetName) }
        }

        /** Native SDK version string. */
        fun version(): String {
            initialize()
            return SdkNative.version()
        }
    }
}
