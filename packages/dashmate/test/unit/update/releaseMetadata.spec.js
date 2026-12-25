import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { parseReleaseMetadata } from '../../../src/update/release/metadata.js';
import verifyRelease from '../../../src/update/release/verifyRelease.js';

describe('unattended release evidence', () => {
  it('should accept extensions and refuse malformed or mismatched metadata', () => {
    const version = '5.3.0';
    const defaults = { version, protocolVersion: 17 };
    const parse = (fields) => parseReleaseMetadata(Buffer.from(JSON.stringify({ ...defaults, ...fields })), version);
    expect(parse({ future: 42 }).protocolVersion).to.equal(17);
    for (const fields of [{ protocolVersion: '17' }, { protocolVersion: 0 }, { version: '5.3.1' },
      { unattended: true }, { future: 'é' }, { future: 'a'.repeat(16384) }]) {
      expect(() => parse(fields)).to.throw();
    }
  });

  it('should count rotated keys once and never lower the manual threshold', () => {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'approvals-'));
    try {
      const signers = ['a', 'b'].map((id) => ({ id, openpgp: [id.toUpperCase().repeat(40)], slhDsaSha2128s: [id.repeat(64)] }));
      signers[0].openpgp.push('C'.repeat(40));
      const pair = { asc: true, slhdsa: true };
      const signatures = new Map([['a', pair]]);
      const check = (threshold) => verifyRelease(Buffer.from(`${'a'.repeat(64)}  dashmate-release.json\n`), signatures, {
        directory: fs.mkdtempSync(path.join(directory, 'try-')), signers, threshold, openpgp: () => true, slhDsa: () => true,
      });
      expect(check().approved).to.deep.equal(['a']);
      expect(() => check(0)).to.throw();
      expect(() => check(2)).to.throw().with.property('code', 'INSUFFICIENT_SIGNATURES');
      signatures.set('b', pair);
      expect(check(2).approved).to.deep.equal(['a', 'b']);
    } finally {
      fs.rmSync(directory, { recursive: true, force: true });
    }
  });
});
