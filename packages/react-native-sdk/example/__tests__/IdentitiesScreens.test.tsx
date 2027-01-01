/**
 * The identities screens: the fill-ins between calls (prepared keys into the
 * registration, derived keys into the keys to add, a looked-up name into the
 * recipient, a preview into the reviewed update), the registration progress
 * the app keeps, the list rows that open detail screens, Base58 defaults of
 * the queries, and the masked secrets. Each call press is still one native
 * call with the form's values.
 *
 * @format
 */

import {
  allByTestId,
  colourOf,
  inputValue,
  open,
  output,
  press,
  renderApp,
  settle,
  shownTestIds,
  text,
  type,
  unmountApp,
} from '../jest/harness';
import {
  nativeCalls,
  nativeModule,
  resetNativeModule,
} from '../jest/nativeDashSdkMock';
import { layOut, resetLayout } from '../jest/layout';
import { identitiesStore } from '../src/screens/identities/state';
import { base58OfHex } from '../src/screens/identities/format';

const W = 'aa'.repeat(32);
const I = 'bb'.repeat(32);
const KEY = {
  keyId: 0,
  keyType: 0,
  purpose: 0,
  securityLevel: 0,
  publicKey: '02'.concat('ab'.repeat(32)),
  readOnly: false,
  contractBounds: null,
  totalBudget: null,
  expiresAt: null,
};

/** A `StoredIdentity` row of the wallet `W`. */
function storedRow(identityId: string) {
  return {
    identityId,
    walletId: W,
    identityIndex: 2,
    balance: '5',
    revision: '1',
    isLocal: true,
    alias: null,
    dpnsName: null,
    mainDpnsName: null,
    identityType: 'User',
    createdAt: '1',
    lastUpdated: '1',
    lastSyncedAt: null,
  };
}

beforeEach(async () => {
  resetNativeModule();
  resetLayout();
  identitiesStore.reset();
  await renderApp();
  await type('session-managerId-input', 'm');
  await type('session-walletId-input', W);
  await type('session-identityId-input', I);
});

afterEach(unmountApp);

test('a registration takes the keys prepared at a typed slot and the DashPay pair derived key by key, and its progress is listed', async () => {
  nativeModule.prepareNewIdentityKeys.mockResolvedValue({
    identityIndex: 4,
    keys: [KEY],
    takesClassicalDashPayKeys: true,
    fundingMinimumCredits: null,
  });
  nativeModule.deriveAndStoreIdentityKey.mockResolvedValue({
    publicKey: '03'.concat('cd'.repeat(32)),
    derivationPath: null,
  });
  let finish: (id: string) => void = () => {};
  nativeModule.registerIdentityWithFunding.mockImplementation(
    () =>
      new Promise(resolve => {
        finish = resolve;
      }),
  );

  await open('identity-create');
  await type('prepareNewIdentityKeys-identityIndex-input', '4');
  await press('prepareNewIdentityKeys-button');
  expect(JSON.parse(inputValue('identity-create-keys-input'))).toStrictEqual([KEY]);

  // The pair's slot follows the own keys, bound to DashPay's contactRequest.
  await press('identity-create-derive-encryption');
  expect(shownTestIds().has('screen-identity-key-derive')).toBe(true);
  expect(inputValue('deriveAndStoreIdentityKey-keyId-input')).toBe('1');
  await press('deriveAndStoreIdentityKey-button');
  expect(nativeCalls().deriveAndStoreIdentityKey).toStrictEqual([
    ['m', W, { identityIndex: 4, keyId: 1, keyType: 0, purpose: 1, securityLevel: 3 }],
  ]);
  await press('back-button');
  await press('identity-create-add-staged-button');
  const keys = JSON.parse(inputValue('identity-create-keys-input'));
  expect(keys).toHaveLength(2);
  expect(keys[1]).toStrictEqual({
    keyId: 1,
    keyType: 0,
    purpose: 1,
    securityLevel: 3,
    publicKey: '03'.concat('cd'.repeat(32)),
    readOnly: false,
    contractBounds: {
      kind: 'singleContractDocumentType',
      id: 'a2a1b4ac6fef22ea2a1a68e8123644b357875f6b412c18109281c146e7b271bc',
      documentTypeName: 'contactRequest',
    },
    totalBudget: null,
    expiresAt: null,
  });

  await type('registerIdentityWithFunding-amountDuffs-input', '250000');
  await press('registerIdentityWithFunding-button');
  expect(nativeCalls().registerIdentityWithFunding).toStrictEqual([
    ['m', W, { amountDuffs: '250000', accountIndex: 0, identityIndex: 4, keys }],
  ]);
  expect(text('registrations-row-0-title')).toContain('core, slot 4: registering');

  await settle(() => finish(I));
  expect(text('registrations-row-0-title')).toContain('registered');
  expect(output('registerIdentityWithFunding')).toStrictEqual({ call: 1, ok: true, value: I });
});

test('a registration takes the slot and keys the wallet provisioned, and the resume keeps the lock\'s slot', async () => {
  const pair = {
    ...KEY,
    keyId: 1,
    purpose: 1,
    securityLevel: 3,
    publicKey: '03'.concat('cd'.repeat(32)),
    contractBounds: {
      kind: 'singleContractDocumentType',
      id: 'a2a1b4ac6fef22ea2a1a68e8123644b357875f6b412c18109281c146e7b271bc',
      documentTypeName: 'contactRequest',
    },
  };
  nativeModule.provisionNewIdentity.mockResolvedValue({
    identityIndex: 3,
    keys: [KEY, pair],
    takesClassicalDashPayKeys: true,
    includesClassicalDashPayKeys: true,
    fundingMinimumCredits: '241000',
  });
  nativeModule.registerIdentityWithFunding.mockResolvedValue(I);

  // Opened from a tracked lock at slot 6: the resume keeps that slot.
  await open('identity-create', { identityIndex: '6' });
  await press('provisionNewIdentity-withClassicalDashPayKeys-true');
  await press('provisionNewIdentity-button');

  expect(nativeCalls()).toStrictEqual({
    provisionNewIdentity: [['m', W, { withClassicalDashPayKeys: true }]],
  });
  expect(JSON.parse(inputValue('identity-create-keys-input'))).toStrictEqual([KEY, pair]);
  expect(inputValue('prepareNewIdentityKeys-identityIndex-input')).toBe('3');
  expect(inputValue('resumeIdentityWithAssetLock-keySetIndex-input')).toBe('6');

  await type('registerIdentityWithFunding-amountDuffs-input', '250000');
  await press('registerIdentityWithFunding-button');
  expect(nativeCalls().registerIdentityWithFunding).toStrictEqual([
    ['m', W, { amountDuffs: '250000', accountIndex: 0, identityIndex: 3, keys: [KEY, pair] }],
  ]);
  expect(text('registrations-row-0-title')).toContain('core, slot 3: registered');
});

