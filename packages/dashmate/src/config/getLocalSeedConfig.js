// The seed is the group's dedicated node, whether or not it mines. A one-node
// network has no dedicated node, so its miner, or only node, takes that role.
export default function getLocalSeedConfig(configGroup) {
  return configGroup.find((config) => config.getName() === 'local_seed')
    ?? configGroup.find((config) => config.get('core.miner.enable'))
    ?? (configGroup.length === 1 ? configGroup[0] : undefined);
}

export function isOwnMiner(config) {
  return config.get('network') === 'local'
    && config.get('core.masternode.enable') && config.get('core.miner.enable');
}
