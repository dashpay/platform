#import "DashSdkSync.h"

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

@implementation DashSdkSync {
  DashSdkSyncImpl *_impl;
  /// Every use of the emitter callback goes through it, so no event reaches
  /// the callback before it is set or once `invalidate` has returned.
  DashSdkEmitGate *_events;
}

RCT_EXPORT_MODULE(DashSdkSync)

+ (BOOL)requiresMainQueueSetup
{
  return NO;
}

- (instancetype)init
{
  if (self = [super init]) {
    _events = [DashSdkEmitGate new];
    __weak DashSdkSync *weakSelf = self;
    _impl = [[DashSdkSyncImpl alloc] initWithEmit:^(NSDictionary *event) {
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

/// Emits one `NativeSyncEvent` through the gate (see DashSdkEmitGate.h).
- (void)emitEvent:(NSDictionary *)event
{
  [_events emit:^{
    [self emitOnEvent:event];
  }];
}

- (std::shared_ptr<facebook::react::TurboModule>)getTurboModule:
    (const facebook::react::ObjCTurboModule::InitParams &)params
{
  return std::make_shared<facebook::react::NativeDashSdkSyncSpecJSI>(params);
}

- (void)invalidate
{
  [_events close];
  [_impl invalidate];
}

// MARK: - Core SPV

- (void)startSpv:(NSString *)managerId
          config:(NSDictionary *)config
         resolve:(RCTPromiseResolveBlock)resolve
          reject:(RCTPromiseRejectBlock)reject
{
  [_impl startSpv:managerId config:config resolve:resolve reject:reject];
}

- (void)stopSpv:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl stopSpv:managerId resolve:resolve reject:reject];
}

- (void)isSpvRunning:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl isSpvRunning:managerId resolve:resolve reject:reject];
}

- (void)spvSyncProgress:(NSString *)managerId
                resolve:(RCTPromiseResolveBlock)resolve
                 reject:(RCTPromiseRejectBlock)reject
{
  [_impl spvSyncProgress:managerId resolve:resolve reject:reject];
}

- (void)spvTipUnixSeconds:(NSString *)managerId
                  resolve:(RCTPromiseResolveBlock)resolve
                   reject:(RCTPromiseRejectBlock)reject
{
  [_impl spvTipUnixSeconds:managerId resolve:resolve reject:reject];
}

- (void)clearSpvStorage:(NSString *)managerId
                resolve:(RCTPromiseResolveBlock)resolve
                 reject:(RCTPromiseRejectBlock)reject
{
  [_impl clearSpvStorage:managerId resolve:resolve reject:reject];
}

- (void)rescanSpvFilters:(NSString *)managerId
                walletId:(NSString *)walletId
              fromHeight:(NSNumber *)fromHeight
                 resolve:(RCTPromiseResolveBlock)resolve
                  reject:(RCTPromiseRejectBlock)reject
{
  [_impl rescanSpvFilters:managerId walletId:walletId fromHeight:fromHeight resolve:resolve reject:reject];
}