test('the slot a provisioning filled in is given back with one release call, and only when pressed', async () => {
  nativeModule.provisionNewIdentity.mockResolvedValue({
    identityIndex: 5,
    keys: [KEY],
    takesClassicalDashPayKeys: false,
    includesClassicalDashPayKeys: false,
    fundingMinimumCredits: '210000',
  });
  nativeModule.releaseProvisionedIdentitySlot.mockResolvedValue(true);
  await open('identity-create');
  await press('provisionNewIdentity-button');
  // Each button is one call: provisioning again gives nothing back by itself.
  await press('provisionNewIdentity-button');
  expect(nativeCalls().releaseProvisionedIdentitySlot).toBeUndefined();

  await press('releaseProvisionedIdentitySlot-button');

  expect(nativeCalls().releaseProvisionedIdentitySlot).toStrictEqual([['m', W, 5]]);
  expect(output('releaseProvisionedIdentitySlot')).toStrictEqual({ call: 1, ok: true, value: true });
});

test('a failed registration is listed with its message', async () => {
  nativeModule.registerIdentityFromAddresses.mockRejectedValue(new Error('no inputs'));
  await open('identity-create');
  await type('prepareNewIdentityKeys-identityIndex-input', '0');
  await press('registerIdentityFromAddresses-button');
  expect(text('registrations-row-0-title')).toContain('addresses, slot 0: failed');
  expect(text('registrations-row-0-detail')).toBe('no inputs');
});

test('a stored identity row opens its detail and becomes the session identity', async () => {
  const other = 'cc'.repeat(32);
  nativeModule.storedIdentities.mockResolvedValue([
    {
      identityId: other,
      walletId: W,
      identityIndex: 2,
      balance: '5',
      revision: '1',
      isLocal: true,
      alias: null,
      dpnsName: 'bob',
      mainDpnsName: null,
      identityType: 'User',
      createdAt: '1',
      lastUpdated: '1',
      lastSyncedAt: null,
    },
  ]);
  await open('identities');
  await press('storedIdentities-button');
  expect(text('identities-row-0-title')).toContain('bob');

  await press('identities-row-0');
  expect(shownTestIds().has('screen-identity-detail')).toBe(true);
  expect(inputValue('session-identityId-input')).toBe(other);
  expect(text('identity-detail-id')).toBe(other);

  await press('refreshIdentity-button');
  expect(nativeCalls().refreshIdentity).toStrictEqual([['m', W, other]]);
});

test('should remove an opened identity through the manager it was listed under, after the session manager changed', async () => {
  const other = 'cc'.repeat(32);
  nativeModule.storedIdentities.mockResolvedValue([
    {
      identityId: other,
      walletId: W,
      identityIndex: 2,
      balance: '5',
      revision: '1',
      isLocal: true,
      alias: null,
      dpnsName: null,
      mainDpnsName: null,
      identityType: 'User',
      createdAt: '1',
      lastUpdated: '1',
      lastSyncedAt: null,
    },
  ]);
  await open('identities');
  await press('storedIdentities-button');
  await press('identities-row-0');
  await type('session-managerId-input', 'n');

  expect(text('identity-detail-manager')).toBe('manager m');
  await press('removeIdentityFromDevice-button');
  expect(nativeCalls().removeIdentityFromDevice).toStrictEqual([['m', other]]);
});

test('should remove a listed identity through the manager it was read under, when the session switched manager before the row was opened', async () => {
  const other = 'cc'.repeat(32);
  nativeModule.storedIdentities.mockResolvedValue([storedRow(other)]);
  await open('identities');
  await press('storedIdentities-button');
  expect(nativeCalls().storedIdentities).toStrictEqual([['m', W]]);
  await type('session-managerId-input', 'n');
  await type('session-walletId-input', 'ff'.repeat(32));

  await press('identities-row-0');
  expect(text('identity-detail-manager')).toBe('manager m');
  await press('refreshIdentity-button');
  await press('removeIdentityFromDevice-button');

  expect(nativeCalls().refreshIdentity).toStrictEqual([['m', W, other]]);
  expect(nativeCalls().removeIdentityFromDevice).toStrictEqual([['m', other]]);
});

test('should open a registered identity under the manager and wallet the registration used, after the session switched', async () => {
  nativeModule.registerIdentityFromAddresses.mockResolvedValue(I);
  await open('identity-create');
  await type('prepareNewIdentityKeys-identityIndex-input', '0');
  await type('identity-create-keys-input', JSON.stringify([KEY]));
  await press('registerIdentityFromAddresses-button');
  expect(text('registrations-row-0-title')).toContain('registered');
  await type('session-managerId-input', 'n');
  await type('session-walletId-input', 'ff'.repeat(32));

  await press('registrations-row-0');
  expect(shownTestIds().has('screen-identity-detail')).toBe(true);
  expect(text('identity-detail-manager')).toBe('manager m');
  await press('refreshIdentity-button');
  await press('removeIdentityFromDevice-button');

  expect(nativeCalls().refreshIdentity).toStrictEqual([['m', W, I]]);
  expect(nativeCalls().removeIdentityFromDevice).toStrictEqual([['m', I]]);
});

test('should show a listed identity whose manager was closed since, and offer no removal', async () => {
  const other = 'cc'.repeat(32);
  nativeModule.openManager.mockResolvedValueOnce('manager-a').mockResolvedValueOnce('manager-b');
  nativeModule.closeManager.mockResolvedValue(undefined);
  nativeModule.storedIdentities.mockResolvedValue([storedRow(other)]);
  await open('wallet');
  await press('openManager-button');
  await open('identities');
  await press('storedIdentities-button');
  expect(nativeCalls().storedIdentities).toStrictEqual([['manager-a', W]]);
  await open('wallet');
  await press('closeManager-button');
  await press('openManager-button');
  expect(inputValue('session-managerId-input')).toBe('manager-b');

  await open('identities');
  await press('identities-row-0');
  expect(text('identity-detail-manager')).toBe('manager manager-a (closed)');
  expect(shownTestIds().has('identity-detail-manager-closed')).toBe(true);
  expect(shownTestIds().has('removeIdentityFromDevice-button')).toBe(false);
  expect(nativeCalls().removeIdentityFromDevice).toBeUndefined();
});

