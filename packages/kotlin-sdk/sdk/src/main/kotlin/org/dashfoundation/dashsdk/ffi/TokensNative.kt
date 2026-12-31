package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for the platform-wallet token / DashPay / group-action
 * families — mirrors `rs-unified-sdk-jni/src/tokens.rs`.
 *
 * These bind the `platform_wallet_token_*`, `platform_wallet_*contact*`,
 * `platform_wallet_send_dashpay_payment`, `platform_wallet_*dashpay_profile*`
 * and group-query entry points of `platform-wallet-ffi` (the surface the iOS
 * `ManagedPlatformWallet` drives). Every action takes a **wallet handle**
 * (`platform_wallet_ffi::handle::Handle`, obtained from
 * [WalletManagerNative.getWallet]) plus a native `SignerHandle`
 * (from [SignerNative.createSigner]), both crossing as `Long`.
 *
 * 32-byte identifiers cross as `ByteArray`; group-action authorization is a
 * flattened `(kind, position, actionId?, actionIsProposer)` tuple. JSON
 * results are raw strings decoded by the public wrappers. Errors throw
 * [DashSDKException]; the public wrappers map them via `mapNativeErrors`.
 *
 * The wallet writes take the evidence of their waits as `CreditsNative` does
 * (`rs-unified-sdk-jni/src/wait_result.rs`): a write that returns nothing
 * takes `wantWaitResult` and returns the text; a write that returns a value
 * takes `waitResultOut`, null for none or a one-element array that receives
 * the text on success. No text means none was asked for or none was written.
 */
internal object TokensNative {

    // ── Token actions (12 forms) ─────────────────────────────────────

