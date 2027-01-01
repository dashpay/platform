package org.dashfoundation.dashsdk.wallet

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.dashfoundation.dashsdk.batch.WalletWriteEvidenceResult
import org.dashfoundation.dashsdk.batch.WalletWriteResult
import org.dashfoundation.dashsdk.batch.sendWithWaitResult
import org.dashfoundation.dashsdk.batch.waitResultSlot
import org.dashfoundation.dashsdk.batch.walletWriteEvidenceResult
import org.dashfoundation.dashsdk.errors.mapNativeErrors
import org.dashfoundation.dashsdk.errors.readingPaidOutput
import org.dashfoundation.dashsdk.ffi.AddressPrivateKeyNative
import org.dashfoundation.dashsdk.ffi.AssetLockBuiltBridge
import org.dashfoundation.dashsdk.ffi.NativeCleaner
import org.dashfoundation.dashsdk.ffi.TokensNative
import org.dashfoundation.dashsdk.ffi.WalletManagerNative
import org.dashfoundation.dashsdk.persistence.decodeOutPointHex
import org.dashfoundation.dashsdk.persistence.encodeOutPointHex
import org.dashfoundation.dashsdk.persistence.outpointTxid
import org.dashfoundation.dashsdk.tokens.translateManagedIdentityNotFoundToZero
import java.util.concurrent.atomic.AtomicLong

/**
 * Thin per-wallet wrapper over a native `PlatformWallet` handle — port of
 * `ManagedPlatformWallet.swift`.
 *
 * Like the Swift type, this **owns the wallet handle** and destroys it
 * (`platform_wallet_destroy`, which drops the manager's `Arc` clone) via
 * [close] or the [NativeCleaner] backstop. The Rust `PlatformWalletManager`
 * keeps its own registration; destroying this wrapper's handle only drops
 * one `Arc` clone, so it is safe even while the manager still holds the
 * wallet.
 *
 * All native reads are cheap in-memory lookups but are still confined to
 * [Dispatchers.IO] at the suspend boundary and go through `mapNativeErrors`
 * so callers only ever see the public error hierarchy.
 *
 * @property walletId the 32-byte wallet id (hex-keyed in the manager map).
 */
