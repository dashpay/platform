import { PQ_OPERATOR_ROLES } from './pqOperatorRoles.js';

/**
 * Where one of the operator's keys stands, from what the config stores and
 * what the chain names
 */
export const PQ_KEY_STATE = {
  // Nothing is stored and the chain names no key: one is generated or imported
  NEW: 'new',
  // The chain names a key and none is stored: only that key, imported, will do
  REGISTERED_NOT_HERE: 'registeredNotHere',
  // A key is stored and the chain names none: once Core holds it, it is handed
  // over to be registered
  READY_TO_REGISTER: 'readyToRegister',
  // The chain names the stored key
  DONE: 'done',
  // The chain names a key other than the stored one
  MISMATCH: 'mismatch',
  // A key is stored without a value derived from it: its identifier, so it
  // cannot be compared with what the chain names, or the secret Core is
  // started with, so Core cannot hold it. Both are derived from it again.
  INCOMPLETE: 'incomplete',
  // What the chain names is not known, so nothing may be generated,
  // imported or replaced: it would be a guess
  UNKNOWN: 'unknown',
};

/**
 * What the config stores for one of the operator's keys. Only whether each
 * secret is there, so nothing built from the state can carry a secret.
 *
 * @typedef {Object} StoredPqKey
 * @property {boolean} hasSecret - what Core is started with is stored: the
 *   lattice key's seed, or the BLS24-509 secret key
 * @property {boolean} hasSeed - the seed proofs of possession are made from
 *   is stored; for the lattice key it is the secret
 * @property {string|null} identifier - the lattice key's identifier, or the
 *   BLS24-509 public key, as stored
 */

/**
 * @typedef {Object} PqRoleState
 * @property {string} state - one of PQ_KEY_STATE
 * @property {string|null} storedIdentifier
 * @property {string|null} registeredIdentifier - null when the chain names no
 *   key or is not known
 * @property {string|null} heldIdentifier - the key Core was started with, as
 *   Core reports it; Core reports it for the lattice key only
 * @property {boolean|null} held - Core holds the stored key; null when no key
 *   is stored or it is not known
 * @property {number|null} requiredFromHeight - from this height peers require
 *   the signature of the registered lattice key
 * @property {boolean} canMakeProof - the seed is stored, so a proof of
 *   possession can be made for the key
 */

/**
 * @typedef {Object} PqKeyState
 * @property {PqRoleState} operator - the ML-DSA-65 lattice key
 * @property {PqRoleState} operatorBls24 - the BLS24-509 key
 * @property {boolean} restartRequired - Core does not hold a key the config
 *   stores that is registered or ready to be, and a restart, which gives Core
 *   the keys the config stores, cannot take away a key Core signs with
 * @property {boolean} handoverAllowed - the stored keys may be handed over to
 *   be registered: both are stored and identified, the chain is known, the
 *   lattice key's seed is stored to prove it, and Core holds both, unless the
 *   chain already names them both. While the chain names no BLS24-509 key, one
 *   stored without its seed (`operatorBls24.canMakeProof` false) does not
 *   prevent it: no proof can be made for that key, so the caller has the seed
 *   given, replaces the key, or hands over the lattice key alone and warns
 *   that the masternode then has no BLS24-509 key. Once the chain names a
 *   BLS24-509 key, its seed is required too: the owner's first registration
 *   with a lattice owner key clears the registered operator keys it does not
 *   name again, and once BLS24-509 signing is active it is refused without
 *   them
 * @property {boolean} operatorCanRegister - the operator, rather than the
 *   owner, can still register the keys: the caller says Core still accepts an
 *   update the operator's BLS12-381 key authorizes, and the chain is known to
 *   name neither key, as the operator may set them only while it does
 */

/**
 * @param {string|null} a
 * @param {string|null} b
 * @return {boolean}
 */
