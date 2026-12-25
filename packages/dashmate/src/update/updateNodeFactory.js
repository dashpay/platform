export default function updateNodeFactory(dockerCompose) {
  return async function updateNode(config, { timeoutMs, signal } = {}) {
    const deadline = timeoutMs ? AbortSignal.timeout(timeoutMs) : null;
    const signals = [deadline, signal].filter(Boolean);
    const prepared = await dockerCompose.prepareImages(config, {
      discover: timeoutMs ? 'apply' : 'update',
      signal: signals.length ? AbortSignal.any(signals) : undefined,
    });
    return prepared.rows;
  };
}
