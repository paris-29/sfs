#!/usr/bin/env bash
# Summarises the fees in the logs of a devnet or a kept e2e run, in XLM:
#   KEEP=1 scripts/e2e.sh; scripts/fees.sh .sfs/e2e
set -euo pipefail
cat "${1:-.sfs/devnet}"/{node*/log,alice.log} 2>/dev/null | sed 's/\x1b\[[0-9;]*m//g' |
  sed -n 's/.*confirmed .*function="\([a-z_]*\)" fee=\([0-9]*\).*/\1 \2/p' | sort -k1,1 -k2,2n |
  awk '{ if ($1 != f) { out(); f = $1; n = 0 } v[++n] = $2 / 1e7 }
       function out() { if (n) printf "%-14s %4d calls   median %.7f   max %.7f\n", f, n, v[int((n + 1) / 2)], v[n] }
       END { out() }'