function isSameIdentifier(a, b) {
  return a !== null && b !== null && a.toLowerCase() === b.toLowerCase();
}

/**
 * @param {StoredPqKey} stored
 * @param {string|null} registeredIdentifier
 * @param {boolean} isChainKnown
 * @return {string} one of PQ_KEY_STATE
 */
function getRoleState(stored, registeredIdentifier, isChainKnown) {
  const isStored = stored.hasSecret || stored.hasSeed;

  if (!isChainKnown) {
    return PQ_KEY_STATE.UNKNOWN;
  }

  if (!isStored) {
    return registeredIdentifier === null
      ? PQ_KEY_STATE.NEW
      : PQ_KEY_STATE.REGISTERED_NOT_HERE;
  }

  if (stored.identifier === null || !stored.hasSecret) {
    return PQ_KEY_STATE.INCOMPLETE;
  }

  if (registeredIdentifier === null) {
    return PQ_KEY_STATE.READY_TO_REGISTER;
  }

  return isSameIdentifier(stored.identifier, registeredIdentifier)
    ? PQ_KEY_STATE.DONE
    : PQ_KEY_STATE.MISMATCH;
}

/**
 * @param {StoredPqKey} stored
 * @param {Object} found
 * @param {string|null} found.registeredIdentifier
 * @param {string|null} found.heldIdentifier
 * @param {boolean|null} found.held
 * @param {number|null} found.requiredFromHeight
 * @param {boolean} isChainKnown
 * @return {PqRoleState}
 */
function getRole(stored, {
  registeredIdentifier, heldIdentifier, held, requiredFromHeight,
}, isChainKnown) {
  return {
    state: getRoleState(stored, registeredIdentifier, isChainKnown),
    storedIdentifier: stored.identifier,
    registeredIdentifier,
    heldIdentifier,
    // Core can hold only what it is started with
    held: stored.hasSecret ? held : null,
    requiredFromHeight,
    canMakeProof: stored.hasSeed,
  };
}

/**
 * Where each of the operator's post-quantum keys stands, and what may be done
 * next without leaving the masternode unable to sign.
 *
 * The two keys are judged apart: each can be stored, registered and held by
 * Core independently of the other. A key is handed over to be registered only
 * once Core holds it, because peers stop accepting a masternode whose
 * registered key it cannot sign with a while after registration, and a
 * masternode registered first would need its keys in place within that time.
 *
 * Core reports which lattice key it holds; nothing reports its BLS24-509 key,
 * so the caller says whether Core holds it: Core was restarted after the key
 * was last written, or Core logged its public key since it started.
 *
 * @param {Object} input
 * @param {{ operator: StoredPqKey, operatorBls24: StoredPqKey }} input.stored
 * @param {PqChainState|null} input.chain - the keys the chain names for this
 *   masternode, from {@link readPqChainState}; null when not known. When the
 *   node reports another registered lattice key, the chain counts as not
 *   known.
 * @param {PqNodeState|null} input.node - the lattice key the running Core
 *   holds, from {@link readPqNodeState}; null when not known
 * @param {boolean|null} input.operatorBls24Held - whether Core holds the
 *   stored BLS24-509 key. A caller that acts on the state, such as setup,
 *   passes a boolean: true when Core was restarted after the key was last
 *   written or logged its public key since it started, false otherwise, so
 *   that a restart is advised for it. A caller that only reports, such as
 *   status or doctor, passes null when it cannot tell; then no restart is
 *   advised for that key and no handover is allowed.
 * @param {boolean|null} [input.operatorAuthAvailable] - whether Core still
 *   accepts an update the operator's BLS12-381 key authorizes. Once the
 *   network signs with BLS24-509 keys it accepts none, whatever keys the chain
 *   names. False or null (not known, the default) leaves the registration to
 *   the owner.
 * @return {PqKeyState}
 */
