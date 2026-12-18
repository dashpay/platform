#import "DashSdk.h"

#import <React/RCTUtils.h>

// The Swift half of the module, compiled in the same pod (module SwiftDashSDK).
#if __has_include(<SwiftDashSDK/SwiftDashSDK-Swift.h>)
#import <SwiftDashSDK/SwiftDashSDK-Swift.h>
#else
#import "SwiftDashSDK-Swift.h"
#endif

#include <initializer_list>
#include <mutex>
#include <optional>

namespace {

/// One argument and the class the spec gives it. React Native does not check
/// the type of an argument against the spec: a JavaScript number passed where
/// the spec says string arrives as an `NSNumber`, and Swift would stop the
/// process converting it to `String`.
struct DashSdkArgument {
  __unsafe_unretained id value;
  __unsafe_unretained Class type;
  bool optional;
  const char *name;
  const char *expected;
};

DashSdkArgument DashSdkString(id value, const char *name)
{
  return {value, [NSString class], false, name, "a string"};
}

DashSdkArgument DashSdkOptionalString(id value, const char *name)
{
  return {value, [NSString class], true, name, "a string or null"};
}

DashSdkArgument DashSdkArray(id value, const char *name)
{
  return {value, [NSArray class], false, name, "an array"};
}

DashSdkArgument DashSdkOptionalNumber(id value, const char *name)
{
  return {value, [NSNumber class], true, name, "a number or null"};
}

/// Whether every argument has its class; otherwise rejects with a `bridge`
/// error naming the first one that does not. An optional argument may be
/// `nil` (callers pass it through `RCTNilIfNull` first).
BOOL DashSdkArgumentsValid(std::initializer_list<DashSdkArgument> arguments, RCTPromiseRejectBlock reject)
{
  for (const DashSdkArgument &argument : arguments) {
    if (argument.value == nil && argument.optional) {
      continue;
    }
    if (![argument.value isKindOfClass:argument.type]) {
      [DashSdkImpl rejectInvalidArgument:[NSString stringWithFormat:@"%s must be %s", argument.name, argument.expected]
                                  reject:reject];
      return NO;
    }
  }
  return YES;
}

/// An optional JavaScript number as an `NSNumber`, `nil` when absent.
NSNumber *_Nullable DashSdkOptionalDouble(std::optional<double> value)
{
  return value.has_value() ? @(value.value()) : nil;
}

} // namespace

@implementation DashSdk {
  DashSdkImpl *_impl;
  /// Guards `_invalidated` and every use of the emitter callback, so no event
  /// reaches the callback once `invalidate` has returned.
  std::mutex _emitMutex;
  bool _invalidated;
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

- (void)setEventEmitterCallback:(EventEmitterCallbackWrapper *)eventEmitterCallbackWrapper
{
  std::lock_guard<std::mutex> lock(_emitMutex);
  [super setEventEmitterCallback:eventEmitterCallbackWrapper];
}

/// Emits one `NativeEvent`, once React Native has set the emitter callback
/// (calling it before that would throw) and never after `invalidate`: the
/// generated callback refers to the module's C++ object, which React Native
/// destroys after invalidating the module.
- (void)emitEvent:(NSDictionary *)event
{
  std::lock_guard<std::mutex> lock(_emitMutex);
  if (_invalidated || !_eventEmitterCallback) {
    return;
  }
  [self emitOnEvent:event];
}

- (std::shared_ptr<facebook::react::TurboModule>)getTurboModule:
    (const facebook::react::ObjCTurboModule::InitParams &)params
{
  return std::make_shared<facebook::react::NativeDashSdkSpecJSI>(params);
}

- (void)invalidate
{
  {
    std::lock_guard<std::mutex> lock(_emitMutex);
    _invalidated = true;
  }
  [_impl invalidate];
}

// MARK: - Setup

- (void)openManager:(JS::NativeDashSdk::NativeOpenManagerOptions &)options
            resolve:(RCTPromiseResolveBlock)resolve
             reject:(RCTPromiseRejectBlock)reject
{
  // `androidKeySecurityPolicy` is Android only and not read here.
  NSString *network = options.network();
  NSString *contextProvider = options.contextProvider();
  NSString *iosStorePath = options.iosStorePath();
  if (!DashSdkArgumentsValid(
          {DashSdkString(network, "network"),
           DashSdkOptionalString(contextProvider, "contextProvider"),
           DashSdkOptionalString(iosStorePath, "iosStorePath")},
          reject)) {
    return;
  }
  [_impl openManagerWithNetwork:network
                contextProvider:contextProvider
                   iosStorePath:iosStorePath
                        resolve:resolve
                         reject:reject];
}

- (void)closeManager:(NSString *)managerId
             resolve:(RCTPromiseResolveBlock)resolve
              reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid({DashSdkString(managerId, "managerId")}, reject)) {
    return;
  }
  [_impl closeManager:managerId resolve:resolve reject:reject];
}

