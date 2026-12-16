# ADEL — Usage Guide

> Post-Quantum Sound Money | ML-DSA-65 + BLAKE3 + RandomX

> **Implementation status:** the network runs on **Proof of Work only**. Proof of Stake and BFT finality are a design that is **not active**: no block is final, and confirmations are probabilistic, as in Bitcoin. Activating them will require a network upgrade. If emission ends before that, mining continues with fees as the only reward.

---

## Index

1. [Prerequisites](#1-prerequisites)
2. [Build from source](#2-build-from-source)
3. [Quick start — single node](#3-quick-start--single-node)
4. [Wallet](#4-wallet)
5. [node.toml configuration file](#5-nodetoml-configuration-file)
6. [Mining](#6-mining)
7. [Staking and validators (PoS phase)](#7-staking-and-validators-pos-phase)
8. [JSON-RPC API reference](#8-json-rpc-api-reference)
9. [Protocol parameters](#9-protocol-parameters)
10. [Environment variables](#10-environment-variables)
11. [Troubleshooting](#11-troubleshooting)

---

## 1. Prerequisites

### System dependencies (Ubuntu/Debian)

```bash
sudo apt-get update
sudo apt-get install -y build-essential cmake pkg-config libssl-dev clang
```

### macOS

```bash
xcode-select --install
brew install cmake
```

### Rust (all platforms)

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source $HOME/.cargo/env
rustup update stable
```

---

## 2. Build from Source

```bash
git clone https://github.com/adroloja/Adel
cd Adel

# Release build (recommended for mining and production)
cargo build --release

# Verify
./target/release/adel --version
# adel 0.1.0
```

> **Windows:** build inside WSL2 from `~/adel` (ext4), not from `/mnt/c/` (NTFS).
> See [NODE_SETUP.md](NODE_SETUP.md) for the full WSL2 compilation guide.

---

## 3. Quick Start — Single Node

### 3.1 Create a wallet and get your mining address

```bash
./target/release/adel wallet --data-dir ./wallet new default
# Write down the 24-word seed — required for recovery
#
# Output:
#   Label:        default
#   Address:      3Eske...
#   Hash (20 B):  d00954e294a0c2b395c02c8f3cea5e4851563568
```

### 3.2 Start the node

```bash
# Full node without mining (sync only)
./target/release/adel start \
  --rpc-addr 127.0.0.1:8332 \
  --listen-addr 0.0.0.0:30333

# Node with mining enabled
./target/release/adel start \
  --rpc-addr 127.0.0.1:8332 \
  --listen-addr 0.0.0.0:30333 \
  --mine \
  --mine-threads 4 \
  --coinbase-address 3Eske...

# Connect to the bootstrap node
./target/release/adel start \
  --listen-addr 0.0.0.0:30333 \
  --peer /ip4/217.160.248.238/tcp/30333/p2p/12D3KooWD54zRPe7nFwCSpYsuZ5YLLndByTQUNCipLPH99PBpW3D \
  --mine \
  --coinbase-address YOUR_ADDRESS
```

### 3.3 Check status

```bash
./target/release/adel status --rpc-url http://127.0.0.1:8332

# Output:
# === ADEL Node Status ===
#   Height:    142
#   Best hash: 0000ab1f...
#   Phase:     PoW
#   Mempool:   3 txs (12480 bytes)
#   Min fee:   100 sat/kB
```

### 3.4 Stop the node

```bash
./target/release/adel stop --db-path ./data/chaindb
# or press Ctrl-C in the terminal
```

---

## 4. Wallet

The wallet uses **ML-DSA-65** (FIPS 204) for post-quantum signatures. The `wallet.dat` file is encrypted with Argon2id.

> **Warning:** you need BOTH the 24-word seed AND your password to open the wallet. Losing either means permanent loss of funds.

### 4.1 Create a new wallet

```bash
./target/release/adel wallet --data-dir ./wallet new default
```

### 4.2 Add another key to an existing wallet

```bash
./target/release/adel wallet --data-dir ./wallet new savings
# Will ask for the existing wallet's mnemonic + password
```

### 4.3 List addresses

```bash
./target/release/adel wallet --data-dir ./wallet list
# Asks for mnemonic + password
```

### 4.4 Check balance

```bash
./target/release/adel wallet --data-dir ./wallet \
  balance 3Eske... \
  --rpc-url http://127.0.0.1:8332

# Output:
# Address:     3Eske...
# Confirmed:   150.00000000 ADEL
# Unconfirmed: 0.00000000 ADEL
```

### 4.5 Send ADEL

```bash
./target/release/adel wallet --data-dir ./wallet send \
  --to RECIPIENT_ADDRESS \
  --amount 10.5 \
  --fee 0.0001 \
  --from-label default \
  --rpc-url http://127.0.0.1:8332
# Asks for mnemonic + password before signing
```

### 4.6 Transaction history

```bash
./target/release/adel wallet --data-dir ./wallet \
  history RECIPIENT_ADDRESS \
  --limit 50 \
  --rpc-url http://127.0.0.1:8332
```

### 4.7 Restore wallet from backup

```bash
./target/release/adel wallet --data-dir ./wallet \
  restore
# Asks for the 24 words and the wallet password (never pass them as arguments)
```

---

## 5. node.toml Configuration File

The node automatically looks for `node.toml` in `<db-path>/../node.toml`, or you can specify it with `--config /path/node.toml`. CLI flags override TOML values if both are provided.

### Full example

```toml
# node.toml — ADEL node configuration

[network]
# P2P listen address (0.0.0.0 = all interfaces)
listen_addr     = "0.0.0.0:30333"
# Bootstrap peers in libp2p multiaddr format
bootstrap_peers = [
    "/ip4/217.160.248.238/tcp/30333/p2p/12D3KooWD54zRPe7nFwCSpYsuZ5YLLndByTQUNCipLPH99PBpW3D",
]
# Maximum total peer connections
max_peers       = 128

[storage]
# RocksDB data directory
db_path = "./data/chaindb"

[mining]
# Enable the CPU miner
enabled          = true
# Number of threads (0 = all available CPUs)
threads          = 0
# Coinbase reward address (adel1..., tadel1... on testnet)
# If empty, rewards go to the burn address (lost)
coinbase_address = "YOUR_ADDRESS_HERE"

[rpc]
# Enable the JSON-RPC HTTP server
enabled     = true
# Listen address — use 127.0.0.1 for local only
listen_addr = "127.0.0.1:8332"

[consensus]
# Minimum stake to register as validator (satoshis)
# Default: 1,000 ADEL = 100,000,000,000 satoshis
min_validator_stake = 100000000000
```

### Start with config file

```bash
./target/release/adel start --config /etc/adel/node.toml
```

---

## 6. Mining

### Emission schedule

| Phase | Condition | Reward |
|---|---|---|
| **PoW** | Block 0 – 8,409,599 (~8 years, 17M ADEL) | 4.3125 ADEL → halves every 2,102,400 blocks (~2 years) |
| **Transition** | ≥100 validators registered | PoW + BFT simultaneously |
| **PoS** | After 100-block overlap window | Fees only (30% burned, 70% to validators) |

### Coinbase maturity

Coinbase outputs require **20 confirmations** before they can be spent (`COINBASE_MATURITY = 20 blocks`).

### Halving schedule

```
Block 0           → 4.31253168 ADEL / block   (years 0–2)
Block 2,102,400   → 2.15626584 ADEL / block   (years 2–4)
Block 4,204,800   → 1.07813292 ADEL / block   (years 4–6)
Block 6,307,200   → 0.53906646 ADEL / block   (years 6–8)
Block 8,409,600   → 0 (emission complete: 17,000,000 ADEL)
```

### Difficulty

- Adjusts on **every block** (LWMA over the last 60 blocks)
- For large payments wait **60 confirmations** (~30 minutes) while network hashrate is low
- Target: one block every **30 seconds**
- Genesis difficulty: `U256::MAX >> 15` (~32,768 RandomX light-mode hashes, ~30 s on a 24-thread desktop at ~1,200 H/s)
- Every node recomputes the expected target from chain history; blocks declaring any other target are rejected

---

## 7. Staking and Validators (PoS Phase)

> Not active yet: these commands describe the planned design.

The PoS transition activates automatically when:
1. Emission has ended (block 8,409,600 — all 17,000,000 ADEL mined)
2. At least **100 validators** have registered during the transition window

### Register as validator

> Requires a minimum stake of **1,000 ADEL**.

```bash
./target/release/adel stake \
  --rpc-url http://127.0.0.1:8332 \
  register \
  --amount 2500.0 \
  --reward-address YOUR_ADDRESS
```

### Check validator status

```bash
./target/release/adel stake \
  --rpc-url http://127.0.0.1:8332 \
  status
```

### Begin unstaking

```bash
./target/release/adel stake \
  --rpc-url http://127.0.0.1:8332 \
  unregister
# Stake is released after UNSTAKING_PERIOD = 14,400 blocks (~5 days)
```

### Slashing conditions

| Infraction | Penalty | Status after slash |
|---|---|---|
| Double-sign BFT vote | 10% of stake burned | Removed (permanent) |
| Downtime (100 missed blocks) | 1% of stake burned | Active (warning) |

### PoS Rewards

No new ADEL is minted in PoS. Validators earn from transaction fees:

```
validator_pool = floor(total_block_fees * 0.70)  ← split proportional to stake
burned         = total_block_fees * 0.30          ← permanently destroyed
```

---

## 8. JSON-RPC API Reference

All methods are called with `POST /` and a JSON-RPC 2.0 body.

**Request format:**
```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "method_name",
  "params": [...]
}
```

---

### Chain methods

#### `getblockcount`
```bash
curl -s -X POST http://127.0.0.1:8332 \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"getblockcount","params":[]}'
# {"jsonrpc":"2.0","id":1,"result":142}
```

#### `getchaininfo`
```bash
curl -s -X POST http://127.0.0.1:8332 \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"getchaininfo","params":[]}'
```
```json
{
  "chain": "adel",
  "blocks": 142,
  "best_block_hash": "0000ab1f...",
  "difficulty": "00000fff...",
  "phase": "PoW"
}
```

#### `getblock`
```bash
# By height
curl -s -X POST http://127.0.0.1:8332 \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"getblock","params":["100"]}'

# By hash
curl -s -X POST http://127.0.0.1:8332 \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"getblock","params":["0000ab1f..."]}'
```

#### `getblockhash`
```bash
curl -s -X POST http://127.0.0.1:8332 \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"getblockhash","params":[100]}'
```

#### `getrawtransaction`
```bash
curl -s -X POST http://127.0.0.1:8332 \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"getrawtransaction","params":["TXID_HEX"]}'
```

---

### Mempool methods

#### `getmempoolinfo`
```bash
curl -s -X POST http://127.0.0.1:8332 \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"getmempoolinfo","params":[]}'
# {"tx_count":3,"total_bytes":24000,"min_fee_rate":1}
```

#### `sendrawtransaction`
```bash
curl -s -X POST http://127.0.0.1:8332 \
  -H 'Content-Type: application/json' \
  -d '{
    "jsonrpc": "2.0",
    "id": 1,
    "method": "sendrawtransaction",
    "params": ["TX_HEX", ["PUBKEY_HEX"]]
  }'
# params[0]: bincode-serialized transaction in hex
# params[1]: array of ML-DSA-65 public keys in hex (for signature verification)
```

---

### Address methods

#### `getaddressbalance`
```bash
curl -s -X POST http://127.0.0.1:8332 \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"getaddressbalance","params":["ADDR_40_HEX"]}'
# {"address":"a1b2...","confirmed":5000000000,"unconfirmed":0}
# Values are in satoshis — divide by 100,000,000 for ADEL
```

#### `getaddressutxos`
```bash
curl -s -X POST http://127.0.0.1:8332 \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"getaddressutxos","params":["ADDR_40_HEX"]}'
```
```json
[
  {"txid":"aabb...","output_idx":0,"amount":5000000000},
  {"txid":"ccdd...","output_idx":1,"amount":2500000000}
]
```

#### `getaddresstxs`
```bash
curl -s -X POST http://127.0.0.1:8332 \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"getaddresstxs","params":["ADDR_40_HEX",100]}'
# params[1]: number of recent blocks to scan (default 100)
```

---

### Mining methods

#### `getmininginfo`
```bash
curl -s -X POST http://127.0.0.1:8332 \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"getmininginfo","params":[]}'
```
```json
{
  "blocks": 142,
  "difficulty_target": "00000fff...",
  "mining": true,
  "block_time_secs": 30
}
```

---

### Validator methods

#### `getvalidators`
```bash
curl -s -X POST http://127.0.0.1:8332 \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"getvalidators","params":[]}'
```

---

## 9. Protocol Parameters

| Parameter | Value |
|---|---|
| Max supply | 17,000,000 ADEL |
| Smallest unit | 1 satoshi = 10⁻⁸ ADEL |
| Initial block reward | 4.31253168 ADEL |
| Halving interval | 2,102,400 blocks (~2 years) |
| Emission end | Block 8,409,600 (~8 years) |
| Block time target | 30 seconds |
| Difficulty adjustment | Every block (LWMA, 60 blocks) |
| Max block size | 2 MiB |
| Coinbase maturity | 20 confirmations |
| Min tx fee | 1 satoshi |
| Fee burned | 30% permanently |
| BFT finality | Every 5 blocks (~2.5 min) |
| BFT quorum | ⌈2/3 × N⌉ votes |
| Min validator stake | 1,000 ADEL |
| Max validators | 1,024 |
| Unstaking period | 14,400 blocks (~5 days) |
| Min validators for PoS | 100 |
| P2P port (mainnet) | 30333 |
| RPC port (mainnet) | 8332 |
| Signature algorithm | ML-DSA-65 (FIPS 204) |
| Hash function | BLAKE3 (256 bits) |
| PoW algorithm | RandomX (CPU-optimized) |
| Address format | Bech32m, prefix `adel1` |

---

## 10. Environment Variables

| Variable | CLI equivalent | Description |
|---|---|---|
| `ADEL_CONFIG` | `--config` | Path to `node.toml` |
| `RUST_LOG` | `--log-level` | Log level (`trace/debug/info/warn/error`) |

### RUST_LOG examples

```bash
# Info level (default)
RUST_LOG=info ./target/release/adel start --config node.toml

# Debug networking only
RUST_LOG=adel_network=debug ./target/release/adel start --config node.toml

# Verbose (trace everything)
RUST_LOG=trace ./target/release/adel start --config node.toml

# Minimal (warnings only)
RUST_LOG=warn ./target/release/adel start --config node.toml
```

---

## 11. Troubleshooting

### Node does not connect to peers

```bash
# Check that P2P port is listening
ss -tlnp | grep 30333

# Test bootstrap node reachability
nc -zv 217.160.248.238 30333

# Open port in firewall (Linux ufw)
sudo ufw allow 30333/tcp
```

### `WARN invalid coinbase address, using burn address`

Your `coinbase_address` in `node.toml` is invalid or empty. Rewards are going to the burn address (permanently lost). Set it to your wallet address from `adel wallet new`.

### `Permission denied (os error 13)` when running as service

The node opens RocksDB at a relative path `./data/chaindb`. The systemd service must have `WorkingDirectory` set. See [NODE_SETUP.md](NODE_SETUP.md).

### `wallet.dat not found`

The wallet file must exist to open the wallet. You cannot restore from seed words alone — the seed protects the keys but the `wallet.dat` file is also required. Always keep backups of both.

### Reset the chain and start fresh

```bash
rm -rf ./data/chaindb
```

The node will insert the genesis block again on next start.

### Compilation fails in WSL2 with permission errors

You are compiling from `/mnt/c/` (NTFS). Copy the project to WSL2's home filesystem first:

```bash
cp -r /mnt/c/Users/USERNAME/Desktop/Proyectos/adel ~/adel
cd ~/adel
cargo build --release
```

---

*ADEL Usage Guide — v0.1.0 — 2026-03-18*
