#!/bin/sh
# Drop Ratspeak's udev rule from udev's memory once the package has removed it.
if command -v udevadm >/dev/null 2>&1; then
    udevadm control --reload-rules >/dev/null 2>&1 || true
fi
exit 0
