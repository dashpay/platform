/**
 * The operator's post-quantum keys a masternode holds: the ML-DSA-65 lattice
 * key and the BLS24-509 key. The owner's and the voting keys never reach the
 * masternode server.
 */
export const PQ_OPERATOR_ROLES = {
  OPERATOR: 'operator',
  OPERATOR_BLS24: 'operatorBls24',
};

/**
 * How messages name each key
 */
export const PQ_OPERATOR_ROLE_NAMES = {
  [PQ_OPERATOR_ROLES.OPERATOR]: 'ML-DSA-65 operator key',
  [PQ_OPERATOR_ROLES.OPERATOR_BLS24]: 'BLS24-509 operator key',
};
