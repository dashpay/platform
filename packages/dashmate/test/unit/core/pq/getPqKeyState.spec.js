import getPqKeyState, { PQ_KEY_STATE } from '../../../../src/core/pq/getPqKeyState.js';

const KEY_ID = '1d'.repeat(32);
const OTHER_KEY_ID = '3f'.repeat(32);
const PUBLIC_KEY = '9e'.repeat(256);
const OTHER_PUBLIC_KEY = '8d'.repeat(256);

const NOTHING_STORED = { hasSecret: false, hasSeed: false, identifier: null };

/**
 * A key stored with its seed, its secret and its identifier
 *
 * @param {string} identifier
 * @return {StoredPqKey}
 */
function storedKey(identifier) {
  return { hasSecret: true, hasSeed: true, identifier };
}

/**
 * The keys the chain names, as readPqChainState reads them
 *
 * @param {Object} [keys]
 * @param {string|null} [keys.operator]
 * @param {string|null} [keys.operatorBls24]
 * @return {PqChainState}
 */
function chainNaming({ operator = null, operatorBls24 = null } = {}) {
  return {
    ownerKeyId: null,
    votingKeyId: null,
    operatorKeyId: operator,
    operatorKeyHeight: operator === null ? null : 1452,
    operatorBls24PublicKey: operatorBls24,
    quorumExcluded: false,
  };
}

/**
 * The lattice key the running Core holds, as readPqNodeState reads it
 *
 * @param {string|null} heldKeyId
 * @param {string|null} [registeredKeyId]
 * @return {PqNodeState}
 */
function coreHolding(heldKeyId, registeredKeyId = null) {
  return {
    registeredKeyId,
    requiredFromHeight: registeredKeyId === null ? null : 1500,
    heldKeyId,
    missing: registeredKeyId !== null && registeredKeyId !== heldKeyId,
  };
}

/**
 * @param {Object} input
 * @return {PqKeyState}
 */
function stateOf({
  operator = NOTHING_STORED,
  operatorBls24 = NOTHING_STORED,
  chain = chainNaming(),
  // By default Core holds no lattice key and reports the registration the
  // chain names
  node = coreHolding(null, chain?.operatorKeyId ?? null),
  operatorBls24Held = null,
  // By default Core still accepts keys registered by the operator
  operatorAuthAvailable = true,
}) {
  return getPqKeyState({
    stored: { operator, operatorBls24 },
    chain,
    node,
    operatorBls24Held,
    operatorAuthAvailable,
  });
}

