"""The parallel runner must run every test once and fail when any of them does."""
import importlib.util
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

SCRIPT = Path(__file__).resolve().parents[1] / "run-tests-parallel.py"
spec = importlib.util.spec_from_file_location("run_tests_parallel", SCRIPT)
runner = importlib.util.module_from_spec(spec)
spec.loader.exec_module(runner)


def tests(*results):
    return "import unittest\nclass T(unittest.TestCase):\n" + "".join(
        f"    def test_{index}(self):\n        self.assertTrue({result})\n" for index, result in enumerate(results))


class RunTestsParallelTests(unittest.TestCase):
    def run_files(self, files, *arguments):
        with tempfile.TemporaryDirectory() as directory:
            for name, content in files.items():
                Path(directory, name).write_text(content)
            return subprocess.run([sys.executable, str(SCRIPT), directory, *arguments], capture_output=True, text=True)

    def test_should_run_every_test_of_every_file(self):
        result = self.run_files({"test_a.py": tests(*[True] * 7), "test_b.py": tests(True)})
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("Ran 8 of 8 tests", result.stdout)

    def test_should_run_a_test_alone_once_and_before_the_others(self):
        result = self.run_files({"test_a.py": tests(True, True, True)}, "--alone", "test_a.T.test_1")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("Ran 3 of 3 tests", result.stdout)
        self.assertEqual(result.stdout.count("test_1 (test_a.T.test_1)"), 1)
        self.assertLess(result.stdout.index("test_1 (test_a.T.test_1)"), result.stdout.index("Running 2 tests"))

    def test_should_fail_for_a_test_to_run_alone_that_does_not_exist(self):
        self.assertEqual(self.run_files({"test_a.py": tests(True)}, "--alone", "test_a.T.test_9").returncode, 1)

    def test_should_fail_when_one_test_fails(self):
        result = self.run_files({"test_a.py": tests(True, True, True, False), "test_b.py": tests(True)})
        self.assertEqual(result.returncode, 1)
        self.assertIn("::error::Failed: test_a.T.test_3", result.stdout)

    def test_should_fail_when_a_process_exits_successfully_before_its_tests_ran(self):
        early = "import os\nimport unittest\nclass T(unittest.TestCase):\n    def test_0(self):\n        os._exit(0)\n"
        result = self.run_files({"test_a.py": early, "test_b.py": tests(True)})
        self.assertEqual(result.returncode, 1)
        self.assertIn("::error::Failed: test_a.T.test_0", result.stdout)
        self.assertRegex(result.stdout, r"::group::failed in \d+s: test_a\.T\.test_0")
        self.assertIn("Ran 1 of 2 tests", result.stdout)

    def test_should_stop_and_name_a_batch_that_hangs(self):
        hangs = ("import time\nimport unittest\nclass T(unittest.TestCase):\n"
                 "    def test_0(self):\n        time.sleep(600)\n")
        result = self.run_files({"test_a.py": hangs, "test_b.py": tests(True)}, "--timeout", "0.5")
        self.assertEqual(result.returncode, 1)
        self.assertIn("Stopped after 0.5 seconds", result.stdout)
        self.assertIn("::error::Failed: test_a.T.test_0", result.stdout)

    def test_should_keep_output_written_before_a_timeout(self):
        expired = subprocess.TimeoutExpired("unittest", 15, output=b"got here\n")
        with patch.object(runner.subprocess, "run", side_effect=expired) as run:
            batch, code, count, output, _ = runner.run(["test_a.T.test_0"], ".", timeout=15)
        self.assertEqual(run.call_args.kwargs["timeout"], 15)
        self.assertEqual((batch, code, count), (["test_a.T.test_0"], 1, 0))
        self.assertIn("got here", output)
        self.assertIn("Stopped after 15 seconds", output)

    def test_should_report_a_process_that_does_not_start_as_a_failed_batch(self):
        with patch.object(runner.subprocess, "run", side_effect=BlockingIOError("no more processes")):
            batch, code, count, output, _ = runner.run(["test_a.T.test_0"], ".")
        self.assertEqual((batch, code, count), (["test_a.T.test_0"], 1, 0))
        self.assertIn("no more processes", output)

    def test_should_fail_for_a_file_that_does_not_load(self):
        result = self.run_files({"test_a.py": tests(True), "test_b.py": "import missing_module_of_this_test\n"})
        self.assertEqual(result.returncode, 1)
        self.assertIn("missing_module_of_this_test", result.stdout)

    def test_should_fail_without_any_test(self):
        self.assertEqual(self.run_files({"other.py": ""}).returncode, 1)


if __name__ == "__main__":
    unittest.main()
