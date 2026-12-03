#!/usr/bin/env bash
# Fails when a binary needs a newer glibc than allowed.
#   scripts/check-glibc.sh <binary> [max-version, default 2.30]
set -euo pipefail
binary=${1:?usage: check-glibc.sh <binary> [max-version]}
max=${2:-2.30}

needed=$(objdump -T "$binary" | grep -o 'GLIBC_[0-9][0-9.]*' | sed 's/GLIBC_//' | sort -uV | tail -1)
if [ -z "$needed" ]; then
    echo "no GLIBC symbol versions found in $binary" >&2
    exit 1
fi
echo "$binary needs glibc >= $needed (allowed: <= $max)"
if [ "$(printf '%s\n%s\n' "$needed" "$max" | sort -V | tail -1)" != "$max" ]; then
    echo "error: $binary references GLIBC_$needed, which is newer than $max" >&2
    objdump -T "$binary" | grep "GLIBC_$needed" | head -20 >&2
    exit 1
fi
