#import "DashSdk.h"

#import <React/RCTUtils.h>

#import "DashSdkEmitGate.h"

// The Swift half of the module, compiled in the same pod (module SwiftDashSDK).
#if __has_include(<SwiftDashSDK/SwiftDashSDK-Swift.h>)
#import <SwiftDashSDK/SwiftDashSDK-Swift.h>
#else
#import "SwiftDashSDK-Swift.h"
#endif

// React Native does not check an argument's type against the spec: a
// parameter typed `NSString *`, `NSNumber *`, `NSArray *` or `NSDictionary *`
// receives whatever JavaScript passed. So every argument goes to Swift as
// `id`, unread, and `DashSdkArguments` there checks its type, and the type of
// every field of an object, before anything else runs.

@implementation DashSdk {
  DashSdkImpl *_impl;
  /// Every use of the emitter callback goes through it, so no event reaches
  /// the callback before it is set or once `invalidate` has returned.
  DashSdkEmitGate *_events;
}

RCT_EXPORT_MODULE(DashSdk)

+ (BOOL)requiresMainQueueSetup
{
  return NO;
}

- (instancetype)init
{
  if (self = [super init]) {
    _events = [DashSdkEmitGate new];
    __weak DashSdk *weakSelf = self;
    _impl = [[DashSdkImpl alloc] initWithEmit:^(NSDictionary *event) {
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

/// Emits one `NativeEvent`, once React Native has set the emitter callback
/// (calling it before that would throw) and never after `invalidate`: the
/// generated callback refers to the module's C++ object, which React Native
/// destroys after invalidating the module (`DashSdkEmitGate`).
- (void)emitEvent:(NSDictionary *)event
{
  [_events emit:^{
    [self emitOnEvent:event];
  }];
}

- (std::shared_ptr<facebook::react::TurboModule>)getTurboModule:
    (const facebook::react::ObjCTurboModule::InitParams &)params
{
  return std::make_shared<facebook::react::NativeDashSdkSpecJSI>(params);
}

- (void)invalidate
{
  [_events close];
  [_impl invalidate];
}

// MARK: - Setup

- (void)openManager:(NSDictionary *)options resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl openManager:options resolve:resolve reject:reject];
}

- (void)closeManager:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl closeManager:managerId resolve:resolve reject:reject];
}

- (void)configureShielded:(NSString *)managerId
                   dbPath:(NSString *)dbPath
                  resolve:(RCTPromiseResolveBlock)resolve
                   reject:(RCTPromiseRejectBlock)reject
{
  [_impl configureShielded:managerId dbPath:dbPath resolve:resolve reject:reject];
}

- (void)loadWallets:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl loadWallets:managerId resolve:resolve reject:reject];
}

- (void)createWallet:(NSString *)managerId
             options:(NSDictionary *)options
             resolve:(RCTPromiseResolveBlock)resolve
              reject:(RCTPromiseRejectBlock)reject
{
  [_impl createWallet:managerId options:options resolve:resolve reject:reject];
}

