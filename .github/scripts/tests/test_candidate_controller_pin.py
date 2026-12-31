"""Keep the trusted candidate caller on one exact controller commit."""
from pathlib import Path
import re
import unittest


ROOT = Path(__file__).resolve().parents[3]


class CandidateControllerPinTests(unittest.TestCase):
    def test_should_bind_workflow_and_checkout_to_the_same_commit(self):
        """Both pins must name one full commit, never mutable or mixed refs."""
        workflow = (ROOT / ".github/workflows/runner-image-candidate.yml").read_text()
        workflow_refs = re.findall(
            r"^\s+uses: dashpay/dash-selfhosted-image/"
            r"\.github/workflows/platform-candidate\.yml@(\S+)\s*$",
            workflow, re.MULTILINE,
        )
        checkout_refs = re.findall(
            r"^\s+control_revision: (\S+)\s*$", workflow, re.MULTILINE,
        )
        self.assertEqual(len(workflow_refs), 1)
        self.assertRegex(workflow_refs[0], r"\A[0-9a-f]{40}\Z")
        self.assertEqual(checkout_refs, workflow_refs)
