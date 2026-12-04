#!/bin/sh
# Build Peach Music from this checkout and install it on this Mac, the same way each time:
#   macos/install-local.sh
# - A release build (--locked) with the handoff relay compiled in, its URL and token read
#   from Bitwarden Secrets Manager (project localdev) and never printed. Without them it
#   warns and builds without the relay: then handoff works on the same Wi-Fi only.
# - Bundled by bundle.sh and signed with a certificate, not ad hoc, so the app's identity
#   stays the same from install to install and the Keychain's "Always Allow" sticks.
# - Installed to /Applications/Peach Music.app, without quarantine.
# Set YTM_CODESIGN_IDENTITY to sign with another identity (`-` for ad hoc), CARGO_TARGET_DIR
# to build elsewhere, and BWS_PROJECT_ID for another project.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
identity=${YTM_CODESIGN_IDENTITY:-"Apple Development: hfpetch@gmail.com (CC8KSUMMMG)"}
project=${BWS_PROJECT_ID:-35d68e18-c282-4ca8-9a21-b42800d428f6}
dest="/Applications/Peach Music.app"
# The worktrees share one target folder, as the earlier installs did.
if [ -z "${CARGO_TARGET_DIR:-}" ] && [ -d "$root/../.targets/main" ]; then
  CARGO_TARGET_DIR=$(cd "$root/../.targets/main" && pwd)
fi
target=${CARGO_TARGET_DIR:-$root/target}
export CARGO_TARGET_DIR="$target"
command -v cargo >/dev/null 2>&1 || PATH="$HOME/.cargo/bin:/opt/homebrew/opt/rustup/bin:$PATH"

warn() {
  printf '\n\033[1;33m!!! %s\033[0m\n\n' "$1" >&2
}

if [ "$identity" != - ] && ! security find-identity -v -p codesigning | grep -qF "\"$identity\""; then
  echo "No signing identity \"$identity\" in the Keychain (security find-identity -v -p codesigning)." >&2
  echo "Set YTM_CODESIGN_IDENTITY to one that is there, or to - to sign ad hoc." >&2
  exit 1
fi

# The relay: from the environment if it's set already (as under `bws run`), else from BWS.
url=${PEACH_HANDOFF_RELAY_URL:-}
token=${PEACH_HANDOFF_RELAY_TOKEN:-}
from="the environment"
secret() {
  bws secret list "$project" 2>/dev/null | jq -r --arg k "$1" '[.[] | select(.key == $k) | .value][0] // empty'
}
if [ -z "$url" ] || [ -z "$token" ]; then
  from="BWS"
  url=$(secret PEACH_HANDOFF_RELAY_URL || true)
  token=$(secret PEACH_HANDOFF_RELAY_TOKEN || true)
fi
if [ -n "$url" ] && [ -n "$token" ]; then
  relay=yes
  echo "Relay: compiled in (from $from)"
else
  relay=no
  url= token=
  warn "NO HANDOFF RELAY: PEACH_HANDOFF_RELAY_URL/TOKEN aren't in the environment or BWS ($project). Building without it: handoff will work on the same Wi-Fi only."
fi

version=$(grep -m1 '^version' "$root/Cargo.toml" | cut -d'"' -f2)
echo "Building Peach Music $version in $target"
# Only cargo sees the relay values; unset ones leave option_env! empty, so no relay.
if [ "$relay" = yes ]; then
  (cd "$root" && PEACH_HANDOFF_RELAY_URL=$url PEACH_HANDOFF_RELAY_TOKEN=$token cargo build --release --locked)
else
  (cd "$root" && env -u PEACH_HANDOFF_RELAY_URL -u PEACH_HANDOFF_RELAY_TOKEN cargo build --release --locked)
fi
url= token=

out=$(mktemp -d "${TMPDIR:-/tmp}/peach-install.XXXXXX")
trap 'rm -rf "$out"' EXIT
YTM_CODESIGN_IDENTITY=$identity sh "$here/bundle.sh" "$target/release/ytm-rs" "$version" "$out"
codesign --verify --strict "$out/Peach Music.app"

if pgrep -qf "^$dest/Contents/MacOS/ytm-rs\$"; then
  warn "Peach Music is running: the new build takes over when you quit and reopen it."
fi
# Beside the old app first, then swapped in, so a failed copy leaves the old one.
staged="/Applications/.Peach Music.app.new"
rm -rf "$staged"
ditto "$out/Peach Music.app" "$staged"
xattr -dr com.apple.quarantine "$staged" 2>/dev/null || true
rm -rf "$dest"
mv "$staged" "$dest"

echo "Installed $dest ($version, relay: $relay)"
codesign -dvv "$dest" 2>&1 | grep -E '^(Identifier|Authority|TeamIdentifier)=' | head -3
[ "$relay" = yes ] || warn "Installed WITHOUT the handoff relay."
