"""Keep check-crypto-wrappers.py refusing a primitive that is not behind dashcore-crypto."""
import importlib.util
from pathlib import Path
import unittest
from unittest import mock


ROOT = Path(__file__).resolve().parents[3]
spec = importlib.util.spec_from_file_location(
    "check_crypto_wrappers", ROOT / ".github/scripts/check-crypto-wrappers.py"
)
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)


def metadata(edges):
    """Build `cargo metadata` output with a resolve graph of (dependent, dependency) edges."""
    names = sorted({name for edge in edges for name in edge})
    packages = [{"id": f"{name} 0.1.0", "name": name} for name in names]
    deps = {name: [] for name in names}
    for dependent, dependency in edges:
        deps[dependent].append({"pkg": f"{dependency} 0.1.0", "name": dependency})
    nodes = [{"id": f"{name} 0.1.0", "deps": deps[name]} for name in names]
    return {"packages": packages, "resolve": {"nodes": nodes}}


class CheckCryptoWrappersTest(unittest.TestCase):
    def setUp(self):
        patcher = mock.patch.object(check, "ALLOWED", {})
        patcher.start()
        self.addCleanup(patcher.stop)

    def test_should_accept_the_primitives_behind_dashcore_crypto(self):
        graph = metadata(
            [
                ("dpp", "dashcore-crypto"),
                ("dashcore-crypto", "ml-dsa"),
                ("dashcore-crypto", "slh-dsa"),
                ("dashcore-crypto", "ml-kem"),
                ("dashcore-crypto", "p384"),
            ]
        )
        self.assertEqual(check.violations(graph), [])

    def test_should_refuse_a_platform_crate_that_depends_on_a_primitive_directly(self):
        graph = metadata(
            [
                ("dpp", "dashcore-crypto"),
                ("dashcore-crypto", "ml-dsa"),
                ("dpp", "ml-dsa"),
                ("drive", "p384"),
            ]
        )
        self.assertEqual(check.violations(graph), [("dpp", "ml-dsa"), ("drive", "p384")])

    def test_should_refuse_a_third_party_crate_that_depends_on_a_primitive(self):
        graph = metadata([("dpp", "some-signing-crate"), ("some-signing-crate", "slh-dsa")])
        self.assertEqual(check.violations(graph), [("some-signing-crate", "slh-dsa")])

    def test_should_accept_an_allowed_pair_and_report_it_once_it_is_gone(self):
        graph = metadata([("dpp", "ml-kem")])
        with mock.patch.object(check, "ALLOWED", {("dpp", "ml-kem"): "reason"}):
            self.assertEqual(check.violations(graph), [])
            self.assertEqual(check.stale_allowances(graph), [])
            self.assertEqual(
                check.stale_allowances(metadata([("dpp", "dashcore-crypto")])),
                [("dpp", "ml-kem")],
            )

    def test_should_accept_crates_that_are_not_primitives(self):
        graph = metadata([("dpp", "sha2"), ("dpp", "hkdf"), ("dpp", "secp256k1")])
        self.assertEqual(check.violations(graph), [])

    def test_should_refuse_two_revisions_of_dashcore_crypto(self):
        graph = metadata([("dpp", "dashcore-crypto"), ("dashcore-crypto", "ml-dsa")])
        self.assertEqual(check.duplicated_wrappers(graph), [])
        second = {"id": "dashcore-crypto 0.2.0", "name": "dashcore-crypto"}
        graph["packages"].append(second)
        graph["resolve"]["nodes"].append({"id": second["id"], "deps": []})
        self.assertEqual(
            check.duplicated_wrappers(graph),
            ["dashcore-crypto 0.1.0", "dashcore-crypto 0.2.0"],
        )


if __name__ == "__main__":
    unittest.main()