- (void)configureShielded:(NSString *)managerId
                   dbPath:(NSString *)dbPath
                  resolve:(RCTPromiseResolveBlock)resolve
                   reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid({DashSdkString(managerId, "managerId"), DashSdkString(dbPath, "dbPath")}, reject)) {
    return;
  }
  [_impl configureShielded:managerId dbPath:dbPath resolve:resolve reject:reject];
}

- (void)loadWallets:(NSString *)managerId
            resolve:(RCTPromiseResolveBlock)resolve
             reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid({DashSdkString(managerId, "managerId")}, reject)) {
    return;
  }
  [_impl loadWallets:managerId resolve:resolve reject:reject];
}

- (void)createWallet:(NSString *)managerId
             options:(JS::NativeDashSdk::NativeCreateWalletOptions &)options
             resolve:(RCTPromiseResolveBlock)resolve
              reject:(RCTPromiseRejectBlock)reject
{
  NSString *mnemonic = options.mnemonic();
  NSString *name = options.name();
  if (!DashSdkArgumentsValid(
          {DashSdkString(managerId, "managerId"),
           DashSdkString(mnemonic, "mnemonic"),
           DashSdkOptionalString(name, "name")},
          reject)) {
    return;
  }
  [_impl createWallet:managerId
             mnemonic:mnemonic
                 name:name
          birthHeight:DashSdkOptionalDouble(options.birthHeight())
              resolve:resolve
               reject:reject];
}

- (void)deleteWallet:(NSString *)managerId
            walletId:(NSString *)walletId
             resolve:(RCTPromiseResolveBlock)resolve
              reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid({DashSdkString(managerId, "managerId"), DashSdkString(walletId, "walletId")}, reject)) {
    return;
  }
  [_impl deleteWallet:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)walletIdentityIds:(NSString *)managerId
                 walletId:(NSString *)walletId
                  resolve:(RCTPromiseResolveBlock)resolve
                   reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid({DashSdkString(managerId, "managerId"), DashSdkString(walletId, "walletId")}, reject)) {
    return;
  }
  [_impl walletIdentityIds:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)discoverIdentities:(NSString *)managerId
                  walletId:(NSString *)walletId
                   options:(JS::NativeDashSdk::NativeDiscoverIdentitiesOptions &)options
                   resolve:(RCTPromiseResolveBlock)resolve
                    reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid({DashSdkString(managerId, "managerId"), DashSdkString(walletId, "walletId")}, reject)) {
    return;
  }
  [_impl discoverIdentities:managerId
                   walletId:walletId
                 startIndex:DashSdkOptionalDouble(options.startIndex())
                   gapLimit:DashSdkOptionalDouble(options.gapLimit())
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
  if (!DashSdkArgumentsValid(
          {DashSdkString(managerId, "managerId"), DashSdkString(walletId, "walletId"), DashSdkString(name, "name")},
          reject)) {
    return;
  }
  [_impl resolveName:managerId walletId:walletId name:name resolve:resolve reject:reject];
}

- (void)searchNames:(NSString *)managerId
           walletId:(NSString *)walletId
             prefix:(NSString *)prefix
              limit:(double)limit
            resolve:(RCTPromiseResolveBlock)resolve
             reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid(
          {DashSdkString(managerId, "managerId"), DashSdkString(walletId, "walletId"), DashSdkString(prefix, "prefix")},
          reject)) {
    return;
  }
  [_impl searchNames:managerId walletId:walletId prefix:prefix limit:limit resolve:resolve reject:reject];
}

// MARK: - Profiles

