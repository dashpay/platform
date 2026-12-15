"""Integration regressions; run with `yarn workspace @dashevo/dapi-grpc exec python3 -m unittest discover -s tests/codegen -v`."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

PACKAGE = Path(__file__).resolve().parents[2]


def snapshot(path):
    return {str(p.relative_to(path)): hashlib.sha256(p.read_bytes()).hexdigest()
            for p in path.rglob('*') if p.is_file()}


class DecoderShapeTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        spec = importlib.util.spec_from_file_location(
            'asset_lock_patcher', PACKAGE / 'scripts/patch-asset-lock-clients.py')
        cls.patcher = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(cls.patcher)

    def check(self, fields, body):
        types = self.patcher.schema_types({'nested': {'Sample': {'fields': fields}}})
        return self.patcher.check_decoder_fields(body, 'Sample', types)

    def test_should_reject_reader_operation_that_disagrees_with_schema(self):
        with self.assertRaisesRegex(ValueError, 'reader differs from schema'):
            self.check({'value': {'id': 7, 'type': 'uint32'}},
                       'case 7:\n message.value = reader.fixed32();\n break;\ndefault:')

    def test_should_reject_missing_or_unexpected_generated_fields(self):
        for field_id in (1, 8):
            with self.assertRaisesRegex(ValueError, 'decoder fields differ from schema'):
                self.check({'value': {'id': 7, 'type': 'uint32'}},
                           f'case {field_id}:\n message.value = reader.uint32();\n break;\ndefault:')

    def test_should_fail_closed_for_unsupported_repeated_fields(self):
        with self.assertRaisesRegex(ValueError, 'unsupported repeated/map decoder field'):
            self.check({'value': {'id': 7, 'type': 'uint32', 'rule': 'repeated'}},
                       'case 7:\n message.value.push(reader.uint32());\n break;\ndefault:')


class GenerationTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.toolchain = Path(subprocess.check_output(
            ['python3', str(PACKAGE / 'scripts/setup-codegen.py')], text=True).strip())

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix='client generation with spaces ')
        self.addCleanup(self.tmp.cleanup)
        self.package = Path(self.tmp.name) / 'dapi-grpc'
        shutil.copytree(PACKAGE, self.package, ignore=shutil.ignore_patterns('.clients-build.*'))

    def run_build(self, toolchain=None):
        env = dict(os.environ, DAPI_GRPC_TOOLCHAIN=str(toolchain or self.toolchain))
        return subprocess.run(['bash', str(self.package / 'scripts/build.sh')],
                              env=env, capture_output=True, text=True)

    def test_should_generate_all_languages_and_be_idempotent(self):
        manual = self.package / 'clients/core/v0/web/handwritten.txt'
        manual.write_text('preserve me')
        result = self.run_build()
        self.assertEqual(result.returncode, 0, result.stderr)
        clients = self.package / 'clients'
        for name in ('core/v0/java/org/dash/platform/dapi/v0/CoreGrpc.java',
                     'core/v0/objective-c/Core.pbrpc.h', 'core/v0/python/core_pb2_grpc.py',
                     'platform/v0/web/platform_pb_service.d.ts', 'drive/v0/nodejs/drive_pbjs.js'):
            self.assertTrue((clients / name).is_file(), name)
        first = snapshot(clients)
        result = self.run_build()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(snapshot(clients), first)
        self.assertEqual(manual.read_text(), 'preserve me')

    def test_should_derive_wire_checks_from_added_and_changed_schema_fields(self):
        schema = self.package / 'protos/platform/v0/platform.proto'
        source = schema.read_text()
        source = source.replace('uint32 quorum_type = 6;',
                                'uint32 quorum_type = 6;\n  fixed32 extra_wire_field = 7;')
        source = source.replace('uint32 epoch = 3;', 'fixed32 epoch = 3;')
        schema.write_text(source)
        result = self.run_build()
        self.assertEqual(result.returncode, 0, result.stderr)
        for service in ('platform', 'drive'):
            source = (self.package / f'clients/{service}/v0/nodejs/{service}_pbjs.js').read_text()
            for message, field in (('Proof', 7), ('ResponseMetadata', 3)):
                start = source.index(f'{message}.decode = function decode(')
                end = source.index('return message;', start)
                self.assertRegex(source[start:end],
                                 rf'case {field}:\n\s+if \(\(tag & 7\) !== 5\)')
                self.assertIn('reader.fixed32()', source[start:end])

    def test_should_preserve_clients_when_a_patch_no_longer_matches_the_schema(self):
        schema = self.package / 'protos/platform/v0/platform.proto'
        source = schema.read_text()
        old = 'optional uint64 remaining_credits = 2'
        self.assertEqual(source.count(old), 1)
        schema.write_text(source.replace(old, 'optional uint64 renamed_credits = 2'))
        before = snapshot(self.package / 'clients')
        result = self.run_build()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('expected one generated occurrence', result.stderr)
        self.assertEqual(snapshot(self.package / 'clients'), before)
        self.assertEqual(list(self.package.glob('.clients-build.*')), [])

    def test_should_preserve_clients_when_a_late_generator_fails(self):
        broken = Path(self.tmp.name) / 'broken-toolchain'
        (broken / 'bin').mkdir(parents=True)
        shutil.copy2(self.toolchain / 'lock.json', broken / 'lock.json')
        for binary in (self.toolchain / 'bin').iterdir():
            if binary.name != 'grpc_python_plugin':
                (broken / 'bin' / binary.name).symlink_to(binary)
        (broken / 'include').symlink_to(self.toolchain / 'include', target_is_directory=True)
        plugin = broken / 'bin/grpc_python_plugin'
        plugin.write_text('#!/bin/sh\nexit 23\n')
        plugin.chmod(0o755)
        before = snapshot(self.package / 'clients')
        result = self.run_build(broken)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('Plugin failed', result.stderr)
        self.assertEqual(snapshot(self.package / 'clients'), before)
        self.assertEqual(list(self.package.glob('.clients-build.*')), [])

    def test_should_reject_mismatched_toolchain_before_touching_clients(self):
        broken = Path(self.tmp.name) / 'wrong-version'
        broken.mkdir()
        (broken / 'lock.json').write_text(json.dumps({'versions': {'protobuf': '32.0'}}))
        before = snapshot(self.package / 'clients')
        result = self.run_build(broken)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('versions differ', result.stderr)
        self.assertEqual(snapshot(self.package / 'clients'), before)
