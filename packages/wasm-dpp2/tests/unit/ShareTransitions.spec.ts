import { expect } from './helpers/chai.ts';
import { initWasm, wasm } from '../../dist/dpp.compressed.js';
import { dataContractId, ownerId, id } from './mocks/Document/index.js';

before(async () => {
  await initWasm();
});

// Above what a JavaScript number holds exactly, so it shows a price that was rounded on the way.
const LARGE_PRICE = 9007199254740993n;

describe('ShareTransitions', () => {
  function base(nonce = 14n) {
    return new wasm.ShareBaseTransition({ identityContractNonce: nonce, dataContractId });
  }

  function transfer() {
    return new wasm.ShareTransferTransition({ base: base(), recipientId: ownerId, shares: 250000 });
  }

  function setPrice() {
    return new wasm.ShareSetPriceTransition({
      base: base(15n),
      offer: { shares: 250000, pricePerShare: LARGE_PRICE },
    });
  }

  function withdrawal() {
    return new wasm.ShareSetPriceTransition({ base: base(15n), offer: null });
  }

  function purchase() {
    return new wasm.SharePurchaseTransition({
      base: base(16n), sellerId: id, shares: 50000, totalAgreedPrice: LARGE_PRICE,
    });
  }

  const contractBytes = () => new wasm.Identifier(dataContractId).toBytes();

  describe('ShareBaseTransition', () => {
    it('should hold the contract and the nonce it was made with', () => {
      const transition = base();

      expect(transition).to.be.an.instanceof(wasm.ShareBaseTransition);
      expect(transition.identityContractNonce).to.equal(14n);
      expect(transition.dataContractId.toBase58()).to.equal(dataContractId);
    });

    it('should set the contract and the nonce', () => {
      const transition = base();

      transition.identityContractNonce = 15n;
      transition.dataContractId = ownerId;

      expect(transition.identityContractNonce).to.equal(15n);
      expect(transition.dataContractId.toBase58()).to.equal(ownerId);
    });

    it('should refuse options without a contract or a nonce', () => {
      expect(() => new wasm.ShareBaseTransition({ identityContractNonce: 1n } as never)).to.throw();
      expect(() => new wasm.ShareBaseTransition({ dataContractId } as never)).to.throw();
    });

    it('should refuse a nonce that is no whole number of 64 bits, and keep the one it has', () => {
      const transition = base();

      for (const nonce of [1.5, -1, -1n, 2n ** 64n, 2n ** 64n + 5n, Number.NaN, 'many', {}, null]) {
        expect(() => { transition.identityContractNonce = nonce as never; }, String(nonce)).to.throw();
        // Not narrowed to a nonce the caller did not write.
        expect(transition.identityContractNonce).to.equal(14n);
      }

      // The largest nonce there is fits.
      transition.identityContractNonce = 2n ** 64n - 1n;
      expect(transition.identityContractNonce).to.equal(2n ** 64n - 1n);
    });

    it('should convert to an object and to JSON in its wire shape, and read both back', () => {
      const transition = base();
      const object = transition.toObject();

      expect(Object.keys(object).sort()).to.deep.equal([
        '$baseFormatVersion', '$dataContractId', '$identity-contract-nonce',
      ]);
      expect(object.$baseFormatVersion).to.equal('0');
      expect(object['$identity-contract-nonce']).to.equal(14n);
      expect(object.$dataContractId).to.be.instanceOf(Uint8Array);
      expect(object.$dataContractId).to.deep.equal(contractBytes());
      expect(transition.toJSON()).to.deep.equal({
        $baseFormatVersion: '0',
        '$identity-contract-nonce': 14,
        $dataContractId: dataContractId,
      });

      for (const restored of [
        wasm.ShareBaseTransition.fromObject(object),
        wasm.ShareBaseTransition.fromJSON(transition.toJSON()),
        wasm.ShareBaseTransition.fromJSON(JSON.parse(JSON.stringify(transition))),
      ]) {
        expect(restored.identityContractNonce).to.equal(14n);
        expect(restored.dataContractId.toBase58()).to.equal(dataContractId);
      }
    });
  });

  describe('ShareTransferTransition', () => {
    it('should hold the fields it was made with', () => {
      const transition = transfer();

      expect(transition).to.be.an.instanceof(wasm.ShareTransferTransition);
      expect(transition.base).to.be.an.instanceof(wasm.ShareBaseTransition);
      expect(transition.base.identityContractNonce).to.equal(14n);
      expect(transition.recipientId.toBase58()).to.equal(ownerId);
      expect(transition.shares).to.equal(250000);
    });

    it('should set its fields', () => {
      const transition = transfer();

      transition.base = base(20n);
      transition.recipientId = id;
      transition.shares = 3;

      expect(transition.base.identityContractNonce).to.equal(20n);
      expect(transition.recipientId.toBase58()).to.equal(id);
      expect(transition.shares).to.equal(3);
    });

    it('should refuse shares that are no whole number of 32 bits, and keep the number it has', () => {
      const transition = transfer();

      for (const shares of [1.5, -1, 2 ** 32, 2 ** 32 + 1, Number.NaN, Infinity, 5n, 'many', {}, null]) {
        expect(() => { transition.shares = shares as never; }, String(shares)).to.throw();
        // Not narrowed to a number the caller did not write: `2 ** 32 + 1` is not 1 share.
        expect(transition.shares).to.equal(250000);
      }

      transition.shares = 2 ** 32 - 1;
      expect(transition.shares).to.equal(2 ** 32 - 1);
    });

    it('should leave a base it was given usable, for the next transition and for its owner', () => {
      const shared = base(30n);
      const first = transfer();
      const second = purchase();
      const third = withdrawal();

      first.base = shared;
      second.base = shared;
      third.base = shared;

      // The base was copied, not taken: it still answers, and a change to it reaches no
      // transition that was given it before.
      expect(shared.identityContractNonce).to.equal(30n);
      shared.identityContractNonce = 31n;
      for (const transition of [first, second, third]) {
        expect(transition.base.identityContractNonce).to.equal(30n);
      }
    });

    it('should not judge the number of shares: dpp does, when the batch is validated', () => {
      const transition = new wasm.ShareTransferTransition({ base: base(), recipientId: ownerId, shares: 0 });

      expect(transition.shares).to.equal(0);
    });

    it('should convert to an object with every field in its wire shape', () => {
      const object = transfer().toObject();

      expect(Object.keys(object).sort()).to.deep.equal([
        '$baseFormatVersion', '$dataContractId', '$formatVersion', '$identity-contract-nonce',
        'recipientId', 'shares',
      ]);
      expect(object.$formatVersion).to.equal('0');
      expect(object.$baseFormatVersion).to.equal('0');
      expect(object['$identity-contract-nonce']).to.equal(14n);
      expect(object.$dataContractId).to.be.instanceOf(Uint8Array);
      expect(object.$dataContractId).to.deep.equal(contractBytes());
      expect(object.recipientId).to.be.instanceOf(Uint8Array);
      expect(object.recipientId).to.have.lengthOf(32);
      expect(object.shares).to.equal(250000);
    });

    it('should convert to JSON with every field in its wire shape', () => {
      expect(transfer().toJSON()).to.deep.equal({
        $formatVersion: '0',
        $baseFormatVersion: '0',
        '$identity-contract-nonce': 14,
        $dataContractId: dataContractId,
        recipientId: ownerId,
        shares: 250000,
      });
    });

    it('should read back what toObject() and toJSON() write', () => {
      const transition = transfer();

      for (const restored of [
        wasm.ShareTransferTransition.fromObject(transition.toObject()),
        wasm.ShareTransferTransition.fromJSON(transition.toJSON()),
        wasm.ShareTransferTransition.fromJSON(JSON.parse(JSON.stringify(transition))),
      ]) {
        expect(restored.toJSON()).to.deep.equal(transition.toJSON());
        expect(restored.recipientId.toBase58()).to.equal(ownerId);
        expect(restored.shares).to.equal(250000);
      }
    });
  });

  describe('ShareSetPriceTransition', () => {
    it('should hold the offer it was made with', () => {
      const transition = setPrice();

      expect(transition).to.be.an.instanceof(wasm.ShareSetPriceTransition);
      expect(transition.base.identityContractNonce).to.equal(15n);
      expect(transition.offer).to.deep.equal({ shares: 250000, pricePerShare: LARGE_PRICE });
    });

    it('should be the withdrawal of an offer when made with null', () => {
      expect(withdrawal().offer).to.equal(undefined);
    });

    it('should refuse options that leave the offer out, so that nothing is withdrawn by omission', () => {
      expect(() => new wasm.ShareSetPriceTransition({ base: base() } as never))
        .to.throw(/offer.*required/);
      expect(() => new wasm.ShareSetPriceTransition({ base: base(), offer: undefined } as never))
        .to.throw(/offer.*required/);
    });

    it('should report an offer that cannot be read as that, not as one left out', () => {
      const options = {
        base: base(),
        get offer(): never { throw new Error('the lookup of the offer failed'); },
      };

      expect(() => new wasm.ShareSetPriceTransition(options))
        .to.throw(/failed to read 'offer'.*the lookup of the offer failed/);
    });

    it('should refuse an offer that is not a number of shares and a price', () => {
      for (const offer of [{ shares: 1 }, { pricePerShare: 1n }, 5, 'offer', { shares: 1.5, pricePerShare: 1n }]) {
        expect(() => new wasm.ShareSetPriceTransition({ base: base(), offer } as never)).to.throw();
      }
    });

    it('should set the offer and withdraw it', () => {
      const transition = withdrawal();

      transition.offer = { shares: 7, pricePerShare: 9n };
      expect(transition.offer).to.deep.equal({ shares: 7, pricePerShare: 9n });

      transition.offer = null;
      expect(transition.offer).to.equal(undefined);

      transition.base = base(21n);
      expect(transition.base.identityContractNonce).to.equal(21n);
    });

    it('should not withdraw an offer when it is set to undefined, or to an offer it cannot read', () => {
      const transition = setPrice();
      const lookup: { offer?: { shares: number; pricePerShare: bigint } } = {};
      const unreadable = [
        lookup.offer,
        undefined,
        { shares: 1.5, pricePerShare: 1n },
        { shares: 2 ** 32 + 1, pricePerShare: 1n },
        { shares: 1, pricePerShare: 2n ** 64n },
        { shares: 1, pricePerShare: -1n },
        { shares: 1 },
      ];

      for (const offer of unreadable) {
        expect(() => { transition.offer = offer as never; }, JSON.stringify(offer ?? null, (_, v) => String(v)))
          .to.throw();
        // The offer it had stands: nothing was withdrawn and nothing was narrowed.
        expect(transition.offer).to.deep.equal({ shares: 250000, pricePerShare: LARGE_PRICE });
      }
      expect(() => { transition.offer = undefined as never; }).to.throw(/offer.*required/);
    });

    it('should read an object or JSON without the offer key as the protocol reads it', () => {
      // The wrapper converts through the protocol's own reader and adds no rule to it: there a
      // key that is left out and a null are the same, the withdrawal of the offer. The typed
      // forms require the key, so that TypeScript refuses what the constructor refuses.
      const objectWithoutOffer: Record<string, unknown> = { ...setPrice().toObject() };
      const jsonWithoutOffer: Record<string, unknown> = { ...setPrice().toJSON() };
      delete objectWithoutOffer.offer;
      delete jsonWithoutOffer.offer;

      expect(wasm.ShareSetPriceTransition.fromObject(objectWithoutOffer as never).offer).to.equal(undefined);
      expect(wasm.ShareSetPriceTransition.fromJSON(jsonWithoutOffer as never).offer).to.equal(undefined);
    });

    it('should convert an offer to an object with the price as a bigint', () => {
      const object = setPrice().toObject();

      expect(Object.keys(object).sort()).to.deep.equal([
        '$baseFormatVersion', '$dataContractId', '$formatVersion', '$identity-contract-nonce', 'offer',
      ]);
      expect(object.$formatVersion).to.equal('0');
      expect(object.$baseFormatVersion).to.equal('0');
      expect(object['$identity-contract-nonce']).to.equal(15n);
      expect(object.$dataContractId).to.deep.equal(contractBytes());
      expect(object.offer).to.deep.equal({ shares: 250000, pricePerShare: LARGE_PRICE });
    });

    it('should convert an offer to JSON with a price above the safe integers as a string', () => {
      expect(setPrice().toJSON()).to.deep.equal({
        $formatVersion: '0',
        $baseFormatVersion: '0',
        '$identity-contract-nonce': 15,
        $dataContractId: dataContractId,
        offer: { shares: 250000, pricePerShare: '9007199254740993' },
      });

      const small = new wasm.ShareSetPriceTransition({
        base: base(15n), offer: { shares: 200000, pricePerShare: 1000n },
      });
      expect(small.toJSON().offer).to.deep.equal({ shares: 200000, pricePerShare: 1000 });
    });

    it('should convert a withdrawal with a null offer', () => {
      expect(withdrawal().toJSON()).to.deep.equal({
        $formatVersion: '0',
        $baseFormatVersion: '0',
        '$identity-contract-nonce': 15,
        $dataContractId: dataContractId,
        offer: null,
      });
      const object = withdrawal().toObject();
      expect('offer' in object).to.equal(true);
      expect(object.offer).to.equal(undefined);
      expect(wasm.ShareSetPriceTransition.fromObject({ ...object, offer: null }).offer).to.equal(undefined);
    });

    it('should read back what toObject() and toJSON() write, for an offer and for a withdrawal', () => {
      for (const transition of [setPrice(), withdrawal()]) {
        for (const restored of [
          wasm.ShareSetPriceTransition.fromObject(transition.toObject()),
          wasm.ShareSetPriceTransition.fromJSON(transition.toJSON()),
          wasm.ShareSetPriceTransition.fromJSON(JSON.parse(JSON.stringify(transition))),
        ]) {
          expect(restored.toJSON()).to.deep.equal(transition.toJSON());
          expect(restored.offer).to.deep.equal(transition.offer);
        }
      }
    });
  });

  describe('SharePurchaseTransition', () => {
    it('should hold the fields it was made with', () => {
      const transition = purchase();

      expect(transition).to.be.an.instanceof(wasm.SharePurchaseTransition);
      expect(transition.base.identityContractNonce).to.equal(16n);
      expect(transition.sellerId.toBase58()).to.equal(id);
      expect(transition.shares).to.equal(50000);
      expect(transition.totalAgreedPrice).to.equal(LARGE_PRICE);
    });

    it('should set its fields', () => {
      const transition = purchase();

      transition.base = base(22n);
      transition.sellerId = ownerId;
      transition.shares = 4;
      transition.totalAgreedPrice = 60000000n;

      expect(transition.base.identityContractNonce).to.equal(22n);
      expect(transition.sellerId.toBase58()).to.equal(ownerId);
      expect(transition.shares).to.equal(4);
      expect(transition.totalAgreedPrice).to.equal(60000000n);
    });

    it('should refuse shares and a total that are no whole numbers, and keep what it has', () => {
      const transition = purchase();

      for (const shares of [1.5, -1, 2 ** 32 + 1, Number.NaN, 5n, null]) {
        expect(() => { transition.shares = shares as never; }, String(shares)).to.throw();
        expect(transition.shares).to.equal(50000);
      }
      for (const total of [1.5, -1, -1n, 2n ** 64n, 2n ** 64n + 60000000n, Number.NaN, 'a lot', null]) {
        expect(() => { transition.totalAgreedPrice = total as never; }, String(total)).to.throw();
        // Not narrowed: 2 ** 64 + 60,000,000 is not an agreement to pay 60,000,000.
        expect(transition.totalAgreedPrice).to.equal(LARGE_PRICE);
      }

      transition.totalAgreedPrice = 2n ** 64n - 1n;
      expect(transition.totalAgreedPrice).to.equal(2n ** 64n - 1n);
    });

    it('should refuse options without the total the buyer agrees to', () => {
      expect(() => new wasm.SharePurchaseTransition({ base: base(), sellerId: id, shares: 1 } as never))
        .to.throw(/totalAgreedPrice/);
    });

    it('should convert to an object with the agreed total as a bigint', () => {
      const object = purchase().toObject();

      expect(Object.keys(object).sort()).to.deep.equal([
        '$baseFormatVersion', '$dataContractId', '$formatVersion', '$identity-contract-nonce',
        'sellerId', 'shares', 'totalAgreedPrice',
      ]);
      expect(object.$formatVersion).to.equal('0');
      expect(object.$baseFormatVersion).to.equal('0');
      expect(object['$identity-contract-nonce']).to.equal(16n);
      expect(object.$dataContractId).to.deep.equal(contractBytes());
      expect(object.sellerId).to.be.instanceOf(Uint8Array);
      expect(object.sellerId).to.deep.equal(new wasm.Identifier(id).toBytes());
      expect(object.shares).to.equal(50000);
      expect(object.totalAgreedPrice).to.equal(LARGE_PRICE);
    });

    it('should convert to JSON with an agreed total above the safe integers as a string', () => {
      expect(purchase().toJSON()).to.deep.equal({
        $formatVersion: '0',
        $baseFormatVersion: '0',
        '$identity-contract-nonce': 16,
        $dataContractId: dataContractId,
        sellerId: id,
        shares: 50000,
        totalAgreedPrice: '9007199254740993',
      });
    });

    it('should read back what toObject() and toJSON() write', () => {
      const transition = purchase();

      for (const restored of [
        wasm.SharePurchaseTransition.fromObject(transition.toObject()),
        wasm.SharePurchaseTransition.fromJSON(transition.toJSON()),
        wasm.SharePurchaseTransition.fromJSON(JSON.parse(JSON.stringify(transition))),
      ]) {
        expect(restored.toJSON()).to.deep.equal(transition.toJSON());
        expect(restored.totalAgreedPrice).to.equal(LARGE_PRICE);
      }
    });
  });

  describe('ShareTransition', () => {
    it('should wrap each action and give it back', () => {
      const cases = [
        [transfer(), 'transfer', wasm.ShareTransferTransition],
        [setPrice(), 'setPrice', wasm.ShareSetPriceTransition],
        [withdrawal(), 'setPrice', wasm.ShareSetPriceTransition],
        [purchase(), 'purchase', wasm.SharePurchaseTransition],
      ] as const;
      for (const [inner, action, type] of cases) {
        const transition = new wasm.ShareTransition(inner);

        expect(transition).to.be.an.instanceof(wasm.ShareTransition);
        expect(transition.action).to.equal(action);
        expect(transition.transition).to.be.an.instanceof(type);
        expect(transition.transition.toJSON()).to.deep.equal(inner.toJSON());
        expect(transition.dataContractId.toBase58()).to.equal(dataContractId);
        expect(transition.identityContractNonce).to.equal(inner.base.identityContractNonce);
      }
    });

    it('should refuse anything that is not a fee share action', () => {
      expect(() => new wasm.ShareTransition(base() as never)).to.throw('Bad share transition input');
      expect(() => new wasm.ShareTransition({} as never)).to.throw('Bad share transition input');
      expect(() => new wasm.ShareTransition(undefined as never)).to.throw('Bad share transition input');
    });

    it('should set the nonce and the contract of the action it wraps', () => {
      const transition = new wasm.ShareTransition(purchase());

      transition.identityContractNonce = 0n;
      transition.dataContractId = ownerId;

      expect(transition.identityContractNonce).to.equal(0n);
      expect(transition.dataContractId.toBase58()).to.equal(ownerId);
      const inner = transition.transition;
      expect(inner.base.identityContractNonce).to.equal(0n);
      expect(inner.base.dataContractId.toBase58()).to.equal(ownerId);
    });

    it('should refuse a nonce that is no whole number of 64 bits, and keep the one it has', () => {
      const transition = new wasm.ShareTransition(purchase());

      for (const nonce of [1.5, -1n, 2n ** 64n, 'many', null]) {
        expect(() => { transition.identityContractNonce = nonce as never; }, String(nonce)).to.throw();
        expect(transition.identityContractNonce).to.equal(16n);
      }
    });

    it('should convert to the action\'s own shape tagged with $action', () => {
      const transition = new wasm.ShareTransition(setPrice());

      expect(transition.toJSON()).to.deep.equal({ $action: 'setPrice', ...setPrice().toJSON() });

      const object = transition.toObject();
      expect(object.$action).to.equal('setPrice');
      expect(object['$identity-contract-nonce']).to.equal(15n);
      expect(object.$dataContractId).to.deep.equal(contractBytes());
      expect(object.offer).to.deep.equal({ shares: 250000, pricePerShare: LARGE_PRICE });
    });

    it('should read back what toObject() and toJSON() write, whatever the action', () => {
      for (const inner of [transfer(), setPrice(), withdrawal(), purchase()]) {
        const transition = new wasm.ShareTransition(inner);

        for (const restored of [
          wasm.ShareTransition.fromObject(transition.toObject()),
          wasm.ShareTransition.fromJSON(transition.toJSON()),
          wasm.ShareTransition.fromJSON(JSON.parse(JSON.stringify(transition))),
        ]) {
          expect(restored.action).to.equal(transition.action);
          expect(restored.toJSON()).to.deep.equal(transition.toJSON());
        }
      }
    });
  });

  describe('in a batch', () => {
    function batched(inner = transfer()) {
      return new wasm.BatchedTransition(new wasm.ShareTransition(inner));
    }

    it('should be a batched transition, and come back out of one', () => {
      const item = batched();

      expect(item).to.be.an.instanceof(wasm.BatchedTransition);
      expect(item.dataContractId.toBase58()).to.equal(dataContractId);

      const transition = item.toTransition();
      expect(transition).to.be.an.instanceof(wasm.ShareTransition);
      expect((transition).action).to.equal('transfer');
      expect(transition.toJSON()).to.deep.equal({ $action: 'transfer', ...transfer().toJSON() });
    });

    it('should set the contract of a batched fee share transition', () => {
      const item = batched(purchase());

      item.dataContractId = ownerId;

      expect(item.dataContractId.toBase58()).to.equal(ownerId);
      expect(item.toTransition()).to.be.an.instanceof(wasm.ShareTransition);
    });

    it('should travel in the bytes of a batch beside a token item', () => {
      const token = new wasm.BatchedTransition(new wasm.TokenTransition(new wasm.TokenMintTransition({
        base: new wasm.TokenBaseTransition({
          identityContractNonce: 13n, tokenContractPosition: 1, dataContractId, tokenId: ownerId,
        }),
        issuedToIdentityId: ownerId,
        amount: 9999n,
      })));
      const batch = wasm.BatchTransition.fromBatchedTransitions(
        [token, batched(transfer()), batched(setPrice()), batched(withdrawal()), batched(purchase())],
        ownerId,
        0,
      );

      const bytes = batch.toBytes();
      const restored = wasm.BatchTransition.fromBytes(bytes);

      expect(restored.toBytes()).to.deep.equal(bytes);
      const items = restored.transitions.map((item) => item.toTransition());
      expect(items[0]).to.be.an.instanceof(wasm.TokenTransition);
      const actions = items.slice(1).map((item) => {
        expect(item).to.be.an.instanceof(wasm.ShareTransition);
        return (item as InstanceType<typeof wasm.ShareTransition>).action;
      });
      expect(actions).to.deep.equal(['transfer', 'setPrice', 'setPrice', 'purchase']);
      expect(items[4].toJSON()).to.deep.equal({ $action: 'purchase', ...purchase().toJSON() });
    });

    it('should start the bytes of a transfer with the kind and the action, as the network reads it', () => {
      const one = wasm.BatchTransition.fromBatchedTransitions([batched()], ownerId, 0).toBytes();
      const hex = Buffer.from(one).toString('hex');
      const contractHex = Buffer.from(contractBytes()).toString('hex');
      const recipientHex = Buffer.from(new wasm.Identifier(ownerId).toBytes()).toString('hex');

      // The share kind (02), transfer (00), its version (00), the base's version (00), the nonce
      // (14), the contract, the recipient, then the shares.
      expect(hex).to.include(`020000000e${contractHex}${recipientHex}`);
    });

    it('should write a fee share item into the JSON of a batch tagged as a share', () => {
      const batch = wasm.BatchTransition.fromBatchedTransitions([batched(purchase())], ownerId, 0);

      const json = batch.toJSON();

      expect(json.transitions).to.deep.equal([
        { $transition: 'share', $action: 'purchase', ...purchase().toJSON() },
      ]);
      const restored = wasm.BatchTransition.fromJSON(json);
      expect(restored.toBytes()).to.deep.equal(batch.toBytes());
    });
  });
});
