"""Correct locked-generator edge cases for the asset-lock query before publishing.

Keep asset-lock-specific patches local to the new messages. Shared Proof and
ResponseMetadata decoder checks, and metadata projection, apply to every caller.
Every replacement checks the locked generator's shape and fails before build.sh
replaces clients/ if that shape changes. Wire regressions live in asset-lock.spec.js.
"""
import json
import re
import sys
from pathlib import Path


def replace_once(source, old, new):
    if source.count(old) != 1:
        raise ValueError(f'expected one generated occurrence of {old!r}')
    return source.replace(old, new, 1)


# Wire kinds are properties of protobuf scalar types, not of particular fields.
SCALAR_WIRE_TYPES = {
    **dict.fromkeys(('int32', 'uint32', 'sint32', 'int64', 'uint64', 'sint64', 'bool'), 0),
    **dict.fromkeys(('fixed64', 'sfixed64', 'double'), 1),
    **dict.fromkeys(('string', 'bytes'), 2),
    **dict.fromkeys(('fixed32', 'sfixed32', 'float'), 5),
}


def schema_types(descriptor):
    """Index protobufjs's schema descriptor, including nested messages and enums."""
    types = {}

    def visit(node, path):
        types[path] = node
        for name, child in node.get('nested', {}).items():
            visit(child, f'{path}.{name}' if path else name)

    visit(descriptor, '')
    return types


def resolve_type(types, scope, name):
    if name.startswith('.'):
        return name[1:], types[name[1:]]
    parts = scope.split('.')
    for size in range(len(parts), -1, -1):
        path = '.'.join(parts[:size] + [name])
        if path in types:
            return path, types[path]
    raise ValueError(f'unknown schema type {name} in {scope}')


def check_decoder_fields(block, name, types):
    """Match EVERY generated field and reader operation to the schema before patching."""
    paths = [path for path, node in types.items()
             if path.rsplit('.', 1)[-1] == name and 'fields' in node]
    if len(paths) != 1:
        raise ValueError(f'expected one schema message {name}')
    path = paths[0]
    fields = types[path]['fields']
    cases = re.findall(r'(?ms)^[ \t]*case (\d+):\n(.*?)(?=^[ \t]*(?:case \d+:|default:))', block)
    if sorted(int(number) for number, _ in cases) != sorted(f['id'] for f in fields.values()):
        raise ValueError(f'{name} decoder fields differ from schema')
    bodies = {int(number): body for number, body in cases}
    wire_types = {}
    for field_name, field in fields.items():
        if field.get('rule') == 'repeated' or 'keyType' in field:
            raise ValueError(f'unsupported repeated/map decoder field {name}.{field_name}')
        kind = field['type']
        target = re.escape(f'message.{field_name}')
        if kind in SCALAR_WIRE_TYPES:
            wire_type = SCALAR_WIRE_TYPES[kind]
            operation = rf'reader\.{kind}\(\)'
        else:
            type_path, definition = resolve_type(types, path, kind)
            if 'values' in definition:
                wire_type, operation = 0, r'reader\.int32\(\)'
            else:
                wire_type = 2
                operation = (re.escape(f'$root.{type_path}')
                             + rf'\.decode\(reader, reader\.uint32\(\)(?:, {target})?\)')
        # Oneof selection may clear a sibling before reading this field.
        body = re.sub(r'delete message\.\w+;\s*', '', bodies[field['id']])
        if not re.fullmatch(rf'\s*{target} = {operation};\s*break;\s*', body):
            raise ValueError(f'{name}.{field_name} reader differs from schema')
        wire_types[field['id']] = wire_type
    return wire_types