- (void)getOwnProfile:(NSString *)managerId
             walletId:(NSString *)walletId
           identityId:(NSString *)identityId
              resolve:(RCTPromiseResolveBlock)resolve
               reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid(
          {DashSdkString(managerId, "managerId"),
           DashSdkString(walletId, "walletId"),
           DashSdkString(identityId, "identityId")},
          reject)) {
    return;
  }
  [_impl getOwnProfile:managerId walletId:walletId identityId:identityId resolve:resolve reject:reject];
}

- (void)getContactProfile:(NSString *)managerId
                 walletId:(NSString *)walletId
          ownerIdentityId:(NSString *)ownerIdentityId
        contactIdentityId:(NSString *)contactIdentityId
                  resolve:(RCTPromiseResolveBlock)resolve
                   reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid(
          {DashSdkString(managerId, "managerId"),
           DashSdkString(walletId, "walletId"),
           DashSdkString(ownerIdentityId, "ownerIdentityId"),
           DashSdkString(contactIdentityId, "contactIdentityId")},
          reject)) {
    return;
  }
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
  if (!DashSdkArgumentsValid(
          {DashSdkString(managerId, "managerId"), DashSdkString(identityId, "identityId")}, reject)) {
    return;
  }
  [_impl fetchProfile:managerId identityId:identityId resolve:resolve reject:reject];
}

- (void)paymentAddressString:(NSString *)kind
                       bytes:(NSString *)bytes
                     network:(NSString *)network
                     resolve:(RCTPromiseResolveBlock)resolve
                      reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid(
          {DashSdkString(kind, "kind"), DashSdkString(bytes, "bytes"), DashSdkString(network, "network")}, reject)) {
    return;
  }
  [_impl paymentAddressString:kind bytes:bytes network:network resolve:resolve reject:reject];
}

// MARK: - Shielded pool

- (void)bindShielded:(NSString *)managerId
            walletId:(NSString *)walletId
            accounts:(NSArray *)accounts
             resolve:(RCTPromiseResolveBlock)resolve
              reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid(
          {DashSdkString(managerId, "managerId"),
           DashSdkString(walletId, "walletId"),
           DashSdkArray(accounts, "accounts")},
          reject)) {
    return;
  }
  [_impl bindShielded:managerId walletId:walletId accounts:accounts resolve:resolve reject:reject];
}

- (void)startShieldedSync:(NSString *)managerId
                  resolve:(RCTPromiseResolveBlock)resolve
                   reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid({DashSdkString(managerId, "managerId")}, reject)) {
    return;
  }
  [_impl startShieldedSync:managerId resolve:resolve reject:reject];
}

- (void)stopShieldedSync:(NSString *)managerId
                 resolve:(RCTPromiseResolveBlock)resolve
                  reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid({DashSdkString(managerId, "managerId")}, reject)) {
    return;
  }
  [_impl stopShieldedSync:managerId resolve:resolve reject:reject];
}

- (void)setShieldedSyncInterval:(NSString *)managerId
                        seconds:(NSString *)seconds
                        resolve:(RCTPromiseResolveBlock)resolve
                         reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid({DashSdkString(managerId, "managerId"), DashSdkString(seconds, "seconds")}, reject)) {
    return;
  }
  [_impl setShieldedSyncInterval:managerId seconds:seconds resolve:resolve reject:reject];
}

- (void)syncShieldedNow:(NSString *)managerId
                resolve:(RCTPromiseResolveBlock)resolve
                 reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid({DashSdkString(managerId, "managerId")}, reject)) {
    return;
  }
  [_impl syncShieldedNow:managerId resolve:resolve reject:reject];
}

- (void)shieldedBalance:(NSString *)managerId
               walletId:(NSString *)walletId
                resolve:(RCTPromiseResolveBlock)resolve
                 reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid({DashSdkString(managerId, "managerId"), DashSdkString(walletId, "walletId")}, reject)) {
    return;
  }
  [_impl shieldedBalance:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)shieldedActivity:(NSString *)managerId
                walletId:(NSString *)walletId
                 resolve:(RCTPromiseResolveBlock)resolve
                  reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid({DashSdkString(managerId, "managerId"), DashSdkString(walletId, "walletId")}, reject)) {
    return;
  }
  [_impl shieldedActivity:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)shieldedDefaultAddress:(NSString *)managerId
                      walletId:(NSString *)walletId
                       account:(double)account
                       resolve:(RCTPromiseResolveBlock)resolve
                        reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid({DashSdkString(managerId, "managerId"), DashSdkString(walletId, "walletId")}, reject)) {
    return;
  }
  [_impl shieldedDefaultAddress:managerId walletId:walletId account:account resolve:resolve reject:reject];
}

