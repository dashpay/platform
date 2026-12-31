#import "DashSdkTokens.h"

// The Swift half of the module, compiled in the same pod (module SwiftDashSDK).
#if __has_include(<SwiftDashSDK/SwiftDashSDK-Swift.h>)
#import <SwiftDashSDK/SwiftDashSDK-Swift.h>
#else
#import "SwiftDashSDK-Swift.h"
#endif

// As in DashSdk.mm: React Native does not check an argument's type against
// the spec, so every argument goes to Swift as `id`, unread, and is checked
// there before anything else runs.

@implementation DashSdkTokens {
  DashSdkTokensImpl *_impl;
}

RCT_EXPORT_MODULE(DashSdkTokens)

+ (BOOL)requiresMainQueueSetup
{
  return NO;
}

- (instancetype)init
{
  if (self = [super init]) {
    _impl = [DashSdkTokensImpl new];
  }
  return self;
}

- (std::shared_ptr<facebook::react::TurboModule>)getTurboModule:
    (const facebook::react::ObjCTurboModule::InitParams &)params
{
  return std::make_shared<facebook::react::NativeDashSdkTokensSpecJSI>(params);
}

- (void)invalidate
{
  [_impl invalidate];
}

// MARK: - Identity token sync

- (void)startIdentityTokenSync:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl startIdentityTokenSync:managerId resolve:resolve reject:reject];
}

- (void)stopIdentityTokenSync:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl stopIdentityTokenSync:managerId resolve:resolve reject:reject];
}

- (void)isIdentityTokenSyncRunning:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl isIdentityTokenSyncRunning:managerId resolve:resolve reject:reject];
}

- (void)isIdentityTokenSyncing:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl isIdentityTokenSyncing:managerId resolve:resolve reject:reject];
}

- (void)setIdentityTokenSyncInterval:(NSString *)managerId seconds:(NSString *)seconds resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl setIdentityTokenSyncInterval:managerId seconds:seconds resolve:resolve reject:reject];
}

- (void)lastIdentityTokenSyncUnixSeconds:(NSString *)managerId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl lastIdentityTokenSyncUnixSeconds:managerId identityId:identityId resolve:resolve reject:reject];
}

- (void)syncIdentityTokensNow:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl syncIdentityTokensNow:managerId resolve:resolve reject:reject];
}

- (void)registerIdentityForTokenSync:(NSString *)managerId identityId:(NSString *)identityId tokenIds:(NSArray *)tokenIds resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl registerIdentityForTokenSync:managerId identityId:identityId tokenIds:tokenIds resolve:resolve reject:reject];
}

- (void)unregisterIdentityForTokenSync:(NSString *)managerId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl unregisterIdentityForTokenSync:managerId identityId:identityId resolve:resolve reject:reject];
}

- (void)updateWatchedTokensForTokenSync:(NSString *)managerId identityId:(NSString *)identityId tokenIds:(NSArray *)tokenIds resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl updateWatchedTokensForTokenSync:managerId identityId:identityId tokenIds:tokenIds resolve:resolve reject:reject];
}

- (void)identityTokenSyncState:(NSString *)managerId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl identityTokenSyncState:managerId identityId:identityId resolve:resolve reject:reject];
}

- (void)allIdentityTokenSyncRows:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl allIdentityTokenSyncRows:managerId resolve:resolve reject:reject];
}

// MARK: - Stored rows

- (void)storedTokens:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl storedTokens:managerId resolve:resolve reject:reject];
}

- (void)storedTokenBalances:(NSString *)managerId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl storedTokenBalances:managerId identityId:identityId resolve:resolve reject:reject];
}

- (void)storedTokenHistoryEvents:(NSString *)managerId tokenRowId:(NSString *)tokenRowId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl storedTokenHistoryEvents:managerId tokenRowId:tokenRowId resolve:resolve reject:reject];
}

// MARK: - Token ids

- (void)calculateTokenId:(NSString *)managerId contractId:(NSString *)contractId position:(NSNumber *)position resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl calculateTokenId:managerId contractId:contractId position:position resolve:resolve reject:reject];
}

// MARK: - Token actions

