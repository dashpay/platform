#import "DashSdkVoting.h"

// The Swift half of the module, compiled in the same pod (module SwiftDashSDK).
#if __has_include(<SwiftDashSDK/SwiftDashSDK-Swift.h>)
#import <SwiftDashSDK/SwiftDashSDK-Swift.h>
#else
#import "SwiftDashSDK-Swift.h"
#endif

// As in DashSdk.mm: React Native does not check an argument's type against
// the spec, so every argument goes to Swift as `id`, unread, and is checked
// there before anything else runs.

@implementation DashSdkVoting {
  DashSdkVotingImpl *_impl;
}

RCT_EXPORT_MODULE(DashSdkVoting)

+ (BOOL)requiresMainQueueSetup
{
  return NO;
}

- (instancetype)init
{
  if (self = [super init]) {
    _impl = [DashSdkVotingImpl new];
  }
  return self;
}

- (std::shared_ptr<facebook::react::TurboModule>)getTurboModule:
    (const facebook::react::ObjCTurboModule::InitParams &)params
{
  return std::make_shared<facebook::react::NativeDashSdkVotingSpecJSI>(params);
}

- (void)invalidate
{
  [_impl invalidate];
}

// MARK: - Emergency switches

- (void)fetchEmergencySwitches:(NSString *)managerId
                       resolve:(RCTPromiseResolveBlock)resolve
                        reject:(RCTPromiseRejectBlock)reject
{
  [_impl fetchEmergencySwitches:managerId resolve:resolve reject:reject];
}

// MARK: - Decision proposals

- (void)fetchDecisionProposal:(NSString *)managerId
                   proposalId:(NSString *)proposalId
                      resolve:(RCTPromiseResolveBlock)resolve
                       reject:(RCTPromiseRejectBlock)reject
{
  [_impl fetchDecisionProposal:managerId proposalId:proposalId resolve:resolve reject:reject];
}

- (void)listDecisionProposalsByEndDate:(NSString *)managerId
                                  args:(NSDictionary *)args
                               resolve:(RCTPromiseResolveBlock)resolve
                                reject:(RCTPromiseRejectBlock)reject
{
  [_impl listDecisionProposalsByEndDate:managerId args:args resolve:resolve reject:reject];
}

- (void)listDecisionProposalsByOwner:(NSString *)managerId
                             ownerId:(NSString *)ownerId
                                args:(NSDictionary *)args
                             resolve:(RCTPromiseResolveBlock)resolve
                              reject:(RCTPromiseRejectBlock)reject
{
  [_impl listDecisionProposalsByOwner:managerId ownerId:ownerId args:args resolve:resolve reject:reject];
}

- (void)listDecisionProposalsByCreatedAt:(NSString *)managerId
                                    args:(NSDictionary *)args
                                 resolve:(RCTPromiseResolveBlock)resolve
                                  reject:(RCTPromiseRejectBlock)reject
{
  [_impl listDecisionProposalsByCreatedAt:managerId args:args resolve:resolve reject:reject];
}

- (void)decisionProposalEndDate:(NSString *)managerId
             requestedEndDateMs:(NSString *)requestedEndDateMs
                        resolve:(RCTPromiseResolveBlock)resolve
                         reject:(RCTPromiseRejectBlock)reject
{
  [_impl decisionProposalEndDate:managerId requestedEndDateMs:requestedEndDateMs resolve:resolve reject:reject];
}

- (void)decisionProposalVotePollId:(NSString *)managerId
                        proposalId:(NSString *)proposalId
                           resolve:(RCTPromiseResolveBlock)resolve
                            reject:(RCTPromiseRejectBlock)reject
{
  [_impl decisionProposalVotePollId:managerId proposalId:proposalId resolve:resolve reject:reject];
}

- (void)decisionProposalVotePollState:(NSString *)managerId
                           proposalId:(NSString *)proposalId
                              resolve:(RCTPromiseResolveBlock)resolve
                               reject:(RCTPromiseRejectBlock)reject
{
  [_impl decisionProposalVotePollState:managerId proposalId:proposalId resolve:resolve reject:reject];
}