- (void)deleteWallet:(NSString *)managerId
            walletId:(NSString *)walletId
             resolve:(RCTPromiseResolveBlock)resolve
              reject:(RCTPromiseRejectBlock)reject
{
  [_impl deleteWallet:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)unlockWalletWithMnemonic:(NSString *)managerId
                        walletId:(NSString *)walletId
                        mnemonic:(NSString *)mnemonic
                         resolve:(RCTPromiseResolveBlock)resolve
                          reject:(RCTPromiseRejectBlock)reject
{
  [_impl unlockWalletWithMnemonic:managerId walletId:walletId mnemonic:mnemonic resolve:resolve reject:reject];
}

- (void)lockWallet:(NSString *)managerId
          walletId:(NSString *)walletId
           resolve:(RCTPromiseResolveBlock)resolve
            reject:(RCTPromiseRejectBlock)reject
{
  [_impl lockWallet:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)walletIdentityIds:(NSString *)managerId
                 walletId:(NSString *)walletId
                  resolve:(RCTPromiseResolveBlock)resolve
                   reject:(RCTPromiseRejectBlock)reject
{
  [_impl walletIdentityIds:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)discoverIdentities:(NSString *)managerId
                  walletId:(NSString *)walletId
                   options:(NSDictionary *)options
                   resolve:(RCTPromiseResolveBlock)resolve
                    reject:(RCTPromiseRejectBlock)reject
{
  [_impl discoverIdentities:managerId walletId:walletId options:options resolve:resolve reject:reject];
}

// MARK: - Names

- (void)resolveName:(NSString *)managerId
           walletId:(NSString *)walletId
               name:(NSString *)name
            resolve:(RCTPromiseResolveBlock)resolve
             reject:(RCTPromiseRejectBlock)reject
{
  [_impl resolveName:managerId walletId:walletId name:name resolve:resolve reject:reject];
}

- (void)searchNames:(NSString *)managerId
           walletId:(NSString *)walletId
             prefix:(NSString *)prefix
              limit:(NSNumber *)limit
            resolve:(RCTPromiseResolveBlock)resolve
             reject:(RCTPromiseRejectBlock)reject
{
  [_impl searchNames:managerId walletId:walletId prefix:prefix limit:limit resolve:resolve reject:reject];
}

// MARK: - Profiles

- (void)getOwnProfile:(NSString *)managerId
             walletId:(NSString *)walletId
           identityId:(NSString *)identityId
              resolve:(RCTPromiseResolveBlock)resolve
               reject:(RCTPromiseRejectBlock)reject
{
  [_impl getOwnProfile:managerId walletId:walletId identityId:identityId resolve:resolve reject:reject];
}

- (void)getContactProfile:(NSString *)managerId
                 walletId:(NSString *)walletId
          ownerIdentityId:(NSString *)ownerIdentityId
        contactIdentityId:(NSString *)contactIdentityId
                  resolve:(RCTPromiseResolveBlock)resolve
                   reject:(RCTPromiseRejectBlock)reject
{
  [_impl getContactProfile:managerId
                  walletId:walletId
           ownerIdentityId:ownerIdentityId
         contactIdentityId:contactIdentityId
                   resolve:resolve
                    reject:reject];
}

- (void)fetchProfile:(NSString *)managerId
          identityId:(NSString *)identityId
             resolve:(RCTPromiseResolveBlock)resolve
              reject:(RCTPromiseRejectBlock)reject
{
  [_impl fetchProfile:managerId identityId:identityId resolve:resolve reject:reject];
}

- (void)paymentAddressString:(NSString *)kind
                       bytes:(NSString *)bytes
                     network:(NSString *)network
                     resolve:(RCTPromiseResolveBlock)resolve
                      reject:(RCTPromiseRejectBlock)reject
{
  [_impl paymentAddressString:kind bytes:bytes network:network resolve:resolve reject:reject];
}

// MARK: - Shielded pool

- (void)bindShielded:(NSString *)managerId
            walletId:(NSString *)walletId
            accounts:(NSArray *)accounts
             resolve:(RCTPromiseResolveBlock)resolve
              reject:(RCTPromiseRejectBlock)reject
{
  [_impl bindShielded:managerId walletId:walletId accounts:accounts resolve:resolve reject:reject];
}

- (void)startShieldedSync:(NSString *)managerId
                  resolve:(RCTPromiseResolveBlock)resolve
                   reject:(RCTPromiseRejectBlock)reject
{
  [_impl startShieldedSync:managerId resolve:resolve reject:reject];
}

- (void)stopShieldedSync:(NSString *)managerId
                 resolve:(RCTPromiseResolveBlock)resolve
                  reject:(RCTPromiseRejectBlock)reject
{
  [_impl stopShieldedSync:managerId resolve:resolve reject:reject];
}

- (void)setShieldedSyncInterval:(NSString *)managerId
                        seconds:(NSString *)seconds
                        resolve:(RCTPromiseResolveBlock)resolve
                         reject:(RCTPromiseRejectBlock)reject
{
  [_impl setShieldedSyncInterval:managerId seconds:seconds resolve:resolve reject:reject];
}

- (void)syncShieldedNow:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl syncShieldedNow:managerId resolve:resolve reject:reject];
}

- (void)shieldedBalance:(NSString *)managerId
               walletId:(NSString *)walletId
                resolve:(RCTPromiseResolveBlock)resolve
                 reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedBalance:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)shieldedActivity:(NSString *)managerId
                walletId:(NSString *)walletId
                 resolve:(RCTPromiseResolveBlock)resolve
                  reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedActivity:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)shieldedDefaultAddress:(NSString *)managerId
                      walletId:(NSString *)walletId
                       account:(NSNumber *)account
                       resolve:(RCTPromiseResolveBlock)resolve
                        reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedDefaultAddress:managerId walletId:walletId account:account resolve:resolve reject:reject];
}