test('should derive a key for an update under the identity\'s manager and wallet, and take in only that wallet\'s keys', async () => {
  const other = 'cc'.repeat(32);
  const derivedKey = '03'.concat('cd'.repeat(32));
  nativeModule.storedIdentities.mockResolvedValue([storedRow(other)]);
  nativeModule.deriveAndStoreIdentityKey.mockResolvedValue({ publicKey: derivedKey, derivationPath: null });
  nativeModule.updateIdentity.mockResolvedValue(undefined);
  await open('identities');
  await press('storedIdentities-button');
  await press('identities-row-0');
  await press('identity-detail-open-update');
  await type('session-managerId-input', 'n');
  await type('session-walletId-input', 'ff'.repeat(32));

  // A key derived from the session's new wallet stays out of this update.
  await open('identity-key-derive', { identityIndex: '9', keyId: '7' });
  await press('deriveAndStoreIdentityKey-button');
  await press('back-button');
  await press('identity-update-open-derive');
  expect(inputValue('deriveAndStoreIdentityKey-identityIndex-input')).toBe('2');
  await type('deriveAndStoreIdentityKey-keyId-input', '5');
  await press('deriveAndStoreIdentityKey-button');
  await press('back-button');
  await press('identity-update-add-staged-button');
  await press('updateIdentity-button');

  expect(nativeCalls().deriveAndStoreIdentityKey).toStrictEqual([
    ['n', 'ff'.repeat(32), { identityIndex: 9, keyId: 7, keyType: 0, purpose: 0, securityLevel: 2 }],
    ['m', W, { identityIndex: 2, keyId: 5, keyType: 0, purpose: 0, securityLevel: 2, identityId: other }],
  ]);
  const sent = nativeCalls().updateIdentity;
  expect(sent).toHaveLength(1);
  expect(sent[0].slice(0, 3)).toStrictEqual(['m', W, other]);
  const { addPublicKeys } = sent[0][3] as { addPublicKeys: unknown[] };
  expect(addPublicKeys).toHaveLength(1);
  expect(addPublicKeys[0]).toMatchObject({ keyId: 5, publicKey: derivedKey });
});

test('a resumable registration lock opens the create screen with its outpoint and slot', async () => {
  nativeModule.trackedAssetLocks.mockResolvedValue([
    {
      outPointTxid: 'ee'.repeat(32),
      outPointVout: 1,
      fundingType: 0,
      status: 2,
      registrationIndex: 6,
      instantLockPresent: true,
      chainLockHeight: 0,
      identityRecipient: null,
      identityRecipientUnassigned: false,
    },
  ]);
  await open('identities');
  await press('trackedAssetLocks-button');
  await press('assetLocks-row-0');

  expect(shownTestIds().has('screen-identity-create')).toBe(true);
  expect(inputValue('resumeIdentityWithAssetLock-outPointTxid-input')).toBe('ee'.repeat(32));
  expect(inputValue('resumeIdentityWithAssetLock-outPointVout-input')).toBe('1');
  expect(inputValue('prepareNewIdentityKeys-identityIndex-input')).toBe('6');
  expect(inputValue('resumeIdentityWithAssetLock-keySetIndex-input')).toBe('6');
});

test('an unfinished lock opens the screen its action asks for, and a lock nothing takes further can still be acknowledged', async () => {
  const unfinished = (txidByte: string, action: object) => ({
    outPointTxid: txidByte.repeat(32),
    outPointVout: 1,
    fundingType: 0,
    status: 1,
    amountDuffs: '50000000',
    action: { identityIndex: null, identityId: null, ...action },
    acknowledged: false,
  });
  nativeModule.unfinishedAssetLocks.mockResolvedValue([
    unfinished('e1', { kind: 'registerIdentity', identityIndex: 6 }),
    unfinished('e2', { kind: 'topUpIdentity', identityId: 'dd'.repeat(32) }),
    unfinished('e3', { kind: 'assignRecipient' }),
    unfinished('e4', { kind: 'registrationSlotTaken', identityIndex: 6 }),
    unfinished('e5', { kind: 'loadIdentity', identityIndex: 4 }),
  ]);
  nativeModule.refreshUnfinishedAssetLocks.mockResolvedValue({ readFailed: 0, notServed: 0 });
  nativeModule.acknowledgeUnfinishedAssetLock.mockResolvedValue(undefined);
  await open('identity-unfinished-locks');
  await press('unfinishedAssetLocks-button');

  await press('unfinishedLocks-row-0');
  await press('unfinishedLocks-next');
  expect(shownTestIds().has('screen-identity-create')).toBe(true);
  expect(inputValue('resumeIdentityWithAssetLock-outPointTxid-input')).toBe('e1'.repeat(32));
  expect(inputValue('resumeIdentityWithAssetLock-keySetIndex-input')).toBe('6');
  await press('back-button');

  await press('unfinishedLocks-row-1');
  await press('unfinishedLocks-next');
  expect(inputValue('identity-top-up-identityId-input')).toBe('dd'.repeat(32));
  expect(inputValue('identity-top-up-txid-input')).toBe('e2'.repeat(32));
  await press('back-button');

  // A lock that records no identity starts with none, not the session's.
  await press('unfinishedLocks-row-2');
  await press('unfinishedLocks-next');
  expect(inputValue('identity-top-up-identityId-input')).toBe('');
  await press('back-button');

  // The screen that can load the identity, not the one that previews keys.
  await press('unfinishedLocks-row-4');
  await press('unfinishedLocks-next');
  expect(shownTestIds().has('discoverIdentities-button')).toBe(true);
  await press('back-button');

  await press('unfinishedLocks-row-3');
  expect(shownTestIds().has('unfinishedLocks-next')).toBe(false);
  await press('acknowledgeUnfinishedAssetLock-button');
  expect(nativeCalls().acknowledgeUnfinishedAssetLock).toStrictEqual([
    ['m', W, { txid: 'e4'.repeat(32), vout: 1 }],
  ]);

  // A refresh can have used up a listed lock, so nothing read before it stays.
  await press('unfinishedLocks-row-0');
  await press('refreshUnfinishedAssetLocks-button');
  expect(shownTestIds().has('unfinishedLocks-row-0')).toBe(false);
  expect(shownTestIds().has('unfinishedLocks-next')).toBe(false);
  await press('unfinishedAssetLocks-button');
  expect(shownTestIds().has('unfinishedLocks-row-0')).toBe(true);

  // Another wallet: neither the list nor the chosen outpoint is kept.
  await type('session-walletId-input', 'ff'.repeat(32));
  expect(shownTestIds().has('unfinishedLocks-row-0')).toBe(false);
  expect(inputValue('acknowledgeUnfinishedAssetLock-txid-input')).toBe('');
});

test('a list of unfinished locks read before a refresh ended does not come back after it, and a chosen lock goes with its row', async () => {
  let answer: (rows: object[]) => void = () => {};
  nativeModule.unfinishedAssetLocks.mockImplementation(
    () =>
      new Promise(resolve => {
        answer = resolve;
      }),
  );
  nativeModule.refreshUnfinishedAssetLocks.mockResolvedValue({ readFailed: 0, notServed: 0 });
  const used = {
    outPointTxid: 'e1'.repeat(32),
    outPointVout: 1,
    fundingType: 0,
    status: 1,
    amountDuffs: '50000000',
    action: { kind: 'registerIdentity', identityIndex: 6, identityId: null },
    acknowledged: false,
  };
  await open('identity-unfinished-locks');
  await press('unfinishedAssetLocks-button');
  await press('refreshUnfinishedAssetLocks-button');
  await settle(() => answer([used]));
  expect(shownTestIds().has('unfinishedLocks-row-0')).toBe(false);

  // A read started after the refresh counts.
  await press('unfinishedAssetLocks-button');
  await settle(() => answer([used]));
  expect(shownTestIds().has('unfinishedLocks-row-0')).toBe(true);

  // A lock chosen while the list is read again goes with its row.
  await press('unfinishedAssetLocks-button');
  await press('unfinishedLocks-row-0');
  expect(shownTestIds().has('unfinishedLocks-next')).toBe(true);
  await settle(() => answer([]));
  expect(shownTestIds().has('unfinishedLocks-next')).toBe(false);
});

