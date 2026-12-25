import fs from 'node:fs';
import path from 'node:path';

export const POSIX_USERNAME = /^[a-zA-Z_][a-zA-Z0-9_.-]*\$?$/;

const TREES = ['/etc/systemd/system', '/run/systemd/system'];

function timerLinks(dir) {
  try {
    return fs.readdirSync(`${dir}/timers.target.wants`, { withFileTypes: true })
      .filter((entry) => entry.isSymbolicLink()).map((entry) => entry.name);
  } catch (error) {
    if (error.code !== 'ENOENT') { throw error; }
    return [];
  }
}

function masked(timer) {
  for (const dir of TREES) {
    const file = path.join(dir, timer);
    const stat = fs.lstatSync(file, { throwIfNoEntry: false });
    if (stat) {
      return stat.isSymbolicLink() ? fs.readlinkSync(file) === '/dev/null' : stat.size === 0;
    }
  }
  // systemd searches every instance path before falling back to the template.
  const template = timer.replace(/@.+(?=\.timer$)/, '@');
  return template !== timer && masked(template);
}

export function hostTimerEnabled() {
  const timer = 'dashmate-auto-update.timer';
  return !masked(timer) && TREES.some((dir) => timerLinks(dir).includes(timer));
}

export function enabledTimerUsers() {
  const users = new Set();
  for (const timer of TREES.flatMap(timerLinks)) {
    const match = /^dashmate-auto-update@(.+)\.timer$/.exec(timer);
    if (match && POSIX_USERNAME.test(match[1]) && !masked(timer)) { users.add(match[1]); }
  }
  return users;
}
