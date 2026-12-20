#import "DashSdkWallet.h"

// The Swift half of the module, compiled in the same pod (module SwiftDashSDK).
#if __has_include(<SwiftDashSDK/SwiftDashSDK-Swift.h>)
#import <SwiftDashSDK/SwiftDashSDK-Swift.h>
#else
#import "SwiftDashSDK-Swift.h"
#endif

// As in DashSdk.mm: React Native does not check an argument's type against
// the spec, so every argument goes to Swift as `id`, unread, and is checked
// there before anything else runs.

@implementation DashSdkWallet {
  DashSdkWalletImpl *_impl;
}

RCT_EXPORT_MODULE(DashSdkWallet)

+ (BOOL)requiresMainQueueSetup
{
  return NO;
}

- (instancetype)init
{
  if (self = [super init]) {
    _impl = [DashSdkWalletImpl new];
  }
  return self;
}

- (std::shared_ptr<facebook::react::TurboModule>)getTurboModule:
    (const facebook::react::ObjCTurboModule::InitParams &)params
{
  return std::make_shared<facebook::react::NativeDashSdkWalletSpecJSI>(params);
}

- (void)invalidate
{
  [_impl invalidate];
}

// MARK: - Mnemonics

- (void)generateMnemonic:(NSNumber *)wordCount resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl generateMnemonic:wordCount resolve:resolve reject:reject];
}

- (void)validateMnemonic:(NSString *)phrase resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl validateMnemonic:phrase resolve:resolve reject:reject];
}

@end
