import childProcess, { execFileSync } from 'node:child_process';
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

  it('should use stat without following symlinks or rounding device and inode numbers', async function it() {
    const { spawn } = childProcess;
    const probe = this.sinon.stub(childProcess, 'spawn').callsFake((file, args, opts) => {
      const mode = args.at(-1).startsWith('/home/alice/') ? '41c0' : 'a1ff';
      const uid = args.at(-1).startsWith('/home/alice/') ? 1001 : 1002;
      return spawn('/bin/echo', [mode, String(uid), '123', '9007199254740993'], opts);
    });
    const homes = await discoverHomes({ ...options, lstat: undefined });
    expect(homes.map(({ name, id }) => [name, id])).to.deep.equal([['alice', '123:9007199254740993']]);
    const [file, args, opts] = probe.secondCall.args;
    expect(file).to.equal('/usr/bin/stat');
    expect(args).to.deep.equal(['--format=%f %u %d %i', '--', '/home/alice/.dashmate']);
    expect(Object.keys(opts.env).sort()).to.deep.equal(['LC_ALL', 'PATH']);
  });

  it('should let the parent exit after a stat timeout even if the child survives SIGKILL', () => {
    const module = new URL('../../../src/update/discoverHomes.js', import.meta.url).href;
    const output = execFileSync(process.execPath, ['--input-type=module', '--eval', `
      import childProcess from 'node:child_process';
      import discoverHomes from ${JSON.stringify(module)};
      const { spawn } = childProcess;
      const controller = new AbortController();
      childProcess.spawn = (file, args, options) => {
        const child = spawn(process.execPath, ['-e', 'setTimeout(() => {}, 10000)'], options);
        const kill = child.kill.bind(child);
        process.on('exit', () => kill('SIGKILL'));
        child.kill = (signal) => { console.log(signal); return true; };
        setTimeout(() => controller.abort(new Error('timeout')), 50);
        return child;
      };
      try {
        await discoverHomes({
          signal: controller.signal, registered: [], passwd: '', access: async () => true, socket: () => true,
        });
      } catch (error) {
        console.log(error.message);
      }
    `], { encoding: 'utf8', timeout: 5000 });
    expect(output.trim().split('\n')).to.deep.equal(['SIGKILL', 'timeout']);
  });

  [false, true].forEach((authorize) => {
    it(`should ${authorize ? 'end authorization at root' : 'find bob after silent root and alice'}`, async function it() {
      const clock = this.sinon.useFakeTimers();
      const lstat = this.sinon.stub().returns(new Promise(() => {}));
      lstat.withArgs('/home/bob/.dashmate').resolves(directory(1002));
      const result = discoverHomes({ ...options, lstat, authorize });
      await clock.tickAsync(10000);
      const homes = await result;
      expect(homes.filter((entry) => entry.silent).map(({ name }) => name))
        .to.deep.equal(authorize ? ['root'] : ['root', 'alice']);
      expect(lstat.callCount).to.equal(authorize ? 1 : 3);
      if (!authorize) {
        expect(homes[1].path).to.equal('/home/alice/.dashmate');
        expect(homes[1].error.message).to.equal('no answer within 5 s, its disk or network mount may be hung');
        expect(homes[2].id).to.equal('1:1002');
      }
    });
  });

  it('should report a silent home without crashing when stat has no free file descriptor', () => {
    const module = new URL('../../../src/update/discoverHomes.js', import.meta.url).href;
    const output = execFileSync('/bin/sh', ['-c', 'ulimit -n 128 && exec "$@"', 'sh', process.execPath,
      '--input-type=module', '--eval', `
      import fs from 'node:fs';
      import discoverHomes from ${JSON.stringify(module)};
      const descriptors = [];
      const [home] = await discoverHomes({
        registered: [], passwd: '', socket: () => true,
        // Linux may need a descriptor for account lookup before the stat probe.
        access: async () => {
          try {
            for (;;) { descriptors.push(fs.openSync('/dev/null', 'r')); }
          } catch (error) {
            if (error.code !== 'EMFILE') { throw error; }
          }
          return true;
        },
      });
      descriptors.forEach((fd) => fs.closeSync(fd));
      console.log(home?.silent, home?.error.code);
    `], { encoding: 'utf8', timeout: 5000 });
    expect(output.trim()).to.equal('true EMFILE');
  });

  it('should log a stat error but silently omit a missing home', async function it() {
    const notes = this.sinon.stub(process.stderr, 'write');
    const { spawn } = childProcess;
    this.sinon.stub(childProcess, 'spawn').callsFake((file, args, opts) => {
      const reason = args.at(-1).startsWith('/home/alice/') ? 'Stale file handle' : 'No such file or directory';
      return spawn('/bin/sh', ['-c', `echo "stat: cannot stat: ${reason}" >&2; exit 1`], opts);
    });
    expect(await discoverHomes({ ...options, lstat: undefined })).to.deep.equal([]);
    expect(notes.calledOnceWithExactly('Could not check Dashmate home for alice (/home/alice/.dashmate): Stale file handle\n')).to.equal(true);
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
