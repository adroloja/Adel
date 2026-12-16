# ADEL — Mining Guide

> Mine ADEL with your CPU using RandomX — ASIC-resistant, GPU-resistant

---

## How Mining Works

ADEL uses **RandomX**, the same algorithm as Monero. It is specifically designed to be efficient on general-purpose CPUs and inefficient on ASICs and GPUs, keeping mining accessible to everyone.

- **Block time:** 30 seconds
- **Block reward:** 4.3125 ADEL (halves every 2,102,400 blocks ≈ 2 years; emission ends at ~8 years)
- **Difficulty adjustment:** every block (moving average of the last 60)
- **Coinbase maturity:** 20 confirmations before you can spend rewards

---

## Step 1 — Download the Binary

Go to the [Releases page](../../releases) and download the binary for your OS:

| OS | File |
|---|---|
| Linux | `adel-linux-x86_64` |
| Windows | `adel-windows-x86_64.exe` |
| macOS | `adel-macos-x86_64` |

Make it executable (Linux/macOS):

```bash
chmod +x adel-linux-x86_64
mv adel-linux-x86_64 adel
```

On Windows, rename to `adel.exe` or just use it as downloaded.

---

## Step 2 — Create a Wallet

Your wallet address is where block rewards are sent. You must create one before mining.

```bash
./adel wallet --data-dir ./wallet new mywallet
```

This will:
1. Display a **24-word recovery seed** — write it down offline, never share it
2. Ask you to set a wallet password
3. Show your address

Example output:
```
  Label:        mywallet
  Address:      3EskeznYN4vsvFo3GLGpGnugfL3o15txH1hssNnPpHcXC3r5U95
  Hash (20 B):  d00954e294a0c2b395c02c8f3cea5e4851563568
  Wallet file:  ./wallet/wallet.dat
```

Save the address shown — you will use it in the config file.

> **Warning:** If you lose your seed words and wallet.dat you lose access to your funds permanently. There is no recovery service.

---

## Step 3 — Create the Config File

Create a file called `node.toml` in the same folder as the `adel` binary:

```toml
[network]
listen_addr     = "0.0.0.0:30333"
bootstrap_peers = ["/ip4/217.160.248.238/tcp/30333/p2p/12D3KooWD54zRPe7nFwCSpYsuZ5YLLndByTQUNCipLPH99PBpW3D"]
max_peers       = 128

[storage]
db_path = "./data/chaindb"

[mining]
enabled          = true
threads          = 0                  # 0 = use all CPU cores
coinbase_address = "YOUR_ADDRESS_HERE"  # paste your address from Step 2

[rpc]
enabled     = true
listen_addr = "127.0.0.1:8332"
```

Replace `YOUR_ADDRESS_HERE` with the address you got in Step 2.

**Threads setting:**

| `threads` value | Behavior |
|---|---|
| `0` | Use all available CPU cores (recommended) |
| `4` | Use exactly 4 cores |
| `2` | Use 2 cores (leaves resources for other tasks) |

---

## Step 4 — Start Mining

```bash
./adel start --config node.toml
```

You will see the terminal dashboard:

```
╔══════════════════════════════════════════════════════════════╗
║  ADEL Node  v0.1.0     [mainnet ]       PoW Phase          ║
╠══════════════════════════════════════════════════════════════╣
║  Height:  42            Best: 00000001ab3f…               ║
║  Supply:  2150.00000000 ADEL  (0 txs in mempool / 0.0 KB)  ║
╠══════════════════════════════════════════════════════════════╣
║  Mining:  1,200 H/s           ETA: —                       ║
╠══════════════════════════════════════════════════════════════╣
║  Uptime:  0h 21m 05s              RPC: 127.0.0.1:8332          ║
╚══════════════════════════════════════════════════════════════╝
```

When you mine a block you will see:

```
INFO adel::node: local block confirmed height=43 hashrate=1204
```

---

## Step 5 — Check Your Balance

Once you have mined some blocks and they have 20 confirmations (coinbase maturity), you can check your balance:

```bash
./adel wallet --data-dir ./wallet balance YOUR_ADDRESS --rpc-url http://127.0.0.1:8332
```

Output:
```
Address:     3Eske...
Confirmed:   150.00000000 ADEL
Unconfirmed: 0.00000000 ADEL
```