test('should open a top-up lock that records no recipient with an empty recipient, under the manager and wallet it was listed under', async () => {
  const recorded = 'dd'.repeat(32);
  const topUpLock = (txidByte: string, identityRecipient: string | null) => ({
    outPointTxid: txidByte.repeat(32),
    outPointVout: 0,
    fundingType: 1,
    status: 2,
    registrationIndex: 0,
    instantLockPresent: true,
    chainLockHeight: 0,
    identityRecipient,
    identityRecipientUnassigned: identityRecipient === null,
  });
  nativeModule.trackedAssetLocks.mockResolvedValue([
    topUpLock('e1', null),
    topUpLock('e2', recorded),
  ]);
  await open('identities');
  await press('trackedAssetLocks-button');
  // The session moves to another manager, wallet and identity after the read.
  await type('session-managerId-input', 'n');
  await type('session-walletId-input', 'ff'.repeat(32));
  await type('session-identityId-input', 'cc'.repeat(32));

  await press('assetLocks-row-0');
  expect(shownTestIds().has('screen-identity-top-up')).toBe(true);
  expect(inputValue('identity-top-up-identityId-input')).toBe('');
  expect(inputValue('identity-top-up-txid-input')).toBe('e1'.repeat(32));
  await type('identity-top-up-identityId-input', I);
  await press('assignTopUpRecipient-button');
  expect(nativeCalls().assignTopUpRecipient).toStrictEqual([
    [
      'm',
      W,
      {
        outPointTxid: 'e1'.repeat(32),
        outPointVout: 0,
        identityId: I,
        acknowledgeUnknownConsumption: false,
      },
    ],
  ]);
  await press('back-button');

  // A lock that records its recipient starts with that identity.
  await press('assetLocks-row-1');
  expect(inputValue('identity-top-up-identityId-input')).toBe(recorded);
  await press('back-button');

  // A top-up opened without a lock still starts with the session's identity.
  await open('identity-top-up');
  expect(inputValue('identity-top-up-identityId-input')).toBe('cc'.repeat(32));
});

test('should send a resume the prepared keys with the slot that derived them as its one slot', async () => {
  nativeModule.prepareNewIdentityKeys.mockResolvedValue({
    identityIndex: 6,
    keys: [KEY],
    takesClassicalDashPayKeys: false,
    fundingMinimumCredits: null,
  });
  nativeModule.resumeIdentityWithAssetLock.mockResolvedValue(I);
  await open('identity-create');
  await type('prepareNewIdentityKeys-identityIndex-input', '6');
  await press('prepareNewIdentityKeys-button');
  expect(inputValue('resumeIdentityWithAssetLock-keySetIndex-input')).toBe('6');
  await type('resumeIdentityWithAssetLock-outPointTxid-input', 'ee'.repeat(32));
  await type('resumeIdentityWithAssetLock-outPointVout-input', '1');
  await press('resumeIdentityWithAssetLock-button');

  expect(nativeCalls().resumeIdentityWithAssetLock).toStrictEqual([
    [
      'm',
      W,
      { outPointTxid: 'ee'.repeat(32), outPointVout: 1, keySet: { identityIndex: 6, keys: [KEY] } },
    ],
  ]);
});

test('a name is looked up with resolveName into the recipient, and the transfer sends the id', async () => {
  const bob = 'dd'.repeat(32);
  nativeModule.resolveName.mockResolvedValue(bob);
  await open('identity-transfer');
  await type('transferCredits-toIdentityId-input', 'bob');
  await press('transferCredits-lookup-button');
  expect(nativeCalls().resolveName).toStrictEqual([['m', W, 'bob']]);
  expect(inputValue('transferCredits-toIdentityId-input')).toBe(bob);
  expect(text('transferCredits-lookup-status')).toBe(`bob is ${bob}`);

  await type('transferCredits-amount-input', '1000');
  await press('transferCredits-button');
  expect(nativeCalls().transferCredits).toStrictEqual([
    ['m', W, { fromIdentityId: I, toIdentityId: bob, amount: '1000' }],
  ]);
});

test('should ignore a name lookup that answers after the recipient was edited', async () => {
  let answer: (id: string | null) => void = () => undefined;
  nativeModule.resolveName.mockReturnValue(
    new Promise<string | null>(resolve => {
      answer = resolve;
    }),
  );
  await open('identity-transfer');
  await type('transferCredits-toIdentityId-input', 'alice');
  await press('transferCredits-lookup-button');
  await type('transferCredits-toIdentityId-input', 'ee'.repeat(32));
  await settle(() => answer('dd'.repeat(32)));

  expect(inputValue('transferCredits-toIdentityId-input')).toBe('ee'.repeat(32));
  expect(text('transferCredits-lookup-status')).toBe('');
  await type('transferCredits-amount-input', '1');
  await press('transferCredits-button');
  expect(nativeCalls().transferCredits).toStrictEqual([
    ['m', W, { fromIdentityId: I, toIdentityId: 'ee'.repeat(32), amount: '1' }],
  ]);
});

test('should send each destination of a transfer to addresses by its storage bytes', async () => {
  const destinations = [{ destination: '02'.concat('22'.repeat(32)), credits: '5000' }];
  await open('identity-transfer');
  await type('transferCreditsToAddresses-destinations-input', JSON.stringify(destinations));
  await press('transferCreditsToAddresses-button');
  expect(nativeCalls().transferCreditsToAddresses).toStrictEqual([['m', W, I, destinations]]);
});

/** The evidence of a credit write's wait, as the native modules give it. */
const WRITE_EVIDENCE = {
  kind: 'available',
  steps: [
    {
      step: 'identity_top_up',
      wait: {
        kind: 'waited',
        evidence: {
          guarantee: { type: 'affectedState' },
          executionProved: true,
          ownerBalance: '100000000',
          metadata: {
            height: '42',
            coreChainLockedHeight: 900,
            epoch: 3,
            timeMs: '1734567890123',
            protocolVersion: 16,
            chainId: 'dashmate_local',
          },
          receipt: { blockHeight: '42', code: 0, gasUsed: '1200' },
          stateBeforeBlock: { type: 'notInResponse' },
        },
      },
    },
  ],
};

