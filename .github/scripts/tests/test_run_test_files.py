"""The parallel runner must fail when any file does, and show its output."""
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "run-test-files.py"
TEST = "import unittest\nclass T(unittest.TestCase):\n    def test_should_{name}(self):\n        self.assertTrue({name})\n"


class RunTestFilesTests(unittest.TestCase):
    def run_files(self, files):
        with tempfile.TemporaryDirectory() as directory:
            for name, content in files.items():
                Path(directory, name).write_text(content)
            return subprocess.run([sys.executable, str(SCRIPT), directory], capture_output=True, text=True)

    def test_should_pass_when_every_file_passes(self):
        result = self.run_files({"test_a.py": TEST.format(name=True), "test_b.py": TEST.format(name=True)})
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("2 test files passed", result.stdout)

    def test_should_fail_and_name_a_file_that_fails_or_cannot_load(self):
        for broken in (TEST.format(name=False), "import missing_module_of_this_test\n"):
            with self.subTest(broken=broken):
                result = self.run_files({"test_a.py": TEST.format(name=True), "test_b.py": broken})
                self.assertEqual(result.returncode, 1)
                self.assertIn("::error::Failed: test_b.py", result.stdout)

    def test_should_fail_without_any_test_file(self):
        self.assertEqual(self.run_files({"other.py": ""}).returncode, 1)


if __name__ == "__main__":
    unittest.main()
