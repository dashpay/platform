#import "DashSdkAddresses.h"

// The Swift half of the module, compiled in the same pod (module SwiftDashSDK).
#if __has_include(<SwiftDashSDK/SwiftDashSDK-Swift.h>)
#import <SwiftDashSDK/SwiftDashSDK-Swift.h>
#else
#import "SwiftDashSDK-Swift.h"
#endif

// As in DashSdk.mm: React Native does not check an argument's type against
// the spec, so every argument goes to Swift as `id`, unread, and is checked
// there before anything else runs.

@implementation DashSdkAddresses {
  DashSdkAddressesImpl *_impl;
}

RCT_EXPORT_MODULE(DashSdkAddresses)

+ (BOOL)requiresMainQueueSetup
{
  return NO;
}

- (instancetype)init
{
  if (self = [super init]) {
    _impl = [DashSdkAddressesImpl new];
  }
  return self;
}

- (std::shared_ptr<facebook::react::TurboModule>)getTurboModule:
    (const facebook::react::ObjCTurboModule::InitParams &)params
{
  return std::make_shared<facebook::react::NativeDashSdkAddressesSpecJSI>(params);
}

- (void)invalidate
{
  [_impl invalidate];
}

// MARK: - The wallet's Platform addresses

- (void)platformAddresses:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl platformAddresses:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)platformAddressBalances:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl platformAddressBalances:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)platformAddressTotalCredits:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl platformAddressTotalCredits:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)platformAddressMinAmounts:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl platformAddressMinAmounts:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)platformAddressBalanceHistory:(NSString *)managerId walletId:(NSString *)walletId includeCompacted:(NSNumber *)includeCompacted minProvedHeight:(NSString *)minProvedHeight resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl platformAddressBalanceHistory:managerId walletId:walletId includeCompacted:includeCompacted minProvedHeight:minProvedHeight resolve:resolve reject:reject];
}

// MARK: - Transfers between Platform addresses

- (void)transferPlatformCredits:(NSString *)managerId walletId:(NSString *)walletId accountIndex:(NSNumber *)accountIndex outputs:(NSArray *)outputs resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl transferPlatformCredits:managerId walletId:walletId accountIndex:accountIndex outputs:outputs resolve:resolve reject:reject];
}

- (void)transferPlatformCreditsToDestinations:(NSString *)managerId walletId:(NSString *)walletId accountIndex:(NSNumber *)accountIndex destinations:(NSArray *)destinations resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl transferPlatformCreditsToDestinations:managerId walletId:walletId accountIndex:accountIndex destinations:destinations resolve:resolve reject:reject];
}

// MARK: - Withdrawals to Core

- (void)defaultWithdrawalCoreFeePerByte:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl defaultWithdrawalCoreFeePerByte:resolve reject:reject];
}

- (void)withdrawalPayout:(NSString *)managerId amountCredits:(NSString *)amountCredits coreFeePerByte:(NSNumber *)coreFeePerByte resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl withdrawalPayout:managerId amountCredits:amountCredits coreFeePerByte:coreFeePerByte resolve:resolve reject:reject];
}

- (void)nextCoreReceiveAddress:(NSString *)managerId walletId:(NSString *)walletId accountIndex:(NSNumber *)accountIndex resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl nextCoreReceiveAddress:managerId walletId:walletId accountIndex:accountIndex resolve:resolve reject:reject];
}

- (void)preflightPlatformWithdrawal:(NSString *)managerId walletId:(NSString *)walletId accountIndex:(NSNumber *)accountIndex coreFeePerByte:(NSNumber *)coreFeePerByte resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl preflightPlatformWithdrawal:managerId walletId:walletId accountIndex:accountIndex coreFeePerByte:coreFeePerByte resolve:resolve reject:reject];
}

- (void)preflightPlatformWithdrawalAmount:(NSString *)managerId walletId:(NSString *)walletId accountIndex:(NSNumber *)accountIndex amount:(NSString *)amount coreFeePerByte:(NSNumber *)coreFeePerByte resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl preflightPlatformWithdrawalAmount:managerId walletId:walletId accountIndex:accountIndex amount:amount coreFeePerByte:coreFeePerByte resolve:resolve reject:reject];
}

- (void)preflightPlatformWithdrawalReason:(NSString *)managerId walletId:(NSString *)walletId accountIndex:(NSNumber *)accountIndex coreFeePerByte:(NSNumber *)coreFeePerByte resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl preflightPlatformWithdrawalReason:managerId walletId:walletId accountIndex:accountIndex coreFeePerByte:coreFeePerByte resolve:resolve reject:reject];
}

