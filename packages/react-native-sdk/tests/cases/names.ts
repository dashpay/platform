/**
 * Forwarding cases of `names.ts` (native module `DashSdkNames`), run by
 * `tests/forwarding.test.ts`.
 */
import { C, forward, I, M, W, written } from '../helpers/forwarding';
import type { ForwardCase } from '../helpers/forwarding';
import type { WalletWriteEvidenceResult } from '../../src/tokens';

const DOC = 'dd'.repeat(32);
const B58 = '4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF';

/**
 * A registration that revealed a preorder an earlier call sent: its preorder
 * step has no wait of this call, then the domain's wait.
 */
const registered: WalletWriteEvidenceResult = {
  kind: 'available',
  steps: [
    { step: 'dpns_preorder', wait: { kind: 'absent', reason: { type: 'earlierResultAdopted' } } },
    ...(written('dpns_domain') as Extract<WalletWriteEvidenceResult, { kind: 'available' }>).steps,
  ],
};

const marketplaceName = {
  documentId: DOC,
  ownerId: I,
  recordsIdentityId: I,
  label: 'Alice',
  normalizedLabel: 'a11ce',
  priceCredits: '150000000000',
  createdAtMs: '1765000000000',
  updatedAtMs: null,
  transferredAtMs: null,
};

const nameState = {
  documentId: DOC,
  walletIdentityId: I,
  label: 'Alice',
  normalizedLabel: 'a11ce',
  priceCredits: null,
  status: 'sold',
  counterpartyId: C,
  createdAtMs: '1765000000000',
  updatedAtMs: '1765000000001',
  transferredAtMs: '1765000000002',
  lastSyncedAtMs: '1765000000003',
};

const storedName = {
  label: 'Alice',
  normalizedLabel: 'a11ce',
  parentDomainName: 'dash',
  normalizedParentDomainName: 'dash',
  acquiredAt: '0',
  documentId: null,
  priceCredits: null,
  saleStatus: null,
  counterpartyId: null,
};

const username = {
  label: 'Alice',
  normalizedLabel: 'a11ce',
  fullName: 'Alice.dash',
  ownerId: B58,
  recordsIdentityId: null,
};

const giveUpArgs = { ownerIdentityId: I, name: 'alice', expectedDocumentId: DOC, method: 'tombstone' as const };

