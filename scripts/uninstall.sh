#!/bin/sh
# Removes the program. Configuration and data stay unless --purge is given.
set -eu

system=0 prefix='' purge=0
while [ $# -gt 0 ]; do
    case $1 in
        --system) system=1 ;;
        --prefix) shift; prefix=${1:?--prefix needs a directory} ;;
        --prefix=*) prefix=${1#*=} ;;
        --purge) purge=1 ;;
        -h | --help) echo "Usage: uninstall.sh [--system] [--prefix DIR] [--purge]"; exit 0 ;;
        *) echo "unknown option $1" >&2; exit 2 ;;
    esac
    shift
done
if [ -z "$prefix" ]; then
    if [ $system = 1 ]; then prefix=/usr/local; else prefix=${HOME:?HOME is not set}/.local; fi
fi
bin=$prefix/bin/healix
if [ -x "$bin" ]; then
    # Harmless if there is no service or no daemon.
    if [ $system = 1 ]; then
        # Not the daemon: sudo may keep HOME, and it would be the caller's.
        "$bin" service uninstall --system >/dev/null 2>&1 || true
    else
        "$bin" service uninstall >/dev/null 2>&1 || true
        "$bin" daemon stop >/dev/null 2>&1 || true
    fi
fi
rm -f "$bin" "$prefix/share/bash-completion/completions/healix" "$prefix/share/zsh/site-functions/_healix" "$prefix/share/fish/vendor_completions.d/healix.fish"
rm -rf "$prefix/lib/healix"
echo "removed healix from $prefix"

if [ -n "${HEALIX_HOME:-}" ]; then
    set -- "$HEALIX_HOME"
elif [ $system = 1 ]; then
    set -- /var/lib/healix
    echo "what the service kept in .healix in the home directory of its account is not touched"
else
    case ${HOME:-} in
        /*) ;;
        *) echo "HOME is not set; configuration and data are not touched" >&2; exit 1 ;;
    esac
    home=${HOME%/}
    # As the program does: a relative path does not count.
    xdg() { case $1 in /*) echo "$1/healix" ;; *) echo "$home/$2/healix" ;; esac; }
    # The last four are from versions until 0.1.2.
    set -- "$home/.healix" "$(xdg "${XDG_CONFIG_HOME:-}" .config)" "$(xdg "${XDG_DATA_HOME:-}" .local/share)" \
        "$(xdg "${XDG_CACHE_HOME:-}" .cache)" "$(xdg "${XDG_STATE_HOME:-}" .local/state)"
fi

real() { CDPATH='' cd -- "$1" 2>/dev/null && pwd -P; }
case ${HOME:-} in /*) home=$(real "$HOME" || echo "${HOME%/}") ;; *) home='' ;; esac
# Whether a directory, with links resolved, is recognisably ours.
ours() {
    if grep -qs '"healix"' "$1/settings.json" "$1/config/settings.json"; then return 0; fi
    for f in config.toml config/config.toml healix.db data/healix.db; do
        if [ -e "$1/$f" ]; then return 0; fi
    done
    [ "$(basename "$1")" = healix ] || { [ -n "$home" ] && [ "$1" = "$home/.healix" ]; }
}
for d in "$@"; do
    [ "$d" = / ] || d=${d%/}
    [ -d "$d" ] || continue
    at=$(real "$d") || continue
    if [ $purge = 0 ]; then
        echo "kept $d"
        continue
    fi
    # Neither the root, nor the home directory or anything around it.
    case $home/ in
        "${at%/}"/*)
            echo "not deleted, because it is no directory of its own: $d" >&2
            continue
            ;;
    esac
    if [ "$at" != / ] && ours "$at"; then
        rm -rf -- "$at"
        if [ -L "$d" ]; then rm -f -- "$d"; fi
        echo "deleted $d"
    else
        echo "not deleted, because it does not look like a healix directory: $d" >&2
    fi
done
