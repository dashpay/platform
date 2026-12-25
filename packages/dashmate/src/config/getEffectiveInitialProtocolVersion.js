import { DEFAULT_INITIAL_PROTOCOL_VERSION } from '../constants.js';

export default function getEffectiveInitialProtocolVersion(tenderdash) {
  const genesis = tenderdash?.genesis;
  if (genesis?.app_state !== undefined) {
    // An empty app state replays the original protocol.
    if (!genesis.app_state) { return 1; }
    const state = JSON.parse(Buffer.from(genesis.app_state, 'base64').toString('utf8'));
    return state.initial_protocol_version;
  }
  const legacy = Number(genesis?.consensus_params?.version?.app_version);
  return tenderdash?.initialProtocolVersion
    ?? (Number.isSafeInteger(legacy) && legacy > 0 ? legacy : DEFAULT_INITIAL_PROTOCOL_VERSION);
}

export function assertSingleNodeVersion(configFile) {
  const source = configFile.isConfigExists('local_1') ? 'local_1' : 'local';
  const config = configFile.getConfig(source);
  const version = getEffectiveInitialProtocolVersion(config.get('platform.drive.tenderdash'));
  if (!Number.isSafeInteger(version) || version < 16) {
    throw new Error('One node requires initial protocol version 16 or later');
  }
}
