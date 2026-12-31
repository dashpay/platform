#import "DashSdkNames.h"

// The Swift half of the module, compiled in the same pod (module SwiftDashSDK).
#if __has_include(<SwiftDashSDK/SwiftDashSDK-Swift.h>)
#import <SwiftDashSDK/SwiftDashSDK-Swift.h>
#else
#import "SwiftDashSDK-Swift.h"
#endif

// As in DashSdk.mm: React Native does not check an argument's type against
// the spec, so every argument goes to Swift as `id`, unread, and is checked
// there before anything else runs. A `null` argument may arrive as `NSNull`;
// the Swift side reads `NSNull` as not given.

@implementation DashSdkNames {
  DashSdkNamesImpl *_impl;
}

RCT_EXPORT_MODULE(DashSdkNames)

+ (BOOL)requiresMainQueueSetup
{
  return NO;
}

- (instancetype)init
{
  if (self = [super init]) {
    _impl = [DashSdkNamesImpl new];
  }
  return self;
}

- (std::shared_ptr<facebook::react::TurboModule>)getTurboModule:
    (const facebook::react::ObjCTurboModule::InitParams &)params
{
  return std::make_shared<facebook::react::NativeDashSdkNamesSpecJSI>(params);
}

- (void)invalidate
{
  [_impl invalidate];
}

// MARK: - Background DPNS sync

- (void)startDpnsSync:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl startDpnsSync:managerId resolve:resolve reject:reject];
}

- (void)stopDpnsSync:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl stopDpnsSync:managerId resolve:resolve reject:reject];
}

- (void)isDpnsSyncRunning:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl isDpnsSyncRunning:managerId resolve:resolve reject:reject];
}

- (void)isDpnsSyncing:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl isDpnsSyncing:managerId resolve:resolve reject:reject];
}

- (void)setDpnsSyncInterval:(NSString *)managerId
                    seconds:(NSString *)seconds
                    resolve:(RCTPromiseResolveBlock)resolve
                     reject:(RCTPromiseRejectBlock)reject
{
  [_impl setDpnsSyncInterval:managerId seconds:seconds resolve:resolve reject:reject];
}

- (void)dpnsSyncNow:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl dpnsSyncNow:managerId resolve:resolve reject:reject];
}

- (void)dpnsLastSyncUnixSeconds:(NSString *)managerId
                        resolve:(RCTPromiseResolveBlock)resolve
                         reject:(RCTPromiseRejectBlock)reject
{
  [_impl dpnsLastSyncUnixSeconds:managerId resolve:resolve reject:reject];
}

// MARK: - Registration

- (void)dpnsCheckAvailability:(NSString *)managerId
                         name:(NSString *)name
                      resolve:(RCTPromiseResolveBlock)resolve
                       reject:(RCTPromiseRejectBlock)reject
{
  [_impl dpnsCheckAvailability:managerId name:name resolve:resolve reject:reject];
}

- (void)dpnsContestFundToJoin:(NSString *)managerId
                         name:(NSString *)name
                      resolve:(RCTPromiseResolveBlock)resolve
                       reject:(RCTPromiseRejectBlock)reject
{
  [_impl dpnsContestFundToJoin:managerId name:name resolve:resolve reject:reject];
}

- (void)registerDpnsName:(NSString *)managerId
                walletId:(NSString *)walletId
              identityId:(NSString *)identityId
                    name:(NSString *)name
          maxContestFund:(NSString *_Nullable)maxContestFund
                 resolve:(RCTPromiseResolveBlock)resolve
                  reject:(RCTPromiseRejectBlock)reject
{
  [_impl registerDpnsName:managerId
                 walletId:walletId
               identityId:identityId
                     name:name
           maxContestFund:maxContestFund
                  resolve:resolve
                   reject:reject];
}

- (void)registerDpnsNameWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId name:(NSString *)name maxContestFund:(NSString *_Nullable)maxContestFund resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl registerDpnsNameWithWaitResult:managerId walletId:walletId identityId:identityId name:name maxContestFund:maxContestFund resolve:resolve reject:reject];
}

// MARK: - An identity's names

- (void)identityDpnsNames:(NSString *)managerId
               identityId:(NSString *)identityId
                  resolve:(RCTPromiseResolveBlock)resolve
                   reject:(RCTPromiseRejectBlock)reject
{
  [_impl identityDpnsNames:managerId identityId:identityId resolve:resolve reject:reject];
}

- (void)syncDpnsNames:(NSString *)managerId
             walletId:(NSString *)walletId
           identityId:(NSString *)identityId
              resolve:(RCTPromiseResolveBlock)resolve
               reject:(RCTPromiseRejectBlock)reject
{
  [_impl syncDpnsNames:managerId walletId:walletId identityId:identityId resolve:resolve reject:reject];
}

