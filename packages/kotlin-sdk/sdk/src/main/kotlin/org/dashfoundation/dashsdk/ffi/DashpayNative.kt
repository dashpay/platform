package org.dashfoundation.dashsdk.ffi

/**
 * JNI bindings for the DashPay read surface added by the iOS DashPay
 * completion (upstream #3841) — payment history, cached contact
 * profiles, per-identity sync state, wallet-scoped DPNS search and
 * per-account wallet balances. Rust side:
 * `rs-unified-sdk-jni/src/dashpay.rs`. The pre-existing DashPay
 * send/accept/ignore/sync pipeline lives in [TokensNative].
 *
 * Read results are compact JSON strings (the
 * [TokensNative.getDashPayProfile] precedent — parsing happens
 * Kotlin-side); 32-byte ids inside the JSON are lower-hex. Errors throw
 * [DashSDKException].
 */
internal object DashpayNative {

    /**
     * DashPay payment history off a managed-identity handle. Returns a
     * JSON array — per payment: `txid`, `counterpartyId` (hex),
     * `amountDuffs`, `direction` (0 Sent, 1 Received), `status`
     * (0 Pending, 1 Confirmed, 2 Failed), optional `memo`.
     * ← Swift `ManagedIdentity.getDashPayPayments()`.
     */
    external fun managedIdentityDashPayPayments(identityHandle: Long): String?

    /**
     * Have Rust store the payment history the wallet holds of [identityId]
     * again, through [NativePersistenceBridge.onPersistDashpayPayment]
     * (`platform_wallet_store_dashpay_payments_again`). Returns once the round
     * is stored, so the caller must hold nothing the persistence callbacks need.
     */
    external fun storeDashPayPaymentsAgain(walletHandle: Long, identityId: ByteArray)

    /**
     * Cached profile of [contactIdentityId] as seen by
     * [ownerIdentityId], or null when none is cached. Same JSON shape as
     * [TokensNative.getDashPayProfile].
     * ← Swift `ManagedPlatformWallet.getContactProfile(owner:contact:)`.
     */
    external fun getContactProfile(
        walletHandle: Long,
        ownerIdentityId: ByteArray,
        contactIdentityId: ByteArray,
    ): String?

    /**
     * DashPay sync state off a managed-identity handle: JSON object of
     * collection counts (`establishedContacts`, `incomingRequests`,
     * `sentRequests`, `ignoredSenders`, `contactProfiles`,
     * `presentContactProfiles`, `dashpayPayments`, `hasDashpayProfile`)
     * plus the optional `highWaterReceivedMs` / `highWaterSentMs`
     * cursors (keys absent when unset).
     * ← Swift `ManagedIdentity.getDashPaySyncState()`.
     */
    external fun managedIdentityDashPaySyncState(identityHandle: Long): String?

    /**
     * Live DPNS prefix search against Platform, wallet-scoped (the call
     * path iOS `AddContactView` drives — distinct from the
     * SDK-handle-scoped `QueriesNative.dpnsSearch`). Returns a JSON
     * array of `{"label":…,"identityId":…hex}`; `limit` 0 = the SDK's
     * default (currently 10).
     * Blocking (network). ← Swift
     * `ManagedPlatformWallet.searchDpnsNames(prefix:limit:)`.
     */
    external fun searchDpnsNames(walletHandle: Long, prefix: String, limit: Int): String?

    /**
     * Resolve a DPNS name (`"alice"` or `"alice.dash"`) to the 32-byte
     * identity id that owns it, wallet-scoped; null when the name is
     * unregistered. Blocking (network). Bridges
     * `platform_wallet_resolve_dpns_name`.
     * ← Swift `ManagedPlatformWallet.resolveDpnsName(_:)`.
     */
    external fun resolveDpnsName(walletHandle: Long, name: String): ByteArray?