- (void)decisionProposalMasternodeVote:(NSString *)managerId
                            proposalId:(NSString *)proposalId
                             proTxHash:(NSString *)proTxHash
                               resolve:(RCTPromiseResolveBlock)resolve
                                reject:(RCTPromiseRejectBlock)reject
{
  [_impl decisionProposalMasternodeVote:managerId proposalId:proposalId proTxHash:proTxHash resolve:resolve reject:reject];
}

- (void)createDecisionProposal:(NSString *)managerId
                      walletId:(NSString *)walletId
               ownerIdentityId:(NSString *)ownerIdentityId
                        params:(NSDictionary *)params
                       resolve:(RCTPromiseResolveBlock)resolve
                        reject:(RCTPromiseRejectBlock)reject
{
  [_impl createDecisionProposal:managerId walletId:walletId ownerIdentityId:ownerIdentityId params:params resolve:resolve reject:reject];
}

- (void)createDecisionProposalWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId ownerIdentityId:(NSString *)ownerIdentityId params:(NSDictionary *)params resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl createDecisionProposalWithWaitResult:managerId walletId:walletId ownerIdentityId:ownerIdentityId params:params resolve:resolve reject:reject];
}

- (void)editDecisionProposal:(NSString *)managerId
                    walletId:(NSString *)walletId
             ownerIdentityId:(NSString *)ownerIdentityId
                  proposalId:(NSString *)proposalId
                        edit:(NSDictionary *)edit
                     resolve:(RCTPromiseResolveBlock)resolve
                      reject:(RCTPromiseRejectBlock)reject
{
  [_impl editDecisionProposal:managerId walletId:walletId ownerIdentityId:ownerIdentityId proposalId:proposalId edit:edit resolve:resolve reject:reject];
}

- (void)editDecisionProposalWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId ownerIdentityId:(NSString *)ownerIdentityId proposalId:(NSString *)proposalId edit:(NSDictionary *)edit resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl editDecisionProposalWithWaitResult:managerId walletId:walletId ownerIdentityId:ownerIdentityId proposalId:proposalId edit:edit resolve:resolve reject:reject];
}

- (void)castDecisionProposalVote:(NSString *)managerId
                      proposalId:(NSString *)proposalId
                          choice:(NSString *)choice
                           voter:(NSDictionary *)voter
                         resolve:(RCTPromiseResolveBlock)resolve
                          reject:(RCTPromiseRejectBlock)reject
{
  [_impl castDecisionProposalVote:managerId proposalId:proposalId choice:choice voter:voter resolve:resolve reject:reject];
}

- (void)castDecisionProposalVoteWithWaitResult:(NSString *)managerId
                                    proposalId:(NSString *)proposalId
                                        choice:(NSString *)choice
                                         voter:(NSDictionary *)voter
                                       resolve:(RCTPromiseResolveBlock)resolve
                                        reject:(RCTPromiseRejectBlock)reject
{
  [_impl castDecisionProposalVoteWithWaitResult:managerId proposalId:proposalId choice:choice voter:voter resolve:resolve reject:reject];
}

// MARK: - Multiple choice proposals

- (void)fetchMultipleChoiceProposal:(NSString *)managerId
                         proposalId:(NSString *)proposalId
                            resolve:(RCTPromiseResolveBlock)resolve
                             reject:(RCTPromiseRejectBlock)reject
{
  [_impl fetchMultipleChoiceProposal:managerId proposalId:proposalId resolve:resolve reject:reject];
}

- (void)listMultipleChoiceProposalsByOwner:(NSString *)managerId
                                   ownerId:(NSString *)ownerId
                                      args:(NSDictionary *)args
                                   resolve:(RCTPromiseResolveBlock)resolve
                                    reject:(RCTPromiseRejectBlock)reject
{
  [_impl listMultipleChoiceProposalsByOwner:managerId ownerId:ownerId args:args resolve:resolve reject:reject];
}

- (void)listMultipleChoiceProposalsByCreatedAt:(NSString *)managerId
                                          args:(NSDictionary *)args
                                       resolve:(RCTPromiseResolveBlock)resolve
                                        reject:(RCTPromiseRejectBlock)reject
{
  [_impl listMultipleChoiceProposalsByCreatedAt:managerId args:args resolve:resolve reject:reject];
}

