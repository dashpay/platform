import { expect } from './helpers/chai.ts';
import { initWasm, wasm } from '../../dist/dpp.compressed.js';
import { dataContractId, ownerId, id } from './mocks/Document/index.js';

before(async () => {
  await initWasm();
});

// Above 64 bits, so it shows a total that was narrowed on the way.
const ABOVE_U64 = 18446744073709551616n;
// Above what a JavaScript number holds exactly.
const ABOVE_SAFE = 9007199254740993n;

const bytesOf = (identifier: string) => new wasm.Identifier(identifier).toBytes();

const holdingJson = { shares: 600000, settledIndex: 12, unclaimed: 0 };
const holding = { shares: 600000, settledIndex: 12n, unclaimed: 0n };
const offerJson = { shares: 200000, pricePerShare: 1000 };
const offer = { shares: 200000, pricePerShare: 1000n };

describe('fee share proof results', () => {
  describe('VerifiedContractFeeShareClaim', () => {
    const json = {
      contractId: dataContractId,
      claimantId: ownerId,
      balance: 9000000,
      holding: holdingJson,
      potCredits: 5145000,
      paidOut: ABOVE_U64.toString(),
      owed: 0,
      lastClaim: { epochIndex: 7, timeMs: 1700000600000, claimantId: ownerId },
    };

    it('should give the state of the claimant and of the pot', () => {
      const result = wasm.VerifiedContractFeeShareClaim.fromJSON(json);

      expect(result).to.be.an.instanceof(wasm.VerifiedContractFeeShareClaim);
      expect(result.contractId.toBase58()).to.equal(dataContractId);
      expect(result.claimantId.toBase58()).to.equal(ownerId);
      expect(result.balance).to.equal(9000000n);
      expect(result.holding).to.deep.equal(holding);
      expect(result.potCredits).to.equal(5145000n);
      // 128 bits, exactly.
      expect(result.paidOut).to.equal(ABOVE_U64);
      expect(result.owed).to.equal(0n);
      const lastClaim = result.lastClaim!;
      expect(lastClaim.epochIndex).to.equal(7);
      expect(lastClaim.timeMs).to.equal(1700000600000n);
      expect(lastClaim.claimantId).to.be.an.instanceof(wasm.Identifier);
      expect(lastClaim.claimantId.toBase58()).to.equal(ownerId);
    });

    it('should state no amount paid', () => {
      const result = wasm.VerifiedContractFeeShareClaim.fromJSON(json);

      for (const stated of [result, result.toObject(), result.toJSON()]) {
        for (const key of ['claimed', 'paid', 'amount', 'payout']) {
          expect(key in stated, key).to.equal(false);
        }
      }
    });

    it('should leave out a holding and a last claim the state does not have', () => {
      const result = wasm.VerifiedContractFeeShareClaim.fromJSON({ ...json, holding: null, lastClaim: null });

      expect(result.holding).to.equal(undefined);
      expect(result.lastClaim).to.equal(undefined);
      expect(result.toObject().holding).to.equal(undefined);
      expect(result.toObject().lastClaim).to.equal(undefined);
      expect(result.toJSON().holding).to.equal(null);
      expect(result.toJSON().lastClaim).to.equal(null);
    });

    it('should convert to an object with identifiers as bytes and amounts as bigints', () => {
      const object = wasm.VerifiedContractFeeShareClaim.fromJSON(json).toObject();

      expect(Object.keys(object).sort()).to.deep.equal([
        'balance', 'claimantId', 'contractId', 'holding', 'lastClaim', 'owed', 'paidOut', 'potCredits',
      ]);
      expect(object.contractId).to.be.instanceOf(Uint8Array);
      expect(object.contractId).to.deep.equal(bytesOf(dataContractId));
      expect(object.claimantId).to.deep.equal(bytesOf(ownerId));
      expect(object.balance).to.equal(9000000n);
      expect(object.holding).to.deep.equal(holding);
      expect(object.potCredits).to.equal(5145000n);
      expect(object.paidOut).to.equal(ABOVE_U64);
      expect(object.owed).to.equal(0n);
      expect(object.lastClaim!.epochIndex).to.equal(7);
      expect(object.lastClaim!.timeMs).to.equal(1700000600000n);
      expect(object.lastClaim!.claimantId).to.deep.equal(bytesOf(ownerId));
    });

    it('should convert to JSON with a total above the safe integers as a decimal string', () => {
      const result = wasm.VerifiedContractFeeShareClaim.fromJSON(json);

      expect(result.toJSON()).to.deep.equal(json);
      expect(JSON.parse(JSON.stringify(result))).to.deep.equal(json);
    });

    it('should read back what toObject() and toJSON() write', () => {
      const result = wasm.VerifiedContractFeeShareClaim.fromJSON(json);

      for (const restored of [
        wasm.VerifiedContractFeeShareClaim.fromObject(result.toObject()),
        wasm.VerifiedContractFeeShareClaim.fromJSON(result.toJSON()),
      ]) {
        expect(restored.toJSON()).to.deep.equal(json);
        expect(restored.paidOut).to.equal(ABOVE_U64);
      }
    });

    it('should read every amount written as a decimal string', () => {
      const result = wasm.VerifiedContractFeeShareClaim.fromJSON({
        ...json,
        balance: '9000000',
        potCredits: '5145000',
        owed: '0',
        holding: { shares: 600000, settledIndex: '12', unclaimed: '0' },
      });

      expect(result.toJSON()).to.deep.equal(json);
    });
  });

  describe('VerifiedContractFeeShareTransfer', () => {
    const json = {
      contractId: dataContractId,
      senderId: ownerId,
      senderHolding: { shares: 500000, settledIndex: ABOVE_SAFE.toString(), unclaimed: 7200000 },
      senderOffer: offerJson,
      recipientId: id,
      recipientHolding: { shares: 100000, settledIndex: ABOVE_SAFE.toString(), unclaimed: 0 },
    };

    it('should give the holdings of both identities and the sender\'s offer', () => {
      const result = wasm.VerifiedContractFeeShareTransfer.fromJSON(json);

      expect(result).to.be.an.instanceof(wasm.VerifiedContractFeeShareTransfer);
      expect(result.contractId.toBase58()).to.equal(dataContractId);
      expect(result.senderId.toBase58()).to.equal(ownerId);
      expect(result.senderHolding).to.deep.equal({ shares: 500000, settledIndex: ABOVE_SAFE, unclaimed: 7200000n });
      expect(result.senderOffer).to.deep.equal(offer);
      expect(result.recipientId.toBase58()).to.equal(id);
      expect(result.recipientHolding).to.deep.equal({ shares: 100000, settledIndex: ABOVE_SAFE, unclaimed: 0n });
    });

    it('should leave out a holding that was removed and an offer the sender does not have', () => {
      const result = wasm.VerifiedContractFeeShareTransfer.fromJSON({
        ...json, senderHolding: null, senderOffer: null, recipientHolding: null,
      });

      expect(result.senderHolding).to.equal(undefined);
      expect(result.senderOffer).to.equal(undefined);
      expect(result.recipientHolding).to.equal(undefined);
      const object = result.toObject();
      expect(object.senderHolding).to.equal(undefined);
      expect(object.senderOffer).to.equal(undefined);
      expect(object.recipientHolding).to.equal(undefined);
      expect(result.toJSON()).to.deep.equal({
        ...json, senderHolding: null, senderOffer: null, recipientHolding: null,
      });
    });

    it('should convert to an object and to JSON, and read both back', () => {
      const result = wasm.VerifiedContractFeeShareTransfer.fromJSON(json);
      const object = result.toObject();

      expect(Object.keys(object).sort()).to.deep.equal([
        'contractId', 'recipientHolding', 'recipientId', 'senderHolding', 'senderId', 'senderOffer',
      ]);
      expect(object.contractId).to.deep.equal(bytesOf(dataContractId));
      expect(object.senderId).to.deep.equal(bytesOf(ownerId));
      expect(object.recipientId).to.deep.equal(bytesOf(id));
      expect(object.senderHolding!.settledIndex).to.equal(ABOVE_SAFE);
      expect(object.senderOffer).to.deep.equal(offer);
      expect(result.toJSON()).to.deep.equal(json);
      expect(wasm.VerifiedContractFeeShareTransfer.fromObject(object).toJSON()).to.deep.equal(json);
      expect(wasm.VerifiedContractFeeShareTransfer.fromJSON(JSON.parse(JSON.stringify(result))).toJSON())
        .to.deep.equal(json);
    });
  });

  describe('VerifiedContractFeeShareOffer', () => {
    const json = {
      contractId: dataContractId,
      sellerId: ownerId,
      offer: { shares: 250000, pricePerShare: ABOVE_SAFE.toString() },
    };

    it('should give the seller\'s offer', () => {
      const result = wasm.VerifiedContractFeeShareOffer.fromJSON(json);

      expect(result).to.be.an.instanceof(wasm.VerifiedContractFeeShareOffer);
      expect(result.contractId.toBase58()).to.equal(dataContractId);
      expect(result.sellerId.toBase58()).to.equal(ownerId);
      expect(result.offer).to.deep.equal({ shares: 250000, pricePerShare: ABOVE_SAFE });
    });

    it('should leave out an offer the seller withdrew or never made', () => {
      const result = wasm.VerifiedContractFeeShareOffer.fromJSON({ ...json, offer: null });

      expect(result.offer).to.equal(undefined);
      expect(result.toObject().offer).to.equal(undefined);
      expect(result.toJSON()).to.deep.equal({ ...json, offer: null });
    });

    it('should convert to an object and to JSON, and read both back', () => {
      const result = wasm.VerifiedContractFeeShareOffer.fromJSON(json);
      const object = result.toObject();

      expect(Object.keys(object).sort()).to.deep.equal(['contractId', 'offer', 'sellerId']);
      expect(object.contractId).to.deep.equal(bytesOf(dataContractId));
      expect(object.sellerId).to.deep.equal(bytesOf(ownerId));
      expect(object.offer).to.deep.equal({ shares: 250000, pricePerShare: ABOVE_SAFE });
      expect(result.toJSON()).to.deep.equal(json);
      expect(wasm.VerifiedContractFeeShareOffer.fromObject(object).toJSON()).to.deep.equal(json);
    });
  });

  describe('VerifiedContractFeeSharePurchase', () => {
    const json = {
      contractId: dataContractId,
      buyerId: id,
      buyerHolding: { shares: 50000, settledIndex: 12, unclaimed: 0 },
      buyerBalance: ABOVE_SAFE.toString(),
      sellerId: ownerId,
      sellerHolding: { shares: 550000, settledIndex: 12, unclaimed: 7200000 },
      sellerOffer: { shares: 150000, pricePerShare: 1000 },
      sellerBalance: 50000000,
    };

    it('should give the holdings and balances of both parties and the seller\'s offer', () => {
      const result = wasm.VerifiedContractFeeSharePurchase.fromJSON(json);

      expect(result).to.be.an.instanceof(wasm.VerifiedContractFeeSharePurchase);
      expect(result.contractId.toBase58()).to.equal(dataContractId);
      expect(result.buyerId.toBase58()).to.equal(id);
      expect(result.buyerHolding).to.deep.equal({ shares: 50000, settledIndex: 12n, unclaimed: 0n });
      expect(result.buyerBalance).to.equal(ABOVE_SAFE);
      expect(result.sellerId.toBase58()).to.equal(ownerId);
      expect(result.sellerHolding).to.deep.equal({ shares: 550000, settledIndex: 12n, unclaimed: 7200000n });
      expect(result.sellerOffer).to.deep.equal({ shares: 150000, pricePerShare: 1000n });
      expect(result.sellerBalance).to.equal(50000000n);
    });

    it('should state no price charged', () => {
      const result = wasm.VerifiedContractFeeSharePurchase.fromJSON(json);

      for (const stated of [result, result.toObject(), result.toJSON()]) {
        for (const key of ['price', 'charged', 'paid', 'amount']) {
          expect(key in stated, key).to.equal(false);
        }
      }
    });

    it('should leave out what the state does not have', () => {
      const absent = {
        ...json, buyerHolding: null, sellerHolding: null, sellerOffer: null, sellerBalance: null,
      };
      const result = wasm.VerifiedContractFeeSharePurchase.fromJSON(absent);

      expect(result.buyerHolding).to.equal(undefined);
      expect(result.sellerHolding).to.equal(undefined);
      expect(result.sellerOffer).to.equal(undefined);
      expect(result.sellerBalance).to.equal(undefined);
      const object = result.toObject();
      expect(object.buyerHolding).to.equal(undefined);
      expect(object.sellerBalance).to.equal(undefined);
      expect(result.toJSON()).to.deep.equal(absent);
    });

    it('should convert to an object and to JSON, and read both back', () => {
      const result = wasm.VerifiedContractFeeSharePurchase.fromJSON(json);
      const object = result.toObject();

      expect(Object.keys(object).sort()).to.deep.equal([
        'buyerBalance', 'buyerHolding', 'buyerId', 'contractId', 'sellerBalance', 'sellerHolding',
        'sellerId', 'sellerOffer',
      ]);
      expect(object.contractId).to.deep.equal(bytesOf(dataContractId));
      expect(object.buyerId).to.deep.equal(bytesOf(id));
      expect(object.sellerId).to.deep.equal(bytesOf(ownerId));
      expect(object.buyerBalance).to.equal(ABOVE_SAFE);
      expect(object.sellerBalance).to.equal(50000000n);
      expect(result.toJSON()).to.deep.equal(json);
      expect(wasm.VerifiedContractFeeSharePurchase.fromObject(object).toJSON()).to.deep.equal(json);
      expect(wasm.VerifiedContractFeeSharePurchase.fromJSON(JSON.parse(JSON.stringify(result))).toJSON())
        .to.deep.equal(json);
    });
  });
});
