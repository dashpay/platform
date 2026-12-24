import discoverHomes from '../../../src/update/discoverHomes.js';
import checkDockerAccess from '../../../src/update/checkDockerAccess.js';

describe('host home discovery', () => {
  const passwd = (names) => names.map(([name, uid]) => `${name}:x:${uid}:10::/home/${name}:/bin/sh`).join('\n');
  const directory = (uid, ino = uid) => ({
    uid, dev: 1, ino, isDirectory: () => true,
  });
  const options = {
    passwd: passwd([['alice', 1001], ['bob', 1002]]),
    registered: [],
    socket: () => true,
    access: async () => true,
    lstat: async () => directory(1001),
  };

  it('should exclude low ids, nobody, root aliases, inaccessible Docker and unsafe homes', async function it() {
    const access = this.sinon.stub().resolves(true);
    access.withArgs(this.sinon.match({ name: 'denied' })).resolves(false);
    const lstat = this.sinon.stub().rejects(new Error('missing'));
    lstat.withArgs('/home/link/.dashmate').resolves({ ...directory(1000), isDirectory: () => false });
    lstat.withArgs('/home/foreign/.dashmate').resolves(directory(1000));
    lstat.withArgs('/home/alice/.dashmate').resolves(directory(1001));
    const homes = await discoverHomes({
      ...options,
      access,
      lstat,
      passwd: passwd([['toor', 0], ['sys', 999], ['nobody', 65534], ['link', 1000],
        ['alice', 1001], ['foreign', 1002], ['missing', 1003], ['denied', 1004]]),
    });
    expect(homes.map((home) => home.name)).to.deep.equal(['alice']);
    expect(access.getCalls().map(({ firstArg }) => firstArg.name)).to.deep.equal(['root', 'link', 'alice', 'foreign', 'missing', 'denied']);
    expect(lstat.callCount).to.equal(5);
  });

  it('should stop after the first stuck mount', async function it() {
    const clock = this.sinon.useFakeTimers();
    const lstat = this.sinon.stub().returns(new Promise(() => {}));
    const result = discoverHomes({ ...options, lstat });
    await clock.tickAsync(5000);
    expect(await result).to.deep.equal([]);
    expect(lstat.callCount).to.equal(1);
  });

  it('should keep two homes of an owner but prefer a registration for the same inode', async () => {
    const execute = async (file) => ({
      stdout: file.includes('getent') ? passwd([['alice', 1001]]) : 'Environment=DASHMATE_HOME_DIR=/custom',
    });
    for (const same of [true, false]) {
      const homes = await discoverHomes({
        ...options,
        execute,
        registered: ['alice'],
        lstat: async (file) => directory(1001, !same && file === '/custom' ? 2 : 1),
      });
      expect(homes.map(({ path }) => path).sort()).to.deep.equal(same ? ['/custom'] : ['/custom', '/home/alice/.dashmate']);
      expect(homes.find(({ path }) => path === '/custom').explicit).to.equal(true);
    }
  });

  it('should retain failed registrations without a system socket', async () => {
    const homes = await discoverHomes({ ...options, registered: ['alice'], socket: () => false });
    expect(homes).to.have.length(1);
    expect(homes[0]).to.include({ explicit: true, name: 'alice' });
    expect(homes[0].error).to.be.instanceOf(Error);
  });

  it('should check socket access in a bounded clean child of root', async function it() {
    const execute = this.sinon.stub().resolves({});
    const account = { uid: 1000, gid: 10, name: 'alice' };
    expect(await checkDockerAccess(account, { execute })).to.equal(true);
    const [file, args, opts] = execute.firstCall.args;
    expect(file).to.equal(process.execPath);
    expect(args.slice(1)).to.deep.equal(['alice', '1000', '10']);
    expect(opts.timeout).to.equal(5000);
    expect(Object.keys(opts.env).sort()).to.deep.equal(['LC_ALL', 'PATH']);
    execute.rejects(new Error('EACCES'));
    expect(await checkDockerAccess(account, { execute })).to.equal(false);
  });
});