- (void)multipleChoiceProposalVote:(NSString *)managerId
                        proposalId:(NSString *)proposalId
                           resolve:(RCTPromiseResolveBlock)resolve
                            reject:(RCTPromiseRejectBlock)reject
{
  [_impl multipleChoiceProposalVote:managerId proposalId:proposalId resolve:resolve reject:reject];
}

- (void)multipleChoiceProposalKeptChoice:(NSString *)managerId
                              proposalId:(NSString *)proposalId
                                 resolve:(RCTPromiseResolveBlock)resolve
                                  reject:(RCTPromiseRejectBlock)reject
{
  [_impl multipleChoiceProposalKeptChoice:managerId proposalId:proposalId resolve:resolve reject:reject];
}

- (void)multipleChoiceProposalMasternodeVote:(NSString *)managerId
                                  proposalId:(NSString *)proposalId
                                   proTxHash:(NSString *)proTxHash
                                     resolve:(RCTPromiseResolveBlock)resolve
                                      reject:(RCTPromiseRejectBlock)reject
{
  [_impl multipleChoiceProposalMasternodeVote:managerId proposalId:proposalId proTxHash:proTxHash resolve:resolve reject:reject];
}

- (void)multipleChoiceProposalProcessingFee:(NSString *)managerId
                                    resolve:(RCTPromiseResolveBlock)resolve
                                     reject:(RCTPromiseRejectBlock)reject
{
  [_impl multipleChoiceProposalProcessingFee:managerId resolve:resolve reject:reject];
}

- (void)multipleChoiceProposalChoiceFundToJoin:(NSString *)managerId
                                    proposalId:(NSString *)proposalId
                                       resolve:(RCTPromiseResolveBlock)resolve
                                        reject:(RCTPromiseRejectBlock)reject
{
  [_impl multipleChoiceProposalChoiceFundToJoin:managerId proposalId:proposalId resolve:resolve reject:reject];
}

- (void)createMultipleChoiceProposal:(NSString *)managerId
                            walletId:(NSString *)walletId
                     ownerIdentityId:(NSString *)ownerIdentityId
                              params:(NSDictionary *)params
                             resolve:(RCTPromiseResolveBlock)resolve
                              reject:(RCTPromiseRejectBlock)reject
{
  [_impl createMultipleChoiceProposal:managerId walletId:walletId ownerIdentityId:ownerIdentityId params:params resolve:resolve reject:reject];
}

- (void)createMultipleChoiceProposalWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId ownerIdentityId:(NSString *)ownerIdentityId params:(NSDictionary *)params resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl createMultipleChoiceProposalWithWaitResult:managerId walletId:walletId ownerIdentityId:ownerIdentityId params:params resolve:resolve reject:reject];
}

- (void)editMultipleChoiceProposal:(NSString *)managerId
                          walletId:(NSString *)walletId
                   ownerIdentityId:(NSString *)ownerIdentityId
                        proposalId:(NSString *)proposalId
                              edit:(NSDictionary *)edit
                           resolve:(RCTPromiseResolveBlock)resolve
                            reject:(RCTPromiseRejectBlock)reject
{
  [_impl editMultipleChoiceProposal:managerId walletId:walletId ownerIdentityId:ownerIdentityId proposalId:proposalId edit:edit resolve:resolve reject:reject];
}

- (void)editMultipleChoiceProposalWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId ownerIdentityId:(NSString *)ownerIdentityId proposalId:(NSString *)proposalId edit:(NSDictionary *)edit resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl editMultipleChoiceProposalWithWaitResult:managerId walletId:walletId ownerIdentityId:ownerIdentityId proposalId:proposalId edit:edit resolve:resolve reject:reject];
}

- (void)enterMultipleChoiceProposalChoice:(NSString *)managerId
                                 walletId:(NSString *)walletId
                          ownerIdentityId:(NSString *)ownerIdentityId
                               proposalId:(NSString *)proposalId
                                   params:(NSDictionary *)params
                                  resolve:(RCTPromiseResolveBlock)resolve
                                   reject:(RCTPromiseRejectBlock)reject
{
  [_impl enterMultipleChoiceProposalChoice:managerId walletId:walletId ownerIdentityId:ownerIdentityId proposalId:proposalId params:params resolve:resolve reject:reject];
}

- (void)enterMultipleChoiceProposalChoiceWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId ownerIdentityId:(NSString *)ownerIdentityId proposalId:(NSString *)proposalId params:(NSDictionary *)params resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl enterMultipleChoiceProposalChoiceWithWaitResult:managerId walletId:walletId ownerIdentityId:ownerIdentityId proposalId:proposalId params:params resolve:resolve reject:reject];
}

- (void)castMultipleChoiceProposalVote:(NSString *)managerId
                            proposalId:(NSString *)proposalId
                                choice:(NSDictionary *)choice
                                 voter:(NSDictionary *)voter
                               resolve:(RCTPromiseResolveBlock)resolve
                                reject:(RCTPromiseRejectBlock)reject
{
  [_impl castMultipleChoiceProposalVote:managerId proposalId:proposalId choice:choice voter:voter resolve:resolve reject:reject];
}

- (void)castMultipleChoiceProposalVoteWithWaitResult:(NSString *)managerId
                                          proposalId:(NSString *)proposalId
                                              choice:(NSDictionary *)choice
                                               voter:(NSDictionary *)voter
                                             resolve:(RCTPromiseResolveBlock)resolve
                                              reject:(RCTPromiseRejectBlock)reject
{
  [_impl castMultipleChoiceProposalVoteWithWaitResult:managerId proposalId:proposalId choice:choice voter:voter resolve:resolve reject:reject];
}

// MARK: - Contested resources (DPNS contests)

- (void)normalizeDpnsLabel:(NSString *)managerId
                     label:(NSString *)label
                   resolve:(RCTPromiseResolveBlock)resolve
                    reject:(RCTPromiseRejectBlock)reject
{
  [_impl normalizeDpnsLabel:managerId label:label resolve:resolve reject:reject];
}

- (void)contestedIndexValueText:(NSString *)value
                        resolve:(RCTPromiseResolveBlock)resolve
                         reject:(RCTPromiseRejectBlock)reject
{
  [_impl contestedIndexValueText:value resolve:resolve reject:reject];
}

- (void)fetchContestVoteState:(NSString *)managerId
                     walletId:(NSString *)walletId
                   identityId:(NSString *)identityId
                        label:(NSString *)label
                      resolve:(RCTPromiseResolveBlock)resolve
                       reject:(RCTPromiseRejectBlock)reject
{
  [_impl fetchContestVoteState:managerId walletId:walletId identityId:identityId label:label resolve:resolve reject:reject];
}

- (void)castContestedResourceVote:(NSString *)managerId
                             args:(NSDictionary *)args
                          resolve:(RCTPromiseResolveBlock)resolve
                           reject:(RCTPromiseRejectBlock)reject
{
  [_impl castContestedResourceVote:managerId args:args resolve:resolve reject:reject];
}

- (void)castContestedResourceVoteWithWaitResult:(NSString *)managerId
                                           args:(NSDictionary *)args
                                        resolve:(RCTPromiseResolveBlock)resolve
                                         reject:(RCTPromiseRejectBlock)reject
{
  [_impl castContestedResourceVoteWithWaitResult:managerId args:args resolve:resolve reject:reject];
}

