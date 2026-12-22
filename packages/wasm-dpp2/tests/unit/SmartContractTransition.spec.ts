import { expect } from './helpers/chai.ts';
import { initWasm, wasm } from '../../dist/dpp.compressed.js';

before(async () => {
  await initWasm();
});

const OWNER_ID = '11111111111111111111111111111111';
const CONTRACT_ID = 'H2pb35GtKpjLinncBYeMsXkdDYXCbsFzzVmssce6pSJ1';
const MAX_U64 = 18446744073709551615n;

const callAction = {
  $type: 'call' as const,
  method: 'swap',
  version: 3,
  arguments: new Uint8Array([1, 2, 3]),
  deposits: [{ asset: { $type: 'credits' as const }, amount: MAX_U64 }],
  rights: [{
    $type: 'pull' as const,
    amount: { asset: { $type: 'token' as const, tokenId: CONTRACT_ID }, amount: 5n },
  }],
  maxUnits: 1000n,
  maxFee: 2000n,
};

function createTransition(action: unknown = callAction, userFeeIncrease?: number) {
  return new wasm.SmartContractTransition({
    ownerId: OWNER_ID,
    dataContractId: CONTRACT_ID,
    identityContractNonce: BigInt(7),
    action: action as never,
    userFeeIncrease,
  });
}