class ManagedPlatformWallet internal constructor(
    handle: Long,
    val walletId: ByteArray,
    // Owning manager's teardown fence: ops that borrow the manager's raw
    // signer/resolver handles run on the CALLER's scope, so manager
    // teardown must await them through this gate before freeing the boxes.
    // Null only for bare test construction (no fence, old behavior).
    internal val gate: TeardownGate? = null,
    // The owning manager's signer and mnemonic resolver handles, read inside
    // [gate], so a call cannot borrow handles that another manager may free.
    internal val managerSignerHandle: (() -> Long)? = null,
    internal val managerMnemonicResolverHandle: (() -> Long)? = null,
) : AutoCloseable {

    private val handleRef = AtomicLong(handle)
    private val cleanable = NativeCleaner.register(this, HandleCleanup(handleRef))

    /** Raw native `PlatformWallet` handle; throws if the wrapper was closed. */
    val handle: Long
        get() = handleRef.get().also {
            check(it != 0L) { "ManagedPlatformWallet has been closed" }
        }

    val isClosed: Boolean get() = handleRef.get() == 0L

    /** Hex form of [walletId] — the manager-map key and nav-arg format. */
    val walletIdHex: String = walletId.joinToString("") { "%02x".format(it) }

    /**
     * Token state-transition surface bound to this wallet's handle — the
     * Kotlin analog of the Swift `ManagedPlatformWallet` token-action
     * extension (`TokenActions.swift`). Stateless: each call reads
     * [handle] afresh, so a closed wrapper fails fast.
     */
    val tokens: org.dashfoundation.dashsdk.tokens.Tokens
        get() = org.dashfoundation.dashsdk.tokens.Tokens(handle, gate)

    /**
     * Group-action discovery bound to this wallet's handle — the Kotlin
     * analog of the Swift `TokenGroupActionQueries.swift` extension.
     */
    val groups: org.dashfoundation.dashsdk.tokens.Groups
        // Ungated on purpose: Groups' queries are Arc-based wallet-handle
        // reads (no signer/resolver borrow), safe concurrent with teardown.
        get() = org.dashfoundation.dashsdk.tokens.Groups(handle)

    /**
     * DashPay contact/payment surface bound to this wallet's handle —
     * the Kotlin analog of the Swift `ManagedPlatformWallet` DashPay
     * extension.
     */
    val dashpay: org.dashfoundation.dashsdk.tokens.Dashpay
        get() = org.dashfoundation.dashsdk.tokens.Dashpay(handle, gate)

    /**
     * Reading private document types' entries (protocol version 15) bound to this wallet's
     * handle — the Kotlin analog of Swift's `ManagedPlatformWallet.readPrivateDocumentEntries`.
     */
    val privateDocuments: PrivateDocuments
        get() = PrivateDocuments(handle, gate)

    /**
     * Data-contract create surface bound to this wallet's handle — the
     * Kotlin analog of Swift's `ManagedPlatformWallet.createDataContract`.
     */
    val dataContracts: org.dashfoundation.dashsdk.identity.DataContracts
        get() = org.dashfoundation.dashsdk.identity.DataContracts(handle, gate)

    /** Lock-free balance snapshot from Rust's in-memory state. */
    data class Balance(
        val confirmed: Long,
        val unconfirmed: Long,
        val immature: Long,
        val locked: Long,
    )

    /**
     * Read the wallet's lock-free balance — port of Swift's `balance()`.
     * Calls `platform_wallet_get_balance` (atomic reads, no disk I/O).
     */
    suspend fun balance(): Balance = withContext(Dispatchers.IO) {
        val b = mapNativeErrors { WalletManagerNative.walletGetBalance(handle) }
        Balance(
            confirmed = b.getOrElse(0) { 0L },
            unconfirmed = b.getOrElse(1) { 0L },
            immature = b.getOrElse(2) { 0L },
            locked = b.getOrElse(3) { 0L },
        )
    }

    /** Funding-source selector for [sendToAddresses] / [buildSignedPayment]. */
    enum class AccountType(val ffiValue: Int) {
        BIP44(0),
        BIP32(1),

        /** The CoinJoin account (Swift `CoreTransactionBuilder.AccountType.coinJoin`). */
        COIN_JOIN(2),

        /**
         * Pool every spendable transparent source — BIP44 + BIP32 + all
         * DashPay contact-receiving accounts — with change returning to
         * BIP44. CoinJoin is excluded (separate privacy domain), as are a
         * contact's watch-only coins. The default for plain sends, so funds
         * a contact paid us are spendable without picking an account.
         */
        ALL_SPENDABLE(3),
    }

    /**
     * The transient core-wallet handle for UTXO management, addresses, and
     * transaction broadcasting — port of Swift's
     * `ManagedPlatformWallet.coreWallet()`. The returned [ManagedCoreWallet]
     * owns the handle and destroys it on `close()` / GC.
     */
    fun coreWallet(): ManagedCoreWallet =
        ManagedCoreWallet(mapNativeErrors { WalletManagerNative.platformWalletGetCore(handle) })

    /**
     * Build, sign, and broadcast a Core payment to [recipients], returning
     * the broadcast txid as a lowercase hex string.
     *
     * Mirrors the `.coreToCore` flow in Swift's `SendViewModel.executeSend`
     * (SendViewModel.swift:515-533): drive a [CoreTransactionBuilder] step by
     * step (`new → addOutput* → finalizeAtomic`), then consume the finalized
     * handle through broadcast. Rust atomically selects and reserves inputs
     * before signing; Kotlin only marshals outputs and owns the handle lifetime.
     *
     * Cancellation: a payment that was broadcast after its caller was cancelled
     * still returns its txid ([opReturningCompletedResult]). Handle the result
     * before the next suspension point.
     *
     * @param network the wallet network — output/change addresses are
     *   validated against it Rust-side (Swift's `SendViewModel` likewise hands
     *   the app network to the builder). The atomic finalizer re-checks it
     *   against the wallet's own network.
     * @param coreSignerHandle the manager's `MnemonicResolverHandle`
     *   (`PlatformWalletManager.mnemonicResolverHandle`) — used for the
     *   Core ECDSA signatures. No private key crosses the boundary.
     */
    suspend fun sendToAddresses(
        recipients: List<Pair<String, Long>>,
        network: org.dashfoundation.dashsdk.Network,
        coreSignerHandle: Long,
        accountType: AccountType = AccountType.ALL_SPENDABLE,
        accountIndex: Int = 0,
    ): String = gate.opReturningCompletedResult {
        require(accountIndex >= 0) { "accountIndex must be non-negative, got $accountIndex" }
        require(recipients.isNotEmpty()) { "recipients must not be empty" }
        require(recipients.all { it.second > 0 }) {
            "every recipient amount must be positive"
        }
        val builderAccountType = when (accountType) {
            AccountType.BIP44 -> CoreTransactionBuilder.AccountType.BIP44
            AccountType.BIP32 -> CoreTransactionBuilder.AccountType.BIP32
            AccountType.COIN_JOIN -> CoreTransactionBuilder.AccountType.COIN_JOIN
            AccountType.ALL_SPENDABLE -> CoreTransactionBuilder.AccountType.ALL_SPENDABLE
        }
        mapNativeErrors {
            val builder = CoreTransactionBuilder(network)
            // `finalizeAtomic` consumes the builder; `use` still safely
            // destroys it on the pre-finalize failure paths (addOutput throws).
            val signedTx = builder.use {
                for ((address, amount) in recipients) {
                    it.addOutput(address, amount)
                }
                it.finalizeAtomic(
                    this@ManagedPlatformWallet,
                    builderAccountType,
                    accountIndex,
                    coreSignerHandle,
                )
            }
            signedTx.use { tx -> coreWallet().use { core -> core.broadcastTransaction(tx) } }
        }
    }

    /**
     * A built, signed Core transaction whose funding UTXOs are reserved,
     * awaiting a deferred [broadcastSigned] or [releaseReservation] — the
     * split-out result of [buildSignedPayment] for BIP70/BIP270 (CTX/DashSpend)
     * flows that must sign now, POST the raw bytes to a merchant server, and
     * broadcast only on the server's ack.
     *
     * **Owns the reservation token.** The blocking native registration mints the
     * token before this object exists, so if the object were then discarded —
     * the caller drops it, or a coroutine cancellation is observed after
     * [buildSignedPayment]'s native call returned — the token (and its funding
     * reservation) would be orphaned until key-wallet's TTL. This type is
     * therefore [AutoCloseable] with a [NativeCleaner] GC backstop: [close], or
     * GC if you never call it, releases the token exactly once. Release is
     * idempotent native-side and tokens are process-unique (never reused), so
     * releasing a token already consumed by [broadcastSigned] /
     * [releaseReservation] — or releasing twice — is a harmless no-op. A caller
     * that broadcasts or releases can still `use`/close this object; a caller
     * that abandons it is covered by GC.
     *
     * @property txidHex the transaction id (lowercase hex) the broadcast will
     *   return — computed from the signed bytes Rust-side so it matches exactly.
     * @property rawTxBytes the consensus-serialized signed transaction, to hand
     *   to the merchant server.
     * @property feeDuffs the fee the build charged, in duffs.
     * @property reservationToken the opaque token for [broadcastSigned] /
     *   [releaseReservation]. Valid only for this wallet instance and only until
     *   consumed by one of those calls (or released by [close] / GC).
     */
    class SignedCoreTransaction internal constructor(
        val txidHex: String,
        val rawTxBytes: ByteArray,
        val feeDuffs: Long,
        val reservationToken: Long,
        /**
         * Value in duffs of the sole non-OP_RETURN output of the REGISTERED
         * transaction — the one [broadcastSigned] will send.
         *
         * Computed Rust-side during finalization and carried in the
         * registration result, NOT re-derived here from [rawTxBytes]: those
         * bytes are a mutable copy the host owns, while the broadcast uses the
         * registered transaction referenced by [reservationToken]. Deriving it
         * here could report a value the broadcast does not pay.
         *
         * Needed for a DRAIN ([CoreTransactionBuilder.SelectionStrategy.ALL]),
         * where the ENGINE sets this output to `total inputs − fee` and the
         * caller therefore never supplied it. A swap must quote from this and
         * then broadcast THIS payment, so quote and payment cannot disagree.
         *
         * 0 when the payment has no single destination (multi-recipient, or an
         * OP_RETURN-only build) — read that as "not applicable", not "pays
         * nothing".
         */
        val deliverableAmountDuffs: Long = 0,
    ) : AutoCloseable {

        // GC backstop: releases the token if it was neither broadcast nor
        // released. The action must not reference this object (it would never
        // become phantom-reachable), so it captures the token by value.
        private val cleanable = NativeCleaner.register(this, TokenRelease(reservationToken))

        /**
         * Release the funding reservation if this payment was neither broadcast
         * nor released, and drop the token. Idempotent — safe to call after a
         * [broadcastSigned] / [releaseReservation] (native no-op) and safe to
         * call twice. The [NativeCleaner] backstop runs the same release on GC
         * if you never call [close].
         */
        override fun close() = cleanable.clean()

        override fun equals(other: Any?): Boolean =
            other is SignedCoreTransaction &&
                txidHex == other.txidHex &&
                rawTxBytes.contentEquals(other.rawTxBytes) &&
                feeDuffs == other.feeDuffs &&
                reservationToken == other.reservationToken

        override fun hashCode(): Int {
            var result = txidHex.hashCode()
            result = 31 * result + rawTxBytes.contentHashCode()
            result = 31 * result + feeDuffs.hashCode()
            result = 31 * result + reservationToken.hashCode()
            return result
        }

        override fun toString(): String =
            "SignedCoreTransaction(txidHex=$txidHex, feeDuffs=$feeDuffs, " +
                "reservationToken=$reservationToken, rawTxBytes=${rawTxBytes.size} bytes)"

        /** Releases the reservation token exactly once, on [close] or GC. */
        private class TokenRelease(private val token: Long) : Runnable {
            override fun run() {
                WalletManagerNative.coreWalletReleaseSignedPayment(token)
            }
        }

        internal companion object {
            /**
             * Decode the big-endian native BLOB the atomic
             * finalize-and-register FFI returns: `u64 token, u64 feeDuffs,
             * u64 deliverableDuffs, u32 txidLen, txid utf8, u32 txBytesLen,
             * txBytes`. `deliverableDuffs` is computed from the REGISTERED
             * transaction Rust-side (see
             * [SignedCoreTransaction.deliverableAmountDuffs]).
             */
            internal fun fromRegisterBlob(blob: ByteArray): SignedCoreTransaction {
                val buffer = java.nio.ByteBuffer.wrap(blob) // big-endian by default
                val token = buffer.long
                val feeDuffs = buffer.long
                val deliverableDuffs = buffer.long
                val txidLen = buffer.int
                val txidBytes = ByteArray(txidLen)
                buffer.get(txidBytes)
                val txBytesLen = buffer.int
                val rawTxBytes = ByteArray(txBytesLen)
                buffer.get(rawTxBytes)
                return SignedCoreTransaction(
                    txidHex = String(txidBytes, Charsets.UTF_8),
                    rawTxBytes = rawTxBytes,
                    feeDuffs = feeDuffs,
                    reservationToken = token,
                    deliverableAmountDuffs = deliverableDuffs,
                )
            }
        }
    }

    /**
     * Build and sign a Core payment to [recipients] WITHOUT broadcasting,
     * reserving the funding UTXOs and returning a [SignedCoreTransaction] whose
     * [SignedCoreTransaction.reservationToken] later drives [broadcastSigned]
     * (server acked) or [releaseReservation] (abandoned / server nacked).
     *
     * The BIP70/BIP270 counterpart to [sendToAddresses]: those protocols sign,
     * POST the raw bytes to a merchant server, and broadcast only on ack, which
     * a single build-sign-broadcast call cannot express. The
     * `new → addOutput* → finalizeSignedPayment` build runs under the same
     * per-wallet teardown gate ([gate]) as [sendToAddresses]. The single atomic
     * finalize does select + reserve + sign + register under the wallet-manager
     * lock (closing the funding/signing selection race the former split
     * fund-then-sign path had), so once this returns the reservation holds the
     * inputs and [broadcastSigned] / [releaseReservation] operate on the token
     * later.
     *
     * The returned [SignedCoreTransaction] OWNS the token: it is [AutoCloseable]
     * with a GC/[NativeCleaner] backstop, so a token that is neither broadcast
     * nor released is never orphaned. If a cancellation discards the result
     * *after* the blocking native registration already minted the token, this
     * call closes it deterministically on the way out (the gate's
     * cancellation-cleanup handoff) rather than leaving the reservation to the
     * GC backstop or the reservation TTL. Otherwise the backstop releases on GC,
     * or the caller releases via an explicit [SignedCoreTransaction.close];
     * consuming the token via [broadcastSigned] / [releaseReservation] makes
     * that release a native no-op.
     *
     * Process-death note: the reservation is in-memory. An app crash between
     * this call and [broadcastSigned] drops the reservation on restart (the
     * UTXOs become spendable again) — the same property dashj has.
     *
     * ## MAYACHAIN-style deposits
     *
     * The optional builder controls ([opReturnData], [preserveOutputOrder],
     * [changeToFirstInput]) exist for MAYACHAIN/THORChain-style swap deposits
     * (see https://docs.mayaprotocol.com/mayachain-dev-docs/concepts/sending-transactions),
     * where Swift consumers drive the public `CoreTransactionBuilder` directly
     * (packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/CoreWallet/CoreTransactionBuilder.swift:
     * `addOpReturn` / `preserveOutputOrder` / `changeToFirstInput`). On
     * Android the builder is not public, so this is the supported path: pass
     * the vault as the single recipient, the swap memo as [opReturnData], and
     * enable both flags — the built transaction then has the vault at VOUT0,
     * the memo at VOUT1, and change (paid back to the first input's address,
     * which MAYAChain uses to identify the depositor and refund) at VOUT2.
     * Assert that shape from [SignedCoreTransaction.rawTxBytes] before
     * deciding: [broadcastSigned] to submit, or [releaseReservation] /
     * [SignedCoreTransaction.close] to abandon without ever broadcasting.
     *
     * @param network the wallet network — see [sendToAddresses].
     * @param coreSignerHandle the manager's `MnemonicResolverHandle` — see
     *   [sendToAddresses]. No private key crosses the boundary.
     * @param opReturnData if non-null, append a zero-value OP_RETURN output
     *   carrying these bytes after the recipient outputs. Size limits are
     *   enforced Rust-side (the 80-byte standardness ceiling); an oversize
     *   payload fails the build without reserving anything.
     * @param preserveOutputOrder keep outputs in insertion order (skip the
     *   default BIP-69 sort) — required when a protocol assigns meaning to
     *   output indices, as MAYAChain does.
     * @param changeToFirstInput route change back to the first selected
     *   input's address (VIN0) instead of a fresh change address.
     * @param selectionStrategy coin-selection strategy, or null to leave the
     *   builder's default. Pass
     *   [CoreTransactionBuilder.SelectionStrategy.ALL] to DRAIN the funding
     *   account: every spendable UTXO is selected, there is no change, and the
     *   engine sets the single value-carrying output to `total inputs − fee`
     *   — so the `amount` given in [recipients] is IGNORED (pass 0). A
     *   zero-value [opReturnData] carrier may accompany the destination (the
     *   MAYACHAIN "swap my whole balance" case); its bytes are priced into
     *   the fee. Read what the drain will actually pay from
     *   [SignedCoreTransaction.deliverableAmountDuffs] BEFORE broadcasting —
     *   that is the only way to learn the engine-computed amount, and it is
     *   what a swap quote must be taken from.
     *
     *   **A drain's scope is [accountType], which defaults to
     *   [AccountType.ALL_SPENDABLE].** Combined with `ALL`, a call that does
     *   not name an account type sweeps BIP44, BIP32 AND every DashPay
     *   contact-receiving account into one transaction — and, being a drain,
     *   leaves no change: every selected input becomes the destination output
     *   plus fee. That is the intended shape: "send everything" means
     *   everything the wallet can sign for, which before the pooled selector
     *   required sweeping accounts together on-chain first.
     *
     *   Name [AccountType.BIP44], [AccountType.BIP32] or
     *   [AccountType.COIN_JOIN] to confine the drain to one family.
     */
    suspend fun buildSignedPayment(
        recipients: List<Pair<String, Long>>,
        network: org.dashfoundation.dashsdk.Network,
        coreSignerHandle: Long,
        accountType: AccountType = AccountType.ALL_SPENDABLE,
        accountIndex: Int = 0,
        opReturnData: ByteArray? = null,
        preserveOutputOrder: Boolean = false,
        changeToFirstInput: Boolean = false,
        selectionStrategy: CoreTransactionBuilder.SelectionStrategy? = null,
    ): SignedCoreTransaction = gate.opWithCleanupOnCancellation(
        // Native finalization mints the token and transfers reservation ownership
        // to it before the blocking JNI call returns, so the token already exists
        // by the time `withContext` dispatches back to the caller. That handoff is
        // a prompt-cancellation point: if the caller was cancelled while JNI ran,
        // the completed SignedCoreTransaction is discarded before anyone can hold
        // it, leaving only the GC/NativeCleaner backstop — the reservation would
        // then sit until an unpredictable GC cycle or the reservation TTL.
        // Closing the discarded result releases the token deterministically.
        cleanup = { payment: SignedCoreTransaction -> payment.close() },
    ) {
        require(accountIndex >= 0) { "accountIndex must be non-negative, got $accountIndex" }
        require(recipients.isNotEmpty()) { "recipients must not be empty" }
        // A DRAIN has the engine set the destination output to
        // (total inputs − fee), so the caller's amount is ignored and 0 is the
        // honest value to pass. Requiring a positive one here would make
        // "send my whole balance" inexpressible through this API — the caller
        // would have to invent a placeholder the engine then discards.
        val draining = selectionStrategy == CoreTransactionBuilder.SelectionStrategy.ALL
        require(draining || recipients.all { it.second > 0 }) {
            "every recipient amount must be positive (except under " +
                "SelectionStrategy.ALL, where the engine computes it)"
        }
        val builderAccountType = when (accountType) {
            AccountType.BIP44 -> CoreTransactionBuilder.AccountType.BIP44
            AccountType.BIP32 -> CoreTransactionBuilder.AccountType.BIP32
            AccountType.COIN_JOIN -> CoreTransactionBuilder.AccountType.COIN_JOIN
            AccountType.ALL_SPENDABLE -> CoreTransactionBuilder.AccountType.ALL_SPENDABLE
        }
        mapNativeErrors {
            // One atomic native operation: select + reserve + sign + register.
            // `finalizeSignedPayment` consumes the builder on every path, so
            // `use` only needs to destroy it on the pre-finalize failure paths
            // (adding outputs). Selection and reservation commit as a single unit
            // under the wallet-manager lock, so a concurrent deferred build — or a
            // deferred build racing an immediate send — can no longer double-
            // select the same input, restoring the atomicity the removed Kotlin
            // per-wallet send mutex used to provide.
            CoreTransactionBuilder(network).use { builder ->
                for ((address, amount) in recipients) {
                    builder.addOutput(address, amount)
                }
                // Canonical MAYACHAIN sequence: memo after the recipient
                // outputs, then the shape flags — with preserveOutputOrder the
                // built transaction keeps vault=VOUT0 / memo=VOUT1 / change last.
                opReturnData?.let { builder.addOpReturn(it) }
                if (preserveOutputOrder) {
                    builder.preserveOutputOrder()
                }
                if (changeToFirstInput) {
                    builder.changeToFirstInput()
                }
                // Set LAST so it applies to the fully-composed output set: a
                // drain (SelectionStrategy.ALL) requires exactly one
                // value-carrying output, and the engine rejects the build here
                // — before anything is reserved — if the OP_RETURN above
                // carries a value or a second spendable output was added.
                selectionStrategy?.let { builder.setSelectionStrategy(it) }
                builder.finalizeSignedPayment(
                    this@ManagedPlatformWallet,
                    builderAccountType,
                    accountIndex,
                    coreSignerHandle,
                )
            }
        }
    }

    /**
     * Sign [message] with the private key behind [address] and return the
     * signature as base64 — a **classic Dash signed message**, byte-for-byte
     * compatible with dashj's `ECKey.signMessage` and Dash Core's `signmessage`
     * RPC, and verifiable by `verifymessage`, `ECKey.verifyMessage`, and
     * CrowdNode's server-side check. Android port of Swift's
     * `ManagedCoreWallet.signMessage(address:message:)`
     * (`ManagedCoreWallet.swift`), which takes no signer parameter because it
     * builds a per-call `MnemonicResolver` internally; here the manager's
     * resolver handle is passed explicitly, as on the send paths.
     *
     * **The format.** The signed digest is
     * `SHA256d(prefix ‖ varint(bytes.size) ‖ bytes)` over
     * `bytes = message.toByteArray(Charsets.UTF_8)`: the length prefix counts
     * **UTF-8 bytes**, not `String.length`, which counts UTF-16 code units and
     * diverges for any non-ASCII text. The prefix is
     * the historical `"\x19DarkCoin Signed Message:\n"` — *not* `"Dash"`. Dash
     * inherited that string from before the rename and every existing verifier
     * depends on it, so it can never change. The returned signature is the
     * 65-byte BIP-137-style recoverable form (`header ‖ r ‖ s`, with
     * `header = 27 + recoveryId + 4`, the `+ 4` marking a compressed public
     * key), base64-encoded. A verifier recovers the public key from the digest
     * and compares its hash to [address] — which is why only P2PKH addresses
     * can sign: no other payload has a defined recovery comparison.
     *
     * **The CrowdNode use case.** This is the primitive the Android wallet's
     * CrowdNode integration needs: it signs short strings — a withdrawal amount,
     * the account email — which CrowdNode verifies against the address that
     * funded the account. It is a **proof of address ownership, not a spend**:
     * no UTXO is selected, reserved, spent, or broadcast, no balance changes, and
     * nothing is persisted. Calling it repeatedly is free and side-effect-free.
     *
     * **Which addresses can sign.** [address] must be a P2PKH address of *this*
     * wallet, on this wallet's network, already derived into one of its address
     * pools, and belonging to a **signable funds account** (BIP44 / BIP32 /
     * CoinJoin / DashPay-*receiving*). A watch-only DashPay **external** account
     * holds a contact's receiving addresses whose private keys we never had, so
     * those are refused exactly like any other address the wallet does not own:
     * [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.SigningKeyUnavailable].
     *
     * An unparseable, wrong-network, or non-P2PKH address is caller input and
     * surfaces natively as `ErrorInvalidParameter` (2), which has no dedicated
     * Kotlin arm today and therefore arrives as
     * [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.Generic]
     * with `code == 2`; the message names which of the three it was. Branch on
     * [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.SigningKeyUnavailable]
     * to tell "wallet does not own this address" apart from "this is not a
     * usable address".
     *
     * **Determinism.** Signing is RFC6979 deterministic and low-s normalized, so
     * the same ([address], [message]) pair on the same seed always returns the
     * same string. Two calls yielding different signatures means the key or the
     * message differed.
     *
     * Runs through the manager's [TeardownGate] like every other native op.
     *
     * @param address the P2PKH address whose key signs; must be one this wallet
     *   owns and has derived.
     * @param message the string to sign, **verbatim** as UTF-8. It is
     *   length-prefixed into the digest, so trailing whitespace and newlines are
     *   significant and the verifier must receive the identical bytes. An empty
     *   string is valid. Must be well-formed text: a string holding an unpaired
     *   UTF-16 surrogate has no UTF-8 encoding and is rejected with
     *   [org.dashfoundation.dashsdk.errors.DashSdkError.InvalidParameter] by
     *   the native boundary rather than signed after a silent substitution.
     * @param coreSignerHandle the manager's `MnemonicResolverHandle`
     *   (`PlatformWalletManager.mnemonicResolverHandle`); no private key crosses
     *   the boundary.
     * @return the base64 signature (88 characters for the 65-byte payload).
     */
    suspend fun signMessage(
        address: String,
        message: String,
        coreSignerHandle: Long,
    ): String = gate.op {
        require(address.isNotEmpty()) { "address must not be empty" }
        mapNativeErrors {
            coreWallet().use { core ->
                core.signMessage(address, message, coreSignerHandle)
            }
        }
    }

    /**
     * Broadcast the deferred payment behind [token] (from [buildSignedPayment])
     * and return its broadcast txid — the "merchant server acked" arm. Consumes
     * the token. Rather than double-broadcasting, an unusable token throws one
     * of three sibling errors: already consumed / unknown
     * ([org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ReservationTokenConsumed],
     * e.g. a second [broadcastSigned] with the same token), a different wallet
     * generation
     * ([org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.ReservationWalletMismatch],
     * e.g. a re-created wallet), or aged out
     * ([org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.StaleReservationToken]).
     * Operates on the token directly (the inputs are already reserved).
     *
     * Callers holding a [SignedCoreTransaction] should prefer the object
     * overload: with the bare token, the source object must stay strongly
     * reachable until this call returns, or its GC backstop can release the
     * reservation mid-broadcast.
     *
     * Cancellation: as for [sendToAddresses].
     */
    suspend fun broadcastSigned(token: Long): String = gate.opReturningCompletedResult {
        broadcastReserved(token)
    }

    private fun broadcastReserved(token: Long): String = mapNativeErrors {
        coreWallet().use { core -> core.broadcastSignedPayment(token) }
    }

    /**
     * Broadcast [payment] and return its txid — the object-owning form of
     * [broadcastSigned]. Prefer this over passing the bare
     * [SignedCoreTransaction.reservationToken]: the token's lifetime is coupled
     * to the object's GC-reachability (the [NativeCleaner] backstop releases the
     * reservation when the object is collected), so a caller that extracts the
     * `Long` and drops the object races GC and can find the reservation gone.
     * This overload keeps the object reachable for the whole native call and
     * disarms the backstop once the token is consumed.
     *
     * Cancellation: as for [sendToAddresses].
     */
    suspend fun broadcastSigned(payment: SignedCoreTransaction): String = gate.opReturningCompletedResult {
        try {
            val txid = broadcastReserved(payment.reservationToken)
            // Token consumed: close() disarms the GC backstop (the underlying
            // native release is an idempotent no-op on a consumed token).
            payment.close()
            txid
        } finally {
            // The object must stay reachable across the suspend/native call —
            // without this, GC could run the backstop mid-broadcast and release
            // the reservation out from under it.
            java.lang.ref.Reference.reachabilityFence(payment)
        }
    }

    /**
     * Release the funding reservation behind [token] (from [buildSignedPayment])
     * — the "payment abandoned / merchant server nacked" arm — returning the
     * reserved UTXOs to spendable. Idempotent: releasing an unknown /
     * already-broadcast / already-released token is a silent no-op, so it is
     * always safe to call defensively.
     */
    suspend fun releaseReservation(token: Long) {
        withContext(Dispatchers.IO) {
            mapNativeErrors {
                WalletManagerNative.coreWalletReleaseSignedPayment(token)
            }
        }
    }

    /**
     * Release [payment]'s funding reservation — the object-owning form of
     * [releaseReservation]; see [broadcastSigned] for why it is preferred over
     * the bare-token form.
     */
    suspend fun releaseReservation(payment: SignedCoreTransaction) {
        try {
            releaseReservation(payment.reservationToken)
            payment.close()
        } finally {
            java.lang.ref.Reference.reachabilityFence(payment)
        }
    }

    /**
     * The derivation path of [address] within Rust's BIP-44 account 0 scan,
     * such as `m/44'/5'/0'/0/7`, or null when the scan does not reach it.
     * Port of Swift's `ManagedPlatformWallet.findBIP44AddressPath(address:)`
     * (`SwiftDashSDK/PlatformWallet/ManagedPlatformWallet.swift`), bridging
     * `platform_wallet_find_bip44_address_path`. How far the scan goes is
     * Rust's decision.
     *
     * @throws org.dashfoundation.dashsdk.errors.DashSdkError when [address]
     *   is not valid on this wallet's network, or (`NotFound`) when the wallet
     *   has no BIP-44 account 0, so the scan could not run.
     */
    suspend fun findBip44AddressPath(address: String): String? = withContext(Dispatchers.IO) {
        mapNativeErrors { AddressPrivateKeyNative.findBip44AddressPath(handle, address) }
    }

    /**
     * The extended public key of BIP-44 account 0, as an `xpub…` or `tpub…`
     * string. Port of Swift's `ManagedPlatformWallet.bip44AccountXpub()`
     * (`SwiftDashSDK/PlatformWallet/ManagedPlatformWallet.swift`), bridging
     * `platform_wallet_bip44_account_xpub`.
     *
     * @throws org.dashfoundation.dashsdk.errors.DashSdkError (`NotFound`) when
     *   the wallet has no BIP-44 account 0.
     */
    suspend fun bip44AccountXpub(): String = withContext(Dispatchers.IO) {
        mapNativeErrors { AddressPrivateKeyNative.bip44AccountXpub(handle) }
    }

    /**
     * The wallet's Platform-payment addresses that currently hold credits,
     * each as a [FundingInput] whose `credits` is the full cached balance —
     * the funding-input candidates for an identity top-up. Port of the
     * `account.platformAddresses.filter { balance > 0 }` enumeration Swift's
     * `TopUpIdentityView` performs. Addresses with a zero balance are
     * filtered out (they can't fund anything). One composite Rust call
     * (get-platform → enumerate → free → destroy-handle).
     */
    suspend fun addressesWithBalances(): List<org.dashfoundation.dashsdk.credits.FundingInput> =
        withContext(Dispatchers.IO) {
            val blob = mapNativeErrors {
                WalletManagerNative.walletAddressesWithBalances(handle)
            }
            decodeAddressBalances(blob)
        }

    /**
     * One recipient of an asset-lock funding — port of Swift's
     * `FundFromAssetLockRecipient`. Exactly one recipient in a request must
     * have `credits = null` (the fee-absorbing remainder recipient).
     *
     * @property addressType 0 = P2PKH, 1 = P2SH.
     * @property hash the 20-byte recipient address hash.
     * @property credits credits to route to this address, or null for the
     *   single remainder recipient.
     *
     * A 20-byte hash names a P2PKH or P2SH address only, and from protocol
     * version 16 neither may be credited, so a funding to these recipients is
     * then refused. [fundFromAssetLockToDestinations] and its siblings take a
     * [PlatformAddressDestinationFunding], which can name an address of any
     * type; the wallet itself still funds P2PKH recipients only (see
     * [fundFromAssetLockToDestinations]).
     */
    data class FundRecipient(
        val addressType: Int,
        val hash: ByteArray,
        val credits: Long?,
    ) {
        init {
            require(hash.size == 20) { "FundRecipient.hash must be 20 bytes, got ${hash.size}" }
            require(credits == null || credits > 0) {
                "FundRecipient.credits must be positive (or null for the remainder recipient), got $credits"
            }
            // The row carries the type as one byte; a wider value would be truncated to another
            // type (256 → 0, P2PKH) and the funding routed to an address the caller did not
            // name. Which byte values are supported stays Rust's decision.
            require(addressType in 0..255) {
                "FundRecipient.addressType must fit in a u8, got $addressType"
            }
        }

        override fun equals(other: Any?): Boolean =
            other is FundRecipient &&
                addressType == other.addressType &&
                hash.contentEquals(other.hash) &&
                credits == other.credits

        override fun hashCode(): Int =
            (31 * addressType + hash.contentHashCode()) * 31 + (credits?.hashCode() ?: 0)
    }

    /**
     * The outpoint of a newly built asset lock, as reported to
     * [fundFromAssetLockExternal]'s `onAssetLockBuilt` — port of Swift's
     * `AssetLockBuiltOutPoint`.
     *
     * @property txid 32-byte txid in wire (little-endian) order — the order
     *   [resumeFundFromAssetLockExternal] takes. A copy each time, so changing
     *   it never changes which lock this names.
     * @property vout output index of the credit output.
     * @property outPointHex `<display-order txid hex>:<vout>`, the key of the
     *   lock's persisted `AssetLockEntity` row.
     */
    class AssetLockBuiltOutPoint private constructor(private val raw: ByteArray) {
        val txid: ByteArray get() = outpointTxid(raw)
        val vout: Int = java.nio.ByteBuffer.wrap(raw, 32, 4).order(java.nio.ByteOrder.LITTLE_ENDIAN).int
        val outPointHex: String get() = encodeOutPointHex(raw)

        override fun equals(other: Any?): Boolean =
            other is AssetLockBuiltOutPoint && raw.contentEquals(other.raw)

        override fun hashCode(): Int = raw.contentHashCode()

        override fun toString(): String = "AssetLockBuiltOutPoint($outPointHex)"

        companion object {
            /**
             * Decode the 36 bytes the FFI reports (`txid_le[32] || vout_le[4]`).
             *
             * @throws IllegalArgumentException for any other length.
             */
            fun fromRawBytes(raw: ByteArray): AssetLockBuiltOutPoint {
                require(raw.size == 36) { "outpoint must be 36 bytes, got ${raw.size}" }
                return AssetLockBuiltOutPoint(raw.copyOf())
            }

            /**
             * Read `<display-order txid hex>:<vout>`, the form of [outPointHex]
             * and of the outpoints an SDK error names; null for any other text.
             * Port of Swift's `AssetLockBuiltOutPoint(outPointHex:)`.
             */
            internal fun fromOutPointHex(text: String): AssetLockBuiltOutPoint? =
                decodeOutPointHex(text)?.let(::fromRawBytes)
        }
    }

    /** One updated address balance from a funding changeset. */
    data class UpdatedBalance(val addressType: Int, val hash: ByteArray, val balance: Long) {
        override fun equals(other: Any?): Boolean =
            other is UpdatedBalance &&
                addressType == other.addressType &&
                hash.contentEquals(other.hash) &&
                balance == other.balance

        override fun hashCode(): Int =
            (31 * addressType + hash.contentHashCode()) * 31 + balance.hashCode()
    }

    /**
     * Fund Platform addresses from a Core L1 asset lock built from this
     * wallet's balance — port of `ManagedPlatformAddressWallet.fundFromAssetLock`.
     * Returns the resulting per-address updated balances (the funding
     * changeset). Exactly one [recipients] entry must have `credits = null`.
     *
     * Cancellation: a funding that completed after its caller was cancelled
     * still returns its balances ([opReturningCompletedResult]). Handle the
     * result before the next suspension point.
     *
     * @param signerHandle the platform-address per-input `SignerHandle`
     *   (`PlatformWalletManager.signerHandle`).
     * @param coreSignerHandle the manager's `MnemonicResolverHandle`
     *   (`PlatformWalletManager.mnemonicResolverHandle`) for the asset-lock's
     *   outer state-transition signature.
     * @param maxFeeDuffs the highest Core miner fee the asset lock may pay
     *   (the fee the user approved), or null for no ceiling. A selection that
     *   would pay more is refused before anything is tracked or broadcast,
     *   with [org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.AssetLockFeeAboveCeiling]
     *   carrying the fee it would pay. Port of Swift's `maxFeeDuffs:`; a
     *   negative value is refused.
     */
    suspend fun fundFromAssetLock(
        amountDuffs: Long,
        fundingAccountIndex: Int,
        platformAccountIndex: Int,
        recipients: List<FundRecipient>,
        signerHandle: Long,
        coreSignerHandle: Long,
        maxFeeDuffs: Long? = null,
    ): List<UpdatedBalance> = gate.opReturningCompletedResult {
        require(amountDuffs > 0) { "amountDuffs must be positive, got $amountDuffs" }
        require(fundingAccountIndex >= 0) {
            "fundingAccountIndex must be non-negative, got $fundingAccountIndex"
        }
        require(platformAccountIndex >= 0) {
            "platformAccountIndex must be non-negative, got $platformAccountIndex"
        }
        val blob = mapNativeErrors {
            WalletManagerNative.walletFundFromAssetLock(
                walletHandle = handle,
                amountDuffs = amountDuffs,
                hasMaxFeeDuffs = maxFeeDuffs != null,
                maxFeeDuffs = maxFeeDuffs ?: 0L,
                accountIndex = fundingAccountIndex,
                platformAccountIndex = platformAccountIndex,
                recipientsBlob = encodeRecipients(recipients),
                signerHandle = signerHandle,
                coreSignerHandle = coreSignerHandle,
            )
        }
        decodeChangeset(blob)
    }

    /**
     * Resume a stuck Platform-address asset-lock funding from an already-
     * tracked lock — port of `ManagedPlatformAddressWallet.resumeFundFromAssetLock`.
     *
     * This credits the lock to the wallet's own addresses. Call it only for a
     * lock known, or confirmed by the user, not to be a payment to someone
     * else. One that records its recipients is refused with
     * [AssetLockRecipientMismatch][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.AssetLockRecipientMismatch],
     * but one that records none is accepted and is no proof of an owned
     * funding: a payment to someone else tracked before recipients were
     * recorded, or rebuilt from the chain, records none either.
     *
     * Cancellation: a funding that completed after its caller was cancelled
     * still returns its balances ([opReturningCompletedResult]). Handle the
     * result before the next suspension point.
     *
     * @param outPointTxid 32-byte raw txid (little-endian wire order).
     */
    suspend fun resumeFundFromAssetLock(
        outPointTxid: ByteArray,
        outPointVout: Int,
        platformAccountIndex: Int,
        recipients: List<FundRecipient>,
        signerHandle: Long,
        coreSignerHandle: Long,
    ): List<UpdatedBalance> = gate.opReturningCompletedResult {
        require(outPointTxid.size == 32) {
            "outPointTxid must be exactly 32 bytes, got ${outPointTxid.size}"
        }
        require(outPointVout >= 0) { "outPointVout must be non-negative, got $outPointVout" }
        require(platformAccountIndex >= 0) {
            "platformAccountIndex must be non-negative, got $platformAccountIndex"
        }
        val blob = mapNativeErrors {
            WalletManagerNative.walletResumeFundFromAssetLock(
                walletHandle = handle,
                outPointTxid = outPointTxid,
                outPointVout = outPointVout,
                platformAccountIndex = platformAccountIndex,
                recipientsBlob = encodeRecipients(recipients),
                signerHandle = signerHandle,
                coreSignerHandle = coreSignerHandle,
            )
        }
        decodeChangeset(blob)
    }

    /**
     * Pay a THIRD PARTY's Platform address from a Core L1 asset lock built
     * from this wallet's balance, keeping the remainder (change) on one of
     * this wallet's own addresses — port of
     * `ManagedPlatformAddressWallet.fundFromAssetLockExternal`.
     *
     * Sibling of [fundFromAssetLock]: same orchestration, same parameters,
     * same return type. The only difference is the Rust recipient pre-flight:
     * explicit-amount recipients may be ANY valid P2PKH Platform address, not
     * just members of [platformAccountIndex]. The single remainder recipient
     * must still belong to [platformAccountIndex], so change and fee always
     * land on an owned address.
     *
     * Whether a recipient may be a third party is decided by WHICH function
     * you call, not by a flag on [FundRecipient]. Keep using
     * [fundFromAssetLock] for self-funding: there a mistyped address is
     * rejected before anything is broadcast, while here it is a valid and
     * IRREVERSIBLE payment to a stranger.
     *
     * ## Failure and resume
     * The wallet records the recipients with the asset lock, in the round
     * that stores its row and before the lock is sent, so a host associates
     * nothing itself. A persister that does not attest
     * [PlatformWalletPersistenceCapabilities.ASSET_LOCK_PLATFORM_ADDRESS_RECIPIENTS]
     * is refused before anything is built; the SDK's Room handler attests it.
     *
     * A lock left behind by a failed or interrupted call is resumed with
     * [resumeFundFromAssetLockToRecordedRecipients], which pays exactly the
     * recorded recipients. Show them first with
     * [assetLockPlatformAddressRecipients]. Any resume to others, and
     * [resumeFundFromAssetLock], is refused with
     * [AssetLockRecipientMismatch][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.AssetLockRecipientMismatch]
     * before anything is submitted. Never start a new funding while the
     * outcome of this one is unknown: it could pay a second time.
     *
     * A payment whose lock was built by an SDK that did not record recipients
     * keeps the older rule: resume it to the list the host saved for it,
     * through [resumeFundFromAssetLockExternal].
     *
     * Cancellation: a funding that completed after its caller was cancelled
     * still returns its balances ([opReturningCompletedResult]). Handle the
     * result before the next suspension point.
     *
     * @param amountDuffs amount to lock, in Core duffs.
     * @param fundingAccountIndex standard-family source index — see
     *   [fundFromAssetLock].
     * @param platformAccountIndex Platform-payment account that owns the
     *   REMAINDER recipient. Explicit-amount recipients need not belong to it.
     * @param recipients exactly one entry with `credits = null` (the
     *   remainder, an address of this wallet) plus the explicit-amount
     *   payees; P2PKH (`addressType = 0`) only. `platform-wallet` owns these
     *   rules and rejects a violating list before any lock is built; its
     *   error surfaces as a [org.dashfoundation.dashsdk.errors.DashSdkError].
     * @param signerHandle the platform-address per-input `SignerHandle`.
     * @param coreSignerHandle the manager's `MnemonicResolverHandle` for the
     *   asset-lock's outer state-transition signature.
     * @param onAssetLockBuilt called at most once with the new lock's
     *   outpoint, after the lock transaction is signed and before the lock's
     *   row is persisted or the lock is broadcast; it is not called when the
     *   build itself fails. Informational: recovery does not depend on it. It
     *   runs on the SDK's runtime thread, inside this call: keep it short,
     *   and do not call any wallet or SDK function from it. It cannot stop
     *   the funding: an exception it throws is discarded and the lock is
     *   still broadcast and submitted.
     * @return updated balances for the recipients that belong to this wallet
     *   — in practice only the remainder address. The third party's credit
     *   is proven on Platform but has no local row, so it is not included.
     * @throws IllegalArgumentException for a non-positive amount or a
     *   negative index; nothing is built then.
     */
    suspend fun fundFromAssetLockExternal(
        amountDuffs: Long,
        fundingAccountIndex: Int,
        platformAccountIndex: Int,
        recipients: List<FundRecipient>,
        signerHandle: Long,
        coreSignerHandle: Long,
        maxFeeDuffs: Long? = null,
        onAssetLockBuilt: (AssetLockBuiltOutPoint) -> Unit,
    ): List<UpdatedBalance> = gate.opReturningCompletedResult {
        require(amountDuffs > 0) { "amountDuffs must be positive, got $amountDuffs" }
        require(fundingAccountIndex >= 0) {
            "fundingAccountIndex must be non-negative, got $fundingAccountIndex"
        }
        require(platformAccountIndex >= 0) {
            "platformAccountIndex must be non-negative, got $platformAccountIndex"
        }
        val bridge = AssetLockBuiltBridge { onAssetLockBuilt(AssetLockBuiltOutPoint.fromRawBytes(it)) }
        val blob = mapNativeErrors {
            WalletManagerNative.walletFundFromAssetLockExternal(
                walletHandle = handle,
                amountDuffs = amountDuffs,
                hasMaxFeeDuffs = maxFeeDuffs != null,
                maxFeeDuffs = maxFeeDuffs ?: 0L,
                accountIndex = fundingAccountIndex,
                platformAccountIndex = platformAccountIndex,
                recipientsBlob = encodeRecipients(recipients),
                signerHandle = signerHandle,
                coreSignerHandle = coreSignerHandle,
                onAssetLockBuilt = bridge,
            )
        }
        decodeChangeset(blob)
    }

    /**
     * Resume a stuck external-recipient funding from an already-tracked asset
     * lock by outpoint — port of
     * `ManagedPlatformAddressWallet.resumeFundFromAssetLockExternal`.
     *
     * Sibling of [resumeFundFromAssetLock] (same resume-by-outpoint shape)
     * and of [fundFromAssetLockExternal] (same relaxed recipient rules).
     *
     * A lock that recorded its recipients pays only exactly those: pass the
     * list [assetLockPlatformAddressRecipients] returns to
     * [resumeFundFromAssetLockExternalToDestinations], which takes its type,
     * or use [resumeFundFromAssetLockToRecordedRecipients], which takes none.
     * Any other list is refused with
     * [AssetLockRecipientMismatch][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.AssetLockRecipientMismatch]
     * before anything is submitted.
     *
     * A lock that records none pays whatever list you pass: it is an owned
     * funding, or a payment tracked before recipients were recorded, which
     * the wallet cannot tell apart. Resume the latter with exactly the list
     * saved for it before the original call.
     *
     * Cancellation: a funding that completed after its caller was cancelled
     * still returns its balances ([opReturningCompletedResult]). Handle the
     * result before the next suspension point.
     *
     * @param outPointTxid 32-byte raw txid (little-endian wire order).
     * @param outPointVout funding output index.
     * @param recipients the recorded or saved list; `platform-wallet`
     *   applies the same rules as [fundFromAssetLockExternal] before
     *   submitting.
     * @throws IllegalArgumentException for a txid that is not 32 bytes or a
     *   negative vout or index; nothing is submitted then.
     */
    suspend fun resumeFundFromAssetLockExternal(
        outPointTxid: ByteArray,
        outPointVout: Int,
        platformAccountIndex: Int,
        recipients: List<FundRecipient>,
        signerHandle: Long,
        coreSignerHandle: Long,
    ): List<UpdatedBalance> = gate.opReturningCompletedResult {
        require(outPointTxid.size == 32) {
            "outPointTxid must be exactly 32 bytes, got ${outPointTxid.size}"
        }
        require(outPointVout >= 0) { "outPointVout must be non-negative, got $outPointVout" }
        require(platformAccountIndex >= 0) {
            "platformAccountIndex must be non-negative, got $platformAccountIndex"
        }
        val blob = mapNativeErrors {
            WalletManagerNative.walletResumeFundFromAssetLockExternal(
                walletHandle = handle,
                outPointTxid = outPointTxid,
                outPointVout = outPointVout,
                platformAccountIndex = platformAccountIndex,
                recipientsBlob = encodeRecipients(recipients),
                signerHandle = signerHandle,
                coreSignerHandle = coreSignerHandle,
            )
        }
        decodeChangeset(blob)
    }

    // ── Asset-lock funding to typed destinations ──────────────────────

    /**
     * [fundFromAssetLock] with recipients carried as typed destinations: each
     * names its address as a [PlatformAddressDestination] (storage bytes, 21
     * or 33 long), the representation that can name an address of any type,
     * where [FundRecipient] holds a 20-byte hash. Port of Swift's
     * `ManagedPlatformAddressWallet.fundFromAssetLock(destinations:)`.
     *
     * Which recipients can be funded is `platform-wallet`'s decision, made
     * before any lock is built. It accepts P2PKH and P2PQKH recipients and no
     * script address (P2SH, P2PQSH): up to protocol version 15 fund a P2PKH
     * address, from 16 a P2PQKH one, such as [p2pqkhReceiveAddress] offers.
     * The updated balances returned list P2PKH addresses only: read
     * [p2pqkhAddresses] for the new balance of a P2PQKH one.
     *
     * Rust decodes every destination and refuses a malformed or repeated one
     * before anything is built; the recipient rules (exactly one `null`
     * remainder, membership of [platformAccountIndex], the address types the
     * wallet and the protocol accept) are `platform-wallet`'s, and its error
     * surfaces as a [org.dashfoundation.dashsdk.errors.DashSdkError].
     *
     * Cancellation: the native call cannot observe it, so a funding can
     * finish after the caller was cancelled. Its changeset is then still
     * returned to the immediate caller (see
     * `TeardownGate.opReturningCompletedResult`), but the calling coroutine
     * stays cancelled: record the result before the next cancellable
     * suspension. Cancellation alone does not mean no lock was built or
     * nothing was credited: resume a tracked lock rather than start a fresh
     * funding.
     */
    suspend fun fundFromAssetLockToDestinations(
        amountDuffs: Long,
        fundingAccountIndex: Int,
        platformAccountIndex: Int,
        destinations: List<PlatformAddressDestinationFunding>,
        signerHandle: Long,
        coreSignerHandle: Long,
        maxFeeDuffs: Long? = null,
    ): List<UpdatedBalance> = gate.opReturningCompletedResult {
        sendAddressFundingToDestinations(
            { handle }, amountDuffs, fundingAccountIndex, platformAccountIndex, destinations, signerHandle,
            coreSignerHandle, maxFeeDuffs, null, PlatformAddressWritesNative.Jni,
        )
    }

    /**
     * [fundFromAssetLockToDestinations] with the evidence of its wait beside the updated
     * balances: the same call, refusing, failing and succeeding exactly as it does. Its one step,
     * [WriteStep.AddressFundingFromAssetLock][org.dashfoundation.dashsdk.batch.WriteStep.AddressFundingFromAssetLock],
     * always holds what the wait established: a funding succeeds only once its wait returned, and
     * a transition submitted again with a ChainLock proof gives the evidence of the submission
     * whose wait returned. The evidence form of Swift's
     * `ManagedPlatformAddressWallet.fundFromAssetLock(destinations:)`.
     *
     * A returned result means the write succeeded. A thrown error is the plain form's, and does
     * not by itself mean that nothing was sent: read its payment class
     * ([DashSdkError.delivery][org.dashfoundation.dashsdk.errors.DashSdkError.delivery],
     * [isRetryable][org.dashfoundation.dashsdk.errors.DashSdkError.isRetryable], [heldAssetLock][org.dashfoundation.dashsdk.errors.DashSdkError.heldAssetLock])
     * and resume the tracked lock rather than start a fresh funding. A panic in the native call
     * is such an error, possibly sent
     * ([TransactionBroadcastUnconfirmed][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed]),
     * its message naming the lock's resume. An evidence with no steps means this call holds no
     * result of a wait; it never means that nothing was sent.
     *
     * Cancellation as for [fundFromAssetLockToDestinations].
     */
    suspend fun fundFromAssetLockToDestinationsWithWaitResult(
        amountDuffs: Long,
        fundingAccountIndex: Int,
        platformAccountIndex: Int,
        destinations: List<PlatformAddressDestinationFunding>,
        signerHandle: Long,
        coreSignerHandle: Long,
        maxFeeDuffs: Long? = null,
    ): WalletWriteResult<List<UpdatedBalance>> = gate.opReturningCompletedResult {
        sendWithWaitResult { out ->
            sendAddressFundingToDestinations(
                { handle }, amountDuffs, fundingAccountIndex, platformAccountIndex, destinations, signerHandle,
                coreSignerHandle, maxFeeDuffs, out, PlatformAddressWritesNative.Jni,
            )
        }
    }

    /**
     * [resumeFundFromAssetLock] with recipients carried as typed destinations
     * (see [fundFromAssetLockToDestinations], including which recipients the
     * wallet funds today). Port of Swift's
     * `ManagedPlatformAddressWallet.resumeFundFromAssetLock(destinations:)`.
     * Cancellation as for [fundFromAssetLockToDestinations].
     *
     * @param outPointTxid 32-byte raw txid (little-endian wire order).
     */
    suspend fun resumeFundFromAssetLockToDestinations(
        outPointTxid: ByteArray,
        outPointVout: Int,
        platformAccountIndex: Int,
        destinations: List<PlatformAddressDestinationFunding>,
        signerHandle: Long,
        coreSignerHandle: Long,
    ): List<UpdatedBalance> = gate.opReturningCompletedResult {
        sendResumedAddressFundingToDestinations(
            { handle }, outPointTxid, outPointVout, platformAccountIndex, destinations, signerHandle, coreSignerHandle,
            null, PlatformAddressWritesNative.Jni,
        )
    }

    /**
     * [resumeFundFromAssetLockToDestinations] with the evidence of its wait beside the updated
     * balances: the same call, refusing, failing and succeeding exactly as it does. Its one step
     * is [WriteStep.AddressFundingFromAssetLock][org.dashfoundation.dashsdk.batch.WriteStep.AddressFundingFromAssetLock],
     * as for [fundFromAssetLockToDestinationsWithWaitResult]. The evidence form of Swift's
     * `ManagedPlatformAddressWallet.resumeFundFromAssetLock(destinations:)`.
     *
     * A returned result means the write succeeded. A thrown error is the plain form's, and does
     * not by itself mean that nothing was sent: read its payment class
     * ([DashSdkError.delivery][org.dashfoundation.dashsdk.errors.DashSdkError.delivery],
     * [isRetryable][org.dashfoundation.dashsdk.errors.DashSdkError.isRetryable], [heldAssetLock][org.dashfoundation.dashsdk.errors.DashSdkError.heldAssetLock])
     * and resume the tracked lock rather than start a fresh funding. A panic in the native call
     * is such an error, possibly sent
     * ([TransactionBroadcastUnconfirmed][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed]),
     * its message naming the lock's resume. An evidence with no steps means this call holds no
     * result of a wait; it never means that nothing was sent.
     *
     * @param outPointTxid 32-byte raw txid (little-endian wire order).
     */
    suspend fun resumeFundFromAssetLockToDestinationsWithWaitResult(
        outPointTxid: ByteArray,
        outPointVout: Int,
        platformAccountIndex: Int,
        destinations: List<PlatformAddressDestinationFunding>,
        signerHandle: Long,
        coreSignerHandle: Long,
    ): WalletWriteResult<List<UpdatedBalance>> = gate.opReturningCompletedResult {
        sendWithWaitResult { out ->
            sendResumedAddressFundingToDestinations(
                { handle }, outPointTxid, outPointVout, platformAccountIndex, destinations, signerHandle,
                coreSignerHandle, out, PlatformAddressWritesNative.Jni,
            )
        }
    }

    /**
     * [fundFromAssetLockExternal] with recipients carried as typed
     * destinations (see [fundFromAssetLockToDestinations], including which
     * recipients the wallet funds today): the explicit-amount payees may be
     * third parties, the `null` remainder must be this wallet's. The wallet
     * records the recipients with the lock, as on
     * [fundFromAssetLockExternal]; resume with
     * [resumeFundFromAssetLockToRecordedRecipients]. Port of Swift's
     * `ManagedPlatformAddressWallet.fundFromAssetLockExternal(destinations:)`.
     * Cancellation as for [fundFromAssetLockToDestinations].
     */
    suspend fun fundFromAssetLockExternalToDestinations(
        amountDuffs: Long,
        fundingAccountIndex: Int,
        platformAccountIndex: Int,
        destinations: List<PlatformAddressDestinationFunding>,
        signerHandle: Long,
        coreSignerHandle: Long,
        maxFeeDuffs: Long? = null,
        onAssetLockBuilt: (AssetLockBuiltOutPoint) -> Unit,
    ): List<UpdatedBalance> = gate.opReturningCompletedResult {
        require(amountDuffs > 0) { "amountDuffs must be positive, got $amountDuffs" }
        require(fundingAccountIndex >= 0) {
            "fundingAccountIndex must be non-negative, got $fundingAccountIndex"
        }
        require(platformAccountIndex >= 0) {
            "platformAccountIndex must be non-negative, got $platformAccountIndex"
        }
        val bridge = AssetLockBuiltBridge { onAssetLockBuilt(AssetLockBuiltOutPoint.fromRawBytes(it)) }
        val blob = mapNativeErrors {
            WalletManagerNative.walletFundFromAssetLockExternalTyped(
                walletHandle = handle,
                amountDuffs = amountDuffs,
                hasMaxFeeDuffs = maxFeeDuffs != null,
                maxFeeDuffs = maxFeeDuffs ?: 0L,
                accountIndex = fundingAccountIndex,
                platformAccountIndex = platformAccountIndex,
                recipientsBlob = encodeDestinationFundings(destinations),
                signerHandle = signerHandle,
                coreSignerHandle = coreSignerHandle,
                onAssetLockBuilt = bridge,
            )
        }
        decodeChangeset(blob)
    }

    /**
     * [resumeFundFromAssetLockExternal] with recipients carried as typed
     * destinations (see [fundFromAssetLockExternalToDestinations]). Pass
     * exactly the list the lock recorded, or, for one that records none, the
     * list saved before the original call. Port of Swift's
     * `ManagedPlatformAddressWallet.resumeFundFromAssetLockExternal(destinations:)`.
     * Cancellation as for [fundFromAssetLockToDestinations].
     *
     * @param outPointTxid 32-byte raw txid (little-endian wire order).
     */
    suspend fun resumeFundFromAssetLockExternalToDestinations(
        outPointTxid: ByteArray,
        outPointVout: Int,
        platformAccountIndex: Int,
        destinations: List<PlatformAddressDestinationFunding>,
        signerHandle: Long,
        coreSignerHandle: Long,
    ): List<UpdatedBalance> = gate.opReturningCompletedResult {
        require(outPointTxid.size == 32) {
            "outPointTxid must be exactly 32 bytes, got ${outPointTxid.size}"
        }
        require(outPointVout >= 0) { "outPointVout must be non-negative, got $outPointVout" }
        require(platformAccountIndex >= 0) {
            "platformAccountIndex must be non-negative, got $platformAccountIndex"
        }
        val blob = mapNativeErrors {
            WalletManagerNative.walletResumeFundFromAssetLockExternalTyped(
                walletHandle = handle,
                outPointTxid = outPointTxid,
                outPointVout = outPointVout,
                platformAccountIndex = platformAccountIndex,
                recipientsBlob = encodeDestinationFundings(destinations),
                signerHandle = signerHandle,
                coreSignerHandle = coreSignerHandle,
            )
        }
        decodeChangeset(blob)
    }

    /**
     * The Platform addresses the tracked asset lock at the outpoint recorded
     * when [fundFromAssetLockExternal] or
     * [fundFromAssetLockExternalToDestinations] built it, in the order the
     * wallet stores them; the one with `credits == null` is this wallet's own
     * remainder. Port of Swift's
     * `ManagedPlatformWallet.assetLockPlatformAddressRecipients`.
     *
     * Null when the lock records none, or is not tracked. Null does not mean
     * the lock funds this wallet: a payment to someone else tracked before
     * recipients were recorded, or rebuilt from the chain, records none
     * either. No network call is made.
     *
     * @param outPointTxid 32-byte raw txid (little-endian wire order).
     * @param outPointVout funding output index.
     */
    suspend fun assetLockPlatformAddressRecipients(
        outPointTxid: ByteArray,
        outPointVout: Int,
    ): List<PlatformAddressDestinationFunding>? = gate.op {
        require(outPointTxid.size == 32) {
            "outPointTxid must be exactly 32 bytes, got ${outPointTxid.size}"
        }
        require(outPointVout >= 0) { "outPointVout must be non-negative, got $outPointVout" }
        mapNativeErrors {
            WalletManagerNative.walletAssetLockPlatformAddressRecipients(
                walletHandle = handle,
                outPointTxid = outPointTxid,
                outPointVout = outPointVout,
            )
        }?.let(::decodeDestinationFundings)
    }

    /**
     * Resume an interrupted payment to someone else's Platform address to the
     * recipients its tracked lock recorded. The caller names none, so a
     * recovery can neither redirect the payment nor return it to this wallet.
     * Port of Swift's
     * `ManagedPlatformAddressWallet.resumeFundFromAssetLockToRecordedRecipients`.
     *
     * `platform-wallet` decides which locks may be resumed. Refused before
     * anything is submitted, as a
     * [org.dashfoundation.dashsdk.errors.DashSdkError]: a lock that is not
     * tracked (which alone does not establish that nothing was sent: do not
     * fund another payment on it), of another funding type, already consumed,
     * whose remainder address no account of the wallet holds, or that records
     * no recipients. The last is an owned funding or a payment tracked before
     * recipients were recorded: resume the latter to the list saved for it
     * with [resumeFundFromAssetLockExternal], and use
     * [resumeFundFromAssetLock] only for a lock known to fund this wallet.
     *
     * A payment the network can no longer make will be refused, by the wallet
     * or, once submitted, by Platform: see [externalFundingIsUnpayable].
     *
     * Cancellation as for [fundFromAssetLockToDestinations]: a payment that
     * completed after the caller was cancelled still returns its result.
     *
     * @param outPointTxid 32-byte raw txid (little-endian wire order).
     * @param outPointVout funding output index.
     * @return updated balances of this wallet's own P2PKH addresses, in
     *   practice the remainder address, never a payee's. Empty after a success
     *   when the remainder is a P2PQKH address: read its balance with
     *   [p2pqkhAddresses] or [p2pqkhBalance].
     * @throws IllegalArgumentException for a txid that is not 32 bytes or a
     *   negative vout; nothing is submitted then.
     */
    suspend fun resumeFundFromAssetLockToRecordedRecipients(
        outPointTxid: ByteArray,
        outPointVout: Int,
        signerHandle: Long,
        coreSignerHandle: Long,
    ): List<UpdatedBalance> = gate.opReturningCompletedResult {
        sendResumeToRecordedRecipients(
            { handle }, outPointTxid, outPointVout, signerHandle, coreSignerHandle, null, PlatformAddressWritesNative.Jni,
        )
    }

    /**
     * [resumeFundFromAssetLockToRecordedRecipients] with the evidence of its wait beside the
     * updated balances: the same call, refusing, failing and succeeding exactly as it does. Its
     * one step is
     * [WriteStep.AddressFundingFromAssetLock][org.dashfoundation.dashsdk.batch.WriteStep.AddressFundingFromAssetLock],
     * as for [fundFromAssetLockToDestinationsWithWaitResult]. The evidence form of Swift's
     * `ManagedPlatformAddressWallet.resumeFundFromAssetLockToRecordedRecipients`.
     *
     * A returned result means the write succeeded. A thrown error is the plain form's, and does
     * not by itself mean that nothing was sent: read its payment class
     * ([DashSdkError.delivery][org.dashfoundation.dashsdk.errors.DashSdkError.delivery],
     * [isRetryable][org.dashfoundation.dashsdk.errors.DashSdkError.isRetryable], [heldAssetLock][org.dashfoundation.dashsdk.errors.DashSdkError.heldAssetLock])
     * and resume the tracked lock rather than start a fresh funding. A panic in the native call
     * is such an error, possibly sent
     * ([TransactionBroadcastUnconfirmed][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed]),
     * its message naming the lock's resume. An evidence with no steps means this call holds no
     * result of a wait; it never means that nothing was sent.
     *
     * @param outPointTxid 32-byte raw txid (little-endian wire order).
     * @param outPointVout funding output index.
     */
    suspend fun resumeFundFromAssetLockToRecordedRecipientsWithWaitResult(
        outPointTxid: ByteArray,
        outPointVout: Int,
        signerHandle: Long,
        coreSignerHandle: Long,
    ): WalletWriteResult<List<UpdatedBalance>> = gate.opReturningCompletedResult {
        sendWithWaitResult { out ->
            sendResumeToRecordedRecipients(
                { handle }, outPointTxid, outPointVout, signerHandle, coreSignerHandle, out,
                PlatformAddressWritesNative.Jni,
            )
        }
    }

    /**
     * Whether the interrupted payment to someone else's Platform address at
     * the outpoint can no longer be made: at the protocol version the network
     * is proved to run now, Platform no longer credits the type of a recorded
     * address. Port of Swift's
     * `ManagedPlatformAddressWallet.externalFundingIsUnpayable`.
     *
     * Only on true, show the user the recorded recipients
     * ([assetLockPlatformAddressRecipients]), have them confirm that these
     * will not be paid, and call [refundUnpayableExternalFunding]. On false
     * the payment can still be made, now or once the network has the address
     * type: finish it with [resumeFundFromAssetLockToRecordedRecipients].
     *
     * Asks the network for its protocol version and submits nothing. A lock
     * that is not tracked, of another funding type, consumed or recording no
     * recipients is refused with the errors of that resume. The answer is
     * about the payment only: it does not promise that a refund goes through.
     *
     * @param outPointTxid 32-byte raw txid (little-endian wire order).
     * @param outPointVout funding output index.
     * @throws IllegalArgumentException for a txid that is not 32 bytes or a
     *   negative vout.
     */
    suspend fun externalFundingIsUnpayable(
        outPointTxid: ByteArray,
        outPointVout: Int,
    ): Boolean = gate.op {
        require(outPointTxid.size == 32) {
            "outPointTxid must be exactly 32 bytes, got ${outPointTxid.size}"
        }
        require(outPointVout >= 0) { "outPointVout must be non-negative, got $outPointVout" }
        mapNativeErrors {
            WalletManagerNative.walletExternalFundingIsUnpayable(
                walletHandle = handle,
                outPointTxid = outPointTxid,
                outPointVout = outPointVout,
            )
        }
    }

    /**
     * Take back an interrupted payment to someone else's Platform address that
     * the network can no longer make ([externalFundingIsUnpayable]): the whole
     * value of its lock, less the fee, is credited to an unused post-quantum
     * address of this wallet, which Rust picks. **The recorded recipients are
     * not paid**, so have the user confirm that first. Port of Swift's
     * `ManagedPlatformAddressWallet.refundUnpayableExternalFunding`.
     *
     * Refused before anything is submitted, as a
     * [org.dashfoundation.dashsdk.errors.DashSdkError]:
     * - [AssetLockRecipientMismatch][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.AssetLockRecipientMismatch]
     *   while the payment can still be made, and for other recipients than the
     *   lock recorded;
     * - a generic wallet error (native code 99) when the wallet holds no unused
     *   post-quantum address in the account of the recorded remainder: call
     *   [deriveP2pqkhAddresses], then this again;
     * - native code 107 on a manager that does not store those addresses
     *   ([PlatformWalletManager]'s `storesP2pqkhAddresses`);
     * - the refusals of [resumeFundFromAssetLockToRecordedRecipients].
     *
     * [AssetLockAlreadyConsumed][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.AssetLockAlreadyConsumed]
     * says that the lock was reported as already used, as when the recipients
     * were paid after all: nothing was credited twice. A node's report is not
     * a proof, so the wallet may keep the lock tracked and calling again is
     * allowed.
     *
     * The refunded lock keeps its recorded recipients and ends at status 7
     * (Refunded), which a paid one never has. When the outcome is not known
     * (`MAYBE_SENT`), calling again is safe, unlike for a payment: it gives
     * the money back, stores the record of a refund that went through, or
     * throws `AssetLockAlreadyConsumed`.
     *
     * Cancellation as for [fundFromAssetLockToDestinations]: a refund that
     * completed after the caller was cancelled returns normally. It returns no
     * balance: read the credited one with [p2pqkhAddresses] or
     * [p2pqkhBalance].
     *
     * @param outPointTxid 32-byte raw txid (little-endian wire order).
     * @param outPointVout funding output index.
     * @param confirmedRecipients the recipients the user confirmed will not be
     *   paid, as [assetLockPlatformAddressRecipients] returned them, the
     *   remainder (`credits == null`) included. Rust checks them against the
     *   lock.
     * @throws IllegalArgumentException for a txid that is not 32 bytes or a
     *   negative vout; nothing is submitted then.
     */
    suspend fun refundUnpayableExternalFunding(
        outPointTxid: ByteArray,
        outPointVout: Int,
        confirmedRecipients: List<PlatformAddressDestinationFunding>,
        signerHandle: Long,
        coreSignerHandle: Long,
    ): Unit = gate.opReturningCompletedResult {
        sendExternalFundingRefund(
            { handle }, outPointTxid, outPointVout, confirmedRecipients, signerHandle, coreSignerHandle, null,
            PlatformAddressWritesNative.Jni,
        )
    }

    /**
     * [refundUnpayableExternalFunding] with the evidence of its wait, or why the call handed out
     * none: the same call, refusing, failing and succeeding exactly as it does. The evidence form
     * of Swift's `ManagedPlatformAddressWallet.refundUnpayableExternalFunding`.
     *
     * A refund is a funding of this wallet's address from the lock, so its one step is
     * [WriteStep.AddressFundingFromAssetLock][org.dashfoundation.dashsdk.batch.WriteStep.AddressFundingFromAssetLock],
     * holding what the wait established. One path has no step: a refund called again in the
     * session after it executed and its record could not be stored stores the record and sends
     * nothing, so its evidence has no steps. That evidence means this call holds no result of a
     * wait (the refund's wait was the earlier call's), never that nothing was sent: the refund
     * did execute.
     *
     * A returned result means the refund succeeded. A thrown error is the plain form's, and does
     * not by itself mean that nothing was sent: read its payment class
     * ([DashSdkError.delivery][org.dashfoundation.dashsdk.errors.DashSdkError.delivery]); under
     * `MAYBE_SENT` calling again is safe, as [refundUnpayableExternalFunding] says. A panic in
     * the native call is such an error, possibly sent
     * ([TransactionBroadcastUnconfirmed][org.dashfoundation.dashsdk.errors.DashSdkError.PlatformWallet.TransactionBroadcastUnconfirmed]).
     *
     * @param outPointTxid 32-byte raw txid (little-endian wire order).
     * @param outPointVout funding output index.
     */
    suspend fun refundUnpayableExternalFundingWithWaitResult(
        outPointTxid: ByteArray,
        outPointVout: Int,
        confirmedRecipients: List<PlatformAddressDestinationFunding>,
        signerHandle: Long,
        coreSignerHandle: Long,
    ): WalletWriteEvidenceResult = gate.opReturningCompletedResult {
        val out = waitResultSlot()
        sendExternalFundingRefund(
            { handle }, outPointTxid, outPointVout, confirmedRecipients, signerHandle, coreSignerHandle, out,
            PlatformAddressWritesNative.Jni,
        )
        walletWriteEvidenceResult(out[0])
    }

    // ── Wallet-signed Platform-address credit movement (ADDR-02/04) ───

    /**
     * One recipient of a wallet-signed platform-address transfer.
     *
     * A 20-byte hash names a P2PKH or P2SH address only, and from protocol
     * version 16 neither may be credited. Pay through
     * [transferCreditsToDestinations], whose [PlatformAddressDestinationCredit]
     * names an address of any type.
     */
    data class CreditOutput(val addressType: Int, val hash: ByteArray, val credits: Long) {
        init {
            require(hash.size == 20) { "CreditOutput.hash must be 20 bytes, got ${hash.size}" }
            require(credits > 0) { "CreditOutput.credits must be positive" }
            // One byte on the wire, as for FundRecipient: a wider value would send the
            // credits to another type's address. Which byte values are supported stays Rust's.
            require(addressType in 0..255) {
                "CreditOutput.addressType must fit in a u8, got $addressType"
            }
        }

        override fun equals(other: Any?): Boolean =
            other is CreditOutput &&
                addressType == other.addressType &&
                hash.contentEquals(other.hash) &&
                credits == other.credits

        override fun hashCode(): Int =
            (31 * addressType + hash.contentHashCode()) * 31 + credits.hashCode()
    }

    /**
     * One input of a partial-amount [withdrawCredits]: withdraw exactly
     * [credits] from this platform address. Port of Swift's
     * `ManagedPlatformAddressWallet.WithdrawalInput`.
     *
     * This is a plain carrier. Rust validates it when [withdrawCredits] runs:
     * the address type (P2PKH only), the sign of [credits], and the minimum
     * input amount each have one owner there.
     *
     * @property addressType `0` (P2PKH); the only type the wallet can sign.
     * @property hash the 20-byte address hash.
     * @property credits credits to withdraw from this address (gross; see [withdrawCredits]).
     */
    data class WithdrawalInput(val addressType: Int, val hash: ByteArray, val credits: Long) {
        override fun equals(other: Any?): Boolean =
            other is WithdrawalInput &&
                addressType == other.addressType &&
                hash.contentEquals(other.hash) &&
                credits == other.credits

        override fun hashCode(): Int =
            (31 * addressType + hash.contentHashCode()) * 31 + credits.hashCode()

        // Never print the address hash or amount.
        override fun toString(): String = "WithdrawalInput(addressType=$addressType)"
    }

    /** Version-locked minimum transfer/withdraw amounts (credits). */
    data class MinAmounts(val minInput: Long, val minOutput: Long)

    /**
     * Result of a withdrawal preflight (mirror of `WithdrawalPreflightFFI`).
     *
     * @property netWithdrawable credits the withdrawal reserves for Core
     *   (the withdrawable balance minus [estimatedFee]). From protocol
     *   version 14 the Core fee at the preflight's rate comes out of it, so
     *   the L1 payout is lower.
     * @property estimatedFee the Platform transition fee, paid on top.
     */
    data class WithdrawalPreflight(
        val canWithdraw: Boolean,
        val netWithdrawable: Long,
        val estimatedFee: Long,
    )

    /**
     * Transfer platform-address credits to [outputs], signed by the wallet's
     * platform-address signer — port of Swift's rewritten
     * `ManagedPlatformAddressWallet.transfer`. AUTO input selection: Rust
     * owns selection / balancing / nonces / signing; Kotlin only marshals the
     * recipient list. Returns the resulting per-address updated balances.
     *
     * Cancellation: if the caller is cancelled after the native call has
     * completed, the updated balances are still returned (see
     * [opReturningCompletedResult]), so a completed payment is never hidden.
     * Handle the result before the next suspension point.
     *
     * @param signerHandle the platform-address per-input `SignerHandle`
     *   (`PlatformWalletManager.signerHandle`).
     */
    suspend fun transferCredits(
        outputs: List<CreditOutput>,
        signerHandle: Long,
        accountIndex: Int = 0,
    ): List<UpdatedBalance> = gate.opReturningCompletedResult {
        require(accountIndex >= 0) { "accountIndex must be non-negative, got $accountIndex" }
        val blob = mapNativeErrors {
            WalletManagerNative.walletPlatformAddressTransfer(
                walletHandle = handle,
                accountIndex = accountIndex,
                outputsBlob = encodeCreditOutputs(outputs),
                signerHandle = signerHandle,
            )
        }
        decodeChangeset(blob)
    }

    /**
     * [transferCredits] to recipients of any Platform address type: each
     * names its address as a [PlatformAddressDestination] (storage bytes, 21
     * or 33 long), so a P2PQKH or P2PQSH address can be paid. [CreditOutput]
     * holds a 20-byte hash and so a P2PKH address only, which protocol version
     * 16 no longer credits. Port of Swift's
     * `ManagedPlatformAddressWallet.transfer(accountIndex:destinations:signer:)`.
     *
     * Rust decodes every destination and refuses a malformed or repeated one
     * before anything is selected or signed; which address types may be
     * credited is the wallet's and the protocol's decision. Inputs are chosen
     * and signed as for [transferCredits]. Cancellation as for
     * [transferCredits].
     */
    suspend fun transferCreditsToDestinations(
        destinations: List<PlatformAddressDestinationCredit>,
        signerHandle: Long,
        accountIndex: Int = 0,
    ): List<UpdatedBalance> = gate.opReturningCompletedResult {
        require(accountIndex >= 0) { "accountIndex must be non-negative, got $accountIndex" }
        val blob = mapNativeErrors {
            WalletManagerNative.walletPlatformAddressTransferTyped(
                walletHandle = handle,
                accountIndex = accountIndex,
                outputsBlob = encodeDestinationCredits(destinations),
                signerHandle = signerHandle,
            )
        }
        decodeChangeset(blob)
    }

    /**
     * Withdraw the account's full platform-address credit balance to a Core
     * L1 address, signed by the wallet's platform-address signer — port of
     * Swift's `ManagedPlatformAddressWallet.withdraw`. The address is
     * network-checked Rust-side. Returns the resulting per-address updated
     * balances.
     *
     * Cancellation: if the caller is cancelled after the native call has
     * completed, the updated balances are still returned (see
     * [opReturningCompletedResult]), so a completed payment is never hidden.
     * Handle the result before the next suspension point.
     *
     * @param coreFeePerByte a Fibonacci-sequence core fee rate (DPP rejects
     *   non-Fibonacci values); [WithdrawalFees.defaultCoreFeePerByte] unless
     *   the user picks another. Rust reads `0` as that default rate (144), not
     *   as a zero fee.
     * @param signerHandle the platform-address per-input `SignerHandle`.
     */
    suspend fun withdrawCredits(
        coreAddress: String,
        coreFeePerByte: Int,
        signerHandle: Long,
        accountIndex: Int = 0,
    ): List<UpdatedBalance> = gate.opReturningCompletedResult {
        require(accountIndex >= 0) { "accountIndex must be non-negative, got $accountIndex" }
        val blob = mapNativeErrors {
            WalletManagerNative.walletPlatformAddressWithdraw(
                walletHandle = handle,
                accountIndex = accountIndex,
                coreAddress = coreAddress,
                coreFeePerByte = coreFeePerByte,
                signerHandle = signerHandle,
            )
        }
        decodeChangeset(blob)
    }

    /**
     * Partial-amount withdrawal: withdraw the sum of [WithdrawalInput.credits]
     * to [coreAddress], drawing the listed amounts from the listed addresses
     * (EXPLICIT input selection). Port of Swift's
     * `ManagedPlatformAddressWallet.withdraw(accountIndex:coreAddress:inputs:…)`.
     *
     * The input sum is the GROSS withdrawal amount. From protocol version 14
     * the Core fee (the asset-unlock transaction size × the effective
     * [coreFeePerByte] duffs, with `0` read as 144) is taken out of it, so [coreAddress] receives the sum minus
     * that fee. Unlike the full-balance overload, the platform transition
     * fee does not reduce the withdrawal: it comes out of the fee-source
     * input's REMAINING balance. Rust re-fetches every input's
     * on-chain balance before signing, so a stale caller-side balance fails
     * with an error instead of withdrawing a wrong amount.
     *
     * Fee source: as in Swift, no fee strategy is passed, so Rust applies
     * `DeductFromInput(0)`. Index 0 is resolved against the inputs sorted by
     * address, NOT the order of [inputs], so the input whose address sorts
     * first pays the fee and must keep at least the fee after its amount is
     * taken. With one input, that is the input itself. If
     * `preflightWithdrawal(accountIndex, coreFeePerByte).canWithdraw` is
     * true, use its `estimatedFee` as the reserve: size the input as
     * `balance − estimatedFee` or less. That AUTO estimate may cover more
     * inputs than this withdrawal, so it can over-reserve. If `canWithdraw`
     * is false, `estimatedFee` is zero and is not a fee estimate for an
     * explicit withdrawal.
     *
     * [coreAddress] is passed as given. Rust rejects an empty or
     * NUL-containing value and network-checks it, as in the full-balance
     * overload. Rust also validates [inputs] (see [WithdrawalInput]),
     * including an empty list.
     *
     * Cancellation: if the caller is cancelled after the native call has
     * completed, the updated balances are still returned (see
     * [opReturningCompletedResult]), so a completed payment is never hidden.
     * Handle the result before the next suspension point.
     *
     * @param coreFeePerByte a Fibonacci-sequence core fee rate (DPP rejects
     *   non-Fibonacci values); [WithdrawalFees.defaultCoreFeePerByte] unless
     *   the user picks another. Rust reads `0` as that default rate (144), not
     *   as a zero fee.
     * @param signerHandle the platform-address per-input `SignerHandle`.
     * @throws IllegalArgumentException if [accountIndex] is negative, or an
     *   input cannot be encoded (a hash that is not 20 bytes, or an
     *   [WithdrawalInput.addressType] outside `0..255`).
     */
    suspend fun withdrawCredits(
        coreAddress: String,
        inputs: List<WithdrawalInput>,
        coreFeePerByte: Int,
        signerHandle: Long,
        accountIndex: Int = 0,
    ): List<UpdatedBalance> = gate.opReturningCompletedResult {
        require(accountIndex >= 0) { "accountIndex must be non-negative, got $accountIndex" }
        val inputsBlob = encodeWithdrawalInputs(inputs)
        val blob = mapNativeErrors {
            WalletManagerNative.walletPlatformAddressWithdrawExplicit(
                walletHandle = handle,
                accountIndex = accountIndex,
                inputsBlob = inputsBlob,
                coreAddress = coreAddress,
                coreFeePerByte = coreFeePerByte,
                signerHandle = signerHandle,
            )
        }
        decodeChangeset(blob)
    }

    /**
     * Preflight an AUTO withdrawal WITHOUT signing / broadcasting / consuming
     * a Core address — port of Swift's `preflightWithdrawal`. Reads the
     * account's on-chain balances and sizes the plan the spend would use, so
     * gating a submit button on [WithdrawalPreflight.canWithdraw] keeps it in
     * lockstep with what the spend accepts. Runs on [Dispatchers.IO] (the
     * Rust side polls a proof query on an 8 MB-stack worker).
     *
     * [coreFeePerByte] must be the rate passed to the withdrawal: from
     * protocol version 14 the Core fee is carved out of the withdrawn amount,
     * so the minimum net the preflight enforces is the protocol floor plus the
     * Core fee at that rate. It has no default, so a preflight cannot check a
     * different rate from the one [withdrawCredits] submits; pass
     * [WithdrawalFees.defaultCoreFeePerByte] to both unless the user picks
     * another rate. Rust reads `0` as that default rate (144), not as a zero
     * fee, in the preflight and the withdrawal alike.
     */
    suspend fun preflightWithdrawal(
        accountIndex: Int = 0,
        coreFeePerByte: Int,
    ): WithdrawalPreflight = withContext(Dispatchers.IO) {
        val triple = mapNativeErrors {
            WalletManagerNative.walletPlatformAddressPreflightWithdrawal(
                walletHandle = handle,
                accountIndex = accountIndex,
                coreFeePerByte = coreFeePerByte,
            )
        }
        WithdrawalPreflight(
            canWithdraw = triple.getOrElse(0) { 0L } != 0L,
            netWithdrawable = triple.getOrElse(1) { 0L },
            estimatedFee = triple.getOrElse(2) { 0L },
        )
    }

    /**
     * The version-locked minimum input / output amounts (credits) that gate
     * the transfer/withdraw UI — port of Swift's `minInputAmount()` /
     * `minOutputAmount()`, folded into one composite call.
     */
    suspend fun minAmounts(): MinAmounts = withContext(Dispatchers.IO) {
        val pair = mapNativeErrors { WalletManagerNative.walletPlatformAddressMinAmounts(handle) }
        MinAmounts(
            minInput = pair.getOrElse(0) { 0L },
            minOutput = pair.getOrElse(1) { 0L },
        )
    }

    // ── Wallet-memory snapshots (Wave-1B) ─────────────────────────────
    //
    // Read-only in-memory-state accessors backing the Kotlin
    // `WalletMemoryExplorerView` port — ports of Swift's
    // `wallet.inMemorySummary()` / `inMemoryIdentityIds()` /
    // `inMemoryWatchedIdentityIds()`.

    /** In-memory summary of the wallet's Rust-side state. */
    data class InMemorySummary(
        val identitiesCount: Long,
        val watchedCount: Long,
        val lastScannedIndex: Long,
        val trackedAssetLocksCount: Long,
    )

    /**
     * A wallet's in-memory summary — port of Swift's `inMemorySummary()`.
     * Bridges `platform_wallet_get_in_memory_summary`.
     */
    suspend fun inMemorySummary(): InMemorySummary = withContext(Dispatchers.IO) {
        val quad = mapNativeErrors { WalletManagerNative.walletInMemorySummary(handle) }
        InMemorySummary(
            identitiesCount = quad.getOrElse(0) { 0L },
            watchedCount = quad.getOrElse(1) { 0L },
            lastScannedIndex = quad.getOrElse(2) { 0L },
            trackedAssetLocksCount = quad.getOrElse(3) { 0L },
        )
    }

    /**
     * The 32-byte ids of every identity the wallet manages — port of Swift's
     * `inMemoryIdentityIds()`. Bridges
     * `platform_wallet_list_in_memory_identity_ids`.
     */
    suspend fun inMemoryIdentityIds(): List<ByteArray> = withContext(Dispatchers.IO) {
        val flat = mapNativeErrors { WalletManagerNative.walletInMemoryIdentityIds(handle) }
        splitIds(flat)
    }

    /**
     * The 32-byte ids of every out-of-wallet / observed identity — port of
     * Swift's `inMemoryWatchedIdentityIds()`. Bridges
     * `platform_wallet_list_in_memory_watched_identity_ids`.
     */
    suspend fun inMemoryWatchedIdentityIds(): List<ByteArray> = withContext(Dispatchers.IO) {
        val flat = mapNativeErrors { WalletManagerNative.walletInMemoryWatchedIdentityIds(handle) }
        splitIds(flat)
    }

    /** Lifecycle status of a managed identity, mirroring `IdentityStatusFFI`. */
    enum class IdentityStatus {
        UNKNOWN,
        PENDING_CREATION,
        ACTIVE,
        FAILED_CREATION,
        NOT_FOUND,
        ;

        internal companion object {
            fun fromDiscriminant(value: Int): IdentityStatus = when (value) {
                1 -> PENDING_CREATION
                2 -> ACTIVE
                3 -> FAILED_CREATION
                4 -> NOT_FOUND
                else -> UNKNOWN
            }
        }
    }

    /**
     * The in-memory index + lifecycle status of one managed identity — port
     * of the per-identity drill-down in Swift's `WalletMemoryExplorerView`.
     * [index] is the BIP-9 identity index, or `-1` for a watched
     * (out-of-wallet) identity; [watched] reflects which list the id came from.
     */
    data class IdentityState(
        val identityId: ByteArray,
        val index: Long,
        val watched: Boolean,
        val status: IdentityStatus,
    ) {
        override fun equals(other: Any?): Boolean {
            if (this === other) return true
            if (other !is IdentityState) return false
            return identityId.contentEquals(other.identityId) &&
                index == other.index &&
                watched == other.watched &&
                status == other.status
        }

        override fun hashCode(): Int {
            var result = identityId.contentHashCode()
            result = 31 * result + index.hashCode()
            result = 31 * result + watched.hashCode()
            result = 31 * result + status.hashCode()
            return result
        }
    }

    /**
     * Snapshot the in-memory index + status of every managed and watched
     * identity — the drill-down backing the Kotlin `WalletMemoryExplorerView`
     * port. Opens a `ManagedIdentity` handle per id
     * (`TokensNative.getManagedIdentity`), reads its index/status, and frees
     * the handle before moving on. Ids that can't be snapshotted are skipped
     * (they may have just been removed by a concurrent sync). No network I/O.
     */
    suspend fun inMemoryIdentityStates(): List<IdentityState> = withContext(Dispatchers.IO) {
        val managed = inMemoryIdentityIds().map { it to false }
        val watched = inMemoryWatchedIdentityIds().map { it to true }
        (managed + watched).mapNotNull { (id, isWatched) ->
            mapNativeErrors {
                // The native side reports an unmanaged / just-removed identity
                // as a platform-wallet NotFound error, not a zero handle, so
                // the raw code is translated back to the zero-handle "skip"
                // signal here — otherwise one removed id would throw through
                // the whole listing (dashpay/platform#4060).
                val identityHandle = translateManagedIdentityNotFoundToZero {
                    TokensNative.getManagedIdentity(handle, id)
                }
                if (identityHandle == 0L) return@mapNativeErrors null
                try {
                    val index = WalletManagerNative.managedIdentityGetIdentityIndex(identityHandle)
                    val status = WalletManagerNative.managedIdentityGetStatus(identityHandle)
                    IdentityState(
                        identityId = id,
                        index = index,
                        watched = isWatched || index < 0,
                        status = IdentityStatus.fromDiscriminant(status),
                    )
                } finally {
                    TokensNative.managedIdentityDestroy(identityHandle)
                }
            }
        }
    }

    /**
     * The advisory "why not" reason a withdrawal preflight records when the
     * account can't fund one — port of the `success_with_message` reason the
     * Swift `WithdrawalPreflightFFI` message carries. Returns null when the
     * withdrawal can proceed (no reason to show) or no message was recorded.
     * Complements [preflightWithdrawal], whose `canWithdraw` flag remains the
     * authoritative gate. [coreFeePerByte] must be the rate passed to the
     * withdrawal, as for [preflightWithdrawal], and has no default for the
     * same reason.
     */
    suspend fun preflightWithdrawalReason(
        accountIndex: Int = 0,
        coreFeePerByte: Int,
    ): String? = withContext(Dispatchers.IO) {
        mapNativeErrors {
            WalletManagerNative.walletPlatformAddressPreflightWithdrawalReason(
                walletHandle = handle,
                accountIndex = accountIndex,
                coreFeePerByte = coreFeePerByte,
            )
        }
    }

    override fun close() {
        cleanable.clean()
    }

    /**
     * Encode [outputs] to the credit-outputs blob the transfer FFI reads:
     * `u32 rowCount` then per row `u8 addressType, u8[20] hash, u64 credits`.
     */
    private fun encodeCreditOutputs(outputs: List<CreditOutput>): ByteArray {
        val out = java.io.ByteArrayOutputStream()
        val dos = java.io.DataOutputStream(out)
        dos.writeInt(outputs.size)
        for (o in outputs) {
            dos.writeByte(o.addressType)
            dos.write(o.hash)
            dos.writeLong(o.credits)
        }
        return out.toByteArray()
    }

    /**
     * Decode a funding changeset blob (`u32 rowCount` then per row
     * `u8 addressType, u8[20] hash, u64 balance`) into [UpdatedBalance]s.
     * Every caller is a paid call that already went through, so a blob that
     * does not hold exactly its declared rows is Rust's handback failure
     * ([readingPaidOutput]), never a short or empty result; a well-formed
     * zero-row changeset is an empty list.
     */
    private fun decodeChangeset(blob: ByteArray): List<UpdatedBalance> =
        readingPaidOutput("the address changeset") { decodeChangesetRows(blob) }

    /**
     * Decode the address-balances blob (`u32 rowCount` then per row
     * `u8 addressType, u8[20] hash, u64 balance`) into balance-carrying
     * [FundingInput]s. Malformed / truncated blobs yield the rows decoded so
     * far; a zero-length blob yields an empty list.
     */
    private fun decodeAddressBalances(
        blob: ByteArray,
    ): List<org.dashfoundation.dashsdk.credits.FundingInput> {
        if (blob.size < 4) return emptyList()
        val buffer = java.nio.ByteBuffer.wrap(blob) // big-endian by default
        val count = buffer.int
        val out = ArrayList<org.dashfoundation.dashsdk.credits.FundingInput>(count.coerceAtLeast(0))
        repeat(count) {
            if (buffer.remaining() < 1 + 20 + 8) return out
            val addressType = buffer.get().toInt() and 0xFF
            val hash = ByteArray(20)
            buffer.get(hash)
            val balance = buffer.long
            if (balance > 0) {
                out.add(
                    org.dashfoundation.dashsdk.credits.FundingInput(
                        addressType = addressType,
                        hash = hash,
                        credits = balance,
                    ),
                )
            }
        }
        return out
    }

    internal companion object {
        /**
         * Encode [recipients] to the funding-recipients blob the FFI reads:
         * `u32 rowCount` then per row `u8 addressType, u8[20] hash,
         * u8 hasBalance (0/1), u64 balance`.
         *
         * Pure marshalling: one row per recipient, in the caller's order.
         * Rust collects the rows into a map, so order carries no meaning,
         * and it derives the fee-paying output itself
         * (`remainder_fee_strategy`) — Kotlin never computes a fee strategy.
         */
        internal fun encodeRecipients(recipients: List<FundRecipient>): ByteArray {
            val out = java.io.ByteArrayOutputStream()
            val dos = java.io.DataOutputStream(out)
            dos.writeInt(recipients.size)
            for (r in recipients) {
                dos.writeByte(r.addressType)
                dos.write(r.hash)
                dos.writeByte(if (r.credits != null) 1 else 0)
                dos.writeLong(r.credits ?: 0L)
            }
            return out.toByteArray()
        }
    }

    /** Runs on [NativeCleaner] or [close]; destroys the handle exactly once. */
    private class HandleCleanup(private val handleRef: AtomicLong) : Runnable {
        override fun run() {
            val handle = handleRef.getAndSet(0)
            if (handle != 0L) {
                WalletManagerNative.walletDestroy(handle)
            }
        }
    }
}

