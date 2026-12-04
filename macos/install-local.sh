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
# - One install at a time: a second refuses, before it builds, while the first is running,
#   whether it installs to the same place or only builds in the same target folder.
# Set YTM_CODESIGN_IDENTITY to sign with another identity (`-` for ad hoc), CARGO_TARGET_DIR
# to build elsewhere, BWS_PROJECT_ID for another project, and YTM_INSTALL_DEST to install
# somewhere other than /Applications (a scratch app path, for testing).
set -eu

here=$(cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
identity=${YTM_CODESIGN_IDENTITY:-"Apple Development: hfpetch@gmail.com (CC8KSUMMMG)"}
project=${BWS_PROJECT_ID:-35d68e18-c282-4ca8-9a21-b42800d428f6}
dest=${YTM_INSTALL_DEST:-"/Applications/Peach Music.app"}

out='' stage='' aside='' installed=no pending=
tlock='' tlocked=no lock='' locked=no
# Renames $1 to $2 with one rename(2). Onto a folder that isn't empty it fails, onto a file
# too, and onto an empty folder it replaces it. YTM_INSTALL_RENAME, if set, is a command the
# rename runs under (the tests use it to inject faults).
rename_raw() {
  # Perl ignores signals once it starts, so its exit status always says whether it renamed.
  # shellcheck disable=SC2016 # Perl's variables, not the shell's.
  ${YTM_INSTALL_RENAME:+"$YTM_INSTALL_RENAME"} /usr/bin/perl -e '
    $SIG{INT} = $SIG{TERM} = $SIG{HUP} = "IGNORE";
    rename($ARGV[0], $ARGV[1]) or die "Cannot rename $ARGV[0] to $ARGV[1]: $!\n";' "$1" "$2"
}
# Renames $1 to exactly $2, refusing a $2 that exists, even an empty folder. Not mv: BSD mv
# has no -T, and even -n moves into a folder that appears at $2.
rename_exact() {
  if [ -e "$2" ] || [ -L "$2" ]; then
    echo "$2 is taken: something else put it there." >&2
    return 1
  fi
  rename_raw "$1" "$2"
}
# Single-quoted for the shell, so a printed command can be pasted as it is.
quote() {
  printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"
}
cleanup() {
  status=$?
  [ -z "$pending" ] || status=$pending
  # Finish cleaning up even if interrupted again.
  trap '' INT TERM HUP
  [ -z "$out" ] || rm -rf "$out" || true
  if [ "$installed" = no ] && [ -n "$aside" ] && { [ -e "$aside" ] || [ -L "$aside" ]; }; then
    if rename_exact "$aside" "$dest"; then
      echo "Put the old $dest back." >&2
    else
      rm -rf "$stage/new.app" 2>/dev/null || true
      printf '\n\033[1;31m!!! The old app could not be put back. It is kept at:\n    %s\nTo put it back, first move away anything now at %s, then run:\n    mv %s %s\033[0m\n\n' \
        "$aside" "$dest" "$(quote "$aside")" "$(quote "$dest")" >&2
      stage=''
      [ "$status" -ne 0 ] || status=1
    fi
  fi
  [ -z "$stage" ] || rm -rf "$stage" || true
  [ "$locked" = no ] || release_lock "$lock"
  [ "$tlocked" = no ] || release_lock "$tlock"
  # A lock's private folder, if a signal interrupted taking it.
  [ -z "$lock" ] || rm -rf "$lock.$$" 2>/dev/null || true
  [ -z "$tlock" ] || rm -rf "$tlock.$$" 2>/dev/null || true
  exit "$status"
}
# The locks: two folders, each holding its holder's pid. A lock is made whole, pid inside,
# as a private folder beside it ($1.<pid>), and published by one rename(2). That fails onto a
# lock that exists, which is never empty, so a second install can't take it, and no lock is
# ever without its pid. Taking a lock never waits: a held one refuses the install. Call it
# with signals deferred: it records the lock in <flag> (yes) before a signal can exit.
take_lock() {  # take_lock <lock> <flag>
  rm -rf "$1.$$" 2>/dev/null || true
  if mkdir "$1.$$" 2>/dev/null && echo $$ > "$1.$$/pid"; then
    rename_raw "$1.$$" "$1" 2>/dev/null || true
  fi
  # Ours if it holds our pid, whatever the rename said (read is built in: no child to kill).
  holder=''
  [ ! -f "$1/pid" ] || read -r holder 2>/dev/null < "$1/pid" || true
  if [ "$holder" = $$ ]; then
    eval "$2=yes"
    return 0
  fi
  rm -rf "$1.$$" 2>/dev/null || true
  [ -z "$pending" ] || exit "$pending"
  if [ -d "$1" ]; then
    echo "Another install is running (pid ${holder:-unknown}): it holds $1." >&2
    echo "If no install is running, the lock is stale: remove it and try again: rm -r $(quote "$1")" >&2
  else
    echo "Couldn't make the install lock $1: is $(quote "$(dirname "$1")") there and writable?" >&2
  fi
  exit 1
}
# Releases a lock by renaming it back to its private folder, then removing that: the lock
# goes in one step, never left without its pid.
release_lock() {
  if rename_raw "$1" "$1.$$" 2>/dev/null; then
    rm -rf "$1.$$" 2>/dev/null || true
  elif [ -e "$1" ]; then
    echo "Couldn't remove the install lock $1: remove it before installing again." >&2
  fi
}
# A signal exits at once, through cleanup, except while a lock is taken and during the
# swap, which defer it until what they did is recorded.
on_signals() {
  if [ "$1" = exit ]; then
    trap 'exit 129' HUP; trap 'exit 130' INT; trap 'exit 143' TERM
  else
    trap 'pending=129' HUP; trap 'pending=130' INT; trap 'pending=143' TERM
  fi
}
trap cleanup EXIT
on_signals exit
[ -x /usr/bin/perl ] || { echo "No /usr/bin/perl, which the install's renames use." >&2; exit 1; }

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

# One install at a time, from start to finish, through two locks taken in this order before
# anything else. The target lock, in the target folder, covers the build, bundle and sign:
# the worktrees share one target folder, so a second install building into it, even to
# another destination, would overwrite the binary the first is about to install. The
# destination lock, beside the destination, covers the swap. Both are released on exit.
tlock="$target/.peach-install.lock"
lock="$(dirname "$dest")/.$(basename "$dest" .app).install-lock"
on_signals defer
take_lock "$tlock" tlocked
take_lock "$lock" locked
on_signals exit
[ -z "$pending" ] || exit "$pending"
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

# The swap. The old app is renamed aside into a fresh stage folder beside it, and the new
# one renamed into its place. Each move is one rename(2) to an exact path that must not
# exist: it is atomic, and it never moves into a folder (onto a non-empty one it fails, onto
# a file too). The old app is deleted only once the new one is in place; if that never
# happens, it goes back if its place is free, and otherwise stays in the stage, with how to
# restore it printed. A signal during the swap waits until what has been moved is recorded.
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
on_signals defer
if [ -e "$dest" ] || [ -L "$dest" ]; then
  rename_exact "$dest" "$stage/old.app"
  aside="$stage/old.app"
fi
# Interrupted before the new app went in: cleanup puts the old one back.
[ -z "$pending" ] || exit "$pending"
if ! rename_exact "$stage/new.app" "$dest"; then
  echo "Couldn't move the new app into $dest." >&2
  exit 1
fi
installed=yes
# Confirmed: now the old app can go.
rm -rf "$stage" || warn "Couldn't remove $stage, which holds the old app."
stage='' aside=''
echo "Installed $dest ($version, relay: $relay)"
# A signal that came during the swap exits now, with the new app installed.
on_signals exit
[ -z "$pending" ] || exit "$pending"

codesign -dvv "$dest" 2>&1 | grep -E '^(Identifier|Authority|TeamIdentifier)=' | head -3
[ "$relay" = yes ] || warn "Installed WITHOUT the handoff relay."
