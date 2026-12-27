import fs from 'node:fs';
import path from 'node:path';
import { createHash } from 'node:crypto';

const repository = 'https://apt.services.dash.org/dashmate';
const shippedPreference = '12300f0468417d316409e8a4add7426054eacd4eb560b92a595923692b842b15';
const paragraphs = (text) => text.replace(/\r/g, '').replace(/^#.*\n?/gm, '').trim().split(/\n(?:[ \t]*\n)+/);

function pinsOtherArchive(fields) {
  const pins = [...fields.matchAll(/^Pin:[ \t]*(.+)$/gim)];
  if (pins.length !== 1) { return false; }
  const pin = pins[0][1].trim();
  if (/^release[ \t]+o=UbuntuESM(?:Apps|Infra)?$/i.test(pin)) { return true; }
  const origin = /^origin[ \t]+("?)([a-z0-9.-]+)\1$/i.exec(pin);
  if (!origin) { return false; }
  const host = origin[2].toLowerCase().replace(/\.$/, '');
  return host.split('.').every((label) => /^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$/.test(label))
    && host !== new URL(repository).hostname;
}

function targetsDashmate(text) {
  return paragraphs(text).filter(Boolean).some((paragraph) => {
    const fields = paragraph.replace(/\n[ \t]+/g, ' ');
    const patterns = /^Package:[ \t]*(.+)$/im.exec(fields)?.[1].trim().split(/\s+/);
    if (!patterns) { throw new Error('Cannot establish apt pin policy for fallback.'); }
    // General preferences confined to another archive cannot select a Dash package.
    if (patterns.every((pattern) => ['*', '*:any'].includes(pattern))
      && pinsOtherArchive(fields)) { return false; }
    return patterns.some((pattern) => {
      const name = pattern.replace(/^src:/i, '').replace(/:[^:]*$/, '').toLowerCase();
      // apt accepts POSIX regexes as well as shell patterns. Defer on regexes whose
      // interpretation depends on libc rather than treating them as literal names.
      return name.startsWith('/') || path.matchesGlob('dashmate', name);
    });
  });
}

async function checkPreferences(run, files) {
  const config = await run('/usr/bin/apt-config', ['shell', 'P', 'Dir::Etc::preferences/f', 'D', 'Dir::Etc::preferencesparts/d']);
  const paths = /^P='(\/[^'\n]+)'\nD='(\/[^'\n]+)'$/.exec(config.trim());
  if (!paths) { throw new Error('Cannot establish apt pin policy for fallback.'); }
  const [, main, parts] = paths;
  const names = files.readdirSync(parts).filter((name) => /^[\w:-]+(?:[\w.:-]*\.pref)?$/.test(name));
  const pathsToCheck = names.map((name) => path.join(parts, name));
  if (files.existsSync(main)) { pathsToCheck.push(main); }
  for (const file of pathsToCheck) {
    const content = files.readFileSync(file);
    if (file === '/etc/apt/preferences.d/dashmate.pref'
      && createHash('sha256').update(content).digest('hex') === shippedPreference) { continue; }
    if (targetsDashmate(content.toString('utf8'))) {
      throw new Error('Custom apt pin policy prevents GitHub fallback.');
    }
  }
}

export async function assertFallbackAllowed(run, files = fs) {
  try {
    await checkPreferences(run, files);
  } catch (error) {
    throw Object.assign(error, { outcome: 'deferred' });
  }
}

// Ask apt which package indexes are enabled even when their Release files are stale or missing.
// Copy only the selected Dash entries so refresh preserves the operator's keyring and options.
export async function dashSources(run, directory, arch) {
  const targets = await run('/usr/bin/apt-get', [
    'indextargets', '--no-release-info', '--format', '$(REPO_URI)|$(RELEASE)|$(SOURCESENTRY)',
    'Identifier: Packages', `Architecture: ${arch}`, 'Component: main',
  ]);
  const entries = new Map();
  const suites = new Set();
  for (const row of targets.trim().split('\n')) {
    const [uri, suite, entry] = row.split('|');
    if (uri !== `${repository}/` || !['stable', 'testing', 'dev'].includes(suite)) { continue; }
    if (!entries.has(entry)) { entries.set(entry, new Set()); }
    entries.get(entry).add(suite);
    suites.add(suite);
  }
  if (!suites.size) { throw new Error('Cannot establish configured Dash apt source'); }
  const parts = fs.mkdtempSync(path.join(directory, 'dash-sources-'));
  let index = 0;
  for (const [entry, selected] of entries) {
    const match = /^(\/.*\.(sources|list)):(\d+)$/.exec(entry);
    if (!match) { throw new Error('Cannot locate configured Dash apt source'); }
    const [, file, extension, number] = match;
    const content = fs.readFileSync(file, 'utf8');
    let source;
    if (extension === 'sources') {
      source = paragraphs(content)[Number(number) - 1];
      const replace = (field, value, required) => {
        const pattern = new RegExp(`^${field}:[^\\n]*(?:\\n[ \\t][^\\n]*)*`, 'im');
        const line = source && pattern.exec(source)?.[0];
        if (!line || !required.every((item) => line.slice(field.length + 1).trim().split(/\s+/).includes(item))) {
          throw new Error('Configured Dash apt source changed during discovery');
        }
        source = source.replace(pattern, `${field}: ${value}`);
      };
      replace('Types', 'deb', ['deb']);
      const uris = /^URIs:[^\n]*(?:\n[ \t][^\n]*)*/im.exec(source)?.[0].slice(5).trim().split(/\s+/);
      const uri = uris?.find((item) => item.replace(/\/$/, '') === repository);
      if (!uri || /^Enabled:[ \t]*(?:no|false|0)[ \t]*$/im.test(source)) { throw new Error('Dash apt source changed during discovery'); }
      replace('URIs', uri, [uri]);
      replace('Suites', [...selected].join(' '), [...selected]);
    } else {
      source = content.split('\n')[Number(number) - 1];
      const line = /^\s*deb\s+(?:\[[^\]]+\]\s+)?(\S+)\s+(\S+)\s/.exec(source);
      if (line?.[1]?.replace(/\/$/, '') !== repository || !selected.has(line[2])) {
        throw new Error('Cannot read configured Dash apt source');
      }
    }
    fs.writeFileSync(path.join(parts, `dash-${index}.${extension}`), `${source}\n`, { flag: 'wx' });
    index += 1;
  }
  return { suites: [...suites], parts };
}