- (void)prepareShieldedIdentityAddress:(NSString *)managerId
                              walletId:(NSString *)walletId
                            identityId:(NSString *)identityId
                               resolve:(RCTPromiseResolveBlock)resolve
                                reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid(
          {DashSdkString(managerId, "managerId"),
           DashSdkString(walletId, "walletId"),
           DashSdkString(identityId, "identityId")},
          reject)) {
    return;
  }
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
  if (!DashSdkArgumentsValid(
          {DashSdkString(managerId, "managerId"),
           DashSdkString(walletId, "walletId"),
           DashSdkString(identityId, "identityId")},
          reject)) {
    return;
  }
  [_impl shieldedIdentityBalance:managerId walletId:walletId identityId:identityId resolve:resolve reject:reject];
}

- (void)parseShieldedTipAmount:(NSString *)managerId
                          text:(NSString *)text
                       resolve:(RCTPromiseResolveBlock)resolve
                        reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid({DashSdkString(managerId, "managerId"), DashSdkString(text, "text")}, reject)) {
    return;
  }
  [_impl parseShieldedTipAmount:managerId text:text resolve:resolve reject:reject];
}

- (void)reviewShieldedTip:(NSString *)managerId
                 walletId:(NSString *)walletId
                 username:(NSString *)username
        contactIdentityId:(NSString *_Nullable)contactIdentityId
                  resolve:(RCTPromiseResolveBlock)resolve
                   reject:(RCTPromiseRejectBlock)reject
{
  // `null` arrives as `NSNull` under React Native's
  // `enableModuleArgumentNSNullConversionIOS`.
  NSString *contact = RCTNilIfNull(contactIdentityId);
  if (!DashSdkArgumentsValid(
          {DashSdkString(managerId, "managerId"),
           DashSdkString(walletId, "walletId"),
           DashSdkString(username, "username"),
           DashSdkOptionalString(contact, "contactIdentityId")},
          reject)) {
    return;
  }
  [_impl reviewShieldedTip:managerId
                  walletId:walletId
                  username:username
         contactIdentityId:contact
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
  NSString *walletId = args.walletId();
  NSString *sourceKind = source.kind();
  NSString *sourceIdentityId = source.identityId();
  NSString *username = args.username();
  NSString *recipientIdentityId = expectedRecipient.identityId();
  NSString *recipientAddress = expectedRecipient.address();
  NSString *contactIdentityId = args.contactIdentityId();
  NSString *amount = args.amount();
  NSString *memo = args.memo();
  if (!DashSdkArgumentsValid(
          {DashSdkString(managerId, "managerId"),
           DashSdkString(walletId, "walletId"),
           DashSdkString(sourceKind, "source.kind"),
           DashSdkOptionalString(sourceIdentityId, "source.identityId"),
           DashSdkString(username, "username"),
           DashSdkString(recipientIdentityId, "expectedRecipient.identityId"),
           DashSdkString(recipientAddress, "expectedRecipient.address"),
           DashSdkOptionalString(contactIdentityId, "contactIdentityId"),
           DashSdkString(amount, "amount"),
           DashSdkOptionalString(memo, "memo")},
          reject)) {
    return;
  }
  [_impl sendShieldedTip:managerId
                   walletId:walletId
                 sourceKind:sourceKind
           sourceIdentityId:sourceIdentityId
              sourceAccount:DashSdkOptionalDouble(source.account())
                   username:username
  expectedRecipientIdentityId:recipientIdentityId
   expectedRecipientAddress:recipientAddress
          contactIdentityId:contactIdentityId
                     amount:amount
                       memo:memo
                    resolve:resolve
                     reject:reject];
}

- (void)shieldedTransfer:(NSString *)managerId
                    args:(JS::NativeDashSdk::NativeShieldedTransferArgs &)args
                 resolve:(RCTPromiseResolveBlock)resolve
                  reject:(RCTPromiseRejectBlock)reject
{
  NSString *walletId = args.walletId();
  NSString *recipient = args.recipient();
  NSString *amount = args.amount();
  NSString *memo = args.memo();
  if (!DashSdkArgumentsValid(
          {DashSdkString(managerId, "managerId"),
           DashSdkString(walletId, "walletId"),
           DashSdkString(recipient, "recipient"),
           DashSdkString(amount, "amount"),
           DashSdkOptionalString(memo, "memo")},
          reject)) {
    return;
  }
  [_impl shieldedTransfer:managerId
                 walletId:walletId
                  account:args.account()
                recipient:recipient
                   amount:amount
                     memo:memo
                  resolve:resolve
                   reject:reject];
}

- (void)shieldFromPlatformAddress:(NSString *)managerId
                             args:(JS::NativeDashSdk::NativeShieldFromPlatformAddressArgs &)args
                          resolve:(RCTPromiseResolveBlock)resolve
                           reject:(RCTPromiseRejectBlock)reject
{
  NSString *walletId = args.walletId();
  NSString *amount = args.amount();
  if (!DashSdkArgumentsValid(
          {DashSdkString(managerId, "managerId"), DashSdkString(walletId, "walletId"), DashSdkString(amount, "amount")},
          reject)) {
    return;
  }
  [_impl shieldFromPlatformAddress:managerId
                          walletId:walletId
                   shieldedAccount:args.shieldedAccount()
                    paymentAccount:args.paymentAccount()
                            amount:amount
                           resolve:resolve
                            reject:reject];
}

- (void)shieldFromIdentity:(NSString *)managerId
                      args:(JS::NativeDashSdk::NativeShieldFromIdentityArgs &)args
                   resolve:(RCTPromiseResolveBlock)resolve
                    reject:(RCTPromiseRejectBlock)reject
{
  NSString *walletId = args.walletId();
  NSString *identityId = args.identityId();
  NSString *amount = args.amount();
  if (!DashSdkArgumentsValid(
          {DashSdkString(managerId, "managerId"),
           DashSdkString(walletId, "walletId"),
           DashSdkString(identityId, "identityId"),
           DashSdkString(amount, "amount")},
          reject)) {
    return;
  }
  [_impl shieldFromIdentity:managerId
                   walletId:walletId
            shieldedAccount:args.shieldedAccount()
                 identityId:identityId
                     amount:amount
                    resolve:resolve
                     reject:reject];
}

// MARK: - DashPay sync

- (void)startDashPaySync:(NSString *)managerId
                 resolve:(RCTPromiseResolveBlock)resolve
                  reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid({DashSdkString(managerId, "managerId")}, reject)) {
    return;
  }
  [_impl startDashPaySync:managerId resolve:resolve reject:reject];
}

