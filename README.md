# ADEL

> Post-Quantum Sound Money | ML-DSA-65 · BLAKE3 · RandomX

> **Implementation status:** the network runs on **Proof of Work only**. Proof of Stake and BFT finality are a design that is **not active**: no block is final, and confirmations are probabilistic, as in Bitcoin. Activating them will require a network upgrade. If emission ends before that, mining continues with fees as the only reward.

ADEL is a Layer-1 cryptocurrency built from the ground up with post-quantum cryptography. Every signature uses **ML-DSA-65** (FIPS 204, formerly CRYSTALS-Dilithium3), making it secure against both classical and quantum computers from day one.

---

## Key Features

| Feature | Detail |
|---|---|
| **Supply** | 17,000,000 ADEL hard cap |
| **Block reward** | 4.3125 ADEL → halves every 2,102,400 blocks (~2 years); emission ends after ~8 years |
| **Block time** | 30 seconds |
| **Finality** | Probabilistic (PoW). BFT checkpoints are planned |
| **Signatures** | ML-DSA-65 (FIPS 204, NIST Level 3) |
| **Hashing** | BLAKE3 (blocks, addresses, Merkle tree) |
| **PoW algorithm** | RandomX (CPU-friendly, ASIC-resistant) |
| **Fees** | 1 satoshi minimum · 30% burned permanently |
| **Phase 2 (planned)** | PoW→PoS transition when emission ends (block 8,409,600) |
| **PoS rewards (planned)** | 70% of fees distributed proportional to stake |

---

## Quick Start

### Download (pre-built binaries)

Go to [Releases](../../releases) and download the binary for your platform:

| Platform | File |
|---|---|
| Linux (x86_64) | `adel-linux-x86_64` |
| Windows (x86_64) | `adel-windows-x86_64.exe` |
| macOS (x86_64) | `adel-macos-x86_64` |

### Create a wallet

```bash
./adel wallet --data-dir ./wallet new mywallet
# Write down the 24-word seed — you will need it to recover funds
```

### Start mining

Create `node.toml`:

```toml
[network]
listen_addr     = "0.0.0.0:30333"
bootstrap_peers = ["/ip4/217.160.248.238/tcp/30333/p2p/12D3KooWD54zRPe7nFwCSpYsuZ5YLLndByTQUNCipLPH99PBpW3D"]

[storage]
db_path = "./data/chaindb"

[mining]
enabled          = true
threads          = 0
coinbase_address = "YOUR_ADDRESS_HERE"

[rpc]
enabled     = true
listen_addr = "127.0.0.1:8332"
```

Run the node:

```bash
./adel start --config node.toml
```

For a full mining guide see [MINING_GUIDE.md](MINING_GUIDE.md).

---

## Documentation

| Document | Description |
|---|---|
| [MINING_GUIDE.md](MINING_GUIDE.md) | How to mine ADEL step by step |
| [NODE_SETUP.md](NODE_SETUP.md) | Deploy a bootstrap node on a VPS |
| [USAGE.md](USAGE.md) | Full CLI reference and RPC API |
| [ARCHITECTURE.md](ARCHITECTURE.md) | Protocol design and technical specification |

---

## Build from Source

**Requirements:** Rust 1.82+, `build-essential`, `cmake`, `pkg-config`, `libssl-dev`

```bash
# Ubuntu/Debian
sudo apt-get install -y build-essential cmake pkg-config libssl-dev clang

# Clone and build
git clone https://github.com/adroloja/Adel
cd Adel
cargo build --release

./target/release/adel --version
```

> **Windows users:** build inside WSL2 (Ubuntu). Compilation from `/mnt/c/` (NTFS) fails due to Unix permission bits required by native dependencies. Copy the repo to `~/adel` inside WSL2 first.

---

## Network

| Parameter | Value |
|---|---|
| Mainnet P2P port | 30333 |
| Mainnet RPC port | 8332 |
| Testnet P2P port | 30334 |
| Bootstrap node | `/ip4/217.160.248.238/tcp/30333/p2p/12D3KooWD54zRPe7nFwCSpYsuZ5YLLndByTQUNCipLPH99PBpW3D` |
| Address format | `adel1…` (Bech32m, mainnet) |

---

## Protocol Overview

```
Phase 1 — Proof of Work
  Genesis → reward halves every ~2 years (4 eras) → 17M ADEL fully mined at ~8 years

Phase 2 — Proof of Stake (planned, not active yet)
  ≥100 validators register → PoS activates
  Validators earn 70% of fees proportional to stake
  30% of every fee is permanently burned (deflationary)
```

---

## License

MIT — see [LICENSE](LICENSE)
