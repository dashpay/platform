#!/usr/bin/env python3
"""Tests for freeze_schema_models.py.

Run from the repository root:

    python3 -m unittest discover -s packages/swift-sdk/scripts -p 'test_*.py'

These cover the generator as a generator: that `--check` is an exact byte
comparison of the committed frozen files against what `FREEZES` and the
repository history produce, and that the copy is not truncated by a brace
inside a string or a comment. Whether the freeze is COMPLETE is not a
question this script can answer; see `DashModelMigrationTests`.
"""

import os
import contextlib
import dataclasses
import hashlib
import json
import plistlib
import re
import sqlite3
from pathlib import Path
from unittest import mock
import shutil
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import freeze_schema_models as gen  # noqa: E402
import historical_schema_fixture as historical  # noqa: E402

ROOT = gen.repo_root()


class CheckTests(unittest.TestCase):
    """`--check` proves one thing: the committed files are the generator's output."""

    @classmethod
    def setUpClass(cls):
        cls.files = gen.render_all(ROOT)

    def setUp(self):
        # A scratch root holding a copy of the committed frozen files.
        self.scratch = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.scratch)
        shutil.copytree(
            os.path.join(ROOT, gen.OUT_DIR), os.path.join(self.scratch, gen.OUT_DIR)
        )
        target = os.path.join(self.scratch, gen.TEST_REGISTRY_FILE)
        os.makedirs(os.path.dirname(target), exist_ok=True)
        shutil.copyfile(os.path.join(ROOT, gen.TEST_REGISTRY_FILE), target)

    def test_should_find_the_committed_files_are_the_generators_output(self):
        self.assertEqual(len(gen.render_baseline(ROOT)), 71)
        self.assertIn(gen.TEST_REGISTRY_FILE, self.files)
        self.assertEqual(gen.check_problems(ROOT, self.files), [])

    def test_should_report_a_hand_edit_to_a_frozen_file(self):
        path = f"{gen.OUT_DIR}/DashSchemaV1+PersistentWallet.swift"
        with open(os.path.join(self.scratch, path), "a", encoding="utf-8") as f:
            f.write("// edited by hand\n")
        self.assertEqual(gen.check_problems(self.scratch, self.files), [f"differs:  {path}"])

    def test_should_report_a_missing_and_a_stale_file(self):
        missing = f"{gen.OUT_DIR}/DashSchemaV1+PersistentAssetLock.swift"
        stale = f"{gen.OUT_DIR}/DashSchemaV9+PersistentGhost.swift"
        os.rename(
            os.path.join(self.scratch, missing), os.path.join(self.scratch, stale)
        )
        self.assertEqual(
            gen.check_problems(self.scratch, self.files),
            [f"missing:  {missing}", f"stale:    {stale}"],
        )


class BlockEndTests(unittest.TestCase):
    """A brace that is not code must not end the copied block early."""

    def test_should_not_count_braces_in_strings_and_comments(self):
        lines = [
            "final class PersistentThing {",
            '    init() { let brace = "{"; _ = brace }',
            "    // a } in a comment",
            "    var late: Int",
            "}",
            "extension PersistentThing {}",
        ]
        self.assertEqual(gen.block_end(lines, 0), 4)

    def test_should_refuse_a_block_comment_rather_than_misread_it(self):
        lines = ["final class PersistentThing {", "    /* { */", "}"]
        with self.assertRaises(SystemExit):
            gen.block_end(lines, 0)