- (void)resyncWallet:(NSString *)managerId
            walletId:(NSString *)walletId
             resolve:(RCTPromiseResolveBlock)resolve
              reject:(RCTPromiseRejectBlock)reject
{
  [_impl resyncWallet:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)addressBanInfo:(NSString *)managerId
               resolve:(RCTPromiseResolveBlock)resolve
                reject:(RCTPromiseRejectBlock)reject
{
  [_impl addressBanInfo:managerId resolve:resolve reject:reject];
}

// MARK: - Platform address sync

- (void)startPlatformAddressSync:(NSString *)managerId
                         resolve:(RCTPromiseResolveBlock)resolve
                          reject:(RCTPromiseRejectBlock)reject
{
  [_impl startPlatformAddressSync:managerId resolve:resolve reject:reject];
}

- (void)stopPlatformAddressSync:(NSString *)managerId
                        resolve:(RCTPromiseResolveBlock)resolve
                         reject:(RCTPromiseRejectBlock)reject
{
  [_impl stopPlatformAddressSync:managerId resolve:resolve reject:reject];
}

- (void)isPlatformAddressSyncRunning:(NSString *)managerId
                             resolve:(RCTPromiseResolveBlock)resolve
                              reject:(RCTPromiseRejectBlock)reject
{
  [_impl isPlatformAddressSyncRunning:managerId resolve:resolve reject:reject];
}

- (void)isPlatformAddressSyncing:(NSString *)managerId
                         resolve:(RCTPromiseResolveBlock)resolve
                          reject:(RCTPromiseRejectBlock)reject
{
  [_impl isPlatformAddressSyncing:managerId resolve:resolve reject:reject];
}

- (void)syncPlatformAddressNow:(NSString *)managerId
                       resolve:(RCTPromiseResolveBlock)resolve
                        reject:(RCTPromiseRejectBlock)reject
{
  [_impl syncPlatformAddressNow:managerId resolve:resolve reject:reject];
}

- (void)resetPlatformAddressSyncState:(NSString *)managerId
                              resolve:(RCTPromiseResolveBlock)resolve
                               reject:(RCTPromiseRejectBlock)reject
{
  [_impl resetPlatformAddressSyncState:managerId resolve:resolve reject:reject];
}

- (void)lastPlatformAddressSyncUnixSeconds:(NSString *)managerId
                                   resolve:(RCTPromiseResolveBlock)resolve
                                    reject:(RCTPromiseRejectBlock)reject
{
  [_impl lastPlatformAddressSyncUnixSeconds:managerId resolve:resolve reject:reject];
}

- (void)lastPlatformAddressSyncEvent:(NSString *)managerId
                             resolve:(RCTPromiseResolveBlock)resolve
                              reject:(RCTPromiseRejectBlock)reject
{
  [_impl lastPlatformAddressSyncEvent:managerId resolve:resolve reject:reject];
}

// MARK: - State transition watch

- (void)isStateTransitionWatchRunning:(NSString *)managerId
                              resolve:(RCTPromiseResolveBlock)resolve
                               reject:(RCTPromiseRejectBlock)reject
{
  [_impl isStateTransitionWatchRunning:managerId resolve:resolve reject:reject];
}

- (void)isStateTransitionWatchStreaming:(NSString *)managerId
                                resolve:(RCTPromiseResolveBlock)resolve
                                 reject:(RCTPromiseRejectBlock)reject
{
  [_impl isStateTransitionWatchStreaming:managerId resolve:resolve reject:reject];
}

- (void)setStreamPlatformAddresses:(NSString *)managerId
                           enabled:(NSNumber *)enabled
                           resolve:(RCTPromiseResolveBlock)resolve
                            reject:(RCTPromiseRejectBlock)reject
{
  [_impl setStreamPlatformAddresses:managerId enabled:enabled resolve:resolve reject:reject];
}

- (void)streamsPlatformAddresses:(NSString *)managerId
                         resolve:(RCTPromiseResolveBlock)resolve
                          reject:(RCTPromiseRejectBlock)reject
{
  [_impl streamsPlatformAddresses:managerId resolve:resolve reject:reject];
}

// MARK: - DashPay sync status

- (void)isDashPaySyncRunning:(NSString *)managerId
                     resolve:(RCTPromiseResolveBlock)resolve
                      reject:(RCTPromiseRejectBlock)reject
{
  [_impl isDashPaySyncRunning:managerId resolve:resolve reject:reject];
}

- (void)isDashPaySyncing:(NSString *)managerId
                 resolve:(RCTPromiseResolveBlock)resolve
                  reject:(RCTPromiseRejectBlock)reject
{
  [_impl isDashPaySyncing:managerId resolve:resolve reject:reject];
}

- (void)dashPayLastSyncUnixSeconds:(NSString *)managerId
                           resolve:(RCTPromiseResolveBlock)resolve
                            reject:(RCTPromiseRejectBlock)reject
{
  [_impl dashPayLastSyncUnixSeconds:managerId resolve:resolve reject:reject];
}

// MARK: - Shielded sync status

- (void)isShieldedSyncRunning:(NSString *)managerId
                      resolve:(RCTPromiseResolveBlock)resolve
                       reject:(RCTPromiseRejectBlock)reject
{
  [_impl isShieldedSyncRunning:managerId resolve:resolve reject:reject];
}

- (void)isShieldedSyncing:(NSString *)managerId
                  resolve:(RCTPromiseResolveBlock)resolve
                   reject:(RCTPromiseRejectBlock)reject
{
  [_impl isShieldedSyncing:managerId resolve:resolve reject:reject];
}

- (void)lastShieldedSyncUnixSeconds:(NSString *)managerId
                            resolve:(RCTPromiseResolveBlock)resolve
                             reject:(RCTPromiseRejectBlock)reject
{
  [_impl lastShieldedSyncUnixSeconds:managerId resolve:resolve reject:reject];
}

// MARK: - Masternodes

- (void)masternodes:(NSString *)managerId
           walletId:(NSString *)walletId
            resolve:(RCTPromiseResolveBlock)resolve
             reject:(RCTPromiseRejectBlock)reject
{
  [_impl masternodes:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)masternodeWithdrawalKeys:(NSString *)managerId
                        walletId:(NSString *)walletId
                       proTxHash:(NSString *)proTxHash
               ownerKeyIndexHint:(NSNumber *)ownerKeyIndexHint
                         resolve:(RCTPromiseResolveBlock)resolve
                          reject:(RCTPromiseRejectBlock)reject
{
  [_impl masternodeWithdrawalKeys:managerId walletId:walletId proTxHash:proTxHash ownerKeyIndexHint:ownerKeyIndexHint resolve:resolve reject:reject];
}

- (void)masternodeWithdraw:(NSString *)managerId
                  walletId:(NSString *)walletId
                 proTxHash:(NSString *)proTxHash
                      args:(NSDictionary *)args
                   resolve:(RCTPromiseResolveBlock)resolve
                    reject:(RCTPromiseRejectBlock)reject
{
  [_impl masternodeWithdraw:managerId walletId:walletId proTxHash:proTxHash args:args resolve:resolve reject:reject];
}

- (void)masternodeWithdrawWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId proTxHash:(NSString *)proTxHash args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl masternodeWithdrawWithWaitResult:managerId walletId:walletId proTxHash:proTxHash args:args resolve:resolve reject:reject];
}

