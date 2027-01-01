#import "DashSdkWallet.h"

// The Swift half of the module, compiled in the same pod (module SwiftDashSDK).
#if __has_include(<SwiftDashSDK/SwiftDashSDK-Swift.h>)
#import <SwiftDashSDK/SwiftDashSDK-Swift.h>
#else
#import "SwiftDashSDK-Swift.h"
#endif

// As in DashSdk.mm: React Native does not check an argument's type against
// the spec, so every argument goes to Swift as `id`, unread, and is checked
// there before anything else runs.

@implementation DashSdkWallet {
  DashSdkWalletImpl *_impl;
}

RCT_EXPORT_MODULE(DashSdkWallet)

+ (BOOL)requiresMainQueueSetup
{
  return NO;
}

- (instancetype)init
{
  if (self = [super init]) {
    _impl = [DashSdkWalletImpl new];
  }
  return self;
}

- (std::shared_ptr<facebook::react::TurboModule>)getTurboModule:
    (const facebook::react::ObjCTurboModule::InitParams &)params
{
  return std::make_shared<facebook::react::NativeDashSdkWalletSpecJSI>(params);
}

- (void)invalidate
{
  [_impl invalidate];
}

// MARK: - Mnemonics

- (void)generateMnemonic:(NSNumber *)wordCount resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl generateMnemonic:wordCount resolve:resolve reject:reject];
}

- (void)validateMnemonic:(NSString *)phrase resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl validateMnemonic:phrase resolve:resolve reject:reject];
}

// MARK: - Secure storage

- (void)walletMnemonic:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl walletMnemonic:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)walletIdsWithMnemonic:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl walletIdsWithMnemonic:managerId resolve:resolve reject:reject];
}

- (void)deleteWalletMnemonic:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl deleteWalletMnemonic:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)walletKeychainMetadata:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl walletKeychainMetadata:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)setWalletKeychainMetadata:(NSString *)managerId walletId:(NSString *)walletId metadata:(NSDictionary *)metadata resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl setWalletKeychainMetadata:managerId walletId:walletId metadata:metadata resolve:resolve reject:reject];
}

- (void)deleteWalletKeychainMetadata:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl deleteWalletKeychainMetadata:managerId walletId:walletId resolve:resolve reject:reject];
}

// MARK: - Stored rows

- (void)storedWallets:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl storedWallets:managerId resolve:resolve reject:reject];
}

- (void)walletAccounts:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl walletAccounts:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)walletCoreAddresses:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl walletCoreAddresses:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)walletTxos:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl walletTxos:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)storedTransactions:(NSString *)managerId walletId:(NSString *)walletId txids:(NSArray *)txids resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl storedTransactions:managerId walletId:walletId txids:txids resolve:resolve reject:reject];
}

- (void)walletIdentityKeys:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl walletIdentityKeys:managerId walletId:walletId resolve:resolve reject:reject];
}

// MARK: - Balances and unlock

- (void)accountBalances:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl accountBalances:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)walletBalance:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl walletBalance:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)unlockWallet:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl unlockWallet:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)walletUnlockStatus:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl walletUnlockStatus:managerId walletId:walletId resolve:resolve reject:reject];
}

// MARK: - Keys

- (void)accountExtendedPublicKey:(NSString *)extendedPublicKeyBytes resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl accountExtendedPublicKey:extendedPublicKeyBytes resolve:resolve reject:reject];
}

- (void)providerKey:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl providerKey:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)coreAddressPrivateKey:(NSString *)managerId walletId:(NSString *)walletId address:(NSString *)address resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl coreAddressPrivateKey:managerId walletId:walletId address:address resolve:resolve reject:reject];
}

// MARK: - Core payments

- (void)sendCoreTransaction:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl sendCoreTransaction:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)validateCoreAddress:(NSString *)address network:(NSString *)network resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl validateCoreAddress:address network:network resolve:resolve reject:reject];
}

- (void)requestTestnetFaucet:(NSString *)address resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl requestTestnetFaucet:address resolve:resolve reject:reject];
}

// MARK: - Pending operations

- (void)pendingOperations:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl pendingOperations:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)pendingOperationStoreStatus:(NSString *)managerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl pendingOperationStoreStatus:managerId resolve:resolve reject:reject];
}

- (void)abandonPendingOperation:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl abandonPendingOperation:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

// MARK: - Key health

- (void)deriveIdentityKeyAtSlot:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl deriveIdentityKeyAtSlot:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)probeIdentityKeyRecoverability:(NSString *)managerId publicKeyData:(NSString *)publicKeyData keyType:(NSNumber *)keyType resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl probeIdentityKeyRecoverability:managerId publicKeyData:publicKeyData keyType:keyType resolve:resolve reject:reject];
}

- (void)repairIdentityKey:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId keyId:(NSNumber *)keyId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl repairIdentityKey:managerId walletId:walletId identityId:identityId keyId:keyId resolve:resolve reject:reject];
}

@end
