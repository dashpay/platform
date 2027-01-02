#import "DashSdkIdentities.h"

// The Swift half of the module, compiled in the same pod (module SwiftDashSDK).
#if __has_include(<SwiftDashSDK/SwiftDashSDK-Swift.h>)
#import <SwiftDashSDK/SwiftDashSDK-Swift.h>
#else
#import "SwiftDashSDK-Swift.h"
#endif

// As in DashSdk.mm: React Native does not check an argument's type against
// the spec, so every argument goes to Swift as `id`, unread, and is checked
// there before anything else runs.

@implementation DashSdkIdentities {
  DashSdkIdentitiesImpl *_impl;
}

RCT_EXPORT_MODULE(DashSdkIdentities)

+ (BOOL)requiresMainQueueSetup
{
  return NO;
}

- (instancetype)init
{
  if (self = [super init]) {
    _impl = [DashSdkIdentitiesImpl new];
  }
  return self;
}

- (std::shared_ptr<facebook::react::TurboModule>)getTurboModule:
    (const facebook::react::ObjCTurboModule::InitParams &)params
{
  return std::make_shared<facebook::react::NativeDashSdkIdentitiesSpecJSI>(params);
}

- (void)invalidate
{
  [_impl invalidate];
}

// MARK: - Registration

- (void)newIdentityTakesClassicalDashPayKeys:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl newIdentityTakesClassicalDashPayKeys:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)newIdentityFundingMinimumCredits:(NSString *)managerId walletId:(NSString *)walletId includeDashPayKeys:(NSNumber *)includeDashPayKeys resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl newIdentityFundingMinimumCredits:managerId walletId:walletId includeDashPayKeys:includeDashPayKeys resolve:resolve reject:reject];
}

- (void)provisionNewIdentity:(NSString *)managerId walletId:(NSString *)walletId options:(NSDictionary *)options resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl provisionNewIdentity:managerId walletId:walletId options:options resolve:resolve reject:reject];
}

- (void)releaseProvisionedIdentitySlot:(NSString *)managerId walletId:(NSString *)walletId identityIndex:(NSNumber *)identityIndex resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl releaseProvisionedIdentitySlot:managerId walletId:walletId identityIndex:identityIndex resolve:resolve reject:reject];
}

- (void)prepareNewIdentityKeys:(NSString *)managerId walletId:(NSString *)walletId identityIndex:(NSNumber *)identityIndex resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl prepareNewIdentityKeys:managerId walletId:walletId identityIndex:identityIndex resolve:resolve reject:reject];
}

- (void)deriveAndStoreIdentityKey:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl deriveAndStoreIdentityKey:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)registerIdentityWithFunding:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl registerIdentityWithFunding:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)registerIdentityWithFundingWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl registerIdentityWithFundingWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)registerIdentityFromAddresses:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl registerIdentityFromAddresses:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)registerIdentityFromAddressesWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl registerIdentityFromAddressesWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)trackedAssetLocks:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl trackedAssetLocks:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)unfinishedAssetLocks:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl unfinishedAssetLocks:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)refreshUnfinishedAssetLocks:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl refreshUnfinishedAssetLocks:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)acknowledgeUnfinishedAssetLock:(NSString *)managerId walletId:(NSString *)walletId outPoint:(NSDictionary *)outPoint resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl acknowledgeUnfinishedAssetLock:managerId walletId:walletId outPoint:outPoint resolve:resolve reject:reject];
}

- (void)resumeIdentityWithAssetLock:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl resumeIdentityWithAssetLock:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)resumeIdentityWithAssetLockWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl resumeIdentityWithAssetLockWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

// MARK: - Identities on the device

- (void)storedIdentities:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl storedIdentities:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)storedIdentityKeys:(NSString *)managerId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl storedIdentityKeys:managerId identityId:identityId resolve:resolve reject:reject];
}

- (void)refreshIdentity:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl refreshIdentity:managerId walletId:walletId identityId:identityId resolve:resolve reject:reject];
}

- (void)fetchIdentity:(NSString *)managerId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl fetchIdentity:managerId identityId:identityId resolve:resolve reject:reject];
}