describe('getPqKeyState', () => {
  // The two keys are judged apart, from what is stored and what the chain
  // names. Each row is checked for one key while the other has nothing
  // stored and nothing registered.
  [
    {
      role: 'operator', other: 'operatorBls24', id: KEY_ID, otherId: OTHER_KEY_ID,
    },
    {
      role: 'operatorBls24', other: 'operator', id: PUBLIC_KEY, otherId: OTHER_PUBLIC_KEY,
    },
  ].forEach(({
    role, other, id, otherId,
  }) => {
    describe(`the ${role} key`, () => {
      // [what is stored, what the chain names, expected state, input]
      const rows = [
        ['nothing', 'the chain names nothing', PQ_KEY_STATE.NEW,
          { [role]: NOTHING_STORED, chain: chainNaming() }],
        ['nothing', 'the chain names a key', PQ_KEY_STATE.REGISTERED_NOT_HERE,
          { [role]: NOTHING_STORED, chain: chainNaming({ [role]: id }) }],
        ['a key', 'the chain names nothing', PQ_KEY_STATE.READY_TO_REGISTER,
          { [role]: storedKey(id), chain: chainNaming() }],
        ['a key', 'the chain names that key', PQ_KEY_STATE.DONE,
          { [role]: storedKey(id), chain: chainNaming({ [role]: id }) }],
        ['a key', 'the chain names another key', PQ_KEY_STATE.MISMATCH,
          { [role]: storedKey(id), chain: chainNaming({ [role]: otherId }) }],
        ['a key', 'what the chain names is not known', PQ_KEY_STATE.UNKNOWN,
          { [role]: storedKey(id), chain: null }],
        ['nothing', 'what the chain names is not known', PQ_KEY_STATE.UNKNOWN,
          { [role]: NOTHING_STORED, chain: null }],
      ];

      rows.forEach(([stored, registered, state, input]) => {
        it(`should be ${state} when ${stored} is stored and ${registered}`, () => {
          const keyState = stateOf(input);

          expect(keyState[role].state).to.equal(state);
          expect(keyState[other].state).to.equal(
            input.chain === null ? PQ_KEY_STATE.UNKNOWN : PQ_KEY_STATE.NEW,
          );
        });
      });

      // Core reports keys in lower case; a stored identifier in upper case
      // is the same key
      it('should match identifiers in either letter case', () => {
        const keyState = stateOf({
          [role]: storedKey(id.toUpperCase()),
          chain: chainNaming({ [role]: id }),
        });

        expect(keyState[role].state).to.equal(PQ_KEY_STATE.DONE);
      });

      // An identifier is derived from the secret again before the two can be
      // compared with what the chain names
      it('should be incomplete when a secret is stored without its identifier', () => {
        const keyState = stateOf({
          [role]: { hasSecret: true, hasSeed: true, identifier: null },
          chain: chainNaming({ [role]: id }),
        });

        expect(keyState[role].state).to.equal(PQ_KEY_STATE.INCOMPLETE);
        expect(keyState.handoverAllowed).to.be.false();
      });

      // Core is started with the secret, so a seed stored without it gives
      // Core nothing to hold, however the chain names the key
      it('should be incomplete when a seed is stored without the secret Core is started with', () => {
        const seedOnly = { hasSecret: false, hasSeed: true, identifier: id };

        expect(stateOf({ [role]: seedOnly })[role].state).to.equal(PQ_KEY_STATE.INCOMPLETE);

        const registered = stateOf({
          operator: role === 'operator' ? seedOnly : storedKey(KEY_ID),
          operatorBls24: role === 'operatorBls24' ? seedOnly : storedKey(PUBLIC_KEY),
          chain: chainNaming({ operator: KEY_ID, operatorBls24: PUBLIC_KEY }),
          node: coreHolding(KEY_ID, KEY_ID),
          operatorBls24Held: true,
        });

        expect(registered[role].state).to.equal(PQ_KEY_STATE.INCOMPLETE);
        expect(registered.handoverAllowed).to.be.false();
      });

      it('should count an identifier stored without a secret as nothing stored', () => {
        const keyState = stateOf({
          [role]: { hasSecret: false, hasSeed: false, identifier: id },
        });

        expect(keyState[role].state).to.equal(PQ_KEY_STATE.NEW);
        expect(keyState[role].held).to.be.null();
      });

      it('should report the identifiers it compared', () => {
        const keyState = stateOf({
          [role]: storedKey(id),
          chain: chainNaming({ [role]: otherId }),
        });

        expect(keyState[role]).to.include({ storedIdentifier: id, registeredIdentifier: otherId });
      });
    });
  });

  describe('whether Core holds a stored key', () => {
    // Core reports the lattice key it was started with
    it('should hold the lattice key when Core reports the stored identifier', () => {
      const keyState = stateOf({
        operator: storedKey(KEY_ID),
        node: coreHolding(KEY_ID.toUpperCase()),
      });

      expect(keyState.operator.held).to.be.true();
      expect(keyState.operator.heldIdentifier).to.equal(KEY_ID.toUpperCase());
      expect(keyState.restartRequired).to.be.false();
    });

    it('should not hold the lattice key when Core was started without one', () => {
      const keyState = stateOf({ operator: storedKey(KEY_ID), node: coreHolding(null) });

      expect(keyState.operator.held).to.be.false();
      expect(keyState.restartRequired).to.be.true();
    });

    // The config was changed after Core started
    it('should not hold the lattice key when Core holds another one', () => {
      const keyState = stateOf({ operator: storedKey(KEY_ID), node: coreHolding(OTHER_KEY_ID) });

      expect(keyState.operator.held).to.be.false();
      expect(keyState.restartRequired).to.be.true();
    });

    it('should not know whether Core holds the lattice key when Core was not asked', () => {
      const keyState = stateOf({ operator: storedKey(KEY_ID), node: null });

      expect(keyState.operator.held).to.be.null();
      expect(keyState.restartRequired).to.be.false();
    });

    // No RPC reports the BLS24-509 key Core holds, so the caller says
    [true, false, null].forEach((held) => {
      it(`should take whether Core holds the BLS24-509 key from the caller when it is ${held}`, () => {
        const keyState = stateOf({ operatorBls24: storedKey(PUBLIC_KEY), operatorBls24Held: held });

        expect(keyState.operatorBls24.held).to.equal(held);
        expect(keyState.operatorBls24.heldIdentifier).to.be.null();
        expect(keyState.restartRequired).to.equal(held === false);
      });
    });

    it('should not say Core holds a key the config does not store', () => {
      const keyState = stateOf({ node: coreHolding(KEY_ID), operatorBls24Held: true });

      expect(keyState.operator.held).to.be.null();
      expect(keyState.operatorBls24.held).to.be.null();
    });

    // From that height peers stop authenticating a masternode that cannot
    // sign with its registered key, so it says how urgent a fix is
    it('should report from which height the registered lattice key is required', () => {
      const keyState = stateOf({
        operator: storedKey(KEY_ID),
        chain: chainNaming({ operator: KEY_ID }),
        node: coreHolding(null, KEY_ID),
      });

      expect(keyState.operator.requiredFromHeight).to.equal(1500);
      expect(keyState.operatorBls24.requiredFromHeight).to.be.null();
    });
  });

  // A restart makes Core load both keys the config stores and drop the ones
  // it holds. A masternode whose registered key Core can no longer sign with
  // is cut off by its peers, so a restart is advised only when it cannot take
  // away a key Core signs with now.
  describe('advising a restart', () => {
    it('should not advise one while the chain names a key Core holds and the config stores another', () => {
      const keyState = stateOf({
        operator: storedKey(KEY_ID),
        chain: chainNaming({ operator: OTHER_KEY_ID }),
        node: coreHolding(OTHER_KEY_ID, OTHER_KEY_ID),
      });

      expect(keyState.operator.state).to.equal(PQ_KEY_STATE.MISMATCH);
      expect(keyState.operator.held).to.be.false();
      expect(keyState.restartRequired).to.be.false();
    });

    it('should not advise one while what the chain names is not known', () => {
      const keyState = stateOf({
        operator: storedKey(KEY_ID),
        operatorBls24: storedKey(PUBLIC_KEY),
        chain: null,
        node: coreHolding(OTHER_KEY_ID),
        operatorBls24Held: false,
      });

      expect(keyState.restartRequired).to.be.false();
    });

    // Core reloads both keys at once, so a new BLS24-509 key would cost the
    // lattice key the chain names
    it('should not advise one for a new BLS24-509 key while the lattice key is a mismatch', () => {
      const keyState = stateOf({
        operator: storedKey(KEY_ID),
        operatorBls24: storedKey(PUBLIC_KEY),
        chain: chainNaming({ operator: OTHER_KEY_ID }),
        node: coreHolding(OTHER_KEY_ID, OTHER_KEY_ID),
        operatorBls24Held: false,
      });

      expect(keyState.operatorBls24.state).to.equal(PQ_KEY_STATE.READY_TO_REGISTER);
      expect(keyState.restartRequired).to.be.false();
    });

    it('should not advise one while a stored key has no identifier', () => {
      const keyState = stateOf({
        operatorBls24: { hasSecret: true, hasSeed: true, identifier: null },
        operatorBls24Held: false,
      });

      expect(keyState.operatorBls24.held).to.be.false();
      expect(keyState.restartRequired).to.be.false();
    });

    // The config lost the key, but Core may still run with it
    it('should not advise one while Core holds a registered lattice key the config does not store', () => {
      const keyState = stateOf({
        operatorBls24: storedKey(PUBLIC_KEY),
        chain: chainNaming({ operator: KEY_ID }),
        node: coreHolding(KEY_ID, KEY_ID),
        operatorBls24Held: false,
      });

      expect(keyState.operator.state).to.equal(PQ_KEY_STATE.REGISTERED_NOT_HERE);
      expect(keyState.restartRequired).to.be.false();
    });

    it('should not advise one while it is not known what Core holds of a registered lattice key the config does not store', () => {
      const keyState = stateOf({
        operatorBls24: storedKey(PUBLIC_KEY),
        chain: chainNaming({ operator: KEY_ID }),
        node: null,
        operatorBls24Held: false,
      });

      expect(keyState.restartRequired).to.be.false();
    });

    // Nothing reports the BLS24-509 key Core holds, so it may hold the
    // registered one
    it('should not advise one while the config does not store the registered BLS24-509 key', () => {
      const keyState = stateOf({
        operator: storedKey(KEY_ID),
        chain: chainNaming({ operatorBls24: PUBLIC_KEY }),
        node: coreHolding(null),
      });

      expect(keyState.operatorBls24.state).to.equal(PQ_KEY_STATE.REGISTERED_NOT_HERE);
      expect(keyState.restartRequired).to.be.false();
    });

    it('should advise one for a stored key when Core holds no registered lattice key the config lacks', () => {
      const keyState = stateOf({
        operatorBls24: storedKey(PUBLIC_KEY),
        chain: chainNaming({ operator: KEY_ID }),
        node: coreHolding(null, KEY_ID),
        operatorBls24Held: false,
      });

      expect(keyState.restartRequired).to.be.true();
    });

    // The chain names the stored key and Core does not hold it: a restart is
    // what lets the masternode sign with it
    it('should advise one for a registered stored key Core does not hold', () => {
      const keyState = stateOf({
        operator: storedKey(KEY_ID),
        operatorBls24: storedKey(PUBLIC_KEY),
        chain: chainNaming({ operator: KEY_ID }),
        node: coreHolding(null, KEY_ID),
        operatorBls24Held: true,
      });

      expect(keyState.operator.state).to.equal(PQ_KEY_STATE.DONE);
      expect(keyState.restartRequired).to.be.true();
    });
  });

  // Core reads the masternode's entry and the key it reports as registered
  // apart, and the registration can change in between. Neither read then says
  // what the chain names, so nothing is advised until a read agrees with
  // itself.
  describe('when the two reads of the registration disagree', () => {
    it('should know neither key when the entry names no lattice key and the node reports one', () => {
      const keyState = stateOf({
        operator: storedKey(OTHER_KEY_ID),
        chain: chainNaming(),
        node: coreHolding(KEY_ID, KEY_ID),
      });

      expect(keyState.operator.state).to.equal(PQ_KEY_STATE.UNKNOWN);
      expect(keyState.operatorBls24.state).to.equal(PQ_KEY_STATE.UNKNOWN);
      expect(keyState.restartRequired).to.be.false();
      expect(keyState.handoverAllowed).to.be.false();
      expect(keyState.operatorCanRegister).to.be.false();
    });

    it('should know neither key when the entry names a lattice key and the node reports none', () => {
      const keyState = stateOf({
        operator: storedKey(KEY_ID),
        operatorBls24: storedKey(PUBLIC_KEY),
        chain: chainNaming({ operator: KEY_ID, operatorBls24: PUBLIC_KEY }),
        node: coreHolding(null),
        operatorBls24Held: true,
      });

      expect(keyState.operator.state).to.equal(PQ_KEY_STATE.UNKNOWN);
      expect(keyState.restartRequired).to.be.false();
      expect(keyState.handoverAllowed).to.be.false();
    });

    it('should know neither key when the entry and the node report different lattice keys', () => {
      const keyState = stateOf({
        operator: storedKey(KEY_ID),
        operatorBls24: storedKey(PUBLIC_KEY),
        chain: chainNaming({ operator: KEY_ID }),
        node: coreHolding(KEY_ID, OTHER_KEY_ID),
        operatorBls24Held: true,
      });

      expect(keyState.operator.state).to.equal(PQ_KEY_STATE.UNKNOWN);
      expect(keyState.handoverAllowed).to.be.false();
    });

    it('should read the registration when both report the same lattice key in either letter case', () => {
      const keyState = stateOf({
        operator: storedKey(KEY_ID),
        chain: chainNaming({ operator: KEY_ID }),
        node: coreHolding(KEY_ID, KEY_ID.toUpperCase()),
      });

      expect(keyState.operator.state).to.equal(PQ_KEY_STATE.DONE);
    });
  });

  describe('combinations of the two keys', () => {
    // The operator may register its keys only while the masternode has
    // neither, so the key still missing has to come from the owner
    it('should leave the registration to the owner when the chain names the lattice key only', () => {
      const keyState = stateOf({ chain: chainNaming({ operator: KEY_ID }) });

      expect(keyState.operator.state).to.equal(PQ_KEY_STATE.REGISTERED_NOT_HERE);
      expect(keyState.operatorBls24.state).to.equal(PQ_KEY_STATE.NEW);
      expect(keyState.operatorCanRegister).to.be.false();
      expect(keyState.handoverAllowed).to.be.false();
    });

    it('should leave the registration to the owner when the chain names the BLS24-509 key only', () => {
      const keyState = stateOf({ chain: chainNaming({ operatorBls24: PUBLIC_KEY }) });

      expect(keyState.operatorCanRegister).to.be.false();
    });

    it('should let the operator register while the chain names neither key', () => {
      expect(stateOf({}).operatorCanRegister).to.be.true();
    });

    it('should not let the operator register while the chain is not known', () => {
      expect(stateOf({ chain: null }).operatorCanRegister).to.be.false();
    });

    // Once the network signs with BLS24-509 keys, Core refuses an update the
    // operator's BLS12-381 key authorizes, whatever keys the chain names
    it('should not let the operator register once Core no longer accepts it', () => {
      expect(stateOf({ operatorAuthAvailable: false }).operatorCanRegister).to.be.false();
    });

    it('should not let the operator register while it is not known whether Core accepts it', () => {
      expect(stateOf({ operatorAuthAvailable: null }).operatorCanRegister).to.be.false();
    });

    it('should not let the operator register when the caller does not say whether Core accepts it', () => {
      const keyState = getPqKeyState({
        stored: { operator: NOTHING_STORED, operatorBls24: NOTHING_STORED },
        chain: chainNaming(),
        node: coreHolding(null),
        operatorBls24Held: null,
      });

      expect(keyState.operatorCanRegister).to.be.false();
    });

    // The BLS24-509 key is still to be made; Core needs no restart until
    // there is one to give it
    it('should need a BLS24-509 key when the config stores the lattice key only', () => {
      const keyState = stateOf({
        operator: storedKey(KEY_ID),
        node: coreHolding(KEY_ID),
      });

      expect(keyState.operator.state).to.equal(PQ_KEY_STATE.READY_TO_REGISTER);
      expect(keyState.operatorBls24.state).to.equal(PQ_KEY_STATE.NEW);
      expect(keyState.restartRequired).to.be.false();
      expect(keyState.handoverAllowed).to.be.false();
    });

    // Core reads keys only when it starts, and it holds the lattice key
    // already: the new BLS24-509 key alone calls for the restart
    it('should restart Core for a new BLS24-509 key although Core holds the lattice key', () => {
      const keyState = stateOf({
        operator: storedKey(KEY_ID),
        operatorBls24: storedKey(PUBLIC_KEY),
        node: coreHolding(KEY_ID),
        operatorBls24Held: false,
      });

      expect(keyState.operator.held).to.be.true();
      expect(keyState.restartRequired).to.be.true();
      expect(keyState.handoverAllowed).to.be.false();
    });

    // Core takes the BLS24-509 secret key at start, but a proof of
    // possession is made from its seed, which cannot be recovered from it
    it('should make no proof for a BLS24-509 secret key stored without its seed', () => {
      const keyState = stateOf({
        operatorBls24: { hasSecret: true, hasSeed: false, identifier: PUBLIC_KEY },
        operatorBls24Held: true,
      });

      expect(keyState.operatorBls24.state).to.equal(PQ_KEY_STATE.READY_TO_REGISTER);
      expect(keyState.operatorBls24.canMakeProof).to.be.false();
      expect(keyState.operatorBls24.held).to.be.true();
    });

    it('should need no proof for a BLS24-509 secret key without its seed that the chain names', () => {
      const keyState = stateOf({
        operatorBls24: { hasSecret: true, hasSeed: false, identifier: PUBLIC_KEY },
        chain: chainNaming({ operatorBls24: PUBLIC_KEY }),
      });

      expect(keyState.operatorBls24.state).to.equal(PQ_KEY_STATE.DONE);
      expect(keyState.operatorBls24.canMakeProof).to.be.false();
    });

    it('should make proofs for keys stored with their seeds', () => {
      const keyState = stateOf({ operator: storedKey(KEY_ID), operatorBls24: storedKey(PUBLIC_KEY) });

      expect(keyState.operator.canMakeProof).to.be.true();
      expect(keyState.operatorBls24.canMakeProof).to.be.true();
    });

    // Nothing is generated, imported or replaced on a guess, but what Core
    // holds is still worth showing
    it('should know neither key while the chain is not known', () => {
      const keyState = stateOf({
        operator: storedKey(KEY_ID),
        operatorBls24: storedKey(PUBLIC_KEY),
        chain: null,
        node: coreHolding(KEY_ID),
        operatorBls24Held: true,
      });

      expect(keyState.operator.state).to.equal(PQ_KEY_STATE.UNKNOWN);
      expect(keyState.operatorBls24.state).to.equal(PQ_KEY_STATE.UNKNOWN);
      expect(keyState.operator.held).to.be.true();
      expect(keyState.handoverAllowed).to.be.false();
      expect(keyState.operatorCanRegister).to.be.false();
    });
  });

  // A masternode whose registered key Core cannot sign with is cut off by its
  // peers a while after the registration. Keys are therefore handed over to
  // be registered only once Core holds them.
  describe('handing the keys over to be registered', () => {
    const bothStored = { operator: storedKey(KEY_ID), operatorBls24: storedKey(PUBLIC_KEY) };

    it('should be allowed once Core holds both keys', () => {
      const keyState = stateOf({
        ...bothStored, node: coreHolding(KEY_ID), operatorBls24Held: true,
      });

      expect(keyState.handoverAllowed).to.be.true();
      expect(keyState.restartRequired).to.be.false();
    });

    it('should wait for a restart while Core does not hold the lattice key', () => {
      const keyState = stateOf({
        ...bothStored, node: coreHolding(null), operatorBls24Held: true,
      });

      expect(keyState.handoverAllowed).to.be.false();
      expect(keyState.restartRequired).to.be.true();
    });

    it('should wait for a restart while Core does not hold the BLS24-509 key', () => {
      const keyState = stateOf({
        ...bothStored, node: coreHolding(KEY_ID), operatorBls24Held: false,
      });

      expect(keyState.handoverAllowed).to.be.false();
      expect(keyState.restartRequired).to.be.true();
    });

    it('should not be allowed while it is not known whether Core holds the BLS24-509 key', () => {
      const keyState = stateOf({
        ...bothStored, node: coreHolding(KEY_ID), operatorBls24Held: null,
      });

      expect(keyState.handoverAllowed).to.be.false();
      expect(keyState.restartRequired).to.be.false();
    });

    it('should not be allowed while it is not known whether Core holds the lattice key', () => {
      const keyState = stateOf({ ...bothStored, node: null, operatorBls24Held: true });

      expect(keyState.handoverAllowed).to.be.false();
    });

    // An owner who registers the masternode's first owner key has to name
    // the registered operator keys again, or the chain drops them
    it('should be allowed for keys the chain already names, whatever Core holds', () => {
      const keyState = stateOf({
        ...bothStored,
        chain: chainNaming({ operator: KEY_ID, operatorBls24: PUBLIC_KEY }),
        node: coreHolding(null, KEY_ID),
        operatorBls24Held: false,
      });

      expect(keyState.handoverAllowed).to.be.true();
      expect(keyState.restartRequired).to.be.true();
    });

    // The owner adds the BLS24-509 key to a registered lattice key
    it('should be allowed for a new key next to a registered one once Core holds both', () => {
      const keyState = stateOf({
        ...bothStored,
        chain: chainNaming({ operator: KEY_ID }),
        node: coreHolding(KEY_ID, KEY_ID),
        operatorBls24Held: true,
      });

      expect(keyState.operator.state).to.equal(PQ_KEY_STATE.DONE);
      expect(keyState.operatorBls24.state).to.equal(PQ_KEY_STATE.READY_TO_REGISTER);
      expect(keyState.handoverAllowed).to.be.true();
    });

    it('should not be allowed for a new key next to a registered one Core does not hold', () => {
      const keyState = stateOf({
        ...bothStored,
        chain: chainNaming({ operator: KEY_ID }),
        node: coreHolding(null, KEY_ID),
        operatorBls24Held: true,
      });

      expect(keyState.handoverAllowed).to.be.false();
    });

    // The owner can resolve a mismatch by registering the stored key, which
    // is safe only while Core holds it
    it('should be allowed for a stored key the chain names differently once Core holds it', () => {
      const keyState = stateOf({
        ...bothStored,
        chain: chainNaming({ operator: OTHER_KEY_ID }),
        node: coreHolding(KEY_ID, OTHER_KEY_ID),
        operatorBls24Held: true,
      });

      expect(keyState.operator.state).to.equal(PQ_KEY_STATE.MISMATCH);
      expect(keyState.handoverAllowed).to.be.true();
    });

    it('should not be allowed for a stored key the chain names differently while Core does not hold it', () => {
      const keyState = stateOf({
        ...bothStored,
        chain: chainNaming({ operator: OTHER_KEY_ID }),
        node: coreHolding(OTHER_KEY_ID, OTHER_KEY_ID),
        operatorBls24Held: true,
      });

      expect(keyState.handoverAllowed).to.be.false();
    });

    it('should not be allowed while the key the chain names is not stored here', () => {
      const keyState = stateOf({
        operatorBls24: storedKey(PUBLIC_KEY),
        chain: chainNaming({ operator: KEY_ID }),
        node: coreHolding(null, KEY_ID),
        operatorBls24Held: true,
      });

      expect(keyState.operator.state).to.equal(PQ_KEY_STATE.REGISTERED_NOT_HERE);
      expect(keyState.handoverAllowed).to.be.false();
    });

    // The handover carries the proof of the lattice key, which only its seed
    // can make
    it('should not be allowed without the seed of the lattice key', () => {
      const keyState = stateOf({
        operator: { hasSecret: true, hasSeed: false, identifier: KEY_ID },
        operatorBls24: storedKey(PUBLIC_KEY),
        node: coreHolding(KEY_ID),
        operatorBls24Held: true,
      });

      expect(keyState.operator.canMakeProof).to.be.false();
      expect(keyState.handoverAllowed).to.be.false();
    });

    // The caller decides what to do about a BLS24-509 key with no seed:
    // import the seed, replace the key, or hand over the lattice key alone
    it('should be allowed with a BLS24-509 key stored without its seed', () => {
      const keyState = stateOf({
        operator: storedKey(KEY_ID),
        operatorBls24: { hasSecret: true, hasSeed: false, identifier: PUBLIC_KEY },
        node: coreHolding(KEY_ID),
        operatorBls24Held: true,
      });

      expect(keyState.operatorBls24.canMakeProof).to.be.false();
      expect(keyState.handoverAllowed).to.be.true();
    });

    // The owner's first registration with a lattice owner key clears the
    // registered operator keys it does not name again, or is refused for
    // leaving out the BLS24-509 key once BLS24-509 signing is active, so a
    // registered BLS24-509 key has to be proven in the handover
    it('should not be allowed without the seed of a BLS24-509 key the chain names', () => {
      const keyState = stateOf({
        operator: storedKey(KEY_ID),
        operatorBls24: { hasSecret: true, hasSeed: false, identifier: PUBLIC_KEY },
        chain: chainNaming({ operator: KEY_ID, operatorBls24: PUBLIC_KEY }),
        node: coreHolding(KEY_ID, KEY_ID),
        operatorBls24Held: true,
      });

      expect(keyState.operatorBls24.state).to.equal(PQ_KEY_STATE.DONE);
      expect(keyState.handoverAllowed).to.be.false();
    });

    it('should not be allowed without the seed of a stored BLS24-509 key while the chain names another', () => {
      const keyState = stateOf({
        operator: storedKey(KEY_ID),
        operatorBls24: { hasSecret: true, hasSeed: false, identifier: PUBLIC_KEY },
        chain: chainNaming({ operatorBls24: OTHER_PUBLIC_KEY }),
        node: coreHolding(KEY_ID),
        operatorBls24Held: true,
      });

      expect(keyState.operatorBls24.state).to.equal(PQ_KEY_STATE.MISMATCH);
      expect(keyState.handoverAllowed).to.be.false();
    });

    it('should not be allowed while a key is still to be made', () => {
      const keyState = stateOf({
        operator: storedKey(KEY_ID), node: coreHolding(KEY_ID),
      });

      expect(keyState.handoverAllowed).to.be.false();
    });
  });
});
