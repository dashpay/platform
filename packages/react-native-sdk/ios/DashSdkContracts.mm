#import "DashSdkContracts.h"

// The Swift half of the module, compiled in the same pod (module SwiftDashSDK).
#if __has_include(<SwiftDashSDK/SwiftDashSDK-Swift.h>)
#import <SwiftDashSDK/SwiftDashSDK-Swift.h>
#else
#import "SwiftDashSDK-Swift.h"
#endif

// As in DashSdk.mm: React Native does not check an argument's type against
// the spec, so every argument goes to Swift as `id`, unread, and is checked
// there before anything else runs.

@implementation DashSdkContracts {
  DashSdkContractsImpl *_impl;
}

RCT_EXPORT_MODULE(DashSdkContracts)

+ (BOOL)requiresMainQueueSetup
{
  return NO;
}

- (instancetype)init
{
  if (self = [super init]) {
    _impl = [DashSdkContractsImpl new];
  }
  return self;
}

- (std::shared_ptr<facebook::react::TurboModule>)getTurboModule:
    (const facebook::react::ObjCTurboModule::InitParams &)params
{
  return std::make_shared<facebook::react::NativeDashSdkContractsSpecJSI>(params);
}

- (void)invalidate
{
  [_impl invalidate];
}

- (void)fetchDataContract:(NSString *)managerId contractId:(NSString *)contractId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl fetchDataContract:managerId contractId:contractId resolve:resolve reject:reject];
}

- (void)fetchDataContractWithSerialization:(NSString *)managerId contractId:(NSString *)contractId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl fetchDataContractWithSerialization:managerId contractId:contractId resolve:resolve reject:reject];
}

- (void)loadKnownContracts:(NSString *)managerId contracts:(NSArray *)contracts resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl loadKnownContracts:managerId contracts:contracts resolve:resolve reject:reject];
}

- (void)saveDataContract:(NSString *)managerId contractId:(NSString *)contractId options:(NSDictionary * _Nullable)options resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl saveDataContract:managerId contractId:contractId options:options resolve:resolve reject:reject];
}

- (void)fetchDataContractHistory:(NSString *)managerId contractId:(NSString *)contractId options:(NSDictionary * _Nullable)options resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl fetchDataContractHistory:managerId contractId:contractId options:options resolve:resolve reject:reject];
}

- (void)fetchDataContracts:(NSString *)managerId contractIds:(NSArray *)contractIds resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl fetchDataContracts:managerId contractIds:contractIds resolve:resolve reject:reject];
}

- (void)fetchDataContractsByRange:(NSString *)managerId options:(NSDictionary * _Nullable)options resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl fetchDataContractsByRange:managerId options:options resolve:resolve reject:reject];
}

- (void)getTokenContractInfo:(NSString *)managerId tokenId:(NSString *)tokenId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl getTokenContractInfo:managerId tokenId:tokenId resolve:resolve reject:reject];
}

- (void)documentPropertyConstraints:(NSString *)managerId serializedContract:(NSString *)serializedContract documentType:(NSString *)documentType resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl documentPropertyConstraints:managerId serializedContract:serializedContract documentType:documentType resolve:resolve reject:reject];
}

- (void)checkDocumentPropertyConstraints:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl checkDocumentPropertyConstraints:managerId args:args resolve:resolve reject:reject];
}

- (void)documentActionFeeQuote:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl documentActionFeeQuote:managerId args:args resolve:resolve reject:reject];
}

- (void)splitDataContractUpdateSource:(NSString *)text resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl splitDataContractUpdateSource:text resolve:resolve reject:reject];
}

- (void)createDataContract:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl createDataContract:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)createDataContractWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl createDataContractWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)previewDataContractUpdate:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl previewDataContractUpdate:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)updateDataContract:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl updateDataContract:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)updateDataContractWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl updateDataContractWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)queryDocuments:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl queryDocuments:managerId args:args resolve:resolve reject:reject];
}

- (void)fetchDocument:(NSString *)managerId contractId:(NSString *)contractId documentType:(NSString *)documentType documentId:(NSString *)documentId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl fetchDocument:managerId contractId:contractId documentType:documentType documentId:documentId resolve:resolve reject:reject];
}

- (void)fetchDocumentHistory:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl fetchDocumentHistory:managerId args:args resolve:resolve reject:reject];
}

- (void)documentLifecycle:(NSString *)managerId contractId:(NSString *)contractId documentType:(NSString *)documentType documentId:(NSString *)documentId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl documentLifecycle:managerId contractId:contractId documentType:documentType documentId:documentId resolve:resolve reject:reject];
}

- (void)countDocuments:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl countDocuments:managerId args:args resolve:resolve reject:reject];
}

- (void)sumDocuments:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl sumDocuments:managerId args:args resolve:resolve reject:reject];
}

- (void)averageDocuments:(NSString *)managerId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl averageDocuments:managerId args:args resolve:resolve reject:reject];
}

- (void)createDocument:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl createDocument:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)createDocumentWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl createDocumentWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)replaceDocument:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl replaceDocument:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)replaceDocumentWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl replaceDocumentWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)deleteDocument:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl deleteDocument:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)deleteDocumentWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl deleteDocumentWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)deleteDocumentByValues:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl deleteDocumentByValues:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)eraseDocument:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl eraseDocument:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)eraseDocumentWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl eraseDocumentWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)transferDocument:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl transferDocument:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)transferDocumentWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl transferDocumentWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)setDocumentPrice:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl setDocumentPrice:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)setDocumentPriceWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl setDocumentPriceWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)purchaseDocument:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl purchaseDocument:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)purchaseDocumentWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl purchaseDocumentWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)contractModerationStatus:(NSString *)managerId contractId:(NSString *)contractId identityId:(NSString *)identityId lists:(NSArray * _Nullable)lists resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl contractModerationStatus:managerId contractId:contractId identityId:identityId lists:lists resolve:resolve reject:reject];
}

