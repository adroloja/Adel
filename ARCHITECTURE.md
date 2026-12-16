# ADEL — Technical Architecture v0.1.0

## 1. Overview

ADEL is a Layer-1 cryptocurrency with two consensus phases and native post-quantum cryptography.

| Phase | Consensus | Period |
|---|---|---|
| **Phase 1 — Mining** | Proof-of-Work (RandomX) | Genesis until block 8,409,600 (~8 years, 17,000,000 ADEL mined) |
| **Phase 2 — Staking** | Proof-of-Stake + BFT | Planned, not active |

The transition is **deterministic and automatic**: once `height >= EMISSION_END_HEIGHT` (8,409,600) the subsidy is 0, all 17,000,000 ADEL have been emitted, and the transition window opens. No hard fork, no human intervention required.

---

## 2. Protocol Parameters

```
TICKER                    : ADEL
SUPPLY_CAP                : 17,000,000.00000000 ADEL  (1,700,000,000,000,000 satoshis)
SMALLEST_UNIT             : 1 satoshi = 10^-8 ADEL
INITIAL_BLOCK_REWARD      : 4.31253168 ADEL  (431,253,168 satoshis)
HALVING_INTERVAL          : 2,102,400 blocks (730 days ≈ 2 years at 30s/block)
EMISSION_ERAS             : 4
EMISSION_END_HEIGHT       : 8,409,600 (~8 years)
FINAL_BLOCK_BONUS         : 0.11744 ADEL (11,744,000 satoshis) on block 8,409,599
TARGET_BLOCK_TIME         : 30 seconds
DIFFICULTY_ADJUSTMENT     : every block (LWMA over 60 blocks)
DIFF_RATIO_MIN            : 0.25 (max 4x easier per window)
DIFF_RATIO_MAX            : 4.0  (max 4x harder per window)
MAX_BLOCK_SIZE            : 2 MiB (2,097,152 bytes)
MAX_TX_PER_BLOCK          : 150,000 (theoretical ceiling)
BFT_FINALITY_DEPTH        : 5 blocks (~2.5 minutes)
BFT_PHASE_TIMEOUT         : 5,000 ms
BFT_QUORUM                : ⌈2/3 × N⌉ votes (supermajority)
MIN_TX_FEE                : 1 satoshi
FEE_BURN_RATE             : 30% of every fee burned permanently
COINBASE_MATURITY         : 20 blocks
CHAIN_ID_MAINNET          : 0x4144454C  ("ADEL")
NETWORK_MAGIC_MAINNET     : [0xB1, 0x7C, 0x01, 0xD0]
DEFAULT_P2P_PORT          : 30333
DEFAULT_RPC_PORT          : 8332
```

### 2.1 Halving Schedule

| Era | Blocks | Years | Reward / block | Cumulative supply at era end |
|---|---|---|---|---|
| 0 | 0 – 2,102,399 | 0 – 2 | 4.31253168 ADEL | ~9,066,666 ADEL (53.3%) |
| 1 | 2,102,400 – 4,204,799 | 2 – 4 | 2.15626584 ADEL | ~13,600,000 ADEL (80.0%) |
| 2 | 4,204,800 – 6,307,199 | 4 – 6 | 1.07813292 ADEL | ~15,866,666 ADEL (93.3%) |
| 3 | 6,307,200 – 8,409,599 | 6 – 8 | 0.53906646 ADEL | 17,000,000 ADEL (100%) |
| — | 8,409,600 → | 8 → | 0 (fees only) | 17,000,000 ADEL |

Block 8,409,599 (the last emission block) also carries a 0.11744 ADEL rounding
bonus so total emission is **exactly** 17,000,000 ADEL.

```
reward(h) = 431_253_168 >> (h / 2_102_400)     if h < 8_409_600   // satoshis
          + 11_744_000                         if h == 8_409_599  // rounding bonus
reward(h) = 0                                  if h >= 8_409_600
```

When `reward(height) == 0`, that block is the last PoW block. The next block initiates Phase 2.

---

## 3. Cryptography

All cryptography is **post-quantum from genesis**. No legacy elliptic curve support.

| Function | Algorithm | Standard | NIST Level |
|---|---|---|---|
| Digital signatures | ML-DSA-65 | FIPS 204 (ML-DSA-65) | Level 3 |
| Hashing | BLAKE3 | — | 256 bits |
| Key derivation | BLAKE3 KDF mode | — | 256 bits |
| Merkle tree | BLAKE3 | — | 256 bits |