- (void)withdrawPlatformCredits:(NSString *)managerId walletId:(NSString *)walletId accountIndex:(NSNumber *)accountIndex coreAddress:(NSString *)coreAddress coreFeePerByte:(NSNumber *)coreFeePerByte resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl withdrawPlatformCredits:managerId walletId:walletId accountIndex:accountIndex coreAddress:coreAddress coreFeePerByte:coreFeePerByte resolve:resolve reject:reject];
}

- (void)withdrawPlatformCreditsAmount:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl withdrawPlatformCreditsAmount:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

// MARK: - Funding from a Core asset lock

- (void)fundPlatformAddressesFromAssetLock:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl fundPlatformAddressesFromAssetLock:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)fundPlatformAddressesFromAssetLockToDestinations:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl fundPlatformAddressesFromAssetLockToDestinations:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl fundPlatformAddressesFromAssetLockToDestinationsWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)resumeFundPlatformAddressesFromAssetLock:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl resumeFundPlatformAddressesFromAssetLock:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)resumeFundPlatformAddressesFromAssetLockToDestinations:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl resumeFundPlatformAddressesFromAssetLockToDestinations:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)resumeFundPlatformAddressesFromAssetLockToDestinationsWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl resumeFundPlatformAddressesFromAssetLockToDestinationsWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)walletAssetLocks:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl walletAssetLocks:managerId walletId:walletId resolve:resolve reject:reject];
}

// MARK: - Post-quantum (P2PQKH) addresses

- (void)postQuantumAddresses:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl postQuantumAddresses:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)postQuantumBalance:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl postQuantumBalance:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)postQuantumAddressesAwaitingStorage:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl postQuantumAddressesAwaitingStorage:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)postQuantumReceiveAddress:(NSString *)managerId walletId:(NSString *)walletId options:(NSDictionary *)options resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl postQuantumReceiveAddress:managerId walletId:walletId options:options resolve:resolve reject:reject];
}

- (void)postQuantumAddressesToDerive:(NSString *)managerId walletId:(NSString *)walletId options:(NSDictionary *)options resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl postQuantumAddressesToDerive:managerId walletId:walletId options:options resolve:resolve reject:reject];
}

- (void)derivePostQuantumAddresses:(NSString *)managerId walletId:(NSString *)walletId options:(NSDictionary *)options resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl derivePostQuantumAddresses:managerId walletId:walletId options:options resolve:resolve reject:reject];
}

- (void)refreshPostQuantumAddresses:(NSString *)managerId walletId:(NSString *)walletId addresses:(NSArray *)addresses resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl refreshPostQuantumAddresses:managerId walletId:walletId addresses:addresses resolve:resolve reject:reject];
}

- (void)discoverPostQuantumAddresses:(NSString *)managerId walletId:(NSString *)walletId options:(NSDictionary *)options searchId:(NSString *)searchId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl discoverPostQuantumAddresses:managerId walletId:walletId options:options searchId:searchId resolve:resolve reject:reject];
}

- (void)stopPostQuantumDiscovery:(NSString *)searchId
{
  [_impl stopPostQuantumDiscovery:searchId];
}

// MARK: - Address queries

- (void)platformAddressStorageBytes:(NSString *)bech32m resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl platformAddressStorageBytes:bech32m resolve:resolve reject:reject];
}

- (void)getAddressInfo:(NSString *)managerId address:(NSString *)address resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getAddressInfo:managerId address:address resolve:resolve reject:reject];
}

- (void)getAddressInfos:(NSString *)managerId addresses:(NSArray *)addresses resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getAddressInfos:managerId addresses:addresses resolve:resolve reject:reject];
}

- (void)getAddressPublicKeys:(NSString *)managerId addresses:(NSArray *)addresses resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getAddressPublicKeys:managerId addresses:addresses resolve:resolve reject:reject];
}

// MARK: - Address sync queries

- (void)getAddressTrunkState:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getAddressTrunkState:managerId resolve:resolve reject:reject];
}

- (void)getAddressBranchState:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getAddressBranchState:managerId args:args resolve:resolve reject:reject];
}

- (void)addressBranchQueryDepth:(NSString *)managerId estimatedCount:(NSString *)estimatedCount resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl addressBranchQueryDepth:managerId estimatedCount:estimatedCount resolve:resolve reject:reject];
}

- (void)getRecentAddressBalanceChanges:(NSString *)managerId startHeight:(NSString *)startHeight resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getRecentAddressBalanceChanges:managerId startHeight:startHeight resolve:resolve reject:reject];
}

- (void)getCompactedAddressBalanceChanges:(NSString *)managerId startBlockHeight:(NSString *)startBlockHeight resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getCompactedAddressBalanceChanges:managerId startBlockHeight:startBlockHeight resolve:resolve reject:reject];
}

@end
