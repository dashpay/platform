package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for DashPay's contact requests through a key exchange
 * (protocol version 16) and for the secure store the wallet keeps its
 * exchanges' wrapping key in. Mirrors `rs-unified-sdk-jni/src/key_exchanges.rs`.
 * ← Swift `KeyExchangeContactRequests.swift` and `KeyExchangeSecretStore.swift`.
 */
internal object KeyExchangesNative {

    /**
     * Create a native `KeyExchangeSecretStoreHandle` backed by [bridge], held
     * as a JNI GlobalRef until [destroySecretStore].
     */
    external fun createSecretStore(bridge: NativeKeyExchangeSecretStoreBridge): Long

    /**
     * Destroy a handle from [createSecretStore]; drops the bridge reference.
     * Safe on 0. No call using the handle may be in flight.
     */
    external fun destroySecretStore(handle: Long)

    /**
     * Read the contact requests through a key exchange for every identity of
     * the wallet, the key exchanges first
     * (`platform_wallet_sync_private_contact_requests_v2`). What it tracks
     * reaches Room through the persister; no handles cross. Returns the twelve
     * numbers
     * [org.dashfoundation.dashsdk.tokens.Dashpay.KeyExchangeContactSyncResult.of]
     * takes, the last one the read's disposition: 1 complete, 2 blocked until
     * something else changes, 3 read again (`KEY_EXCHANGE_READ_*`). Blocking.
     */
    external fun syncContactRequests(
        walletHandle: Long,
        coreSignerHandle: Long,
        secretStoreHandle: Long,
    ): LongArray?

    /**
     * How [identityId] sends a contact request to [contactId] now, or replies
     * to one from it (`platform_wallet_get_contact_request_route`):
     * [org.dashfoundation.dashsdk.tokens.Dashpay.ContactRequestRoute.of] reads
     * the number. A null [contactId] asks for the identity's own side only.
     * Blocking (network).
     */
    external fun contactRequestRoute(walletHandle: Long, identityId: ByteArray, contactId: ByteArray?): Int

    /**
     * How the latest contact requests between [identityId], an identity of the
     * wallet, and [contactId] went
     * (`platform_wallet_manager_get_latest_contact_requests`): the kind of the
     * latest one sent, of the latest one received, and whether another one can
     * follow, the numbers
     * [org.dashfoundation.dashsdk.wallet.LatestContactRequests.of] reads. In
     * every build. No network, but it waits while the shielded store is written.
     */
    external fun latestContactRequests(
        managerHandle: Long,
        walletId: ByteArray,
        identityId: ByteArray,
        contactId: ByteArray,
    ): LongArray?

    /**
     * [latestContactRequests] for many contacts in one call
     * (`platform_wallet_manager_get_latest_contact_requests_with`):
     * [contactIds] holds their ids back to back, 32 bytes each. The three
     * numbers of each contact follow one another, in the order of the ids.
     */
    external fun latestContactRequestsWith(
        managerHandle: Long,
        walletId: ByteArray,
        identityId: ByteArray,
        contactIds: ByteArray,
    ): LongArray?

    /**
     * Whether a contact request through a key exchange to [contactId] is being
     * paid for, or was and is not read back yet, off a managed-identity handle,
     * which is a snapshot (`managed_identity_is_key_exchange_request_pending`).
     */
    external fun managedIdentityContactRequestPending(identityHandle: Long, contactId: ByteArray): Boolean

    /**
     * Send a contact request through a key exchange, paid from [account]'s
     * shielded notes (`platform_wallet_manager_send_private_contact_request_v2_with_wait_result`).
     * [intent] is a
     * [org.dashfoundation.dashsdk.wallet.KeyExchangeRequestIntent]'s number.
     * Returns the request's handle (destroy it with
     * [TokensNative.contactRequestDestroy]) and a
     * [org.dashfoundation.dashsdk.wallet.KeyExchangeRequestOutcome]'s number.
     * Blocks for the Halo 2 proof. Only in a library built with `shielded`.
     *
     * Calls `platform_wallet_manager_send_private_contact_request_v2_with_wait_result`:
     * [waitResultOut] is null for no evidence, or a one-element array that receives the write's
     * evidence JSON on success (`rs-unified-sdk-jni/src/wait_result.rs`). Renamed from
     * `sendContactRequest` when the evidence slot was added, so a stale native library fails with
     * `UnsatisfiedLinkError` instead of receiving mismatched arguments.
     */
    external fun sendContactRequestV2(
        managerHandle: Long,
        walletId: ByteArray,
        resolverHandle: Long,
        secretStoreHandle: Long,
        account: Int,
        senderIdentityId: ByteArray,
        recipientIdentityId: ByteArray,
        intent: Int,
        accountLabel: String?,
        waitResultOut: Array<String?>?,
    ): LongArray?