### 3.1 Key and Signature Sizes

```
ML-DSA-65 public key  : 1,952 bytes
ML-DSA-65 secret key  : 4,032 bytes
ML-DSA-65 signature   : 3,309 bytes
BLAKE3 digest          : 32 bytes
```

> ML-DSA-65 signatures are ~46× larger than Ed25519 (64 bytes). This is the main
> trade-off for quantum resistance. At 2 MiB blocks and ~5.5 KB per transaction,
> practical throughput is ~12 TPS at current block size.

---

## 4. Address Format

### 4.1 Derivation

```
1. Generate ML-DSA-65 keypair: (sk, pk)        // pk = 1,952 bytes
2. hash = BLAKE3(pk)                             // 32 bytes
3. addr_raw = hash[0..20]                        // 20 bytes (160 bits)
4. version = 0x00 (mainnet) | 0x6F (testnet)    // 1 byte
5. payload = version || addr_raw                 // 21 bytes
6. checksum = BLAKE3(BLAKE3(payload))[0..4]      // 4 bytes
7. address = Bech32m_encode(hrp, payload || checksum)
```

### 4.2 Human-Readable Format

```
Mainnet : adel1qr4j7...k3xm   (prefix "adel1",  ~45 chars, HRP = "adel")
Testnet : tadel1qr4j...9fxa   (prefix "tadel1", ~46 chars, HRP = "tadel")
Burn    : adel1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqfnhks  (all-zero hash)
```

### 4.3 Internal Structure

```rust
pub struct Address {
    pub version:  u8,        //  1 byte  — 0x00=mainnet, 0x6F=testnet
    pub hash:     [u8; 20],  // 20 bytes — BLAKE3(pk)[0..20]
    pub checksum: [u8; 4],   //  4 bytes — double-BLAKE3
}
// Wire format: 25 bytes (before Bech32m encoding)
```

---

## 5. Transaction Format

### 5.1 Binary Structure

```
┌────────────────────────────────────────────────────────────────┐
│ TRANSACTION                                                    │
├──────────────────┬──────────┬──────────────────────────────────┤
│ version          │  1 byte  │ Format version (0x01)            │
│ flags            │  1 byte  │ Bitfield: 0x01=coinbase          │
│ input_count      │  2 bytes │ u16 LE                           │
│ inputs[]         │ variable │ Vector of TxInput                │
│ output_count     │  2 bytes │ u16 LE                           │
│ outputs[]        │ variable │ Vector of TxOutput               │
│ lock_time        │  4 bytes │ u32 LE                           │
│ fee              │  8 bytes │ u64 LE — explicit fee satoshis   │
│ sig_count        │  2 bytes │ u16 LE                           │
│ signatures[]     │ variable │ ML-DSA-65 signatures            │
└──────────────────┴──────────┴──────────────────────────────────┘
```

### 5.2 TxInput (59 bytes)

```
│ prev_tx_hash     │ 32 bytes │ BLAKE3 of referenced tx          │
│ prev_output_idx  │  2 bytes │ u16 LE                           │
│ sequence         │  4 bytes │ u32 LE — for RBF/timelock        │
│ pubkey_hash      │ 20 bytes │ BLAKE3(pk)[0..20] of signer      │
│ reserved         │  1 byte  │ 0x00                             │
```

### 5.3 TxOutput (29 bytes)

```
│ amount           │  8 bytes │ u64 LE — satoshis                │
│ recipient_hash   │ 20 bytes │ BLAKE3(pk)[0..20] of recipient   │
│ output_type      │  1 byte  │ 0x00=standard                    │
```

### 5.4 Signature (3,311 bytes per signature)

```
│ sig_type         │  2 bytes │ u16 LE — 0x0001=ML-DSA-65       │
│ signature        │ 3,309 B  │ ML-DSA-65 over tx_hash          │
```

### 5.5 Transaction ID

```
txid = BLAKE3(version || flags || inputs || outputs || lock_time || fee)
// Signatures are NOT included — prevents transaction malleability
```

---

## 6. Block Format

### 6.1 Block Header

