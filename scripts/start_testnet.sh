#!/usr/bin/env bash
set -euo pipefail

# ── Locate project root ───────────────────────────────────────────────────────
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
BINARY="$ROOT_DIR/target/debug/bgd"
DATA_ROOT="$ROOT_DIR/testnet-data"

# ── Colours ───────────────────────────────────────────────────────────────────
GRN='\033[0;32m'; YLW='\033[1;33m'; RED='\033[0;31m'; NC='\033[0m'

# ── Dependency check ──────────────────────────────────────────────────────────
if ! command -v tmux &>/dev/null; then
    echo -e "${RED}ERROR: tmux is required but not installed.${NC}"
    echo "  Ubuntu/Debian:  sudo apt-get install tmux"
    echo "  macOS:          brew install tmux"
    exit 1
fi

# ── Build ─────────────────────────────────────────────────────────────────────
echo -e "${YLW}==> Building BITGOLD node...${NC}"
cd "$ROOT_DIR"
cargo build

# ── Data directories ──────────────────────────────────────────────────────────
echo -e "${YLW}==> Creating testnet data directories...${NC}"
for i in 0 1 2 3; do
    mkdir -p "$DATA_ROOT/node$i"
done

# ── Kill any existing session ─────────────────────────────────────────────────
tmux kill-session -t bitgold-testnet 2>/dev/null || true

# ── Bootstrap peer multiaddrs ─────────────────────────────────────────────────
PEER0="/ip4/127.0.0.1/tcp/30333"
PEER1="/ip4/127.0.0.1/tcp/30334"
PEER2="/ip4/127.0.0.1/tcp/30335"

# Node commands using actual bgd CLI flags:
#   --db-path       RocksDB data directory
#   --rpc-addr      JSON-RPC listen address (host:port)
#   --listen-addr   P2P listen address (host:port)
#   --mine          enable CPU miner
#   --mine-threads  miner thread count
#   --peer          bootstrap peer multiaddr (repeatable)
#   --testnet       testnet mode

CMD0="$BINARY start --testnet \
  --db-path $DATA_ROOT/node0 \
  --rpc-addr 127.0.0.1:8001 \
  --listen-addr 0.0.0.0:30333 \
  --mine --mine-threads 1 \
  --peer $PEER1 --peer $PEER2"

CMD1="$BINARY start --testnet \
  --db-path $DATA_ROOT/node1 \
  --rpc-addr 127.0.0.1:8002 \
  --listen-addr 0.0.0.0:30334 \
  --mine --mine-threads 1 \
  --peer $PEER0 --peer $PEER2"

CMD2="$BINARY start --testnet \
  --db-path $DATA_ROOT/node2 \
  --rpc-addr 127.0.0.1:8003 \
  --listen-addr 0.0.0.0:30335 \
  --mine --mine-threads 1 \
  --peer $PEER0 --peer $PEER1"

CMD3="$BINARY start --testnet \
  --db-path $DATA_ROOT/node3 \
  --rpc-addr 127.0.0.1:8004 \
  --listen-addr 0.0.0.0:30336 \
  --peer $PEER0 --peer $PEER1 --peer $PEER2"

# ── Create 2x2 tmux grid ─────────────────────────────────────────────────────
#   pane 0 (top-left)  │  pane 1 (top-right)
#   ───────────────────┼──────────────────────
#   pane 2 (bot-left)  │  pane 3 (bot-right)
echo -e "${YLW}==> Launching 4-node testnet in tmux session 'bitgold-testnet'...${NC}"

tmux new-session  -d -s bitgold-testnet -x 240 -y 60
tmux split-window -h -t "bitgold-testnet:0.0"    # pane 0 → pane 0+1 side by side
tmux split-window -v -t "bitgold-testnet:0.0"    # split top-left  → pane 0 + pane 2
tmux split-window -v -t "bitgold-testnet:0.1"    # split top-right → pane 1 + pane 3

tmux send-keys -t "bitgold-testnet:0.0" "echo '=== NODE 0 | Miner | RPC :8001 ===' && $CMD0" Enter
tmux send-keys -t "bitgold-testnet:0.1" "echo '=== NODE 1 | Miner | RPC :8002 ===' && $CMD1" Enter
tmux send-keys -t "bitgold-testnet:0.2" "echo '=== NODE 2 | Miner | RPC :8003 ===' && $CMD2" Enter
tmux send-keys -t "bitgold-testnet:0.3" "echo '=== NODE 3 | RPC-only | RPC :8004 ===' && $CMD3" Enter

# ── Print info ────────────────────────────────────────────────────────────────
echo ""
echo -e "${GRN}================================================================${NC}"
echo -e "${GRN}  BITGOLD 4-Node Testnet — running${NC}"
echo -e "${GRN}================================================================${NC}"
printf "  Node 0  P2P: 0.0.0.0:30333   RPC: http://127.0.0.1:8001  [MINING]\n"
printf "  Node 1  P2P: 0.0.0.0:30334   RPC: http://127.0.0.1:8002  [MINING]\n"
printf "  Node 2  P2P: 0.0.0.0:30335   RPC: http://127.0.0.1:8003  [MINING]\n"
printf "  Node 3  P2P: 0.0.0.0:30336   RPC: http://127.0.0.1:8004  [RPC-only]\n"
echo ""
echo "  tmux controls:"
echo "    Detach:        Ctrl-b d"
echo "    Re-attach:     tmux attach -t bitgold-testnet"
echo "    Kill testnet:  tmux kill-session -t bitgold-testnet"
echo "    Navigate:      Ctrl-b arrow-key   |  Scroll: Ctrl-b [ (q to quit)"
echo ""
echo "  Quick queries (once a few blocks are mined):"
echo "    cargo run -p bgd-node     -- status --rpc-url http://127.0.0.1:8001"
echo "    cargo run -p bgd-explorer -- --rpc-url http://127.0.0.1:8001 chain"
echo "    cargo run -p bgd-explorer -- --rpc-url http://127.0.0.1:8001 block 0"
echo "    cargo run -p bgd-explorer -- --rpc-url http://127.0.0.1:8001 mempool"
echo ""
echo "  Faucet:"
echo "    cargo run -p bgd-faucet -- --rpc-url http://127.0.0.1:8001"
echo "    curl -s -X POST http://127.0.0.1:3030/faucet \\"
echo "         -H 'Content-Type: application/json' \\"
echo "         -d '{\"address\":\"<40-hex-char-address>\"}'"
echo ""
echo "  Benchmark:"
echo "    cargo run -p bgd-bench -- --rpc-url http://127.0.0.1:8001 --count 500"
echo ""
echo "  Genesis generator:"
echo "    cargo run -p bgd-genesis-gen -- --output-dir ./testnet-data"
echo -e "${GRN}================================================================${NC}"
echo ""

# ── Attach ────────────────────────────────────────────────────────────────────
tmux attach -t bitgold-testnet
