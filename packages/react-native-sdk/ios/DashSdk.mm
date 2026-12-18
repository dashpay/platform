#import "DashSdk.h"

// The Swift half of the module, compiled in the same pod (module SwiftDashSDK).
#if __has_include(<SwiftDashSDK/SwiftDashSDK-Swift.h>)
#import <SwiftDashSDK/SwiftDashSDK-Swift.h>
#else
#import "SwiftDashSDK-Swift.h"
#endif

#include <optional>

/// An optional JavaScript number as an `NSNumber`, `nil` when absent.
static NSNumber *_Nullable DashSdkOptionalNumber(std::optional<double> value)
{
  return value.has_value() ? @(value.value()) : nil;
}

@implementation DashSdk {
  DashSdkImpl *_impl;
}

RCT_EXPORT_MODULE(DashSdk)

+ (BOOL)requiresMainQueueSetup
{
  return NO;
}

- (instancetype)init
{
  if (self = [super init]) {
    __weak DashSdk *weakSelf = self;
    _impl = [[DashSdkImpl alloc] initWithEmit:^(NSDictionary *event) {
      [weakSelf emitEvent:event];
    }];
  }
  return self;
}

/// Emits one `NativeEvent`, once React Native has set the emitter callback:
/// calling the callback before that would throw.
- (void)emitEvent:(NSDictionary *)event
{
  if (_eventEmitterCallback) {
    [self emitOnEvent:event];
  }
}

- (std::shared_ptr<facebook::react::TurboModule>)getTurboModule:
    (const facebook::react::ObjCTurboModule::InitParams &)params
{
  return std::make_shared<facebook::react::NativeDashSdkSpecJSI>(params);
}

- (void)invalidate
{
  [_impl invalidate];
}

// MARK: - Setup

- (void)openManager:(JS::NativeDashSdk::NativeOpenManagerOptions &)options
            resolve:(RCTPromiseResolveBlock)resolve
             reject:(RCTPromiseRejectBlock)reject
{
  // `androidKeySecurityPolicy` is Android only and not read here.
  [_impl openManagerWithNetwork:options.network()
                contextProvider:options.contextProvider()
                   iosStorePath:options.iosStorePath()
                        resolve:resolve
                         reject:reject];
}

- (void)closeManager:(NSString *)managerId
             resolve:(RCTPromiseResolveBlock)resolve
              reject:(RCTPromiseRejectBlock)reject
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

- (void)loadWallets:(NSString *)managerId
            resolve:(RCTPromiseResolveBlock)resolve
             reject:(RCTPromiseRejectBlock)reject
{
  [_impl loadWallets:managerId resolve:resolve reject:reject];
}

- (void)createWallet:(NSString *)managerId
             options:(JS::NativeDashSdk::NativeCreateWalletOptions &)options
             resolve:(RCTPromiseResolveBlock)resolve
              reject:(RCTPromiseRejectBlock)reject
{
  [_impl createWallet:managerId
             mnemonic:options.mnemonic()
                 name:options.name()
          birthHeight:DashSdkOptionalNumber(options.birthHeight())
              resolve:resolve
               reject:reject];
}

- (void)deleteWallet:(NSString *)managerId
            walletId:(NSString *)walletId
             resolve:(RCTPromiseResolveBlock)resolve
              reject:(RCTPromiseRejectBlock)reject
{
  [_impl deleteWallet:managerId walletId:walletId resolve:resolve reject:reject];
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
                   options:(JS::NativeDashSdk::NativeDiscoverIdentitiesOptions &)options
                   resolve:(RCTPromiseResolveBlock)resolve
                    reject:(RCTPromiseRejectBlock)reject
{
  [_impl discoverIdentities:managerId
                   walletId:walletId
                 startIndex:DashSdkOptionalNumber(options.startIndex())
                   gapLimit:DashSdkOptionalNumber(options.gapLimit())
                    resolve:resolve
                     reject:reject];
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
              limit:(double)limit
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

- (void)syncShieldedNow:(NSString *)managerId
                resolve:(RCTPromiseResolveBlock)resolve
                 reject:(RCTPromiseRejectBlock)reject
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
                       account:(double)account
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

- (void)parseShieldedTipAmount:(NSString *)managerId
                          text:(NSString *)text
                       resolve:(RCTPromiseResolveBlock)resolve
                        reject:(RCTPromiseRejectBlock)reject
{
  [_impl parseShieldedTipAmount:managerId text:text resolve:resolve reject:reject];
}

- (void)reviewShieldedTip:(NSString *)managerId
                 walletId:(NSString *)walletId
                 username:(NSString *)username
        contactIdentityId:(NSString *_Nullable)contactIdentityId
                  resolve:(RCTPromiseResolveBlock)resolve
                   reject:(RCTPromiseRejectBlock)reject
{
  [_impl reviewShieldedTip:managerId
                  walletId:walletId
                  username:username
         contactIdentityId:contactIdentityId
                   resolve:resolve
                    reject:reject];
}

- (void)sendShieldedTip:(NSString *)managerId
                   args:(JS::NativeDashSdk::NativeSendShieldedTipArgs &)args
                resolve:(RCTPromiseResolveBlock)resolve
                 reject:(RCTPromiseRejectBlock)reject
{
  JS::NativeDashSdk::NativeShieldedTipSource source = args.source();
  JS::NativeDashSdk::NativeShieldedTipRecipient expectedRecipient = args.expectedRecipient();
  [_impl sendShieldedTip:managerId
                   walletId:args.walletId()
                 sourceKind:source.kind()
           sourceIdentityId:source.identityId()
              sourceAccount:DashSdkOptionalNumber(source.account())
                   username:args.username()
  expectedRecipientIdentityId:expectedRecipient.identityId()
   expectedRecipientAddress:expectedRecipient.address()
          contactIdentityId:args.contactIdentityId()
                     amount:args.amount()
                       memo:args.memo()
                    resolve:resolve
                     reject:reject];
}

- (void)shieldedTransfer:(NSString *)managerId
                    args:(JS::NativeDashSdk::NativeShieldedTransferArgs &)args
                 resolve:(RCTPromiseResolveBlock)resolve
                  reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedTransfer:managerId
                 walletId:args.walletId()
                  account:args.account()
                recipient:args.recipient()
                   amount:args.amount()
                     memo:args.memo()
                  resolve:resolve
                   reject:reject];
}