/** The calls of `names.ts`, over the native module `DashSdkNames`. */
export const cases: ForwardCase[] = [
  // Background DPNS sync
  forward('startDpnsSync', [M], 'startDpnsSync', [M], undefined),
  forward('stopDpnsSync', [M], 'stopDpnsSync', [M], undefined),
  forward('isDpnsSyncRunning', [M], 'isDpnsSyncRunning', [M], true),
  forward('isDpnsSyncing', [M], 'isDpnsSyncing', [M], false),
  forward('setDpnsSyncInterval', [M, '60'], 'setDpnsSyncInterval', [M, '60'], undefined),
  forward('setDpnsSyncInterval', [M, '0'], 'setDpnsSyncInterval', [M, '0'], undefined, 'a value an SDK refuses is passed unchanged'),
  forward('dpnsSyncNow', [M], 'dpnsSyncNow', [M], { success: 1, errors: 0, syncUnixSeconds: '1765000000' }),
  forward('dpnsLastSyncUnixSeconds', [M], 'dpnsLastSyncUnixSeconds', [M], '0'),

  // Registration
  forward('dpnsCheckAvailability', [M, 'alice'], 'dpnsCheckAvailability', [M, 'alice'], {
    available: true,
    valid: null,
    isContested: null,
    normalizedLabel: null,
    message: null,
  }),
  forward('dpnsContestFundToJoin', [M, 'alice'], 'dpnsContestFundToJoin', [M, 'alice'], '10000000000'),
  forward('dpnsContestFundToJoin', [M, 'alice-long-name-x'], 'dpnsContestFundToJoin', [M, 'alice-long-name-x'], null, 'no contest'),
  forward('registerDpnsName', [M, W, I, 'alice'], 'registerDpnsName', [M, W, I, 'alice', null], 'alice.dash', 'no fund cap: null'),
  forward(
    'registerDpnsNameWithWaitResult',
    [M, W, I, 'alice'],
    'registerDpnsNameWithWaitResult',
    [M, W, I, 'alice', null],
    { value: 'alice.dash', evidence: registered },
    'no fund cap: null',
  ),
  forward(
    'registerDpnsName',
    [M, W, I, 'alice', '10000000000'],
    'registerDpnsName',
    [M, W, I, 'alice', '10000000000'],
    'alice.dash',
    'with a fund cap',
  ),

  // An identity's names
  forward('identityDpnsNames', [M, I], 'identityDpnsNames', [M, I], [storedName]),
  forward('syncDpnsNames', [M, W, I], 'syncDpnsNames', [M, W, I], 2),
  forward('contestedDpnsNames', [M, W, I], 'contestedDpnsNames', [M, W, I], { labels: ['a11ce'], refreshedCount: 1 }),

  // Giving a name up
  forward('dpnsNameGiveUpChoices', [M, W, I, 'alice'], 'dpnsNameGiveUpChoices', [M, W, I, 'alice'], {
    documentId: DOC,
    canDelete: false,
    canTombstone: true,
  }),
  forward('giveUpDpnsName', [M, W, giveUpArgs], 'giveUpDpnsName', [M, W, giveUpArgs], {
    documentId: DOC,
    method: 'tombstone',
    tombstoneId: C,
  }),
  forward(
    'giveUpDpnsNameWithWaitResult',
    [M, W, giveUpArgs],
    'giveUpDpnsNameWithWaitResult',
    [M, W, giveUpArgs],
    {
      value: {
        documentId: DOC,
        method: 'tombstone',
        tombstoneId: C,
      },
      evidence: written('dpns_name_tombstone'),
    },
  ),
  forward('dpnsGiveUpClearsMainName', [M, 'Alice', 'a11ce'], 'dpnsGiveUpClearsMainName', [M, 'Alice', 'a11ce'], true),
  forward('dpnsGiveUpClearsMainName', [M, null, 'alice'], 'dpnsGiveUpClearsMainName', [M, null, 'alice'], false, 'no main name'),

  // Marketplace
  forward('myDpnsMarketplaceNames', [M, W], 'myDpnsMarketplaceNames', [M, W, null], [nameState], 'every identity: null'),
  forward('myDpnsMarketplaceNames', [M, W, I], 'myDpnsMarketplaceNames', [M, W, I], [nameState], 'one identity'),
  forward('searchDpnsMarketplace', [M, W, 'al'], 'searchDpnsMarketplace', [M, W, 'al', null, null], [marketplaceName], 'defaults: null'),
  forward(
    'searchDpnsMarketplace',
    [M, W, '', 50, DOC],
    'searchDpnsMarketplace',
    [M, W, '', 50, DOC],
    [],
    'a page after a document',
  ),
  forward('dpnsMarketplaceNameState', [M, W, 'alice'], 'dpnsMarketplaceNameState', [M, W, 'alice'], marketplaceName),
  forward('dpnsMarketplaceNameState', [M, W, 'nobody'], 'dpnsMarketplaceNameState', [M, W, 'nobody'], null, 'not registered'),
  forward('dpnsNameHistory', [M, W, 'alice'], 'dpnsNameHistory', [M, W, 'alice'], [
    { kind: 'purchased', atMs: '1765000000000', blockHeight: '774044', priceCredits: '5000', fromId: I, toId: C },
  ]),
  forward(
    'setDpnsNamePrice',
    [M, W, I, 'alice', '150000000000'],
    'setDpnsNamePrice',
    [M, W, I, 'alice', '150000000000'],
    marketplaceName,
  ),
  forward(
    'setDpnsNamePriceWithWaitResult',
    [M, W, I, 'alice', '150000000000'],
    'setDpnsNamePriceWithWaitResult',
    [M, W, I, 'alice', '150000000000'],
    { value: marketplaceName, evidence: written('document_set_price') },
  ),
  forward('delistDpnsName', [M, W, I, 'alice'], 'delistDpnsName', [M, W, I, 'alice'], marketplaceName),
  forward(
    'delistDpnsNameWithWaitResult',
    [M, W, I, 'alice'],
    'delistDpnsNameWithWaitResult',
    [M, W, I, 'alice'],
    { value: marketplaceName, evidence: written('document_transfer') },
  ),
  forward('transferDpnsName', [M, W, I, 'alice', C], 'transferDpnsName', [M, W, I, 'alice', C], marketplaceName),
  forward(
    'transferDpnsNameWithWaitResult',
    [M, W, I, 'alice', C],
    'transferDpnsNameWithWaitResult',
    [M, W, I, 'alice', C],
    { value: marketplaceName, evidence: written('document_transfer') },
  ),
  forward(
    'purchaseDpnsName',
    [M, W, C, 'alice', '150000000000'],
    'purchaseDpnsName',
    [M, W, C, 'alice', '150000000000'],
    marketplaceName,
  ),
  forward(
    'purchaseDpnsNameWithWaitResult',
    [M, W, C, 'alice', '150000000000'],
    'purchaseDpnsNameWithWaitResult',
    [M, W, C, 'alice', '150000000000'],
    { value: marketplaceName, evidence: written('document_purchase') },
  ),
  forward('syncDpnsMarketplace', [M, W], 'syncDpnsMarketplace', [M, W], {
    tracked: 1,
    added: [{ identityId: I, label: 'Alice' }],
    departed: [],
    pricesChanged: [],
    syncUnixMs: '1765000000000',
  }),

  // Queries
  forward('dpnsGetUsernames', [M, B58], 'dpnsGetUsernames', [M, B58, null], [username], 'default limit: null'),
  forward('dpnsGetUsernames', [M, B58, 5], 'dpnsGetUsernames', [M, B58, 5], [username], 'with a limit'),
  forward('dpnsResolve', [M, 'alice.dash'], 'dpnsResolve', [M, 'alice.dash'], B58),
  forward('dpnsSearch', [M, 'al'], 'dpnsSearch', [M, 'al', null], [username], 'default limit: null'),
  forward('dpnsSearch', [M, 'al', 0], 'dpnsSearch', [M, 'al', 0], [], 'a limit of 0 is passed unchanged'),
  forward('dpnsGetAllContestedUsernames', [M, 0], 'dpnsGetAllContestedUsernames', [M, 0, null], ['a11ce'], 'from the start'),
  forward(
    'dpnsGetAllContestedUsernames',
    [M, 10, 'a11ce'],
    'dpnsGetAllContestedUsernames',
    [M, 10, 'a11ce'],
    [],
    'after a label',
  ),
  forward('dpnsGetContestedVoteState', [M, 'alice'], 'dpnsGetContestedVoteState', [M, 'alice', null], {
    winner: null,
    blockInfo: null,
    contenders: [{ identifier: B58, votes: 'ResourceVote', voteCount: 3 }],
    abstainVotes: 0,
    lockVotes: null,
  }),
  forward(
    'dpnsGetContestedVotersForIdentity',
    [M, 'alice', B58],
    'dpnsGetContestedVotersForIdentity',
    [M, 'alice', B58, null],
    [{ voterId: B58 }],
  ),
  forward(
    'dpnsGetContestedVotersForIdentity',
    [M, 'alice', B58, 0],
    'dpnsGetContestedVotersForIdentity',
    [M, 'alice', B58, 0],
    [],
    'every voter: 0',
  ),
];
