# BITGOLD — VPS Node Setup Guide

> Deploy a permanent bootstrap node on a Linux VPS so other miners can connect to the network.

---

## Index

1. [Requirements](#1-requirements)
2. [Compile the binary in WSL2](#2-compile-the-binary-in-wsl2)
3. [Upload the binary to the VPS](#3-upload-the-binary-to-the-vps)
4. [Install and configure the node](#4-install-and-configure-the-node)
5. [Create the systemd service](#5-create-the-systemd-service)
6. [Open the P2P port in the firewall](#6-open-the-p2p-port-in-the-firewall)
7. [Verify the node is running](#7-verify-the-node-is-running)
8. [Connect a miner to the bootstrap node](#8-connect-a-miner-to-the-bootstrap-node)
9. [Administration commands](#9-administration-commands)
10. [Data persistence](#10-data-persistence)
11. [Troubleshooting](#11-troubleshooting)

---

## 1. Requirements

### VPS (bootstrap node, no mining)

| Resource | Minimum | Recommended |
|---|---|---|
| CPU | 1 vCPU | 2 vCPU |
| RAM | 1 GB | 2 GB |
| Disk | 20 GB SSD | 50 GB SSD |
| OS | Ubuntu 22.04 LTS | Ubuntu 22.04 LTS |
| Port | TCP 30333 public | TCP 30333 public |

> A node without mining uses ~400–600 MB RAM, <5% CPU at idle, and ~10 MB/day of disk.

### Development PC (Windows with WSL2)

- Windows 10/11 with **WSL2** installed (Ubuntu)
- **Rust** installed inside WSL2 via `rustup`
- ~4 GB of free space in the WSL2 home directory

---

## 2. Compile the Binary in WSL2

> **IMPORTANT:** compiling from `/mnt/c/` (NTFS) fails because native dependencies (`zstd-sys`, `rocksdb`) require Unix permission bits that NTFS does not support. Always compile from the WSL2 home directory (`~/`, ext4).

### 2.1 Install Rust in WSL2

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source $HOME/.cargo/env
```

### 2.2 Install system dependencies

```bash
sudo apt-get update
sudo apt-get install -y build-essential pkg-config libssl-dev clang cmake
```

### 2.3 Copy the project to the WSL2 home

```bash
cp -r /mnt/c/Users/YOUR_USERNAME/Desktop/Proyectos/bitgold ~/bitgold
cd ~/bitgold
```

### 2.4 Build in release mode

```bash
cargo build --release
```

Compilation takes 1–3 minutes. The binary is at:

```
~/bitgold/target/release/btg
```

Verify it works:

```bash
~/bitgold/target/release/btg --version
# btg 0.1.0
```

---

## 3. Upload the Binary to the VPS

From WSL2:

```bash
scp ~/bitgold/target/release/btg root@YOUR_VPS_IP:/tmp/btg
```

---

## 4. Install and Configure the Node

Connect to the VPS (`ssh root@YOUR_VPS_IP`) and run:

### 4.1 Install the binary

```bash
mv /tmp/btg /usr/local/bin/btg
chmod 755 /usr/local/bin/btg

# Verify
btg --version
```

### 4.2 Create a dedicated system user

```bash
useradd --system --no-create-home --shell /usr/sbin/nologin bitgold
```

### 4.3 Create directories

```bash
mkdir -p /etc/bitgold
mkdir -p /var/lib/bitgold
chown -R bitgold:bitgold /var/lib/bitgold
chown -R bitgold:bitgold /etc/bitgold
```

### 4.4 Create the configuration file

```bash
tee /etc/bitgold/node.toml > /dev/null <<'EOF'
[network]
listen_addr     = "0.0.0.0:30333"
bootstrap_peers = []
max_peers       = 128

[storage]
db_path = "./data/chaindb"

[mining]
enabled = false

[rpc]
enabled     = true
listen_addr = "127.0.0.1:8332"
EOF
```

---

## 5. Create the systemd Service

```bash
tee /etc/systemd/system/bitgold.service > /dev/null <<'EOF'
[Unit]
Description=BITGOLD Node
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=bitgold
Group=bitgold
WorkingDirectory=/var/lib/bitgold
ExecStart=/usr/local/bin/btg start --config /etc/bitgold/node.toml
Restart=on-failure
RestartSec=10
LimitNOFILE=65536
StandardOutput=journal
StandardError=journal
SyslogIdentifier=bitgold

[Install]
WantedBy=multi-user.target
EOF
```

> **CRITICAL:** `WorkingDirectory=/var/lib/bitgold` is mandatory.
> The node opens RocksDB at the relative path `./data/chaindb`.
> Without this field the `bitgold` user cannot create the directory.

Enable and start:

```bash
systemctl daemon-reload
systemctl enable bitgold
systemctl start bitgold
```

---

## 6. Open the P2P Port in the Firewall

### ufw (Ubuntu/Debian)

```bash
ufw allow 30333/tcp comment "BITGOLD P2P"
ufw status
```

### iptables (alternative)

```bash
iptables -A INPUT -p tcp --dport 30333 -j ACCEPT
```

> Also open port **30333 TCP** in your VPS provider's external firewall (IONOS, Hetzner, DigitalOcean control panel, etc.) if it has one.

Port **8332 (RPC)** must remain closed to the internet. Access it only from localhost (`127.0.0.1`).

---

## 7. Verify the Node is Running

### Live logs

```bash
journalctl -u bitgold -f
```

Expected output on a clean start:

```
INFO btg::node: no blocks found — inserting genesis block
INFO btg::node: genesis block inserted hash=93548e0b...
INFO bgd_network::swarm: listening addr=/ip4/0.0.0.0/tcp/30333
INFO bgd_rpc::server: JSON-RPC server listening on http://127.0.0.1:8332
INFO btg::node: BITGOLD node running. Press Ctrl-C to stop.
WARN libp2p_kad: Failed to trigger bootstrap: No known peers.  ← normal if you are the first node
```

### Query via RPC

```bash
curl -s -X POST http://127.0.0.1:8332 \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","method":"getchaininfo","params":[],"id":1}' | python3 -m json.tool
```

### Service status

```bash
systemctl status bitgold
```

---

## 8. Connect a Miner to the Bootstrap Node

On the mining PC, create `node.toml`:

```toml
[network]
listen_addr     = "0.0.0.0:30333"
bootstrap_peers = ["/ip4/YOUR_VPS_IP/tcp/30333"]
max_peers       = 128

[storage]
db_path = "./data/chaindb"

[mining]
enabled          = true
threads          = 0
coinbase_address = "YOUR_WALLET_ADDRESS"

[rpc]
enabled     = true
listen_addr = "127.0.0.1:8332"
```

Start the miner:

```bash
./btg start --config node.toml
```

The miner will connect to the VPS bootstrap node and start syncing. Once synced it will begin mining.

### Share the bootstrap address

The address other participants need is:

```
/ip4/YOUR_VPS_PUBLIC_IP/tcp/30333
```

The node's peer ID is shown in the logs at startup:

```
INFO bgd_network::swarm: P2P node started peer_id=12D3KooW...
```

The peer ID is stable across restarts because it is persisted in `data/node_identity.key`.

---

## 9. Administration Commands

### Service control

```bash
systemctl start bitgold       # start
systemctl stop bitgold        # stop
systemctl restart bitgold     # restart
systemctl status bitgold      # status
journalctl -u bitgold -f      # live logs
journalctl -u bitgold --since "1 hour ago"  # last hour of logs
```

### Update the binary (new version)

```bash
# In WSL2 on the development PC
cd ~/bitgold
cargo build --release
scp target/release/btg root@YOUR_VPS_IP:/tmp/btg

# On the VPS
systemctl stop bitgold
mv /tmp/btg /usr/local/bin/btg
chmod 755 /usr/local/bin/btg
systemctl start bitgold
journalctl -u bitgold -f
```

### Reset the chain (start from genesis)

```bash
systemctl stop bitgold
rm -rf /var/lib/bitgold/data
systemctl start bitgold
```

### Useful RPC queries

```bash
# Current chain height
curl -s -X POST http://127.0.0.1:8332 \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","method":"getblockcount","params":[],"id":1}'

# Chain info
curl -s -X POST http://127.0.0.1:8332 \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","method":"getchaininfo","params":[],"id":1}'

# Mempool status
curl -s -X POST http://127.0.0.1:8332 \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","method":"getmempoolinfo","params":[],"id":1}'
```

---

## 10. Data Persistence

All blockchain data is stored in RocksDB at:

```
/var/lib/bitgold/data/chaindb/
```

| What is persisted | Where |
|---|---|
| Full blocks | CF `blocks` |
| Height → hash index | CF `block_index` |
| Transactions | CF `transactions` |
| UTXO set | CF `utxo` |
| Address → UTXO index | CF `addr_utxo` |
| PoS validators | CF `validators` |
| Metadata (height, supply) | CF `metadata` |
| BFT checkpoints | CF `checkpoints` |
| Node P2P identity | `data/node_identity.key` |

When the node restarts, all data is preserved. The mempool (pending transactions) is in-memory only and is rebuilt from the network after restart.

### Backup

```bash
systemctl stop bitgold
tar -czf bitgold-backup-$(date +%Y%m%d).tar.gz /var/lib/bitgold/data/
systemctl start bitgold
```

---

## 11. Troubleshooting

### `Permission denied (os error 13)` on service start

**Cause:** missing `WorkingDirectory` in the systemd service, or the directory does not belong to the `bitgold` user.

```bash
# Check ownership
ls -la /var/lib/bitgold

# Fix if needed
chown -R bitgold:bitgold /var/lib/bitgold

# Check WorkingDirectory is set
grep WorkingDirectory /etc/systemd/system/bitgold.service
# must return: WorkingDirectory=/var/lib/bitgold
```

### Node starts but does not connect to peers

The `No known peers` warning is normal if you are the first node on the network. When other nodes start and point to your VPS, it disappears automatically.

If you have peers configured and they are not connecting:

```bash
# Verify the port is listening
ss -tlnp | grep 30333
# Must show: LISTEN ... 0.0.0.0:30333

# Test from outside (on another machine)
nc -zv YOUR_VPS_IP 30333
```

### Service fails in a restart loop

```bash
# See the last errors
journalctl -u bitgold -n 50 --no-pager

# Stop the restart loop
systemctl stop bitgold

# Test manually to see the real error
sudo -u bitgold /usr/local/bin/btg start --config /etc/bitgold/node.toml
```

### Compilation fails in WSL2 with `PermissionDenied` in zstd-sys

**Cause:** you are compiling from `/mnt/c/` (NTFS).

```bash
# Copy the project to WSL2 home (ext4) and compile from there
cp -r /mnt/c/Users/USERNAME/Desktop/Proyectos/bitgold ~/bitgold
cd ~/bitgold
cargo build --release
```

---

## Checklist

```
[ ] WSL2 installed with Ubuntu
[ ] Rust installed in WSL2 (rustup)
[ ] Project copied to ~/bitgold (NOT to /mnt/c/)
[ ] cargo build --release successful
[ ] Binary uploaded to VPS with scp
[ ] /usr/local/bin/btg with permissions 755
[ ] System user bitgold created
[ ] /var/lib/bitgold and /etc/bitgold created with chown bitgold:bitgold
[ ] /etc/bitgold/node.toml created with [network]/[storage]/[mining]/[rpc] sections
[ ] /etc/systemd/system/bitgold.service created with WorkingDirectory=/var/lib/bitgold
[ ] systemctl enable bitgold && systemctl start bitgold
[ ] TCP port 30333 open in ufw AND in the VPS provider's firewall panel
[ ] journalctl -u bitgold -f shows "BITGOLD node running"
[ ] curl to http://127.0.0.1:8332 responds to getchaininfo
```

---

*BITGOLD Node Setup Guide — v0.1.0 — 2026-03-18*
