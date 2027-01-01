import type { SinonStub } from 'sinon';
import init, * as wasmSDKPackage from '@dashevo/wasm-sdk';
import { EvoSDK } from '../../../dist/sdk.js';

describe('ContractsFacade', () => {
  let wasmSdk: wasmSDKPackage.WasmSdk;
  let client: EvoSDK;
  let dataContract: wasmSDKPackage.DataContract;
  let identityKey: wasmSDKPackage.IdentityPublicKey;
  let signer: wasmSDKPackage.IdentitySigner;

  // Stub references for type-safe assertions
  let getDataContractStub: SinonStub;
  let getDataContractWithProofInfoStub: SinonStub;
  let getDataContractHistoryStub: SinonStub;
  let getDataContractHistoryWithProofInfoStub: SinonStub;
  let getDataContractsStub: SinonStub;
  let getDataContractsWithProofInfoStub: SinonStub;
  let getDataContractsByRangeStub: SinonStub;
  let getDataContractsByRangeWithProofInfoStub: SinonStub;
  let getDataContractsLatestVersionsStub: SinonStub;
  let getDataContractsLatestVersionsWithProofInfoStub: SinonStub;
  let contractPublishStub: SinonStub;
  let contractUpdateStub: SinonStub;

  before(() => init());

  beforeEach(async function setup() {
    const builder = wasmSDKPackage.WasmSdkBuilder.testnet();
    wasmSdk = await builder.build();
    client = EvoSDK.fromWasm(wasmSdk);

    // Create mock objects
    dataContract = Object.create(wasmSDKPackage.DataContract.prototype);
    identityKey = Object.create(wasmSDKPackage.IdentityPublicKey.prototype);
    signer = Object.create(wasmSDKPackage.IdentitySigner.prototype);

    // Stub query methods
    getDataContractStub = this.sinon.stub(wasmSdk, 'getDataContract').resolves(dataContract);
    getDataContractWithProofInfoStub = this.sinon.stub(wasmSdk, 'getDataContractWithProofInfo').resolves({
      data: dataContract,
      proof: {},
      metadata: {},
    });
    getDataContractHistoryStub = this.sinon.stub(wasmSdk, 'getDataContractHistory').resolves(new Map());
    getDataContractHistoryWithProofInfoStub = this.sinon.stub(wasmSdk, 'getDataContractHistoryWithProofInfo').resolves({
      data: new Map(),
      proof: {},
      metadata: {},
    });
    getDataContractsStub = this.sinon.stub(wasmSdk, 'getDataContracts').resolves(new Map());
    getDataContractsWithProofInfoStub = this.sinon.stub(wasmSdk, 'getDataContractsWithProofInfo').resolves({
      data: new Map(),
      proof: {},
      metadata: {},
    });
    getDataContractsByRangeStub = this.sinon.stub(wasmSdk, 'getDataContractsByRange').resolves(new Map());
    getDataContractsByRangeWithProofInfoStub = this.sinon.stub(wasmSdk, 'getDataContractsByRangeWithProofInfo').resolves({
      data: new Map(),
      proof: {},
      metadata: {},
    });
    getDataContractsLatestVersionsStub = this.sinon.stub(wasmSdk, 'getDataContractsLatestVersions').resolves(new Map());
    getDataContractsLatestVersionsWithProofInfoStub = this.sinon.stub(wasmSdk, 'getDataContractsLatestVersionsWithProofInfo').resolves({
      data: new Map(),
      proof: {},
      metadata: {},
    });

    // Stub transition methods
    contractPublishStub = this.sinon.stub(wasmSdk, 'contractPublish').resolves(dataContract);
    contractUpdateStub = this.sinon.stub(wasmSdk, 'contractUpdate').resolves();
  });

  describe('fetch()', () => {
    it('should return a DataContract for valid ID', async () => {
      const contractId = 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec';

      const result = await client.contracts.fetch(contractId);

      expect(getDataContractStub).to.be.calledOnceWithExactly(contractId);
      expect(result).to.be.instanceOf(wasmSDKPackage.DataContract);
    });
  });

  describe('fetchWithProof()', () => {
    it('should return DataContract with proof metadata', async () => {
      const contractId = 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec';

      await client.contracts.fetchWithProof(contractId);

      expect(getDataContractWithProofInfoStub).to.be.calledOnceWithExactly(contractId);
    });
  });

  describe('getHistory()', () => {
    it('should fetch contract version history', async () => {
      const query = {
        dataContractId: 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec',
        limit: 10,
        startAtMs: 1700000000000,
      };

      await client.contracts.getHistory(query);

      expect(getDataContractHistoryStub).to.be.calledOnceWithExactly(query);
    });
  });

  describe('getHistoryWithProof()', () => {
    it('should fetch contract version history with proof', async () => {
      const query = {
        dataContractId: 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec',
      };

      await client.contracts.getHistoryWithProof(query);

      expect(getDataContractHistoryWithProofInfoStub).to.be.calledOnceWithExactly(query);
    });
  });

  describe('getMany()', () => {
    it('should fetch multiple contracts by IDs', async () => {
      const contractIds = [
        'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec',
        '5mjGWa9mruHnLBht3ntBi8CZ6sNk3hZZsQMgTvgQobjS',
      ];

      await client.contracts.getMany(contractIds);

      expect(getDataContractsStub).to.be.calledOnceWithExactly(contractIds);
    });
  });

  describe('getManyWithProof()', () => {
    it('should fetch multiple contracts with proof', async () => {
      const contractIds = ['GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec'];

      await client.contracts.getManyWithProof(contractIds);

      expect(getDataContractsWithProofInfoStub).to.be.calledOnceWithExactly(contractIds);
    });
  });

  describe('getByRange()', () => {
    it('should fetch a page of contracts by range', async () => {
      const query = { limit: 2, startAfter: 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec' };

      await client.contracts.getByRange(query);

      expect(getDataContractsByRangeStub).to.be.calledOnceWithExactly(query);
    });
  });

  describe('getByRangeWithProof()', () => {
    it('should fetch a page of contracts by range with proof', async () => {
      const query = { idsOnly: true };

      await client.contracts.getByRangeWithProof(query);

      expect(getDataContractsByRangeWithProofInfoStub).to.be.calledOnceWithExactly(query);
    });
  });

  describe('getLatestVersions()', () => {
    it('should fetch the latest versions of contracts', async () => {
      const query = { contractIds: ['GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec'], includeContracts: true };

      await client.contracts.getLatestVersions(query);

      expect(getDataContractsLatestVersionsStub).to.be.calledOnceWithExactly(query);
    });
  });

  describe('getLatestVersionsWithProof()', () => {
    it('should fetch the latest versions of contracts with proof', async () => {
      const query = { contractIds: ['GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec'] };

      await client.contracts.getLatestVersionsWithProof(query);

      expect(getDataContractsLatestVersionsWithProofInfoStub).to.be.calledOnceWithExactly(query);
    });
  });

  describe('publish()', () => {
    it('should publish a new data contract', async () => {
      const options = {
        dataContract,
        identityKey,
        signer,
        settings: { retries: 3 },
      };

      const result = await client.contracts.publish(options);

      expect(contractPublishStub).to.be.calledOnceWithExactly(options);
      expect(result).to.be.instanceOf(wasmSDKPackage.DataContract);
    });
  });

  describe('update()', () => {
    it('should update an existing data contract', async () => {
      const options = {
        dataContract,
        identityKey,
        signer,
      };

      await client.contracts.update(options);

      expect(contractUpdateStub).to.be.calledOnceWithExactly(options);
    });
  });

  describe('contract moderation', () => {
    const contractId = 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec';
    const identityId = 'H2pb35GtKpjLinncBYeMsXkdDYXCbsFzzVmssce6pSJ1';

    // Every moderation transition resolves to the status on the lists its proof covers: both
    // barring lists for a ban, the edited one otherwise. `banned` is only set when `lists`
    // includes `banlist`. Each action gets the options the WASM entrypoint accepts for it: a
    // reason for a ban, a suspend and a warn, `until` for a suspend alone, neither for an
    // unban, an unsuspend or a clearWarnings.
    const transitions = [
      {
        facade: 'banUser',
        wasm: 'contractBanUser',
        extraOptions: { reason: { text: 'spam' } },
        result: { lists: ['banlist', 'suspensions'], banned: true, banReason: { text: 'spam' } },
      },
      {
        facade: 'unbanUser',
        wasm: 'contractUnbanUser',
        extraOptions: {},
        result: { lists: ['banlist'], banned: false },
      },
      {
        facade: 'suspendUser',
        wasm: 'contractSuspendUser',
        extraOptions: { until: BigInt(1800000000000), reason: { code: 7, text: 'flooding' } },
        result: {
          lists: ['suspensions'],
          suspendedUntil: BigInt(1800000000000),
          suspensionReason: { code: 7, text: 'flooding' },
        },
      },
      {
        facade: 'unsuspendUser',
        wasm: 'contractUnsuspendUser',
        extraOptions: {},
        result: { lists: ['suspensions'] },
      },
      {
        facade: 'warnUser',
        wasm: 'contractWarnUser',
        extraOptions: { reason: { text: 'first strike' } },
        result: {
          lists: ['warnings'],
          warnings: [{ warnedAt: BigInt(1700000000000), reason: { text: 'first strike' } }],
        },
      },
      {
        facade: 'clearUserWarnings',
        wasm: 'contractClearUserWarnings',
        extraOptions: {},
        result: { lists: ['warnings'], warnings: [] },
      },
    ] as const;

    transitions.forEach(({
      facade, wasm, extraOptions, result,
    }) => {
      it(`should forward ${facade}() to ${wasm}() and return its per-list result`, async function run() {
        const stub = this.sinon.stub(wasmSdk, wasm).resolves({ contractId, identityId, ...result });
        const options = {
          identity: Object.create(wasmSDKPackage.Identity.prototype),
          contractId,
          identityId,
          signer,
          ...extraOptions,
        };

        // The per-action option types differ, so the facade method is called through one
        // signature wide enough for all six.
        const method = client.contracts[facade].bind(client.contracts) as (
          moderationOptions: typeof options,
        ) => Promise<wasmSDKPackage.ContractModerationResult>;
        const moderated = await method(options);

        expect(stub).to.be.calledOnceWithExactly(options);
        expect(moderated.lists).to.deep.equal(result.lists);
        if (!result.lists.includes('banlist')) {
          expect(moderated.banned).to.equal(undefined);
        }
        expect(moderated.banReason).to.deep.equal('banReason' in result ? result.banReason : undefined);
        expect(moderated.suspensionReason).to.deep.equal(
          'suspensionReason' in result ? result.suspensionReason : undefined,
        );
        expect(moderated.warnings).to.deep.equal('warnings' in result ? result.warnings : undefined);
      });
    });

    it('should fetch a status without naming lists', async function run() {
      const status = { lists: ['banlist'], banned: true };
      const stub = this.sinon.stub(wasmSdk, 'getContractModerationStatus').resolves(status);
      const query = { contractId, identityId };

      const result = await client.contracts.moderationStatus(query);

      expect(stub).to.be.calledOnceWithExactly(query);
      expect(result).to.equal(status);
    });

    it('should fetch a status with proof', async function run() {
      const response = { data: { lists: ['suspensions'] }, proof: {}, metadata: {} };
      const stub = this.sinon.stub(wasmSdk, 'getContractModerationStatusWithProofInfo').resolves(response);
      const query = { contractId, identityId, lists: ['suspensions' as const] };

      const result = await client.contracts.moderationStatusWithProof(query);

      expect(stub).to.be.calledOnceWithExactly(query);
      expect(result.data.banned).to.equal(undefined);
    });

    it('should fetch a page of entries, and the last page carries no cursor', async function run() {
      const page = { entries: [{ identityId }] };
      const stub = this.sinon.stub(wasmSdk, 'getContractModerationEntries').resolves(page);
      const query = { contractId, list: 'banlist' as const, limit: 10 };

      const result = await client.contracts.moderationEntries(query);

      expect(stub).to.be.calledOnceWithExactly(query);
      expect(result.nextStartAfter).to.equal(undefined);
    });

    it('should fetch a page of entries with proof', async function run() {
      const response = { data: { entries: [] }, proof: {}, metadata: {} };
      const stub = this.sinon.stub(wasmSdk, 'getContractModerationEntriesWithProofInfo').resolves(response);
      const query = { contractId, list: 'suspensions' as const };

      const result = await client.contracts.moderationEntriesWithProof(query);

      expect(stub).to.be.calledOnceWithExactly(query);
      expect(result).to.equal(response);
    });

    // A deletion names a document, not an identity, and resolves to the record it left.
    const documentTypeName = 'post';
    const documentId = '2QjL594djCH2NyDsn45vd6yQjEDHupMKo7CEGVTHtQxU';
    const removal = {
      documentOwnerId: identityId,
      moderatorId: contractId,
      reason: { code: 2, text: 'spam' },
      removedAt: BigInt(1800000000000),
      documentHash: '11'.repeat(32),
      keptFields: { hashtag: 'dash', $createdAt: BigInt(1799999990000) },
    };

    it('should forward moderatorDeleteDocument() to contractDeleteDocument() and return the removal record', async function run() {
      const record = {
        contractId, documentTypeName, documentId, ...removal,
      };
      const stub = this.sinon.stub(wasmSdk, 'contractDeleteDocument').resolves(record);
      const options = {
        identity: Object.create(wasmSDKPackage.Identity.prototype),
        contractId,
        documentTypeName,
        documentId,
        reason: { code: 2, text: 'spam' },
        signer,
      };

      const result = await client.contracts.moderatorDeleteDocument(options);

      expect(stub).to.be.calledOnceWithExactly(options);
      expect(result).to.equal(record);
      // What the type keeps public of the removed document rides with the record.
      expect(result.keptFields).to.deep.equal({
        hashtag: 'dash',
        $createdAt: BigInt(1799999990000),
      });
    });

    it('should delete a document without a reason', async function run() {
      const record = {
        contractId, documentTypeName, documentId, ...removal, reason: { text: '' },
      };
      const stub = this.sinon.stub(wasmSdk, 'contractDeleteDocument').resolves(record);
      const options = {
        identity: Object.create(wasmSDKPackage.Identity.prototype),
        contractId,
        documentTypeName,
        documentId,
        signer,
      };

      const result = await client.contracts.moderatorDeleteDocument(options);

      expect(stub).to.be.calledOnceWithExactly(options);
      expect(result.reason).to.deep.equal({ text: '' });
    });

    it('should resolve with no record on a type whose deletions keep none', async function run() {
      const stub = this.sinon.stub(wasmSdk, 'contractDeleteDocument').resolves(undefined);
      const options = {
        identity: Object.create(wasmSDKPackage.Identity.prototype),
        contractId,
        documentTypeName,
        documentId,
        signer,
      };

      const result = await client.contracts.moderatorDeleteDocument(options);

      expect(stub).to.be.calledOnceWithExactly(options);
      expect(result).to.equal(undefined);
    });

    it('should forward moderatorRestoreDocument() to contractRestoreDocument() and return the marked record', async function run() {
      const record = {
        contractId,
        documentTypeName,
        documentId,
        ...removal,
        restoredBy: identityId,
        restoredAt: BigInt(1800000001000),
      };
      const stub = this.sinon.stub(wasmSdk, 'contractRestoreDocument').resolves(record);
      const options = {
        identity: Object.create(wasmSDKPackage.Identity.prototype),
        contractId,
        documentTypeName,
        document: Object.create(wasmSDKPackage.Document.prototype),
        signer,
      };

      const result = await client.contracts.moderatorRestoreDocument(options);

      expect(stub).to.be.calledOnceWithExactly(options);
      expect(result).to.equal(record);
      expect(result.restoredBy).to.equal(identityId);
    });

    it('should forward moderatorChangeDocumentFields() to contractChangeDocumentFields() and return the changed document', async function run() {
      const changed = Object.create(wasmSDKPackage.Document.prototype);
      const stub = this.sinon.stub(wasmSdk, 'contractChangeDocumentFields').resolves(changed);
      const options = {
        identity: Object.create(wasmSDKPackage.Identity.prototype),
        contractId,
        documentTypeName,
        documentId,
        fields: { status: 2, resolution: null },
        signer,
      };

      const result = await client.contracts.moderatorChangeDocumentFields(options);

      expect(stub).to.be.calledOnceWithExactly(options);
      expect(result).to.equal(changed);
    });

    it('should fetch the removal records of the documents named, which carry no cursor', async function run() {
      const page = { removals: [{ documentId, ...removal }] };
      const stub = this.sinon.stub(wasmSdk, 'getContractDocumentRemovals').resolves(page);
      const query = { contractId, documentTypeName, documentIds: [documentId] };

      const result = await client.contracts.documentRemovals(query);

      expect(stub).to.be.calledOnceWithExactly(query);
      expect(result.removals).to.deep.equal(page.removals);
      expect(result.nextStartAfter).to.equal(undefined);
    });

    it('should fetch a page of removal records and its cursor', async function run() {
      const page = { removals: [{ documentId, ...removal }], nextStartAfter: documentId };
      const stub = this.sinon.stub(wasmSdk, 'getContractDocumentRemovals').resolves(page);
      const query = { contractId, documentTypeName, limit: 1 };

      const result = await client.contracts.documentRemovals(query);

      expect(stub).to.be.calledOnceWithExactly(query);
      expect(result.nextStartAfter).to.equal(documentId);
    });

    it('should fetch removal records with proof', async function run() {
      const response = { data: { removals: [] }, proof: {}, metadata: {} };
      const stub = this.sinon.stub(wasmSdk, 'getContractDocumentRemovalsWithProofInfo').resolves(response);
      const query = { contractId, documentTypeName, startAfter: documentId };

      const result = await client.contracts.documentRemovalsWithProof(query);

      expect(stub).to.be.calledOnceWithExactly(query);
      expect(result).to.equal(response);
    });

    // The proposal of a settled document's deletion names the document and the reason, and
    // resolves to the team action it opened; an approval names that action alone.
    const settledReason = { code: 3, text: 'doxxing', reasonDocumentId: contractId };
    const actionId = 'cGfHiC6Kgg3FpFZvgwGcswsCRtp4aBP2fzuXRQPizuN';
    const teamAction = {
      actionId,
      proposerId: identityId,
      proposedAt: BigInt(1800000000000),
      event: {
        type: 'deleteSettledDocument',
        documentTypeName,
        documentId,
        documentLastModifiedAt: BigInt(1700000000000),
        documentRevision: BigInt(2),
        reason: settledReason,
      },
      approvalCount: 2,
    };

    it('should forward moderatorDeleteSettledDocument() to contractDeleteSettledDocument() and return the team action it opened', async function run() {
      const signature = { contractId, actionId, status: 'active' };
      const stub = this.sinon.stub(wasmSdk, 'contractDeleteSettledDocument').resolves(signature);
      const options = {
        identity: Object.create(wasmSDKPackage.Identity.prototype),
        contractId,
        documentTypeName,
        documentId,
        reason: settledReason,
        signer,
      };

      const result = await client.contracts.moderatorDeleteSettledDocument(options);

      expect(stub).to.be.calledOnceWithExactly(options);
      expect(result).to.equal(signature);
      // Short of the rule: the document stays, and the others approve the action by its id.
      expect(result.actionId).to.equal(actionId);
      expect(result.status).to.equal('active');
    });

    it('should forward moderatorApproveTeamAction() to contractApproveTeamAction() and resolve closed once the approvals meet the rule', async function run() {
      const signature = { contractId, actionId, status: 'closed' };
      const stub = this.sinon.stub(wasmSdk, 'contractApproveTeamAction').resolves(signature);
      const options = {
        identity: Object.create(wasmSDKPackage.Identity.prototype),
        contractId,
        actionId,
        signer,
      };

      const result = await client.contracts.moderatorApproveTeamAction(options);

      expect(stub).to.be.calledOnceWithExactly(options);
      expect(result).to.equal(signature);
      expect(result.status).to.equal('closed');
    });

    it('should fetch a page of team actions and its cursor', async function run() {
      const page = { actions: [teamAction], nextStartAtActionId: actionId };
      const stub = this.sinon.stub(wasmSdk, 'getContractTeamActions').resolves(page);
      const query = { contractId, status: 'active' as const, limit: 1 };

      const result = await client.contracts.teamActions(query);

      expect(stub).to.be.calledOnceWithExactly(query);
      expect(result.actions).to.deep.equal([teamAction]);
      expect(result.nextStartAtActionId).to.equal(actionId);
    });

    it('should fetch team actions with proof', async function run() {
      const response = { data: { actions: [] }, proof: {}, metadata: {} };
      const stub = this.sinon.stub(wasmSdk, 'getContractTeamActionsWithProofInfo').resolves(response);
      const query = {
        contractId, status: 'closed' as const, startAtActionId: actionId, startAtActionIdIncluded: true,
      };

      const result = await client.contracts.teamActionsWithProof(query);

      expect(stub).to.be.calledOnceWithExactly(query);
      expect(result).to.equal(response);
    });

    it('should fetch the signers of a team action', async function run() {
      const signers = { signerIds: [identityId, contractId] };
      const stub = this.sinon.stub(wasmSdk, 'getContractTeamActionSigners').resolves(signers);
      const query = { contractId, status: 'active' as const, actionId };

      const result = await client.contracts.teamActionSigners(query);

      expect(stub).to.be.calledOnceWithExactly(query);
      expect(result.signerIds).to.deep.equal([identityId, contractId]);
    });

    it('should fetch the signers of a team action with proof', async function run() {
      const response = { data: { signerIds: [] }, proof: {}, metadata: {} };
      const stub = this.sinon.stub(wasmSdk, 'getContractTeamActionSignersWithProofInfo').resolves(response);
      const query = { contractId, status: 'closed' as const, actionId };

      const result = await client.contracts.teamActionSignersWithProof(query);

      expect(stub).to.be.calledOnceWithExactly(query);
      expect(result).to.equal(response);
    });

    it('should forward moderationActionCounts() to getContractModerationActionCounts()', async function run() {
      const counts = { counts: [{ identityId, count: 3 }] };
      const stub = this.sinon.stub(wasmSdk, 'getContractModerationActionCounts').resolves(counts);

      const result = await client.contracts.moderationActionCounts(contractId);

      expect(stub).to.be.calledOnceWithExactly(contractId);
      expect(result.counts).to.deep.equal([{ identityId, count: 3 }]);
    });

    it('should fetch the moderation action counts with proof', async function run() {
      const response = { data: { counts: [] }, proof: {}, metadata: {} };
      const stub = this.sinon.stub(wasmSdk, 'getContractModerationActionCountsWithProofInfo').resolves(response);

      const result = await client.contracts.moderationActionCountsWithProof(contractId);

      expect(stub).to.be.calledOnceWithExactly(contractId);
      expect(result).to.equal(response);
    });
  });

  describe('contract fee pots', () => {
    const contractId = 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec';
    const moderatorId = 'H2pb35GtKpjLinncBYeMsXkdDYXCbsFzzVmssce6pSJ1';

    it('should fetch the pots, and a pot never paid out carries no last claim', async function run() {
      const pots = {
        owner: { credits: BigInt(10000000) },
        moderators: {
          credits: BigInt(100000000),
          lastClaimEpoch: 0,
          lastClaimTimeMs: BigInt(1700000000000),
          lastClaimantId: moderatorId,
        },
      };
      const stub = this.sinon.stub(wasmSdk, 'getContractFeePots').resolves(pots);

      const result = await client.contracts.feePots(contractId);

      expect(stub).to.be.calledOnceWithExactly(contractId);
      expect(result.owner.lastClaimEpoch).to.equal(undefined);
      expect(result.owner.lastClaimantId).to.equal(undefined);
      expect(result.moderators.lastClaimEpoch).to.equal(0);
      expect(result.moderators.lastClaimTimeMs).to.equal(BigInt(1700000000000));
      expect(result.moderators.lastClaimantId).to.equal(moderatorId);
    });

    it('should fetch the pots with proof', async function run() {
      const response = {
        data: { owner: { credits: BigInt(0) }, moderators: { credits: BigInt(0) } },
        proof: {},
        metadata: {},
      };
      const stub = this.sinon.stub(wasmSdk, 'getContractFeePotsWithProofInfo').resolves(response);

      const result = await client.contracts.feePotsWithProof(contractId);

      expect(stub).to.be.calledOnceWithExactly(contractId);
      expect(result).to.equal(response);
    });

    it('should fetch what an identity holds of the fee shares, which tells what it is owed', async function run() {
      const contract = Object.create(wasmSDKPackage.DataContract.prototype);
      const state = Object.create(wasmSDKPackage.ContractFeeShareHoldingState.prototype);
      const owed = this.sinon.stub(state, 'owed').returns(BigInt(7200000));
      const stub = this.sinon.stub(wasmSdk, 'getContractFeeShareHolding').resolves(state);
      const query = { contractId, identityId: moderatorId };

      const result = await client.contracts.feeShareHolding(query);

      expect(stub).to.be.calledOnceWithExactly(query);
      expect(result.owed(contract)).to.equal(BigInt(7200000));
      expect(owed).to.be.calledOnceWithExactly(contract);
    });

    it('should fetch what an identity holds of the fee shares with proof', async function run() {
      const response = { data: { potCredits: BigInt(700) }, proof: {}, metadata: {} };
      const stub = this.sinon.stub(wasmSdk, 'getContractFeeShareHoldingWithProofInfo').resolves(response);
      const query = { contractId, identityId: moderatorId };

      const result = await client.contracts.feeShareHoldingWithProof(query);

      expect(stub).to.be.calledOnceWithExactly(query);
      expect(result).to.equal(response);
    });

    it('should fetch a page of the holders of the fee shares, and the last page carries no cursor', async function run() {
      const page = {
        holders: [{
          identityId: moderatorId,
          shares: 600000,
          settledIndex: BigInt(2) ** BigInt(100),
          unclaimed: BigInt(0),
        }],
      };
      const stub = this.sinon.stub(wasmSdk, 'getContractFeeShareHolders').resolves(page);
      const query = { contractId, startAfter: contractId, limit: 10 };

      const result = await client.contracts.feeShareHolders(query);

      expect(stub).to.be.calledOnceWithExactly(query);
      expect(result.holders).to.deep.equal(page.holders);
      expect(result.nextStartAfter).to.equal(undefined);
    });

    it('should fetch a page of the holders of the fee shares with proof', async function run() {
      const response = { data: { holders: [] }, proof: {}, metadata: {} };
      const stub = this.sinon.stub(wasmSdk, 'getContractFeeShareHoldersWithProofInfo').resolves(response);
      const query = { contractId };

      const result = await client.contracts.feeShareHoldersWithProof(query);

      expect(stub).to.be.calledOnceWithExactly(query);
      expect(result).to.equal(response);
    });

    it('should fetch a page of the offers of the fee shares as it comes, in seller order', async function run() {
      // The dearer offer is first: the page is in the order of the sellers, and the facade
      // sorts nothing.
      const page = {
        offers: [
          { sellerId: contractId, shares: 200000, pricePerShare: BigInt(2) ** BigInt(64) - BigInt(1) },
          { sellerId: moderatorId, shares: 5, pricePerShare: BigInt(1000) },
        ],
        nextStartAfter: moderatorId,
      };
      const stub = this.sinon.stub(wasmSdk, 'getContractFeeShareOffers').resolves(page);
      const query = { contractId, startAfter: contractId, limit: 2 };

      const result = await client.contracts.feeShareOffers(query);

      expect(stub).to.be.calledOnceWithExactly(query);
      expect(result.offers).to.deep.equal(page.offers);
      expect(result.offers[0].pricePerShare).to.equal(BigInt('18446744073709551615'));
      expect(result.nextStartAfter).to.equal(moderatorId);
    });

    it('should fetch a page of the offers of the fee shares with proof', async function run() {
      const response = { data: { offers: [] }, proof: {}, metadata: {} };
      const stub = this.sinon.stub(wasmSdk, 'getContractFeeShareOffersWithProofInfo').resolves(response);
      const query = { contractId };

      const result = await client.contracts.feeShareOffersWithProof(query);

      expect(stub).to.be.calledOnceWithExactly(query);
      expect(result).to.equal(response);
    });

    it('should fetch the offer of one seller, and nothing for a seller without one', async function run() {
      const offer = { sellerId: moderatorId, shares: 200000, pricePerShare: BigInt(1000) };
      const stub = this.sinon.stub(wasmSdk, 'getContractFeeShareOffer');
      stub.onFirstCall().resolves(offer);
      stub.onSecondCall().resolves(undefined);
      const query = { contractId, sellerId: moderatorId };

      expect(await client.contracts.feeShareOffer(query)).to.equal(offer);
      expect(await client.contracts.feeShareOffer(query)).to.equal(undefined);
      expect(stub).to.be.calledTwice();
      expect(stub).to.be.always.calledWithExactly(query);
    });

    it('should fetch the offer of one seller with proof', async function run() {
      const response = { data: undefined, proof: {}, metadata: {} };
      const stub = this.sinon.stub(wasmSdk, 'getContractFeeShareOfferWithProofInfo').resolves(response);
      const query = { contractId, sellerId: moderatorId };

      const result = await client.contracts.feeShareOfferWithProof(query);

      expect(stub).to.be.calledOnceWithExactly(query);
      expect(result).to.equal(response);
    });

    it('should forward claimFees() to contractClaimFees() and return the pot it paid out', async function run() {
      const claimed = {
        contractId,
        pot: 'moderators' as const,
        lastClaimEpoch: 12,
        lastClaimTimeMs: BigInt(1700000000000),
        lastClaimantId: Object.create(wasmSDKPackage.Identifier.prototype),
        remainingCredits: BigInt(1),
        balances: new Map([[moderatorId, BigInt(50000000)]]),
      };
      const stub = this.sinon.stub(wasmSdk, 'contractClaimFees').resolves(claimed);
      const options = {
        identity: Object.create(wasmSDKPackage.Identity.prototype),
        contractId,
        pot: 'moderators' as const,
        signer,
      };

      const result = await client.contracts.claimFees(options);

      expect(stub).to.be.calledOnceWithExactly(options);
      expect(result.pot).to.equal('moderators');
      expect(result.lastClaimTimeMs).to.equal(BigInt(1700000000000));
      expect(result.balances.get(moderatorId)).to.equal(BigInt(50000000));
    });

    it('should return the state of a shared owner pot from claimFees() without the last claim it never had', async function run() {
      // A contract that declares fee shares: its owner pot was never paid out whole, so the
      // result has no `lastClaim` field, as its type says.
      const claimed = {
        contractId,
        pot: 'owner' as const,
        remainingCredits: BigInt(5145000),
        balances: new Map([[moderatorId, BigInt(9000000)]]),
        sharedOwnerPot: {
          payout: 'holding' as const,
          holding: { shares: 600000, settledIndex: BigInt(12), unclaimed: BigInt(0) },
          owed: BigInt(0),
          paidOut: BigInt(7200000),
        },
      };
      this.sinon.stub(wasmSdk, 'contractClaimFees').resolves(claimed);

      const result = await client.contracts.claimFees({
        identity: Object.create(wasmSDKPackage.Identity.prototype),
        contractId,
        pot: 'owner' as const,
        signer,
      });

      // `sharedOwnerPot` tells the two results apart.
      if (result.sharedOwnerPot === undefined) {
        throw new Error('expected the state of a shared owner pot');
      }
      expect(result.sharedOwnerPot.payout).to.equal('holding');
      expect(result.sharedOwnerPot.holding?.shares).to.equal(600000);
      expect(result.lastClaimEpoch).to.equal(undefined);
      expect(result.lastClaimTimeMs).to.equal(undefined);
      expect(result.lastClaimantId).to.equal(undefined);
      // No amount paid is stated.
      expect('claimed' in result.sharedOwnerPot).to.equal(false);
    });

    it('should tell a payout the wait left open from one it established', async function run() {
      const shared = (payout: wasmSDKPackage.SharedOwnerPotPayout): wasmSDKPackage.ContractClaimFeesResult => ({
        contractId: Object.create(wasmSDKPackage.Identifier.prototype),
        pot: 'owner',
        lastClaimEpoch: 7,
        lastClaimTimeMs: BigInt(1700000600000),
        lastClaimantId: Object.create(wasmSDKPackage.Identifier.prototype),
        remainingCredits: BigInt(0),
        balances: new Map([[moderatorId, BigInt(9000000)]]),
        sharedOwnerPot: { payout, owed: BigInt(0), paidOut: BigInt(2) ** BigInt(64) },
      });
      const stub = this.sinon.stub(wasmSdk, 'contractClaimFees');
      stub.onFirstCall().resolves(shared('wholePotOrHolding'));
      stub.onSecondCall().resolves(shared('notEstablished'));
      const options = {
        identity: Object.create(wasmSDKPackage.Identity.prototype),
        contractId,
        pot: 'owner' as const,
        signer,
      };

      const open = await client.contracts.claimFees(options);
      const unknown = await client.contracts.claimFees(options);

      expect(open.sharedOwnerPot?.payout).to.equal('wholePotOrHolding');
      // The claimant holds nothing any more: the holding is absent, not empty.
      expect(open.sharedOwnerPot?.holding).to.equal(undefined);
      expect(open.sharedOwnerPot?.paidOut).to.equal(BigInt('18446744073709551616'));
      expect(unknown.sharedOwnerPot?.payout).to.equal('notEstablished');
    });
  });

  describe('fee share writes', () => {
    const contractId = 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec';
    const holderId = '4EfA9Jrvv3nnCFdSf7fad59851iiTRZ6Wcu6YVJ4iSeF';
    const otherId = 'H2pb35GtKpjLinncBYeMsXkdDYXCbsFzzVmssce6pSJ1';

    /** What a write resolves to: the wait's evidence around `result`. */
    function waited<State>(result: State, executionProved: boolean) {
      return {
        result,
        guarantee: 'AffectedState',
        executionProved,
        ownerBalance: BigInt(123),
        metadata: { height: BigInt(42) },
        receipt: executionProved ? { blockHeight: BigInt(42), code: 0, gasUsed: BigInt(362) } : undefined,
        stateBeforeBlock: { type: 'notInResponse', verified: undefined },
      } as unknown as wasmSDKPackage.ContractFeeShareWriteResult<
      State & wasmSDKPackage.FeeShareItemState
      >;
    }

    it('should forward transferFeeShares() and return the wait\'s result with the state it proved', async function run() {
      const state = wasmSDKPackage.VerifiedContractFeeShareTransfer.fromJSON({
        contractId,
        senderId: holderId,
        senderHolding: { shares: 500000, settledIndex: 12, unclaimed: 7200000 },
        senderOffer: null,
        recipientId: otherId,
        recipientHolding: { shares: 100000, settledIndex: 12, unclaimed: 0 },
      });
      const response = waited(state, true);
      const stub = this.sinon.stub(wasmSdk, 'contractTransferFeeShares').resolves(response);
      const options = {
        contractId, senderId: holderId, recipientId: otherId, shares: 100000, identityKey, signer,
      };

      const result = await client.contracts.transferFeeShares(options);

      expect(stub).to.be.calledOnceWithExactly(options);
      expect(result).to.equal(response);
      // The state is the proof's; whether the transfer executed is the receipt's to say.
      expect(result.executionProved).to.equal(true);
      expect(result.receipt?.code).to.equal(0);
      expect(result.result).to.be.instanceOf(wasmSDKPackage.VerifiedContractFeeShareTransfer);
      expect(result.result.senderId.toBase58()).to.equal(holderId);
      expect(result.result.senderHolding?.shares).to.equal(500000);
      expect(result.result.senderHolding?.unclaimed).to.equal(BigInt(7200000));
      expect(result.result.senderOffer).to.equal(undefined);
      expect(result.result.recipientHolding?.unclaimed).to.equal(BigInt(0));
    });

    it('should forward offerFeeShares() with the price of one share as a bigint', async function run() {
      const price = BigInt('9007199254740993');
      const state = wasmSDKPackage.VerifiedContractFeeShareOffer.fromJSON({
        contractId,
        sellerId: holderId,
        // Above the safe integers, so it travels as a decimal string in JSON.
        offer: { shares: 200000, pricePerShare: price.toString() },
      });
      const stub = this.sinon.stub(wasmSdk, 'contractOfferFeeShares').resolves(waited(state, false));
      const options = {
        contractId, sellerId: holderId, shares: 200000, pricePerShare: price, identityKey, signer,
      };

      const result = await client.contracts.offerFeeShares(options);

      expect(stub).to.be.calledOnceWithExactly(options);
      expect(result.result.offer?.pricePerShare).to.equal(price);
      // Without a receipt the state is the affected state alone.
      expect(result.executionProved).to.equal(false);
      expect(result.receipt).to.equal(undefined);
    });

    it('should forward withdrawFeeShareOffer() and return a state without an offer', async function run() {
      const state = wasmSDKPackage.VerifiedContractFeeShareOffer.fromJSON({
        contractId,
        sellerId: holderId,
        offer: null,
      });
      const stub = this.sinon.stub(wasmSdk, 'contractWithdrawFeeShareOffer').resolves(waited(state, true));
      const options = {
        contractId, sellerId: holderId, identityKey, signer,
      };

      const result = await client.contracts.withdrawFeeShareOffer(options);

      expect(stub).to.be.calledOnceWithExactly(options);
      expect(result.result.offer).to.equal(undefined);
    });

    it('should forward purchaseFeeShares() with the total the caller named, and fill none in', async function run() {
      const state = wasmSDKPackage.VerifiedContractFeeSharePurchase.fromJSON({
        contractId,
        buyerId: holderId,
        buyerHolding: { shares: 50000, settledIndex: 12, unclaimed: 0 },
        buyerBalance: 40000000,
        sellerId: otherId,
        sellerHolding: null,
        sellerOffer: null,
        sellerBalance: null,
      });
      const stub = this.sinon.stub(wasmSdk, 'contractPurchaseFeeShares').resolves(waited(state, true));
      const offers = this.sinon.stub(wasmSdk, 'getContractFeeShareOffer');
      const options = {
        contractId,
        buyerId: holderId,
        sellerId: otherId,
        shares: 50000,
        totalAgreedPrice: BigInt(60000000),
        identityKey,
        signer,
      };

      const result = await client.contracts.purchaseFeeShares(options);

      expect(stub).to.be.calledOnceWithExactly(options);
      expect(stub.firstCall.args[0].totalAgreedPrice).to.equal(BigInt(60000000));
      // The facade reads no offer to price the purchase with.
      expect(offers).to.not.be.called();
      expect(result.result.buyerBalance).to.equal(BigInt(40000000));
      // A seller the purchase left without a holding, an offer, or that is no identity.
      expect(result.result.sellerHolding).to.equal(undefined);
      expect(result.result.sellerOffer).to.equal(undefined);
      expect(result.result.sellerBalance).to.equal(undefined);
    });

    it('should pass on the error of a write as it is, unconfirmed or not', async function run() {
      const unconfirmed = Object.assign(new Error('the result is unconfirmed'), { isResultUnconfirmed: true });
      const refused = Object.assign(new Error('not active'), {
        name: 'ProtocolVersionNotActive', isResultUnconfirmed: false,
      });
      const stub = this.sinon.stub(wasmSdk, 'contractPurchaseFeeShares');
      stub.onFirstCall().rejects(unconfirmed);
      stub.onSecondCall().rejects(refused);
      const options = {
        contractId,
        buyerId: holderId,
        sellerId: otherId,
        shares: 1,
        totalAgreedPrice: BigInt(1),
        identityKey,
        signer,
      };

      // Sent, and nothing proved what became of it: not to be sent again blindly.
      await expect(client.contracts.purchaseFeeShares(options)).to.be.rejectedWith(unconfirmed);
      // Not sent: the network does not run protocol version 16.
      await expect(client.contracts.purchaseFeeShares(options)).to.be.rejectedWith(refused);
      expect(stub).to.be.calledTwice();
    });
  });
});