- (void)castMasternodeContestedResourceVote:(NSString *)managerId
                                   walletId:(NSString *)walletId
                                       args:(NSDictionary *)args
                                    resolve:(RCTPromiseResolveBlock)resolve
                                     reject:(RCTPromiseRejectBlock)reject
{
  [_impl castMasternodeContestedResourceVote:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

- (void)castMasternodeContestedResourceVoteWithWaitResult:(NSString *)managerId walletId:(NSString *)walletId args:(NSDictionary *)args resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject
{
  [_impl castMasternodeContestedResourceVoteWithWaitResult:managerId walletId:walletId args:args resolve:resolve reject:reject];
}

// MARK: - Masternode voting keys

- (void)masternodeVotingAddress:(NSString *)managerId
                     privateKey:(NSString *)privateKey
                        resolve:(RCTPromiseResolveBlock)resolve
                         reject:(RCTPromiseRejectBlock)reject
{
  [_impl masternodeVotingAddress:managerId privateKey:privateKey resolve:resolve reject:reject];
}

- (void)loadMasternodeForVoting:(NSString *)managerId
                      proTxHash:(NSString *)proTxHash
                  votingAddress:(NSString *)votingAddress
                        resolve:(RCTPromiseResolveBlock)resolve
                         reject:(RCTPromiseRejectBlock)reject
{
  [_impl loadMasternodeForVoting:managerId proTxHash:proTxHash votingAddress:votingAddress resolve:resolve reject:reject];
}

- (void)checkMasternodeVotingKey:(NSString *)managerId
                       proTxHash:(NSString *)proTxHash
                   votingAddress:(NSString *)votingAddress
                         resolve:(RCTPromiseResolveBlock)resolve
                          reject:(RCTPromiseRejectBlock)reject
{
  [_impl checkMasternodeVotingKey:managerId proTxHash:proTxHash votingAddress:votingAddress resolve:resolve reject:reject];
}

- (void)loadAndStoreMasternodeIdentity:(NSString *)managerId
                                  args:(NSDictionary *)args
                               resolve:(RCTPromiseResolveBlock)resolve
                                reject:(RCTPromiseRejectBlock)reject
{
  [_impl loadAndStoreMasternodeIdentity:managerId args:args resolve:resolve reject:reject];
}

- (void)storedMasternodeVoters:(NSString *)managerId
                       resolve:(RCTPromiseResolveBlock)resolve
                        reject:(RCTPromiseRejectBlock)reject
{
  [_impl storedMasternodeVoters:managerId resolve:resolve reject:reject];
}

- (void)storedMasternodeVotingAddress:(NSString *)managerId
                                voter:(NSDictionary *)voter
                              resolve:(RCTPromiseResolveBlock)resolve
                               reject:(RCTPromiseRejectBlock)reject
{
  [_impl storedMasternodeVotingAddress:managerId voter:voter resolve:resolve reject:reject];
}

- (void)storeMasternodeKey:(NSString *)managerId
                identityId:(NSString *)identityId
                   keyType:(NSString *)keyType
                privateKey:(NSString *)privateKey
                   resolve:(RCTPromiseResolveBlock)resolve
                    reject:(RCTPromiseRejectBlock)reject
{
  [_impl storeMasternodeKey:managerId identityId:identityId keyType:keyType privateKey:privateKey resolve:resolve reject:reject];
}

// MARK: - Voting queries

- (void)contestedResources:(NSString *)managerId
                      args:(NSDictionary *)args
                   resolve:(RCTPromiseResolveBlock)resolve
                    reject:(RCTPromiseRejectBlock)reject
{
  [_impl contestedResources:managerId args:args resolve:resolve reject:reject];
}

- (void)contestedResourceVoteState:(NSString *)managerId
                              args:(NSDictionary *)args
                           resolve:(RCTPromiseResolveBlock)resolve
                            reject:(RCTPromiseRejectBlock)reject
{
  [_impl contestedResourceVoteState:managerId args:args resolve:resolve reject:reject];
}

- (void)contestedResourceVotersForIdentity:(NSString *)managerId
                                      args:(NSDictionary *)args
                                   resolve:(RCTPromiseResolveBlock)resolve
                                    reject:(RCTPromiseRejectBlock)reject
{
  [_impl contestedResourceVotersForIdentity:managerId args:args resolve:resolve reject:reject];
}

- (void)contestedResourceIdentityVotes:(NSString *)managerId
                                  args:(NSDictionary *)args
                               resolve:(RCTPromiseResolveBlock)resolve
                                reject:(RCTPromiseRejectBlock)reject
{
  [_impl contestedResourceIdentityVotes:managerId args:args resolve:resolve reject:reject];
}

- (void)votePollsByEndDate:(NSString *)managerId
                      args:(NSDictionary *)args
                   resolve:(RCTPromiseResolveBlock)resolve
                    reject:(RCTPromiseRejectBlock)reject
{
  [_impl votePollsByEndDate:managerId args:args resolve:resolve reject:reject];
}

@end