```
┌────────────────────────────────────────────────────────────────┐
│ BLOCK HEADER (PoW)                                             │
├──────────────────┬──────────┬──────────────────────────────────┤
│ version          │  2 bytes │ u16 LE — 0x0001                  │
│ prev_block_hash  │ 32 bytes │ BLAKE3 of previous header        │
│ merkle_root      │ 32 bytes │ BLAKE3 Merkle root of txs        │
│ state_root       │ 32 bytes │ BLAKE3 root of UTXO state        │
│ timestamp        │  8 bytes │ u64 LE — Unix epoch milliseconds │
│ height           │  4 bytes │ u32 LE                           │
│ difficulty_target│ 32 bytes │ U256 LE — PoW target             │
│ nonce            │  8 bytes │ u64 LE                           │
│ tx_count         │  4 bytes │ u32 LE                           │
│ block_size       │  4 bytes │ u32 LE — total bytes             │
│ extra_data       │ 27 bytes │ Arbitrary miner data             │
└──────────────────┴──────────┴──────────────────────────────────┘
```

### 6.2 Block Hash

```
block_hash = BLAKE3(block_header_bytes)   // 32 bytes
```

### 6.3 Merkle Tree

Binary balanced tree with BLAKE3. If the number of transactions is odd, the last leaf is duplicated.

```
              root = BLAKE3(H01 || H23)
             /                          \
    H01 = BLAKE3(H0 || H1)      H23 = BLAKE3(H2 || H3)
```

---

## 7. Consensus

### 7.1 Phase 1 — Proof of Work (RandomX)

RandomX is a CPU-optimized PoW algorithm. It resists ASICs and GPUs through:
- Random program execution in a specialized VM
- Intensive L3 cache usage (256 MiB dataset, 2 MiB scratchpad)
- IEEE 754 floating-point operations

Verification uses RandomX **light mode** (256 MiB cache), so any device can run a
node. Miners use **fast mode** (2 GiB dataset) when at least 3 GiB of memory are
free, and light mode otherwise (`--light-mining` forces it). Both give the same hashes.

**Mining loop:**
```
1. Build candidate block header (target, timestamp > median-time-past)
2. seed = hash(block at seed_height(h))      # changes every 2,048 blocks, 64-block lag
3. for nonce = 0..u64::MAX:
     pow = RandomX(seed, header.canonical_bytes() with nonce)
     if pow <= difficulty_target:
       valid block → broadcast
```
The block **id** is still `BLAKE3(header)`; RandomX is only the work function.

**Block acceptance rules** (`adel_consensus::validate_pow_block`, applied to gossip, IBD and `submitblock`):
1. Structure: size, single coinbase, coinbase ≤ reward + fees, merkle root.
2. `prev_hash` = hash of block `h-1`.
3. `difficulty_target` == target derived from chain history (never trusted from the block).
4. `timestamp` > median of the previous 11 blocks and ≤ local time + 2 min.
6. The block matches the checkpoint for its height, if there is one.
5. RandomX PoW hash ≤ target.

**Difficulty adjustment** (integer arithmetic, deterministic):
```
over the last n ≤ 60 blocks (genesis excluded), oldest = 1 … newest = n:
  solvetime_i = min(ts_i - ts_(i-1), 180,000 ms)        (at least 1 ms)
  weighted    = max(Σ i × solvetime_i, ideal / 10)
  ideal       = 30,000 ms × n(n+1)/2
  new_target  = average_target × weighted / ideal       (integer math, capped at POW_LIMIT)
```

Genesis difficulty: `U256::MAX >> 15` (~32,768 RandomX hashes per block). Calibrated
on a 24-thread desktop (~63 H/s per thread, ~1,200 H/s total in light mode) → ~27 s/block.
`POW_LIMIT` (easiest allowed target) is `U256::MAX >> 8`.
Re-measure on any machine with `cargo run --release -p adel-consensus --example hashrate`.

### 7.2 Phase 2 — Proof of Stake

> **Implementation status:** the network runs on **Proof of Work only**. Proof of Stake and BFT finality are a design that is **not active**: no block is final, and confirmations are probabilistic, as in Bitcoin. Activating them will require a network upgrade. If emission ends before that, mining continues with fees as the only reward.

**Activation:** first block where `reward(height) == 0` AND at least 100 validators are registered.

**Parameters:**
```
MIN_STAKE              : 1,000 ADEL (100,000,000,000 satoshis)
MAX_VALIDATORS         : 1,024
EPOCH_LENGTH           : 7,200 blocks (~60 hours)
UNSTAKING_PERIOD       : 14,400 blocks (~5 days)
SLASH_DOUBLE_SIGN      : 10% of stake
SLASH_DOWNTIME         : 1% of stake (after 100 missed blocks)
MIN_VALIDATORS_FOR_POS : 100
TRANSITION_WINDOW      : 100 blocks
```

