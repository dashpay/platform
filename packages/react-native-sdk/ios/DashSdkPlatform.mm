#import "DashSdkPlatform.h"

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

@implementation DashSdkPlatform {
  DashSdkPlatformImpl *_impl;
  /// Every use of the emitter callback goes through it, so no event
  /// subscription's event reaches the callback before it is set or once
  /// `invalidate` has returned.
  DashSdkEmitGate *_events;
}

RCT_EXPORT_MODULE(DashSdkPlatform)

+ (BOOL)requiresMainQueueSetup
{
  return NO;
}

- (instancetype)init
{
  if (self = [super init]) {
    _events = [DashSdkEmitGate new];
    __weak DashSdkPlatform *weakSelf = self;
    _impl = [[DashSdkPlatformImpl alloc] initWithEmit:^(NSDictionary *event) {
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

/// Emits one `NativeSubscriptionEvent` through the gate (see DashSdkEmitGate.h).
- (void)emitEvent:(NSDictionary *)event
{
  [_events emit:^{
    [self emitOnEvent:event];
  }];
}

- (std::shared_ptr<facebook::react::TurboModule>)getTurboModule:
    (const facebook::react::ObjCTurboModule::InitParams &)params
{
  return std::make_shared<facebook::react::NativeDashSdkPlatformSpecJSI>(params);
}

- (void)invalidate
{
  [_events close];
  [_impl invalidate];
}

// MARK: - Protocol and version

- (void)getProtocolVersionUpgradeState:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getProtocolVersionUpgradeState:managerId resolve:resolve reject:reject];
}

- (void)getProtocolVersionUpgradeVoteStatus:(NSString *)managerId startProTxHash:(NSString *)startProTxHash count:(NSNumber *)count resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getProtocolVersionUpgradeVoteStatus:managerId startProTxHash:startProTxHash count:count resolve:resolve reject:reject];
}

- (void)protocolVersionInfo:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl protocolVersionInfo:managerId resolve:resolve reject:reject];
}

// MARK: - Epochs and blocks

- (void)getEpochsInfo:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getEpochsInfo:managerId args:args resolve:resolve reject:reject];
}

- (void)getCurrentEpoch:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getCurrentEpoch:managerId resolve:resolve reject:reject];
}

- (void)getFinalizedEpochInfos:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getFinalizedEpochInfos:managerId args:args resolve:resolve reject:reject];
}

- (void)getEvonodesProposedEpochBlocksByIds:(NSString *)managerId epoch:(NSNumber *)epoch ids:(NSArray *)ids resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getEvonodesProposedEpochBlocksByIds:managerId epoch:epoch ids:ids resolve:resolve reject:reject];
}

- (void)getEvonodesProposedEpochBlocksByRange:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getEvonodesProposedEpochBlocksByRange:managerId args:args resolve:resolve reject:reject];
}

- (void)getBlocks:(NSString *)managerId startHeight:(NSString *)startHeight count:(NSNumber *)count resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getBlocks:managerId startHeight:startHeight count:count resolve:resolve reject:reject];
}

- (void)getOwnerTransactionsInBlock:(NSString *)managerId height:(NSString *)height ownerId:(NSString *)ownerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getOwnerTransactionsInBlock:managerId height:height ownerId:ownerId resolve:resolve reject:reject];
}

// MARK: - System

- (void)getStatus:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getStatus:managerId resolve:resolve reject:reject];
}

- (void)getTotalCreditsInPlatform:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getTotalCreditsInPlatform:managerId resolve:resolve reject:reject];
}

- (void)getCurrentQuorumsInfo:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getCurrentQuorumsInfo:managerId resolve:resolve reject:reject];
}

- (void)getPrefundedSpecializedBalance:(NSString *)managerId id:(NSString *)id resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getPrefundedSpecializedBalance:managerId id:id resolve:resolve reject:reject];
}

