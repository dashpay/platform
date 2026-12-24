import { execFileSync } from 'node:child_process';
import fs from 'node:fs';

const base = 'packages/rs-platform-version/src/version';

export function protocolVersion(read) {
  const latest = /^pub const LATEST_VERSION: ProtocolVersion = PROTOCOL_VERSION_(\d+);$/m.exec(read(`${base}/mod.rs`))?.[1];
  const registry = /pub const PLATFORM_VERSIONS: &\[PlatformVersion\] = &\[([^\]]+)\];/.exec(read(`${base}/protocol_version.rs`));
  const last = /\bPLATFORM_V(\d+),?\s*$/.exec(registry?.[1])?.[1];
  if (!latest || latest !== last || !(Number(latest) > 0 && Number(latest) <= 0xffffffff)) {
    throw new Error('Platform version registry disagrees with LATEST_VERSION');
  }
  const entry = read(`${base}/v${latest}.rs`);
  const constant = /^pub const PROTOCOL_VERSION_(\d+): ProtocolVersion = (\d+);$/m.exec(entry);
  const field = /^pub const PLATFORM_V(\d+): PlatformVersion = PlatformVersion \{[^}]*?\bprotocol_version: PROTOCOL_VERSION_(\d+),/m.exec(entry);
  if (![constant?.[1], constant?.[2], field?.[1], field?.[2]].every((value) => value === latest)) {
    throw new Error('Platform protocol declarations disagree');
  }
  return Number(latest);
}

export function releaseMetadata(version, protocol, attended) {
  if (!Array.isArray(attended) || !attended.every((item) => typeof item === 'string'
    && /^\d+\.\d+(?:\.\d+(?:-(?:alpha|beta|rc|dev)\.\d+)?)?$/.test(item))) {
    throw new Error('Invalid attended releases');
  }
  const metadata = { version, protocolVersion: protocol };
  if (attended.includes(version) || attended.includes(version.split('.').slice(0, 2).join('.'))) {
    metadata.unattended = false;
  }
  return Buffer.from(`${JSON.stringify(metadata)}\n`);
}

export function metadataAt(commit, version) {
  const read = (file) => execFileSync('git', ['show', `${commit}:${file}`], { cwd: import.meta.dirname, encoding: 'utf8' });
  const attended = JSON.parse(read('scripts/release/attended_releases.json'));
  return releaseMetadata(version, protocolVersion(read), attended);
}

if (import.meta.main) {
  const [commit, version, file] = process.argv.slice(2);
  const expected = metadataAt(commit, version);
  if (!expected.equals(fs.readFileSync(file))) { throw new Error('Release metadata differs from the approved commit'); }
  const metadata = JSON.parse(expected);
  const permission = metadata.unattended === false ? 'manual installation only' : 'unattended installation allowed';
  console.log(`Dashmate ${version}, protocol ${metadata.protocolVersion}, ${permission}`);
}
