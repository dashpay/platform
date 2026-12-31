#import "DashSdkShielded.h"

#import "DashSdkEmitGate.h"

// The Swift half of the module, compiled in the same pod (module SwiftDashSDK).
#if __has_include(<SwiftDashSDK/SwiftDashSDK-Swift.h>)
#import <SwiftDashSDK/SwiftDashSDK-Swift.h>
#else
#import "SwiftDashSDK-Swift.h"
#endif

// As in DashSdk.mm: React Native does not check an argument's type against
// the spec, so every argument goes to Swift as `id`, unread, and is checked
// there before anything else runs.

@implementation DashSdkShielded {
  DashSdkShieldedImpl *_impl;
  /// Every use of the emitter callback goes through it, so no event reaches
  /// the callback before it is set or once `invalidate` has returned.
  DashSdkEmitGate *_events;
}

RCT_EXPORT_MODULE(DashSdkShielded)

+ (BOOL)requiresMainQueueSetup
{
  return NO;
}

- (instancetype)init
{
  if (self = [super init]) {
    _events = [DashSdkEmitGate new];
    __weak DashSdkShielded *weakSelf = self;
    _impl = [[DashSdkShieldedImpl alloc] initWithEmit:^(NSDictionary *event) {
      [weakSelf emitEvent:event];
    }];
  }
  return self;
}

- (void)setEventEmitterCallback:(EventEmitterCallbackWrapper *)eventEmitterCallbackWrapper
{
  [_events setCallback:^{
    [super setEventEmitterCallback:eventEmitterCallbackWrapper];
  }];
}

/// Emits one `NativeShieldedEvent` through the gate (see DashSdk.mm).
- (void)emitEvent:(NSDictionary *)event
{
  [_events emit:^{
    [self emitOnEvent:event];
  }];
}

- (std::shared_ptr<facebook::react::TurboModule>)getTurboModule:
    (const facebook::react::ObjCTurboModule::InitParams &)params
{
  return std::make_shared<facebook::react::NativeDashSdkShieldedSpecJSI>(params);
}

- (void)invalidate
{
  [_events close];
  [_impl invalidate];
}

// MARK: - Prover and fees

- (void)isShieldedProverReady:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl isShieldedProverReady:resolve reject:reject];
}

- (void)warmUpShieldedProver:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl warmUpShieldedProver:resolve reject:reject];
}

- (void)estimateShieldedFee:(NSString *)managerId
    kind:(NSString *)kind
    numActions:(NSNumber *)numActions
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl estimateShieldedFee:managerId kind:kind numActions:numActions resolve:resolve reject:reject];
}

// MARK: - Spends from the pool

- (void)shieldedUnshield:(NSString *)managerId
    args:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedUnshield:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedUnshieldWithWaitResult:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedUnshieldWithWaitResult:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedWithdraw:(NSString *)managerId
    args:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedWithdraw:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedWithdrawWithWaitResult:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedWithdrawWithWaitResult:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedIdentityTopUpFromPool:(NSString *)managerId
    args:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedIdentityTopUpFromPool:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedIdentityTopUpFromPoolWithWaitResult:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedIdentityTopUpFromPoolWithWaitResult:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedIdentityCreateFromPool:(NSString *)managerId
    args:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedIdentityCreateFromPool:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedIdentityCreateFromPoolWithWaitResult:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedIdentityCreateFromPoolWithWaitResult:managerId args:args resolve:resolve reject:reject];
}

// MARK: - Identity debit recovery

- (void)shieldedIdentityDebitRecoveryRecords:(NSString *)managerId
    walletId:(NSString *)walletId
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedIdentityDebitRecoveryRecords:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)abandonShieldedIdentityDebit:(NSString *)managerId
    args:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl abandonShieldedIdentityDebit:managerId args:args resolve:resolve reject:reject];
}

// MARK: - The wallet's hold after a shielded transfer of unknown outcome

- (void)shieldedTransferHold:(NSString *)managerId
    walletId:(NSString *)walletId
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTransferHold:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)releaseShieldedTransferHold:(NSString *)managerId
    args:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl releaseShieldedTransferHold:managerId args:args resolve:resolve reject:reject];
}

- (void)releaseUnreadableShieldedTransferHold:(NSString *)managerId
    args:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl releaseUnreadableShieldedTransferHold:managerId args:args resolve:resolve reject:reject];
}

// MARK: - Funding the pool from Core

- (void)shieldedFundFromAssetLock:(NSString *)managerId
    args:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedFundFromAssetLock:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedFundFromAssetLockWithWaitResult:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedFundFromAssetLockWithWaitResult:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedResumeFundFromAssetLock:(NSString *)managerId
    args:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedResumeFundFromAssetLock:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedResumeFundFromAssetLockWithWaitResult:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedResumeFundFromAssetLockWithWaitResult:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedAssetLocks:(NSString *)managerId
    walletId:(NSString *)walletId
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedAssetLocks:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)seedShieldedPoolNotes:(NSString *)managerId
    args:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl seedShieldedPoolNotes:managerId args:args resolve:resolve reject:reject];
}