test('should show the value and the evidence of a credit write\'s wait, the evidence alone for a transfer and a withdrawal', async () => {
  nativeModule.topUpIdentityFromCoreWithWaitResult.mockResolvedValue({ value: '100000000', evidence: WRITE_EVIDENCE });
  nativeModule.transferCreditsWithWaitResult.mockResolvedValue({ kind: 'notWritten' });
  nativeModule.withdrawalPayout.mockResolvedValue({ coreFee: '27360000', payout: '0', minimum: '28360000' });
  nativeModule.withdrawCreditsWithWaitResult.mockResolvedValue({
    kind: 'available',
    steps: [
      { step: 'identity_credit_withdrawal', wait: { kind: 'absent', reason: { type: 'provedByLaterRead' } } },
    ],
  });

  await open('identity-top-up');
  await type('topUpIdentityFromCore-amountDuffs-input', '100000');
  await press('topUpIdentityFromCoreWithWaitResult-button');
  expect(output('topUpIdentityFromCoreWithWaitResult')).toStrictEqual({
    call: 1,
    ok: true,
    value: { value: '100000000', evidence: WRITE_EVIDENCE },
  });

  await open('identity-transfer');
  await type('transferCredits-toIdentityId-input', 'cc'.repeat(32));
  await type('transferCredits-amount-input', '1000');
  await press('transferCreditsWithWaitResult-button');
  // Missing evidence is a result: the transfer succeeded.
  expect(output('transferCreditsWithWaitResult')).toStrictEqual({ call: 1, ok: true, value: { kind: 'notWritten' } });

  await open('identity-withdraw');
  await type('withdrawCredits-amount-input', '200000');
  await type('withdrawCredits-toAddress-input', 'yAddress');
  await press('withdrawCreditsWithWaitResult-button');
  expect(output('withdrawCreditsWithWaitResult')).toMatchObject({ ok: true, value: { kind: 'available' } });

  expect(nativeCalls()).toStrictEqual({
    topUpIdentityFromCoreWithWaitResult: [['m', W, I, { amountDuffs: '100000', accountIndex: 0 }]],
    transferCreditsWithWaitResult: [['m', W, { fromIdentityId: I, toIdentityId: 'cc'.repeat(32), amount: '1000' }]],
    withdrawCreditsWithWaitResult: [['m', W, { identityId: I, amount: '200000', toAddress: 'yAddress' }]],
    withdrawalPayout: [['m', '200000', null], ['m', '200000', null], ['m', '200000', null]],
  });
});

test('should say under the amount what the Core fee is and what arrives, and name both after the withdrawal', async () => {
  const PAYOUTS: Record<string, string> = { 28360000: '1000000', 1000000000: '972640000', 28000000: '640000' };
  nativeModule.withdrawalPayout.mockImplementation(async (_manager: string, amount: string) => ({
    coreFee: '27360000',
    payout: PAYOUTS[amount],
    minimum: '28360000',
  }));
  nativeModule.withdrawCredits.mockResolvedValue(undefined);
  await open('identity-withdraw');
  expect(shownTestIds()).not.toContain('withdrawCredits-payout');

  // The smallest withdrawal.
  await type('withdrawCredits-amount-input', '28360000');
  expect(text('withdrawCredits-coreFee')).toBe('0.0002736 DASH');
  expect(text('withdrawCredits-payout')).toBe('0.00001 DASH');

  // Covers the fee, and is still below what Platform accepts.
  await type('withdrawCredits-amount-input', '28000000');
  expect(shownTestIds()).not.toContain('withdrawCredits-payout');
  expect(text('withdrawCredits-payoutProblem')).toBe(
    'The smallest withdrawal is 0.0002836 DASH. It includes the Core fee of 0.0002736 DASH.',
  );

  await type('withdrawCredits-amount-input', '1000000000');
  expect(text('withdrawCredits-payout')).toBe('0.0097264 DASH');
  await type('withdrawCredits-toAddress-input', 'yAddress');
  await press('withdrawCredits-button');
  expect(text('withdrawCredits-submitted')).toBe(
    'Withdrawal submitted. Withdrawn: 0.01 DASH. Core fee: 0.0002736 DASH. Arrives at the address: 0.0097264 DASH.',
  );
  // Always at the SDK's default rate, which is the one it pays, and again after the withdrawal, for its result and for the form.
  expect(nativeCalls().withdrawalPayout).toStrictEqual([
    ['m', '28360000', null],
    ['m', '28000000', null],
    ['m', '1000000000', null],
    ['m', '1000000000', null],
    ['m', '1000000000', null],
  ]);

  // Another manager can run at other rules: its answer, never the last one's.
  nativeModule.withdrawalPayout.mockReturnValue(new Promise(() => {}));
  await type('session-managerId-input', 'other');
  expect(shownTestIds()).not.toContain('withdrawCredits-payout');
  expect(shownTestIds()).not.toContain('withdrawCredits-submitted');
});

test('should name what arrives by the rules the withdrawal ran at', async () => {
  // The preview was made before the SDK learned the version that takes the fee out of the amount.
  nativeModule.withdrawalPayout
    .mockResolvedValueOnce({ coreFee: '0', payout: '1000000000', minimum: '1000000' })
    .mockResolvedValue({ coreFee: '27360000', payout: '972640000', minimum: '28360000' });
  nativeModule.withdrawCredits.mockResolvedValue(undefined);
  await open('identity-withdraw');
  await type('withdrawCredits-amount-input', '1000000000');
  expect(text('withdrawCredits-payout')).toBe('0.01 DASH');
  await press('withdrawCredits-button');
  expect(text('withdrawCredits-submitted')).toBe(
    'Withdrawal submitted. Withdrawn: 0.01 DASH. Core fee: 0.0002736 DASH. Arrives at the address: 0.0097264 DASH.',
  );
  // The form is ready for the next withdrawal by the same rules.
  expect(text('withdrawCredits-coreFee')).toBe('0.0002736 DASH');
  expect(text('withdrawCredits-payout')).toBe('0.0097264 DASH');
});

test('should list a registration made with the evidence of its wait under the identity id of its value', async () => {
  nativeModule.prepareNewIdentityKeys.mockResolvedValue({
    identityIndex: 4,
    keys: [KEY],
    takesClassicalDashPayKeys: false,
    fundingMinimumCredits: null,
  });
  let finish: (result: unknown) => void = () => {};
  nativeModule.registerIdentityWithFundingWithWaitResult.mockImplementation(
    () =>
      new Promise(resolve => {
        finish = resolve;
      }),
  );

  await open('identity-create');
  await type('prepareNewIdentityKeys-identityIndex-input', '4');
  await press('prepareNewIdentityKeys-button');
  await type('registerIdentityWithFunding-amountDuffs-input', '250000');
  await press('registerIdentityWithFundingWithWaitResult-button');
  expect(nativeCalls().registerIdentityWithFundingWithWaitResult).toStrictEqual([
    ['m', W, { amountDuffs: '250000', accountIndex: 0, identityIndex: 4, keys: [KEY] }],
  ]);
  expect(text('registrations-row-0-title')).toContain('core, slot 4: registering');

  const written = { value: I, evidence: { ...WRITE_EVIDENCE, steps: [{ ...WRITE_EVIDENCE.steps[0], step: 'identity_create' }] } };
  await settle(() => finish(written));
  expect(text('registrations-row-0-title')).toContain('registered');
  expect(output('registerIdentityWithFundingWithWaitResult')).toStrictEqual({ call: 1, ok: true, value: written });
});