- (void)getRecentStateTransitionStatus:(NSString *)managerId transitionHash:(NSString *)transitionHash resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getRecentStateTransitionStatus:managerId transitionHash:transitionHash resolve:resolve reject:reject];
}

- (void)getStateTransitionStatusByHash:(NSString *)managerId transitionHash:(NSString *)transitionHash resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getStateTransitionStatusByHash:managerId transitionHash:transitionHash resolve:resolve reject:reject];
}

// MARK: - The SDK

- (void)getSdkStatus:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getSdkStatus:managerId resolve:resolve reject:reject];
}

- (void)quorumSource:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl quorumSource:managerId resolve:resolve reject:reject];
}

- (void)setQuorumMode:(NSString *)managerId mode:(NSString *)mode resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl setQuorumMode:managerId mode:mode resolve:resolve reject:reject];
}

- (void)sdkVersion:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl sdkVersion:resolve reject:reject];
}

- (void)hasShielded:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl hasShielded:resolve reject:reject];
}

// MARK: - Keychain and keystore

- (void)keychainService:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl keychainService:resolve reject:reject];
}

- (void)listKeychainItems:(NSString *)service resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl listKeychainItems:service resolve:resolve reject:reject];
}

- (void)listWalletStorageEntryNames:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl listWalletStorageEntryNames:managerId resolve:resolve reject:reject];
}

// MARK: - Local data

- (void)getDataStatistics:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getDataStatistics:managerId resolve:resolve reject:reject];
}

- (void)countDataCategory:(NSString *)managerId category:(NSString *)category resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl countDataCategory:managerId category:category resolve:resolve reject:reject];
}

- (void)clearDataCategory:(NSString *)managerId category:(NSString *)category resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl clearDataCategory:managerId category:category resolve:resolve reject:reject];
}

- (void)clearAllData:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl clearAllData:managerId resolve:resolve reject:reject];
}

- (void)storageCounts:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl storageCounts:managerId resolve:resolve reject:reject];
}

// MARK: - Wallets in memory

- (void)inMemorySummary:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl inMemorySummary:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)inMemoryIdentityIds:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl inMemoryIdentityIds:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)inMemoryWatchedIdentityIds:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl inMemoryWatchedIdentityIds:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)inMemoryIdentityStates:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl inMemoryIdentityStates:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)listWalletIdsAtomic:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl listWalletIdsAtomic:managerId resolve:resolve reject:reject];
}

- (void)platformAddressSyncConfigSnapshot:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl platformAddressSyncConfigSnapshot:managerId resolve:resolve reject:reject];
}

- (void)identitySyncConfigSnapshot:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl identitySyncConfigSnapshot:managerId resolve:resolve reject:reject];
}

- (void)coreWalletState:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl coreWalletState:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)identityWalletState:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl identityWalletState:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)platformAddressProviderState:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl platformAddressProviderState:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)trackedAssetLocksInMemory:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl trackedAssetLocksInMemory:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)instantSendLockTxids:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl instantSendLockTxids:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)identityManagerOutOfWalletIds:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl identityManagerOutOfWalletIds:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)identityManagerWalletIdentities:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl identityManagerWalletIdentities:managerId walletId:walletId resolve:resolve reject:reject];
}

// MARK: - Event subscriptions

- (void)subscribeToEvents:(NSString *)managerId
           subscriptionId:(NSString *)subscriptionId
                  filters:(NSArray *)filters
                  options:(NSDictionary *)options
                  resolve:(RCTPromiseResolveBlock)resolve
                   reject:(RCTPromiseRejectBlock)reject
{
  [_impl subscribeToEvents:managerId
            subscriptionId:subscriptionId
                   filters:filters
                   options:options
                   resolve:resolve
                    reject:reject];
}

- (void)acknowledgeSubscriptionEvent:(NSString *)subscriptionId
{
  [_impl acknowledgeSubscriptionEvent:subscriptionId];
}

- (void)cancelSubscription:(NSString *)subscriptionId
{
  [_impl cancelSubscription:subscriptionId];
}

@end
