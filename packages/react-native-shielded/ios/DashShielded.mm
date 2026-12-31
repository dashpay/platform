#import "DashShielded.h"

// The Swift half of the module, compiled in the same pod (module DashShieldedReactNative).
#if __has_include(<DashShieldedReactNative/DashShieldedReactNative-Swift.h>)
#import <DashShieldedReactNative/DashShieldedReactNative-Swift.h>
#else
#import "DashShieldedReactNative-Swift.h"
#endif

// React Native does not check an argument's type against the spec, so every
// object argument goes to Swift as `id`, unread, and is checked there. A
// `null` argument may arrive as `NSNull`.

@implementation DashShielded {
  DashShieldedImpl *_impl;
}

RCT_EXPORT_MODULE(DashShielded)

+ (BOOL)requiresMainQueueSetup
{
  return NO;
}

- (instancetype)init
{
  if (self = [super init]) {
    _impl = [DashShieldedImpl new];
  }
  return self;
}

- (std::shared_ptr<facebook::react::TurboModule>)getTurboModule:
    (const facebook::react::ObjCTurboModule::InitParams &)params
{
  return std::make_shared<facebook::react::NativeDashShieldedSpecJSI>(params);
}

- (void)invalidate
{
  [_impl invalidate];
}

// MARK: - Opening and syncing a wallet

- (void)initialize:(NSString *)mnemonicSeed
           account:(double)account
             alias:(NSString *)alias
           network:(NSString *)network
       defaultHost:(NSString *)defaultHost
       defaultPort:(double)defaultPort
           resolve:(RCTPromiseResolveBlock)resolve
            reject:(RCTPromiseRejectBlock)reject
{
  [_impl initialize:mnemonicSeed
            account:account
              alias:alias
            network:network
        defaultHost:defaultHost
        defaultPort:defaultPort
            resolve:resolve
             reject:reject];
}

- (void)stop:(NSString *)alias resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl stop:alias resolve:resolve reject:reject];
}

- (void)startSync:(NSString *)alias resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl startSync:alias resolve:resolve reject:reject];
}

- (void)stopSync:(NSString *)alias resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl stopSync:alias resolve:resolve reject:reject];
}

- (void)poll:(NSString *)alias resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl poll:alias resolve:resolve reject:reject];
}

// MARK: - Addresses of an open wallet

- (void)deriveShieldedAddress:(NSString *)alias
                      resolve:(RCTPromiseResolveBlock)resolve
                       reject:(RCTPromiseRejectBlock)reject
{
  [_impl deriveShieldedAddress:alias resolve:resolve reject:reject];
}

- (void)platformReceiveAddress:(NSString *)alias
                       account:(double)account
                       resolve:(RCTPromiseResolveBlock)resolve
                        reject:(RCTPromiseRejectBlock)reject
{
  [_impl platformReceiveAddress:alias account:account resolve:resolve reject:reject];
}

// MARK: - Spending

- (void)proposeTransfer:(NSString *)alias
          amountCredits:(NSString *)amountCredits
              toAddress:(NSString *)toAddress
                   memo:(NSString *_Nullable)memo
                resolve:(RCTPromiseResolveBlock)resolve
                 reject:(RCTPromiseRejectBlock)reject
{
  [_impl proposeTransfer:alias
           amountCredits:amountCredits
               toAddress:toAddress
                    memo:memo
                 resolve:resolve
                  reject:reject];
}

- (void)createTransfer:(NSString *)alias
            proposalId:(NSString *)proposalId
          mnemonicSeed:(NSString *)mnemonicSeed
               resolve:(RCTPromiseResolveBlock)resolve
                reject:(RCTPromiseRejectBlock)reject
{
  [_impl createTransfer:alias proposalId:proposalId mnemonicSeed:mnemonicSeed resolve:resolve reject:reject];
}

- (void)transferHold:(NSString *)alias resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl transferHold:alias resolve:resolve reject:reject];
}

- (void)releaseTransferHold:(NSString *)alias
                    account:(double)account
                       txid:(NSString *)txid
acknowledgePossibleExecution:(BOOL)acknowledgePossibleExecution
                    resolve:(RCTPromiseResolveBlock)resolve
                     reject:(RCTPromiseRejectBlock)reject
{
  [_impl releaseTransferHold:alias
                         account:account
                            txid:txid
    acknowledgePossibleExecution:acknowledgePossibleExecution
                         resolve:resolve
                          reject:reject];
}

- (void)releaseUnreadableTransferHold:(NSString *)alias
         acknowledgePossibleExecution:(BOOL)acknowledgePossibleExecution
                              resolve:(RCTPromiseResolveBlock)resolve
                               reject:(RCTPromiseRejectBlock)reject
{
  [_impl releaseUnreadableTransferHold:alias
          acknowledgePossibleExecution:acknowledgePossibleExecution
                               resolve:resolve
                                reject:reject];
}

- (void)unshield:(NSString *)alias
       toAddress:(NSString *)toAddress
   amountCredits:(NSString *)amountCredits
    mnemonicSeed:(NSString *)mnemonicSeed
         resolve:(RCTPromiseResolveBlock)resolve
          reject:(RCTPromiseRejectBlock)reject
{
  [_impl unshield:alias
          toAddress:toAddress
      amountCredits:amountCredits
       mnemonicSeed:mnemonicSeed
            resolve:resolve
             reject:reject];
}

- (void)shieldedWithdraw:(NSString *)alias
           toCoreAddress:(NSString *)toCoreAddress
           amountCredits:(NSString *)amountCredits
          coreFeePerByte:(double)coreFeePerByte
            mnemonicSeed:(NSString *)mnemonicSeed
                 resolve:(RCTPromiseResolveBlock)resolve
                  reject:(RCTPromiseRejectBlock)reject
{
  [_impl shieldedWithdraw:alias
            toCoreAddress:toCoreAddress
            amountCredits:amountCredits
           coreFeePerByte:coreFeePerByte
             mnemonicSeed:mnemonicSeed
                  resolve:resolve
                   reject:reject];
}

// MARK: - Calls that need no open wallet

- (void)isValidAddress:(NSString *)address
               network:(NSString *)network
               resolve:(RCTPromiseResolveBlock)resolve
                reject:(RCTPromiseRejectBlock)reject
{
  [_impl isValidAddress:address network:network resolve:resolve reject:reject];
}

- (void)deriveViewingKey:(NSString *)mnemonicSeed
                 network:(NSString *)network
                 resolve:(RCTPromiseResolveBlock)resolve
                  reject:(RCTPromiseRejectBlock)reject
{
  [_impl deriveViewingKey:mnemonicSeed network:network resolve:resolve reject:reject];
}

- (void)deriveShieldedAddressFromSeed:(NSString *)mnemonicSeed
                              network:(NSString *)network
                              account:(double)account
                              resolve:(RCTPromiseResolveBlock)resolve
                               reject:(RCTPromiseRejectBlock)reject
{
  [_impl deriveShieldedAddressFromSeed:mnemonicSeed network:network account:account resolve:resolve reject:reject];
}

- (void)warmUpProver:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl warmUpProver:resolve reject:reject];
}

- (void)isProverReady:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl isProverReady:resolve reject:reject];
}

@end