- (void)stopDashPaySync:(NSString *)managerId
                resolve:(RCTPromiseResolveBlock)resolve
                 reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid({DashSdkString(managerId, "managerId")}, reject)) {
    return;
  }
  [_impl stopDashPaySync:managerId resolve:resolve reject:reject];
}

- (void)setDashPaySyncInterval:(NSString *)managerId
                       seconds:(NSString *)seconds
                       resolve:(RCTPromiseResolveBlock)resolve
                        reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid({DashSdkString(managerId, "managerId"), DashSdkString(seconds, "seconds")}, reject)) {
    return;
  }
  [_impl setDashPaySyncInterval:managerId seconds:seconds resolve:resolve reject:reject];
}

- (void)dashPaySyncNow:(NSString *)managerId
               resolve:(RCTPromiseResolveBlock)resolve
                reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid({DashSdkString(managerId, "managerId")}, reject)) {
    return;
  }
  [_impl dashPaySyncNow:managerId resolve:resolve reject:reject];
}

// MARK: - Contacts

- (void)sendContactRequest:(NSString *)managerId
                  walletId:(NSString *)walletId
                      args:(JS::NativeDashSdk::NativeSendContactRequestArgs &)args
                   resolve:(RCTPromiseResolveBlock)resolve
                    reject:(RCTPromiseRejectBlock)reject
{
  NSString *senderId = args.senderId();
  NSString *recipientId = args.recipientId();
  NSString *accountLabel = args.accountLabel();
  NSString *autoAcceptProof = args.autoAcceptProof();
  if (!DashSdkArgumentsValid(
          {DashSdkString(managerId, "managerId"),
           DashSdkString(walletId, "walletId"),
           DashSdkString(senderId, "senderId"),
           DashSdkString(recipientId, "recipientId"),
           DashSdkOptionalString(accountLabel, "accountLabel"),
           DashSdkOptionalString(autoAcceptProof, "autoAcceptProof")},
          reject)) {
    return;
  }
  [_impl sendContactRequest:managerId
                   walletId:walletId
                   senderId:senderId
                recipientId:recipientId
               accountLabel:accountLabel
            autoAcceptProof:autoAcceptProof
                    resolve:resolve
                     reject:reject];
}