**Validator selection:**
```
1. seed = BLAKE3(prev_block_hash || epoch || slot)
2. weighted_index = u64::from_le_bytes(seed[0..8]) % total_staked
3. Iterate validators sorted by cumulative stake
4. Select validator whose range contains weighted_index
```

**PoS rewards:** no new coin emission. Validators receive 70% of block fees proportional to their stake.
```
validator_pool = floor(total_fees * 0.70)   // split proportional to stake
burned         = total_fees - validator_pool  // 30% permanently destroyed
```

### 7.3 BFT Finality

Every **5 blocks** a simplified BFT round runs (Tendermint-inspired):

```
1. PROPOSE   — block proposer broadcasts the checkpoint block
2. PREVOTE   — each validator sends prevote
3. PRECOMMIT — if ≥ 2/3 prevotes received, send precommit
4. COMMIT    — if ≥ 2/3 precommits received, checkpoint is FINAL

Phase timeout: 5,000 ms
Result: finality in ~2.5 minutes
```

---

## 8. P2P Network

```
Protocol   : libp2p (rust-libp2p)
Transport  : TCP
Encryption : Noise protocol
Discovery  : Kademlia DHT + mDNS (local networks)
Gossip     : GossipSub v1.1 (block and tx propagation)
Port       : 30333 (mainnet), 30334 (testnet)
Max peers  : 128 outbound + 64 inbound
```

---

## 9. Storage

```
Engine     : RocksDB (via rust-rocksdb)

Column Families:
  "blocks"       → key: block_hash (32B)  → value: serialized Block
  "block_index"  → key: height (4B LE)    → value: block_hash (32B)
  "transactions" → key: txid (32B)        → value: serialized Tx
  "utxo"         → key: txid||idx (34B)   → value: TxOutput
  "addr_utxo"    → key: addr_hash (20B)   → value: list of UTXO keys
  "validators"   → key: pubkey_hash (20B) → value: ValidatorState
  "metadata"     → key: state key        → value: height, supply, etc.
  "checkpoints"  → key: height (4B)      → value: BFT checkpoint
```

**UTXO model** (not account-based). Each unspent output is indexed by `txid || output_idx`.

---

## 10. Mempool

```
Capacity    : 50,000 transactions
Eviction    : by lowest fee-rate when full
TTL         : 72 hours without confirmation → discarded
RBF         : allowed if new_fee > old_fee * 1.10
Min fee     : 1 satoshi
Validation  : full (signatures + UTXO availability) before acceptance
Propagation : immediate via GossipSub after validation
```

---

## 11. PoW → PoS Transition

```
Block N        : last block with reward > 0 (PoW)
Block N+1      : first block with reward = 0, includes TRANSITION_SIGNAL tx
Blocks N+2 to N+101 : validator registration window (100 blocks)
                      → holders send STAKE_REGISTER transactions
                      → requires ≥100 validators with ≥1,000 ADEL each
Block N+102    : first PoS block
                 → if not enough validators, window extends 100 more blocks
```

---

## 12. Fee Burn

Every transaction pays an explicit fee. 30% is destroyed permanently:

```
fee_total  = tx.fee
fee_burned = floor(fee_total * 30 / 100)  → sent to burn address
fee_miner  = fee_total - fee_burned        → for miner / validator
```

Burn address: `adel1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqfnhks` (hash = `0x00..00`).
No private key exists for this address.

In Phase 2, the total ADEL supply **decreases** with every transaction (deflationary).

---

## 13. Crate Structure

