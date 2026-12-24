export default function getLocalSeedConfig(configGroup) {
  return configGroup.find((config) => config.get('core.miner.enable'));
}

export function isOwnMiner(config) {
  return config.get('network') === 'local'
    && config.get('core.masternode.enable') && config.get('core.miner.enable');
}
