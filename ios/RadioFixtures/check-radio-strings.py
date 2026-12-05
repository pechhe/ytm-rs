#!/usr/bin/env python3
"""Check the iOS string catalog against Swift's Debug build extraction."""
import json
from pathlib import Path
import plistlib
import sys


def main():
    catalog = Path(__file__).resolve().parents[1] / "YtmIOS/Localizable.xcstrings"
    strings = json.loads(catalog.read_text())["strings"]
    build = Path(sys.argv[1])
    missing = set()
    for name in ("RadioStream", "RadioAlerts", "RadioDebugView", "RadioView", "RadioOnAirView", "RadioStationsView", "RadioTapeView", "RadioNtsView", "NtsDiscover",
                 "HandoffModel", "DevicesSettingsView", "DevicePickerSheet", "RemoteNowPlaying",
                 # Artist pages, and where they open from.
                 "ArtistView", "SongActions", "NowPlayingView", "SearchView", "YTMClient",
                 # The welcome, and Settings.
                 "WelcomeView", "SettingsView"):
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
    check_permission_prompts(catalog.parent, build)
    print("PASS: All extracted radio, Radio screen, probe, handoff, welcome, Settings and artist page strings are in Localizable.xcstrings,")
    print("      and every permission prompt is in InfoPlist.xcstrings and the built app")


def check_permission_prompts(app_dir, build):
    """Every NS…UsageDescription in Info.plist is in InfoPlist.xcstrings, with the same English, and built."""
    info = plistlib.loads((app_dir / "Info.plist").read_bytes())
    prompts = {key: text for key, text in info.items() if key.startswith("NS") and key.endswith("UsageDescription")}
    catalog = json.loads((app_dir / "InfoPlist.xcstrings").read_text())["strings"]
    problems = []
    for key, text in sorted(prompts.items()):
        value = catalog.get(key, {}).get("localizations", {}).get("en", {}).get("stringUnit", {}).get("value")
        if value is None:
            problems.append(f"{key} is missing from InfoPlist.xcstrings")
        elif value != text:
            problems.append(f"{key} in InfoPlist.xcstrings doesn't match Info.plist")
    built = [path for path in build.rglob("YtmIOS.app/en.lproj/InfoPlist.strings")]
    if not built:
        problems.append("No en.lproj/InfoPlist.strings in the built app")
    for path in built:
        strings = plistlib.loads(path.read_bytes())
        problems += [f"{key} is missing from {path}" for key in prompts if key not in strings]
    if problems:
        sys.exit("Permission prompts:\n" + "\n".join(problems))


if __name__ == "__main__":
    main()