- (void)previewIdentityRegistrationKeys:(NSString *)managerId walletId:(NSString *)walletId options:(NSDictionary *)options resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl previewIdentityRegistrationKeys:managerId walletId:walletId options:options resolve:resolve reject:reject];
}

- (void)removeIdentityFromDevice:(NSString *)managerId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl removeIdentityFromDevice:managerId identityId:identityId resolve:resolve reject:reject];
}

// MARK: - Credits

- (void)topUpIdentityFromAddresses:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId inputs:(NSArray *)inputs resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl topUpIdentityFromAddresses:managerId walletId:walletId identityId:identityId inputs:inputs resolve:resolve reject:reject];
}

- (void)topUpIdentityFromAddressesWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId inputs:(NSArray *)inputs resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl topUpIdentityFromAddressesWithWaitResult:managerId walletId:walletId identityId:identityId inputs:inputs resolve:resolve reject:reject];
}

- (void)topUpIdentityFromAccountAddresses:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl topUpIdentityFromAccountAddresses:managerId walletId:walletId identityId:identityId args:args resolve:resolve reject:reject];
}

- (void)topUpIdentityFromAccountAddressesWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl topUpIdentityFromAccountAddressesWithWaitResult:managerId walletId:walletId identityId:identityId args:args resolve:resolve reject:reject];
}

- (void)topUpIdentityFromCore:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl topUpIdentityFromCore:managerId walletId:walletId identityId:identityId args:args resolve:resolve reject:reject];
}

- (void)topUpIdentityFromCoreWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl topUpIdentityFromCoreWithWaitResult:managerId walletId:walletId identityId:identityId args:args resolve:resolve reject:reject];
}

- (void)resumeTopUpWithAssetLock:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId outPoint:(NSDictionary *)outPoint resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl resumeTopUpWithAssetLock:managerId walletId:walletId identityId:identityId outPoint:outPoint resolve:resolve reject:reject];
}

- (void)resumeTopUpWithAssetLockWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId outPoint:(NSDictionary *)outPoint resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl resumeTopUpWithAssetLockWithWaitResult:managerId walletId:walletId identityId:identityId outPoint:outPoint resolve:resolve reject:reject];
}

- (void)resumeTopUpToRecordedRecipient:(NSString *)managerId walletId:(NSString *)walletId outPoint:(NSDictionary *)outPoint resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl resumeTopUpToRecordedRecipient:managerId walletId:walletId outPoint:outPoint resolve:resolve reject:reject];
}

- (void)resumeTopUpToRecordedRecipientWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId outPoint:(NSDictionary *)outPoint resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl resumeTopUpToRecordedRecipientWithWaitResult:managerId walletId:walletId outPoint:outPoint resolve:resolve reject:reject];
}

- (void)assignTopUpRecipient:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl assignTopUpRecipient:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)transferCredits:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl transferCredits:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)transferCreditsWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl transferCreditsWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)transferCreditsToAddresses:(NSString *)managerId walletId:(NSString *)walletId fromIdentityId:(NSString *)fromIdentityId destinations:(NSArray *)destinations resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl transferCreditsToAddresses:managerId walletId:walletId fromIdentityId:fromIdentityId destinations:destinations resolve:resolve reject:reject];
}

- (void)transferCreditsToAddressesWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId fromIdentityId:(NSString *)fromIdentityId destinations:(NSArray *)destinations resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl transferCreditsToAddressesWithWaitResult:managerId walletId:walletId fromIdentityId:fromIdentityId destinations:destinations resolve:resolve reject:reject];
}

- (void)withdrawCredits:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl withdrawCredits:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)withdrawCreditsWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl withdrawCreditsWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)identityWithdrawals:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl identityWithdrawals:managerId walletId:walletId identityId:identityId resolve:resolve reject:reject];
}

// MARK: - Keys

- (void)identityNeedsClassicalDashPayKeys:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl identityNeedsClassicalDashPayKeys:managerId walletId:walletId identityId:identityId resolve:resolve reject:reject];
}

