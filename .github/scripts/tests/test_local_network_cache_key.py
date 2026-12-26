"""The two jobs that share the local network cache must name it alike, without git history."""
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[3]
USERS = (ROOT / ".github/actions/local-network/action.yaml", ROOT / ".github/workflows/tests-dashmate.yml")


class LocalNetworkCacheKeyTests(unittest.TestCase):
    def test_should_use_the_same_key_in_both_places(self):
        """tests-dashmate.yml restores what local-network saves."""
        keys, fingerprints = set(), set()
        for path in USERS:
            text = path.read_text()
            keys.update(re.findall(r"key: (local-network-volumes/.*)", text))
            fingerprints.update(re.findall(r"sha=(\$\([^\n]*\))\"", text))
        self.assertEqual(len(keys), 1)
        self.assertEqual(fingerprints, {"$(git rev-parse HEAD:packages/dashmate)"})


if __name__ == "__main__":
    unittest.main()
