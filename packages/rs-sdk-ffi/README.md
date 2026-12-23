# rs-sdk-ffi

C ABI over [rs-sdk](../rs-sdk): Platform queries, state transitions, signers
and event subscriptions. Wallet operations are in
[platform-wallet-ffi](../rs-platform-wallet-ffi).

iOS links both crates through [rs-unified-sdk-ffi](../rs-unified-sdk-ffi),
which [build_ios.sh](../swift-sdk/build_ios.sh) packages as
`DashSDKFFI.xcframework`. Android calls them from
[rs-unified-sdk-jni](../rs-unified-sdk-jni).

A build writes the header to
`target/<profile>/include/rs-sdk-ffi/rs-sdk-ffi.h`, or under
`target/<target>/<profile>/` when built with `--target`. The comments on each
export are its reference.

- Call `dash_sdk_init` once before anything else.
- Most exports return a `DashSDKResult`. Its `error` is null on success.
- Free it with `dash_sdk_result_free`. When `data_type` is `NoData` and `data`
  is not null, the caller owns what it points to. Save the pointer first, as
  that function clears the field, and free it with the matching `*_free` or
  `*_destroy`.
