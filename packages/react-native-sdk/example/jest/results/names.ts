/**
 * What the native mock resolves with in `__tests__/Coverage.test.tsx`, per
 * call of the package's `names.ts`, where a screen's fill-in reads the result
 * (a list, an object). Every call not listed in any `results/*.ts` resolves
 * `null`.
 */
import { written } from './evidence';

const DOC = 'dd'.repeat(32);
const ID = 'bb'.repeat(32);
const B58 = '4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF';

const marketplaceName = {
  documentId: DOC,
  ownerId: ID,
  recordsIdentityId: ID,
  label: 'Alice',
  normalizedLabel: 'a11ce',
  priceCredits: '150000000000',
  createdAtMs: '1765000000000',
  updatedAtMs: null,
  transferredAtMs: null,
};

const username = {
  label: 'Alice',
  normalizedLabel: 'a11ce',
  fullName: 'Alice.dash',
  ownerId: B58,
  recordsIdentityId: B58,
};

export const RESULTS: Readonly<Record<string, unknown>> = {
  dpnsCheckAvailability: {
    available: true,
    valid: true,
    isContested: false,
    normalizedLabel: 'a11ce',
    message: 'available',
  },
  dpnsContestFundToJoin: '10000000000',
  registerDpnsName: 'alice.dash',
  identityDpnsNames: [
    {
      label: 'Alice',
      normalizedLabel: 'a11ce',
      parentDomainName: 'dash',
      normalizedParentDomainName: 'dash',
      acquiredAt: '1765000000000',
      documentId: DOC,
      priceCredits: null,
      saleStatus: 'owned',
      counterpartyId: null,
    },
  ],
  contestedDpnsNames: { labels: ['b0b'], refreshedCount: 1 },
  dpnsNameGiveUpChoices: { documentId: DOC, canDelete: false, canTombstone: true },
  dpnsGiveUpClearsMainName: false,
  myDpnsMarketplaceNames: [
    {
      documentId: DOC,
      walletIdentityId: ID,
      label: 'Alice',
      normalizedLabel: 'a11ce',
      priceCredits: '150000000000',
      status: 'owned',
      counterpartyId: null,
      createdAtMs: null,
      updatedAtMs: null,
      transferredAtMs: null,
      lastSyncedAtMs: '1765000000000',
    },
  ],
  searchDpnsMarketplace: [marketplaceName],
  dpnsMarketplaceNameState: marketplaceName,
  dpnsNameHistory: [
    { kind: 'registered', atMs: '1765000000000', blockHeight: null, priceCredits: null, fromId: null, toId: null },
    { kind: 'purchased', atMs: '1765000000001', blockHeight: '774044', priceCredits: '5000', fromId: ID, toId: DOC },
  ],
  setDpnsNamePrice: marketplaceName,
  delistDpnsName: marketplaceName,
  transferDpnsName: marketplaceName,
  purchaseDpnsName: marketplaceName,
  syncDpnsMarketplace: {
    tracked: 1,
    added: [{ identityId: ID, label: 'Alice' }],
    departed: [],
    pricesChanged: [],
    syncUnixMs: '1765000000000',
  },
  dpnsLastSyncUnixSeconds: '1765000000',
  dpnsGetUsernames: [username],
  dpnsSearch: [username],
  dpnsGetAllContestedUsernames: ['a11ce', 'b0b'],
  // A registration's evidence: the preorder, then the domain.
  registerDpnsNameWithWaitResult: {
    value: 'alice.dash',
    evidence: {
      kind: 'available',
      steps: [
        { step: 'dpns_preorder', wait: { kind: 'absent', reason: { type: 'earlierResultAdopted' } } },
        ...written('dpns_domain').steps,
      ],
    },
  },
  giveUpDpnsNameWithWaitResult: {
    value: { documentId: DOC, method: 'delete', tombstoneId: null },
    evidence: written('dpns_name_delete'),
  },
  setDpnsNamePriceWithWaitResult: { value: marketplaceName, evidence: written('document_set_price') },
  delistDpnsNameWithWaitResult: { value: marketplaceName, evidence: written('document_transfer') },
  transferDpnsNameWithWaitResult: { value: marketplaceName, evidence: written('document_transfer') },
  purchaseDpnsNameWithWaitResult: { value: marketplaceName, evidence: written('document_purchase') },
};