/**
 * Encode [inputs] to the withdrawal-inputs blob the JNI reads: `u32 rowCount`
 * then per row `u8 addressType, u8[20] hash, u64 credits` (big-endian, the
 * same row shape as the transfer outputs blob). The two checks are what the
 * fixed-width rows need to stay aligned; all other validation is Rust's.
 */
internal fun encodeWithdrawalInputs(inputs: List<ManagedPlatformWallet.WithdrawalInput>): ByteArray {
    val out = java.io.ByteArrayOutputStream()
    val dos = java.io.DataOutputStream(out)
    dos.writeInt(inputs.size)
    for (input in inputs) {
        require(input.hash.size == 20) {
            "WithdrawalInput.hash must be 20 bytes, got ${input.hash.size}"
        }
        require(input.addressType in 0..255) { "WithdrawalInput.addressType must fit in a byte" }
        dos.writeByte(input.addressType)
        dos.write(input.hash)
        dos.writeLong(input.credits)
    }
    return out.toByteArray()
}

/** Split a flat `byte[]` of concatenated 32-byte ids into per-id rows; a
 *  ragged tail shorter than one id is dropped. */
internal fun splitIds(flat: ByteArray): List<ByteArray> {
    if (flat.size < 32) return emptyList()
    val out = ArrayList<ByteArray>(flat.size / 32)
    var offset = 0
    while (offset + 32 <= flat.size) {
        out.add(flat.copyOfRange(offset, offset + 32))
        offset += 32
    }
    return out
}

private const val CHANGESET_ROW_BYTES = 1 + 20 + 8

/**
 * The rows of a funding changeset blob (`u32 rowCount` then per row
 * `u8 addressType, u8[20] hash, u64 balance`); throws unless the blob holds
 * exactly its declared rows.
 */
internal fun decodeChangesetRows(blob: ByteArray): List<ManagedPlatformWallet.UpdatedBalance> {
    require(blob.size >= 4) { "changeset is ${blob.size} bytes, shorter than its row count" }
    val buffer = java.nio.ByteBuffer.wrap(blob)
    val count = buffer.int.toLong() and 0xFFFF_FFFFL
    require(blob.size.toLong() == 4 + count * CHANGESET_ROW_BYTES) {
        "changeset declares $count rows but holds ${blob.size - 4} row bytes"
    }
    val out = ArrayList<ManagedPlatformWallet.UpdatedBalance>(count.toInt())
    repeat(count.toInt()) {
        val addressType = buffer.get().toInt() and 0xFF
        val hash = ByteArray(20)
        buffer.get(hash)
        out.add(ManagedPlatformWallet.UpdatedBalance(addressType, hash, buffer.long))
    }
    return out
}