class StorageGraphTests(unittest.TestCase):
    def setUp(self):
        self.model_path = gen.MODELS_DIR + "/PersistentThing.swift"
        self.values_path = "packages/swift-sdk/Sources/SwiftDashSDK/Persistence/Types/Values.swift"
        self.inventory = {"format_version": 1, "models": {"PersistentThing": self.model_path}, "value_types": []}
        self.sources = {self.model_path: "@Model\npublic final class PersistentThing {\n var payload: Payload?\n}\n"}

    def include_values(self, names, source):
        self.inventory["value_types"] = [{"path": self.values_path, "names": names}]
        self.sources[self.values_path] = source

    def check(self):
        gen.validate_storage_graph(gen.validate_inventory(self.inventory), self.sources)

    def test_should_refuse_a_real_omitted_stored_codable_type(self):
        self.sources[self.values_path] = "public struct Payload: Codable {\n var value: String\n}\n"
        with self.assertRaisesRegex(SystemExit, "PersistentThing.payload: stored type Payload is absent"):
            self.check()
        self.include_values(["Payload"], self.sources[self.values_path])
        self.check()

    def test_should_follow_transitive_struct_fields_and_enum_payloads_through_containers(self):
        source = ("public struct Payload: Codable {\n var values: [String: Array<Optional<Event>>]\n}\n"
                  "public enum Event: Codable {\n case changed(detail: [String: Leaf?]), deleted\n}\n"
                  "public struct Leaf: Codable {\n var values: Swift.Set<Foundation.UUID>\n}\n")
        self.include_values(["Payload", "Event"], source)
        with self.assertRaisesRegex(SystemExit, "Event enum payload: stored type Leaf is absent"):
            self.check()
        self.inventory["value_types"][0]["names"].append("Leaf")
        self.check()
        self.sources[self.values_path] = source.replace("Swift.Set<Foundation.UUID>", "Dictionary<String, Missing>")
        with self.assertRaisesRegex(SystemExit, "Leaf.values: stored type Missing is absent"):
            self.check()

    def test_should_ignore_computed_static_and_transient_helpers_but_not_observed_storage(self):
        self.sources[self.model_path] = """@Model
public final class PersistentThing {
    @Transient var helper: LiveHelper?
    static var cache = LiveHelper()
    var computed: LiveHelper { LiveHelper() }
    var nextLine: LiveHelper
    { LiveHelper() }
    var stored: String = "var phantom: Missing { // }"
    // var omitted: Missing
    func helper(defaultValue: () -> LiveHelper = { LiveHelper() }) { }
}
"""
        self.check()
        self.sources[self.model_path] = self.sources[self.model_path].replace(
            'var stored: String = "var phantom: Missing { // }"',
            "var stored: Missing { didSet { print(stored) } }")
        with self.assertRaisesRegex(SystemExit, "PersistentThing.stored: stored type Missing is absent"):
            self.check()

    def test_should_fail_closed_for_unsupported_storage_forms(self):
        forms = {
            "var payload = Payload()": "inferred stored types",
            "var payload: External.Payload?": "not isolated",
            "typealias Alias = Payload\nvar payload: Alias": "aliases",
            "var payload: Alias": "stored type Alias is absent",
            "var payload: (String, Int)": "unsupported stored type",
            "var payload: Wrapper<String>": "stored type Wrapper is absent",
            "var a: String, b: Missing": "unsupported stored type",
            "#if DEBUG\nvar payload: String\n#endif": "conditional declarations",
            "@Attribute(.transformable(by: LiveTransformer.self)) var payload: Data": "transformable",
            "@MyStorage var payload: String": "unsupported property macro",
            "enum Swift { }\nvar payload: Swift.String": "shadows a stored type",
        }
        for declaration, error in forms.items():
            self.sources[self.model_path] = "@Model\npublic final class PersistentThing {\n" + declaration + "\n}\n"
            with self.subTest(declaration=declaration), self.assertRaisesRegex(SystemExit, error):
                self.check()

    def test_should_refuse_to_guess_unsupported_lexical_syntax(self):
        for declaration, error in (("var `payload`: String", "escaped identifiers"),
                                   ('var payload: String = #"raw"#', "raw/multiline"),
                                   ("/* hidden } */ var payload: Missing", "block comments")):
            self.sources[self.model_path] = "@Model\npublic final class PersistentThing {\n" + declaration + "\n}\n"
            with self.subTest(declaration=declaration), self.assertRaisesRegex(SystemExit, error):
                self.check()

    def test_should_check_the_current_inventory_and_detect_a_real_transitive_omission(self):
        inventory = gen.validate_inventory(json.loads(Path(ROOT, gen.INVENTORY_FILE).read_text()))
        sources = gen.inventory_sources(ROOT, inventory)
        gen.validate_storage_graph(inventory, sources)
        inventory["value_types"][0]["names"].remove("DistributionEvent")
        with self.assertRaisesRegex(SystemExit, "TokenPreProgrammedDistribution.distributionSchedule: stored type DistributionEvent is absent"):
            gen.validate_storage_graph(inventory, sources)

    def test_should_describe_only_what_the_current_models_store(self):
        inventory = gen.validate_inventory(json.loads(Path(ROOT, gen.INVENTORY_FILE).read_text()))
        shape = gen.shape_of(inventory, gen.inventory_sources(ROOT, inventory),
                             Path(ROOT, gen.CONTAINER_FILE).read_text())
        names = set(inventory["models"]) | {name for group in inventory["value_types"] for name in group["names"]}
        self.assertLessEqual(names, set(shape))
        self.assertEqual(len(shape["live schema"]), 1)
        live = re.search(r"DashSchemaV[0-9]+", shape["live schema"][0]).group()
        self.assertIn(live, shape)
        self.assertEqual(set(shape["live models"]), set(inventory["models"]))
        self.assertEqual(gen.shape_paths(inventory) - set(inventory["models"].values()),
                         {gen.INVENTORY_FILE, gen.CONTAINER_FILE, gen.TOKEN_TYPES_FILE})
        self.assertEqual(gen.shape_differences(shape, shape), [])

    def test_should_keep_string_defaults_and_drop_what_is_not_stored_from_the_shape(self):
        self.sources[self.model_path] = """@Model
public final class PersistentThing {
    #Unique<PersistentThing>([\\.id])
    @Attribute(.unique) public var id: String = "a // b" // trailing "comment"
    @Relationship(deleteRule: .cascade) var children: [PersistentThing] = []
    @Transient var helper: Int = 0
    static let limit = 3
    var computed: String { id }
    func act() { }
}
"""
        shape = gen.shape_of(gen.validate_inventory(self.inventory), self.sources, "")
        self.assertEqual(shape["PersistentThing"], [
            "# Unique < PersistentThing > ( [ \\ . id ] )",
            "@ Attribute ( . unique ) var id : String = \"a // b\"",
            "@ Model class PersistentThing",
            "@ Relationship ( deleteRule : . cascade ) var children : [ PersistentThing ] = [ ]",
        ])
        self.assertEqual(shape["live schema"], [])

    def test_should_reject_omitted_values_before_rendering_a_snapshot(self):
        schema = {"schema_version": "2.0.0", "model_checksum": "checksum", "entity_hashes": {"PersistentThing": "ab"}, "indexes": []}
        entry = {"platform_sha": "a" * 40, "namespace": "DashSchemaSnapshotV2", "schema": schema}
        def read(root, operation, object_path):
            self.assertEqual(operation, "show")
            path = object_path.split(":", 1)[1]
            return json.dumps(self.inventory) if path == gen.INVENTORY_FILE else self.sources[path]
        with mock.patch.object(gen, "git", side_effect=read):
            with self.assertRaisesRegex(SystemExit, "stored type Payload is absent"):
                gen.render_snapshot(ROOT, "2.0.0", entry)


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        self.root = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.root)
        registry = Path(self.root, gen.REGISTRY_FILE)
        registry.parent.mkdir(parents=True)
        registry.write_text(json.dumps({"format_version": 1, "schemas": {}, "releases": {"apple": {"build_id": "existing"}}}))
        self.fixture = Path(self.root, "capture.store")
        self.schema = {
            "schema_version": "2.0.0", "model_checksum": "checksum",
            "entity_hashes": {"PersistentThing": "abcd"}, "indexes": []}
        with contextlib.closing(sqlite3.connect(self.fixture)) as database, database:
            database.execute("CREATE TABLE Z_METADATA (Z_PLIST BLOB)")
            metadata = {"NSStoreModelVersionIdentifiers": ["2.0.0"], "NSStoreModelVersionChecksumKey": "checksum", "NSStoreModelVersionHashes": {"PersistentThing": bytes.fromhex("abcd")}}
            database.execute("INSERT INTO Z_METADATA VALUES (?)", (plistlib.dumps(metadata, fmt=plistlib.FMT_BINARY),))
        digest = hashlib.sha256(self.fixture.read_bytes()).hexdigest()
        self.manifest = {
            "format_version": 1, "platform_sha": "a" * 40, "schema": self.schema,
            "fixture_sha256": digest, "fixture_path": f"stores/{digest}.store"}
        self.inventory = {
            "format_version": 1,
            "models": {"PersistentThing": gen.MODELS_DIR + "/PersistentThing.swift"},
            "value_types": []}
        self.git_calls = []

        def git(root, *args):
            self.git_calls.append(args)
            if args[0] == "show" and args[1].split(":", 1)[1] == gen.INVENTORY_FILE:
                return json.dumps(self.inventory)
            if args[0] == "show" and args[1].split(":", 1)[1] == gen.MODELS_DIR + "/PersistentThing.swift":
                return "@Model\npublic final class PersistentThing {\n    var old: String = \"released\"\n}\n"
            raise AssertionError(f"unexpected historical read: {args}")

        self.addCleanup(mock.patch.stopall)
        mock.patch.object(gen, "git", side_effect=git).start()

    def historical_registry(self):
        path = "packages/swift-sdk/SwiftTests/SwiftDashSDKTests/Fixtures/SchemaStores/historical-v2.store"
        target = Path(self.root, path)
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(self.fixture.read_bytes())
        registry = gen.read_registry(self.root)
        registry["historical_schemas"] = {"2.0.0": {
            "schema": dict(self.schema), "fixture_path": path,
            "fixture_sha256": hashlib.sha256(target.read_bytes()).hexdigest(),
            "source_sha": gen.HISTORICAL_V2_SOURCE, "provenance": "reconstructed-model-match",
            "app_store_baseline": {
                "bundle_id": "org.dashfoundation.dash", "app_id": "1206647026", "app_version": "9.0.2",
                "release_id": "679060c3-2e64-49d6-b28e-baa307c817be"}}}
        Path(self.root, gen.REGISTRY_FILE).write_text(json.dumps(registry))
        return registry

    def test_should_validate_the_historical_app_store_baseline_the_ios_gate_reads(self):
        self.assertEqual(gen.validate_historical_schemas(self.root, self.historical_registry()).keys(), {"2.0.0"})
        mutations = {
            "missing": lambda entry: entry.pop("app_store_baseline"),
            "not an object": lambda entry: entry.__setitem__("app_store_baseline", "9.0.2"),
            "missing field": lambda entry: entry["app_store_baseline"].pop("release_id"),
            "extra field": lambda entry: entry["app_store_baseline"].__setitem__("build_number", "30"),
            "empty version": lambda entry: entry["app_store_baseline"].__setitem__("app_version", ""),
            "non-string app id": lambda entry: entry["app_store_baseline"].__setitem__("app_id", 1206647026),
            "malformed release id": lambda entry: entry["app_store_baseline"].__setitem__("release_id", "release-30"),
            "malformed bundle id": lambda entry: entry["app_store_baseline"].__setitem__("bundle_id", "dash"),
        }
        for name, mutate in mutations.items():
            registry = self.historical_registry()
            mutate(registry["historical_schemas"]["2.0.0"])
            with self.subTest(case=name), self.assertRaisesRegex(SystemExit, "App Store baseline"):
                gen.validate_historical_schemas(self.root, registry)

    def test_should_reserve_historical_v2_without_writing_snapshot(self):
        self.historical_registry()
        before = Path(self.root, gen.REGISTRY_FILE).read_bytes()
        with self.assertRaisesRegex(SystemExit, "Historical schema version is reserved"):
            gen.add_release(self.root, self.manifest, self.fixture)
        self.assertEqual(Path(self.root, gen.REGISTRY_FILE).read_bytes(), before)
        self.assertFalse(Path(self.root, gen.FIXTURE_DIR).exists())

    def test_should_reject_modified_historical_fixture(self):
        registry = self.historical_registry()
        Path(self.root, registry["historical_schemas"]["2.0.0"]["fixture_path"]).write_bytes(b"changed")
        with self.assertRaisesRegex(SystemExit, "immutable historical fixture"):
            gen.validate_historical_schemas(self.root, registry)

    def test_should_reject_changed_historical_schema_or_reconstruction_source(self):
        for field in ("source_sha", "schema"):
            registry = self.historical_registry()
            entry = registry["historical_schemas"]["2.0.0"]
            if field == "source_sha":
                entry[field] = "f" * 40
            else:
                entry[field]["model_checksum"] = "changed"
            with self.subTest(field=field), self.assertRaises(SystemExit):
                gen.validate_historical_schemas(self.root, registry)

    def test_should_copy_exact_captured_commit_and_preserve_release_metadata(self):
        registry = gen.add_release(self.root, self.manifest, self.fixture)
        entry = registry["schemas"]["2.0.0"]
        self.assertEqual(registry["releases"], {"apple": {"build_id": "existing"}})
        self.assertEqual(Path(self.root, entry["fixture_path"]).read_bytes(), self.fixture.read_bytes())
        rendered = gen.render_snapshot(self.root, "2.0.0", entry)
        self.assertIn('var old: String = "released"', rendered[f"{gen.OUT_DIR}/DashSchemaSnapshotV2+PersistentThing.swift"])
        self.assertIn("enum DashSchemaSnapshotV2", rendered[f"{gen.OUT_DIR}/DashSchemaSnapshotV2+Schema.swift"])
        self.assertTrue(all("a" * 40 + ":" in args[-1] for args in self.git_calls))

    def test_should_close_fixture_connection_after_success_or_validation_failure(self):
        for version in ("2.0.0", "3.0.0"):
            database = sqlite3.connect(self.fixture)
            schema = dict(self.schema, schema_version=version)
            with mock.patch.object(gen.sqlite3, "connect", return_value=database):
                if version == "2.0.0":
                    gen.validate_fixture_description(self.fixture, schema)
                else:
                    with self.assertRaisesRegex(SystemExit, "schema version does not match"):
                        gen.validate_fixture_description(self.fixture, schema)
            with self.assertRaises(sqlite3.ProgrammingError):
                database.execute("SELECT 1")

    def test_should_reuse_same_shape_even_when_a_later_build_has_different_bytes_and_sha(self):
        first = gen.add_release(self.root, self.manifest, self.fixture)
        with contextlib.closing(sqlite3.connect(self.fixture)) as database, database:
            database.execute("CREATE TABLE unimportant (value INTEGER)")
        digest = hashlib.sha256(self.fixture.read_bytes()).hexdigest()
        next_manifest = {**self.manifest, "platform_sha": "b" * 40,
                         "fixture_sha256": digest, "fixture_path": f"stores/{digest}.store"}
        self.assertEqual(gen.add_release(self.root, next_manifest, self.fixture), first)

    def test_should_reject_missing_value_types_before_admitting_new_or_same_shape_evidence(self):
        original_read = gen.git

        def omitted_value(root, *args):
            if args[0] == "show" and args[1].endswith("/PersistentThing.swift"):
                return "@Model\npublic final class PersistentThing {\n var payload: MissingCodable?\n}\n"
            return original_read(root, *args)

        for already_registered in (False, True):
            if already_registered:
                gen.add_release(self.root, self.manifest, self.fixture)
            before = Path(self.root, gen.REGISTRY_FILE).read_bytes()
            with self.subTest(already_registered=already_registered), mock.patch.object(gen, "git", side_effect=omitted_value):
                with self.assertRaisesRegex(SystemExit, "stored type MissingCodable is absent"):
                    gen.add_release(self.root, self.manifest, self.fixture)
            self.assertEqual(Path(self.root, gen.REGISTRY_FILE).read_bytes(), before)
            if not already_registered:
                self.assertFalse(Path(self.root, gen.FIXTURE_DIR).exists())

    def test_should_reject_changed_shape_under_published_version_including_indexes(self):
        gen.add_release(self.root, self.manifest, self.fixture)
        original = self.fixture.read_bytes()
        for field in ["model_checksum", "indexes"]:
            self.fixture.write_bytes(original)
            schema = dict(self.schema)
            with contextlib.closing(sqlite3.connect(self.fixture)) as database, database:
                if field == "model_checksum":
                    metadata = plistlib.loads(database.execute("SELECT Z_PLIST FROM Z_METADATA").fetchone()[0])
                    metadata["NSStoreModelVersionChecksumKey"] = "changed"
                    database.execute("UPDATE Z_METADATA SET Z_PLIST = ?", (plistlib.dumps(metadata),))
                    schema[field] = "changed"
                else:
                    database.execute("CREATE INDEX fixture_index ON Z_METADATA (Z_PLIST)")
                    schema[field] = ["Z_METADATA fixture_index: CREATE INDEX fixture_index ON Z_METADATA (Z_PLIST)"]
            digest = hashlib.sha256(self.fixture.read_bytes()).hexdigest()
            manifest = {**self.manifest, "schema": schema,
                        "fixture_sha256": digest, "fixture_path": f"stores/{digest}.store"}
            with self.subTest(field=field), self.assertRaisesRegex(SystemExit, "immutable shape"):
                gen.add_release(self.root, manifest, self.fixture)

    def test_should_reject_duplicate_checksum_under_another_version(self):
        gen.add_release(self.root, self.manifest, self.fixture)
        with contextlib.closing(sqlite3.connect(self.fixture)) as database, database:
            metadata = plistlib.loads(database.execute("SELECT Z_PLIST FROM Z_METADATA").fetchone()[0])
            metadata["NSStoreModelVersionIdentifiers"] = ["3.0.0"]
            database.execute("UPDATE Z_METADATA SET Z_PLIST = ?", (plistlib.dumps(metadata),))
        digest = hashlib.sha256(self.fixture.read_bytes()).hexdigest()
        manifest = {**self.manifest, "schema": {**self.schema, "schema_version": "3.0.0"},
                    "fixture_sha256": digest, "fixture_path": f"stores/{digest}.store"}
        with self.assertRaisesRegex(SystemExit, "reuse a published model checksum"):
            gen.add_release(self.root, manifest, self.fixture)

    def test_should_reject_mismatched_evidence_before_writing_registry(self):
        self.fixture.write_bytes(b"modified")
        with self.assertRaisesRegex(SystemExit, "fixture does not match"):
            gen.add_release(self.root, self.manifest, self.fixture)
        self.assertEqual(gen.read_registry(self.root)["schemas"], {})

    def test_should_reject_correct_digest_with_fabricated_schema_description(self):
        manifest = {**self.manifest, "schema": {**self.schema, "entity_hashes": {"PersistentThing": "beef"}}}
        with self.assertRaisesRegex(SystemExit, "does not match SQLite fixture metadata"):
            gen.add_release(self.root, manifest, self.fixture)
        self.assertEqual(gen.read_registry(self.root)["schemas"], {})

    def test_should_reject_an_incorrect_store_version(self):
        manifest = {**self.manifest, "schema": {**self.schema, "schema_version": "3.0.0"}}
        with self.assertRaisesRegex(SystemExit, "schema version does not match"):
            gen.add_release(self.root, manifest, self.fixture)

    def test_should_reject_inventory_that_omits_a_captured_entity(self):
        self.inventory["models"] = {}
        with self.assertRaisesRegex(SystemExit, "model membership"):
            gen.add_release(self.root, self.manifest, self.fixture)
        self.assertEqual(gen.read_registry(self.root)["schemas"], {})

    def test_should_never_accept_a_new_v1_snapshot(self):
        manifest = {**self.manifest, "schema": {**self.schema, "schema_version": "1.0.0"}}
        with self.assertRaisesRegex(SystemExit, "V1 must remain unchanged"):
            gen.add_release(self.root, manifest, self.fixture)

    def test_should_check_generated_registry_and_immutable_fixture(self):
        registry = gen.add_release(self.root, self.manifest, self.fixture)
        with mock.patch.object(gen, "render_baseline", return_value={}):
            files = gen.render_all(self.root)
            self.assertIn("DashSchemaSnapshotV2.self", files[gen.TEST_REGISTRY_FILE])
            Path(self.root, registry["schemas"]["2.0.0"]["fixture_path"]).write_bytes(b"edited")
            with self.assertRaisesRegex(SystemExit, "immutable release fixture"):
                gen.render_all(self.root)


