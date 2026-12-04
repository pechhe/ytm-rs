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
#   beside the old one and swapped in by rename, to that exact path only. The old app is
#   deleted once the new one is confirmed in place; if that fails, the old app is put back,
#   or, if its place is taken, kept and its path and the command to restore it printed.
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

# The swap. The old app is moved aside into a fresh stage folder beside it, and the new one
# renamed into its place. A rename keeps a bundle's device and inode, so after each move the
# exact path is checked to hold the very bundle that was moved, not one nested in it. The
# old app is deleted only once the new one is confirmed in place; if that never happens, it
# goes back if its place is free, and otherwise stays in the stage, with how to restore it.
out='' stage='' aside='' installed=no
# Renames $1 to exactly $2, which must not exist: never over it, never into it. $3 is $1's
# device:inode. BSD mv has no -T, and its -n still moves into an existing folder, so if
# something took $2 in the meantime, $1 is taken back out of it.
rename_exact() {
  if [ -e "$2" ] || [ -L "$2" ]; then
    echo "$2 is taken: something else put it there." >&2
    return 1
  fi
  mv -n "$1" "$2" || return 1
  [ "$(stat -f %d:%i "$2" 2>/dev/null)" != "$3" ] || return 0
  echo "$2 is taken: something else put it there." >&2
  nested="$2/$(basename "$1")"
  if [ "$(stat -f %d:%i "$nested" 2>/dev/null)" = "$3" ]; then
    mv -n "$nested" "$1" || echo "Couldn't take $nested back out." >&2
  fi
  return 1
}
# Single-quoted for the shell, so a printed command can be pasted as it is.
quote() {
  printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"
}
cleanup() {
  status=$?
  [ -z "$out" ] || rm -rf "$out" || true
  if [ "$installed" = no ] && [ -n "$aside" ] && { [ -e "$aside" ] || [ -L "$aside" ]; }; then
    if rename_exact "$aside" "$dest" "$(stat -f %d:%i "$aside")"; then
      echo "Put the old $dest back." >&2
    else
      rm -rf "$stage/new.app" 2>/dev/null || true
      printf '\n\033[1;31m!!! The old app could not be put back. It is kept at:\n    %s\nTo put it back, first move away anything now at %s, then run:\n    mv %s %s\033[0m\n\n' \
        "$aside" "$dest" "$(quote "$aside")" "$(quote "$dest")" >&2
      [ "$status" -ne 0 ] || status=1
      exit "$status"
    fi
  fi
  [ -z "$stage" ] || rm -rf "$stage" || true
  exit "$status"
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
# Staged beside the old app (the same volume, so moves are renames): a failed copy leaves
# the old app alone.
stage=$(mktemp -d "$(dirname "$dest")/.Peach Music.install.XXXXXX")
ditto "$out/Peach Music.app" "$stage/new.app"
xattr -dr com.apple.quarantine "$stage/new.app" 2>/dev/null || true
new_id=$(stat -f %d:%i "$stage/new.app")
if [ -e "$dest" ] || [ -L "$dest" ]; then
  aside="$stage/old.app"
  rename_exact "$dest" "$aside" "$(stat -f %d:%i "$dest")"
fi
if ! rename_exact "$stage/new.app" "$dest" "$new_id"; then
  echo "Couldn't move the new app into $dest." >&2
  exit 1
fi
installed=yes
# Confirmed: now the old app can go.
rm -rf "$stage" || warn "Couldn't remove $stage, which holds the old app."
stage='' aside=''

echo "Installed $dest ($version, relay: $relay)"
codesign -dvv "$dest" 2>&1 | grep -E '^(Identifier|Authority|TeamIdentifier)=' | head -3
[ "$relay" = yes ] || warn "Installed WITHOUT the handoff relay."
