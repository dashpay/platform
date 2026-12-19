import fs from 'node:fs';
import { runAptVerify } from '../../packages/dashmate/src/update/release/aptHook.js';

// `dashmate apt-verify` for the Debian package test: the shipped verifier, with the fixture signers.
const signers = JSON.parse(fs.readFileSync(process.argv[2], 'utf8'));
process.exitCode = await runAptVerify(process.stdin, process.stderr, { signers });
