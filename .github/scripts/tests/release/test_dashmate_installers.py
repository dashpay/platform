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
    if [ "${#ready[@]}" = 4 ] && {
        [ "$7" != ubuntu:22.04 ] || grep -q 'debian:13 finished' "$TMPDIR/report"
    }; then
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
            report = Path(tmp, "report")
            with report.open("w") as log:
                result = subprocess.run(
                    ["bash", SCRIPT], cwd=ROOT, env=env, timeout=10,
                    stdout=log, stderr=subprocess.STDOUT,
                )
            output = report.read_text()
            for distro in DISTROS:
                self.assertEqual(output.count(f"{distro} finished"), 1, output)
            self.assertEqual(output.count("::endgroup::"), len(DISTROS))
            annotations = [line for line in output.splitlines() if line.startswith("::error::")]
            expected = [f"::error::Dashmate Debian installer failed on {fail}"] if fail else []
            self.assertEqual(annotations, expected, output)
            self.assertEqual(result.returncode, 1 if fail else 0, output)

    def test_should_run_and_wait_for_all_four_distributions_in_parallel(self):
        self.run_installers()

    def test_should_report_only_the_failed_distribution_and_still_show_all_results(self):
        for distro in ("ubuntu:22.04", "debian:13"):
            with self.subTest(distro=distro):
                self.run_installers(fail=distro)
