# BITGOLD — Frontend Specification for AI Designer

> This document contains everything needed to build the public-facing website and block
> explorer for the BITGOLD cryptocurrency. Read it completely before writing any code.

---

## Table of Contents

1. [Project Overview](#1-project-overview)
2. [Infrastructure & URL Structure](#2-infrastructure--url-structure)
3. [JSON-RPC API — Complete Reference](#3-json-rpc-api--complete-reference)
4. [Critical Quirks & Gotchas](#4-critical-quirks--gotchas)
5. [Address Format Explained](#5-address-format-explained)
6. [Website: Landing Page (`/`)](#6-website-landing-page-)
7. [Website: Block Explorer (`/explorer/`)](#7-website-block-explorer-explorer)
8. [Design System](#8-design-system)
9. [Files to Create](#9-files-to-create)
10. [Nginx Config](#10-nginx-config)

---

## 1. Project Overview

**BITGOLD (BTG)** is a post-quantum cryptocurrency written in Rust.

| Property | Value |
|---|---|
| Ticker | BTG |
| Max supply | 21,000,000 BTG |
| Unit | 1 BTG = 100,000,000 satoshis |
| Block time | 30 seconds |
| Block reward | 50 BTG (halves every 210,000 blocks) |
| Difficulty adjustment | Every 144 blocks (~72 min) |
| BFT finality | Every 5 blocks (~2.5 min) |
| Consensus Phase 1 | PoW (RandomX) |
| Consensus Phase 2 | PoS (when 21M BTG mined) |
| Signature algorithm | CRYSTALS-Dilithium3 (post-quantum) |
| Hash function | BLAKE3 |
| Address prefix | `btg1…` (mainnet), `tbtg1…` (testnet) |
| Address encoding | Bech32m |
| Fee | Minimum 1 satoshi; 30% of fee burned |
| P2P port | 30333 |
| RPC port | 8332 (localhost only) |
| Bootstrap node IP | 217.160.248.238 |

---

## 2. Infrastructure & URL Structure

### Physical setup

```
Internet → nginx (port 80/443) → static files  (HTML/CSS/JS)
                               → /api  (proxy to 127.0.0.1:8332)
```

The BITGOLD node runs on the VPS at `127.0.0.1:8332`. It is **never exposed directly to the
internet**. nginx acts as a reverse proxy: all frontend calls go to `/api`, and nginx forwards
them to `http://127.0.0.1:8332`.

### URL layout

| URL | Content |
|---|---|
| `https://bitgold.example.com/` | Landing page |
| `https://bitgold.example.com/explorer/` | Block explorer |
| `https://bitgold.example.com/api` | RPC proxy (POST only) |
| `https://bitgold.example.com/api/health` | Health check (GET) |

### Making an API call from JavaScript

```js
async function rpc(method, params = []) {
  const res = await fetch('/api', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ jsonrpc: '2.0', method, params, id: 1 })
  });
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  const json = await res.json();
  if (json.error) throw new Error(json.error.message);
  return json.result;
}
```

Every successful response has:
```json
{ "jsonrpc": "2.0", "id": 1, "result": <data> }
```

Every error response has:
```json
{ "jsonrpc": "2.0", "id": 1, "error": { "code": -32001, "message": "block not found" } }
```

---

## 3. JSON-RPC API — Complete Reference

All calls are `POST /api` with `Content-Type: application/json`.

---

### 3.1 `getblockcount`

Returns the current best chain height (number of blocks minus 1).

**Request:**
```json
{ "jsonrpc": "2.0", "method": "getblockcount", "params": [], "id": 1 }
```

**Response `result`:** `number` (u64)
```json
{ "result": 4821 }
```

---

### 3.2 `getblockhash`

Returns the block hash at a given height.

**Request:**
```json
{ "jsonrpc": "2.0", "method": "getblockhash", "params": [4821], "id": 1 }
```

- `params[0]`: height as a **JSON number** (integer)

**Response `result`:** `string` (64-char hex)
```json
{ "result": "a3f1c2d4e5b6a7890123456789abcdef..." }
```

**Error:** `-32001 block not found at height`

---

### 3.3 `getblock`

Returns full block information. Accepts either a 64-char hex hash OR a height string.

**Request (by hash):**
```json
{ "jsonrpc": "2.0", "method": "getblock", "params": ["a3f1c2d4..."], "id": 1 }
```

**Request (by height — pass height as a STRING, not a number):**
```json
{ "jsonrpc": "2.0", "method": "getblock", "params": ["4821"], "id": 1 }
```

- `params[0]`: either a 64-char hex hash OR a height number encoded as a string

**Response `result`:** `BlockInfo` object

```json
{
  "hash":          "a3f1c2d4e5b6...",
  "height":        4821,
  "timestamp":     1742300123,
  "tx_count":      3,
  "size":          1248,
  "miner":         "abcd1234ef5678...",
  "prev_hash":     "00c3d4e5f6a7...",
  "merkle_root":   "ff112233445566...",
  "confirmations": 12
}
```

| Field | Type | Notes |
|---|---|---|
| `hash` | string hex-32 | Block hash |
| `height` | u64 | Block height |
| `timestamp` | u64 | Unix timestamp (seconds) |
| `tx_count` | u32 | Number of transactions **including coinbase** |
| `size` | u32 | Approximate block size in bytes |
| `miner` | string hex-20 | 20-byte recipient hash of coinbase output (NOT bech32) |
| `prev_hash` | string hex-32 | Previous block hash |
| `merkle_root` | string hex-32 | Merkle root of transactions |
| `confirmations` | u32 | `best_height - block_height + 1` |

**⚠️ IMPORTANT:** `getblock` does NOT return a list of transaction IDs.
It only returns `tx_count`. There is currently no API method to get the
list of txids within a block. Design the UI to show tx count, not a clickable list.

**Error:** `-32001 block not found`

---

### 3.4 `getchaininfo`

Returns overall chain state.

**Request:**
```json
{ "jsonrpc": "2.0", "method": "getchaininfo", "params": [], "id": 1 }
```

**Response `result`:** `ChainInfo` object

```json
{
  "chain":           "bitgold",
  "blocks":          4821,
  "best_block_hash": "a3f1c2d4e5b6...",
  "difficulty":      "003fffff...",
  "median_time":     1742300123,
  "chain_work":      "0x00",
  "phase":           "PoW"
}
```

| Field | Type | Notes |
|---|---|---|
| `chain` | string | Always `"bitgold"` |
| `blocks` | u64 | Current best height |
| `best_block_hash` | string hex-32 | Tip block hash |
| `difficulty` | string hex-32 | Current difficulty target as big-endian hex U256 |
| `median_time` | u64 | Current Unix time (seconds) from server |
| `chain_work` | string | Always `"0x00"` (not yet implemented) |
| `phase` | string | `"PoW"` or `"PoS"` |

**⚠️ IMPORTANT:** `getchaininfo` does NOT return `total_supply`.
To compute the displayed supply, use this formula client-side based on `blocks`:

```js
// Client-side supply estimation (approximate)
function estimatedSupply(height) {
  // 50 BTG per block for the first 210,000 blocks
  // Halves every 210,000 blocks, max 21M
  const HALVING = 210_000;
  const INITIAL = 50;
  let supply = 0;
  let reward = INITIAL;
  let remaining = height;
  while (remaining > 0 && reward > 0) {
    const inEpoch = Math.min(remaining, HALVING);
    supply += inEpoch * reward;
    remaining -= inEpoch;
    reward /= 2;
  }
  return Math.min(supply, 21_000_000);
}
```

---

### 3.5 `getrawtransaction`

**⚠️ CRITICAL — THIS METHOD DOES NOT RETURN A JSON OBJECT.**

It returns the raw bincode-serialized transaction as a **hex string**. The frontend
cannot decode this without a Rust/WASM decoder. **Do not try to parse the result.**

**Request:**
```json
{ "jsonrpc": "2.0", "method": "getrawtransaction", "params": ["txid_hex"], "id": 1 }
```

**Response `result`:** `string` (hex-encoded binary blob)
```json
{ "result": "0001020304..." }
```

**How to use it in the explorer:** Only use this to verify a txid exists.
Display the txid and a note "Transaction data available via RPC".
Do not attempt to decode inputs/outputs from this hex blob client-side.

---

### 3.6 `sendrawtransaction`

Submits a raw transaction to the mempool.

**Request:**
```json
{
  "jsonrpc": "2.0",
  "method": "sendrawtransaction",
  "params": ["<hex_encoded_bincode_tx>", ["<pubkey_hex_1>", "<pubkey_hex_2>"]],
  "id": 1
}
```

- `params[0]`: hex-encoded bincode-serialized transaction (required)
- `params[1]`: array of hex-encoded Dilithium3 public keys (optional, can omit)

**Response `result`:** `string` (hex txid)
```json
{ "result": "a1b2c3d4..." }
```

**Errors:**
- `-32010`: invalid transaction (fee too low, double spend, bad signature, etc.)

---

### 3.7 `getmempoolinfo`

Returns mempool statistics.

**Request:**
```json
{ "jsonrpc": "2.0", "method": "getmempoolinfo", "params": [], "id": 1 }
```

**Response `result`:**
```json
{
  "tx_count":     42,
  "total_bytes":  86016,
  "min_fee_rate": 1
}
```

| Field | Type | Notes |
|---|---|---|
| `tx_count` | usize | Number of pending transactions |
| `total_bytes` | usize | Total size of mempool in bytes |
| `min_fee_rate` | u64 | Minimum fee rate in satoshis |

---

### 3.8 `getmempool`

Returns list of txids in the mempool, ordered by fee rate (highest first).

**Request:**
```json
{ "jsonrpc": "2.0", "method": "getmempool", "params": [], "id": 1 }
```

**Response `result`:** `string[]` (hex txids)
```json
{ "result": ["a1b2c3d4...", "e5f6a7b8...", "..."] }
```

**Note:** This method is called `getmempool`, NOT `getrawmempool`.

---

### 3.9 `getaddressbalance`

Returns the confirmed balance of an address.

**⚠️ IMPORTANT:** This method takes a **20-byte hex address** (40 hex chars),
NOT a bech32 string like `btg1…`. You must decode the bech32 address first
(see Section 5 for how to do this).

**Request:**
```json
{ "jsonrpc": "2.0", "method": "getaddressbalance", "params": ["abcdef1234567890abcdef1234567890abcdef12"], "id": 1 }
```

- `params[0]`: 40-char hex string (20 bytes = address hash)

**Response `result`:** `BalanceInfo`
```json
{
  "address":     "abcdef1234567890...",
  "confirmed":   500000000,
  "unconfirmed": 0
}
```

| Field | Type | Notes |
|---|---|---|
| `address` | string hex-20 | Echo of the input |
| `confirmed` | u64 | Balance in **satoshis** |
| `unconfirmed` | u64 | Always `0` (mempool balance not tracked yet) |

---

### 3.10 `getaddressutxos`

Returns all unspent outputs for an address.

**⚠️ Same as above: takes 20-byte hex, not bech32.**

**Request:**
```json
{ "jsonrpc": "2.0", "method": "getaddressutxos", "params": ["abcdef1234567890abcdef1234567890abcdef12"], "id": 1 }
```

**Response `result`:** `AddressUtxoEntry[]`
```json
[
  { "txid": "a1b2c3d4...", "output_idx": 0, "amount": 500000000 },
  { "txid": "e5f6a7b8...", "output_idx": 1, "amount": 250000000 }
]
```

| Field | Type | Notes |
|---|---|---|
| `txid` | string hex-32 | Transaction ID |
| `output_idx` | u32 | Output index within the transaction |
| `amount` | u64 | Amount in **satoshis** |

---

### 3.11 `getaddresstxs`

Returns transaction history for an address (last N blocks).

**⚠️ Same as above: takes 20-byte hex, not bech32.**

**Request:**
```json
{ "jsonrpc": "2.0", "method": "getaddresstxs", "params": ["abcdef...", 100], "id": 1 }
```

- `params[0]`: 40-char hex address
- `params[1]`: limit (number of last blocks to search, default 100)

**Response `result`:** `TxHistoryEntry[]`
```json
[
  { "txid": "a1b2c3d4...", "block_height": 4800, "amount_delta": 500000000 },
  { "txid": "e5f6a7b8...", "block_height": 4750, "amount_delta": -100000000 }
]
```

| Field | Type | Notes |
|---|---|---|
| `txid` | string hex-32 | Transaction ID |
| `block_height` | u64 | Block where this tx was confirmed |
| `amount_delta` | i64 | Signed: positive = received, negative = sent (satoshis) |

---

### 3.12 `getmininginfo`

Returns current mining statistics.

**Request:**
```json
{ "jsonrpc": "2.0", "method": "getmininginfo", "params": [], "id": 1 }
```

**Response `result`:** `MiningInfo`
```json
{
  "blocks":             4821,
  "difficulty_target":  "003fffff...",
  "network_hashps":     37000000,
  "mining":             true,
  "block_time_secs":    30
}
```

| Field | Type | Notes |
|---|---|---|
| `blocks` | u64 | Current height |
| `difficulty_target` | string hex-32 | Current PoW target (big-endian U256) |
| `network_hashps` | u64 | Rolling hashrate in H/s |
| `mining` | bool | Whether THIS node is mining |
| `block_time_secs` | u64 | Target block time (always 30) |

---

### 3.13 `getvalidators`

Returns all PoS validators (only relevant once supply reaches 21M BTG).

**Request:**
```json
{ "jsonrpc": "2.0", "method": "getvalidators", "params": [], "id": 1 }
```

**Response `result`:** `ValidatorEntry[]`
```json
[
  {
    "pubkey_hash":    "abcdef1234567890...",
    "stake":          100000000000,
    "status":         "active",
    "registered_at":  1000,
    "blocks_proposed": 42,
    "reward_address": "fedcba0987654321..."
  }
]
```

| Field | Type | Notes |
|---|---|---|
| `pubkey_hash` | string hex-20 | Validator identity (pubkey hash) |
| `stake` | u64 | Staked amount in satoshis |
| `status` | string | `"active"`, `"jailed"`, `"unstaking"`, `"removed"` |
| `registered_at` | u64 | Block height when registered |
| `blocks_proposed` | u64 | Total blocks proposed by this validator |
| `reward_address` | string hex-20 | Address where rewards are sent |

---

### 3.14 `getvalidatorinfo`

Returns info for a single validator.

**Request:**
```json
{ "jsonrpc": "2.0", "method": "getvalidatorinfo", "params": ["abcdef1234567890abcdef1234567890abcdef12"], "id": 1 }
```

**Response `result`:** Single `ValidatorEntry` (same structure as above)

**Error:** `-32001 validator not found`

---

### 3.15 `GET /api/health`

Simple liveness check (HTTP GET, not JSON-RPC).

**Response:**
```json
{ "status": "ok", "height": 4821 }
```

---

## 4. Critical Quirks & Gotchas

Read this section carefully. These are bugs/limitations that WILL break your frontend if you ignore them.

### 4.1 No peer info endpoint

There is **no `getpeerinfo` method**. Do not call it. The network peer count is not
available via RPC. Hide the "Peers" stat card or show "—".

### 4.2 `getblock` has no transaction list

`getblock` returns `tx_count` (a number) but **not the list of txids**.
You cannot show clickable transaction links on the block detail page from `getblock` alone.
Design the block detail page to show the count only, with a note like:
"This block contains N transactions. Use `getrawtransaction` via CLI to inspect them."

### 4.3 `getrawtransaction` returns binary, not JSON

The result is a hex-encoded bincode blob, unreadable by JavaScript.
**Do not display "inputs" or "outputs" from this method.**
The transaction detail page should only show:
- TXID
- Whether it appears in mempool or a block
- If in a block: block height/hash + confirmations

### 4.4 Address endpoints need 20-byte hex, not bech32

If a user searches for `btg1qxy2kgdygjrsqtzq2n0yrf2493p83kkfjhx0wlh`, you must:
1. Decode the bech32m address to extract the 20-byte witness program
2. Encode those 20 bytes as a 40-char hex string
3. Pass THAT hex string to `getaddressbalance`, `getaddressutxos`, `getaddresstxs`

Use the `@scure/base` library or implement bech32m decoding.
See Section 5 for details.

### 4.5 `total_supply` is not in any API response

Compute it client-side using `getchaininfo.blocks` with the `estimatedSupply(height)`
function shown in Section 3.4.

### 4.6 `miner` field in `getblock` is a 20-byte hex, not bech32

To show a user-friendly address, convert it with bech32m encoding:
`hex20bytes → bech32m encode with HRP "btg"`.

### 4.7 Rate limiting

The node allows max 100 requests/second. Do not poll faster than 1 request/2 seconds
per endpoint. Use a 30-second auto-refresh interval for live data.

### 4.8 Amounts are always in satoshis (u64 / i64)

To display as BTG: `amount / 100_000_000`. Always show 8 decimal places.
Example: `500000000` → `"5.00000000 BTG"`

---

## 5. Address Format Explained

BITGOLD uses **Bech32m** encoding (same as Bitcoin's segwit v1/taproot).

- Mainnet HRP: `btg`
- Testnet HRP: `tbtg`
- Payload: 20 bytes (BLAKE3 hash of the Dilithium3 public key)
- Full address example: `btg1qxy2kgdygjrsqtzq2n0yrf2493p83kkfjhx0wlh`

### Bech32m decode in JavaScript

Use the `@scure/base` package (1.2 kB, no deps):

```js
import { bech32m } from '@scure/base';

function bech32ToHex20(addr) {
  const { prefix, words } = bech32m.decode(addr);
  if (prefix !== 'btg' && prefix !== 'tbtg') throw new Error('Wrong prefix');
  const bytes = bech32m.fromWords(words);
  if (bytes.length !== 20) throw new Error('Expected 20-byte address');
  return bytes.map(b => b.toString(16).padStart(2,'0')).join('');
}
```

Or inline (no dependency) using this compact bech32m decoder:

```js
// Minimal bech32m decoder (no external deps)
const CHARSET = 'qpzry9x8gf2tvdw0s3jn54khce6mua7l';
const GEN = [0x3b6a57b2n, 0x26508e6dn, 0x1ea119fan, 0x3d4233ddn, 0x2a1462b3n];

function bech32mDecode(str) {
  str = str.toLowerCase();
  const pos = str.lastIndexOf('1');
  const hrp = str.slice(0, pos);
  const data = str.slice(pos + 1).split('').map(c => CHARSET.indexOf(c));
  if (data.includes(-1)) throw new Error('Invalid char');
  // convert 5-bit groups to 8-bit bytes (skip last 6 checksum chars)
  const payload = data.slice(0, -6);
  const bytes = [];
  let acc = 0, bits = 0;
  for (const val of payload) {
    acc = (acc << 5) | val;
    bits += 5;
    if (bits >= 8) { bits -= 8; bytes.push((acc >> bits) & 0xff); }
  }
  return { hrp, bytes };
}

function addrToHex20(addr) {
  const { hrp, bytes } = bech32mDecode(addr);
  if (hrp !== 'btg' && hrp !== 'tbtg') throw new Error('Not a BTG address');
  if (bytes.length !== 20) throw new Error('Expected 20-byte address');
  return bytes.map(b => b.toString(16).padStart(2,'0')).join('');
}
```

### Convert miner hex20 → bech32 for display

```js
function hex20ToAddr(hex20) {
  const bytes = hex20.match(/.{2}/g).map(h => parseInt(h, 16));
  // bech32m encode (use @scure/base)
  const words = bech32m.toWords(bytes);
  return bech32m.encode('btg', words);
}
```

---

## 6. Website: Landing Page (`/`)

### Purpose
Marketing + network status page. Entry point for newcomers.

### Sections (in order)

1. **Hero** — Name, tagline, CTA buttons (Download, Explorer, GitHub)
2. **Live Network Stats** (auto-refresh 30s) — block height, supply, hashrate, phase
3. **Features** — 4 cards: Post-Quantum Security, Fast Finality, Ultra-Low Fees, Fair Launch
4. **Tokenomics** — Supply pie chart or bar, halving schedule table
5. **Quick Start** — Tab panel: Windows / Linux / macOS / Raspberry Pi
6. **Download** — Buttons for all 4 platforms linking to GitHub releases
7. **Bootstrap Node** — Show the multiaddr `/ip4/217.160.248.238/tcp/30333` with copy button
8. **Footer** — GitHub, links

### Live stats to fetch

```js
// On page load and every 30s
const chainInfo  = await rpc('getchaininfo');    // blocks, phase
const miningInfo = await rpc('getmininginfo');   // network_hashps, mining
const mempoolInfo = await rpc('getmempoolinfo'); // tx_count

const height = chainInfo.blocks;
const supply = estimatedSupply(height);          // compute client-side
const hashrate = formatHashrate(miningInfo.network_hashps);
const phase = chainInfo.phase;
const pendingTxs = mempoolInfo.tx_count;
```

### Hashrate formatting

```js
function formatHashrate(hps) {
  if (hps >= 1e12) return (hps / 1e12).toFixed(2) + ' TH/s';
  if (hps >= 1e9)  return (hps / 1e9).toFixed(2)  + ' GH/s';
  if (hps >= 1e6)  return (hps / 1e6).toFixed(2)  + ' MH/s';
  if (hps >= 1e3)  return (hps / 1e3).toFixed(2)  + ' KH/s';
  return hps + ' H/s';
}
```

---

## 7. Website: Block Explorer (`/explorer/`)

### Pages / Views (SPA with hash routing)

| Hash route | View |
|---|---|
| `#/` or empty | Explorer home: stats strip + latest blocks table + mempool |
| `#/blocks` | Paginated full block list |
| `#/block/<hash_or_height>` | Block detail |
| `#/tx/<txid>` | Transaction detail |
| `#/address/<btg1...>` | Address detail |

### 7.1 Explorer Home

**Stats strip** (auto-refresh 30s):
- Block Height → `getchaininfo.blocks`
- Supply (computed) → `estimatedSupply(height)` + ` / 21,000,000 BTG`
- Hashrate → `getmininginfo.network_hashps`
- Pending Txs → `getmempoolinfo.tx_count`
- Phase → `getchaininfo.phase`
- Mempool Size → `getmempoolinfo.total_bytes` formatted as kB

**Latest Blocks table** (last 10 blocks):

Algorithm:
```js
const count = await rpc('getblockcount');
const blocks = [];
for (let h = count; h >= Math.max(0, count - 9); h--) {
  const block = await rpc('getblock', [String(h)]); // pass height as STRING
  blocks.push(block);
}
```

Columns: Height | Hash (truncated, clickable) | Txs | Age | Size

**Age** = `timeAgo(block.timestamp)` where timestamp is Unix seconds.

**Mempool section**: call `getmempool` → list of txids → show first 10 as clickable
rows. If empty, show "Mempool is empty — all transactions confirmed".

### 7.2 Block List Page (paginated)

25 blocks per page. Start at current tip, go backwards.

```js
// Page 0 = blocks [count .. count-24]
// Page 1 = blocks [count-25 .. count-49]
// etc.
const top = count - page * 25;
const bottom = Math.max(0, top - 24);
// fetch blocks from top down to bottom
```

Columns: Height | Hash | Time (UTC) | Txs | Size

### 7.3 Block Detail Page

Call: `await rpc('getblock', [hashOrHeight])` where if the user navigated via
a height link, pass it as a string `String(height)`, if via a hash, pass the hash string.

Display all fields from `BlockInfo`:
- Hash (full, monospace, copy button)
- Height
- Confirmed at (timestamp formatted as ISO UTC)
- Transactions count
- Size (bytes / kB)
- Confirmations
- Previous block (clickable hash)
- Merkle root (full hex)
- Miner (convert hex20 → btg1... bech32 address, clickable → goes to address page)

**Transaction list:** Show only "This block contains N transaction(s).
Transaction lookup via txid is available through the search bar." with a note box.
You can list txids from the mempool if they match but you cannot enumerate txids in a block.

### 7.4 Transaction Detail Page

Call: `await rpc('getrawtransaction', [txid])`

Since this returns binary hex that cannot be decoded client-side, show:

- TXID (full, monospace, copy button)
- Status: "Confirmed" (if the method returns without error) or "Not Found"
- Message: "Full transaction details are available via RPC CLI:
  `btg getrawtransaction <txid>`"
- Link back to explorer home

Also check mempool: `await rpc('getmempool')` → if txid is in the list → show "Unconfirmed (in mempool)"

### 7.5 Address Detail Page

1. Extract input from route: the bech32 address `btg1...`
2. Decode to hex20 using `addrToHex20(addr)`
3. Fetch in parallel:
   - `getaddressbalance([hex20])` → confirmed balance
   - `getaddressutxos([hex20])` → UTXO list
   - `getaddresstxs([hex20, 100])` → tx history

**Balance card:**
- Confirmed balance: `confirmed / 1e8` BTG
- Unconfirmed: always 0 (not tracked yet)
- UTXO count

**UTXO table:**
Columns: TxID (clickable, truncated) | Output Index | Amount (BTG)

**Transaction History table:**
Columns: TxID (clickable, truncated) | Block Height | Delta (+ green / − red, in BTG)

### 7.6 Search Logic

```js
async function search(query) {
  query = query.trim();

  // Height: all digits
  if (/^\d+$/.test(query)) {
    const block = await rpc('getblock', [query]); // query is already a string
    navigate('#/block/' + block.hash);
    return;
  }

  // 64-char hex: block hash or txid
  if (/^[0-9a-fA-F]{64}$/.test(query)) {
    try {
      await rpc('getblock', [query]);
      navigate('#/block/' + query);
      return;
    } catch {}
    // Otherwise treat as txid
    navigate('#/tx/' + query);
    return;
  }

  // btg1... address
  if (/^(btg1|tbtg1)/i.test(query)) {
    navigate('#/address/' + query);
    return;
  }

  showError('No result found for: ' + query);
}
```

---

## 8. Design System

### Color Palette

```css
:root {
  --gold:        #f0a500;
  --gold-light:  #ffd166;
  --gold-dark:   #c88200;
  --bg:          #0d0d0d;   /* page background */
  --bg2:         #141414;   /* card / panel background */
  --bg3:         #1c1c1c;   /* input / hover */
  --border:      #2a2a2a;
  --text:        #e8e8e8;
  --text-muted:  #888888;
  --green:       #22c55e;
  --red:         #ef4444;
  --blue:        #60a5fa;
}
```

### Typography

- Font: `'Segoe UI', system-ui, -apple-system, sans-serif`
- Monospace (hashes, addresses): `'Courier New', 'Lucida Console', monospace`
- Base size: 14px
- No external fonts required (system fonts only, fast load)

### Component patterns

**Stat card:**
```
┌──────────────────────┐
│ BLOCK HEIGHT          │  ← 11px uppercase muted label
│ 4,821                 │  ← 20px bold gold value
│ +3 in last hour       │  ← 11px muted sub-text (optional)
└──────────────────────┘
```

**Hash display:** Always truncate to first 8 + last 8 chars with `…` in the middle.
Full hash in `title` attribute and a copy-to-clipboard button.
```
a3f1c2d4…9abcdef0  [⎘]
```

**Amount display:** Always 8 decimal places.
```
5.00000000 BTG
```

**Time display:** Two formats:
- Relative: "2m ago", "3h ago" (for latest blocks table)
- Absolute: "2026-03-18 14:32:01 UTC" (for detail pages)

**Tables:**
- Alternating hover state (subtle)
- Sticky header
- Responsive: hide less important columns on mobile

**Badges:**
```css
.badge-confirmed  { background: rgba(34,197,94,0.15);  color: #22c55e; }
.badge-pending    { background: rgba(96,165,250,0.15);  color: #60a5fa; }
.badge-pow        { background: rgba(240,165,0,0.15);   color: #f0a500; }
.badge-pos        { background: rgba(168,85,247,0.15);  color: #a855f7; }
.badge-active     { background: rgba(34,197,94,0.15);  color: #22c55e; }
.badge-jailed     { background: rgba(239,68,68,0.15);   color: #ef4444; }
```

### Layout

- Max content width: 1280px, centered
- Mobile-first, breakpoint at 768px (stack grid to single column)
- Sticky nav bar (56px)
- Search bar pinned below nav

### Animations

Keep minimal:
- Spinner for loading states (CSS border + rotation)
- Auto-refresh: numbers update without flash (just replace text)
- No parallax, no heavy JS animations

---

## 9. Files to Create

```
web/
├── index.html                  ← Landing page (replace existing)
├── explorer/
│   └── index.html              ← Block explorer (replace existing)
└── assets/
    ├── logo.svg                ← Simple BTG logo (hexagon + text)
    └── favicon.ico             ← 16x16, 32x32 favicon
```

### Tech stack

- **Pure vanilla HTML/CSS/JavaScript** — no React, no Vue, no bundler
- All in a single `index.html` per page (inline `<style>` and `<script>`)
- Optional: `@scure/base` loaded from CDN for bech32m decode
  ```html
  <script type="module">
    import { bech32m } from 'https://cdn.jsdelivr.net/npm/@scure/base@1.2.1/+esm';
  </script>
  ```

---

## 10. Nginx Config

This is the complete nginx server block to deploy on the VPS.
Place at `/etc/nginx/sites-available/bitgold` and symlink to `sites-enabled/`.

```nginx
server {
    listen 80;
    listen [::]:80;
    server_name bitgold.example.com;        # ← replace with real domain

    # Redirect HTTP → HTTPS (after certbot)
    return 301 https://$host$request_uri;
}

server {
    listen 443 ssl http2;
    listen [::]:443 ssl http2;
    server_name bitgold.example.com;        # ← replace with real domain

    # SSL (managed by certbot)
    ssl_certificate     /etc/letsencrypt/live/bitgold.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/bitgold.example.com/privkey.pem;
    include             /etc/letsencrypt/options-ssl-nginx.conf;
    ssl_dhparam         /etc/letsencrypt/ssl-dhparams.pem;

    root /var/www/bitgold;
    index index.html;

    # ── Static files ────────────────────────────────────────────────────────
    location / {
        try_files $uri $uri/ /index.html;
        expires 5m;
        add_header Cache-Control "public, max-age=300";
    }

    # ── JSON-RPC proxy ──────────────────────────────────────────────────────
    location /api {
        # Strip /api prefix before forwarding
        rewrite ^/api(/.*)$ $1 break;
        rewrite ^/api$       /  break;

        proxy_pass         http://127.0.0.1:8332;
        proxy_http_version 1.1;
        proxy_set_header   Host              $host;
        proxy_set_header   X-Real-IP         $remote_addr;
        proxy_set_header   X-Forwarded-For   $proxy_add_x_forwarded_for;
        proxy_set_header   X-Forwarded-Proto $scheme;

        # CORS for browser requests
        add_header Access-Control-Allow-Origin  "*" always;
        add_header Access-Control-Allow-Methods "GET, POST, OPTIONS" always;
        add_header Access-Control-Allow-Headers "Content-Type, Authorization" always;

        if ($request_method = OPTIONS) {
            return 204;
        }

        # Rate limit from nginx side too (belt and suspenders)
        limit_req zone=rpc burst=20 nodelay;
    }

    # ── Security headers ────────────────────────────────────────────────────
    add_header X-Frame-Options        "SAMEORIGIN";
    add_header X-Content-Type-Options "nosniff";
    add_header Referrer-Policy        "strict-origin-when-cross-origin";
}

# Rate limit zone (add to /etc/nginx/nginx.conf → http block)
# limit_req_zone $binary_remote_addr zone=rpc:10m rate=30r/s;
```

### Deployment commands

```bash
# 1. Copy web files to VPS
scp -r web/* root@217.160.248.238:/var/www/bitgold/

# 2. Create nginx config
nano /etc/nginx/sites-available/bitgold
ln -s /etc/nginx/sites-available/bitgold /etc/nginx/sites-enabled/
nginx -t && systemctl reload nginx

# 3. Get SSL certificate (replace with real domain)
certbot --nginx -d bitgold.example.com

# 4. Verify
curl https://bitgold.example.com/api/health
```

---

## Appendix A: Error Codes

| Code | Meaning |
|---|---|
| `-32700` | Parse error (malformed JSON) |
| `-32600` | Invalid request (jsonrpc ≠ "2.0") |
| `-32601` | Method not found |
| `-32602` | Invalid params |
| `-32001` | Not found (block, tx, validator) |
| `-32010` | Transaction rejected (mempool) |
| `-32020` | Invalid PoW (submitblock) |
| `-32021` | Block insertion failed |
| `-32099` | Rate limit exceeded |
| `-32000` | Internal server error |

---

## Appendix B: Methods Quick Reference

| Method | Params | Returns |
|---|---|---|
| `getblockcount` | — | `number` |
| `getblockhash` | `[height: number]` | `string` (hex32) |
| `getblock` | `[hashOrHeight: string]` | `BlockInfo` |
| `getchaininfo` | — | `ChainInfo` |
| `getrawtransaction` | `[txid: string]` | `string` (hex blob) |
| `sendrawtransaction` | `[rawHex, pubkeys?]` | `string` (txid hex) |
| `getmempoolinfo` | — | `MempoolInfoRpc` |
| `getmempool` | — | `string[]` (txids) |
| `getaddressbalance` | `[hex20: string]` | `BalanceInfo` |
| `getaddressutxos` | `[hex20: string]` | `AddressUtxoEntry[]` |
| `getaddresstxs` | `[hex20: string, limit?: number]` | `TxHistoryEntry[]` |
| `getmininginfo` | — | `MiningInfo` |
| `getworktemplate` | `[coinbaseAddr?: string]` | `WorkTemplate` |
| `submitblock` | `[blockHex: string]` | `"ok"` |
| `getvalidators` | — | `ValidatorEntry[]` |
| `getvalidatorinfo` | `[hex20: string]` | `ValidatorEntry` |

---

## Appendix C: API Limitations (Things That Don't Exist Yet)

These features would be useful for an explorer but are **not yet implemented** in the node.
Do not try to call them. Work around them as described.

| Missing feature | Workaround |
|---|---|
| List txids in a block | Show tx_count only |
| Decoded tx inputs/outputs | Show txid only, no amounts per tx |
| Peer count | Omit from stats |
| Total supply in chain info | Compute client-side from height |
| Block reward in block info | Compute client-side: `blockReward(height)` |
| Address in bech32 for miner | Convert hex20 → bech32 client-side |
| Transaction search by address | Use `getaddresstxs` instead |

---

*BITGOLD Frontend Specification — v1.0 — 2026-03-18*
