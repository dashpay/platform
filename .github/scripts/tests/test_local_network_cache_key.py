"""The local network cache must be named without git history, which its jobs do not fetch."""
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[3]
USERS = (ROOT / ".github/actions/local-network/action.yaml", ROOT / ".github/workflows/tests-dashmate.yml")


class LocalNetworkCacheKeyTests(unittest.TestCase):
    def test_should_name_the_cache_after_the_content_of_dashmate(self):
        """In a shallow clone, `git log -- <path>` names the checked out commit, so nothing would ever match."""
        for path in USERS:
            with self.subTest(path=path.name):
                self.assertEqual(re.findall(r'echo "sha=(.*)" >>', path.read_text()), ["$(git rev-parse HEAD:packages/dashmate)"])


if __name__ == "__main__":
    unittest.main()
