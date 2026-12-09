const { expect } = require('chai');
const WalletStore = require('./WalletStore');

let walletStore;
describe('WalletStore - Class', ()=> {
  describe('simple usage', () => {
    it('should create a walletStore', function () {
      walletStore = new WalletStore('squawk7700');

      expect(walletStore.walletId).to.equal('squawk7700');
    });
    it('should create path state', function () {
      walletStore.createPathState('m/0')
      expect(walletStore.state.paths.get('m/0')).to.deep.equal({
        path: 'm/0',
        addresses: {}
      });
      // TODO: Can be done later to have a better way to update path state
      walletStore.state.paths.get('m/0').addresses['m/0'] = 'yTwEca67QSkZ6axGdpNFzWPaCj8zqYybY7'
    });

    it('should get path state', function () {
      const pathState = walletStore.getPathState('m/0');
      expect(pathState).to.deep.equal({
        path: 'm/0',
        addresses: {
          'm/0': 'yTwEca67QSkZ6axGdpNFzWPaCj8zqYybY7'
        }
      });
    });
    it('should insert identity', function () {
      const identityId = 'abcde1234';
      const identityIndex = 0;
      walletStore.insertIdentityIdAtIndex(identityId, identityIndex);
    });
    it('should get indexed identity ids', function () {
      expect(walletStore.getIndexedIdentityIds()).to.deep.equal(['abcde1234'])
    });
    it('should give the slot an identity is stored at, not its position', function () {
      const store = new WalletStore('slots');
      // Slot 0 unused
      store.insertIdentityIdAtIndex('atSlotOne', 1);
      store.insertIdentityIdAtIndex('atSlotThree', 3);

      expect(store.getIdentityIndexById('atSlotOne')).to.equal(1);
      expect(store.getIdentityIndexById('atSlotThree')).to.equal(3);
      expect(store.getIdentityIndexById('unknown')).to.equal(undefined);
      expect(store.getFirstUnusedIdentityIndex()).to.equal(0);

      store.insertIdentityIdAtIndex('atSlotZero', 0);
      expect(store.getFirstUnusedIdentityIndex()).to.equal(2);
    });
    it('should get identity id by index', function () {
      expect(walletStore.getIdentityIdByIndex(0)).to.deep.equal('abcde1234')
    });
  })
})