    /**
     * Send a first contact request through a key exchange to
     * [recipientIdentityId], the owner of the scanned contact [code]
     * (`platform_wallet_manager_send_private_contact_request_v2_from_code_with_wait_result`).
     * Pays, blocks, returns and is built in as [sendContactRequestV2].
     *
     * Calls `platform_wallet_manager_send_private_contact_request_v2_from_code_with_wait_result`:
     * [waitResultOut] is null for no evidence, or a one-element array that receives the write's
     * evidence JSON on success (`rs-unified-sdk-jni/src/wait_result.rs`). Renamed from
     * `sendContactRequestFromCode` when the evidence slot was added, so a stale native library fails with
     * `UnsatisfiedLinkError` instead of receiving mismatched arguments.
     */
    external fun sendContactRequestFromCodeV2(
        managerHandle: Long,
        walletId: ByteArray,
        resolverHandle: Long,
        secretStoreHandle: Long,
        account: Int,
        senderIdentityId: ByteArray,
        recipientIdentityId: ByteArray,
        code: String,
        waitResultOut: Array<String?>?,
    ): LongArray?

    /**
     * Accept the incoming request [requestHandle], of any type, with a request
     * through a key exchange paid from [account]'s shielded notes, or by
     * adopting the one already sent
     * (`platform_wallet_manager_accept_contact_request_v2_with_wait_result`). Returns the
     * `EstablishedContact` handle: destroy it with
     * [TokensNative.establishedContactDestroy]. Blocks for the Halo 2 proof.
     * Only in a library built with `shielded`.
     *
     * Calls `platform_wallet_manager_accept_contact_request_v2_with_wait_result`:
     * [waitResultOut] is null for no evidence, or a one-element array that receives the write's
     * evidence JSON on success (`rs-unified-sdk-jni/src/wait_result.rs`). Renamed from
     * `acceptContactRequest` when the evidence slot was added, so a stale native library fails with
     * `UnsatisfiedLinkError` instead of receiving mismatched arguments.
     */
    external fun acceptContactRequestV2(
        managerHandle: Long,
        walletId: ByteArray,
        resolverHandle: Long,
        secretStoreHandle: Long,
        account: Int,
        requestHandle: Long,
        waitResultOut: Array<String?>?,
    ): Long

    /**
     * Drop the wrapping key Rust holds for the wallet's session
     * (`platform_wallet_forget_key_exchange_wrapping_key`). Touches no network.
     */
    external fun forgetWrappingKey(walletHandle: Long)
}

/**
 * Kotlin side of the wallet's two calls to the host's secure store. Called
 * from Rust, possibly on Tokio worker threads and for different wallets at
 * once: implementations must be thread-safe and must not throw.
 *
 * The method names, their `([B[B)I` signature and the codes are the native
 * trampolines': keep them in sync with `key_exchanges.rs`.
 */
abstract class NativeKeyExchangeSecretStoreBridge {

    companion object {
        /** [readWrappingKey]: the key is in the buffer. */
        const val STORE_FOUND: Int = 0

        /** [writeWrappingKey]: the store keeps the key. */
        const val STORE_STORED: Int = 0

        /** [readWrappingKey]: the store holds no key for the wallet. Rust makes one. */
        const val STORE_NOT_FOUND: Int = 1

        /** The store cannot be used now (a locked device). Rust leaves the exchanges for a later read. */
        const val STORE_LOCKED: Int = 2

        /** Any other failure. Rust ends the call with an error. */
        const val STORE_FAILED: Int = 3
    }

    /**
     * Write the wrapping key of the 32-byte [walletId] into [out], all 32
     * bytes of it, and return [STORE_FOUND], or say why not. The native side
     * zeroes [out] once it has the key; zero every other copy here.
     */
    abstract fun readWrappingKey(walletId: ByteArray, out: ByteArray): Int

    /**
     * Keep the 32-byte [key] as the wrapping key of [walletId] and return
     * [STORE_STORED]. Any other answer means it was not kept, and Rust wraps
     * nothing with it. The native side zeroes [key] after the call: keep no
     * reference to it.
     */
    abstract fun writeWrappingKey(walletId: ByteArray, key: ByteArray): Int
}