- (void)contestedDpnsNames:(NSString *)managerId
                  walletId:(NSString *)walletId
                identityId:(NSString *)identityId
                   resolve:(RCTPromiseResolveBlock)resolve
                    reject:(RCTPromiseRejectBlock)reject
{
  [_impl contestedDpnsNames:managerId walletId:walletId identityId:identityId resolve:resolve reject:reject];
}

// MARK: - Giving a name up

- (void)dpnsNameGiveUpChoices:(NSString *)managerId
                     walletId:(NSString *)walletId
              ownerIdentityId:(NSString *)ownerIdentityId
                         name:(NSString *)name
                      resolve:(RCTPromiseResolveBlock)resolve
                       reject:(RCTPromiseRejectBlock)reject
{
  [_impl dpnsNameGiveUpChoices:managerId
                      walletId:walletId
               ownerIdentityId:ownerIdentityId
                          name:name
                       resolve:resolve
                        reject:reject];
}

- (void)giveUpDpnsName:(NSString *)managerId
              walletId:(NSString *)walletId
                  args:(NSDictionary *)args
               resolve:(RCTPromiseResolveBlock)resolve
                reject:(RCTPromiseRejectBlock)reject
{
  [_impl giveUpDpnsName:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)giveUpDpnsNameWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl giveUpDpnsNameWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)dpnsGiveUpClearsMainName:(NSString *)managerId
                        mainName:(NSString *_Nullable)mainName
                     givenUpName:(NSString *)givenUpName
                         resolve:(RCTPromiseResolveBlock)resolve
                          reject:(RCTPromiseRejectBlock)reject
{
  [_impl dpnsGiveUpClearsMainName:managerId mainName:mainName givenUpName:givenUpName resolve:resolve reject:reject];
}

// MARK: - Marketplace

- (void)myDpnsMarketplaceNames:(NSString *)managerId
                      walletId:(NSString *)walletId
                    identityId:(NSString *_Nullable)identityId
                       resolve:(RCTPromiseResolveBlock)resolve
                        reject:(RCTPromiseRejectBlock)reject
{
  [_impl myDpnsMarketplaceNames:managerId walletId:walletId identityId:identityId resolve:resolve reject:reject];
}

- (void)searchDpnsMarketplace:(NSString *)managerId
                     walletId:(NSString *)walletId
                       prefix:(NSString *)prefix
                        limit:(NSNumber *)limit
                   startAfter:(NSString *_Nullable)startAfter
                      resolve:(RCTPromiseResolveBlock)resolve
                       reject:(RCTPromiseRejectBlock)reject
{
  [_impl searchDpnsMarketplace:managerId
                      walletId:walletId
                        prefix:prefix
                         limit:limit
                    startAfter:startAfter
                       resolve:resolve
                        reject:reject];
}

- (void)dpnsMarketplaceNameState:(NSString *)managerId
                        walletId:(NSString *)walletId
                            name:(NSString *)name
                         resolve:(RCTPromiseResolveBlock)resolve
                          reject:(RCTPromiseRejectBlock)reject
{
  [_impl dpnsMarketplaceNameState:managerId walletId:walletId name:name resolve:resolve reject:reject];
}

- (void)dpnsNameHistory:(NSString *)managerId
               walletId:(NSString *)walletId
                   name:(NSString *)name
                resolve:(RCTPromiseResolveBlock)resolve
                 reject:(RCTPromiseRejectBlock)reject
{
  [_impl dpnsNameHistory:managerId walletId:walletId name:name resolve:resolve reject:reject];
}

- (void)setDpnsNamePrice:(NSString *)managerId
                walletId:(NSString *)walletId
         ownerIdentityId:(NSString *)ownerIdentityId
                    name:(NSString *)name
            priceCredits:(NSString *)priceCredits
                 resolve:(RCTPromiseResolveBlock)resolve
                  reject:(RCTPromiseRejectBlock)reject
{
  [_impl setDpnsNamePrice:managerId
                 walletId:walletId
          ownerIdentityId:ownerIdentityId
                     name:name
             priceCredits:priceCredits
                  resolve:resolve
                   reject:reject];
}

- (void)setDpnsNamePriceWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId ownerIdentityId:(NSString *)ownerIdentityId name:(NSString *)name priceCredits:(NSString *)priceCredits resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl setDpnsNamePriceWithWaitResult:managerId walletId:walletId ownerIdentityId:ownerIdentityId name:name priceCredits:priceCredits resolve:resolve reject:reject];
}

- (void)delistDpnsName:(NSString *)managerId
              walletId:(NSString *)walletId
       ownerIdentityId:(NSString *)ownerIdentityId
                  name:(NSString *)name
               resolve:(RCTPromiseResolveBlock)resolve
                reject:(RCTPromiseRejectBlock)reject
{
  [_impl delistDpnsName:managerId
               walletId:walletId
        ownerIdentityId:ownerIdentityId
                   name:name
                resolve:resolve
                 reject:reject];
}

