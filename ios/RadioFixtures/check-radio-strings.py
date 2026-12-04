#!/usr/bin/env python3
"""Check the iOS string catalog against Swift's Debug build extraction."""
import json
from pathlib import Path
import sys


def main():
    catalog = Path(__file__).resolve().parents[1] / "YtmIOS/Localizable.xcstrings"
    strings = json.loads(catalog.read_text())["strings"]
    build = Path(sys.argv[1])
    missing = set()
    for name in ("RadioStream", "RadioDebugView", "RadioView", "RadioOnAirView", "RadioStationsView", "RadioTapeView",
                 "HandoffModel", "DevicesSettingsView", "DevicePickerSheet", "RemoteNowPlaying"):
        keys = {
            item["key"]
            for path in build.rglob(f"{name}.stringsdata")
            for item in json.loads(path.read_text())["tables"].get("Localizable", [])
        }
        if not keys:
            sys.exit(f"No strings extracted from {name}; use Debug simulator DerivedData.")
        missing.update(keys - strings.keys())
    if missing:
        sys.exit("Missing from Localizable.xcstrings:\n" + "\n".join(sorted(missing)))
    print("PASS: All extracted radio, Radio screen, probe and handoff strings are in Localizable.xcstrings")


if __name__ == "__main__":
    main()