- (void)tokenTransfer:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenTransfer:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenTransferWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenTransferWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenMint:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenMint:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenMintWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenMintWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenBurn:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenBurn:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenBurnWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenBurnWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenFreeze:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenFreeze:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenFreezeWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenFreezeWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenUnfreeze:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenUnfreeze:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenUnfreezeWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenUnfreezeWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenDestroyFrozenFunds:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenDestroyFrozenFunds:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenDestroyFrozenFundsWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenDestroyFrozenFundsWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenPause:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenPause:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenPauseWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenPauseWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenResume:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenResume:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenResumeWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenResumeWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenClaim:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenClaim:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenClaimWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenClaimWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenSetPrice:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenSetPrice:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenSetPriceWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenSetPriceWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenSetPriceTiers:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenSetPriceTiers:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenSetPriceTiersWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenSetPriceTiersWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenPurchase:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenPurchase:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenPurchaseWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenPurchaseWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenUpdateConfig:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenUpdateConfig:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenUpdateConfigWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenUpdateConfigWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenCoSignConfigUpdate:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenCoSignConfigUpdate:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenCoSignConfigUpdateWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenCoSignConfigUpdateWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)persistProvenTokenBalances:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl persistProvenTokenBalances:managerId args:args resolve:resolve reject:reject];
}

// MARK: - Group actions

- (void)tokenPendingGroupActions:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenPendingGroupActions:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenGroupActionSigners:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenGroupActionSigners:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

// MARK: - Token history

- (void)tokenHistory:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenHistory:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenHistoryByIdentity:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenHistoryByIdentity:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenEmergencyActionHistory:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenEmergencyActionHistory:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenConfigUpdateHistory:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenConfigUpdateHistory:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)tokenHistoryKindIndexes:(NSString *)kind resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl tokenHistoryKindIndexes:kind resolve:resolve reject:reject];
}

// MARK: - Token and group queries

- (void)getIdentityTokenBalances:(NSString *)managerId identityId:(NSString *)identityId tokenIds:(NSArray *)tokenIds resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getIdentityTokenBalances:managerId identityId:identityId tokenIds:tokenIds resolve:resolve reject:reject];
}

- (void)getIdentitiesTokenBalances:(NSString *)managerId identityIds:(NSArray *)identityIds tokenId:(NSString *)tokenId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getIdentitiesTokenBalances:managerId identityIds:identityIds tokenId:tokenId resolve:resolve reject:reject];
}

- (void)getIdentityTokenInfos:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getIdentityTokenInfos:managerId args:args resolve:resolve reject:reject];
}

- (void)getIdentitiesTokenInfos:(NSString *)managerId identityIds:(NSArray *)identityIds tokenId:(NSString *)tokenId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getIdentitiesTokenInfos:managerId identityIds:identityIds tokenId:tokenId resolve:resolve reject:reject];
}

- (void)getTokenStatuses:(NSString *)managerId tokenIds:(NSArray *)tokenIds resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getTokenStatuses:managerId tokenIds:tokenIds resolve:resolve reject:reject];
}

- (void)getTokenDirectPurchasePrices:(NSString *)managerId tokenIds:(NSArray *)tokenIds resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getTokenDirectPurchasePrices:managerId tokenIds:tokenIds resolve:resolve reject:reject];
}

- (void)getTokenPerpetualDistributionLastClaim:(NSString *)managerId identityId:(NSString *)identityId tokenId:(NSString *)tokenId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getTokenPerpetualDistributionLastClaim:managerId identityId:identityId tokenId:tokenId resolve:resolve reject:reject];
}

- (void)getTokenTotalSupply:(NSString *)managerId tokenId:(NSString *)tokenId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getTokenTotalSupply:managerId tokenId:tokenId resolve:resolve reject:reject];
}

- (void)getTokenPreProgrammedDistributions:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getTokenPreProgrammedDistributions:managerId args:args resolve:resolve reject:reject];
}

- (void)getGroupInfo:(NSString *)managerId contractId:(NSString *)contractId groupContractPosition:(NSNumber *)groupContractPosition resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getGroupInfo:managerId contractId:contractId groupContractPosition:groupContractPosition resolve:resolve reject:reject];
}

- (void)getGroupInfos:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getGroupInfos:managerId args:args resolve:resolve reject:reject];
}

- (void)getGroupActions:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getGroupActions:managerId args:args resolve:resolve reject:reject];
}

- (void)getGroupActionSigners:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getGroupActionSigners:managerId args:args resolve:resolve reject:reject];
}

- (void)getContractGroupInfo:(NSString *)managerId contractGroupId:(NSString *)contractGroupId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getContractGroupInfo:managerId contractGroupId:contractGroupId resolve:resolve reject:reject];
}

// MARK: - Batch transactions

- (void)executeBatch:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl executeBatch:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)listPendingBatches:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl listPendingBatches:managerId walletId:walletId identityId:identityId resolve:resolve reject:reject];
}

- (void)resolvePendingBatch:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId intentId:(NSString *)intentId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl resolvePendingBatch:managerId walletId:walletId identityId:identityId intentId:intentId resolve:resolve reject:reject];
}

@end
