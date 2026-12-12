"""Correct locked-generator edge cases for the asset-lock query before publishing.

Keep these patches local to the new messages (and their merge-capable scalar
submessages), rather than changing every existing API's generated conversions.
Every replacement checks the locked generator's shape and fails before build.sh
replaces clients/ if that shape changes. Wire regressions live in asset-lock.spec.js.
"""
import re
import sys
from pathlib import Path


def replace_once(source, old, new):
    if source.count(old) != 1:
        raise ValueError(f'expected one generated occurrence of {old!r}')
    return source.replace(old, new, 1)


def merge_decoder(source, name):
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
    wire_types = {
        'GetAssetLockOutpointInfoRequest': {1: 2},
        'GetAssetLockOutpointInfoResponse': {1: 2},
        'GetAssetLockOutpointInfoRequestV0': {1: 2, 2: 0},
        'GetAssetLockOutpointInfoResponseV0': {1: 2, 2: 2, 3: 2},
        'AssetLockOutpointInfo': {1: 0, 2: 0},
        'Proof': {1: 2, 2: 2, 3: 2, 4: 0, 5: 2, 6: 0},
        'ResponseMetadata': {1: 0, 2: 0, 3: 0, 4: 0, 5: 0, 6: 2},
    }
    for field, wire_type in wire_types[name].items():
        block, count = re.subn(
            rf'(?m)^([ \t]*)case {field}:$',
            rf'\1case {field}:\n\1    if ((tag & 7) !== {wire_type})\n'
            rf'\1        throw Error("invalid wire type for {name} field {field}");', block)
        if count != 1:
            raise ValueError(f'expected one {name} field {field} decode branch')
    return source[:match.start()] + block + source[match.end():]


def patch_shared_pbjs_dictionaries(source, type_name, next_type_name):
    start = source.index(type_name)
    end = next_type_name if isinstance(next_type_name, int) else source.index(next_type_name, start)
    block = source[start:end]
    block = block.replace('message.hasOwnProperty(', 'Object.prototype.hasOwnProperty.call(message, ')
    return source[:start] + block + source[end:]


def patch_pbjs(source):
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
    # Keep this normalization local to asset-lock response projection, rather
    # than changing every RPC that uses the shared ResponseMetadata converter.
    block, count = re.subn(
        r'(?m)^([ \t]*)if \(message.metadata != null && Object.prototype.hasOwnProperty.call\(message, "metadata"\)\)\n'
        r'[ \t]*object.metadata = (.*)\.toObject\(message.metadata, options\);',
        lambda m: (m[1] + 'if (message.metadata != null && Object.prototype.hasOwnProperty.call(message, "metadata")) {\n'
                   + m[1] + '    var metadata = message.metadata;\n'
                   + m[1] + '    if (options.longs === String && $util.Long) {\n'
                   + m[1] + '        metadata = Object.assign({}, metadata);\n'
                   + ''.join(m[1] + f'        if (metadata.{field} != null && Object.prototype.hasOwnProperty.call(metadata, "{field}"))\n'
                             + m[1] + f'            metadata.{field} = $util.Long.fromValue(metadata.{field}, true);\n'
                             for field in ('height', 'timeMs'))
                   + m[1] + '    }\n'
                   + m[1] + f'    object.metadata = {m[2]}.toObject(metadata, options);\n'
                   + m[1] + '}'), block)
    if count != 1:
        raise ValueError('expected one asset-lock metadata projection')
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
        source = merge_decoder(source, name)
    source = patch_shared_pbjs_dictionaries(
        source, 'v0.Proof = (function()', '\n                    v0.ResponseMetadata = (function()')
    metadata_start = source.index('v0.ResponseMetadata = (function()')
    metadata_end = source.index('\n                    v0.', metadata_start + 10)
    source = patch_shared_pbjs_dictionaries(
        source, 'v0.ResponseMetadata = (function()', metadata_end)
    return source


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
    for service in ('platform', 'drive'):
        path = clients / service / 'v0/nodejs' / f'{service}_pbjs.js'
        path.write_text(patch_pbjs(path.read_text()))
    for folder, name in (('nodejs', 'platform_protoc.js'), ('web', 'platform_pb.js')):
        path = clients / 'platform/v0' / folder / name
        path.write_text(patch_jspb(path.read_text()))
    dts = clients / 'platform/v0/web/platform_pb.d.ts'
    dts.write_text(patch_dts(dts.read_text()))


if __name__ == '__main__':
    main()
