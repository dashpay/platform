"""Exercise the installer job without Docker or network access."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[4]
SCRIPT = ROOT / "scripts/release/test_dashmate_installers.sh"
DISTROS = {"ubuntu:22.04", "ubuntu:24.04", "debian:12", "debian:13"}


class DashmateInstallerTest(unittest.TestCase):
    def run_installers(self, fail=""):
        with tempfile.TemporaryDirectory() as tmp:
            docker = Path(tmp, "docker")
            docker.write_text("""#!/bin/bash
set -eu
test "$1" = run
test "$2" = --rm
test "$3" = -v
test "$5" = -v
test "$4" = "$PWD:/source:ro"
test "$6" = "$(command -v node):/usr/local/bin/node:ro"
test "${8}" = bash
test "${9}" = /source/scripts/release/test_dashmate_deb.sh
touch "$TMPDIR/$7.ready"
for attempt in {1..400}; do
    ready=("$TMPDIR"/*.ready)
    if [ "${#ready[@]}" = 4 ]; then
        echo "$7 finished" >&2
        test "$7" != "$FAIL"
        exit 0
    fi
    sleep 0.01
done
exit 2
""")
            docker.chmod(0o755)
            env = dict(os.environ, PATH=f"{tmp}:{os.environ['PATH']}", TMPDIR=tmp, FAIL=fail)
            result = subprocess.run(
                ["bash", SCRIPT], cwd=ROOT, env=env, timeout=10,
                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
            )
            for distro in DISTROS:
                self.assertEqual(result.stdout.count(f"{distro} finished"), 1, result.stdout)
            self.assertEqual(result.stdout.count("::endgroup::"), len(DISTROS))
            return result

    def test_should_run_and_wait_for_all_four_distributions_in_parallel(self):
        result = self.run_installers()
        self.assertEqual(result.returncode, 0, result.stdout)

    def test_should_report_an_early_failure_and_still_show_all_results(self):
        result = self.run_installers(fail="ubuntu:22.04")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("::error::Dashmate Debian installer failed on ubuntu:22.04", result.stdout)