- (void)contractModerationEntries:(NSString *)managerId contractId:(NSString *)contractId list:(NSString *)list options:(NSDictionary * _Nullable)options resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl contractModerationEntries:managerId contractId:contractId list:list options:options resolve:resolve reject:reject];
}

- (void)contractDocumentRemovals:(NSString *)managerId contractId:(NSString *)contractId documentTypeName:(NSString *)documentTypeName options:(NSDictionary * _Nullable)options resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl contractDocumentRemovals:managerId contractId:contractId documentTypeName:documentTypeName options:options resolve:resolve reject:reject];
}

- (void)contractDocumentRemovalsByIds:(NSString *)managerId contractId:(NSString *)contractId documentTypeName:(NSString *)documentTypeName documentIds:(NSArray *)documentIds resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl contractDocumentRemovalsByIds:managerId contractId:contractId documentTypeName:documentTypeName documentIds:documentIds resolve:resolve reject:reject];
}

- (void)contractTeamActions:(NSString *)managerId contractId:(NSString *)contractId status:(NSString *)status options:(NSDictionary * _Nullable)options resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl contractTeamActions:managerId contractId:contractId status:status options:options resolve:resolve reject:reject];
}

- (void)contractTeamActionSigners:(NSString *)managerId contractId:(NSString *)contractId status:(NSString *)status actionId:(NSString *)actionId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl contractTeamActionSigners:managerId contractId:contractId status:status actionId:actionId resolve:resolve reject:reject];
}

- (void)contractModerationActionCounts:(NSString *)managerId contractId:(NSString *)contractId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl contractModerationActionCounts:managerId contractId:contractId resolve:resolve reject:reject];
}

- (void)contractFeePots:(NSString *)managerId contractId:(NSString *)contractId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl contractFeePots:managerId contractId:contractId resolve:resolve reject:reject];
}

- (void)contractFeeClaimEligibility:(NSString *)managerId walletId:(NSString *)walletId contractId:(NSString *)contractId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl contractFeeClaimEligibility:managerId walletId:walletId contractId:contractId resolve:resolve reject:reject];
}

- (void)claimContractFees:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl claimContractFees:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)claimContractFeesWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl claimContractFeesWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)contractFeeShareHolding:(NSString *)managerId contractId:(NSString *)contractId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl contractFeeShareHolding:managerId contractId:contractId identityId:identityId resolve:resolve reject:reject];
}

- (void)contractFeeShareHolders:(NSString *)managerId contractId:(NSString *)contractId options:(NSDictionary *)options resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl contractFeeShareHolders:managerId contractId:contractId options:options resolve:resolve reject:reject];
}

- (void)contractFeeShareOffers:(NSString *)managerId contractId:(NSString *)contractId options:(NSDictionary *)options resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl contractFeeShareOffers:managerId contractId:contractId options:options resolve:resolve reject:reject];
}

- (void)contractFeeShareOffer:(NSString *)managerId contractId:(NSString *)contractId sellerId:(NSString *)sellerId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl contractFeeShareOffer:managerId contractId:contractId sellerId:sellerId resolve:resolve reject:reject];
}

- (void)transferFeeShares:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl transferFeeShares:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)transferFeeSharesWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl transferFeeSharesWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)offerFeeShares:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl offerFeeShares:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)offerFeeSharesWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl offerFeeSharesWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)withdrawFeeShareOffer:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl withdrawFeeShareOffer:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)withdrawFeeShareOfferWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl withdrawFeeShareOfferWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)purchaseFeeShares:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl purchaseFeeShares:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)purchaseFeeSharesWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl purchaseFeeSharesWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)contractModerationOffer:(NSString *)managerId walletId:(NSString *)walletId contractId:(NSString *)contractId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl contractModerationOffer:managerId walletId:walletId contractId:contractId resolve:resolve reject:reject];
}

- (void)moderateContractUser:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl moderateContractUser:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)moderateContractUserWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl moderateContractUserWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)deleteContractDocument:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl deleteContractDocument:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)deleteContractDocumentWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl deleteContractDocumentWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)restoreContractDocument:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl restoreContractDocument:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)restoreContractDocumentWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl restoreContractDocumentWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)changeContractDocumentFields:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl changeContractDocumentFields:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)changeContractDocumentFieldsWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl changeContractDocumentFieldsWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)proposeSettledContractDocumentDeletion:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl proposeSettledContractDocumentDeletion:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)proposeSettledContractDocumentDeletionWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl proposeSettledContractDocumentDeletionWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)approveContractTeamAction:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl approveContractTeamAction:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)approveContractTeamActionWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl approveContractTeamActionWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)readPrivateDocumentEntries:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl readPrivateDocumentEntries:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)privateDocumentRecipientKeys:(NSString *)managerId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl privateDocumentRecipientKeys:managerId identityId:identityId resolve:resolve reject:reject];
}

- (void)privateDocumentCreateFee:(NSString *)managerId contractId:(NSString *)contractId documentTypeName:(NSString *)documentTypeName entryCount:(NSNumber *)entryCount resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl privateDocumentCreateFee:managerId contractId:contractId documentTypeName:documentTypeName entryCount:entryCount resolve:resolve reject:reject];
}

- (void)createPrivateDocumentEntry:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl createPrivateDocumentEntry:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)createPrivateDocumentEntryWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl createPrivateDocumentEntryWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)groveDbPathElements:(NSString *)managerId path:(NSArray *)path keys:(NSArray *)keys resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl groveDbPathElements:managerId path:path keys:keys resolve:resolve reject:reject];
}

@end