---

## Mining on Multiple Machines

You can mine from multiple PCs all pointing to the same bootstrap node.

Each miner needs its own `node.toml` with a unique P2P port and its own wallet address:

**Miner 1 (PC A):**
```toml
[network]
listen_addr     = "0.0.0.0:30333"
bootstrap_peers = ["/ip4/217.160.248.238/tcp/30333/p2p/12D3KooWD54zRPe7nFwCSpYsuZ5YLLndByTQUNCipLPH99PBpW3D"]

[mining]
enabled          = true
threads          = 0
coinbase_address = "ADDRESS_OF_PC_A"
```

**Miner 2 (PC B):**
```toml
[network]
listen_addr     = "0.0.0.0:30333"
bootstrap_peers = ["/ip4/217.160.248.238/tcp/30333/p2p/12D3KooWD54zRPe7nFwCSpYsuZ5YLLndByTQUNCipLPH99PBpW3D"]

[mining]
enabled          = true
threads          = 0
coinbase_address = "ADDRESS_OF_PC_B"
```

Each miner competes independently — whoever finds the valid nonce first gets the block reward (4.3125 ADEL in the first era).

---

## Running as a Background Service (Linux)

To keep mining even when your terminal is closed:

```bash
# Install as a user service
mkdir -p ~/.config/systemd/user

cat > ~/.config/systemd/user/adel-miner.service <<EOF
[Unit]
Description=ADEL Miner
After=network-online.target

[Service]
Type=simple
WorkingDirectory=/home/$USER/adel
ExecStart=/home/$USER/adel/adel start --config /home/$USER/adel/node.toml
Restart=on-failure
RestartSec=10

[Install]
WantedBy=default.target
EOF

systemctl --user daemon-reload
systemctl --user enable adel-miner
systemctl --user start adel-miner

# Check logs
journalctl --user -u adel-miner -f
```

---

## Mining Economics

| Era | Blocks | Years | Reward / block | Cumulative supply at era end |
|---|---|---|---|---|
| 0 | 0 – 2,102,399 | 0 – 2 | 4.31253168 ADEL | ~9,066,666 ADEL (53.3%) |
| 1 | 2,102,400 – 4,204,799 | 2 – 4 | 2.15626584 ADEL | ~13,600,000 ADEL (80.0%) |
| 2 | 4,204,800 – 6,307,199 | 4 – 6 | 1.07813292 ADEL | ~15,866,666 ADEL (93.3%) |
| 3 | 6,307,200 – 8,409,599 | 6 – 8 | 0.53906646 ADEL | 17,000,000 ADEL (100%) |
| — | 8,409,600 → | 8 → | 0 (fees only) | 17,000,000 ADEL |

Block 8,409,599 (the last emission block) also carries a 0.11744 ADEL rounding
bonus so total emission is **exactly** 17,000,000 ADEL.

At 30 seconds per block (2,880 blocks/day), one halving takes **2 years**.

Total minable supply: **17,000,000 ADEL**, fully mined after **~8 years**. After that, miners earn only fees until the PoS transition completes.

---

## Troubleshooting

### Node does not connect to peers

Check that port 30333 is open in your firewall:
```bash
# Linux (ufw)
sudo ufw allow 30333/tcp

# Check the bootstrap node is reachable
nc -zv 217.160.248.238 30333
```

### Mining shows 0 H/s for a long time

The miner initializes the RandomX cache (256 MiB, about a second) and the hashrate is sampled every 5 seconds. Wait for the first reading to appear.

The miner uses RandomX **fast mode** (2 GiB dataset, built in about a minute) when at least 3 GiB of memory are free: around **300 H/s per thread** on a modern desktop (≈7,600 H/s on 24 threads). With less memory, or with `--light-mining`, it uses light mode, about 6 times slower. Measure your machine with (`ADEL_FAST=1` for fast mode):

```bash
cargo run --release -p adel-consensus --example hashrate -- <threads> 15
```

### `WARN invalid coinbase address, using burn address`

Your `coinbase_address` in `node.toml` is empty or wrong. The rewards are going to the burn address (lost). Set it to your wallet address from Step 2.

### How do I stop the node?

Press `Ctrl-C` in the terminal, or:
```bash
./adel stop --db-path ./data/chaindb
```

The node saves its state and shuts down cleanly.
