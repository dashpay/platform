package org.dashfoundation.dashsdk.ffi

/**
 * Raw JNI surface for the DPNS contest reads of `rs-sdk-ffi`
 * (`dash_sdk_dpns_get_contest_fund_to_join`,
 * `dash_sdk_dpns_get_all_contested_usernames`,
 * `dash_sdk_dpns_get_contested_vote_state`,
 * `dash_sdk_dpns_get_contested_voters_for_identity`), implemented in
 * `rs-unified-sdk-jni/src/dpns_contests.rs`. Each returns Rust's JSON text
 * unchanged; the public wrappers are on [org.dashfoundation.dashsdk.queries.Dpns].
 *
 * A negative `limit` is refused by the JNI layer (the FFI takes a `u32`), and
 * a string holding a NUL is refused rather than cut short. The method
 * descriptors are checked only at runtime: change both sides together and
 * keep `FfiSmokeTest.shouldBindTheDpnsContestSymbolsAndRejectInvalidInput` passing.
 */
internal object DpnsContestsNative {
    init { NativeLoader.ensureLoaded() }

    /** `{"contestFund": credits}`, or `{"contestFund": null}` for a name that joins no contest. */
    external fun contestFundToJoin(sdk: Long, name: String): String

    /** JSON array of normalized labels, ascending. `limit` 0 reads every label. */
    external fun allContestedUsernames(sdk: Long, limit: Int, startAfter: String?): String

    /** JSON object of the contest's vote state. `limit` 0 returns every contender. */
    external fun contestedVoteState(sdk: Long, name: String, limit: Int): String

    /** JSON array `[{"voter_id": base58}]`. `limit` 0 returns every voter. */
    external fun contestedVotersForIdentity(sdk: Long, name: String, contestantId: String, limit: Int): String
}
