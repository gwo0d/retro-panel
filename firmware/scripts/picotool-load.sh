#!/bin/sh
# Cargo runner: load an ELF onto an RP2040 in BOOTSEL mode and run it.
#
# picotool is taken from $PICOTOOL, then PATH, then the newest copy the
# VS Code Raspberry Pi Pico extension installed under ~/.pico-sdk.
# Set PICOTOOL_DRY_RUN=1 to print the command instead of running it.
set -eu

if [ "$#" -lt 1 ]; then
    echo "usage: $0 <elf>" >&2
    exit 2
fi
elf=$1

picotool=${PICOTOOL:-}
if [ -z "$picotool" ]; then
    picotool=$(command -v picotool 2>/dev/null || true)
fi
if [ -z "$picotool" ]; then
    # The extension installs either <version>/picotool/picotool (current
    # layout, where <version>/picotool is a directory) or <version>/picotool.
    for candidate in $(ls -d "$HOME"/.pico-sdk/picotool/*/picotool/picotool \
        "$HOME"/.pico-sdk/picotool/*/picotool 2>/dev/null | sort -V); do
        if [ -f "$candidate" ] && [ -x "$candidate" ]; then
            picotool=$candidate
        fi
    done
fi
if [ -z "$picotool" ] || [ ! -f "$picotool" ] || [ ! -x "$picotool" ]; then
    echo "picotool not found: set PICOTOOL or install it" >&2
    exit 1
fi

# -u: skip unchanged sectors, -v: verify, -x: run after loading, -t elf.
set -- "$picotool" load -u -v -x -t elf "$elf"
if [ "${PICOTOOL_DRY_RUN:-0}" = 1 ]; then
    echo "$@"
else
    exec "$@"
fi
