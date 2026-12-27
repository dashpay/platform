import { ascii } from './manifest.js';

export function validProtocol(value) {
  return Number.isInteger(value) && value > 0 && value <= 0xffffffff;
}

export function parseReleaseMetadata(bytes, version) {
  const metadata = JSON.parse(ascii(bytes));
  if (metadata?.version !== version || !validProtocol(metadata.protocolVersion)
    || (metadata.unattended !== undefined && metadata.unattended !== false)) {
    throw new Error('Invalid Dashmate release metadata');
  }
  return { version, protocolVersion: metadata.protocolVersion, unattended: metadata.unattended };
}