def merge_decoder(source, name, types):
    """Allow asset-lock callers to decode repeated submessages into an existing one."""
    pattern = rf'\b{name}\.decode = function decode\(reader, length\) \{{.*?\n[ \t]*\}};'
    matches = list(re.finditer(pattern, source, re.DOTALL))
    if len(matches) != 1:
        raise ValueError(f'expected one {name} decoder')
    match = matches[0]
    block = replace_once(match.group(), 'function decode(reader, length)',
                         'function decode(reader, length, message)')
    pattern = r'(?m)^([ \t]*)var end = (.*), message = new (.*)\(\);$'
    block, count = re.subn(pattern, r'\1var end = \2;\n\1message = message || new \3();', block)
    if count != 1:
        raise ValueError(f'expected one {name} decoder initialization')
    # The generated switch dispatches on field number alone. Check known-field
    # wire types before a bounded read can mistake (for example) bytes for bool.
    for field, wire_type in check_decoder_fields(block, name, types).items():
        block, count = re.subn(
            rf'(?m)^([ \t]*)case {field}:$',
            rf'\1case {field}:\n\1    if ((tag & 7) !== {wire_type})\n'
            rf'\1        throw Error("invalid wire type for {name} field {field}");', block)
        if count != 1:
            raise ValueError(f'expected one {name} field {field} decode branch')
    # Every decoder, including shared proof/metadata decoders, is bounded by its
    # caller's message, not merely the transport buffer. Restore the reader limit
    # even on failure so nested decoders and sequential messages compose safely.
    indent = re.search(r'(?m)^([ \t]*)message = message \|\| new ', block).group(1)
    body_start = block.index(indent + 'message = message || new ')
    body_end = block.rindex('\n')
    body = block[body_start:body_end]
    # BufferReader.string can clamp a too-long string instead of throwing. Check
    # every length-delimited field (including unknown ones) before its reader runs.
    tag_read = indent + '    var tag = reader.uint32();'
    bounds_check = [
        '    if ((tag & 7) === 2) {',
        '        var fieldStart = reader.pos;',
        '        var fieldLength = reader.uint32();',
        '        if (reader.pos > end || fieldLength > end - reader.pos)',
        '            throw RangeError("field exceeds message length");',
        '        reader.pos = fieldStart;',
        '    }',
    ]
    body = replace_once(body, tag_read, tag_read + '\n'
                        + '\n'.join(indent + line for line in bounds_check))
    body = replace_once(
        body, indent + 'return message;',
        indent + 'if (reader.pos !== end)\n'
        + indent + '    throw RangeError("read exceeds message length");\n'
        + indent + 'return message;')
    guard = [
        'if (!Number.isSafeInteger(end) || end < reader.pos || end > reader.len)',
        '    throw RangeError("invalid message length");',
        'var previousLength = reader.len;',
        'reader.len = end;',
        'try {',
    ]
    cleanup = ['} finally {', '    reader.len = previousLength;', '}']
    block = (block[:body_start]
             + '\n'.join(indent + line for line in guard) + '\n'
             + '\n'.join('    ' + line for line in body.splitlines()) + '\n'
             + '\n'.join(indent + line for line in cleanup) + block[body_end:])
    return source[:match.start()] + block + source[match.end():]


def patch_shared_pbjs_dictionaries(source, type_name, next_type_name):
    start = source.index(type_name)
    end = next_type_name if isinstance(next_type_name, int) else source.index(next_type_name, start)
    block = source[start:end]
    block = block.replace('message.hasOwnProperty(', 'Object.prototype.hasOwnProperty.call(message, ')
    return source[:start] + block + source[end:]