test('the identity queries take the session identity in Base58 by default', async () => {
  await open('identity-queries');
  await press('getIdentityBalance-button');
  await type('identity-queries-identityId-input', 'Explicit');
  await press('getIdentityNonce-button');

  expect(nativeCalls()).toStrictEqual({
    getIdentityBalance: [['m', base58OfHex(I)]],
    getIdentityNonce: [['m', 'Explicit']],
  });
});

test('Base58 of hex matches the SDKs', () => {
  expect(base58OfHex('00'.repeat(32))).toBe('1'.repeat(32));
  expect(base58OfHex('000001')).toBe('112');
  expect(base58OfHex(Buffer.from('Hello World').toString('hex'))).toBe('JxF12TrwUP45BMd');
  expect(base58OfHex('not hex')).toBe('not hex');
});

test('a key limits preview fills the reviewed update, which is sent as it came', async () => {
  const preview = {
    identityId: I,
    keyId: 2,
    signingKeyId: 0,
    currentTotalBudget: null,
    currentExpiresAt: null,
    newTotalBudget: '1000',
    newExpiresAt: null,
  };
  nativeModule.previewIdentityKeyLimitsUpdate.mockResolvedValue(preview);
  await open('identity-key-limits');
  await type('previewIdentityKeyLimitsUpdate-keyId-input', '2');
  await type('previewIdentityKeyLimitsUpdate-addBudget-input', '1000');
  await press('previewIdentityKeyLimitsUpdate-button');
  await press('updateIdentityKeyLimitsAsReviewed-button');

  expect(nativeCalls()).toStrictEqual({
    previewIdentityKeyLimitsUpdate: [['m', W, { identityId: I, keyId: 2, addBudget: '1000' }]],
    updateIdentityKeyLimitsAsReviewed: [['m', W, preview]],
  });
});

test('should send the key check the public key alone', async () => {
  await open('identity-key-detail');
  await type('identity-key-detail-publicKey-input', KEY.publicKey);
  await press('hasIdentityPrivateKey-button');
  expect(nativeCalls().hasIdentityPrivateKey).toStrictEqual([['m', KEY.publicKey]]);
});

test('the revealed private key and the key preview stay masked until revealed', async () => {
  nativeModule.revealIdentityPrivateKey.mockResolvedValue('11'.repeat(32));
  await open('identity-key-detail');
  await press('revealIdentityPrivateKey-button');
  expect(text('revealIdentityPrivateKey-output')).not.toContain('11'.repeat(32));
  await press('revealIdentityPrivateKey-reveal-button');
  expect(output('revealIdentityPrivateKey')).toStrictEqual({ call: 1, ok: true, value: '11'.repeat(32) });
});

test('a key row opens its detail, and its disable link fills the update', async () => {
  nativeModule.storedIdentityKeys.mockResolvedValue([
    {
      keyId: 3,
      purpose: '0',
      securityLevel: '2',
      keyType: '0',
      readOnly: false,
      disabledAt: null,
      totalBudget: null,
      expiresAt: null,
      publicKey: KEY.publicKey,
      contractBoundsKind: null,
      contractBoundsData: null,
      contractBoundsDocumentTypeName: null,
      hasPrivateKey: true,
    },
  ]);
  await open('identity-keys');
  await press('storedIdentityKeys-button');
  expect(text('keys-row-0-title')).toContain('key 3: AUTHENTICATION, HIGH');
  await press('keys-row-0');
  expect(inputValue('identity-key-detail-publicKey-input')).toBe(KEY.publicKey);

  await press('identity-key-detail-open-disable');
  expect(inputValue('updateIdentity-disablePublicKeyIds-input')).toBe('3');
  await press('updateIdentity-button');
  expect(nativeCalls().updateIdentity).toStrictEqual([
    ['m', W, I, { addPublicKeys: [], disablePublicKeyIds: [3] }],
  ]);
});

/** The rows `prepareClassicalDashPayKeys` gives an identity with keys 0 to 5. */
const CLASSICAL_PAIR = [1, 2].map(purpose => ({
  ...KEY,
  keyId: 5 + purpose,
  purpose,
  securityLevel: 3,
  contractBounds: {
    kind: 'singleContractDocumentType',
    id: 'cc'.repeat(32),
    documentTypeName: 'contactRequest',
  },
}));

test('should add the classical DashPay keys the wallet prepared with one update, their rows unchanged', async () => {
  nativeModule.identityNeedsClassicalDashPayKeys.mockResolvedValue(true);
  nativeModule.prepareClassicalDashPayKeys.mockResolvedValue(CLASSICAL_PAIR);
  nativeModule.updateIdentity.mockResolvedValue(undefined);
  await open('identity-update', { managerId: 'm', walletId: W, identityId: I });
  await press('identityNeedsClassicalDashPayKeys-button');
  expect(output('identityNeedsClassicalDashPayKeys')).toStrictEqual({ call: 1, ok: true, value: true });
  await press('prepareClassicalDashPayKeys-button');
  expect(nativeCalls().updateIdentity).toBeUndefined();
  await press('updateIdentity-button');

  expect(nativeCalls().identityNeedsClassicalDashPayKeys).toStrictEqual([['m', W, I]]);
  expect(nativeCalls().prepareClassicalDashPayKeys).toStrictEqual([['m', W, I]]);
  expect(nativeCalls().updateIdentity).toStrictEqual([
    ['m', W, I, { addPublicKeys: CLASSICAL_PAIR, disablePublicKeyIds: [] }],
  ]);
});

test('should show an empty list and leave nothing to add for an identity that needs no classical DashPay key', async () => {
  nativeModule.prepareClassicalDashPayKeys.mockResolvedValue([]);
  await open('identity-update', { managerId: 'm', walletId: W, identityId: I });
  await press('prepareClassicalDashPayKeys-button');
  expect(output('prepareClassicalDashPayKeys')).toStrictEqual({ call: 1, ok: true, value: [] });
  expect(inputValue('updateIdentity-addPublicKeys-input')).toBe('[]');
});

/** The rows `prepareKeyExchangeKeys` gives the same identity: the same key ids as `CLASSICAL_PAIR`. */
const KEY_EXCHANGE_KEYS = [
  { keyId: 6, keyType: 13, purpose: 2, publicKey: '04'.repeat(1233) },
  { keyId: 7, keyType: 10, purpose: 0, publicKey: '03'.repeat(49) },
].map(role => ({
  ...KEY,
  ...role,
  securityLevel: 3,
  contractBounds: {
    kind: 'singleContractDocumentType',
    id: 'dd'.repeat(32),
    documentTypeName: 'keyExchange',
  },
}));

const isOff = (testID: string) =>
  allByTestId(testID).some(node => node.props.accessibilityState?.disabled === true);

