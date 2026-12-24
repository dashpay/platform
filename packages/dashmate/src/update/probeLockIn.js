import { isIPv4 } from 'node:net';
import { setTimeout as delay } from 'node:timers/promises';
import dapiGrpc from '@dashevo/dapi-grpc';
import withAbort from '../util/withAbort.js';
import { validProtocol } from './release/metadata.js';

export function validObservation(value) {
  return validProtocol(value?.latest) && validProtocol(value?.nextEpoch);
}

export function sameDrive(a, b) {
  return Boolean(a?.driveImage && a.driveImage === b?.driveImage && a.project === b.project
    && a.network === b.network && a.chainId === b.chainId);
}

export function configChainId(config) {
  const path = 'platform.drive.tenderdash.genesis.chain_id';
  return config.has?.(path) === false ? null : config.get(path) || null;
}

export function driveSettings(config, project) {
  return {
    project,
    network: config.get('network'),
    chainId: configChainId(config),
    lockInApplies: config.get('platform.enable') === true
      && config.getStored('platform.drive.abci.docker.image') === null
      && config.get('platform.drive.abci.docker.build.enabled') !== true,
  };
}

async function queryDrive(address, deadline) {
  const { PlatformPromiseClient, GetStatusRequest } = dapiGrpc.v0;
  const client = new PlatformPromiseClient(`http://${address}:26670`, undefined, { 'grpc.enable_http_proxy': 0 });
  try {
    const request = new GetStatusRequest();
    request.setV0(new GetStatusRequest.GetStatusRequestV0());
    const status = await client.getStatus(request, {}, { deadline });
    const drive = status.getV0()?.getVersion()?.getProtocol()?.getDrive();
    return { latest: drive?.getLatest(), nextEpoch: drive?.getNextEpoch() };
  } finally {
    client.client.close();
  }
}

async function inspect(container, signal) {
  const info = await withAbort(signal, () => container.inspect({ abortSignal: signal }));
  const env = info.Config?.Env ?? [];
  return {
    id: info.Id,
    started: info.State?.StartedAt,
    driveImage: info.Image,
    network: env.find((item) => item.startsWith('NETWORK='))?.slice(8),
    chainId: env.find((item) => item.startsWith('CHAIN_ID='))?.slice(9),
    address: Object.values(info.NetworkSettings?.Networks ?? {}).find((item) => isIPv4(item.IPAddress))?.IPAddress,
  };
}

export default async function probeLockIn({
  docker, project, network, chainId, signal, budgetMs = 90000, inspectOnly = false,
}, { query = queryDrive, sleep = delay } = {}) {
  const end = Date.now() + budgetMs;
  const timeout = AbortSignal.timeout(budgetMs);
  const stop = signal ? AbortSignal.any([signal, timeout]) : timeout;
  let driveImage = null;
  while (Date.now() < end) {
    signal?.throwIfAborted();
    try {
      driveImage = null;
      const list = await withAbort(stop, () => docker.listContainers({
        all: true,
        abortSignal: stop,
        filters: { label: [`com.docker.compose.project=${project}`, 'com.docker.compose.service=drive_abci'] },
      }));
      const drives = list.filter(({ Labels }) => Labels?.['com.docker.compose.oneoff']?.toLowerCase() !== 'true');
      if (drives.length !== 1) { return { driveImage: null, lockIn: null, reason: 'silent' }; }
      const container = docker.getContainer(drives[0].Id);
      const before = await inspect(container, stop);
      if (before.network !== network || before.chainId !== (chainId || 'devnet')) {
        return { driveImage: null, lockIn: null, reason: 'other-chain' };
      }
      if (!/^sha256:[a-f0-9]{64}$/.test(before.driveImage)) { break; }
      driveImage = before.driveImage;
      if (inspectOnly) { break; }
      if (before.address && before.id && before.started) {
        const lockIn = await withAbort(stop, () => query(before.address, new Date(Math.min(end, Date.now() + 2000))));
        const after = await inspect(container, stop);
        const unchanged = Object.keys(before).every((key) => before[key] === after[key]);
        if (unchanged && validObservation(lockIn)) {
          return { driveImage, lockIn };
        }
        if (!unchanged) { driveImage = null; }
      }
    } catch {
      signal?.throwIfAborted();
      if (inspectOnly || stop.aborted) { break; }
    }
    await sleep(Math.min(500, Math.max(0, end - Date.now())), undefined, { signal });
  }
  return { driveImage, lockIn: null, reason: 'silent' };
}
