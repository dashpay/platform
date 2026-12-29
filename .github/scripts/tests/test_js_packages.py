"""Keep the JS package lint and test jobs complete and runnable.

A package shares the Node-only test job only while its tests need neither a
browser nor Docker, no package sits in two groups, and every package the paths
filters know must map to a real workspace, or it would silently never be tested.
"""
import importlib.util
import json
import os
from pathlib import Path
import re
import tempfile
import unittest
from unittest import mock


ROOT = Path(__file__).resolve().parents[3]
FILTERS = ROOT / ".github/package-filters"
spec = importlib.util.spec_from_file_location("js_packages", ROOT / ".github/scripts/js-packages.py")
js = importlib.util.module_from_spec(spec)
spec.loader.exec_module(js)


def workspaces():
    """Map each JS workspace name to its parsed package.json."""
    found = {}
    for path in ROOT.glob("packages/*/package.json"):
        manifest = json.loads(path.read_text())
        found[manifest["name"]] = manifest
    return found


def expand(scripts, command, seen=()):
    """Return a yarn script's text with every script it runs through yarn."""
    text = scripts[command]
    nested = [
        expand(scripts, name, seen + (command,))
        for name in re.findall(r"yarn (?:run )?([\w:.-]+)", text)
        if name in scripts and name not in seen + (command,)
    ]
    return " ".join([text, *nested])


