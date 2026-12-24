import fs from 'node:fs';
import { hostTimerEnabled } from '../../../src/update/autoUpdateScheduler.js';

describe('host timer', () => {
  for (const tree of ['/etc', '/run']) {
    it(`should require a host link in ${tree} and respect masks in either tree`, function it() {
      const timer = 'dashmate-auto-update.timer';
      const read = this.sinon.stub(fs, 'readdirSync').returns([]);
      const link = (name) => ({ name, isSymbolicLink: () => true });
      const entries = [link('dashmate-auto-update@alice.timer')];
      read.withArgs(`${tree}/systemd/system/timers.target.wants`).returns(entries);
      expect(hostTimerEnabled()).to.equal(false);
      entries.push(link(timer));
      expect(hostTimerEnabled()).to.equal(true);
      const stat = this.sinon.stub(fs, 'lstatSync');
      this.sinon.stub(fs, 'readlinkSync').returns('/dev/null');
      for (const dir of ['/etc', '/run']) {
        const masked = stat.withArgs(`${dir}/systemd/system/${timer}`).returns({ isSymbolicLink: () => true });
        expect(hostTimerEnabled()).to.equal(false);
        masked.returns(undefined);
      }
    });
  }
});