- (void)delistDpnsNameWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId ownerIdentityId:(NSString *)ownerIdentityId name:(NSString *)name resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl delistDpnsNameWithWaitResult:managerId walletId:walletId ownerIdentityId:ownerIdentityId name:name resolve:resolve reject:reject];
}

- (void)transferDpnsName:(NSString *)managerId
                walletId:(NSString *)walletId
         ownerIdentityId:(NSString *)ownerIdentityId
                    name:(NSString *)name
     recipientIdentityId:(NSString *)recipientIdentityId
                 resolve:(RCTPromiseResolveBlock)resolve
                  reject:(RCTPromiseRejectBlock)reject
{
  [_impl transferDpnsName:managerId
                 walletId:walletId
          ownerIdentityId:ownerIdentityId
                     name:name
      recipientIdentityId:recipientIdentityId
                  resolve:resolve
                   reject:reject];
}

- (void)transferDpnsNameWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId ownerIdentityId:(NSString *)ownerIdentityId name:(NSString *)name recipientIdentityId:(NSString *)recipientIdentityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl transferDpnsNameWithWaitResult:managerId walletId:walletId ownerIdentityId:ownerIdentityId name:name recipientIdentityId:recipientIdentityId resolve:resolve reject:reject];
}

- (void)purchaseDpnsName:(NSString *)managerId
                walletId:(NSString *)walletId
     purchaserIdentityId:(NSString *)purchaserIdentityId
                    name:(NSString *)name
    expectedPriceCredits:(NSString *)expectedPriceCredits
                 resolve:(RCTPromiseResolveBlock)resolve
                  reject:(RCTPromiseRejectBlock)reject
{
  [_impl purchaseDpnsName:managerId
                 walletId:walletId
      purchaserIdentityId:purchaserIdentityId
                     name:name
     expectedPriceCredits:expectedPriceCredits
                  resolve:resolve
                   reject:reject];
}

- (void)purchaseDpnsNameWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId purchaserIdentityId:(NSString *)purchaserIdentityId name:(NSString *)name expectedPriceCredits:(NSString *)expectedPriceCredits resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl purchaseDpnsNameWithWaitResult:managerId walletId:walletId purchaserIdentityId:purchaserIdentityId name:name expectedPriceCredits:expectedPriceCredits resolve:resolve reject:reject];
}

- (void)syncDpnsMarketplace:(NSString *)managerId
                   walletId:(NSString *)walletId
                    resolve:(RCTPromiseResolveBlock)resolve
                     reject:(RCTPromiseRejectBlock)reject
{
  [_impl syncDpnsMarketplace:managerId walletId:walletId resolve:resolve reject:reject];
}

// MARK: - Queries

- (void)dpnsGetUsernames:(NSString *)managerId
              identityId:(NSString *)identityId
                   limit:(NSNumber *)limit
                 resolve:(RCTPromiseResolveBlock)resolve
                  reject:(RCTPromiseRejectBlock)reject
{
  [_impl dpnsGetUsernames:managerId identityId:identityId limit:limit resolve:resolve reject:reject];
}

- (void)dpnsResolve:(NSString *)managerId
               name:(NSString *)name
            resolve:(RCTPromiseResolveBlock)resolve
             reject:(RCTPromiseRejectBlock)reject
{
  [_impl dpnsResolve:managerId name:name resolve:resolve reject:reject];
}

- (void)dpnsSearch:(NSString *)managerId
            prefix:(NSString *)prefix
             limit:(NSNumber *)limit
           resolve:(RCTPromiseResolveBlock)resolve
            reject:(RCTPromiseRejectBlock)reject
{
  [_impl dpnsSearch:managerId prefix:prefix limit:limit resolve:resolve reject:reject];
}

- (void)dpnsGetAllContestedUsernames:(NSString *)managerId
                               limit:(NSNumber *)limit
                          startAfter:(NSString *_Nullable)startAfter
                             resolve:(RCTPromiseResolveBlock)resolve
                              reject:(RCTPromiseRejectBlock)reject
{
  [_impl dpnsGetAllContestedUsernames:managerId limit:limit startAfter:startAfter resolve:resolve reject:reject];
}

- (void)dpnsGetContestedVoteState:(NSString *)managerId
                             name:(NSString *)name
                            limit:(NSNumber *)limit
                          resolve:(RCTPromiseResolveBlock)resolve
                           reject:(RCTPromiseRejectBlock)reject
{
  [_impl dpnsGetContestedVoteState:managerId name:name limit:limit resolve:resolve reject:reject];
}

- (void)dpnsGetContestedVotersForIdentity:(NSString *)managerId
                                     name:(NSString *)name
                             contestantId:(NSString *)contestantId
                                    limit:(NSNumber *)limit
                                  resolve:(RCTPromiseResolveBlock)resolve
                                   reject:(RCTPromiseRejectBlock)reject
{
  [_impl dpnsGetContestedVotersForIdentity:managerId
                                      name:name
                              contestantId:contestantId
                                     limit:limit
                                   resolve:resolve
                                    reject:reject];
}

@end