- (void)shieldFromPlatformAddress:(NSString *)managerId
                             args:(JS::NativeDashSdk::NativeShieldFromPlatformAddressArgs &)args
                          resolve:(RCTPromiseResolveBlock)resolve
                           reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldFromPlatformAddress:managerId
                          walletId:args.walletId()
                   shieldedAccount:args.shieldedAccount()
                    paymentAccount:args.paymentAccount()
                            amount:args.amount()
                           resolve:resolve
                            reject:reject];
}

- (void)shieldFromIdentity:(NSString *)managerId
                      args:(JS::NativeDashSdk::NativeShieldFromIdentityArgs &)args
                   resolve:(RCTPromiseResolveBlock)resolve
                    reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldFromIdentity:managerId
                   walletId:args.walletId()
            shieldedAccount:args.shieldedAccount()
                 identityId:args.identityId()
                     amount:args.amount()
                    resolve:resolve
                     reject:reject];
}

// MARK: - DashPay sync

- (void)startDashPaySync:(NSString *)managerId
                 resolve:(RCTPromiseResolveBlock)resolve
                  reject:(RCTPromiseRejectBlock)reject
{
  [_impl startDashPaySync:managerId resolve:resolve reject:reject];
}

- (void)stopDashPaySync:(NSString *)managerId
                resolve:(RCTPromiseResolveBlock)resolve
                 reject:(RCTPromiseRejectBlock)reject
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

- (void)dashPaySyncNow:(NSString *)managerId
               resolve:(RCTPromiseResolveBlock)resolve
                reject:(RCTPromiseRejectBlock)reject
{
  [_impl dashPaySyncNow:managerId resolve:resolve reject:reject];
}

// MARK: - Contacts

- (void)sendContactRequest:(NSString *)managerId
                  walletId:(NSString *)walletId
                      args:(JS::NativeDashSdk::NativeSendContactRequestArgs &)args
                   resolve:(RCTPromiseResolveBlock)resolve
                    reject:(RCTPromiseRejectBlock)reject
{
  [_impl sendContactRequest:managerId
                   walletId:walletId
                   senderId:args.senderId()
                recipientId:args.recipientId()
               accountLabel:args.accountLabel()
            autoAcceptProof:args.autoAcceptProof()
                    resolve:resolve
                     reject:reject];
}

- (void)sendPrivateContactRequest:(NSString *)managerId
                         walletId:(NSString *)walletId
                             args:(JS::NativeDashSdk::NativeSendPrivateContactRequestArgs &)args
                          resolve:(RCTPromiseResolveBlock)resolve
                           reject:(RCTPromiseRejectBlock)reject
{
  [_impl sendPrivateContactRequest:managerId
                          walletId:walletId
                           account:args.account()
                          senderId:args.senderId()
                       recipientId:args.recipientId()
                      accountLabel:args.accountLabel()
                   autoAcceptProof:args.autoAcceptProof()
                           resolve:resolve
                            reject:reject];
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
  [_impl syncPrivateContactRequests:managerId walletId:walletId maxPages:maxPages resolve:resolve reject:reject];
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
                     account:(double)account
                     resolve:(RCTPromiseResolveBlock)resolve
                      reject:(RCTPromiseRejectBlock)reject
{
  [_impl acceptContactRequest:managerId
                     walletId:walletId
                ourIdentityId:ourIdentityId
             senderIdentityId:senderIdentityId
                      account:account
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