test('should fill the update with the prepared keys for key exchanges, in place of the other kind', async () => {
  nativeModule.prepareClassicalDashPayKeys.mockResolvedValue(CLASSICAL_PAIR);
  nativeModule.prepareKeyExchangeKeys.mockResolvedValue(KEY_EXCHANGE_KEYS);
  nativeModule.updateIdentity.mockResolvedValue(undefined);
  await open('identity-update', { managerId: 'm', walletId: W, identityId: I });
  await press('prepareClassicalDashPayKeys-button');
  await press('prepareKeyExchangeKeys-button');
  await press('updateIdentity-button');

  expect(nativeCalls().prepareKeyExchangeKeys).toStrictEqual([['m', W, I]]);
  expect(nativeCalls().updateIdentity).toStrictEqual([
    ['m', W, I, { addPublicKeys: KEY_EXCHANGE_KEYS, disablePublicKeyIds: [] }],
  ]);
});

test('should offer only the keys the wallet said the identity lacks', async () => {
  nativeModule.identityNeedsClassicalDashPayKeys.mockResolvedValue(false);
  nativeModule.identityNeedsKeyExchangeKeys.mockResolvedValue(true);
  await open('identity-update', { managerId: 'm', walletId: W, identityId: I });
  expect(text('missingKeys-list')).toBe('-');
  expect(shownTestIds().has('keyExchangeKeys-card')).toBe(false);

  await press('missingKeys-check-button');

  expect(text('missingKeys-list')).toBe('keys for key exchanges');
  expect(shownTestIds().has('keyExchangeKeys-card')).toBe(true);
  expect(shownTestIds().has('classicalKeys-card')).toBe(false);

  // What was read for one identity is not shown for another.
  await type('updateIdentity-identityId-input', 'cc'.repeat(32));
  expect(shownTestIds().has('keyExchangeKeys-card')).toBe(false);
});

test.each([
  ['keyExchange', /^Private contact requests already work\. These keys add the older kind/],
  ['classicalKeysMissing', /^This identity lacks keys it needs to send and receive contact requests\./],
])('should say what the older keys add for an identity whose requests go %s', async (route, words) => {
  nativeModule.identityNeedsClassicalDashPayKeys.mockResolvedValue(true);
  nativeModule.identityNeedsKeyExchangeKeys.mockResolvedValue(false);
  nativeModule.contactRequestRoute.mockResolvedValue(route);
  await open('identity-update', { managerId: 'm', walletId: W, identityId: I });
  await press('missingKeys-check-button');

  // Asked with no contact named: only the identity's own side.
  expect(nativeCalls().contactRequestRoute).toStrictEqual([['m', W, I, null]]);
  const card = text('classicalKeys-card');
  expect(card).toContain('Add contact request keys');
  expect(card.replace(/^.*Add contact request keys/, '')).toMatch(words);
});

test('should offer the keys it could ask for when the other question failed', async () => {
  nativeModule.identityNeedsClassicalDashPayKeys.mockRejectedValue(new Error('offline'));
  nativeModule.identityNeedsKeyExchangeKeys.mockResolvedValue(true);
  await open('identity-update', { managerId: 'm', walletId: W, identityId: I });
  await press('missingKeys-check-button');

  expect(text('missingKeys-check-status')).toBe('error');
  expect(shownTestIds().has('keyExchangeKeys-card')).toBe(true);
  expect(shownTestIds().has('classicalKeys-card')).toBe(false);
});

test('should not say that no key is missing while one answer is not known', async () => {
  nativeModule.identityNeedsClassicalDashPayKeys.mockRejectedValueOnce(new Error('offline')).mockResolvedValue(false);
  nativeModule.identityNeedsKeyExchangeKeys.mockResolvedValue(false);
  await open('identity-update', { managerId: 'm', walletId: W, identityId: I });
  await press('missingKeys-check-button');
  expect(text('missingKeys-list')).toBe('-');

  await press('missingKeys-check-button');
  expect(text('missingKeys-list')).toBe('none');
});

test('should add one kind of missing keys at a time and then ask for both again', async () => {
  let land: () => void = () => {};
  nativeModule.identityNeedsClassicalDashPayKeys.mockResolvedValue(true);
  nativeModule.identityNeedsKeyExchangeKeys
    .mockResolvedValueOnce(true)
    .mockResolvedValue(false);
  nativeModule.prepareKeyExchangeKeys.mockResolvedValue(KEY_EXCHANGE_KEYS);
  nativeModule.updateIdentity.mockImplementation(
    () =>
      new Promise<void>(resolve => {
        land = resolve;
      }),
  );
  await open('identity-update', { managerId: 'm', walletId: W, identityId: I });
  await press('missingKeys-check-button');
  await press('keyExchangeKeys-add-button');

  // Both kinds would get the same key ids until this update has landed.
  expect(isOff('classicalKeys-add-button')).toBe(true);
  expect(isOff('keyExchangeKeys-add-button')).toBe(true);
  await press('classicalKeys-add-button');
  expect(text('classicalKeys-add-status')).toBe('error');
  expect(nativeCalls().prepareClassicalDashPayKeys).toBeUndefined();

  // Also on a screen opened again meanwhile, and for the id in capitals.
  await press('back-button');
  await open('identity-update', { managerId: 'm', walletId: W, identityId: I.toUpperCase() });
  await press('missingKeys-check-button');
  expect(isOff('classicalKeys-add-button')).toBe(true);

  await settle(land);
  expect(isOff('classicalKeys-add-button')).toBe(false);
  expect(nativeCalls().updateIdentity).toStrictEqual([
    ['m', W, I, { addPublicKeys: KEY_EXCHANGE_KEYS, disablePublicKeyIds: [] }],
  ]);
});

test('should scroll to why the keys were not added', async () => {
  nativeModule.identityNeedsClassicalDashPayKeys.mockResolvedValue(true);
  nativeModule.identityNeedsKeyExchangeKeys.mockResolvedValue(false);
  nativeModule.prepareClassicalDashPayKeys.mockResolvedValue(KEY_EXCHANGE_KEYS);
  nativeModule.updateIdentity.mockRejectedValue(new Error('no credits'));
  await open('identity-update', { managerId: 'm', walletId: W, identityId: I });
  await press('missingKeys-check-button');
  const page = await layOut('identity-update', 6);
  await page.scrollToEndAt('classicalKeys-add-button');
  await press('classicalKeys-add-button');

  expect(text('classicalKeys-add-output')).toContain('no credits');
  expect(colourOf('classicalKeys-add-status')).toBe('error');
  expect(await page.sees('classicalKeys-add-output')).toBe(true);
  expect(await page.sees('classicalKeys-add-button')).toBe(true);
});

