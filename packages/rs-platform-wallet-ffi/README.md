# platform-wallet-ffi

C ABI over [platform-wallet](../rs-platform-wallet). iOS links it through
[rs-unified-sdk-ffi](../rs-unified-sdk-ffi) and Android calls it from
[rs-unified-sdk-jni](../rs-unified-sdk-jni).

A build writes the header to
`target/<profile>/include/platform-wallet-ffi/platform-wallet-ffi.h`, or under
`target/<target>/<profile>/` when built with `--target`. The comments on each
export are its reference.

- **Marshal, never decide.** An export resolves a handle, makes one library
  call and converts the result. If it needs to combine calls, add the
  combination to `platform-wallet` first.
- **Results.** Almost every fallible export returns a `PlatformWalletFFIResult`. Free
  it with `platform_wallet_ffi_result_free`. After a failed payment, act on its
  `payment_delivery`, `held_asset_lock` and `retryable`, not on the code.
- **Result codes are public ABI.** The rules for adding one are on
  `PlatformWalletFFIResultCode` in [error.rs](src/error.rs).
- **Memory.** Free each value with the function its export names. A generated
  mnemonic goes to `platform_wallet_mnemonic_free`, which wipes it.
