#import "DashSdkDashPay.h"

// The Swift half of the module, compiled in the same pod (module SwiftDashSDK).
#if __has_include(<SwiftDashSDK/SwiftDashSDK-Swift.h>)
#import <SwiftDashSDK/SwiftDashSDK-Swift.h>
#else
#import "SwiftDashSDK-Swift.h"
#endif

// As in DashSdk.mm: React Native does not check an argument's type against
// the spec, so every argument goes to Swift as `id`, unread, and is checked
// there before anything else runs.

@implementation DashSdkDashPay {
  DashSdkDashPayImpl *_impl;
}

RCT_EXPORT_MODULE(DashSdkDashPay)

+ (BOOL)requiresMainQueueSetup
{
  return NO;
}

- (instancetype)init
{
  if (self = [super init]) {
    _impl = [DashSdkDashPayImpl new];
  }
  return self;
}

- (std::shared_ptr<facebook::react::TurboModule>)getTurboModule:
    (const facebook::react::ObjCTurboModule::InitParams &)params
{
  return std::make_shared<facebook::react::NativeDashSdkDashPaySpecJSI>(params);
}

- (void)invalidate
{
  [_impl invalidate];
}

// MARK: - Profiles

- (void)createProfile:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl createProfile:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)createProfileWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl createProfileWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)updateProfile:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl updateProfile:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)updateProfileWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl updateProfileWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)syncProfiles:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl syncProfiles:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)paymentAddressSupport:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl paymentAddressSupport:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)paymentAddressBytes:(NSString *)kind text:(NSString *)text network:(NSString *)network resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl paymentAddressBytes:kind text:text network:network resolve:resolve reject:reject];
}

- (void)buildAutoAcceptQr:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId username:(NSString *)username resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl buildAutoAcceptQr:managerId walletId:walletId identityId:identityId username:username resolve:resolve reject:reject];
}

- (void)sendContactRequestFromQr:(NSString *)managerId walletId:(NSString *)walletId senderIdentityId:(NSString *)senderIdentityId uri:(NSString *)uri intent:(NSString *)intent shieldedAddress:(NSString *)shieldedAddress resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl sendContactRequestFromQr:managerId walletId:walletId senderIdentityId:senderIdentityId uri:uri intent:intent shieldedAddress:shieldedAddress resolve:resolve reject:reject];
}

- (void)sendContactRequestFromQrWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId senderIdentityId:(NSString *)senderIdentityId uri:(NSString *)uri intent:(NSString *)intent shieldedAddress:(NSString *)shieldedAddress resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl sendContactRequestFromQrWithWaitResult:managerId walletId:walletId senderIdentityId:senderIdentityId uri:uri intent:intent shieldedAddress:shieldedAddress resolve:resolve reject:reject];
}

- (void)showContactCode:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId username:(NSString *)username resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl showContactCode:managerId walletId:walletId identityId:identityId username:username resolve:resolve reject:reject];
}

- (void)contactRequestsFromCode:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl contactRequestsFromCode:managerId walletId:walletId identityId:identityId resolve:resolve reject:reject];
}

- (void)contactCodeUsername:(NSString *)code resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl contactCodeUsername:code resolve:resolve reject:reject];
}

- (void)contactCodeKind:(NSString *)code resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl contactCodeKind:code resolve:resolve reject:reject];
}

// MARK: - Contacts and requests

- (void)dashPayContactRequests:(NSString *)managerId ownerIdentityId:(NSString *)ownerIdentityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl dashPayContactRequests:managerId ownerIdentityId:ownerIdentityId resolve:resolve reject:reject];
}

- (void)setContactInfo:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl setContactInfo:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)setContactInfoWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl setContactInfoWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)ignoreContactSender:(NSString *)managerId walletId:(NSString *)walletId ourIdentityId:(NSString *)ourIdentityId contactIdentityId:(NSString *)contactIdentityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl ignoreContactSender:managerId walletId:walletId ourIdentityId:ourIdentityId contactIdentityId:contactIdentityId resolve:resolve reject:reject];
}

- (void)unignoreContactSender:(NSString *)managerId walletId:(NSString *)walletId ourIdentityId:(NSString *)ourIdentityId contactIdentityId:(NSString *)contactIdentityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl unignoreContactSender:managerId walletId:walletId ourIdentityId:ourIdentityId contactIdentityId:contactIdentityId resolve:resolve reject:reject];
}

- (void)dashPayIgnoredSenders:(NSString *)managerId ownerIdentityId:(NSString *)ownerIdentityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl dashPayIgnoredSenders:managerId ownerIdentityId:ownerIdentityId resolve:resolve reject:reject];
}

- (void)syncKeyExchangeContactRequests:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl syncKeyExchangeContactRequests:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)contactRequestRoute:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId contactId:(NSString *)contactId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl contactRequestRoute:managerId walletId:walletId identityId:identityId contactId:contactId resolve:resolve reject:reject];
}

- (void)sendKeyExchangeContactRequest:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl sendKeyExchangeContactRequest:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)sendKeyExchangeContactRequestWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl sendKeyExchangeContactRequestWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)sendKeyExchangeContactRequestFromCode:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl sendKeyExchangeContactRequestFromCode:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)sendKeyExchangeContactRequestFromCodeWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl sendKeyExchangeContactRequestFromCodeWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)acceptContactRequestThroughKeyExchange:(NSString *)managerId walletId:(NSString *)walletId ourIdentityId:(NSString *)ourIdentityId senderIdentityId:(NSString *)senderIdentityId account:(NSNumber *)account resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl acceptContactRequestThroughKeyExchange:managerId walletId:walletId ourIdentityId:ourIdentityId senderIdentityId:senderIdentityId account:account resolve:resolve reject:reject];
}