export default function getPqKeyState({
  stored, chain: chainRead, node, operatorBls24Held, operatorAuthAvailable = null,
}) {
  // Core reads the masternode's entry and the lattice key it reports as
  // registered apart, and a registration can land in between. When the two
  // disagree neither says what the chain names now, so the chain counts as
  // not known until a read agrees with itself.
  const isReadConsistent = chainRead === null || node === null
    || (chainRead.operatorKeyId === null && node.registeredKeyId === null)
    || isSameIdentifier(chainRead.operatorKeyId, node.registeredKeyId);

  const chain = isReadConsistent ? chainRead : null;
  const isChainKnown = chain !== null;

  const operatorStored = stored[PQ_OPERATOR_ROLES.OPERATOR];
  const operatorBls24Stored = stored[PQ_OPERATOR_ROLES.OPERATOR_BLS24];

  let operatorHeld = null;
  if (node !== null && operatorStored.identifier !== null) {
    operatorHeld = isSameIdentifier(node.heldKeyId, operatorStored.identifier);
  }

  const operator = getRole(operatorStored, {
    registeredIdentifier: chain?.operatorKeyId ?? null,
    heldIdentifier: node?.heldKeyId ?? null,
    held: operatorHeld,
    requiredFromHeight: node?.requiredFromHeight ?? null,
  }, isChainKnown);

  const operatorBls24 = getRole(operatorBls24Stored, {
    registeredIdentifier: chain?.operatorBls24PublicKey ?? null,
    heldIdentifier: null,
    held: operatorBls24Held,
    requiredFromHeight: null,
  }, isChainKnown);

  const roles = [operator, operatorBls24];

  // A mismatch is resolved either by importing the key the chain names or
  // by the owner registering the stored key, which Core must hold by then
  const canBeHandedOver = roles.every(({ state }) => [
    PQ_KEY_STATE.READY_TO_REGISTER,
    PQ_KEY_STATE.DONE,
    PQ_KEY_STATE.MISMATCH,
  ].includes(state));

  const isRegistered = roles.every(({ state }) => state === PQ_KEY_STATE.DONE);
  const isHeld = roles.every(({ held }) => held === true);

  // A restart makes Core drop the keys it holds and load both the config
  // stores. That is never advised while it could take away a key Core signs
  // with: one the chain names that differs from the stored one, one the chain
  // names that the config does not store but Core may hold from before, or
  // any key while the chain or a stored identifier is not known. Nothing
  // reports the BLS24-509 key Core holds, so Core may hold a registered one.
  const mayHoldUnstoredRegisteredKey = new Map([
    [operator, node === null || node.heldKeyId !== null],
    [operatorBls24, true],
  ]);

  const canRestart = roles.every((role) => {
    if (role.state === PQ_KEY_STATE.REGISTERED_NOT_HERE) {
      return !mayHoldUnstoredRegisteredKey.get(role);
    }

    return ![
      PQ_KEY_STATE.MISMATCH,
      PQ_KEY_STATE.UNKNOWN,
      PQ_KEY_STATE.INCOMPLETE,
    ].includes(role.state);
  });

  const isStoredKeyNotHeld = roles.some(({ state, held }) => held === false
    && [PQ_KEY_STATE.READY_TO_REGISTER, PQ_KEY_STATE.DONE].includes(state));

  return {
    operator,
    operatorBls24,
    restartRequired: canRestart && isStoredKeyNotHeld,
    // The handover carries the proof of the lattice key, which only its seed
    // makes, and that of a BLS24-509 key the chain names, which the owner's
    // first lattice registration would otherwise drop
    handoverAllowed: canBeHandedOver && (isRegistered || isHeld) && operator.canMakeProof
      && (chain === null || chain.operatorBls24PublicKey === null || operatorBls24.canMakeProof),
    operatorCanRegister: operatorAuthAvailable === true
      && isChainKnown
      && chain.operatorKeyId === null
      && chain.operatorBls24PublicKey === null,
  };
}