- (void)prepareShieldedIdentityAddress:(NSString *)managerId
                              walletId:(NSString *)walletId
                            identityId:(NSString *)identityId
                               resolve:(RCTPromiseResolveBlock)resolve
                                reject:(RCTPromiseRejectBlock)reject
{
  [_impl prepareShieldedIdentityAddress:managerId
                               walletId:walletId
                             identityId:identityId
                                resolve:resolve
                                 reject:reject];
}

- (void)shieldedIdentityBalance:(NSString *)managerId
                       walletId:(NSString *)walletId
                     identityId:(NSString *)identityId
                        resolve:(RCTPromiseResolveBlock)resolve
                         reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedIdentityBalance:managerId walletId:walletId identityId:identityId resolve:resolve reject:reject];
}

- (void)receivedShieldedPayments:(NSString *)managerId
                        walletId:(NSString *)walletId
                      identityId:(NSString *)identityId
                         resolve:(RCTPromiseResolveBlock)resolve
                          reject:(RCTPromiseRejectBlock)reject
{
  [_impl receivedShieldedPayments:managerId walletId:walletId identityId:identityId resolve:resolve reject:reject];
}

- (void)parseShieldedTipAmount:(NSString *)managerId
                          text:(NSString *)text
                       resolve:(RCTPromiseResolveBlock)resolve
                        reject:(RCTPromiseRejectBlock)reject
{
  [_impl parseShieldedTipAmount:managerId text:text resolve:resolve reject:reject];
}

- (void)reviewShieldedTip:(NSString *)managerId
                 walletId:(NSString *)walletId
                   source:(NSDictionary *)source
                 username:(NSString *)username
        contactIdentityId:(NSString *_Nullable)contactIdentityId
                  resolve:(RCTPromiseResolveBlock)resolve
                   reject:(RCTPromiseRejectBlock)reject
{
  // `null` arrives as `NSNull` under React Native's
  // `enableModuleArgumentNSNullConversionIOS`.
  [_impl reviewShieldedTip:managerId
                  walletId:walletId
                    source:source
                  username:username
         contactIdentityId:RCTNilIfNull(contactIdentityId)
                   resolve:resolve
                    reject:reject];
}

- (void)sendShieldedTip:(NSString *)managerId
                   args:(NSDictionary *)args
                resolve:(RCTPromiseResolveBlock)resolve
                 reject:(RCTPromiseRejectBlock)reject
{
  [_impl sendShieldedTip:managerId args:args resolve:resolve reject:reject];
}

- (void)sendShieldedTipWithWaitResult:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl sendShieldedTipWithWaitResult:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedTransfer:(NSString *)managerId
                    args:(NSDictionary *)args
                 resolve:(RCTPromiseResolveBlock)resolve
                  reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTransfer:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldedTransferWithWaitResult:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTransferWithWaitResult:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldFromPlatformAddress:(NSString *)managerId
                             args:(NSDictionary *)args
                          resolve:(RCTPromiseResolveBlock)resolve
                           reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldFromPlatformAddress:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldFromIdentity:(NSString *)managerId
                      args:(NSDictionary *)args
                   resolve:(RCTPromiseResolveBlock)resolve
                    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldFromIdentity:managerId args:args resolve:resolve reject:reject];
}

- (void)shieldFromIdentityWithWaitResult:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldFromIdentityWithWaitResult:managerId args:args resolve:resolve reject:reject];
}

// MARK: - DashPay sync

- (void)startDashPaySync:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl startDashPaySync:managerId resolve:resolve reject:reject];
}

- (void)stopDashPaySync:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl stopDashPaySync:managerId resolve:resolve reject:reject];
}