class SlimSnapshotTests(unittest.TestCase):
    """A slim snapshot leaves members out without changing what a store holds."""

    SOURCE = """import SwiftData

@Model
public final class PersistentThing {
    #Index<PersistentThing>([\\.owner])

    @Attribute(.unique) public var id: String
    public var owner: String = "nobody" // a trailing comment
    @Relationship(deleteRule: .cascade, inverse: \\PersistentThing.parent)
    public var children: [PersistentThing] = []
    public var parent: PersistentThing?

    public var title: String { id.uppercased() }

    public init(id: String, owner: String) {
        self.id = Self.normalize(id)
        self.owner = makeOwner(owner)
    }

    public convenience init?(packed: String) {
        guard packed.isEmpty == false else { return nil }
        self.init(id: packed, owner: packed)
    }

    func makeOwner(_ owner: String) -> String {
        owner + PersistentThing.suffix
    }

    static let suffix = "!"

    static let unused = 3

    public func rename(to id: String) {
        self.id = id
    }
}

extension PersistentThing {
    static func normalize(_ input: String) -> String {
        fold(input)
    }

    static func fold(_ input: String) -> String {
        input.lowercased()
    }

    var summary: String {
        "\\(id) of \\(owner)"
    }

    @available(*, deprecated, message: \"\"\"
        A message with a `backtick`.
        \"\"\")
    static func legacy(_ other: PersistentThing) -> Bool { false }
}
"""

    @classmethod
    def setUpClass(cls):
        registry = gen.read_registry(ROOT)
        cls.full = gen.render_baseline(ROOT, slim=False)
        cls.slim = gen.render_baseline(ROOT, slim=True)
        for version, entry in registry["schemas"].items():
            cls.full.update(gen.render_snapshot(ROOT, version, entry, slim=False))
            cls.slim.update(gen.render_snapshot(ROOT, version, entry, slim=True))
        # The live models, as the next freeze will render them.
        inventory = gen.validate_inventory(json.loads(Path(ROOT, gen.INVENTORY_FILE).read_text()))
        sources = gen.inventory_sources(ROOT, inventory)
        cls.names = set(inventory["models"]) | {
            name for group in inventory["value_types"] for name in group["names"]}
        sibling = re.compile(r"(?<![\w.])(" + "|".join(sorted(cls.names)) + r")\b")
        freeze = gen.Freeze("DashSchemaSnapshotLive", "0" * 40, tuple(inventory["models"]))
        for name, path in inventory["models"].items():
            for files, slim in ((cls.full, False), (cls.slim, True)):
                files[f"{gen.OUT_DIR}/{freeze.schema}+{name}.swift"] = gen.render_model(
                    freeze, "0" * 10, sources[path], name, sibling, slim=slim, names=cls.names)

    def model_files(self):
        for path in sorted(self.full):
            namespace, name = os.path.basename(path)[:-len(".swift")].split("+")
            if name.startswith("Persistent"):
                yield path, namespace, name

    def frozen_class(self, text, namespace):
        """The class of a generated model file, as top-level lines."""
        lines = text.splitlines()
        start = lines.index(f"extension {namespace} {{")
        return [line[4:] for line in lines[start + 1:gen.block_end(lines, start)]]

    def stored(self, text, namespace, name):
        # Every name the six versions and the live graph freeze: a type that
        # is absent from one of them is not what this comparison is about.
        collected = []
        gen.validate_storage_declaration(
            self.frozen_class(text, namespace), name, self.known_names(), collected)
        return collected

    def known_names(self):
        names = set(self.names) | set(gen.TOKEN_VALUE_TYPES)
        return names | {name for _, _, name in self.model_files()}

    def render(self, source=None):
        body, helpers = gen.slim_model(source or self.SOURCE, "PersistentThing", {"PersistentThing"})
        return "\n".join(body), "\n".join(line for helper in helpers for line in helper)

    def test_should_keep_every_stored_declaration_when_members_are_dropped(self):
        namespaces = set()
        dropped = 0
        for path, namespace, name in self.model_files():
            with self.subTest(file=os.path.basename(path)):
                namespaces.add(namespace)
                full, slim = self.full[path], self.slim[path]
                declarations = self.stored(full, namespace, name)
                self.assertGreater(len(declarations), 1)
                self.assertEqual(self.stored(slim, namespace, name), declarations)
                # Nothing is rewritten: below the header comment, every slim
                # line is a line of the whole copy, in the same order.
                remaining = iter(full.splitlines())
                for line in slim.splitlines()[slim.splitlines().index(f"extension {namespace} {{"):]:
                    self.assertIn(line, remaining)
                dropped += len(full.splitlines()) - len(slim.splitlines())
        self.assertEqual(namespaces, {
            "DashSchemaV1", "DashSchemaV2", "DashSchemaSnapshotV3", "DashSchemaSnapshotV4",
            "DashSchemaSnapshotV5", "DashSchemaSnapshotV6", "DashSchemaSnapshotLive"})
        self.assertGreater(dropped, 10000)

    def test_should_keep_the_helpers_an_initializer_calls(self):
        body, helpers = self.render()
        # Called from an initializer, and what those call in turn.
        self.assertIn("func makeOwner(", body)
        self.assertIn('static let suffix = "!"', body)
        self.assertIn("static func normalize(", helpers)
        self.assertIn("static func fold(", helpers)
        for left_out in ("title", "rename", "unused", "summary", "legacy"):
            self.assertNotIn(left_out, body + helpers)
        for namespace in ("DashSchemaV1", "DashSchemaSnapshotV6", "DashSchemaSnapshotLive"):
            name = self.slim[f"{gen.OUT_DIR}/{namespace}+PersistentDPNSName.swift"]
            self.assertIn(f"\nextension {namespace}.PersistentDPNSName {{\n    static func normalize(", name)
            self.assertEqual(name.count("\nextension "), 2)
            txo = self.slim[f"{gen.OUT_DIR}/{namespace}+PersistentTxo.swift"]
            self.assertIn("        static func makeOutpoint(", txo)

    def test_should_keep_every_initializer_with_its_signature(self):
        body, _ = self.render()
        self.assertIn("    init(id: String, owner: String) {\n        self.id = Self.normalize(id)", body)
        self.assertIn("    convenience init?(packed: String) {\n        guard packed.isEmpty == false", body)
        signature = re.compile(r"^        (?:convenience )?init[?!]?\(.*$", re.M)
        found = 0
        for path, _, _ in self.model_files():
            with self.subTest(file=os.path.basename(path)):
                self.assertEqual(signature.findall(self.slim[path]), signature.findall(self.full[path]))
                found += len(signature.findall(self.slim[path]))
        self.assertGreater(found, 7 * 30)

    def test_should_leave_value_types_whole(self):
        others = [path for path in self.full if not os.path.basename(path).split("+")[1].startswith("Persistent")]
        self.assertEqual(len([path for path in others if path.endswith("+TokenTypes.swift")]), 6)
        self.assertEqual(len([path for path in others if path.endswith("+Schema.swift")]), 4)
        for path in others:
            with self.subTest(file=os.path.basename(path)):
                self.assertEqual(self.slim[path], self.full[path])

    def test_should_keep_the_source_layout_of_what_stays(self):
        body, helpers = self.render()
        self.assertEqual(body, """@Model
final class PersistentThing {
    #Index<PersistentThing>([\\.owner])

    @Attribute(.unique) var id: String
    var owner: String = "nobody" // a trailing comment
    @Relationship(deleteRule: .cascade, inverse: \\PersistentThing.parent)
    var children: [PersistentThing] = []
    var parent: PersistentThing?

    init(id: String, owner: String) {
        self.id = Self.normalize(id)
        self.owner = makeOwner(owner)
    }

    convenience init?(packed: String) {
        guard packed.isEmpty == false else { return nil }
        self.init(id: packed, owner: packed)
    }

    func makeOwner(_ owner: String) -> String {
        owner + PersistentThing.suffix
    }

    static let suffix = "!"
}""")
        self.assertEqual(helpers.count("\n"), 5)

    def refused(self, declaration, error, *, extension=""):
        source = ("@Model\npublic final class PersistentThing {\n    var id: String\n"
                  + declaration + "\n    init() { self.id = \"\" }\n}\n" + extension)
        with self.assertRaisesRegex(SystemExit, error):
            self.render(source)

    def test_should_refuse_a_transient_property(self):
        self.refused("    @Transient var cache: Int = 0", "PersistentThing.cache: a @Transient property")

    def test_should_refuse_a_property_observer(self):
        self.refused("    var count: Int = 0 { didSet { print(count) } }",
                     "PersistentThing.count: a property observer")
        self.refused("    var count: Int {\n        willSet { print(newValue) }\n    }",
                     "PersistentThing.count: a property observer")

    def test_should_refuse_a_nested_type_in_a_model(self):
        self.refused("    enum Kind { case one }", "PersistentThing.Kind: a nested type in a model")

    def test_should_refuse_an_initializer_in_an_extension(self):
        self.refused("", "PersistentThing.init: an initializer in an extension",
                     extension="extension PersistentThing {\n    convenience init(other: String) { self.init() }\n}\n")

    def test_should_refuse_a_conformance_it_would_drop(self):
        self.refused("", "a conformance in an extension",
                     extension="extension PersistentThing: Identifiable {\n}\n")
        with self.assertRaisesRegex(SystemExit, "a conformance on a model"):
            self.render("@Model\npublic final class PersistentThing: Hashable {\n    var id: String\n}\n")

    def test_should_refuse_a_slim_class_that_lost_a_stored_declaration(self):
        members = gen.class_members

        def misread(lines, owner):
            # A stored property taken for a computed one that nothing calls.
            return [dataclasses.replace(member, kind="computed") if member.name == "children" else member
                    for member in members(lines, owner)]

        with mock.patch.object(gen, "class_members", side_effect=misread):
            with self.assertRaisesRegex(SystemExit, "does not store what its source stores"):
                self.render()

    def test_should_render_the_legacy_fixture_graph_in_the_full_format(self):
        # Its manifest records digests of the whole-class text, and no file of
        # it is committed, so it stays whole whatever the snapshots hold.
        with mock.patch.object(gen, "SLIM_SNAPSHOTS", True):
            graph = historical.verify(ROOT)
            path = f"{gen.OUT_DIR}/DashSchemaSnapshotV1+PersistentDPNSName.swift"
            self.assertIn("exactly as schema DashSchemaSnapshotV1 registered it", graph[path])
            self.assertIn("var network: Network {", graph[path])
            # The same switch does reach the committed snapshots.
            slim = gen.render_baseline(ROOT)
            self.assertEqual(slim, {path: self.slim[path] for path in slim})
            self.assertNotEqual(slim, gen.render_baseline(ROOT, slim=False))


if __name__ == "__main__":
    unittest.main()
