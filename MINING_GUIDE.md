# BITGOLD — Mining Guide

> Mine BTG with your CPU using RandomX — ASIC-resistant, GPU-resistant

---

## How Mining Works

BITGOLD uses **RandomX**, the same algorithm as Monero. It is specifically designed to be efficient on general-purpose CPUs and inefficient on ASICs and GPUs, keeping mining accessible to everyone.

- **Block time:** 30 seconds
- **Block reward:** 50 BTG (halves every 210,000 blocks)
- **Difficulty adjustment:** every 144 blocks (~72 minutes)
- **Coinbase maturity:** 20 confirmations before you can spend rewards

---

## Step 1 — Download the Binary

Go to the [Releases page](../../releases) and download the binary for your OS:

| OS | File |
|---|---|
| Linux | `btg-linux-x86_64` |
| Windows | `btg-windows-x86_64.exe` |
| macOS | `btg-macos-x86_64` |

Make it executable (Linux/macOS):

```bash
chmod +x btg-linux-x86_64
mv btg-linux-x86_64 btg
```

On Windows, rename to `btg.exe` or just use it as downloaded.

---

## Step 2 — Create a Wallet

Your wallet address is where block rewards are sent. You must create one before mining.

```bash
./btg wallet --data-dir ./wallet new mywallet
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

Create a file called `node.toml` in the same folder as the `btg` binary:

```toml
[network]
listen_addr     = "0.0.0.0:30333"
bootstrap_peers = ["/ip4/217.160.248.238/tcp/30333"]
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
./btg start --config node.toml
```

You will see the terminal dashboard:

```
╔══════════════════════════════════════════════════════════════╗
║  BITGOLD Node  v0.1.0     [mainnet ]       PoW Phase          ║
╠══════════════════════════════════════════════════════════════╣
║  Height:  42            Best: 00000001ab3f…               ║
║  Supply:  2150.00000000 BTG  (0 txs in mempool / 0.0 KB)  ║
╠══════════════════════════════════════════════════════════════╣
║  Mining:  37,000,000 H/s      ETA: —                       ║
╠══════════════════════════════════════════════════════════════╣
║  Uptime:  0h 21m 05s              RPC: 127.0.0.1:8332          ║
╚══════════════════════════════════════════════════════════════╝
```

When you mine a block you will see:

```
INFO btg::node: local block confirmed height=43 hashrate=37028901
```

---

## Step 5 — Check Your Balance

Once you have mined some blocks and they have 20 confirmations (coinbase maturity), you can check your balance:

```bash
./btg wallet --data-dir ./wallet balance YOUR_ADDRESS --rpc-url http://127.0.0.1:8332
```

Output:
```
Address:     3Eske...
Confirmed:   150.00000000 BTG
Unconfirmed: 0.00000000 BTG
```

---

## Mining on Multiple Machines

You can mine from multiple PCs all pointing to the same bootstrap node.

Each miner needs its own `node.toml` with a unique P2P port and its own wallet address:

**Miner 1 (PC A):**
```toml
[network]
listen_addr     = "0.0.0.0:30333"
bootstrap_peers = ["/ip4/217.160.248.238/tcp/30333"]

[mining]
enabled          = true
threads          = 0
coinbase_address = "ADDRESS_OF_PC_A"
```

**Miner 2 (PC B):**
```toml
[network]
listen_addr     = "0.0.0.0:30333"
bootstrap_peers = ["/ip4/217.160.248.238/tcp/30333"]

[mining]
enabled          = true
threads          = 0
coinbase_address = "ADDRESS_OF_PC_B"
```

Each miner competes independently — whoever finds the valid nonce first gets the 50 BTG block reward.

---

## Running as a Background Service (Linux)

To keep mining even when your terminal is closed:

```bash
# Install as a user service
mkdir -p ~/.config/systemd/user

cat > ~/.config/systemd/user/btg-miner.service <<EOF
[Unit]
Description=BITGOLD Miner
After=network-online.target

[Service]
Type=simple
WorkingDirectory=/home/$USER/btg
ExecStart=/home/$USER/btg/btg start --config /home/$USER/btg/node.toml
Restart=on-failure
RestartSec=10

[Install]
WantedBy=default.target
EOF

systemctl --user daemon-reload
systemctl --user enable btg-miner
systemctl --user start btg-miner

# Check logs
journalctl --user -u btg-miner -f
```

---

## Mining Economics

| Block | Reward | Approximate date |
|---|---|---|
| 0 – 209,999 | 50 BTG | Now |
| 210,000 – 419,999 | 25 BTG | ~2 years |
| 420,000 – 629,999 | 12.5 BTG | ~4 years |
| 630,000 – 839,999 | 6.25 BTG | ~6 years |
| ... | halves every 210k blocks | ... |

At 30 seconds per block, one halving takes approximately **6.5 years**.

Total minable supply: **21,000,000 BTG** across 64 halvings.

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

The miner initializes RandomX which takes 10–30 seconds. Wait for the first hashrate reading to appear.

### `WARN invalid coinbase address, using burn address`

Your `coinbase_address` in `node.toml` is empty or wrong. The rewards are going to the burn address (lost). Set it to your wallet address from Step 2.

### How do I stop the node?

Press `Ctrl-C` in the terminal, or:
```bash
./btg stop --db-path ./data/chaindb
```

The node saves its state and shuts down cleanly.