describe('SmartContractTransition', () => {
  describe('constructor()', () => {
    it('should create a call and return its action as it was given', () => {
      const transition = createTransition(callAction, 3);

      expect(transition).to.be.an.instanceof(wasm.SmartContractTransition);
      expect(transition.ownerId.toString()).to.equal(OWNER_ID);
      expect(transition.dataContractId.toString()).to.equal(CONTRACT_ID);
      expect(transition.identityContractNonce).to.equal(BigInt(7));
      expect(transition.userFeeIncrease).to.equal(3);
      expect(transition.action).to.deep.equal(callAction);
    });

    it('should take ids as Identifier, bytes and base58, and leave out what is empty', () => {
      const action = {
        $type: 'call',
        method: 'swap',
        arguments: new Uint8Array(),
        version: undefined,
        maxUnits: 1000,
        maxFee: '2000',
      };
      expect(createTransition(action).action).to.deep.equal({
        ...action, deposits: [], rights: [], maxUnits: 1000n, maxFee: 2000n,
      });

      const id = new wasm.Identifier(CONTRACT_ID);
      for (const jobId of [CONTRACT_ID, id, id.toBytes()]) {
        const transition = createTransition({ $type: 'cancelJob', jobId });
        expect(transition.action).to.deep.equal({ $type: 'cancelJob', jobId: CONTRACT_ID });
      }
    });

    it('should refuse input that would change on its way', () => {
      const unsafe = Number.MAX_SAFE_INTEGER + 2;
      const itself: Record<string, unknown> = { $type: 'cancelJob' };
      itself.jobId = itself;
      for (const action of [
        { ...callAction, maxFee: unsafe },
        { ...callAction, deposits: [{ asset: { $type: 'credits' }, amount: unsafe }] },
        { $type: 'deposit', bucket: BigInt('1'.repeat(40)), amounts: callAction.deposits },
        { ...callAction, maxUnit: 5 },
        { $type: 'storeCode', modules: new Map([[0, new Uint8Array(1)]]) },
        { $type: 'cancelJob', jobId: new Date(0) },
        itself,
      ]) {
        expect(() => createTransition(action)).to.throw();
      }
    });

    it('should refuse an unknown action', () => {
      expect(() => createTransition({ $type: 'explode' })).to.throw();
      expect(() => createTransition({ $type: 'cancelJob' })).to.throw();
    });
  });

  describe('serialization', () => {
    const actions = [
      callAction,
      { $type: 'storeCode', modules: [new Uint8Array([0, 0x61, 0x73, 0x6d])] },
      { $type: 'cancelPendingVersion', version: 2 },
      { $type: 'setVersionStatus', version: 1, status: 'unsupported' },
      { $type: 'cancelJob', jobId: CONTRACT_ID },
      {
        $type: 'deposit',
        bucket: 'main',
        amounts: [{ asset: { $type: 'credits' }, amount: 1n }],
      },
      { $type: 'proposeNetworkAction', networkAction: { $type: 'freeze' } },
      {
        $type: 'proposeNetworkAction',
        networkAction: {
          $type: 'recoverTokens',
          recovery: {
            bucket: 'main', tokenId: CONTRACT_ID, amount: 9n, recipientId: OWNER_ID,
          },
        },
      },
      {
        $type: 'deploy',
        manifest: {
          $formatVersion: '0',
          abiVersion: 1,
          modules: [{
            name: 'pool', codeHash: new Uint8Array(32).fill(1), exports: ['swap'], dependencies: [],
          }],
          methods: [],
          predicates: [],
          capabilities: ['tokens'],
          policy: {
            update: 'owner',
            noticeMs: 0n,
            receipts: { keepFor: 5n },
            deposits: { credits: true, tokens: { listed: [CONTRACT_ID] }, bucket: 'main' },
          },
        },
        modules: [],
      },
    ];

    it('should round trip every action through bytes, objects and JSON', () => {
      for (const action of actions) {
        const transition = createTransition(action, 4);
        const bytes = transition.toBytes();
        const same = (restored: InstanceType<typeof wasm.SmartContractTransition>) => {
          expect(restored.toBytes()).to.deep.equal(bytes);
          expect(restored.action).to.deep.equal(action);
        };

        same(wasm.SmartContractTransition.fromBytes(bytes));
        same(wasm.SmartContractTransition.fromBase64(transition.toBase64()));
        same(wasm.SmartContractTransition.fromHex(transition.toHex()));
        same(wasm.SmartContractTransition.fromObject(transition.toObject()));
        same(wasm.SmartContractTransition.fromJSON(transition.toJSON()));
      }
    });

    it('should write ids in base58, bytes in base64 and large numbers as strings in JSON', () => {
      const json = createTransition().toJSON();

      expect(json.dataContractId).to.equal(CONTRACT_ID);
      expect(json.identityContractNonce).to.equal(7);
      const { action } = json;
      if (action.$type !== 'call') {
        throw new Error('expected a call');
      }
      expect(action.arguments).to.equal('AQID');
      expect(action.deposits).to.deep.equal([
        { asset: { $type: 'credits' }, amount: MAX_U64.toString() },
      ]);
      expect(action.maxUnits).to.equal(1000);
    });
  });

  describe('setters', () => {
    it('should update the nonce, the ids, the action and the fee', () => {
      const transition = createTransition();

      transition.identityContractNonce = BigInt(8);
      transition.userFeeIncrease = 2;
      transition.action = { $type: 'cancelPendingVersion', version: 5 };
      transition.ownerId = CONTRACT_ID;
      transition.dataContractId = OWNER_ID;

      expect(transition.identityContractNonce).to.equal(BigInt(8));
      expect(transition.userFeeIncrease).to.equal(2);
      expect(transition.action).to.deep.equal({ $type: 'cancelPendingVersion', version: 5 });
      expect(transition.ownerId.toString()).to.equal(CONTRACT_ID);
      expect(transition.dataContractId.toString()).to.equal(OWNER_ID);
    });
  });

  describe('toStateTransition() / fromStateTransition()', () => {
    it('should convert to and from a generic state transition', () => {
      const transition = createTransition();
      const generic = transition.toStateTransition();

      expect(generic.actionTypeNumber).to.equal(30);
      expect(generic.identityContractNonce).to.equal(BigInt(7));
      expect(generic.identityNonce).to.equal(undefined);
      expect(wasm.SmartContractTransition.fromStateTransition(generic).toBytes())
        .to.deep.equal(transition.toBytes());
    });
  });
});
