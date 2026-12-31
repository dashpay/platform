const crypto = require('crypto');
const { Mnemonic } = require('@dashevo/dashcore-lib');
const {
  IdentityPublicKey,
  deriveHardenedIdentityPrivateKey,
  publicKeyDataFromPrivateKey,
  getKeyTypeInitialProtocolVersion,
  getLatestProtocolVersion,
  isUniqueKeyType,
  validateIdentityPublicKeysStructure,
} = require('@dashevo/wasm-dpp');

const sha256 = (bytes) => crypto.createHash('sha256').update(bytes).digest('hex');

describe('identity keys', () => {
  const { TYPES, PURPOSES, SECURITY_LEVELS } = IdentityPublicKey;

  // key-wallet's `derivation_hardened` test mnemonic, with no passphrase
  const seed = new Mnemonic(
    'abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about',
  ).toSeed('');

  describe('deriveHardenedIdentityPrivateKey', () => {
    // key-wallet's vectors (`derivation_hardened::tests::key_path_matches_the_pinned_vector`):
    // the private key and the SHA-256 of the public key
    it('should derive the keys key-wallet derives', () => {
      [
        ['testnet', TYPES.ML_DSA_65, 1, 2,
          '47ec49862f0eff151083bbf7c09bb6dca920fc7050bcbc91120028f58f061fdf',
          '20bb003de00cd2656b638d6271497430db26f2bac337bad14b94d1497ef61483'],
        ['mainnet', TYPES.ML_DSA_65, 0, 0,
          '49292269c9b7a3617e500d3d6106a565539e73763d5e9decb7e76c6584972b17',
          '9a1f7fcaceac203a1b362671c18807a75abf6b8edfb135f164bde765382f5945'],
        // The ML-DSA-65 seed, then the P-384 scalar
        ['mainnet', TYPES.ML_DSA_65_ECDSA_P384, 0, 0,
          '691fe6336c332b8b4e4c15e7e1deb170c0c80a4e3b3adac05f1f612a2ffbb2b9'
          + 'b71ef91d32ae3c6763af3897275b4b701e0d2fdf1c2a88b362ccdf8bacba63efbc458bdf52a09d7d6863cf0bc8216fe9',
          '77e579d9cf70a599ab17567bcee87141a21c60aa641f142d16e2180e8dd6ba82'],
        // The ML-KEM seed, then the P-384 scalar
        ['mainnet', TYPES.ML_KEM_768_ECDH_P384, 0, 0,
          'cd79273adbea172b73ee63e1c44ec50c3f831be26b0bebbefc97cb7cf711d079'
          + 'db805d18ca5b34bd3b2b6ab30d249b20da8935f707fc46a784db2fe17a6e43c7'
          + '85e360bdf41297398181173f9b97bd12383aca44fc057e24af041a389e5daa9dba369a68464edbedd19a9f7a9ac6c5c9',
          '77b5088be5a4ce7594f7cdb928ff81948c600c80e6d63382f4817d62f5b64b79'],
      ].forEach(([network, keyType, identityIndex, keyIndex, privateKeyHex, publicKeySha256]) => {
        const privateKey = deriveHardenedIdentityPrivateKey(
          seed,
          network,
          keyType,
          identityIndex,
          keyIndex,
        );

        expect(Buffer.from(privateKey).toString('hex')).to.equal(privateKeyHex);
        expect(sha256(publicKeyDataFromPrivateKey(keyType, privateKey)))
          .to.equal(publicKeySha256);
      });
    });

    it('should derive the SLH_DSA_SHA2_128S key key-wallet derives', () => {
      // The private key only: generating an SLH-DSA key pair takes about a second
      expect(Buffer.from(deriveHardenedIdentityPrivateKey(
        seed,
        'mainnet',
        TYPES.SLH_DSA_SHA2_128S,
        0,
        0,
      )).toString('hex')).to.equal(
        'cc98baa251f7222545a3dcdc02a463b8b9d67defe1abfb37b9bb57cd2712db41',
      );
    });

    it('should derive the devnet and regtest keys on the testnet path', () => {
      const testnet = deriveHardenedIdentityPrivateKey(seed, 'testnet', TYPES.ML_DSA_65, 1, 2);

      expect(deriveHardenedIdentityPrivateKey(seed, 'devnet', TYPES.ML_DSA_65, 1, 2))
        .to.deep.equal(testnet);
      expect(deriveHardenedIdentityPrivateKey(seed, 'regtest', TYPES.ML_DSA_65, 1, 2))
        .to.deep.equal(testnet);
    });

    it('should derive the ML_DSA_65_ECDSA_P384_HASH256 key key-wallet derives', () => {
      const privateKey = deriveHardenedIdentityPrivateKey(
        seed,
        'mainnet',
        TYPES.ML_DSA_65_ECDSA_P384_HASH256,
        0,
        0,
      );

      expect(Buffer.from(privateKey).toString('hex')).to.equal(
        '0cc92ec9e84604cc1e97922895f81490c3a0788045b2f51db80206afa73f7fc6'
        + '93449d68b82f570afc151b81eae9f0eb6defe4b08084368c3e4b2d27cc09d3ea'
        + '9a6dcad31ce7c825bc26a9c0212522f6',
      );
      expect(Buffer.from(
        publicKeyDataFromPrivateKey(TYPES.ML_DSA_65_ECDSA_P384_HASH256, privateKey),
      ).toString('hex')).to.equal(
        '891a193b50a9cfe5a0593254265d5edca926fbaa91394df1674f3dfdc7b4cf45',
      );
    });

    it('should refuse a key type that is not derived in the hardened tree', () => {
      expect(() => deriveHardenedIdentityPrivateKey(seed, 'testnet', TYPES.ECDSA_SECP256K1, 0, 0))
        .to.throw('ECDSA_SECP256K1 identity keys are not derived in the hardened tree');
      // Derived in key-wallet's P-384 tree
      expect(() => deriveHardenedIdentityPrivateKey(seed, 'testnet', TYPES.ECDSA_P384, 0, 0))
        .to.throw('ECDSA_P384 identity keys are not derived in the hardened tree');
    });

    it('should refuse a seed that is not a BIP39 seed', () => {
      expect(() => deriveHardenedIdentityPrivateKey(seed.slice(0, 32), 'testnet', TYPES.ML_DSA_65, 0, 0))
        .to.throw('a BIP39 seed has 64 bytes, this one has 32');
    });

    it('should refuse an index of a hardened child', () => {
      expect(() => deriveHardenedIdentityPrivateKey(seed, 'testnet', TYPES.ML_DSA_65, 2 ** 31, 0))
        .to.throw('invalid identity index');
    });

    // A number outside the u32 range is refused, not reduced modulo 2^32 to another index
    // (2^32 would be 0, -1 would be 2^32 - 1)
    it('should refuse an index that is not an integer from 0 to 2^32 - 1', () => {
      [2 ** 32, -1, 1.5, NaN].forEach((index) => {
        expect(() => deriveHardenedIdentityPrivateKey(seed, 'testnet', TYPES.ML_DSA_65, index, 0))
          .to.throw('identityIndex must be an integer from 0 to 4294967295');
        expect(() => deriveHardenedIdentityPrivateKey(seed, 'testnet', TYPES.ML_DSA_65, 0, index))
          .to.throw('keyIndex must be an integer from 0 to 4294967295');
      });
    });

    it('should refuse a key type number that is not a key type', () => {
      // 261 would be ML_DSA_65 reduced modulo 256
      expect(() => deriveHardenedIdentityPrivateKey(seed, 'testnet', 261, 0, 0))
        .to.throw('unrecognized key type: 261');
      expect(() => publicKeyDataFromPrivateKey(-1, Buffer.alloc(32, 1)))
        .to.throw('keyType must be an integer from 0 to 4294967295');
    });

    it('should refuse an unknown network', () => {
      expect(() => deriveHardenedIdentityPrivateKey(seed, 'livenet', TYPES.ML_DSA_65, 0, 0))
        .to.throw("unknown network 'livenet'");
    });
  });

  describe('publicKeyDataFromPrivateKey', () => {
    it('should give the compressed public key of a secp256k1 key', () => {
      const privateKey = Buffer.alloc(32, 1);

      expect(Buffer.from(publicKeyDataFromPrivateKey(TYPES.ECDSA_SECP256K1, privateKey)))
        .to.have.lengthOf(33);
    });

    it('should give the 1,952 byte public key of an ML_DSA_65 key', () => {
      expect(publicKeyDataFromPrivateKey(TYPES.ML_DSA_65, Buffer.alloc(32, 8)))
        .to.have.lengthOf(1952);
    });
  });

  describe('getKeyTypeInitialProtocolVersion', () => {
    it('should give the protocol version each key type exists from', () => {
      expect(getKeyTypeInitialProtocolVersion(TYPES.ECDSA_SECP256K1)).to.equal(1);
      expect(getKeyTypeInitialProtocolVersion(TYPES.ML_DSA_65)).to.equal(16);
      expect(TYPES.ML_DSA_65_ECDSA_P384_HASH256).to.equal(14);
      expect(getKeyTypeInitialProtocolVersion(TYPES.ML_DSA_65_ECDSA_P384_HASH256)).to.equal(16);
    });
  });

  describe('isUniqueKeyType', () => {
    // dpp's rule for which added keys carry a proof of possession
    it('should name the key types an identity adds with a proof of possession', () => {
      expect(isUniqueKeyType(TYPES.ECDSA_SECP256K1)).to.equal(true);
      expect(isUniqueKeyType(TYPES.ML_DSA_65)).to.equal(true);
      expect(isUniqueKeyType(TYPES.SLH_DSA_SHA2_128S)).to.equal(true);
      expect(isUniqueKeyType(TYPES.ECDSA_HASH160)).to.equal(false);
      expect(isUniqueKeyType(TYPES.ML_DSA_65_HASH256)).to.equal(false);
      expect(isUniqueKeyType(TYPES.ML_DSA_65_ECDSA_P384_HASH256)).to.equal(false);
      expect(isUniqueKeyType(TYPES.ML_KEM_768)).to.equal(false);
      expect(isUniqueKeyType(TYPES.ML_KEM_768_ECDH_P384)).to.equal(false);
    });
  });

  describe('validateIdentityPublicKeysStructure', () => {
    // Keys of `otherKeyType`, but for a master key, which is an ML_DSA_65_ECDSA_P384 key unless
    // `masterKeyType` says otherwise
    function keysOfType(
      otherKeyType,
      securityLevels,
      masterKeyType = TYPES.ML_DSA_65_ECDSA_P384,
    ) {
      return securityLevels.map((securityLevel, keyId) => {
        const keyType = securityLevel === SECURITY_LEVELS.MASTER ? masterKeyType : otherKeyType;
        const key = new IdentityPublicKey(1);
        key.setId(keyId);
        key.setType(keyType);
        key.setPurpose(PURPOSES.AUTHENTICATION);
        key.setSecurityLevel(securityLevel);
        key.setData(Buffer.from(publicKeyDataFromPrivateKey(
          keyType,
          deriveHardenedIdentityPrivateKey(seed, 'testnet', keyType, 0, keyId),
        )));
        return key;
      });
    }

    it('should admit the keys an identity registers', () => {
      const keys = keysOfType(TYPES.ML_DSA_65, [
        SECURITY_LEVELS.MASTER, SECURITY_LEVELS.HIGH, SECURITY_LEVELS.CRITICAL,
      ]);

      const result = validateIdentityPublicKeysStructure(
        keys.map((key) => key.toBuffer()),
        true,
        getLatestProtocolVersion(),
      );

      expect(result.isValid()).to.equal(true);
    });

    it('should refuse a master key that rests on ML-DSA alone', () => {
      [TYPES.ML_DSA_65, TYPES.ML_DSA_65_HASH256, TYPES.ML_DSA_44].forEach((masterKeyType) => {
        const keys = keysOfType(
          TYPES.ML_DSA_65,
          [SECURITY_LEVELS.MASTER, SECURITY_LEVELS.HIGH],
          masterKeyType,
        );

        const result = validateIdentityPublicKeysStructure(
          keys.map((key) => key.toBuffer()),
          true,
          getLatestProtocolVersion(),
        );

        expect(result.isValid()).to.equal(false);
        expect(result.getFirstError().getCode()).to.equal(10543);
        expect(result.getFirstError().message).to.include('MASTER');
      });
    });

    it('should refuse a key that is not given serialized', () => {
      const keys = keysOfType(TYPES.ML_DSA_65, [SECURITY_LEVELS.MASTER]);

      // A key object, of this module or of another, is not borrowed
      expect(() => validateIdentityPublicKeysStructure(keys, true, getLatestProtocolVersion()))
        .to.throw('public key 0 is not serialized key bytes');
      expect(() => validateIdentityPublicKeysStructure(
        [Buffer.from([1, 2, 3])],
        true,
        getLatestProtocolVersion(),
      )).to.throw('public key 0 cannot be decoded');
    });

    it('should refuse an element holding bytes after its key', () => {
      const [first, second] = keysOfType(TYPES.ML_DSA_65, [
        SECURITY_LEVELS.MASTER, SECURITY_LEVELS.HIGH,
      ]).map((key) => key.toBuffer());

      // Two serialized keys in one element: the second is not silently ignored
      expect(() => validateIdentityPublicKeysStructure(
        [Buffer.concat([first, second])],
        true,
        getLatestProtocolVersion(),
      )).to.throw('public key 0 cannot be decoded');
    });

    it('should refuse the keys of a new identity without a master key', () => {
      const keys = keysOfType(TYPES.ML_DSA_65, [SECURITY_LEVELS.HIGH, SECURITY_LEVELS.CRITICAL]);

      const result = validateIdentityPublicKeysStructure(
        keys.map((key) => key.toBuffer()),
        true,
        getLatestProtocolVersion(),
      );

      expect(result.isValid()).to.equal(false);
      expect(result.getFirstError().getCode()).to.equal(10517);
    });

    it('should refuse a disabled key', () => {
      const keys = keysOfType(TYPES.ML_DSA_65, [SECURITY_LEVELS.MASTER, SECURITY_LEVELS.HIGH]);
      keys[1].setDisabledAt(new Date());

      const result = validateIdentityPublicKeysStructure(
        keys.map((key) => key.toBuffer()),
        true,
        getLatestProtocolVersion(),
      );

      expect(result.isValid()).to.equal(false);
      expect(result.getFirstError().getPublicKeyId()).to.equal(1);
    });

    it('should refuse a protocol version it does not know', () => {
      expect(() => validateIdentityPublicKeysStructure([], true, getLatestProtocolVersion() + 1))
        .to.throw();
    });
  });
});