- (void)masternodeProTxHashes:(NSString *)managerId
                  votingKeyId:(NSString *)votingKeyId
                      resolve:(RCTPromiseResolveBlock)resolve
                       reject:(RCTPromiseRejectBlock)reject
{
  [_impl masternodeProTxHashes:managerId votingKeyId:votingKeyId resolve:resolve reject:reject];
}

// MARK: - Tracked masternodes

- (void)trackedMasternodesAreDurable:(NSString *)managerId
                             resolve:(RCTPromiseResolveBlock)resolve
                              reject:(RCTPromiseRejectBlock)reject
{
  [_impl trackedMasternodesAreDurable:managerId resolve:resolve reject:reject];
}

- (void)locateMasternode:(NSString *)managerId
                   query:(NSString *)query
          searchPlatform:(NSNumber *)searchPlatform
                 resolve:(RCTPromiseResolveBlock)resolve
                  reject:(RCTPromiseRejectBlock)reject
{
  [_impl locateMasternode:managerId query:query searchPlatform:searchPlatform resolve:resolve reject:reject];
}

- (void)trackMasternode:(NSString *)managerId
              proTxHash:(NSString *)proTxHash
                  label:(NSString *_Nullable)label
                resolve:(RCTPromiseResolveBlock)resolve
                 reject:(RCTPromiseRejectBlock)reject
{
  [_impl trackMasternode:managerId proTxHash:proTxHash label:label resolve:resolve reject:reject];
}

- (void)untrackMasternode:(NSString *)managerId
                proTxHash:(NSString *)proTxHash
                  resolve:(RCTPromiseResolveBlock)resolve
                   reject:(RCTPromiseRejectBlock)reject
{
  [_impl untrackMasternode:managerId proTxHash:proTxHash resolve:resolve reject:reject];
}

- (void)setTrackedMasternodeLabel:(NSString *)managerId
                        proTxHash:(NSString *)proTxHash
                            label:(NSString *_Nullable)label
                          resolve:(RCTPromiseResolveBlock)resolve
                           reject:(RCTPromiseRejectBlock)reject
{
  [_impl setTrackedMasternodeLabel:managerId proTxHash:proTxHash label:label resolve:resolve reject:reject];
}

- (void)trackedMasternodes:(NSString *)managerId
                   resolve:(RCTPromiseResolveBlock)resolve
                    reject:(RCTPromiseRejectBlock)reject
{
  [_impl trackedMasternodes:managerId resolve:resolve reject:reject];
}

- (void)refreshTrackedMasternode:(NSString *)managerId
                       proTxHash:(NSString *)proTxHash
                         resolve:(RCTPromiseResolveBlock)resolve
                          reject:(RCTPromiseRejectBlock)reject
{
  [_impl refreshTrackedMasternode:managerId proTxHash:proTxHash resolve:resolve reject:reject];
}

- (void)verifyMasternodeKey:(NSString *)managerId
                  proTxHash:(NSString *)proTxHash
                       role:(NSString *)role
                        key:(NSString *)key
                    resolve:(RCTPromiseResolveBlock)resolve
                     reject:(RCTPromiseRejectBlock)reject
{
  [_impl verifyMasternodeKey:managerId proTxHash:proTxHash role:role key:key resolve:resolve reject:reject];
}

- (void)trackedMasternodeWithdraw:(NSString *)managerId
                             args:(NSDictionary *)args
                          resolve:(RCTPromiseResolveBlock)resolve
                           reject:(RCTPromiseRejectBlock)reject
{
  [_impl trackedMasternodeWithdraw:managerId args:args resolve:resolve reject:reject];
}

- (void)trackedMasternodeWithdrawWithWaitResult:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl trackedMasternodeWithdrawWithWaitResult:managerId args:args resolve:resolve reject:reject];
}

- (void)masternodeCapabilities:(NSArray *)roles
                       resolve:(RCTPromiseResolveBlock)resolve
                        reject:(RCTPromiseRejectBlock)reject
{
  [_impl masternodeCapabilities:roles resolve:resolve reject:reject];
}

@end