- (void)setDashPaySyncInterval:(NSString *)managerId
                       seconds:(NSString *)seconds
                       resolve:(RCTPromiseResolveBlock)resolve
                        reject:(RCTPromiseRejectBlock)reject
{
  [_impl setDashPaySyncInterval:managerId seconds:seconds resolve:resolve reject:reject];
}

- (void)dashPaySyncNow:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl dashPaySyncNow:managerId resolve:resolve reject:reject];
}

// MARK: - Contacts

- (void)sendContactRequest:(NSString *)managerId
                  walletId:(NSString *)walletId
                      args:(NSDictionary *)args
                   resolve:(RCTPromiseResolveBlock)resolve
                    reject:(RCTPromiseRejectBlock)reject
{
  [_impl sendContactRequest:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)sendContactRequestWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl sendContactRequestWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)sendPrivateContactRequest:(NSString *)managerId
                         walletId:(NSString *)walletId
                             args:(NSDictionary *)args
                          resolve:(RCTPromiseResolveBlock)resolve
                           reject:(RCTPromiseRejectBlock)reject
{
  [_impl sendPrivateContactRequest:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)sendPrivateContactRequestWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl sendPrivateContactRequestWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)syncContactRequests:(NSString *)managerId
                   walletId:(NSString *)walletId
                    resolve:(RCTPromiseResolveBlock)resolve
                     reject:(RCTPromiseRejectBlock)reject
{
  [_impl syncContactRequests:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)syncPrivateContactRequests:(NSString *)managerId
                          walletId:(NSString *)walletId
                          maxPages:(NSNumber *)maxPages
                           resolve:(RCTPromiseResolveBlock)resolve
                            reject:(RCTPromiseRejectBlock)reject
{
  // `null` arrives as `NSNull` under React Native's
  // `enableModuleArgumentNSNullConversionIOS`.
  [_impl syncPrivateContactRequests:managerId
                           walletId:walletId
                           maxPages:RCTNilIfNull(maxPages)
                            resolve:resolve
                             reject:reject];
}

- (void)contactLists:(NSString *)managerId
            walletId:(NSString *)walletId
          identityId:(NSString *)identityId
             resolve:(RCTPromiseResolveBlock)resolve
              reject:(RCTPromiseRejectBlock)reject
{
  [_impl contactLists:managerId walletId:walletId identityId:identityId resolve:resolve reject:reject];
}

- (void)acceptContactRequest:(NSString *)managerId
                    walletId:(NSString *)walletId
               ourIdentityId:(NSString *)ourIdentityId
            senderIdentityId:(NSString *)senderIdentityId
                     account:(NSNumber *)account
             shieldedAddress:(NSString *)shieldedAddress
                     resolve:(RCTPromiseResolveBlock)resolve
                      reject:(RCTPromiseRejectBlock)reject
{
  [_impl acceptContactRequest:managerId
                     walletId:walletId
                ourIdentityId:ourIdentityId
             senderIdentityId:senderIdentityId
                      account:account
              shieldedAddress:shieldedAddress
                      resolve:resolve
                       reject:reject];
}

- (void)privateContact:(NSString *)managerId
              walletId:(NSString *)walletId
         ourIdentityId:(NSString *)ourIdentityId
     contactIdentityId:(NSString *)contactIdentityId
               resolve:(RCTPromiseResolveBlock)resolve
                reject:(RCTPromiseRejectBlock)reject
{
  [_impl privateContact:managerId
               walletId:walletId
          ourIdentityId:ourIdentityId
      contactIdentityId:contactIdentityId
                resolve:resolve
                 reject:reject];
}

- (void)reserveContactPaymentAddress:(NSString *)managerId
                            walletId:(NSString *)walletId
                      fromIdentityId:(NSString *)fromIdentityId
                 toContactIdentityId:(NSString *)toContactIdentityId
                             resolve:(RCTPromiseResolveBlock)resolve
                              reject:(RCTPromiseRejectBlock)reject
{
  [_impl reserveContactPaymentAddress:managerId
                             walletId:walletId
                       fromIdentityId:fromIdentityId
                  toContactIdentityId:toContactIdentityId
                              resolve:resolve
                               reject:reject];
}

@end
