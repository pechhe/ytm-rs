#!/bin/sh
# Build Peach Music from this checkout and install it on this Mac, the same way each time:
#   macos/install-local.sh
# - A release build (--locked) with the handoff relay compiled in. Its URL and token come
#   from the environment, and whichever is missing from Bitwarden Secrets Manager (project
#   localdev). Neither is printed, even under `sh -x`. Without both it warns and builds
#   without the relay: then handoff works on the same Wi-Fi only.
# - Bundled by bundle.sh and signed with a certificate, not ad hoc, so the app's identity
#   stays the same from install to install and the Keychain's "Always Allow" sticks.
# - Installed to /Applications/Peach Music.app, without quarantine. The new app is staged
#   beside the old one and swapped in by rename; if that fails, the old app is put back.
# Set YTM_CODESIGN_IDENTITY to sign with another identity (`-` for ad hoc), CARGO_TARGET_DIR
# to build elsewhere, BWS_PROJECT_ID for another project, and YTM_INSTALL_DEST to install
# somewhere other than /Applications (a scratch app path, for testing).
set -eu

here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
identity=${YTM_CODESIGN_IDENTITY:-"Apple Development: hfpetch@gmail.com (CC8KSUMMMG)"}
project=${BWS_PROJECT_ID:-35d68e18-c282-4ca8-9a21-b42800d428f6}
dest=${YTM_INSTALL_DEST:-"/Applications/Peach Music.app"}
# The worktrees share one target folder, as the earlier installs did.
if [ -z "${CARGO_TARGET_DIR:-}" ] && [ -d "$root/../.targets/main" ]; then
  CARGO_TARGET_DIR="$root/../.targets/main"
fi
target=${CARGO_TARGET_DIR:-$root/target}
# Absolute, once: cargo runs in $root but bundling runs here, so a relative path would
# name two different folders.
mkdir -p "$target"
target=$(cd "$target" && pwd)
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

version=$(grep -m1 '^version' "$root/Cargo.toml" | cut -d'"' -f2)

# The credentials, through to the build that compiles them in, run untraced: `sh -x` would
# print every assignment that holds them. Tracing comes back on after.
case $- in *x*) xtrace=yes ;; *) xtrace=no ;; esac
{ set +x; } 2>/dev/null

# The relay: each value from the environment if it's set (as under `bws run`), else from BWS.
url=${PEACH_HANDOFF_RELAY_URL:-}
token=${PEACH_HANDOFF_RELAY_TOKEN:-}
secret() {
  bws secret list "$project" 2>/dev/null | jq -r --arg k "$1" '[.[] | select(.key == $k) | .value][0] // empty'
}
from=
[ -n "$url" ] && [ -n "$token" ] && from="the environment"
[ -n "$url" ] || url=$(secret PEACH_HANDOFF_RELAY_URL || true)
[ -n "$token" ] || token=$(secret PEACH_HANDOFF_RELAY_TOKEN || true)
if [ -z "$from" ]; then
  if [ -n "${PEACH_HANDOFF_RELAY_URL:-}${PEACH_HANDOFF_RELAY_TOKEN:-}" ]; then
    from="the environment and BWS"
  else
    from="BWS"
  fi
fi
if [ -n "$url" ] && [ -n "$token" ]; then
  relay=yes
  echo "Relay: compiled in (from $from)"
else
  relay=no
  warn "NO HANDOFF RELAY: PEACH_HANDOFF_RELAY_URL/TOKEN aren't both in the environment or BWS ($project). Building without it: handoff will work on the same Wi-Fi only."
fi

echo "Building Peach Music $version in $target"
# Only cargo sees the relay values; unset ones leave option_env! empty, so no relay.
if [ "$relay" = yes ]; then
  (cd "$root" && PEACH_HANDOFF_RELAY_URL=$url PEACH_HANDOFF_RELAY_TOKEN=$token cargo build --release --locked)
else
  (cd "$root" && env -u PEACH_HANDOFF_RELAY_URL -u PEACH_HANDOFF_RELAY_TOKEN cargo build --release --locked)
fi
unset url token
[ "$xtrace" = no ] || set -x

# Cleanup on any exit: if the old app was moved aside and the new one isn't in its place,
# the old one goes back before the stage is removed.
out='' stage='' aside=''
cleanup() {
  if [ -n "$aside" ] && [ -d "$aside" ] && [ ! -e "$dest" ]; then
    mv "$aside" "$dest" && echo "Put the old $dest back." >&2
  fi
  [ -z "$stage" ] || rm -rf "$stage"
  [ -z "$out" ] || rm -rf "$out"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

out=$(mktemp -d "${TMPDIR:-/tmp}/peach-install.XXXXXX")
YTM_CODESIGN_IDENTITY=$identity sh "$here/bundle.sh" "$target/release/ytm-rs" "$version" "$out"
codesign --verify --strict "$out/Peach Music.app"

if pgrep -qf "^$dest/Contents/MacOS/ytm-rs\$"; then
  warn "Peach Music is running: the new build takes over when you quit and reopen it."
fi
# Staged in a fresh folder beside the old app (the same volume, so moves are renames): a
# failed copy leaves the old app alone, and a failed swap puts it back.
stage=$(mktemp -d "$(dirname "$dest")/.Peach Music.install.XXXXXX")
ditto "$out/Peach Music.app" "$stage/new.app"
xattr -dr com.apple.quarantine "$stage/new.app" 2>/dev/null || true
if [ -e "$dest" ]; then
  aside="$stage/old.app"
  mv "$dest" "$aside"
fi
if ! mv "$stage/new.app" "$dest"; then
  echo "Couldn't move the new app into $dest." >&2
  exit 1
fi

echo "Installed $dest ($version, relay: $relay)"
codesign -dvv "$dest" 2>&1 | grep -E '^(Identifier|Authority|TeamIdentifier)=' | head -3
[ "$relay" = yes ] || warn "Installed WITHOUT the handoff relay."
