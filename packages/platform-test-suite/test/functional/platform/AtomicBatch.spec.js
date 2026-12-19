const { expect } = require('chai');

const createClientWithFundedWallet = require('../../../lib/test/createClientWithFundedWallet');
const { getEvoSdkForNetwork } = require('../../../lib/test/createPlatformProofVerifier');
const waitForSTPropagated = require('../../../lib/waitForSTPropagated');

const DOCUMENT_KEY_ID = 1;
const MAX_BATCH_ITEMS_EXCEEDED = 10412;
const DUPLICATE_UNIQUE_INDEX = 40105;

describe('Platform', () => {
  describe('AtomicBatch', function atomicBatchSuite() {
    this.timeout(900000);

    let client;
    let evo;
    let sdk;
    let ownerId;
    let contractId;
    let protocolVersion;
    let signingKey;
    let privateKey;
    let signer;

    const document = (tag) => new evo.Document({
      properties: { tag },
      documentTypeName: 'note',
      dataContractId: contractId,
      ownerId,
      platformVersion: protocolVersion,
    });

    const build = async (documents) => {
      const builder = sdk.batch.builder({
        ownerId,
        balance: await sdk.identities.balance(ownerId),
        identityKey: signingKey,
        signer,
      });
      documents.forEach((note) => builder.add({ type: 'documentCreate', document: note }));
      return builder.build();
    };

    const unsignedCreate = (note, nonce) => new evo.BatchedTransition(
      new evo.DocumentCreateTransition({
        document: note,
        identityContractNonce: nonce,
        platformVersion: protocolVersion,
      }).toDocumentTransition(),
    );

    const proofQuery = (tag) => sdk.documents.queryWithProof({
      dataContractId: contractId,
      documentTypeName: 'note',
      where: [['tag', '==', tag]],
    });

    before(async function setUp() {
      ({ evo, sdk } = await getEvoSdkForNetwork(process.env.NETWORK));

      ({ metadata: { protocolVersion } } = await sdk.epoch.currentWithProof());
      if (protocolVersion < 16) {
        this.skip();
      }

      client = await createClientWithFundedWallet(400000000);
      const identity = await client.platform.identities.register(200000000);
      ownerId = identity.getId().toString();
      await waitForSTPropagated();

      const contract = await client.platform.contracts.create({
        note: {
          type: 'object',
          properties: {
            tag: { type: 'string', maxLength: 32, position: 0 },
          },
          required: ['tag'],
          additionalProperties: false,
          indices: [
            {
              name: 'byTag',
              properties: [{ tag: 'asc' }],
              unique: true,
            },
          ],
        },
      }, identity);
      await client.platform.contracts.publish(contract, identity);
      contractId = contract.getId().toString();
      await waitForSTPropagated();

      const account = await client.getWalletAccount();
      privateKey = await account.identities.getIdentityPrivateKeyById(
        ownerId,
        DOCUMENT_KEY_ID,
        identity.getPublicKeyById(DOCUMENT_KEY_ID).getType(),
      );
      const owner = await sdk.identities.fetch(ownerId);
      signingKey = owner.getPublicKeyById(DOCUMENT_KEY_ID);
      signer = new evo.IdentitySigner();
      signer.addIdentityKey(signingKey, privateKey);
    });

    after(async () => {
      privateKey?.fill(0);
      signer?.free();
      if (client) {
        await client.disconnect();
      }
    });

    it('should submit a single item and verify its Wait V1 receipt', async () => {
      const intent = await build([document('singleton')]);
      try {
        await intent.submit();
        const wait = await intent.wait();
        expect(wait.executionProved).to.equal(true);
        expect(wait.receipt.code).to.equal(0);
        expect(wait.receipt.blockHeight > 0n).to.equal(true);
        expect(wait.receipt.gasUsed > 0n).to.equal(true);
        const notes = [...wait.result.documents.values()];
        expect(notes.map((note) => note.properties.tag)).to.deep.equal(['singleton']);
      } finally {
        intent.free();
      }
    });

    it('should enforce the active cap or verify a merged success and atomic paid refusal', async function checkActiveCap() {
      const tags = ['first', 'second'];
      const notes = tags.map(document);
      const currentNonce = await sdk.identities.contractNonce(ownerId, contractId) ?? 0n;
      const items = notes.map((note, index) => unsignedCreate(
        note,
        currentNonce + BigInt(index + 1),
      ));
      const transition = evo.BatchTransition.fromBatchedTransitions(items, ownerId, 0)
        .toStateTransition();
      const bytes = transition.signWithPrivateKeyBytes(privateKey, signingKey);

      try {
        // Probe node admission directly so the branch follows the running
        // network even when both builds advertise the same protocol version.
        await client.dapiClient.platform.broadcastStateTransition(Buffer.from(bytes));
      } catch (error) {
        if (error.getCode?.() !== MAX_BATCH_ITEMS_EXCEEDED) {
          throw error;
        }
        this.test.title += ' (cap = 1)';
        const after = await proofQuery(tags[0]);
        expect([...after.data.values()].filter(Boolean)).to.have.lengthOf(0);
        return;
      }

      this.test.title += ' (cap > 1)';
      const wait = await sdk.stateTransitions.waitForResponse(transition);
      expect(wait.executionProved).to.equal(true);
      expect(wait.receipt.code).to.equal(0);
      expect(wait.result).to.be.instanceOf(evo.VerifiedBatchFinalState);
      expect(wait.result.items.map((item) => item.itemIndex)).to.deep.equal([0, 1]);
      const provedTags = wait.result.items.map((item) => {
        const cell = item.cells.find(({ key }) => key.type === 'document');
        expect(cell.state.type).to.equal('present');
        return cell.state.value.document.properties.tag;
      });
      expect(provedTags).to.deep.equal(tags);

      // Each create can pass admission against the committed state. During
      // execution, the second sees the first item's unique index entry.
      const conflict = 'atomic-conflict';
      const refused = await build([document(conflict), document(conflict)]);
      try {
        await refused.submit();
        const blockHeight = await refused.wait().then(
          () => expect.fail('Expected a late paid refusal'),
          ({ refusal }) => {
            expect(refusal.itemIndex).to.equal(1);
            expect(refusal.provedIncludedPaid).to.equal(true);
            expect(refusal.receipt.code).to.equal(DUPLICATE_UNIQUE_INDEX);
            expect(refusal.receipt.gasUsed > 0n).to.equal(true);
            return refusal.receipt.blockHeight;
          },
        );
        await waitForSTPropagated();
        const after = await proofQuery(conflict);
        expect(after.metadata.height >= blockHeight).to.equal(true);
        expect([...after.data.values()].filter(Boolean)).to.have.lengthOf(0);
      } finally {
        refused.free();
      }
    });
  });
});
