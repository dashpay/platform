import fs from 'node:fs';
import path from 'node:path';

// Only explicitly supplied archives participate in the install. apt can otherwise
// prefer an archive's copy of dashmate even when the operator names a local file.
function localInstallArgs(file, sources, dependencies = []) {
  return [
    'install', '--no-remove', '-y', '-o', 'DPkg::Lock::Timeout=120', '-o', 'Dpkg::Options::=--force-confold',
    '-o', `Dir::Etc::sourcelist=${path.join(sources, 'empty.list')}`, '-o', `Dir::Etc::sourceparts=${sources}`,
    ...dependencies.flatMap((dependency) => ['--with-source', dependency]), file,
  ];
}

export async function prepareLocalInstall(file, run) {
  const sources = fs.mkdtempSync(path.join(path.dirname(file), 'apt-sources-'));
  fs.writeFileSync(path.join(sources, 'empty.list'), '', { mode: 0o600, flag: 'wx' });
  const args = localInstallArgs(file, sources);
  try {
    await run('/usr/bin/apt-get', ['--simulate', ...args], { timeout: 120000 });
    return args;
  } catch (error) {
    // Resolve the dependencies declared by the verified package using the host's apt policy.
    // Downloading them separately keeps repository dashmate candidates out of the dpkg transaction.
    const relations = [];
    for (const field of ['Pre-Depends', 'Depends']) {
      const value = (await run('/usr/bin/dpkg-deb', ['--field', file, field])).trim();
      if (value) { relations.push(value); }
    }
    if (!relations.length) { throw error; }
    const archives = fs.mkdtempSync(path.join(path.dirname(file), 'dependencies-'));
    await run('/usr/bin/apt-get', [
      '--download-only', '--no-remove', '-y', '-o', `Dir::Cache::archives=${archives}`,
      '-o', 'DPkg::Lock::Timeout=120', 'satisfy', '--', ...relations,
    ], { timeout: 600000 });
    const dependencies = [];
    for (const entry of fs.readdirSync(archives, { withFileTypes: true })) {
      if (entry.isFile() && entry.name.endsWith('.deb')) {
        const dependency = path.join(archives, entry.name);
        const name = (await run('/usr/bin/dpkg-deb', ['--field', dependency, 'Package'])).trim();
        if (name === 'dashmate') { throw new Error('A dependency must not replace the verified dashmate package'); }
        dependencies.push(dependency);
      }
    }
    const withDependencies = localInstallArgs(file, sources, dependencies);
    await run('/usr/bin/apt-get', ['--simulate', ...withDependencies], { timeout: 120000 });
    return withDependencies;
  }
}
