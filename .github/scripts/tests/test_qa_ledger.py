import json
import subprocess
import tempfile
import unittest
from datetime import datetime, timedelta, timezone
from pathlib import Path


LEDGER = (
    Path(__file__).resolve().parents[3]
    / ".claude/skills/qa-fix-loop/scripts/ledger.mjs"
)
COMMIT = "0123456789abcdef0123456789abcdef01234567"


class QaLedgerTests(unittest.TestCase):
    def setUp(self):
        self.home = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.file = self.home / "ledger.json"
        self.run_ledger(
            "init", "--repo", "dashpay/platform", "--base", "dev", "--network", "testnet"
        )

    def run_ledger(self, *args, expected_error=None):
        before = self.file.read_bytes() if expected_error is not None else None
        result = subprocess.run(
            ["node", str(LEDGER), "--home", str(self.home), *args],
            capture_output=True,
            text=True,
            check=False,
        )
        if expected_error is None:
            self.assertEqual(result.returncode, 0, result.stderr)
        else:
            self.assertEqual(result.returncode, 2, result.stderr)
            self.assertIn(expected_error, result.stderr)
            self.assertEqual(self.file.read_bytes(), before)
        return result.stdout.splitlines()

    def start(self, pass_id, app="swift", *options):
        self.run_ledger(
            "pass-start", "--id", pass_id, "--app", app, "--commit", COMMIT, *options
        )

    def set_phase(self, pass_id, phase, *updates):
        self.run_ledger("pass-set", pass_id, f"phase={phase}", *updates)

    def assert_due(self, passes, *, done):
        due = self.run_ledger("next")
        pass_lines = [line for line in due if line.startswith("PASS ")]
        self.assertEqual(len(pass_lines), len(passes), due)
        for pass_id, phase in passes.items():
            self.assertTrue(
                any(line.startswith(f"PASS {pass_id}: {phase}") for line in pass_lines),
                due,
            )
        self.assertEqual(any(line.startswith("DONE:") for line in due), done, due)

    def settle_defect(self):
        self.run_ledger(
            "add", "--id", "old-defect", "--title", "Old defect",
            "--state", "closed", "--reason", "duplicate",
        )

    def test_ledger_without_passes_preserves_completion_rules(self):
        self.assert_due({}, done=False)
        self.settle_defect()
        self.assert_due({}, done=True)

    def test_running_pass_holds_done_on_resumed_settled_ledger(self):
        self.settle_defect()
        self.start("new-pass")
        self.set_phase("new-pass", "running", "agent=worker-ref")
        ledger = json.loads(self.file.read_text())
        self.assertEqual(ledger["passes"][0]["agent"], "worker-ref")
        started = datetime.now(timezone.utc) - timedelta(minutes=20)
        ledger["passes"][0]["startedAt"] = started.isoformat()
        self.file.write_text(json.dumps(ledger))
        self.assert_due({"new-pass": "running"}, done=False)

    def test_defect_free_first_pass_finishes_only_after_closure(self):
        self.start("first")
        self.assert_due({"first": "running"}, done=False)
        self.set_phase("first", "returned")
        self.assert_due({"first": "returned"}, done=False)
        self.set_phase("first", "closed")
        self.assert_due({}, done=True)

    def test_agents_returning_at_different_times_hold_done_until_both_close(self):
        self.start("swift-pass")
        self.start("kotlin-pass", "kotlin")
        self.set_phase("swift-pass", "returned")
        self.assert_due({"swift-pass": "returned", "kotlin-pass": "running"}, done=False)
        self.set_phase("kotlin-pass", "returned")
        self.set_phase("swift-pass", "closed")
        self.assert_due({"kotlin-pass": "returned"}, done=False)
        self.set_phase("kotlin-pass", "closed")
        self.assert_due({}, done=True)

    def test_failed_pass_can_close_while_another_pass_keeps_schedule(self):
        self.start("pass-a", "swift", "--session", "session-a")
        self.start("pass-b", "kotlin")
        self.set_phase("pass-a", "failed")
        self.assert_due({"pass-a": "failed", "pass-b": "running"}, done=False)
        self.set_phase("pass-a", "closed", "note=Abandonment confirmed")
        self.assert_due({"pass-b": "running"}, done=False)

    def test_unconfirmed_finish_leaves_pass_open(self):
        self.start("uncertain", "swift", "--session", "session-a")
        self.set_phase("uncertain", "returned", "note=Finish outcome unknown")
        self.assert_due({"uncertain": "returned"}, done=False)
        self.set_phase("uncertain", "closed", "note=Completion confirmed")
        self.assert_due({}, done=True)

    def test_closed_pass_does_not_bypass_open_defect(self):
        self.start("first")
        self.run_ledger("add", "--id", "new-defect", "--title", "New defect")
        self.set_phase("first", "returned")
        self.set_phase("first", "closed")
        self.assert_due({}, done=False)
        self.run_ledger("set", "new-defect", "state=closed", "reason=duplicate")
        self.assert_due({}, done=True)

    def test_running_pass_cannot_close_directly(self):
        self.start("active")
        self.run_ledger(
            "pass-set", "active", "phase=closed",
            expected_error="cannot move pass from running to closed",
        )

    def test_failed_and_closed_passes_cannot_return_to_running(self):
        for phase in ("failed", "closed"):
            with self.subTest(phase=phase):
                self.start(phase)
                self.set_phase(phase, "failed")
                if phase == "closed":
                    self.set_phase(phase, "closed")
                self.run_ledger(
                    "pass-set", phase, "phase=running",
                    expected_error=f"cannot move pass from {phase} to running",
                )

    def test_duplicate_pass_start_cannot_overwrite_existing_pass(self):
        self.start("existing", "swift", "--session", "session-a")
        self.run_ledger(
            "pass-start", "--id", "existing", "--app", "kotlin", "--commit", COMMIT,
            "--session", "session-b", expected_error='pass "existing" already exists',
        )

    def test_running_pass_accepts_replacement_session(self):
        self.start("active", "swift", "--session", "session-a")
        self.set_phase("active", "running", "session=session-b")
        passes = json.loads(self.file.read_text())["passes"]
        self.assertEqual(len(passes), 1)
        self.assertEqual(passes[0]["session"], "session-b")
        self.assert_due({"active": "running"}, done=False)