    /**
     * Reserve a fresh Core payout address of the established contact
     * [toContactIdentityId] for [fromIdentityId]; the wallet persists the
     * reservation before returning, so each successful call consumes an
     * address. [coreSignerHandle] is the manager's `MnemonicResolverHandle`.
     * Returns the address string; throws on failure. Bridges
     * `platform_wallet_reserve_dashpay_payment_address`.
     * ← Swift `ManagedPlatformWallet.reserveDashPayPaymentAddress(fromIdentityId:toContactIdentityId:)`.
     */
    external fun reservePaymentAddress(
        walletHandle: Long,
        fromIdentityId: ByteArray,
        toContactIdentityId: ByteArray,
        coreSignerHandle: Long,
    ): String?

    /**
     * The DashPay profile [identityId] publishes on Platform now, fetched
     * with proof through the manager's SDK (no wallet needed). Same JSON
     * shape as [TokensNative.getDashPayProfile], or null when the identity
     * has no profile. Blocking (network). Bridges
     * `platform_wallet_manager_fetch_dashpay_profile`.
     * ← Swift `PlatformWalletManager.fetchDashPayProfile(identityId:)`.
     */
    external fun walletManagerFetchDashPayProfile(managerHandle: Long, identityId: ByteArray): String?

    /**
     * Per-account balance snapshot for [walletId] off the manager
     * handle. Returns a JSON array — per account: `typeTag`,
     * `standardTag`, `index`, `registrationIndex`, `keyClass`,
     * `userIdentityId` / `friendIdentityId` (hex, all-zero when unset),
     * `confirmed`, `unconfirmed`, `immature`, `locked`, `keysUsed`,
     * `keysTotal`. ← Swift `PlatformWalletManager.accountBalances(for:)`.
     */
    external fun walletManagerAccountBalances(managerHandle: Long, walletId: ByteArray): String?

    // ── Recurring DashPay sync service (manager-scoped) ───────────────

    /** Start the recurring DashPay sweep (idempotent Rust-side). */
    external fun dashPaySyncStart(managerHandle: Long)

    /** Stop the recurring sweep; leaves it restartable. */
    external fun dashPaySyncStop(managerHandle: Long)

    /** Whether the sweep loop is running. */
    external fun dashPaySyncIsRunning(managerHandle: Long): Boolean

    /** Whether a sweep pass is executing right now (the 1 Hz poll target). */
    external fun dashPaySyncIsSyncing(managerHandle: Long): Boolean

    /** Unix seconds of the last completed sweep; 0 when never. */
    external fun dashPaySyncLastSyncUnixSeconds(managerHandle: Long): Long

    /** Set the sweep interval in seconds (applies from the next tick). */
    external fun dashPaySyncSetInterval(managerHandle: Long, intervalSeconds: Long)

    /**
     * Run one sweep pass NOW, blocking until it completes. Returns
     * `{"success":…,"errors":…,"syncUnixSeconds":…}` (Swift
     * `DashPaySyncSummary`).
     */
    external fun dashPaySyncNow(managerHandle: Long): String?

    // ── Seedless unlock ───────────────────────────────────────────────

    /**
     * Verify the Keystore-resolved mnemonic reproduces this wallet's key
     * material. A stored-but-foreign seed throws with
     * `ErrorInvalidParameter` — callers disambiguate the seed-mismatch
     * case ONLY by scoping their catch to this call (the Swift contract).
     */
    external fun verifySeedBindsToWallet(walletHandle: Long, coreSignerHandle: Long)

    /** Deferred contact-crypto entries queued on the wallet (in-memory). */
    external fun pendingContactCryptoCount(walletHandle: Long): Int

    /**
     * Drain the deferred contact-crypto queue; returns the drained-entry
     * count. Blocking and potentially slow (network + ECDH per entry) —
     * IO thread only; keep the signer/resolver bridges strongly
     * reachable for the whole call. [signerHandle] may be 0 for
     * resolver-only drains.
     */
    external fun drainPendingContactCrypto(
        walletHandle: Long,
        signerHandle: Long,
        coreSignerHandle: Long,
    ): Int

    // ── Profile / contactInfo writes ──────────────────────────────────