def patch_pbjs(source, types):
    # protobufjs 6.10's short uint64 path returns after its final bounded byte
    # without checking that the continuation bit is clear. Validate the complete
    # varint against the current enclosing decoder before delegating to it; this
    # applies to shared metadata and every uint64 field in both published copies.
    helper = '''\nfunction readBoundedUint64(reader) {\n    var pos = reader.pos;\n    for (var count = 0; count < 10; ++count) {\n        if (pos >= reader.len)\n            throw RangeError("unterminated uint64");\n        var byte = reader.buf[pos++];\n        if (byte < 128) {\n            if (count === 9 && byte > 1)\n                throw Error("invalid uint64 encoding");\n            return reader.uint64();\n        }\n    }\n    throw Error("invalid uint64 encoding");\n}\n'''
    marker = 'var $Reader = $protobuf.Reader, $Writer = $protobuf.Writer, $util = $protobuf.util;'
    source = replace_once(source, marker, marker + helper)
    start = source.index('v0.GetAssetLockOutpointInfoRequest = (function() {')
    end = source.index('return GetAssetLockOutpointInfoResponse;', start)
    block = source[start:end]
    block = block.replace('message.hasOwnProperty(', 'Object.prototype.hasOwnProperty.call(message, ')
    block = block.replace('Object.hasOwnProperty.call(', 'Object.prototype.hasOwnProperty.call(')
    block = replace_once(
        block, '(message.remainingCredits = $util.Long.fromValue(object.remainingCredits)).unsigned = true;',
        'message.remainingCredits = $util.Long.fromValue(object.remainingCredits, true);')
    block = replace_once(
        block,
        'if (!$util.isInteger(message.remainingCredits) && !(message.remainingCredits && '
        '$util.isInteger(message.remainingCredits.low) && $util.isInteger(message.remainingCredits.high)))',
        'if (!($util.isInteger(message.remainingCredits) && message.remainingCredits >= 0 '
        '&& message.remainingCredits < 18446744073709551616) && !(message.remainingCredits '
        '&& $util.isInteger(message.remainingCredits.low) && message.remainingCredits.low >= -2147483648 '
        '&& message.remainingCredits.low <= 4294967295 && $util.isInteger(message.remainingCredits.high) '
        '&& message.remainingCredits.high >= -2147483648 && message.remainingCredits.high <= 4294967295))')
    # Proto3 enum values are open, but their representation is still int32.
    block, count = re.subn(
        r'switch \(message.status\) \{\n[ \t]*default:\n[ \t]*return "status: enum value expected";'
        r'\n[ \t]*case 0:\n[ \t]*case 1:\n[ \t]*case 2:\n[ \t]*case 3:'
        r'\n[ \t]*break;\n[ \t]*\}',
        'if (!$util.isInteger(message.status) || message.status < -2147483648 '
        '|| message.status > 2147483647)\n'
        '                                        return "status: enum value expected";', block)
    if count != 1:
        raise ValueError('expected one status verifier switch')
    for field in ('remainingCredits', 'assetLockOutpointInfo', 'proof'):
        block = replace_once(
            block, f'if (object.{field} != null)',
            f'if (object.{field} != null && Object.prototype.hasOwnProperty.call(object, "{field}"))')
    # Number.toString uses the shortest round-trippable decimal, not always the
    # exact integer (2**63 is printed as 9223372036854776000). Word pairs need a
    # real unsigned Long, not Long.prototype methods applied to a plain object.
    block = replace_once(block, 'String(message.remainingCredits)',
                         'BigInt(message.remainingCredits).toString()')
    block = replace_once(block, '$util.Long.prototype.toString.call(message.remainingCredits)',
                         'new $util.Long(message.remainingCredits.low, message.remainingCredits.high, true).toString()')
    # Defaults must not manufacture presence for this proto3 optional field.
    block, count = re.subn(
        r'(?m)^[ \t]*if \(\$util.Long\) \{\n[ \t]*var long = new \$util.Long\(0, 0, true\);\n'
        r'[ \t]*object.remainingCredits = .*;\n[ \t]*\} else\n[ \t]*object.remainingCredits = .*;\n',
        '', block)
    if count != 1:
        raise ValueError('expected one remainingCredits defaults block')
    block, count = re.subn(
        r'(?m)^([ \t]*)switch \(object.status\) \{',
        lambda m: (m.group() + '\n' + m[1] + 'default:\n' + m[1]
                   + '    if (typeof object.status === "number")\n' + m[1]
                   + '        message.status = object.status;\n' + m[1] + '    break;'), block)
    if count != 1:
        raise ValueError('expected one status conversion switch')
    enum = '$root.org.dash.platform.dapi.v0.GetAssetLockOutpointInfoResponse.Status[message.status]'
    block = replace_once(block, f'options.enums === String ? {enum} : message.status;',
                         f'options.enums === String && {enum} !== undefined ? {enum} : message.status;')
    for field, sibling in (('assetLockOutpointInfo', 'proof'), ('proof', 'assetLockOutpointInfo')):
        # Clear only when a different member is read, not when metadata is read.
        block, count = re.subn(
            rf'(?m)^([ \t]*)(message\.{field} = .*\.decode\(reader, reader\.uint32\(\)\);)$',
            rf'\1delete message.{sibling};\n\1\2', block)
        if count != 1:
            raise ValueError(f'expected one {field} decode branch')
    for field in ('v0', 'assetLockOutpointInfo', 'proof', 'metadata'):
        block, count = re.subn(
            rf'(message\.{field} = .*\.decode\(reader, reader.uint32\(\))\);',
            rf'\1, message.{field});', block)
        expected = 2 if field == 'v0' else 1
        if count != expected:
            raise ValueError(f'expected {expected} {field} submessage decodes')
    source = source[:start] + block + source[end:]
    for name in ('GetAssetLockOutpointInfoRequest', 'GetAssetLockOutpointInfoResponse',
                 'GetAssetLockOutpointInfoRequestV0', 'GetAssetLockOutpointInfoResponseV0',
                 'AssetLockOutpointInfo', 'Proof', 'ResponseMetadata'):
        source = merge_decoder(source, name, types)
    # Scope the workaround to the schema-checked asset-lock decoder tree. Do
    # not alter unrelated generated RPCs: many of them do not install their
    # local message end as reader.len before reading uint64 fields.
    for name in ('AssetLockOutpointInfo', 'Proof', 'ResponseMetadata'):
        pattern = rf'\b{name}\.decode = function decode\(reader, length(?:, message)?\) \{{.*?\n[ \t]*\}};'
        matches = list(re.finditer(pattern, source, re.DOTALL))
        if len(matches) != 1:
            raise ValueError(f'expected one bounded uint64 decoder for {name}')
        match = matches[0]
        block = match.group().replace('reader.uint64()', 'readBoundedUint64(reader)')
        source = source[:match.start()] + block + source[match.end():]
    source = patch_shared_pbjs_dictionaries(
        source, 'v0.Proof = (function()', '\n                    v0.ResponseMetadata = (function()')
    metadata_start = source.index('v0.ResponseMetadata = (function()')
    metadata_end = source.index('\n                    v0.', metadata_start + 10)
    source = patch_shared_pbjs_dictionaries(
        source, 'v0.ResponseMetadata = (function()', metadata_end)
    metadata_end = source.index('\n                    v0.', metadata_start + 10)
    # This is a representation rule of ResponseMetadata itself, not of an RPC.
    # Fix the shared converter so direct callers and all enclosing responses
    # project plain word pairs just like wire-decoded Long values, without mutation.
    block = source[metadata_start:metadata_end]
    for field in ('height', 'timeMs'):
        block = replace_once(block, f'String(message.{field})',
                             f'BigInt(message.{field}).toString()')
        block = replace_once(block, f'$util.Long.prototype.toString.call(message.{field})',
                             f'new $util.Long(message.{field}.low, message.{field}.high, true).toString()')
    return source[:metadata_start] + block + source[metadata_end:]


