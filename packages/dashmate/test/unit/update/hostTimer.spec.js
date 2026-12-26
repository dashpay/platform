import fs from 'node:fs';
import os from 'node:os';
import {
  coversHome, enabledTimerUsers, getAutoUpdateActivation, hostTimerEnabled, inactiveReason,
} from '../../../src/update/autoUpdateScheduler.js';

describe('host timer', () => {
  const link = (name) => ({ name, isSymbolicLink: () => true });
  const detect = async () => ({ method: 'deb' });

  it('should ignore masked registrations and empty-file masks', function it() {
    this.sinon.stub(fs, 'readdirSync').returns([
      link('dashmate-auto-update.timer'), link('dashmate-auto-update@alice.timer'), link('dashmate-auto-update@bob.timer'),
    ]);
    const stat = this.sinon.stub(fs, 'lstatSync');
    stat.withArgs('/etc/systemd/system/dashmate-auto-update.timer').returns({ isSymbolicLink: () => false, size: 0 });
    stat.withArgs('/run/systemd/system/dashmate-auto-update@alice.timer').returns({ isSymbolicLink: () => true });
    this.sinon.stub(fs, 'readlinkSync').returns('/dev/null');
    expect(hostTimerEnabled()).to.equal(false);
    expect([...enabledTimerUsers()]).to.deep.equal(['bob']);
  });

  it('should consult the template mask only when neither tree has an instance unit', function it() {
    this.sinon.stub(fs, 'readdirSync').returns([
      link('dashmate-auto-update@alice.timer'), link('dashmate-auto-update@bob.timer'),
    ]);
    const stat = this.sinon.stub(fs, 'lstatSync');
    const unit = { isSymbolicLink: () => false, size: 100 };
    stat.withArgs('/run/systemd/system/dashmate-auto-update@bob.timer').returns(unit);
    const template = stat.withArgs('/etc/systemd/system/dashmate-auto-update@.timer');
    template.returns({ isSymbolicLink: () => true });
    this.sinon.stub(fs, 'readlinkSync').returns('/dev/null');
    expect([...enabledTimerUsers()]).to.deep.equal(['bob']);

    template.returns(unit);
    stat.withArgs('/run/systemd/system/dashmate-auto-update@.timer').returns({ isSymbolicLink: () => false, size: 0 });
    expect([...enabledTimerUsers()]).to.deep.equal(['alice', 'bob']);
    template.returns(undefined);
    expect([...enabledTimerUsers()]).to.deep.equal(['bob']);
  });

  it('should omit the activation command only when the host timer is enabled', async function it() {
    this.sinon.stub(process, 'platform').value('linux');
    this.sinon.stub(os, 'userInfo').returns({ uid: 1001, username: 'alice' });
    this.sinon.stub(fs, 'lstatSync');
    const links = this.sinon.stub(fs, 'readdirSync').returns([]);
    expect(await getAutoUpdateActivation(null, detect)).to.include('enable --now dashmate-auto-update.timer');
    links.returns([link('dashmate-auto-update.timer')]);
    expect(await getAutoUpdateActivation(null, detect)).to.equal(null);
  });

  it('should cover owned local and registered homes only on the system daemon', async function it() {
    const home = (directory) => ({ getPath: () => directory });
    const local = home('/home/alice/.dashmate');
    const custom = home('/custom');
    this.sinon.stub(os, 'userInfo').returns({ uid: 1001, username: 'alice', homedir: '/home/alice' });
    const stat = this.sinon.stub(fs, 'lstatSync');
    const directory = { isDirectory: () => true, uid: 1001 };
    const owner = stat.withArgs(local.getPath()).returns(directory);
    stat.withArgs(custom.getPath()).returns(directory);
    this.sinon.stub(fs, 'readFileSync').withArgs('/etc/passwd').returns('alice:x:1001:10::/home/alice:/bin/sh');
    const timers = this.sinon.stub(fs, 'readdirSync').returns([]);
    const info = this.sinon.stub().resolves({ ID: 'system' });
    const options = {
      resolveSocket: async () => '/context.sock', info, readOverride: async () => '/custom',
    };
    expect(await coversHome(local, options)).to.equal(true);
    info.withArgs('/context.sock').resolves({ ID: 'rootless' });
    expect(await coversHome(local, options)).to.equal(false);
    owner.returns({ ...directory, uid: 0 });
    info.withArgs('/context.sock').resolves({ ID: 'system' });
    expect(await coversHome(local, options)).to.equal(false);
    expect(await coversHome(custom, options)).to.equal(false);
    timers.returns([link('dashmate-auto-update@alice.timer')]);
    expect(await coversHome(custom, options)).to.equal(true);
    expect(await coversHome(custom, { ...options, readOverride: async () => '/other' })).to.equal(false);
  });

  it('should distinguish denied Docker access from an unavailable coverage check', async function it() {
    this.sinon.stub(process, 'platform').value('linux');
    this.sinon.stub(fs, 'lstatSync');
    this.sinon.stub(fs, 'readdirSync').returns([link('dashmate-auto-update.timer')]);
    const config = { get: () => 'patches' };
    const reason = (code) => inactiveReason(config, null, {
      detect, covers: async () => { throw Object.assign(new Error(), { code }); },
    });
    expect(await reason('EACCES')).to.include('does not cover');
    expect(await reason('ECONNREFUSED')).to.include('could not check');
    expect(await reason('ETIMEDOUT')).to.include('could not check');
  });

  it('should use the first unit in systemd search order for host and registered timers', function it() {
    const host = 'dashmate-auto-update.timer';
    const user = 'dashmate-auto-update@alice.timer';
    this.sinon.stub(fs, 'readdirSync').returns([link(host), link(user)]);
    const stat = this.sinon.stub(fs, 'lstatSync');
    const unit = { isSymbolicLink: () => false, size: 100 };
    const mask = { isSymbolicLink: () => true };
    this.sinon.stub(fs, 'readlinkSync').returns('/dev/null');
    for (const timer of [host, user]) {
      stat.withArgs(`/etc/systemd/system/${timer}`).returns(unit);
      stat.withArgs(`/run/systemd/system/${timer}`).returns(mask);
    }
    expect(hostTimerEnabled()).to.equal(true);
    expect([...enabledTimerUsers()]).to.deep.equal(['alice']);
  });

  for (const tree of ['/etc', '/run']) {
    it(`should require a host link in ${tree} and respect masks in either tree`, function it() {
      const timer = 'dashmate-auto-update.timer';
      const stat = this.sinon.stub(fs, 'lstatSync');
      this.sinon.stub(fs, 'readlinkSync').returns('/dev/null');
      const read = this.sinon.stub(fs, 'readdirSync').returns([]);
      const entries = [link('dashmate-auto-update@alice.timer')];
      read.withArgs(`${tree}/systemd/system/timers.target.wants`).returns(entries);
      expect(hostTimerEnabled()).to.equal(false);
      entries.push(link(timer));
      expect(hostTimerEnabled()).to.equal(true);
      for (const dir of ['/etc', '/run']) {
        const masked = stat.withArgs(`${dir}/systemd/system/${timer}`).returns({ isSymbolicLink: () => true });
        expect(hostTimerEnabled()).to.equal(false);
        masked.returns(undefined);
      }
    });
  }
});
