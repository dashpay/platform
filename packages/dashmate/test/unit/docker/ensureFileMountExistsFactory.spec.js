import fs from 'node:fs';
import path from 'node:path';
import { assertTrustedConfiguredLogs } from '../../../src/update/rootApplyHome.js';
import HomeDir from '../../../src/config/HomeDir.js';
import ensureFileMountExistsFactory from '../../../src/docker/ensureFileMountExistsFactory.js';

describe('ensureFileMountExistsFactory', () => {
  const ensure = ensureFileMountExistsFactory();

  it('should refuse a symlink and leave target permissions alone as root', function it() {
    this.sinon.stub(process, 'geteuid').returns(0);
    const home = HomeDir.createTemp();
    try {
      const file = home.joinPath('target');
      const link = home.joinPath('link');
      fs.writeFileSync(file, '', { mode: 0o600 });
      fs.symlinkSync(path.basename(file), link);
      expect(() => ensure(link, 0o666)).to.throw();
      expect(fs.statSync(file).mode & 0o777).to.equal(0o600); // eslint-disable-line no-bitwise
    } finally {
      home.remove();
    }
  });

  it('should repair an existing read-only log through a symlink for a non-root owner', function it() {
    this.sinon.stub(process, 'geteuid').returns(1000);
    const home = HomeDir.createTemp();
    try {
      const file = home.joinPath('target');
      const link = home.joinPath('link');
      fs.writeFileSync(file, '', { mode: 0o444 });
      fs.symlinkSync(path.basename(file), link);
      const open = this.sinon.spy(fs, 'openSync');
      ensure(link, 0o666);
      // eslint-disable-next-line no-bitwise
      expect(open.firstCall.args[1] & fs.constants.O_ACCMODE).to.equal(fs.constants.O_RDONLY);
      expect(fs.statSync(file).mode & 0o777).to.equal(0o666); // eslint-disable-line no-bitwise
    } finally {
      home.remove();
    }
  });

  it('should refuse to chmod a symlink target on an unattended non-root restart', function it() {
    this.sinon.stub(process, 'geteuid').returns(1000);
    const home = HomeDir.createTemp();
    try {
      const file = home.joinPath('target');
      const link = home.joinPath('link');
      fs.writeFileSync(file, '', { mode: 0o600 });
      fs.symlinkSync(file, link);
      expect(() => ensure(link, 0o666, { noFollow: true })).to.throw();
      expect(fs.statSync(file).mode & 0o777).to.equal(0o600); // eslint-disable-line no-bitwise
    } finally {
      home.remove();
    }
  });

  it('should set permissions on the verified file descriptor', function it() {
    const home = HomeDir.createTemp();
    try {
      const chmod = this.sinon.spy(fs, 'fchmodSync');
      ensure(home.joinPath('target'), 0o666);
      expect(chmod.calledOnce).to.equal(true);
      expect(chmod.firstCall.args[1]).to.equal(0o666);
    } finally {
      home.remove();
    }
  });

  it('should allow a rotated log under a private directory inside a sticky directory', function it() {
    this.sinon.stub(process, 'geteuid').returns(1000);
    const stat = this.sinon.stub(fs, 'lstatSync').returns(undefined);
    stat.withArgs('/').returns({ isDirectory: () => true, uid: 0, mode: 0o755 });
    stat.withArgs('/sticky').returns({ isDirectory: () => true, uid: 0, mode: 0o1777 });
    stat.withArgs('/sticky/private').returns({ isDirectory: () => true, uid: 1000, mode: 0o700 });
    const check = (filePath) => assertTrustedConfiguredLogs('/home/user/.dashmate', { core: { log: { filePath } } });
    expect(() => check('/sticky/private/rotated.log')).not.to.throw();
    expect(() => check('/sticky/rotated.log')).to.throw('requires a trusted regular file');
  });

  it('should refuse an external log with an ancestor owned by a different user', function it() {
    const stat = this.sinon.stub(fs, 'lstatSync').returns({ isDirectory: () => true, uid: 0, mode: 0o755 });
    stat.withArgs('/external/other').returns({ isDirectory: () => true, uid: 1000, mode: 0o755 });
    const config = { core: { log: { filePath: '/external/other/dash.log' } } };
    expect(() => assertTrustedConfiguredLogs('/root/.dashmate', config)).to.throw('/external/other');
  });
});