- (void)seedShieldedPoolNotesWithWaitResult:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl seedShieldedPoolNotesWithWaitResult:managerId args:args resolve:resolve reject:reject];
}

// MARK: - Wallet drains

- (void)shieldedWalletDrainPreview:(NSString *)managerId
    walletId:(NSString *)walletId
    fundingAccount:(NSNumber *)fundingAccount
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedWalletDrainPreview:managerId walletId:walletId fundingAccount:fundingAccount resolve:resolve reject:reject];
}

- (void)shieldedFundFromWalletDrain:(NSString *)managerId
    args:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedFundFromWalletDrain:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedFundFromWalletDrainWithWaitResult:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedFundFromWalletDrainWithWaitResult:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedWalletDrainStatus:(NSString *)managerId
    walletId:(NSString *)walletId
    operationId:(NSString *)operationId
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedWalletDrainStatus:managerId walletId:walletId operationId:operationId resolve:resolve reject:reject];
}

- (void)walletDrainStartOffered:(NSString *)network
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl walletDrainStartOffered:network resolve:resolve reject:reject];
}

- (void)walletDrainPreviewAllowsStart:(NSString *)status
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl walletDrainPreviewAllowsStart:status resolve:resolve reject:reject];
}

- (void)walletDrainAttemptFinished:(NSString *)state
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl walletDrainAttemptFinished:state resolve:resolve reject:reject];
}

- (void)walletDrainRecoveryAction:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl walletDrainRecoveryAction:args resolve:resolve reject:reject];
}

- (void)walletDrainKeepsStoredId:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl walletDrainKeepsStoredId:args resolve:resolve reject:reject];
}

- (void)walletDrainLockListing:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl walletDrainLockListing:args resolve:resolve reject:reject];
}

// MARK: - Token shielded pools

- (void)shieldedTokenPoolBalances:(NSString *)managerId
    walletId:(NSString *)walletId
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTokenPoolBalances:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)shieldedTokenPoolWatch:(NSString *)managerId
    walletId:(NSString *)walletId
    contractId:(NSString *)contractId
    tokenPosition:(NSNumber *)tokenPosition
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTokenPoolWatch:managerId walletId:walletId contractId:contractId tokenPosition:tokenPosition resolve:resolve reject:reject];
}

- (void)shieldedTokenPoolUnwatch:(NSString *)managerId
    walletId:(NSString *)walletId
    tokenId:(NSString *)tokenId
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTokenPoolUnwatch:managerId walletId:walletId tokenId:tokenId resolve:resolve reject:reject];
}

- (void)shieldedTokenSpendPreview:(NSString *)managerId
    args:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTokenSpendPreview:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedTokenTransfer:(NSString *)managerId
    args:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTokenTransfer:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedTokenTransferWithWaitResult:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTokenTransferWithWaitResult:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedTokenUnshield:(NSString *)managerId
    args:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTokenUnshield:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedTokenUnshieldWithWaitResult:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTokenUnshieldWithWaitResult:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedTokenPurchaseAvailability:(NSString *)managerId
    contractId:(NSString *)contractId
    tokenPosition:(NSNumber *)tokenPosition
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTokenPurchaseAvailability:managerId contractId:contractId tokenPosition:tokenPosition resolve:resolve reject:reject];
}

- (void)shieldedTokenPurchaseFromPool:(NSString *)managerId
    args:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTokenPurchaseFromPool:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedTokenPurchaseFromPoolWithWaitResult:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTokenPurchaseFromPoolWithWaitResult:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedTokenTransferFromIdentity:(NSString *)managerId
    args:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTokenTransferFromIdentity:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedTokenTransferFromIdentityWithWaitResult:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTokenTransferFromIdentityWithWaitResult:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedTokenUnshieldFromIdentity:(NSString *)managerId
    args:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTokenUnshieldFromIdentity:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedTokenUnshieldFromIdentityWithWaitResult:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTokenUnshieldFromIdentityWithWaitResult:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedTokenBurnFromPoolFromIdentity:(NSString *)managerId
    args:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTokenBurnFromPoolFromIdentity:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedTokenBurnFromPoolFromIdentityWithWaitResult:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTokenBurnFromPoolFromIdentityWithWaitResult:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedTokenShieldFromIdentity:(NSString *)managerId
    args:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTokenShieldFromIdentity:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedTokenShieldFromIdentityWithWaitResult:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTokenShieldFromIdentityWithWaitResult:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedTokenPurchaseToPoolFromIdentity:(NSString *)managerId
    args:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTokenPurchaseToPoolFromIdentity:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedTokenPurchaseToPoolFromIdentityWithWaitResult:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTokenPurchaseToPoolFromIdentityWithWaitResult:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedTokenMintToPoolFromIdentity:(NSString *)managerId
    args:(NSDictionary *)args
    resolve:(RCTPromiseResolveBlock)resolve
    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTokenMintToPoolFromIdentity:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedTokenMintToPoolFromIdentityWithWaitResult:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTokenMintToPoolFromIdentityWithWaitResult:managerId args:args resolve:resolve reject:reject];
}

@end
