const {
  default: loadDpp, Identity, IdentityPublicKey, KeyType, publicKeyDataFromPrivateKey,
} = require('@dashevo/wasm-dpp');
const GrpcErrorCodes = require('@dashevo/grpc-common/lib/server/error/GrpcErrorCodes');

const Worker = require('../Worker');

/**
 * @property {number} gapLimit
 */
class IdentitySyncWorker extends Worker {
  constructor(options) {
    super({
      name: 'IdentitySyncWorker',
      executeOnStart: true,
      firstExecutionRequired: true,
      workerIntervalTime: 60 * 1000,
      awaitOnInjection: true,
      gapLimit: 10,
      dependencies: [
        'storage',
        'transport',
        'walletId',
        'identities',
      ],
      ...options,
    });

    // The discovery pass running now, which every caller of `execute` joins
    this.discovery = null;
  }

  // eslint-disable-next-line
  async onStart() {
    // Load DPP to make sure Identity and decodeProtocolEntity are available
    await loadDpp();
  }

  /**
   * Runs a discovery pass, or joins the one that is running, so that callers asking at once (the
   * periodic sync, an allocation) share one set of lookups. Every caller gets the pass's result or
   * rejection: `execWorker` reports a rejection as an 'error' event, an allocation
   * (`Account#getUnusedIdentityIndex`) propagates it.
   *
   * @return {Promise<void>}
   */
  execute() {
    if (!this.discovery) {
      this.discovery = this.discover().finally(() => {
        this.discovery = null;
      });
    }

    return this.discovery;
  }

  /**
   * One discovery pass: stores the id of every identity found by the master key of an identity
   * index, until `gapLimit` indexes in a row hold none.
   *
   * @return {Promise<void>}
   */
  async discover() {
    const walletStore = this.storage.getWalletStore(this.walletId);
    const indexedIds = await walletStore.getIndexedIdentityIds();

    // Add gaps to empty indices
    const unusedIndices = [];
    indexedIds.forEach((id, index) => {
      if (!id) {
        return;
      }

      unusedIndices.push(index);
    });

    let gapCount = 0;
    let unusedIndex;
    let index = -1;
    while (gapCount < this.gapLimit) {
      unusedIndex = unusedIndices.shift();

      // check unused indices in the middle of list first
      if (unusedIndex) {
        // if we go through unused indices and they are not
        // sequential we need to reset gap count
        if (unusedIndex !== index + 1) {
          gapCount = 0;
        }

        index = unusedIndex;
      } else {
        // if unused indices are over just increment index
        // until gap limit will be reached
        index += 1;
      }

      const identityBuffer = await this.findIdentityByMasterKey(index);

      // if identity is not preset then increment gap count
      // and stop sync if gap limit is reached
      if (identityBuffer === undefined) {
        gapCount += 1;

        if (gapCount >= this.gapLimit) {
          break;
        }

        // eslint-disable-next-line no-continue
        continue;
      }

      // If it's not an undefined and not a buffer or Identifier (which inherits Buffer),
      // this method will loop forever.
      // This check prevents this from happening
      if (!Buffer.isBuffer(identityBuffer)) {
        throw new Error(`Expected identity id to be a Buffer or undefined, got ${identityBuffer}`);
      }

      // reset gap counter if we got an identity
      // it means gaps are not sequential
      gapCount = 0;

      const identity = Identity.fromBuffer(identityBuffer);

      // eslint-disable-next-line no-await-in-loop
      await this.storage
        .getWalletStore(this.walletId)
        .insertIdentityIdAtIndex(
          identity.getId().toString(),
          index,
        );
    }
  }

  /**
   * Looks up the identity at `identityIndex` by the hash of its master key (key 0), which the
   * wallet registered as a secp256k1 key, or, on a network at protocol version 16 or later, as an
   * ML_DSA_65_ECDSA_P384 key derived from the wallet's BIP39 seed. A wallet without a BIP39 seed looks for the
   * secp256k1 key only.
   *
   * Both hashes are looked up. When they find two different identities, the slot is in
   * conflict and an error naming it is thrown, rather than keeping whichever was found first.
   *
   * @param {number} identityIndex
   * @return {Promise<Buffer|undefined>} the identity, or undefined when none is found
   */
  async findIdentityByMasterKey(identityIndex) {
    const { privateKey } = this.identities.getIdentityHDKeyByIndex(identityIndex, 0);
    const publicKeyHashes = [privateKey.toPublicKey().hash];

    if (this.identities.hasBIP39Seed()) {
      const compositePrivateKey = await this.identities.getIdentityPrivateKeyByIndex(
        identityIndex,
        0,
        KeyType.ML_DSA_65_ECDSA_P384,
      );
      const compositeMasterKey = new IdentityPublicKey(1);
      compositeMasterKey.setType(KeyType.ML_DSA_65_ECDSA_P384);
      compositeMasterKey.setData(
        publicKeyDataFromPrivateKey(KeyType.ML_DSA_65_ECDSA_P384, compositePrivateKey),
      );
      // A Buffer, as the transport's lookup takes it (`Transport#getIdentityByPublicKeyHash`)
      publicKeyHashes.push(Buffer.from(compositeMasterKey.hash()));
    }

    const found = [];
    for (const publicKeyHash of publicKeyHashes) {
      let identityBuffer;
      try {
        identityBuffer = await this.transport.getIdentityByPublicKeyHash(publicKeyHash);
      } catch (e) {
        if (e.code !== GrpcErrorCodes.NOT_FOUND) {
          throw e;
        }
      }

      if (identityBuffer !== undefined) {
        found.push(identityBuffer);
      }
    }

    if (found.length < 2) {
      return found[0];
    }

    const identityId = (identityBuffer) => (Buffer.isBuffer(identityBuffer)
      ? Identity.fromBuffer(identityBuffer).getId().toString()
      : String(identityBuffer));
    const [first, second] = found.map(identityId);
    if (first !== second) {
      throw new Error(
        `Identity index ${identityIndex} is in conflict: its secp256k1 master key belongs to `
        + `identity ${first} and its ML_DSA_65_ECDSA_P384 master key to identity ${second}`,
      );
    }

    return found[0];
  }
}

module.exports = IdentitySyncWorker;
