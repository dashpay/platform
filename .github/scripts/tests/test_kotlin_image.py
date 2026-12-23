"""The Kotlin SDK jobs run in the published image, except when a PR changes it."""
import contextlib
import importlib.util
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[3]
spec = importlib.util.spec_from_file_location("kotlin_runner_image", ROOT / ".github/scripts/runner-image.py")
runner = importlib.util.module_from_spec(spec)
spec.loader.exec_module(runner)



class KotlinImageTests(unittest.TestCase):
    def setUp(self):
        self.enterContext(contextlib.chdir(ROOT))
        self.manifest = runner.read_manifest(runner.MANIFEST)
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)

    def image(self, event, files=()):
        event_path, output = Path(self.temp.name) / "event.json", Path(self.temp.name) / "output"
        event_path.write_text(json.dumps(event))
        output.write_text("")
        with patch.dict(os.environ, {"GITHUB_EVENT_PATH": str(event_path)}), \
                patch.object(runner, "api", return_value=[{"filename": name} for name in files]):
            runner.image(self.manifest, output)
        return output.read_text()

    def record(self, **changes):
        path = Path(self.temp.name) / "record.json"
        path.write_text(json.dumps({**json.loads(Path(runner.IMAGE_RECORD).read_text()), **changes}))
        return path

    def test_should_record_an_image_for_the_current_requirements(self):
        """A PR that changes the requirements must record its candidate image before it merges."""
        self.assertRegex(runner.published_image(self.manifest), r"@sha256:[0-9a-f]{64}$")

    def test_should_use_the_published_image_for_an_ordinary_change(self):
        published = f"image={runner.published_image(self.manifest)}\n"
        pull_request = {"pull_request": {"number": 1, "changed_files": 1}}
        self.assertEqual(self.image({}), published)
        self.assertEqual(self.image(pull_request, ["Cargo.lock"]), published)

    def test_should_leave_the_image_empty_when_the_pr_changes_it(self):
        pull_request = {"pull_request": {"number": 1, "changed_files": 1}}
        self.assertEqual(self.image(pull_request, [runner.MANIFEST]), "image=\n")

    def test_should_refuse_a_record_for_other_requirements(self):
        with self.assertRaisesRegex(ValueError, "record the image"):
            runner.published_image(self.manifest, self.record(manifest_sha256="0" * 64))

    def test_should_refuse_a_mutable_image(self):
        with self.assertRaisesRegex(ValueError, "immutable digest"):
            runner.published_image(self.manifest, self.record(image="dashpay/dash-selfhosted-image:latest"))


if __name__ == "__main__":
    unittest.main()