def patch_jspb(source):
    def merge_jspb_fields_in_decoder(source, decoder, fields):
        marker = f'{decoder} = function(msg, reader) {{'
        start = source.index(marker)
        end = source.index('\n};', start) + 3
        block = source[start:end]
        for field, type_name in fields:
            old = (f'      var value = new {type_name};\n'
                   f'      reader.readMessage(value,{type_name}.deserializeBinaryFromReader);\n'
                   f'      msg.set{field}(value);')
            new = (f'      var value = msg.get{field}() || new {type_name};\n'
                   f'      reader.readMessage(value,{type_name}.deserializeBinaryFromReader);\n'
                   f'      msg.set{field}(value);')
            block = replace_once(block, old, new)
        return source[:start] + block + source[end:]

    source = replace_once(
        source, 'remainingCredits: jspb.Message.getFieldWithDefault(msg, 2, "0")',
        'remainingCredits: msg.hasRemainingCredits() ? msg.getRemainingCredits() : undefined')
    source = merge_jspb_fields_in_decoder(
        source,
        'proto.org.dash.platform.dapi.v0.GetAssetLockOutpointInfoRequest.deserializeBinaryFromReader',
        [('V0', 'proto.org.dash.platform.dapi.v0.GetAssetLockOutpointInfoRequest.GetAssetLockOutpointInfoRequestV0')],
    )
    source = merge_jspb_fields_in_decoder(
        source,
        'proto.org.dash.platform.dapi.v0.GetAssetLockOutpointInfoResponse.deserializeBinaryFromReader',
        [('V0', 'proto.org.dash.platform.dapi.v0.GetAssetLockOutpointInfoResponse.GetAssetLockOutpointInfoResponseV0')],
    )
    source = merge_jspb_fields_in_decoder(
        source,
        'proto.org.dash.platform.dapi.v0.GetAssetLockOutpointInfoResponse.GetAssetLockOutpointInfoResponseV0.deserializeBinaryFromReader',
        [
            ('AssetLockOutpointInfo', 'proto.org.dash.platform.dapi.v0.GetAssetLockOutpointInfoResponse.AssetLockOutpointInfo'),
            ('Proof', 'proto.org.dash.platform.dapi.v0.Proof'),
            ('Metadata', 'proto.org.dash.platform.dapi.v0.ResponseMetadata'),
        ],
    )

    for setter in ('setAssetLockOutpointInfo', 'setProof'):
        name = ('proto.org.dash.platform.dapi.v0.GetAssetLockOutpointInfoResponse.'
                f'GetAssetLockOutpointInfoResponseV0.prototype.{setter}')
        pattern = re.escape(name) + r' = function\(value\) \{.*?\n\};'
        matches = list(re.finditer(pattern, source, re.DOTALL))
        if len(matches) != 1:
            raise ValueError(f'expected one {setter} setter')
        match = matches[0]
        block = replace_once(match.group(), ', value);', ', value == null ? undefined : value);')
        source = source[:match.start()] + block + source[match.end():]
    return source


def patch_dts(source):
    return replace_once(source, '      remainingCredits: string,',
                        '      remainingCredits?: string,')


def main():
    clients = Path(sys.argv[1])
    types = schema_types(json.loads(Path(sys.argv[2]).read_text()))
    for service in ('platform', 'drive'):
        path = clients / service / 'v0/nodejs' / f'{service}_pbjs.js'
        path.write_text(patch_pbjs(path.read_text(), types))
    for folder, name in (('nodejs', 'platform_protoc.js'), ('web', 'platform_pb.js')):
        path = clients / 'platform/v0' / folder / name
        path.write_text(patch_jspb(path.read_text()))
    dts = clients / 'platform/v0/web/platform_pb.d.ts'
    dts.write_text(patch_dts(dts.read_text()))


if __name__ == '__main__':
    main()