- (void)prepareClassicalDashPayKeys:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl prepareClassicalDashPayKeys:managerId walletId:walletId identityId:identityId resolve:resolve reject:reject];
}

- (void)identityNeedsKeyExchangeKeys:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl identityNeedsKeyExchangeKeys:managerId walletId:walletId identityId:identityId resolve:resolve reject:reject];
}

- (void)prepareKeyExchangeKeys:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl prepareKeyExchangeKeys:managerId walletId:walletId identityId:identityId resolve:resolve reject:reject];
}

- (void)updateIdentity:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl updateIdentity:managerId walletId:walletId identityId:identityId args:args resolve:resolve reject:reject];
}

- (void)updateIdentityWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl updateIdentityWithWaitResult:managerId walletId:walletId identityId:identityId args:args resolve:resolve reject:reject];
}

- (void)previewIdentityKeyLimitsUpdate:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl previewIdentityKeyLimitsUpdate:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)updateIdentityKeyLimitsAsReviewed:(NSString *)managerId walletId:(NSString *)walletId preview:(NSDictionary *)preview resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl updateIdentityKeyLimitsAsReviewed:managerId walletId:walletId preview:preview resolve:resolve reject:reject];
}

- (void)updateIdentityKeyLimitsAsReviewedWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId preview:(NSDictionary *)preview resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl updateIdentityKeyLimitsAsReviewedWithWaitResult:managerId walletId:walletId preview:preview resolve:resolve reject:reject];
}

- (void)fetchKeysRemainingBudgets:(NSString *)managerId identityId:(NSString *)identityId keyIds:(NSArray *)keyIds resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl fetchKeysRemainingBudgets:managerId identityId:identityId keyIds:keyIds resolve:resolve reject:reject];
}

- (void)hasIdentityPrivateKey:(NSString *)managerId publicKey:(NSString *)publicKey resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl hasIdentityPrivateKey:managerId publicKey:publicKey resolve:resolve reject:reject];
}

- (void)revealIdentityPrivateKey:(NSString *)managerId publicKey:(NSString *)publicKey resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl revealIdentityPrivateKey:managerId publicKey:publicKey resolve:resolve reject:reject];
}

// MARK: - Identity queries

- (void)getIdentityKeys:(NSString *)managerId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getIdentityKeys:managerId identityId:identityId resolve:resolve reject:reject];
}

- (void)getIdentitiesContractKeys:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getIdentitiesContractKeys:managerId args:args resolve:resolve reject:reject];
}

- (void)getIdentityNonce:(NSString *)managerId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getIdentityNonce:managerId identityId:identityId resolve:resolve reject:reject];
}

- (void)getIdentityContractNonce:(NSString *)managerId identityId:(NSString *)identityId contractId:(NSString *)contractId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getIdentityContractNonce:managerId identityId:identityId contractId:contractId resolve:resolve reject:reject];
}

- (void)getIdentityBalance:(NSString *)managerId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getIdentityBalance:managerId identityId:identityId resolve:resolve reject:reject];
}

- (void)getIdentitiesBalances:(NSString *)managerId identityIds:(NSArray *)identityIds resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getIdentitiesBalances:managerId identityIds:identityIds resolve:resolve reject:reject];
}

- (void)getIdentityBalanceAndRevision:(NSString *)managerId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getIdentityBalanceAndRevision:managerId identityId:identityId resolve:resolve reject:reject];
}

- (void)getIdentityByPublicKeyHash:(NSString *)managerId publicKeyHash:(NSString *)publicKeyHash resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getIdentityByPublicKeyHash:managerId publicKeyHash:publicKeyHash resolve:resolve reject:reject];
}

- (void)getIdentitiesByNonUniquePublicKeyHash:(NSString *)managerId publicKeyHash:(NSString *)publicKeyHash startAfter:(NSString * _Nullable)startAfter resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getIdentitiesByNonUniquePublicKeyHash:managerId publicKeyHash:publicKeyHash startAfter:startAfter resolve:resolve reject:reject];
}

@end
