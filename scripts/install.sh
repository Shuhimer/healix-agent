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
# Knows more than an old version does. Both are the same after a rollback.
asked=$here/healix
if [ $rollback = 1 ] || [ ! -x "$asked" ]; then asked=$old; fi

running() { [ -x "$old" ] && "$old" daemon status >/dev/null 2>&1; }
# Work under way ends in a resumable state and goes on with the new version.
# What ran before: service, daemon or nothing.
ran=''
stop() {
    [ -x "$old" ] || return 0
    if [ $system = 1 ]; then
        # Never the daemon itself: sudo may keep HOME, and it would be the one
        # of whoever called this.
        "$old" service status --system >/dev/null 2>&1 || return 0
        ran=service
        "$old" service stop --system >/dev/null
        return 0
    fi
    running || return 0
    # That of the machine has a program of its own.
    if "$asked" service status --system --daemon >/dev/null 2>&1; then return 0; fi
    if "$asked" service status --daemon >/dev/null 2>&1; then ran=service; else ran=daemon; fi
    "$old" daemon stop >/dev/null
}
start() {
    how=$ran
    ran=''
    case $how in
        '') return 0 ;;
        service) if "$old" service start $scope; then return 0; fi ;;
    esac
    if [ $system = 1 ]; then return 1; fi
    # A version from before may not know this kind of service.
    running || "$old" daemon start
}
# However this ends, what ran before runs again.
trap 'code=$?; trap - EXIT; start || code=1; exit $code' EXIT
trap 'exit 130' INT
trap 'exit 143' HUP TERM

if [ $rollback = 1 ]; then
    service=0
    [ -f "$kept" ] || { echo "there is no previous version in $prefix" >&2; exit 1; }
    stop
    mv -f "$old" "$kept.new" && mv -f "$kept" "$old" && mv -f "$kept.new" "$kept"
    start
    echo "back to $("$old" version | head -n 1)"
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
c=$here/completions
if [ -d "$c" ]; then
    cp "$c/healix.bash" "$prefix/share/bash-completion/completions/healix"
    cp "$c/_healix" "$prefix/share/zsh/site-functions/_healix"
    cp "$c/healix.fish" "$prefix/share/fish/vendor_completions.d/healix.fish"
fi
echo "installed $("$old" version | head -n 1) in $bin"
if [ $service = 1 ]; then
    # Starts it as well.
    "$old" service install $scope
    ran=''
fi
start
case ":$PATH:" in
    *":$bin:"*) ;;
    *) echo "add $bin to PATH: export PATH=\"$bin:\$PATH\"" ;;
esac
echo "next: healix init"
