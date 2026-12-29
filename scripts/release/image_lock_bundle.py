"""Keep the three release digests and exact seed bytes together across interrupted uploads."""
import base64
import json
import sys
from pathlib import Path

ASSET = "image-lock-bundle.json"
# dashmate-release.json is derived again from the tagged sources on restore.
FILES = ("image-lock.json", "image-core.digest", "image-core.payload", "image-core.cosig",
         "image-drive.payload", "image-rs-dapi.payload", "image-dashmate-helper.payload")


def load_bundle(file, tag, commit):
    if file.stat().st_size > 65536:
        raise ValueError("Oversized image lock bundle")
    bundle = json.loads(file.read_bytes())
    if (bundle["tag"], bundle["commit"]) != (tag, commit) or set(bundle["files"]) != set(FILES):
        raise ValueError("Wrong image lock bundle identity or contents")
    output = {}
    for name, encoded in bundle["files"].items():
        data = base64.b64decode(encoded, validate=True)
        if not 0 < len(data) <= (16384 if name == "image-lock.json" else 8192):
            raise ValueError("Invalid image lock bundle member size")
        output[name] = data
    return output


def bundle(mode, directory, tag, commit):
    file = directory / ASSET
    if mode == "pack":
        data = {name: base64.b64encode((directory / name).read_bytes()).decode() for name in FILES}
        file.write_text(json.dumps(dict(tag=tag, commit=commit, files=data), sort_keys=True) + "\n")
        load_bundle(file, tag, commit)
    elif mode == "restore":
        for name, data in load_bundle(file, tag, commit).items():
            with (directory / name).open("xb") as out:
                out.write(data)
    else:
        raise ValueError("Expected pack or restore")


if __name__ == "__main__":
    bundle(sys.argv[1], Path(sys.argv[2]), sys.argv[3], sys.argv[4])
