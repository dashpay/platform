import enableSingleNodeQuorumsTaskFactory, { assertQuorumTypes } from '../../../../src/listr/tasks/setup/local/enableSingleNodeQuorumsTaskFactory.js';

describe('single-node quorum rounds', () => {
  function chain(profile = 'rotation', start = 912, change = () => {}) {
    const rotated = profile === 'rotation';
    const types = {
      100: 'llmq_test',
      104: 'llmq_test_instantsend',
      106: 'llmq_test_platform',
      ...(rotated && { 102: 'llmq_test_v17', 103: 'llmq_test_dip0024' }),
    };
    let height = start;
    const work = [];
    const tips = [];
    const wrap = (result) => ({ result });
    const hash = (h) => `hash-${h}`;
    const rpc = {
      getBlockCount: () => wrap(height),
      getBlockHash: (h) => wrap(hash(h)),
      callWithParams(method, [command, base, h], options) {
        if (method === 'quorum') {
          expect(options.signal).to.be.instanceOf(AbortSignal);
          return this.quorum(command);
        }
        expect(method).to.equal('protx');
        expect([command, base, h]).to.deep.equal(['diff', 1, height]);
        work.push(h);
        const result = { mnList: [{ proRegTxHash: 'mn', confirmedHash: '1'.repeat(64) }] };
        change(result, height, command);
        return wrap(result);
      },
      quorum(command, historical) {
        const h = historical ? 960 : Math.floor(height / 24) * 24;
        const entries = { llmq_test_v17: [], llmq_test_dip0024: [] };
        const session = [];
        const minableCommitments = [];
        Object.entries(types).forEach(([type, name]) => {
          const indices = type === '103' ? [1, 0] : [0];
          entries[name] = indices.map((quorumIndex) => {
            const creationHeight = h + quorumIndex;
            const quorumHash = hash(creationHeight);
            const status = { phase: 6, quorumHash, llmqType: Number(type) };
            session.push({ llmqType: name, quorumIndex, status });
            if (height - h === (type === '103' ? 11 : 9)) {
              minableCommitments.push({
                llmqType: Number(type), quorumHash, quorumIndex, signersCount: 1, validMembersCount: 1,
              });
            }
            return { [quorumHash]: { creationHeight, quorumIndex } };
          });
          if (type !== '103' && h >= 960) { entries[name].push({ old: { creationHeight: 936 } }); }
        });
        if (command === 'list') { return wrap(entries); }
        if (command === 'dkgstatus') { tips.push(height); }
        const result = command === 'listextended' ? entries : { session, minableCommitments };
        change(result, historical ?? height, command);
        return wrap(result);
      },
    };
    const service = { getRpcClient: () => rpc };
    const round = enableSingleNodeQuorumsTaskFactory(async (signer, count) => {
      expect(signer).to.equal(service);
      expect(count).to.be.above(0);
      height += count;
    });
    return {
      work,
      tips,
      run: async () => {
        await round(service, profile, start < 1000, 'mn', 0);
        return height;
      },
    };
  }

  it('should wait at both bases and mining windows, advancing past a late registration', async () => {
    const node = chain('rotation', 912, (result, tip) => {
      if (tip === 928) { Object.assign(result.mnList[0], { confirmedHash: '0'.repeat(64) }); }
    });
    expect(await node.run()).to.equal(1004);
    expect(node.work).to.deep.equal([928, 952, 976]);
    expect(node.tips).to.deep.equal([960, 961, 969, 971, 984, 985, 993, 995]);
  });

  it('should accept empty inactive types and skip rotation windows in legacy', async () => {
    const node = chain('legacy');
    expect(await node.run()).to.equal(978);
    expect(node.tips).to.deep.equal([936, 945, 960, 969]);
    expect(() => assertQuorumTypes({ llmq_test: ['hash'] }, 'legacy')).to.throw(/profile/);
  });

  for (const start of [1011, 1260]) {
    it(`should refresh from tip ${start} with an older active hash across missed cycles`, async () => {
      const node = chain('rotation', start);
      expect(await node.run()).to.equal(Math.ceil((start + 8) / 24) * 24 + 20);
    });
  }

  for (const [reason, alter, pattern] of [
    ['empty sessions', (r) => { r.session?.splice(0); }, /100.*0.*Finalize/],
    ['wrong numeric type', (r) => {
      if (r.minableCommitments?.length) { Object.assign(r.minableCommitments[0], { llmqType: '100' }); }
    }, /100.*0.*commitment/],
    ['old commitment', (r) => {
      if (r.minableCommitments?.length) { Object.assign(r.minableCommitments[0], { quorumHash: 'old' }); }
    }, /100.*0.*commitment/],
    ['missing rotated commitment', (r) => {
      const index = r.minableCommitments?.findIndex((c) => c.quorumIndex === 1);
      if (index >= 0) { r.minableCommitments.splice(index, 1); }
    }, /103.*1.*commitment/],
    ['stale session', (r) => { if (r.session) { Object.assign(r.session[0].status, { quorumHash: 'old' }); } }, /100.*0.*Finalize/],
    ['missing slot', (r) => { if (r.session) { Object.assign(r, { session: r.session.filter((s) => s.quorumIndex !== 1) }); } }, /103.*1.*Finalize/],
    ['null commitment', (r) => { if (r.minableCommitments?.length) { Object.assign(r.minableCommitments[0], { signersCount: 0 }); } }, /100.*0.*commitment/],
    ['empty members', (r) => { if (r.minableCommitments?.length) { Object.assign(r.minableCommitments[0], { validMembersCount: 0 }); } }, /100.*0.*commitment/],
    ['stale list', (r, h) => { if (h > 1000) { r.llmq_test?.shift(); } }, /100.*0.*listextended/],
    ['duplicate', (r, h) => { if (h > 1000 && r.llmq_test) { r.llmq_test.fill(r.llmq_test[0]); } }, /100.*0.*listextended/],
    ['swapped indices', (r, h) => {
      if (h > 1000 && r.llmq_test_dip0024) {
        Object.values(r.llmq_test_dip0024[0])[0].quorumIndex = 0;
        Object.values(r.llmq_test_dip0024[1])[0].quorumIndex = 1;
      }
    }, /103.*0.*listextended/],
  ]) {
    it(`should bound retries and diagnose ${reason}`, async () => {
      const node = chain('rotation', 1011, alter);
      await expect(node.run()).to.be.rejectedWith(pattern);
      expect(node.work).to.have.length(4);
    });
  }

  it('should form two Platform quorums before Drive reads the list at height 1000', async () => {
    const node = chain();
    expect(await node.run()).to.equal(980);
    expect(node.tips).to.deep.equal([936, 937, 945, 947, 960, 961, 969, 971]);
  });

  for (const profile of ['rotation', 'legacy']) {
    it(`should reject a sole historical Platform quorum after minting on ${profile}`, async () => {
      const node = chain(profile, 1508, (r, h) => {
        if (h === 1000) { r.llmq_test_platform.pop(); }
      });
      await expect(node.run()).to.be.rejectedWith(/1000/);
      expect(node.work).to.be.empty();
    });
  }

  it('should refuse to cross 1000 without a completed round', async () => {
    const node = chain('legacy', 953);
    await expect(node.run()).to.be.rejectedWith(/1000/);
    expect(node.work).to.be.empty();
  });

  it('should check the historical list even when current quorums exist', async () => {
    const node = chain('rotation', 1011, (r, h) => {
      if (h === 1000) { r.llmq_test_dip0024.pop(); }
    });
    await expect(node.run()).to.be.rejectedWith(/1000/);
    expect(node.work).to.be.empty();
  });
});