```
adel/
├── Cargo.toml                     # Workspace root
│
├── crates/
│   ├── adel-core/                  # Core types and protocol constants
│   │   └── src/
│   │       ├── block.rs           # Block, BlockHeader
│   │       ├── transaction.rs     # Transaction, TxInput, TxOutput
│   │       ├── address.rs         # Address derivation + Bech32m
│   │       ├── hash.rs            # BLAKE3 wrappers, Hash256
│   │       ├── merkle.rs          # Merkle tree
│   │       ├── params.rs          # Protocol constants (single source of truth)
│   │       └── error.rs           # Error types
│   │
│   ├── adel-crypto/                # Post-quantum cryptography
│   │   └── src/
│   │       ├── dilithium.rs       # Keygen, sign, verify (ML-DSA-65)
│   │       └── kdf.rs             # Key derivation
│   │
│   ├── adel-consensus/             # Consensus logic
│   │   └── src/
│   │       ├── pow/
│   │       │   ├── difficulty.rs  # Difficulty adjustment (LWMA, every block)
│   │       │   ├── miner.rs       # Mining loop
│   │       │   └── verify.rs      # PoW verification
│   │       ├── pos/
│   │       │   ├── staking.rs     # Validator register/unregister
│   │       │   ├── selection.rs   # Weighted validator selection
│   │       │   ├── slashing.rs    # Slash conditions + penalties
│   │       │   ├── epoch.rs       # Epoch management
│   │       │   └── rewards.rs     # Fee distribution (70% to validators)
│   │       └── bft/               # BFT finality engine
│   │
│   ├── adel-network/               # P2P networking
│   │   └── src/
│   │       ├── swarm.rs           # libp2p SwarmManager
│   │       ├── config.rs          # NetworkConfig
│   │       └── events.rs          # NetworkEvent enum
│   │
│   ├── adel-storage/               # RocksDB persistence
│   ├── adel-mempool/               # Transaction pool
│   ├── adel-rpc/                   # JSON-RPC 2.0 server
│   ├── adel-wallet/                # Wallet (ML-DSA-65 keys + tx builder)
│   │
│   └── adel-node/                  # Main binary (adel)
│       └── src/
│           ├── main.rs            # CLI entry point
│           ├── node.rs            # Node orchestration
│           ├── config.rs          # NodeConfig (node.toml)
│           ├── miner.rs           # Mining background task
│           ├── genesis.rs         # Genesis block builder
│           └── dashboard.rs       # Terminal dashboard
│
└── tools/
    ├── genesis_generator/         # Offline genesis block generator
    ├── faucet/                    # Testnet faucet server
    ├── bench/                     # TPS benchmark tool
    └── explorer/                  # Block explorer CLI
```

---

## 14. Technology Stack

| Component | Technology |
|---|---|
| Language | Rust (edition 2021, MSRV 1.82+) |
| Signatures | `fips204` — ML-DSA-65 |
| Hashing | `blake3` |
| PoW | RandomX: verify in light mode, mine in fast mode (`randomx-rs`; needs cmake + C++ compiler) |
| Storage | `rocksdb` |
| Networking | `libp2p` (TCP, Kademlia, GossipSub, Noise) |
| Async runtime | `tokio` |
| Serialization | `bincode` + `serde` |
| Address encoding | `bech32` (Bech32m) |
| CLI | `clap` v4 |
| Logging | `tracing` |
| RPC | Custom HTTP JSON-RPC 2.0 server |

---

## 15. Security

### Quantum Resistance
- **ML-DSA-65** provides NIST Level 3 security (~192-bit classical equivalent) against quantum computers.
- **BLAKE3** is not weakened by Grover's algorithm beyond the standard 256→128-bit reduction, which remains secure.

### Known Trade-offs
- **Signature size:** ML-DSA-65 signatures (3,309 bytes) are ~46× larger than Ed25519 (64 bytes). This reduces practical TPS and increases storage requirements.
- **Storage growth:** Full nodes require significant disk space due to large PQ signatures. Pruning post-BFT-checkpoint signatures is planned for a future version.

### Fee Burn Security
The 30% fee burn creates permanent deflation, removing incentive to create circular transactions purely for inflation. In Phase 2 the total supply strictly decreases.

---

## 16. Block Processing Flow

```
    Miner                    P2P Network              Receiving Node
    ─────                    ───────────              ──────────────
    │                                                      │
    │ 1. Pull txs from mempool                             │
    │ 2. Build merkle_root                                 │
    │ 3. Construct candidate header                        │
    │ 4. Loop: BLAKE3(header || nonce)                     │
    │    ... hash <= target? ──── NewBlock ───────────────►│
    │                                                      │
    │                              5. Verify PoW (BLAKE3)  │
    │                              6. Verify merkle_root   │
    │                              7. Validate each tx     │
    │                              8. Verify reward + fees │
    │                              9. Apply fee burn (30%) │
    │                             10. Update UTXO set      │
    │                             11. Store block          │
    │                             12. If height % 5 == 0 → BFT checkpoint
    │                             13. Forward to peers     │
```

---

*ADEL Technical Architecture — v0.1.0 — 2026-03-18*