- (void)acceptContactRequestThroughKeyExchangeWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId ourIdentityId:(NSString *)ourIdentityId senderIdentityId:(NSString *)senderIdentityId account:(NSNumber *)account resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl acceptContactRequestThroughKeyExchangeWithWaitResult:managerId walletId:walletId ourIdentityId:ourIdentityId senderIdentityId:senderIdentityId account:account resolve:resolve reject:reject];
}

- (void)keyExchangeRequestPending:(NSString *)managerId walletId:(NSString *)walletId senderIdentityId:(NSString *)senderIdentityId recipientIdentityId:(NSString *)recipientIdentityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl keyExchangeRequestPending:managerId walletId:walletId senderIdentityId:senderIdentityId recipientIdentityId:recipientIdentityId resolve:resolve reject:reject];
}

- (void)latestContactRequests:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId contactId:(NSString *)contactId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl latestContactRequests:managerId walletId:walletId identityId:identityId contactId:contactId resolve:resolve reject:reject];
}

- (void)syncContactRequestsReporting:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl syncContactRequestsReporting:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)acceptPrivateContactRequest:(NSString *)managerId walletId:(NSString *)walletId ourIdentityId:(NSString *)ourIdentityId senderIdentityId:(NSString *)senderIdentityId account:(NSNumber *)account shieldedAddress:(NSString *)shieldedAddress resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl acceptPrivateContactRequest:managerId walletId:walletId ourIdentityId:ourIdentityId senderIdentityId:senderIdentityId account:account shieldedAddress:shieldedAddress resolve:resolve reject:reject];
}

- (void)acceptPrivateContactRequestWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId ourIdentityId:(NSString *)ourIdentityId senderIdentityId:(NSString *)senderIdentityId account:(NSNumber *)account shieldedAddress:(NSString *)shieldedAddress resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl acceptPrivateContactRequestWithWaitResult:managerId walletId:walletId ourIdentityId:ourIdentityId senderIdentityId:senderIdentityId account:account shieldedAddress:shieldedAddress resolve:resolve reject:reject];
}

- (void)acceptPublicContactRequest:(NSString *)managerId walletId:(NSString *)walletId ourIdentityId:(NSString *)ourIdentityId senderIdentityId:(NSString *)senderIdentityId shieldedAddress:(NSString *)shieldedAddress resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl acceptPublicContactRequest:managerId walletId:walletId ourIdentityId:ourIdentityId senderIdentityId:senderIdentityId shieldedAddress:shieldedAddress resolve:resolve reject:reject];
}

- (void)acceptPublicContactRequestWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId ourIdentityId:(NSString *)ourIdentityId senderIdentityId:(NSString *)senderIdentityId shieldedAddress:(NSString *)shieldedAddress resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl acceptPublicContactRequestWithWaitResult:managerId walletId:walletId ourIdentityId:ourIdentityId senderIdentityId:senderIdentityId shieldedAddress:shieldedAddress resolve:resolve reject:reject];
}

- (void)privateContactReadiness:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl privateContactReadiness:managerId walletId:walletId identityId:identityId resolve:resolve reject:reject];
}

- (void)privatePaymentsRestoreFailure:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl privatePaymentsRestoreFailure:managerId walletId:walletId identityId:identityId resolve:resolve reject:reject];
}

- (void)privatePairHeld:(NSString *)managerId walletId:(NSString *)walletId senderIdentityId:(NSString *)senderIdentityId recipientIdentityId:(NSString *)recipientIdentityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl privatePairHeld:managerId walletId:walletId senderIdentityId:senderIdentityId recipientIdentityId:recipientIdentityId resolve:resolve reject:reject];
}

- (void)publicContactRequestUnconfirmed:(NSString *)managerId walletId:(NSString *)walletId senderIdentityId:(NSString *)senderIdentityId recipientIdentityId:(NSString *)recipientIdentityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl publicContactRequestUnconfirmed:managerId walletId:walletId senderIdentityId:senderIdentityId recipientIdentityId:recipientIdentityId resolve:resolve reject:reject];
}

// MARK: - Payments

- (void)sendDashPayPayment:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl sendDashPayPayment:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)contactPaymentSpendableBalance:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl contactPaymentSpendableBalance:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)refreshDashPayPayments:(NSString *)managerId walletId:(NSString *)walletId identityId:(NSString *)identityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl refreshDashPayPayments:managerId walletId:walletId identityId:identityId resolve:resolve reject:reject];
}

- (void)dashPayPayments:(NSString *)managerId ownerIdentityId:(NSString *)ownerIdentityId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl dashPayPayments:managerId ownerIdentityId:ownerIdentityId resolve:resolve reject:reject];
}

// MARK: - Invitations

- (void)invitationDuffsLimits:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl invitationDuffsLimits:resolve reject:reject];
}

- (void)invitationMinimumDuffs:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl invitationMinimumDuffs:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)createInvitation:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl createInvitation:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)parseInvitation:(NSString *)managerId walletId:(NSString *)walletId uri:(NSString *)uri resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl parseInvitation:managerId walletId:walletId uri:uri resolve:resolve reject:reject];
}

- (void)invitations:(NSString *)managerId walletId:(NSString *)walletId resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl invitations:managerId walletId:walletId resolve:resolve reject:reject];
}

- (void)claimInvitation:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl claimInvitation:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)claimInvitationWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl claimInvitationWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)reclaimInvitationAsTopUp:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl reclaimInvitationAsTopUp:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)reclaimInvitationAsTopUpWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl reclaimInvitationAsTopUpWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)reclaimInvitationAsNewIdentity:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl reclaimInvitationAsNewIdentity:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)reclaimInvitationAsNewIdentityWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl reclaimInvitationAsNewIdentityWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

@end