- (void)sendPrivateContactRequest:(NSString *)managerId
                         walletId:(NSString *)walletId
                             args:(JS::NativeDashSdk::NativeSendPrivateContactRequestArgs &)args
                          resolve:(RCTPromiseResolveBlock)resolve
                           reject:(RCTPromiseRejectBlock)reject
{
  NSString *senderId = args.senderId();
  NSString *recipientId = args.recipientId();
  NSString *accountLabel = args.accountLabel();
  NSString *autoAcceptProof = args.autoAcceptProof();
  if (!DashSdkArgumentsValid(
          {DashSdkString(managerId, "managerId"),
           DashSdkString(walletId, "walletId"),
           DashSdkString(senderId, "senderId"),
           DashSdkString(recipientId, "recipientId"),
           DashSdkOptionalString(accountLabel, "accountLabel"),
           DashSdkOptionalString(autoAcceptProof, "autoAcceptProof")},
          reject)) {
    return;
  }
  [_impl sendPrivateContactRequest:managerId
                          walletId:walletId
                           account:args.account()
                          senderId:senderId
                       recipientId:recipientId
                      accountLabel:accountLabel
                   autoAcceptProof:autoAcceptProof
                           resolve:resolve
                            reject:reject];
}

- (void)syncContactRequests:(NSString *)managerId
                   walletId:(NSString *)walletId
                    resolve:(RCTPromiseResolveBlock)resolve
                     reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid({DashSdkString(managerId, "managerId"), DashSdkString(walletId, "walletId")}, reject)) {
    return;
  }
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
  NSNumber *pages = RCTNilIfNull(maxPages);
  if (!DashSdkArgumentsValid(
          {DashSdkString(managerId, "managerId"),
           DashSdkString(walletId, "walletId"),
           DashSdkOptionalNumber(pages, "maxPages")},
          reject)) {
    return;
  }
  [_impl syncPrivateContactRequests:managerId walletId:walletId maxPages:pages resolve:resolve reject:reject];
}

- (void)contactLists:(NSString *)managerId
            walletId:(NSString *)walletId
          identityId:(NSString *)identityId
             resolve:(RCTPromiseResolveBlock)resolve
              reject:(RCTPromiseRejectBlock)reject
{
  if (!DashSdkArgumentsValid(
          {DashSdkString(managerId, "managerId"),
           DashSdkString(walletId, "walletId"),
           DashSdkString(identityId, "identityId")},
          reject)) {
    return;
  }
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
  if (!DashSdkArgumentsValid(
          {DashSdkString(managerId, "managerId"),
           DashSdkString(walletId, "walletId"),
           DashSdkString(ourIdentityId, "ourIdentityId"),
           DashSdkString(senderIdentityId, "senderIdentityId")},
          reject)) {
    return;
  }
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
  if (!DashSdkArgumentsValid(
          {DashSdkString(managerId, "managerId"),
           DashSdkString(walletId, "walletId"),
           DashSdkString(ourIdentityId, "ourIdentityId"),
           DashSdkString(contactIdentityId, "contactIdentityId")},
          reject)) {
    return;
  }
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
  if (!DashSdkArgumentsValid(
          {DashSdkString(managerId, "managerId"),
           DashSdkString(walletId, "walletId"),
           DashSdkString(fromIdentityId, "fromIdentityId"),
           DashSdkString(toContactIdentityId, "toContactIdentityId")},
          reject)) {
    return;
  }
  [_impl reserveContactPaymentAddress:managerId
                             walletId:walletId
                       fromIdentityId:fromIdentityId
                  toContactIdentityId:toContactIdentityId
                              resolve:resolve
                               reject:reject];
}

@end
