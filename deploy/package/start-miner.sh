#!/usr/bin/env sh
# Usage: ./start-miner.sh <tadel1... address>
set -e
cd "$(dirname "$0")"
ADDR="${1:-}"
[ -n "$ADDR" ] || { echo "usage: $0 <your tadel1... address>"; exit 1; }
exec ./adel start --testnet --config node.toml --mine --mine-threads "${MINER_THREADS:-0}" --coinbase-address "$ADDR"
