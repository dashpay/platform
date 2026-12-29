#!/usr/bin/env python3
"""Resolve simctl's available-device JSON on stdin to one concrete iOS device.

Print its UDID, device type and runtime, separated by spaces: what `simctl
create` needs to make another simulator like it.

An exact name or UDID can be requested; supplying both requires both to match.
Without either override only iPhones qualify. Prefer the newest numeric iOS
runtime, then lexicographically smallest name and UDID, independent of JSON
ordering. This also defines the policy for duplicate names. Only inspect the
inventory: never create, boot, erase, or otherwise mutate a simulator.
"""

import argparse
import json
import re
import sys


IOS_RUNTIME = re.compile(r"com\.apple\.CoreSimulator\.SimRuntime\.iOS-(\d+(?:-\d+){0,2})")
DEVICE_TYPE = re.compile(r"com\.apple\.CoreSimulator\.SimDeviceType\.\S+")
UDID = re.compile(r"[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}")


def select_simulator(inventory, name="", udid=""):
    if udid and not UDID.fullmatch(udid):
        raise ValueError("SIM_UDID must be a simulator UUID")
    if not isinstance(inventory, dict) or not isinstance(inventory.get("devices"), dict):
        raise ValueError("simctl JSON must contain a devices object")

    candidates = []
    seen = set()
    for runtime, devices in inventory["devices"].items():
        match = IOS_RUNTIME.fullmatch(runtime)
        if not match:
            continue  # tvOS/watchOS/visionOS are not iOS test destinations.
        if not isinstance(devices, list):
            raise ValueError("simctl iOS devices must be an array")
        version = tuple(int(part) for part in match[1].split("-"))
        version += (0,) * (3 - len(version))
        for device in devices:
            if not isinstance(device, dict) or type(device.get("isAvailable")) is not bool:
                raise ValueError("simctl iOS device must declare boolean isAvailable")
            if not device["isAvailable"]:
                continue
            device_name, device_id = device.get("name"), device.get("udid")
            if not isinstance(device_name, str) or not device_name.strip():
                raise ValueError("available simctl iOS device must have a name")
            if not isinstance(device_id, str) or not UDID.fullmatch(device_id):
                raise ValueError("available simctl iOS device must have a valid UDID")
            device_id = device_id.upper()
            if device_id in seen:
                raise ValueError("simctl JSON contains a duplicate available UDID")
            seen.add(device_id)
            if name and device_name != name:
                continue
            if udid and device_id != udid.upper():
                continue
            if not name and not udid and not device_name.startswith("iPhone "):
                continue
            candidates.append((tuple(-part for part in version), device_name, device_id))

    if not candidates:
        if name or udid:
            raise ValueError("No available iOS simulator matches SIM_NAME/SIM_UDID")
        raise ValueError("No available iPhone simulator found for the simulator test run")
    return min(candidates)[2]


def device_type_and_runtime(inventory, udid):
    """The two identifiers `simctl create` takes, of a device select_simulator chose."""
    for runtime, devices in inventory["devices"].items():
        if not IOS_RUNTIME.fullmatch(runtime):
            continue
        for device in devices:
            if device["isAvailable"] and device["udid"].upper() == udid:
                device_type = device.get("deviceTypeIdentifier")
                if not isinstance(device_type, str) or not DEVICE_TYPE.fullmatch(device_type):
                    raise ValueError("simctl iOS device must have a device type identifier")
                return device_type, runtime
    raise ValueError("simctl JSON has no available iOS device " + udid)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--name", default="")
    parser.add_argument("--udid", default="")
    args = parser.parse_args()
    try:
        inventory = json.load(sys.stdin)
        selected = select_simulator(inventory, args.name, args.udid)
        device_type, runtime = device_type_and_runtime(inventory, selected)
    except ValueError as error:
        print("Cannot select simulator: " + str(error), file=sys.stderr)
        return 1
    print(selected, device_type, runtime)
    return 0


if __name__ == "__main__":
    sys.exit(main())
