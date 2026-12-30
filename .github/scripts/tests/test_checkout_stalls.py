"""A stalled fetch must end in time for actions/checkout to try again."""
from pathlib import Path
import re
import unittest

WORKFLOWS = Path(__file__).resolve().parents[3] / ".github/workflows"
# `env` of tests.yml does not reach the workflows it calls, so each sets its own.
GUARDED = ("tests", "tests-build-image", "tests-build-js", "tests-dashmate", "tests-packges-functional",
           "tests-platform-test-suite", "tests-single-node")


class CheckoutStallTests(unittest.TestCase):
    def test_should_limit_how_long_git_waits(self):
        for name in GUARDED:
            with self.subTest(workflow=name):
                header = (WORKFLOWS / f"{name}.yml").read_text().split("\njobs:\n", 1)[0]
                self.assertRegex(header, r'(?m)^env:\n  GIT_HTTP_LOW_SPEED_LIMIT: "1000"\n  GIT_HTTP_LOW_SPEED_TIME: "60"$')

    def test_should_fetch_one_commit_in_the_called_workflows(self):
        for name in GUARDED[1:]:
            with self.subTest(workflow=name):
                self.assertIsNone(re.search(r"fetch-depth: 0", (WORKFLOWS / f"{name}.yml").read_text()))


if __name__ == "__main__":
    unittest.main()
