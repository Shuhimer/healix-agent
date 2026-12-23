#!/bin/sh
# Installs or upgrades from the unpacked release archive this script is in.
# Works offline. Configuration and data are never touched.
set -eu

usage() {
    cat <<'EOF'
Usage: install.sh [--system] [--prefix DIR] [--service] [--rollback]

  (default)      for the current user, in ~/.local
  --system       for everybody, in /usr/local (needs root)
  --prefix DIR   somewhere else
  --service      also register the background service with systemd or launchd
  --rollback     go back to the version before the last upgrade
EOF
}

system=0 prefix='' service=0 rollback=0
while [ $# -gt 0 ]; do
    case $1 in
        --system) system=1 ;;
        --prefix) shift; prefix=${1:?--prefix needs a directory} ;;
        --prefix=*) prefix=${1#*=} ;;
        --service) service=1 ;;
        --rollback) rollback=1 ;;
        -h | --help) usage; exit 0 ;;
        *) echo "unknown option $1" >&2; usage >&2; exit 2 ;;
    esac
    shift
done
if [ -z "$prefix" ]; then
    if [ $system = 1 ]; then prefix=/usr/local; else prefix=${HOME:?HOME is not set}/.local; fi
fi
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
bin=$prefix/bin
old=$bin/healix
kept=$prefix/lib/healix/healix.previous

scope=''
if [ $system = 1 ]; then scope=--system; fi
# The other version at hand. An old one may not know all questions below, nor
# this kind of service.
if [ $rollback = 1 ]; then other=$kept; else other=$here/healix; fi

# Whoever reads this output may stop doing so; that must not stop the work.
trap '' PIPE
say() { echo "$@" 2>/dev/null || :; }

# Whether one of the two versions says yes.
ask() {
    for program in "$old" "$other"; do
        if [ -x "$program" ] && "$program" "$@" >/dev/null 2>&1; then return 0; fi
    done
    return 1
}
# Let the installed version do it, or the other one if it cannot.
tell() {
    if [ -x "$old" ] && "$old" "$@" >/dev/null; then return 0; fi
    [ -n "$other" ] && [ -x "$other" ] && "$other" "$@" >/dev/null
}
running() { [ -x "$old" ] && "$old" daemon status >/dev/null 2>&1; }

# Work under way ends in a resumable state and goes on with the new version.
# What ran before and is to run again; `here_too` means in this home.
ran_service=0 ran_daemon=0 here_too=0 registered=0
stop() {
    [ -x "$old" ] || return 0
    if [ $system = 0 ] && running; then here_too=1; fi
    # Also one with another directory, since it has the same program.
    if ask service status $scope; then
        ran_service=1
        tell service stop $scope
    fi
    # For the machine never the daemon itself: sudo may keep HOME, and it would
    # be the one of whoever called this.
    if [ $system = 1 ] || ! running; then return 0; fi
    # The service of the machine has a program of its own.
    if ask service status --system --daemon; then return 0; fi
    ran_daemon=1
    "$old" daemon stop >/dev/null
}
start() {
    failed=0
    if [ $ran_service = 1 ]; then
        if ! tell service start $scope; then
            # Better a daemon without a service than none.
            if [ $system = 0 ] && [ $here_too = 1 ]; then ran_daemon=1; else failed=1; fi
        fi
        ran_service=0
    elif [ $ran_daemon = 1 ] && [ $registered = 1 ]; then
        # The new service may have this home, and need a moment.
        for _ in 1 2 3 4 5; do if running; then break; fi; sleep 1; done
    fi
    if [ $ran_daemon = 1 ]; then
        running || "$old" daemon start >/dev/null || failed=1
        ran_daemon=0
    fi
    return $failed
}
# However this ends, there is a program, and what ran before runs again.
finish() {
    code=$?
    trap - EXIT
    trap '' HUP INT TERM
    if [ ! -e "$old" ] && [ -e "$kept.new" ]; then mv -f "$kept.new" "$old" || code=1; fi
    if ! start; then [ "$code" != 0 ] || code=1; fi
    exit "$code"
}
trap finish EXIT
trap 'exit 130' INT
trap 'exit 143' HUP TERM

if [ $rollback = 1 ]; then
    [ -f "$kept" ] || { echo "there is no previous version in $prefix" >&2; exit 1; }
    stop
    # One after the other: if one fails, the script ends and the first is undone.
    mv -f "$old" "$kept.new"
    mv -f "$kept" "$old"
    mv -f "$kept.new" "$kept"
    start
    say "back to $("$old" version | head -n 1)"
    exit 0
fi

[ -f "$here/healix" ] || { echo "healix is not next to this script; unpack the whole archive" >&2; exit 1; }
"$here/healix" version >/dev/null 2>&1 || { echo "this build does not run on $(uname -s) $(uname -m)" >&2; exit 1; }

mkdir -p "$bin" "$prefix/lib/healix" "$prefix/share/bash-completion/completions" "$prefix/share/zsh/site-functions" "$prefix/share/fish/vendor_completions.d"
# Copied first and then moved, so that a failure leaves the old version working.
cp "$here/healix" "$bin/.healix.new"
chmod 755 "$bin/.healix.new"
stop
if [ -f "$old" ]; then cp -p "$old" "$kept"; fi
mv -f "$bin/.healix.new" "$old"
other=''
c=$here/completions
if [ -d "$c" ]; then
    cp "$c/healix.bash" "$prefix/share/bash-completion/completions/healix"
    cp "$c/_healix" "$prefix/share/zsh/site-functions/_healix"
    cp "$c/healix.fish" "$prefix/share/fish/vendor_completions.d/healix.fish"
fi
say "installed $("$old" version | head -n 1) in $bin"
if [ $service = 1 ]; then
    # Starts it as well.
    said=$("$old" service install $scope)
    say "$said"
    ran_service=0 registered=1
fi
start
case ":$PATH:" in
    *":$bin:"*) ;;
    *) say "add $bin to PATH: export PATH=\"$bin:\$PATH\"" ;;
esac
say "next: healix init"