class JsPackagesTest(unittest.TestCase):
    def test_should_batch_only_packages_tested_without_a_browser_or_docker(self):
        manifests = workspaces()
        for package in dict(js.GROUPS)[js.NODE_ONLY]:
            with self.subTest(package=package):
                manifest = manifests[package]
                command = expand(manifest["scripts"], js.TEST_COMMANDS.get(package, "test"))
                self.assertNotIn("karma", command)
                self.assertNotIn("docker", command)
                dependencies = {**manifest.get("dependencies", {}), **manifest.get("devDependencies", {})}
                self.assertNotIn("dockerode", dependencies)
                self.assertNotIn("@dashevo/dp-services-ctl", dependencies)

    def test_should_map_every_filtered_package_to_a_workspace(self):
        known = js.packages_in_filter()
        self.assertIn("dash", known)
        self.assertIn("@dashevo/dapi", known)
        self.assertEqual(set(known), set(js.packages_in_filter(FILTERS / "js-packages-direct.yml")))
        manifests = workspaces()
        for package in known:
            with self.subTest(package=package):
                self.assertIn(package, manifests)
                command = js.TEST_COMMANDS.get(package, "test")
                self.assertIn(command, manifests[package]["scripts"])
                self.assertIn("lint", manifests[package]["scripts"])
        grouped = [package for _, members in js.GROUPS for package in members]
        self.assertEqual(len(grouped), len(set(grouped)))
        for package in (*grouped, *js.TEST_COMMANDS):
            self.assertIn(package, known)

    def test_should_group_docker_tests_separately_from_node_and_browser_tests(self):
        jobs = js.test_jobs([
            "@dashevo/dpns-contract",
            "@dashevo/dapi-grpc",
            "@dashevo/wasm-sdk",
            "dash",
            "@dashevo/dapi",
            "dashmate",
            "@dashevo/evo-sdk",
        ])
        self.assertEqual(
            jobs,
            [
                {
                    "name": "Docker packages",
                    "packages": [
                        {"package": "@dashevo/dapi", "command": "test"},
                        {"package": "dashmate", "command": "test:ci"},
                    ],
                },
                {
                    "name": js.NODE_ONLY,
                    "node_only": True,
                    "packages": [
                        {"package": "@dashevo/dpns-contract", "command": "test"},
                        {"package": "@dashevo/dapi-grpc", "command": "test"},
                    ],
                },
                {
                    "name": "Evo SDK packages",
                    "packages": [
                        {"package": "@dashevo/wasm-sdk", "command": "test"},
                        {"package": "@dashevo/evo-sdk", "command": "test"},
                    ],
                },
                {"name": "dash", "packages": [{"package": "dash", "command": "test"}]},
            ],
        )

    def test_should_remove_the_legacy_suite_from_the_package_plan(self):
        package = "@dashevo/platform-test-suite"
        self.assertNotIn(package, js.TEST_COMMANDS)
        for _, packages in js.GROUPS:
            self.assertNotIn(package, packages)
        for path in js.FILTER.parent.glob("js-packages*.yml"):
            self.assertNotIn(package, js.packages_in_filter(path))

    def test_should_name_a_job_with_one_package_after_it(self):
        jobs = js.test_jobs(["@dashevo/dash-spv"])
        self.assertEqual(
            jobs,
            [{
                "name": "@dashevo/dash-spv",
                "node_only": True,
                "packages": [{"package": "@dashevo/dash-spv", "command": "test"}],
            }],
        )
        self.assertEqual(js.test_jobs([]), [])

    def test_should_only_send_node_tests_to_the_light_pool_even_in_single_package_jobs(self):
        node_only = set(dict(js.GROUPS)[js.NODE_ONLY])
        self.assertTrue(node_only.isdisjoint({"@dashevo/dapi", "dashmate"}))
        for package in [*js.packages_in_filter(), "unknown"]:
            with self.subTest(package=package):
                job, = js.test_jobs([package])
                self.assertEqual(job.get("node_only", False), package in node_only)

    def test_should_test_every_pull_request_package_in_four_jobs(self):
        tested, _ = js.select("pr", True, True, [], [], js.packages_in_filter())
        jobs = js.test_jobs(tested)
        self.assertEqual(len(jobs), 4)
        self.assertEqual(sorted(item["package"] for job in jobs for item in job["packages"]), sorted(tested))

    def test_should_lint_only_tested_packages_that_changed_directly(self):
        self.assertEqual(
            js.select("pr", False, True, ["dash", "@dashevo/dapi"], ["@dashevo/dapi"], js.packages_in_filter()),
            (["dash", "@dashevo/dapi"], ["@dashevo/dapi"]),
        )

    def test_should_test_and_lint_every_package_in_the_daily_tier(self):
        known = js.packages_in_filter()
        self.assertEqual(js.select("daily", False, False, [], [], known), (known, known))

    def test_should_leave_a_rust_only_change_and_a_push_to_the_daily_tier(self):
        # A change to rs-dpp selects its JS dependents in the paths filters.
        known = js.packages_in_filter()
        self.assertEqual(js.select("pr", False, False, ["dash"], [], known), ([], []))
        self.assertEqual(js.select("push", False, True, ["dash"], ["dash"], known), ([], []))

    def test_should_build_only_what_the_tested_packages_use(self):
        self.assertEqual(js.build_filter(["dashmate", "@dashevo/evo-sdk"]), "+packages/@(dashmate|js-evo-sdk)")
        self.assertEqual(js.build_filter([]), "")
        self.assertTrue(js.build_filter(js.packages_in_filter()))

    def test_should_run_every_package_when_a_pull_request_changes_these_jobs(self):
        known = js.packages_in_filter()
        self.assertEqual(js.select("pr", True, False, [], [], known), (known, known))

    def test_should_write_the_plan_outputs(self):
        env = {
            "TIER": "pr",
            "JS_CHANGED": "true",
            "CHANGED": '["dashmate","@dashevo/dpns-contract"]',
            "CHANGED_DIRECT": '["@dashevo/dpns-contract"]',
            "WORKFLOWS_CHANGED": "false",
        }
        with tempfile.TemporaryDirectory() as directory, mock.patch.dict(os.environ, env), \
                mock.patch("builtins.print"):
            output = Path(directory) / "output"
            js.plan(output)
            values = dict(line.split("=", 1) for line in output.read_text().splitlines())
        self.assertEqual(json.loads(values["packages"]), ["dashmate", "@dashevo/dpns-contract"])
        self.assertEqual(values["build-filter"], "+packages/@(dashmate|dpns-contract)")
        self.assertEqual(json.loads(values["lint"]), [{"package": "@dashevo/dpns-contract", "command": "lint"}])
        self.assertEqual([job["name"] for job in json.loads(values["test-jobs"])], ["dashmate", "@dashevo/dpns-contract"])

    def test_should_run_every_package_and_fail_after_the_last(self):
        results = {"a": 0, "b": 3, "c": 0}
        calls = []

        def fake_run(argv, stdin):
            calls.append(argv)
            return mock.Mock(returncode=results[argv[2]])

        entries = [js.entry(package, "test") for package in results]
        with mock.patch.object(js.subprocess, "run", fake_run), mock.patch("builtins.print") as printed:
            self.assertEqual(js.run(entries), 1)
        self.assertEqual(calls, [["yarn", "workspace", package, "test"] for package in results])
        self.assertIn(mock.call("Failed:", "b"), printed.call_args_list)
        with mock.patch.object(js.subprocess, "run", fake_run), mock.patch("builtins.print"):
            self.assertEqual(js.run([js.entry("a", "lint")]), 0)
        with self.assertRaises(ValueError):
            js.run([])

    def test_should_run_only_selected_lints_and_node_tests_in_parallel(self):
        for command, packages in (
            ("lint", ["dash", "@dashevo/dapi"]),
            ("test", ["@dashevo/dpns-contract", "wasm-drive-verify"]),
        ):
            entries = [js.entry(package, command) for package in packages]
            with self.subTest(command=command), mock.patch.object(js.subprocess, "run") as run:
                run.return_value.returncode = 1
                self.assertEqual(js.run(entries), 1)
                run.assert_called_once_with([
                    "yarn", "workspaces", "foreach", "--all", "--parallel", "--jobs", "4", "-vv",
                    "--include", packages[0], "--include", packages[1], "run", command,
                ], stdin=js.subprocess.DEVNULL)

    def test_should_keep_browser_and_docker_test_commands_sequential(self):
        for job in js.test_jobs(js.packages_in_filter()):
            if job.get("node_only"):
                continue
            with self.subTest(job=job["name"]), mock.patch.object(js.subprocess, "run") as run, \
                    mock.patch("builtins.print"):
                run.return_value.returncode = 0
                self.assertEqual(js.run(job["packages"]), 0)
                self.assertEqual([call.args[0] for call in run.call_args_list], [
                    ["yarn", "workspace", item["package"], item["command"]] for item in job["packages"]
                ])

    def test_should_fail_if_foreach_would_skip_a_workspace_or_script(self):
        for package, command in (("missing", "lint"), ("dash", "missing")):
            with self.subTest(package=package), self.assertRaisesRegex(ValueError, "Missing workspace script"):
                js.run_parallel([package], command)


if __name__ == "__main__":
    unittest.main()