test('should take the card away once its keys were added and keep the other', async () => {
  nativeModule.identityNeedsClassicalDashPayKeys.mockResolvedValue(true);
  nativeModule.identityNeedsKeyExchangeKeys
    .mockResolvedValueOnce(true)
    .mockRejectedValue(new Error('offline'));
  nativeModule.prepareKeyExchangeKeys.mockResolvedValue(KEY_EXCHANGE_KEYS);
  nativeModule.updateIdentity.mockResolvedValue(undefined);
  await open('identity-update', { managerId: 'm', walletId: W, identityId: I });
  await press('missingKeys-check-button');
  await press('keyExchangeKeys-add-button');

  expect(shownTestIds().has('keyExchangeKeys-card')).toBe(false);
  expect(shownTestIds().has('classicalKeys-card')).toBe(true);
  expect(isOff('classicalKeys-add-button')).toBe(false);
  expect(nativeCalls().identityNeedsClassicalDashPayKeys).toHaveLength(2);
});

test('should send no update when the wallet prepares no key any more', async () => {
  nativeModule.identityNeedsClassicalDashPayKeys.mockResolvedValue(false);
  nativeModule.identityNeedsKeyExchangeKeys.mockResolvedValueOnce(true).mockResolvedValue(false);
  nativeModule.prepareKeyExchangeKeys.mockResolvedValue([]);
  await open('identity-update', { managerId: 'm', walletId: W, identityId: I });
  await press('missingKeys-check-button');
  await press('keyExchangeKeys-add-button');

  expect(nativeCalls().updateIdentity).toBeUndefined();
  expect(text('missingKeys-list')).toBe('none');
});

test('should show why keys were not added and offer them again', async () => {
  nativeModule.identityNeedsClassicalDashPayKeys.mockResolvedValue(false);
  nativeModule.identityNeedsKeyExchangeKeys.mockResolvedValue(true);
  nativeModule.prepareKeyExchangeKeys.mockResolvedValue(KEY_EXCHANGE_KEYS);
  nativeModule.updateIdentity.mockRejectedValue(new Error('refused'));
  await open('identity-update', { managerId: 'm', walletId: W, identityId: I });
  await press('missingKeys-check-button');
  await press('keyExchangeKeys-add-button');

  expect(output('keyExchangeKeys-add')).toMatchObject({ ok: false, error: { message: 'refused' } });
  expect(isOff('keyExchangeKeys-add-button')).toBe(false);
});

test('should send no update from the form while a card or an earlier press updates the same identity', async () => {
  const landings: (() => void)[] = [];
  nativeModule.identityNeedsClassicalDashPayKeys.mockResolvedValue(false);
  nativeModule.identityNeedsKeyExchangeKeys.mockResolvedValueOnce(true).mockResolvedValue(false);
  nativeModule.prepareKeyExchangeKeys.mockResolvedValue(KEY_EXCHANGE_KEYS);
  nativeModule.updateIdentity.mockImplementation(
    () =>
      new Promise<void>(resolve => {
        landings.push(resolve);
      }),
  );
  await open('identity-update', { managerId: 'm', walletId: W, identityId: I });
  await press('missingKeys-check-button');
  await press('keyExchangeKeys-add-button');
  await type('updateIdentity-disablePublicKeyIds-input', '1');
  await press('updateIdentity-button');

  expect(output('updateIdentity')).toMatchObject({
    ok: false,
    error: { message: 'Another update of this identity is still running. Try again once it has ended.' },
  });
  expect(nativeCalls().updateIdentity).toHaveLength(1);

  // Another identity is not held up by it.
  await type('updateIdentity-identityId-input', 'cc'.repeat(32));
  await press('updateIdentity-button');
  expect(nativeCalls().updateIdentity).toHaveLength(2);
  await press('updateIdentity-button');
  expect(nativeCalls().updateIdentity).toHaveLength(2);

  await settle(() => landings.forEach(land => land()));
  await type('updateIdentity-identityId-input', I);
  await press('updateIdentity-button');
  expect(nativeCalls().updateIdentity).toHaveLength(3);
  await settle(() => landings[2]());
});

test('should offer no key while an update sent from the form runs', async () => {
  let land: () => void = () => {};
  nativeModule.identityNeedsClassicalDashPayKeys.mockResolvedValue(true);
  nativeModule.identityNeedsKeyExchangeKeys.mockResolvedValue(false);
  nativeModule.updateIdentity.mockImplementation(
    () =>
      new Promise<void>(resolve => {
        land = resolve;
      }),
  );
  await open('identity-update', { managerId: 'm', walletId: W, identityId: I });
  await press('missingKeys-check-button');
  await press('updateIdentity-button');
  expect(isOff('classicalKeys-add-button')).toBe(true);

  await settle(land);
  expect(isOff('classicalKeys-add-button')).toBe(false);
});

test('should drop classical DashPay keys that arrive after the update names another identity', async () => {
  let finish: (rows: unknown) => void = () => {};
  nativeModule.prepareClassicalDashPayKeys.mockImplementation(
    () =>
      new Promise(resolve => {
        finish = resolve;
      }),
  );
  await open('identity-update', { managerId: 'm', walletId: W, identityId: I });
  await press('prepareClassicalDashPayKeys-button');
  await type('updateIdentity-identityId-input', 'cc'.repeat(32));
  await settle(() => finish(CLASSICAL_PAIR));
  expect(output('prepareClassicalDashPayKeys')).toStrictEqual({ call: 1, ok: true, value: CLASSICAL_PAIR });
  expect(inputValue('updateIdentity-addPublicKeys-input')).toBe('[]');
});

test('should drop prepared classical DashPay keys once the update names another identity', async () => {
  nativeModule.prepareClassicalDashPayKeys.mockResolvedValue(CLASSICAL_PAIR);
  await open('identity-update', { managerId: 'm', walletId: W, identityId: I });
  await press('prepareClassicalDashPayKeys-button');
  expect(inputValue('updateIdentity-addPublicKeys-input')).toBe(JSON.stringify(CLASSICAL_PAIR));
  await type('updateIdentity-identityId-input', 'cc'.repeat(32));
  expect(inputValue('updateIdentity-addPublicKeys-input')).toBe('[]');
});

test('should keep keys the user entered when the update names another identity', async () => {
  const entered = JSON.stringify([KEY]);
  await open('identity-update', { managerId: 'm', walletId: W, identityId: I });
  await type('updateIdentity-addPublicKeys-input', entered);
  await type('updateIdentity-identityId-input', 'cc'.repeat(32));
  expect(inputValue('updateIdentity-addPublicKeys-input')).toBe(entered);
});

test('should name the added keys the wallet did not derive in an update', async () => {
  const browserKey = { keyId: 5, keyType: 2, purpose: 0, securityLevel: 2, publicKey: 'ab'.repeat(20), readOnly: false };
  nativeModule.updateIdentity.mockResolvedValue(undefined);
  await open('identity-update', { managerId: 'm', walletId: W, identityId: I });
  await type('updateIdentity-addPublicKeys-input', JSON.stringify([browserKey]));
  await type('updateIdentity-externalKeyIds-input', '5');
  await press('updateIdentity-button');
  expect(nativeCalls().updateIdentity).toStrictEqual([
    ['m', W, I, { addPublicKeys: [browserKey], externalKeyIds: [5], disablePublicKeyIds: [] }],
  ]);
});
