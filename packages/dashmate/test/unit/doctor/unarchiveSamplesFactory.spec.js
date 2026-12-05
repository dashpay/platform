import { expect } from 'chai';
import fs from 'fs';
import os from 'os';
import path from 'path';
import { gzipSync } from 'zlib';
import { create, Header } from 'tar';
import getBaseConfigFactory from '../../../configs/defaults/getBaseConfigFactory.js';
import archiveSamples from '../../../src/doctor/archiveSamples.js';
import Samples from '../../../src/doctor/Samples.js';
import unarchiveSamplesFactory from '../../../src/doctor/unarchiveSamplesFactory.js';

describe('unarchiveSamplesFactory', () => {
  let testRoot;
  let sourceDir;
  let previousTmpDir;

  beforeEach(() => {
    testRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'dashmate-unarchive-test-'));
    sourceDir = path.join(testRoot, 'source');
    fs.mkdirSync(sourceDir);
    previousTmpDir = process.env.TMPDIR;
    process.env.TMPDIR = testRoot;
  });

  afterEach(() => {
    if (previousTmpDir === undefined) {
      delete process.env.TMPDIR;
    } else {
      process.env.TMPDIR = previousTmpDir;
    }
    fs.rmSync(testRoot, { recursive: true, force: true });
  });

  it('extracts samples in a private directory and cleans it up', async () => {
    fs.writeFileSync(path.join(sourceDir, 'date.txt'), '2026-01-01T00:00:00.000Z');
    fs.writeFileSync(path.join(sourceDir, 'systemInfo.json'), '{"os":"test"}');
    fs.writeFileSync(path.join(sourceDir, 'dashmateVersion.txt'), '4.0.0');
    const archivePath = path.join(testRoot, '.tar.gz');
    await create({ cwd: sourceDir, gzip: true, file: archivePath }, ['.']);

    const unarchiveSamples = unarchiveSamplesFactory(() => []);
    const samples = await unarchiveSamples(archivePath);

    expect(samples.getSystemInfo()).to.deep.equal({ os: 'test' });
    expect(samples.getDashmateVersion()).to.equal('4.0.0');
    expect(fs.readdirSync(testRoot).filter((name) => name.startsWith('dashmate-doctor-')))
      .to.deep.equal([]);
  });

  it('should restore the collection date as a Date, so analysers can judge samples against the moment they were taken', async () => {
    // A report is opened days after it was collected, and analysers compare
    // certificate dates against `samples.date` rather than the current time for
    // exactly that reason. Handing them the ISO string the archive stores makes
    // every such comparison throw, so the type is part of the contract.
    fs.writeFileSync(path.join(sourceDir, 'date.txt'), '2026-01-01T00:00:00.000Z');
    const archivePath = path.join(testRoot, 'dated.tar.gz');
    await create({ cwd: sourceDir, gzip: true, file: archivePath }, ['.']);

    const unarchiveSamples = unarchiveSamplesFactory(() => []);
    const samples = await unarchiveSamples(archivePath);

    expect(samples.date).to.be.an.instanceOf(Date);
    expect(samples.date.toISOString()).to.equal('2026-01-01T00:00:00.000Z');
  });

  // Support reads the activation of every node on the host from the report, and it belongs to
  // no single service, so it travels at the archive root.
  it('should carry the activation of every node through a report', async () => {
    const activation = {
      dashmateVersion: '5.2.0',
      migration: { state: 'activated', reason: 'config-format-current', message: 'migrated' },
      configs: [{
        name: 'mainnet', masternode: true, state: 'pending', reason: 'helper-image-mismatch', message: 'old helper',
      }],
    };

    const collected = new Samples();
    collected.setActivation(activation);

    await archiveSamples(collected, testRoot, getBaseConfigFactory()());

    const [archiveName] = fs.readdirSync(testRoot).filter((name) => name.endsWith('.tar.gz'));

    const unarchiveSamples = unarchiveSamplesFactory(() => []);
    const samples = await unarchiveSamples(path.join(testRoot, archiveName));

    expect(samples.getActivation()).to.deep.equal(activation);
  });

  it('should read the rest of a report whose activation sample is unreadable', async () => {
    fs.writeFileSync(path.join(sourceDir, 'dashmateVersion.txt'), '5.2.0');
    fs.writeFileSync(path.join(sourceDir, 'activation.json'), '{ not json');
    const archivePath = path.join(testRoot, 'broken.tar.gz');
    await create({ cwd: sourceDir, gzip: true, file: archivePath }, ['.']);

    const unarchiveSamples = unarchiveSamplesFactory(() => []);
    const samples = await unarchiveSamples(archivePath);

    expect(samples.getDashmateVersion()).to.equal('5.2.0');
    expect(samples.getActivation().error).to.be.a('string');
  });

  it('rejects symbolic-link archive members', async () => {
    fs.writeFileSync(path.join(sourceDir, 'target.txt'), 'target');
    fs.symlinkSync('target.txt', path.join(sourceDir, 'linked.txt'));
    const archivePath = path.join(testRoot, 'linked.tar.gz');
    await create({ cwd: sourceDir, gzip: true, file: archivePath }, ['.']);

    const unarchiveSamples = unarchiveSamplesFactory(() => []);

    await expect(unarchiveSamples(archivePath)).to.be.rejectedWith(
      'Unsupported diagnostic archive entry type',
    );
    expect(fs.readdirSync(testRoot).filter((name) => name.startsWith('dashmate-doctor-')))
      .to.deep.equal([]);
  });

  it('aborts parsing as soon as the archive member budget is exceeded', async () => {
    const headers = Array.from({ length: 10_001 }, (_, index) => {
      const header = new Header({
        path: `entry-${index}.txt`,
        type: 'File',
        size: 0,
        mode: 0o600,
        uid: 0,
        gid: 0,
        mtime: new Date(0),
      });
      header.encode();
      return header.block;
    });
    const archivePath = path.join(testRoot, 'too-many-members.tar.gz');
    fs.writeFileSync(archivePath, gzipSync(Buffer.concat([...headers, Buffer.alloc(1024)])));

    const unarchiveSamples = unarchiveSamplesFactory(() => []);

    await expect(unarchiveSamples(archivePath)).to.be.rejectedWith(
      'Diagnostic archive exceeds extraction budget',
    );
    expect(fs.readdirSync(testRoot).filter((name) => name.startsWith('dashmate-doctor-')))
      .to.deep.equal([]);
  });
});