    /**
     * Create ([doCreate]) or update the DashPay profile, signing with
     * [signerHandle]. [avatarBytes] is the raw image — Rust computes the
     * SHA-256 hash + perceptual fingerprint. Broadcasts a real document
     * state transition (blocking, network). Returns the resulting
     * profile JSON. ← Swift `createDashPayProfile` / `updateDashPayProfile`.
     *
     * Each payment address is an action and its bytes
     * (`PaymentAddressUpdateFFI`): 0 keeps the published value, 1 sets it
     * to the bytes, 2 removes it. Bridges
     * `platform_wallet_create_or_update_dashpay_profile_with_addresses_with_signer`.
     * Named apart from the earlier `createOrUpdateProfile` export so a stale
     * native library fails to link instead of binding the wrong signature.
     *
     * Calls
     * `platform_wallet_create_or_update_dashpay_profile_with_addresses_with_signer_with_wait_result`:
     * [waitResultOut] is null for no evidence, or a one-element array that receives the write's
     * evidence text on success (`rs-unified-sdk-jni/src/wait_result.rs`). Renamed from
     * `createOrUpdateProfileWithAddresses` when the evidence slot was added, so a stale native
     * library fails with `UnsatisfiedLinkError` instead of receiving mismatched arguments on a
     * paid write.
     */
    @Suppress("LongParameterList")
    external fun createOrUpdateProfileWithAddressesV2(
        walletHandle: Long,
        identityId: ByteArray,
        displayName: String?,
        publicMessage: String?,
        avatarUrl: String?,
        avatarBytes: ByteArray?,
        coreAddressAction: Int,
        coreAddressBytes: ByteArray?,
        platformAddressAction: Int,
        platformAddressBytes: ByteArray?,
        shieldedAddressAction: Int,
        shieldedAddressBytes: ByteArray?,
        doCreate: Boolean,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String?

    // ── Profile payment addresses ─────────────────────────────────────

    /**
     * Which payment addresses a profile write may set on the network the
     * wallet is connected to, as `[core, platform, shielded]`
     * (`platform_wallet_dashpay_profile_payment_address_support`). Fetches
     * the network's DashPay contract, so it blocks on the network. Throws on
     * failure. ← Swift `ManagedPlatformWallet.dashPayPaymentAddressSupport()`.
     */
    external fun paymentAddressSupport(walletHandle: Long): BooleanArray?

    /**
     * The bytes a profile stores for the address [text] of [kind] (a
     * `DASHPAY_PROFILE_PAYMENT_ADDRESS_*` value) on [network] (an FFINetwork
     * ordinal), via `dashpay_profile_payment_address_from_string`. Throws
     * with the wallet's reason for an address of another network or kind, or
     * text that is not an address.
     * ← Swift `DashPayProfile.paymentAddressBytes(kind:from:network:)`.
     */
    external fun paymentAddressFromString(kind: Int, text: String, network: Int): ByteArray?

    /**
     * The address string of [network] for the stored [bytes] of a [kind]
     * address (`dashpay_profile_payment_address_to_string`), or null when the
     * wallet does not read them as an address of that kind. An unknown
     * [kind] throws.
     * ← Swift `DashPayProfile.paymentAddressString(kind:bytes:network:)`.
     */
    external fun paymentAddressToString(kind: Int, bytes: ByteArray, network: Int): String?

    /**
     * Set owner-private contactInfo (alias / note / displayHidden) for
     * `(identityId, contactId)`. On success local state updated; the
     * encrypted on-chain publish is DIP-15-gated. A refusal before the
     * document to write is known (native code 129, saved details this
     * wallet cannot read in full) changes nothing locally. Returns the outcome
     * discriminant: 0 published, 1 deferred until two contacts,
     * 2 skipped (watch-only). ← Swift `setDashPayContactInfo`.
     *
     * Calls `platform_wallet_set_dashpay_contact_info_with_signer_with_wait_result`:
     * [waitResultOut] is null for no evidence, or a one-element array that receives the write's
     * evidence text on success (`rs-unified-sdk-jni/src/wait_result.rs`). Renamed from
     * `setContactInfo` when the evidence slot was added, so a stale native library fails with
     * `UnsatisfiedLinkError` instead of receiving mismatched arguments on a paid write.
     */
    @Suppress("LongParameterList")
    external fun setContactInfoV2(
        walletHandle: Long,
        identityId: ByteArray,
        contactId: ByteArray,
        alias: String?,
        note: String?,
        displayHidden: Boolean,
        signerHandle: Long,
        coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): Int

    // ── DIP-15 auto-accept QR ─────────────────────────────────────────

    /**
     * Build the owner's DIP-15 auto-accept QR payload
     * (`dash:?du=…&dapk=…`) for [identityId], keying the proof through
     * [coreSignerHandle]. [username] is the owner's DPNS name and is
     * **required** — the FFI rejects a null string; pass `""` for a nameless
     * identity (Rust resolves the name on-chain or errors clearly).
     * ← Swift `ManagedPlatformWallet.buildAutoAcceptQR`.
     */
    external fun buildAutoAcceptQr(
        walletHandle: Long,
        identityId: ByteArray,
        username: String,
        coreSignerHandle: Long,
    ): String?

    /**
     * The contact code [identityId] shows to be added as a contact, with what the
     * wallet says of it (`platform_wallet_show_contact_code`), as
     * [org.dashfoundation.dashsdk.tokens.ShownContactCode.of] reads it. [username]
     * is as for [buildAutoAcceptQr]. Blocking (network), and it can wait for the
     * shielded store.
     */
    external fun showContactCode(
        walletHandle: Long,
        identityId: ByteArray,
        username: String,
        coreSignerHandle: Long,
    ): ByteArray?

    /**
     * Which kind of contact request the scanned contact [code] holds a key for
     * (`platform_wallet_contact_code_kind`), a
     * [org.dashfoundation.dashsdk.tokens.ContactCodeKind]'s number. Refuses the
     * same texts as [contactCodeUsername].
     */
    external fun contactCodeKind(code: String): Int

    /**
     * The username the scanned contact [code] names
     * (`platform_wallet_contact_code_username`). Signs, sends and looks up
     * nothing. Throws for a text that is no contact code; the message holds
     * nothing of its key.
     */
    external fun contactCodeUsername(code: String): String

    /**
     * Scan-to-send: parse a DIP-15 auto-accept QR [uri] and send the
     * contact request it describes from [senderIdentityId] (the embedded
     * proof key lets the owner auto-accept). Blocking (network). Takes
     * [intent] and returns its longs as [TokensNative.sendContactRequestV2]
     * does.
     * ← Swift `ManagedPlatformWallet.sendContactRequestFromQR`.
     *
     * Calls `platform_wallet_send_contact_request_from_qr_with_wait_result`: [waitResultOut] is
     * null for no evidence, or a one-element array that receives the write's evidence text on
     * success (`rs-unified-sdk-jni/src/wait_result.rs`). Renamed from `sendContactRequestFromQr`
     * when the evidence slot was added, so a stale native library fails with
     * `UnsatisfiedLinkError` instead of receiving mismatched arguments on a paid write.
     */
    external fun sendContactRequestFromQrV2(
        walletHandle: Long,
        senderIdentityId: ByteArray,
        uri: String,
        intent: Int,
        leaveOutShieldedAddress: Boolean,
        signerHandle: Long,
        coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): LongArray?

    // ── DIP-13 invitations ────────────────────────────────────────────
    //
    // The invitation [uri] / returned link IS a bearer credential (the
    // one-time voucher private key rides inside as a WIF). It must never
    // be logged, persisted, or interpolated into an exception message on
    // either side of this boundary.

    /**
     * Rust-enforced cap on an invitation voucher's amount, in duffs.
     * ← Swift `ManagedPlatformWallet.maxInvitationDuffs`.
     */
    external fun invitationMaxDuffs(): Long

    /**
     * Fixed floor under every invitation voucher, in duffs. Not the minimum
     * a new voucher needs: that is [invitationMinimumDuffs].
     * ← Swift `ManagedPlatformWallet.minInvitationDuffs`.
     */
    external fun invitationMinDuffs(): Long

    /**
     * The smallest amount, in duffs, [createInvitation] funds a voucher with
     * from this wallet. JNI descriptor `(J)J`; thin marshaler over
     * `platform_wallet_invitation_minimum_duffs`. Needs no seed. Blocks on
     * the network, so it is called off the main thread. Throws
     * [DashSDKException] with the platform-wallet code offset by 1000.
     * ← Swift `ManagedPlatformWallet.invitationMinimumDuffs()`.
     */
    external fun invitationMinimumDuffs(walletHandle: Long): Long

    /**
     * Decode a `dashpay://invite` link into a read-only preview — no
     * wallet, no network, no side effects. Returns a JSON object:
     * `structurallyValid`, `isInstant`, `hasInviter`, `inviterUsername`
     * (string or null), `amountDuffs` / `expiryUnix` (always 0 — the
     * legacy link carries neither; the amount resolves at claim). A
     * malformed link yields `structurallyValid: false`, not an exception.
     * Gate contact features on a non-null `inviterUsername`, not on
     * `hasInviter` (a metadata-only link sets the flag without a name).
     * ← Swift `ManagedPlatformWallet.parseInvitation`.
     */
    external fun parseInvitation(uri: String): String?

    /**
     * What an invitation holds and whether it was claimed, without claiming
     * it. JNI descriptor `(JLjava/lang/String;)Ljava/lang/String;`; thin
     * marshaler over `platform_wallet_invitation_claim_status_for_identity`.
     * Returns a JSON object: `prospectiveIdentityId` (lower-hex 32 bytes),
     * `amountDuffs`, `isInstant`, `isChainLocked`, `alreadyClaimed`,
     * `claimedByThisWallet` (true, false, or null when unknown). Blocks on
     * the network (up to ~12 s of retries). The [uri] is a bearer credential:
     * never log it. Throws [DashSDKException] with the platform-wallet code
     * offset by 1000.
     * ← Swift `ManagedPlatformWallet.invitationClaimStatusForThisWallet(uri:)`.
     */
    external fun invitationClaimStatusForThisWallet(walletHandle: Long, uri: String): String?

    /**
     * Whether an invitation holding [amountDuffs] looks large enough to claim
     * now. JNI descriptor `(JJ)Ljava/lang/String;`; thin marshaler over
     * `platform_wallet_invitation_amount_check`. Returns a JSON object:
     * `estimatedDuffs`, `mayBeTooSmall`. Blocks on the network. Throws
     * [DashSDKException] with the platform-wallet code offset by 1000.
     * ← Swift `ManagedPlatformWallet.invitationAmountCheck(amountDuffs:)`.
     */
    external fun invitationAmountCheck(walletHandle: Long, amountDuffs: Long): String?

    /**
     * Create a DashPay invitation voucher and return the shareable
     * `dashpay://invite` link. Blocking (builds + broadcasts an L1 asset
     * lock and waits for its InstantSend proof). The invitation row lands
     * in Room via [NativePersistenceBridge.onPersistInvitationUpsert]
     * before this returns. [inviterIdentityId] null ⇒ pure funding
     * voucher; non-null (32 bytes) opts into the contact-bootstrap and
     * requires a non-null [inviterUsername].
     * ← Swift `ManagedPlatformWallet.createInvitation`.
     */
    external fun createInvitation(
        walletHandle: Long,
        amountDuffs: Long,
        fundingAccountIndex: Int,
        inviterIdentityId: ByteArray?,
        inviterUsername: String?,
        nowUnix: Long,
        coreSignerHandle: Long,
    ): String?

    /**
     * Claim a `dashpay://invite` link: register a NEW identity for the
     * invitee funded by the imported voucher. Blocking (refetches the
     * funding tx by txid, then waits for the Platform response).
     * [pubkeysBlob] is the same rich key-row layout
     * [IdentityNative.registerIdentityWithFunding] takes; no core signer
     * (the asset-lock signature uses the link's raw voucher key).
     * ← Swift `ManagedPlatformWallet.claimInvitation`.
     *
     * Calls `platform_wallet_claim_invitation_with_wait_result`: [waitResultOut] is null for no
     * evidence, or a one-element array that receives the write's evidence text on success
     * (`rs-unified-sdk-jni/src/wait_result.rs`). Renamed from `claimInvitation` when the evidence
     * slot was added, so a stale native library fails with `UnsatisfiedLinkError` instead of
     * receiving mismatched arguments on a paid write.
     */
    external fun claimInvitationV2(
        walletHandle: Long,
        uri: String,
        identityIndex: Int,
        pubkeysBlob: ByteArray,
        signerHandle: Long,
        nowUnix: Long,
        waitResultOut: Array<String?>?,
    ): IdentityRegistrationNativeResult

    // ── DashPay private contact requests (protocol version 15) ────────
    //
    // ← Swift `PrivateContactRequests.swift`
    // (packages/swift-sdk/Sources/SwiftDashSDK/PlatformWallet/PrivateContactRequests.swift).

    /**
     * Read DashPay's private contact request store for every identity of
     * the wallet, at most [maxPages] pages, and ingest what it holds for
     * them. The store is opened with keys derived inside
     * [coreSignerHandle] (the manager's `MnemonicResolverHandle`). Ingested
     * requests reach Room through the persister; no handles cross. Returns
     * six longs: requests ingested, pages read, entries refused, identities
     * whose ingest did not reach disk, the store position the pass stopped
     * at, and 1 when it read to the store's last entry (else 0). Blocking.
     * ← Swift `ManagedPlatformWallet.syncPrivateContactRequests(maxPages:)`.
     */
    external fun syncPrivateContactRequests(
        walletHandle: Long,
        coreSignerHandle: Long,
        maxPages: Int,
    ): LongArray?

    /**
     * Send a DashPay private contact request, paid from [account]'s
     * shielded notes on [walletId]. [resolverHandle] supplies the Orchard
     * spend authority and the DashPay keys; [signerHandle] is the identity
     * signer [TokensNative.sendContactRequestV2] takes. The wallet derives
     * the Orchard address the request carries, one for this contact alone.
     * Needs the `shielded` native feature. Takes [intent] and returns its
     * longs as [TokensNative.sendContactRequestV2] does.
     * ← Swift `PlatformWalletManager.sendPrivateContactRequest`.
     *
     * Calls `platform_wallet_manager_send_private_contact_request_with_wait_result`:
     * [waitResultOut] is null for no evidence, or a one-element array that receives the write's
     * evidence JSON on success (`rs-unified-sdk-jni/src/wait_result.rs`). Renamed from
     * `sendPrivateContactRequest` when the evidence slot was added, so a stale native library fails with
     * `UnsatisfiedLinkError` instead of receiving mismatched arguments.
     */
    @Suppress("LongParameterList")
    external fun sendPrivateContactRequestV2(
        managerHandle: Long,
        walletId: ByteArray,
        resolverHandle: Long,
        account: Int,
        senderIdentityId: ByteArray,
        recipientIdentityId: ByteArray,
        intent: Int,
        leaveOutShieldedAddress: Boolean,
        accountLabel: String?,
        autoAcceptProof: ByteArray?,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): LongArray?

    /**
     * Accept the incoming contact request [requestHandle] with a private
     * reply, paid from [account]'s shielded notes. Handles as for
     * [sendPrivateContactRequestV2], and the wallet derives the Orchard
     * address the reply carries the same way. Returns its longs as
     * [TokensNative.acceptContactRequestV2] does.
     * ← Swift `PlatformWalletManager.acceptPrivateContactRequest`.
     *
     * Calls `platform_wallet_manager_accept_private_contact_request_with_wait_result`:
     * [waitResultOut] is null for no evidence, or a one-element array that receives the write's
     * evidence JSON on success (`rs-unified-sdk-jni/src/wait_result.rs`). Renamed from
     * `acceptPrivateContactRequest` when the evidence slot was added, so a stale native library fails with
     * `UnsatisfiedLinkError` instead of receiving mismatched arguments.
     */
    @Suppress("LongParameterList")
    external fun acceptPrivateContactRequestV2(
        managerHandle: Long,
        walletId: ByteArray,
        resolverHandle: Long,
        account: Int,
        requestHandle: Long,
        leaveOutShieldedAddress: Boolean,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): LongArray?

    /**
     * What a managed identity's private contact requests with [contactId]
     * carry: a JSON object (`receivedPrivately`, `sentPrivately`,
     * `shieldedAddress` lower hex or null), or null when neither tracked
     * request between them came or went privately.
     * ← Swift `ManagedIdentity.privateContact(contactId:)`.
     */
    external fun managedIdentityPrivateContact(identityHandle: Long, contactId: ByteArray): String?

    /**
     * Whether a contact request from [senderId], one of the wallet's
     * identities, to [recipientId], public or private, is held for a private
     * one, as a send decides it (`platform_wallet_get_private_pair_held`): a
     * private request in flight, paid and not yet read back, or kept by the
     * shielded store's journal. A journal record discharged since is applied
     * first. An unknown wallet handle throws (NotFound), as does a sender the
     * wallet does not hold.
     * ← Swift `ManagedPlatformWallet.privatePairHeld(senderId:recipientId:)`.
     */
    external fun privatePairHeld(walletHandle: Long, senderId: ByteArray, recipientId: ByteArray): Boolean

    /**
     * Whether a public contact request from [senderId], one of the wallet's
     * identities, to [recipientId] was broadcast and may have been
     * delivered, with no proof settling its outcome yet
     * (`platform_wallet_get_public_contact_request_unconfirmed`). While it
     * stands, the wallet refuses every contact request or acceptance to the
     * recipient (code 76); a DashPay sync settles it. An unknown wallet
     * handle throws (NotFound), as does a sender the wallet does not hold.
     * ← Swift `ManagedPlatformWallet.publicContactRequestUnconfirmed(senderId:recipientId:)`.
     */
    external fun publicContactRequestUnconfirmed(
        walletHandle: Long,
        senderId: ByteArray,
        recipientId: ByteArray,
    ): Boolean

    /**
     * What a contact request from [identityId], one of the wallet's
     * identities, waits for, as the wallet decides it: four flags,
     * `[privatePaymentsRestored, privateStoreRead, unresolvedPrivatePayment,
     * privatePaymentsRestoreFailed]`
     * (`platform_wallet_get_private_contact_readiness`). A journal record
     * discharged since is applied first. An unknown wallet handle throws
     * (NotFound), as does an identity the wallet does not hold.
     * ← Swift `ManagedPlatformWallet.privateContactReadiness(identityId:)`.
     */
    external fun privateContactReadiness(walletHandle: Long, identityId: ByteArray): BooleanArray?

    /**
     * Why the last restoration of the wallet's private payments failed,
     * while they are not restored for [identityId]
     * (`platform_wallet_get_private_payments_restore_failure`), or null when
     * none failed. Throws as [privateContactReadiness] does.
     * ← Swift `ManagedPlatformWallet.privatePaymentsRestoreFailure(identityId:)`.
     */
    external fun privatePaymentsRestoreFailure(walletHandle: Long, identityId: ByteArray): String?

    /**
     * Accept the incoming contact request [requestHandle] replying the way
     * it came: privately, paid from [account]'s shielded notes, when it came
     * privately and no reply exists yet; otherwise with a document, or by
     * adopting the reply already sent. The wallet decides. Arguments, but the
     * evidence slot, and result as for [acceptPrivateContactRequestV2]. Calls
     * the plain C form: Kotlin bridges an evidence form only where
     * SwiftExampleApp calls the Swift method, and it does not call this one.
     * ← Swift `PlatformWalletManager.acceptContactRequestReplyingInKind`.
     */
    @Suppress("LongParameterList")
    external fun acceptContactRequestReplyingInKind(
        managerHandle: Long,
        walletId: ByteArray,
        resolverHandle: Long,
        account: Int,
        requestHandle: Long,
        leaveOutShieldedAddress: Boolean,
        signerHandle: Long,
    ): LongArray?
}