    /**
     * Mint [amount] of the token. [issuedToIdentityId] may be null (mint to
     * the transition owner). Group-gatable — pass the group tuple.
     * Returns post-mint balances JSON (keyed by the recipient) or null.
     */
    external fun tokenMint(
        walletHandle: Long,
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        issuedToIdentityId: ByteArray?,
        amount: Long,
        publicNote: String?,
        groupInfoKind: Int,
        groupInfoPosition: Int,
        groupInfoActionId: ByteArray?,
        groupInfoActionIsProposer: Boolean,
        signingKeyId: Int,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String?

    /** Burn [amount] from the caller. Returns post-burn balances JSON or null. */
    external fun tokenBurn(
        walletHandle: Long,
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        amount: Long,
        publicNote: String?,
        groupInfoKind: Int,
        groupInfoPosition: Int,
        groupInfoActionId: ByteArray?,
        groupInfoActionIsProposer: Boolean,
        signingKeyId: Int,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String?

    /** Transfer [amount] to [recipientId]. Single-signer. Returns balances JSON or null. */
    external fun tokenTransfer(
        walletHandle: Long,
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        recipientId: ByteArray,
        amount: Long,
        publicNote: String?,
        signingKeyId: Int,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String?

    /** Freeze [frozenIdentityId]'s entire balance. Group-gatable. */
    external fun tokenFreeze(
        walletHandle: Long,
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        frozenIdentityId: ByteArray,
        publicNote: String?,
        groupInfoKind: Int,
        groupInfoPosition: Int,
        groupInfoActionId: ByteArray?,
        groupInfoActionIsProposer: Boolean,
        signingKeyId: Int,
        signerHandle: Long,
        wantWaitResult: Boolean,
    ): String?

    /** Unfreeze [frozenIdentityId]'s frozen balance. Group-gatable. */
    external fun tokenUnfreeze(
        walletHandle: Long,
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        frozenIdentityId: ByteArray,
        publicNote: String?,
        groupInfoKind: Int,
        groupInfoPosition: Int,
        groupInfoActionId: ByteArray?,
        groupInfoActionIsProposer: Boolean,
        signingKeyId: Int,
        signerHandle: Long,
        wantWaitResult: Boolean,
    ): String?

    /** Destroy [frozenIdentityId]'s frozen balance. Group-gatable. */
    external fun tokenDestroyFrozenFunds(
        walletHandle: Long,
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        frozenIdentityId: ByteArray,
        publicNote: String?,
        groupInfoKind: Int,
        groupInfoPosition: Int,
        groupInfoActionId: ByteArray?,
        groupInfoActionIsProposer: Boolean,
        signingKeyId: Int,
        signerHandle: Long,
        wantWaitResult: Boolean,
    ): String?

    /** Pause all token operations. Group-gatable. */
    external fun tokenPause(
        walletHandle: Long,
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        publicNote: String?,
        groupInfoKind: Int,
        groupInfoPosition: Int,
        groupInfoActionId: ByteArray?,
        groupInfoActionIsProposer: Boolean,
        signingKeyId: Int,
        signerHandle: Long,
        wantWaitResult: Boolean,
    ): String?

    /** Resume all token operations. Group-gatable. */
    external fun tokenResume(
        walletHandle: Long,
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        publicNote: String?,
        groupInfoKind: Int,
        groupInfoPosition: Int,
        groupInfoActionId: ByteArray?,
        groupInfoActionIsProposer: Boolean,
        signingKeyId: Int,
        signerHandle: Long,
        wantWaitResult: Boolean,
    ): String?

    /** Set the direct-purchase price ([pricePerToken] == 0 disables). Group-gatable. */
    external fun tokenSetPrice(
        walletHandle: Long,
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        pricePerToken: Long,
        publicNote: String?,
        groupInfoKind: Int,
        groupInfoPosition: Int,
        groupInfoActionId: ByteArray?,
        groupInfoActionIsProposer: Boolean,
        signingKeyId: Int,
        signerHandle: Long,
        wantWaitResult: Boolean,
    ): String?

    /** Purchase [amount] at the set price. Single-signer (never group-gated). */
    external fun tokenPurchase(
        walletHandle: Long,
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        amount: Long,
        expectedTotalCost: Long,
        signingKeyId: Int,
        signerHandle: Long,
        wantWaitResult: Boolean,
    ): String?

    /** Claim a distribution. [distributionType]: 0 = pre-programmed, 1 = perpetual, 2 = once per identity. Single-signer. */
    external fun tokenClaim(
        walletHandle: Long,
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        distributionType: Int,
        publicNote: String?,
        signingKeyId: Int,
        signerHandle: Long,
        wantWaitResult: Boolean,
    ): String?

    /**
     * Update token configuration. [changeItemTag] selects the variant and
     * [changeItemPayloadJson] is its JSON payload: 0 = MaxSupply
     * (`{"newMaxSupply":"<u64>"}` or `{"newMaxSupply":null}`), 1 =
     * MarketplaceTradeMode (`{"tradeMode":"Tradeable"}` or
     * `{"tradeMode":"NotTradeable"}`), 2 = NewTokensDestinationIdentity
     * (`{"identityId":"<base58>"}` or `{"identityId":null}`), 3 =
     * MintingAllowChoosingDestination (`{"allow":true}` or
     * `{"allow":false}`), 4 = MainControlGroup (`{"groupPosition":<u16>}` or
     * `{"groupPosition":null}`), 5 = MinimumPoolNotesForOutgoing
     * (`{"minimumPoolNotes":"<u64>"}`), 6 to 31 = the 26 items that name
     * who may do something, in the order of `ACTION_TAKERS_ITEMS` in
     * `rs-platform-wallet-ffi/src/tokens/update_config.rs`
     * (`{"actionTakers":<takers>}`, where `<takers>` is one of
     * `{"$type":"noOne"}`, `{"$type":"contractOwner"}`,
     * `{"$type":"mainGroup"}`, `{"$type":"identity","identity":"<base58>"}`
     * or `{"$type":"group","position":<u16>}`), 32 = Conventions
     * (`{"conventions":<conventions>}`, rs-dpp's JSON form of a
     * `TokenConfigurationConvention`, e.g.
     * `{"conventions":{"$formatVersion":"0","localizations":{"en":{"$formatVersion":"0","shouldCapitalize":true,"singularForm":"Token","pluralForm":"Tokens"}},"decimals":8}}`),
     * 33 = PerpetualDistribution (`{"perpetualDistribution":<distribution>}`,
     * rs-dpp's JSON form of a `TokenPerpetualDistribution`, or
     * `{"perpetualDistribution":null}`; at protocol version 16 Platform
     * refuses every change of this item, consensus code 10006). The typed `TokenConfigChange` offers
     * every item but PerpetualDistribution. Group-gatable.
     * Returns the outcome JSON (see `TokenConfigUpdateOutcome.fromJson`).
     */
    external fun tokenUpdateConfigAndRefresh(
        walletHandle: Long,
        identityId: ByteArray,
        tokenContractId: ByteArray,
        tokenPosition: Int,
        changeItemTag: Int,
        changeItemPayloadJson: String,
        publicNote: String?,
        groupInfoKind: Int,
        groupInfoPosition: Int,
        groupInfoActionId: ByteArray?,
        groupInfoActionIsProposer: Boolean,
        signingKeyId: Int,
        signerHandle: Long,
        waitResultOut: Array<String?>?,
    ): String?

    // ── Group-action queries ─────────────────────────────────────────

    /**
     * List group-action proposals. [status]: 0 = active/pending, 1 = closed.
     * [startAtActionId] may be null; [limit] == 0 uses the FFI default.
     * Returns a JSON array string, or null.
     */
    external fun pendingGroupActions(
        walletHandle: Long,
        tokenContractId: ByteArray,
        groupContractPosition: Int,
        status: Int,
        startAtActionId: ByteArray?,
        limit: Int,
    ): String?

    /** List signers of a specific proposal. Returns a JSON array string, or null. */
    external fun groupActionSigners(
        walletHandle: Long,
        tokenContractId: ByteArray,
        groupContractPosition: Int,
        status: Int,
        actionId: ByteArray,
    ): String?

    // ── DashPay single calls ─────────────────────────────────────────

    /**
     * Send a contact request. [accountLabel] / [autoAcceptProof] may be null.
     * [coreSignerHandle] is the manager's `MnemonicResolverHandle` — the
     * friendship xpub / ECDH / DIP-15 accountReference derivations all
     * route through it Rust-side. [intent] is an
     * [org.dashfoundation.dashsdk.tokens.ContactRequestIntent]'s number,
     * [leaveOutShieldedAddress] an
     * [org.dashfoundation.dashsdk.tokens.ShieldedAddressChoice]. Returns
     * four longs: a native `ContactRequest` handle (release via
     * [contactRequestDestroy]), an
     * [org.dashfoundation.dashsdk.tokens.ContactRequestOutcome]'s number, then
     * the number of a
     * [org.dashfoundation.dashsdk.tokens.MissingShieldedAddress.Reason], 0 for
     * none, and 1 where that reason is expected.
     *
     * Calls `platform_wallet_send_contact_request_with_signer_with_wait_result`: [waitResultOut]
     * is null for no evidence, or a one-element array that receives the write's evidence text on
     * success (`rs-unified-sdk-jni/src/wait_result.rs`). Renamed from `sendContactRequest` when
     * the evidence slot was added, so a stale native library fails with `UnsatisfiedLinkError`
     * instead of receiving mismatched arguments on a paid write.
     */
    @Suppress("LongParameterList")
    external fun sendContactRequestV2(
        walletHandle: Long,
        senderIdentityId: ByteArray,
        recipientIdentityId: ByteArray,
        intent: Int,
        leaveOutShieldedAddress: Boolean,
        accountLabel: String?,
        autoAcceptProof: ByteArray?,
        signerHandle: Long,
        coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): LongArray?

    /**
     * Accept an incoming contact request (by its handle), keying the
     * reciprocal send + external-account registration through
     * [coreSignerHandle]. Returns three longs: a native `EstablishedContact`
     * handle (release via [establishedContactDestroy]), then the last two of
     * [sendContactRequestV2], of the reply that was sent.
     *
     * Calls `platform_wallet_accept_contact_request_with_signer_with_wait_result`: [waitResultOut]
     * is null for no evidence, or a one-element array that receives the write's evidence text on
     * success (`rs-unified-sdk-jni/src/wait_result.rs`). Renamed from `acceptContactRequest` when
     * the evidence slot was added, so a stale native library fails with `UnsatisfiedLinkError`
     * instead of receiving mismatched arguments on a paid write.
     */
    external fun acceptContactRequestV2(
        walletHandle: Long,
        requestHandle: Long,
        leaveOutShieldedAddress: Boolean,
        signerHandle: Long,
        coreSignerHandle: Long,
        waitResultOut: Array<String?>?,
    ): LongArray?

    /**
     * Ignore a contact sender (per-sender mute, = block, reversible,
     * local-only — replaces the removed per-request reject). Reverse via
     * [unignoreContactSender].
     */
    external fun ignoreContactSender(
        walletHandle: Long,
        ourIdentityId: ByteArray,
        contactIdentityId: ByteArray,
    )

    /**
     * Un-ignore a contact sender (reverse [ignoreContactSender]); rewinds
     * the received cursor so their requests re-fetch on the next sweep.
     */
    external fun unignoreContactSender(
        walletHandle: Long,
        ourIdentityId: ByteArray,
        contactIdentityId: ByteArray,
    )

    /**
     * The senders of the pending requests to [identityId] that came from a contact
     * code it showed on this device
     * (`platform_wallet_get_contact_requests_from_code`), as a `u32` count and
     * 32 bytes for each. No network, but it can wait for the shielded store.
     */
    external fun contactRequestsFromCode(walletHandle: Long, identityId: ByteArray): ByteArray?

    /**
     * Whether the request of a `ContactRequest` handle carries the proof of a
     * contact code of its own kind that was valid when it was sent
     * (`contact_request_has_contact_code_proof`).
     */
    external fun contactRequestHasContactCodeProof(handle: Long): Boolean

    /** Release a `ContactRequest` handle from [sendContactRequestV2]. Safe on 0. */
    external fun contactRequestDestroy(handle: Long)

    /** Release an `EstablishedContact` handle from [acceptContactRequestV2]. Safe on 0. */
    external fun establishedContactDestroy(handle: Long)

    /**
     * Send a Dash payment ([amountDuffs] in duffs), signing the funding
     * inputs through [coreSignerHandle] (the manager's
     * `MnemonicResolverHandle`). Returns a 40-byte packed array —
     * `txid[32] || feeDuffs(u64 LE)`, the exact network fee (Σin − Σout) —
     * or null. `Dashpay.sendPayment` splits it into a typed result.
     */
    external fun sendDashPayPayment(
        walletHandle: Long,
        fromIdentityId: ByteArray,
        toContactIdentityId: ByteArray,
        amountDuffs: Long,
        memo: String?,
        coreSignerHandle: Long,
    ): ByteArray?

    /**
     * Sync DashPay profiles for every managed identity. Returns how many of the
     * wallet's identities have a profile on Platform; a failed fetch throws.
     */
    external fun syncDashPayProfiles(walletHandle: Long): Int

    /**
     * Read the cached DashPay profile for [identityId]. Returns a JSON object
     * string (displayName, publicMessage, avatarUrl, avatarHash hex,
     * avatarFingerprint hex) or null when there is no cached profile.
     */
    external fun getDashPayProfile(walletHandle: Long, identityId: ByteArray): String?

    // ── DashPay contact-request enumeration (FriendsView hydration) ───

    /**
     * Sync incoming contact requests from Platform for every managed identity
     * on the wallet (applies them to in-memory state). Blocking.
     */
    external fun syncContactRequests(walletHandle: Long)

    /**
     * [syncContactRequests], and which identities the read did not cover
     * (`platform_wallet_sync_contact_requests_reporting`). It returns also when
     * Platform answered for none. Every number is big-endian: `u32` identities
     * tried, `u8` is complete, `u8` reached none, then the failed, the degraded and
     * the unpersisted ones, each a `u32` count and count x 32 id bytes. Blocking.
     */
    external fun syncContactRequestsReporting(walletHandle: Long): ByteArray

    /** Fetch the contact requests sent by [identityId] from Platform. Blocking. */
    external fun fetchSentContactRequests(walletHandle: Long, identityId: ByteArray)

    /**
     * Take a fresh `ManagedIdentity` snapshot handle for [identityId]. Release
     * via [managedIdentityDestroy]. Snapshot doesn't track later mutations —
     * re-fetch after a sync.
     */
    external fun getManagedIdentity(walletHandle: Long, identityId: ByteArray): Long

    /** Release a `ManagedIdentity` handle from [getManagedIdentity]. Safe on 0. */
    external fun managedIdentityDestroy(handle: Long)

    /**
     * Copy the cached contested-name `DpnsNameArray` and free it inside JNI.
     * Symbol:
     * `Java_org_dashfoundation_dashsdk_ffi_TokensNative_managedIdentityContestedDpnsNames`;
     * descriptor:
     * `(J)Lorg/dashfoundation/dashsdk/ffi/ContestedDpnsNamesNativeResult;`.
     */
    external fun managedIdentityContestedDpnsNames(
        identityHandle: Long,
    ): ContestedDpnsNamesNativeResult

    /**
     * The 32-byte sender ids of the managed identity's incoming contact
     * requests, as a flat blob (`u32 count` big-endian + `count × 32`).
     */
    external fun managedIdentityIncomingContactRequestIds(identityHandle: Long): ByteArray?

    /** The 32-byte recipient ids of the managed identity's sent requests, flat blob. */
    external fun managedIdentitySentContactRequestIds(identityHandle: Long): ByteArray?

    /** The 32-byte contact ids of the managed identity's established contacts, flat blob. */
    external fun managedIdentityEstablishedContactIds(identityHandle: Long): ByteArray?

    /**
     * The incoming `ContactRequest` handle for [senderId] (fed into
     * [acceptContactRequestV2]), or 0 when not in local state. Release via
     * [contactRequestDestroy].
     */
    external fun getIncomingContactRequest(identityHandle: Long, senderId: ByteArray): Long
}
