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
    if [ $system = 1 ]; then "$bin" service uninstall --system >/dev/null 2>&1 || true; else "$bin" service uninstall >/dev/null 2>&1 || true; fi
    "$bin" daemon stop >/dev/null 2>&1 || true
fi
rm -f "$bin" "$prefix/share/bash-completion/completions/healix" "$prefix/share/zsh/site-functions/_healix" "$prefix/share/fish/vendor_completions.d/healix.fish"
rm -rf "$prefix/lib/healix"
echo "removed healix from $prefix"

if [ -n "${HEALIX_HOME:-}" ]; then
    set -- "$HEALIX_HOME"
elif [ $system = 1 ]; then
    set -- /var/lib/healix
else
    set -- "${XDG_CONFIG_HOME:-$HOME/.config}/healix" "${XDG_DATA_HOME:-$HOME/.local/share}/healix" "${XDG_CACHE_HOME:-$HOME/.cache}/healix" "${XDG_STATE_HOME:-$HOME/.local/state}/healix"
fi
for d in "$@"; do
    [ -d "$d" ] || continue
    if [ $purge = 1 ]; then
        # Only directories that are recognisably ours.
        if grep -qs '"healix"' "$d/settings.json" "$d/config/settings.json" ||
            [ -e "$d/config.toml" ] || [ -e "$d/config/config.toml" ] || [ -e "$d/healix.db" ] || [ -e "$d/data/healix.db" ] || [ "$(basename "$d")" = healix ]; then
            rm -rf "$d"
            echo "deleted $d"
        else
            echo "not deleted, because it does not look like a healix directory: $d" >&2
        fi
    else
        echo "kept $d"
    fi
done
