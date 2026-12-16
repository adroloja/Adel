# ADEL — White Paper

**Version 1.0 — March 2026**

---

> *"The next decade of computing will be defined not only by what we build, but by how long it can survive."*

---

## ⚠ Section I — Vision and Motivation

*In an era where the original purpose of cryptocurrencies has been diluted—where the noise of speculation overshadows true innovation and assets without real value or solid foundations continue to proliferate—an urgent need arises to return to the origin.

Memecoins, fragile systems, and projects designed solely to enrich a select few have eroded trust in an ecosystem that was born to liberate, not to constrain.

Meanwhile, states intensify their control, expand their surveillance mechanisms, and impose an ever-growing fiscal burden on individuals, progressively limiting financial sovereignty.

In response to this reality, a new proposal emerges.

A cryptocurrency conceived not as an instrument of speculation, but as a tool for freedom.

A system designed so that any individual, regardless of their circumstances, can participate in the generation of wealth through mining—preserving a fundamental principle: true decentralization.

Inspired by the ideals that gave rise to Bitcoin and the vision of Satoshi Nakamoto, this initiative does not seek to reinvent the concept, but to restore it.

Yet it also looks toward the future.

In the face of the emerging threat of quantum computing, this protocol incorporates post-quantum cryptographic algorithms, engineered to withstand the technological challenges that lie ahead.

This is not merely a new cryptocurrency.

It is about reclaiming the essence.

About returning control to the people.

About building a system where wealth cannot be manipulated, censored, or confiscated.

A system where trust does not rely on third parties, but on mathematics.

And where, at last, financial freedom ceases to be a promise… and becomes a reality.

-- A.J.*

---

> **Implementation status:** the network runs on **Proof of Work only**. Proof of Stake and BFT finality are a design that is **not active**: no block is final, and confirmations are probabilistic, as in Bitcoin. Activating them will require a network upgrade. If emission ends before that, mining continues with fees as the only reward.

## Abstract

ADEL is a Layer-1 cryptocurrency designed to be a long-term store of value in a world increasingly threatened by quantum computing advances. Unlike existing cryptocurrencies that rely on elliptic curve cryptography (ECDSA, Ed25519) — algorithms that will become breakable once large-scale quantum computers exist — ADEL uses **ML-DSA-65** (FIPS 204, ML-DSA-65) for every signature from the very first block. No migration, no upgrade path needed: ADEL is quantum-resistant at genesis.

Beyond cryptographic security, ADEL introduces a dual-phase economic model: a **Proof-of-Work** mining phase that distributes coins fairly over time, followed by an automatic, deterministic transition to **Proof-of-Stake** once all coins have been mined. This design preserves the fairness and decentralization properties of Bitcoin's emission model while providing long-term network security through validator staking without ongoing inflation.

---

## Table of Contents

1. [Background and Motivation](#1-background-and-motivation)
2. [The Quantum Threat](#2-the-quantum-threat)
3. [Protocol Overview](#3-protocol-overview)
4. [Post-Quantum Cryptography](#4-post-quantum-cryptography)
5. [Proof-of-Work Phase](#5-proof-of-work-phase)
6. [Automatic PoW → PoS Transition](#6-automatic-pow--pos-transition)
7. [Proof-of-Stake Phase](#7-proof-of-stake-phase)
8. [BFT Finality](#8-bft-finality)
9. [Tokenomics](#9-tokenomics)
10. [Network Architecture](#10-network-architecture)
11. [Transaction Model](#11-transaction-model)
12. [Security Analysis](#12-security-analysis)
13. [Comparison with Existing Cryptocurrencies](#13-comparison-with-existing-cryptocurrencies)
14. [Roadmap](#14-roadmap)
15. [Conclusion](#15-conclusion)
16. [Technical Appendix](#16-technical-appendix)

---

## 1. Background and Motivation

Since Bitcoin's introduction in 2008, blockchain technology has demonstrated that it is possible to create a trustless, decentralized monetary system. However, Bitcoin and virtually every other major cryptocurrency were designed with cryptographic assumptions that hold today but will not hold in a post-quantum world.

The National Institute of Standards and Technology (NIST) finalized its first post-quantum cryptography standards in 2024 (FIPS 203, 204, 205). These standards represent years of global cryptographic research and mark a clear inflection point: the transition to post-quantum cryptography is no longer a theoretical future concern — it is an engineering requirement for any system designed to last decades.

ADEL was designed with a single foundational principle: **build it right from the start**. Rather than designing a system today that will need a painful, consensus-breaking migration to post-quantum cryptography in the future, ADEL uses NIST-standardized post-quantum algorithms for every cryptographic operation from block zero.

---

## 2. The Quantum Threat

### 2.1 How Quantum Computers Break Existing Cryptocurrencies

Bitcoin, Ethereum, and most other cryptocurrencies use **Elliptic Curve Digital Signature Algorithm (ECDSA)** or **Ed25519** for transaction signing. These algorithms rely on the hardness of the elliptic curve discrete logarithm problem (ECDLP).

Shor's algorithm, running on a sufficiently large quantum computer, can solve ECDLP in polynomial time — effectively allowing an attacker to derive a private key from any exposed public key. In Bitcoin and Ethereum, public keys are exposed the moment a transaction is broadcast, giving a quantum attacker a window to derive the private key and steal funds before the transaction confirms.

| Algorithm | Classical Security | Post-Quantum Security |
|---|---|---|
| ECDSA (Bitcoin) | 128-bit | **0-bit** (broken by Shor's) |
| Ed25519 (Solana, etc.) | 128-bit | **0-bit** (broken by Shor's) |
| RSA-2048 | 112-bit | **0-bit** (broken by Shor's) |
| **ML-DSA-65 (ADEL)** | 128-bit | **~128-bit** (NIST Level 3) |
| **BLAKE3 (ADEL)** | 256-bit | **~128-bit** (Grover's reduction) |

### 2.2 Timeline

While large-scale quantum computers capable of breaking ECDSA do not exist today, the trajectory of quantum computing research suggests they will exist within 10–20 years. Blockchain systems store transaction history permanently — an attacker who harvests ciphertext today can decrypt it once quantum computers are available ("harvest now, decrypt later").

For a monetary system designed to store value across generations, this timeline demands that quantum resistance be implemented **before** the threat materializes, not after.

### 2.3 ADEL's Approach

ADEL adopts the NIST-standardized **ML-DSA-65 (FIPS 204)** for all digital signatures. This algorithm:
- Is based on the hardness of lattice problems (Module Learning With Errors — MLWE)
- Provides NIST Security Level 3 (~128-bit post-quantum security)
- Was standardized in FIPS 204 (August 2024)
- Has no known classical or quantum attacks beyond generic attacks

There is no legacy fallback. No elliptic curve keys are accepted anywhere in the protocol.

---

## 3. Protocol Overview

ADEL operates in two distinct phases separated by a single deterministic event: the end of emission at block 8,409,600 (~8 years), when all 17,000,000 ADEL have been mined.

```
┌─────────────────────────────────────────────────────────────────────┐
│                         ADEL LIFECYCLE                           │
├───────────────────────────┬─────────────────────────────────────────┤
│   PHASE 1 — Proof of Work │   PHASE 2 — Proof of Stake             │
│                           │                                         │
│   Block 0                 │   Block N+1                             │
│   ↓                       │   ↓                                     │
│   4.3125 ADEL reward/block │   No new coins minted                   │
│   Halves every ~2 years   │   Validators earn 70% of fees           │
│   RandomX CPU mining      │   30% of fees burned permanently        │
│   ↓                       │   BFT finality every 5 blocks           │
│   Block N (last PoW)      │   Stake-weighted validator selection    │
│   supply = 17,000,000 ADEL │                                         │
└───────────────────────────┴─────────────────────────────────────────┘
```

Both phases share the same:
- Post-quantum signature scheme (ML-DSA-65)
- BLAKE3 hashing (blocks, addresses, Merkle trees)
- UTXO transaction model
- BFT finality layer (planned, not active)
- P2P network (libp2p)

---

## 4. Post-Quantum Cryptography

### 4.1 Digital Signatures — ML-DSA-65

All transaction signing in ADEL uses **ML-DSA-65**, standardized by NIST as **FIPS 204 (ML-DSA-65)** in August 2024.

**Security foundation:** ML-DSA-65 is based on the hardness of the **Module Learning With Errors (MLWE)** problem. No polynomial-time algorithm exists for MLWE on either classical or quantum computers.

**Parameters:**
```
Public key size  : 1,952 bytes
Secret key size  : 4,000 bytes
Signature size   : 3,309 bytes
Security level   : NIST Level 3 (~128-bit post-quantum)
```

The trade-off compared to ECDSA is signature size: ML-DSA-65 signatures are ~46× larger than Ed25519 (64 bytes). ADEL accounts for this with a 2 MiB block size, providing practical throughput of ~12 transactions per second.

### 4.2 Hashing — BLAKE3

All hashing in ADEL uses **BLAKE3**:
- Block hashes
- Transaction IDs (TxID)
- Address derivation
- Merkle tree nodes
- Key derivation functions

BLAKE3 offers:
- **Speed:** 3–10× faster than SHA-256 on modern CPUs
- **Security:** 256-bit output, no known weaknesses
- **Post-quantum:** BLAKE3 is a hash function, not based on number-theoretic hardness. Grover's algorithm reduces security to ~128 bits, which remains safe.

### 4.3 Address Derivation

```
1. Generate ML-DSA-65 keypair (sk, pk)
2. addr_hash = BLAKE3(pk)[0..20]         — 20 bytes
3. payload   = version_byte || addr_hash — 21 bytes
4. checksum  = BLAKE3(BLAKE3(payload))[0..4]
5. address   = Bech32m("adel", payload || checksum)
```

Mainnet addresses start with `adel1` and are approximately 45 characters long. The address commits to the public key hash but does not expose the public key itself — the public key is only revealed when a transaction is signed and broadcast.

---

## 5. Proof-of-Work Phase

### 5.1 RandomX — CPU-Optimized Mining

ADEL uses **RandomX** as its Proof-of-Work algorithm. RandomX was designed to be:
- **Efficient on CPUs:** uses random program execution, cache-intensive operations, and floating-point instructions that CPUs handle natively
- **Inefficient on ASICs:** the random program generation prevents specialized hardware from gaining a large advantage
- **Inefficient on GPUs:** heavy cache requirements (256 MiB dataset) do not map well to GPU memory architecture

This design keeps mining accessible to individuals with commodity hardware — laptops, desktop PCs, and single-board computers like the Raspberry Pi — preserving the decentralization of block production during Phase 1.

### 5.2 Block Production

```
1. Miner pulls pending transactions from the mempool
2. Constructs Merkle root from selected transactions
3. Builds a block header candidate
4. Iterates nonces: pow = RandomX(seed_block_hash, header || nonce)
5. If pow ≤ difficulty_target: valid block → broadcast
```

**Block parameters:**
```
Target block time    : 30 seconds
Max block size       : 2 MiB
Max transactions     : 150,000 (theoretical)
Practical TPS        : ~12 (limited by ML-DSA-65 signature size)
Coinbase maturity    : 20 confirmations
```

### 5.3 Difficulty Adjustment

To maintain a consistent 30-second block time regardless of network hashrate, ADEL adjusts mining difficulty every **144 blocks** (~72 minutes):

```
actual_time   = timestamp[N-1] - timestamp[N-145]
expected_time = 144 × 30,000 ms = 4,320,000 ms
actual_time   = clamp(actual_time, expected_time / 4, expected_time × 4)
new_target    = old_target / expected_time × actual_time     (integer math)
```

The target is a consensus rule: every node derives it from chain history and rejects blocks that declare any other value. Block timestamps must exceed the median of the previous 11 blocks and may be at most 10 minutes ahead of local time, which bounds timestamp manipulation of the adjustment.

The ×4 / ×0.25 clamp prevents extreme oscillations during periods of rapid hashrate changes — important during the network's bootstrap phase.

### 5.4 Block Reward Schedule

```
Blocks 0         – 2,102,399 :  4.31253168 ADEL   (years 0–2)
Blocks 2,102,400 – 4,204,799 :  2.15626584 ADEL   (years 2–4)
Blocks 4,204,800 – 6,307,199 :  1.07813292 ADEL   (years 4–6)
Blocks 6,307,200 – 8,409,599 :  0.53906646 ADEL   (years 6–8)
Block  8,409,599             :  + 0.11744 ADEL rounding bonus
Blocks 8,409,600 →           :  0 ADEL (17,000,000 ADEL fully emitted)
```

Formula: `reward(h) = 431,253,168 >> (h / 2,102,400)` satoshis for `h < 8,409,600`, else 0

At one block every 30 seconds (2,880 blocks/day), each halving era lasts exactly **730 days (~2 years)**. Emission is split into **4 eras** and ends after **~8 years** — long enough for broad, fair CPU-mined distribution, short enough that the network reaches its final, fixed supply and its PoS phase within a predictable horizon. The initial reward is chosen so that total emission is exactly 17,000,000 ADEL; a 0.11744 ADEL rounding remainder is paid in the last emission block.

---

## 6. Automatic PoW → PoS Transition

> Planned design, not implemented yet.

One of ADEL's most distinctive design decisions is its **fully automatic, code-enforced transition** from Proof-of-Work to Proof-of-Stake. No governance vote, no hard fork, no human coordination is required.

### 6.1 Trigger Condition

The transition is triggered when:

```
height >= EMISSION_END_HEIGHT (8,409,600)   // block subsidy is 0 from here on
```

The trigger is height-based rather than supply-based because the on-chain "supply mined" counter also includes fees claimed by miners.

This is a deterministic, on-chain condition verified by every node independently.

### 6.2 Transition Sequence

```
Block N     : last block with reward > 0 (final PoW block)
              total_supply_mined reaches MAX_SUPPLY

Block N+1   : includes a special TRANSITION_SIGNAL transaction
              signals the start of the validator registration window

Blocks N+2 to N+101 : validator registration window (100 blocks)
              → existing ADEL holders send STAKE_REGISTER transactions
              → requires ≥100 validators with ≥1,000 ADEL each
              → if not enough validators register, window extends 100 blocks

Block N+102 : first PoS block
              → no new coins minted
              → block proposer selected by stake-weighted random
```

### 6.3 Why This Design

The automatic transition solves a fundamental problem in proof-of-work networks: as block rewards diminish over time, miner incentives decrease and the network becomes vulnerable to hashrate attacks. ADEL resolves this by switching the security mechanism entirely — from energy expenditure to economic stake — at precisely the moment when the emission model makes PoW unsustainable.

---

## 7. Proof-of-Stake Phase

> Planned design, not implemented yet.

### 7.1 Validator Requirements

To participate as a validator in Phase 2:

```
Minimum stake         : 1,000 ADEL (100,000,000,000 satoshis)
Maximum validators    : 1,024
Epoch length          : 7,200 blocks (~60 hours)
Unstaking period      : 14,400 blocks (~5 days)
```

### 7.2 Validator Selection

Block proposers are selected using **stake-weighted pseudo-random selection**:

```
seed            = BLAKE3(prev_block_hash || epoch || slot)
weighted_index  = u64::from_le_bytes(seed[0..8]) % total_staked
→ iterate validators sorted by cumulative stake
→ select validator whose stake range contains weighted_index
```

A validator with 10% of total stake has a 10% probability of proposing each block. This is Sybil-resistant: splitting stake across multiple validators provides no advantage.

### 7.3 Slashing

Validators who misbehave are penalized automatically:

| Infraction | Penalty | Consequence |
|---|---|---|
| Double-sign (equivocation) | 10% of stake burned | Permanent removal |
| Downtime (100 consecutive missed blocks) | 1% of stake burned | Warning, remains active |

Slashed stake is sent to the burn address — it does not go to the reporter or any other party, eliminating perverse incentives for reporting false violations.

### 7.4 PoS Rewards

No new ADEL is minted in Phase 2. Validators earn from transaction fees:

```
fee_total      = sum of fees in block
fee_burned     = floor(fee_total × 30%)   → permanently destroyed
validator_pool = fee_total - fee_burned    → distributed among validators

Each validator receives:
  reward_i = validator_pool × (stake_i / total_stake)
```

This model is **strictly non-inflationary**: the total ADEL supply can only decrease in Phase 2, as every transaction burns 30% of its fee.

---

## 8. BFT Finality

> Planned design, not implemented yet. Today no checkpoint is final.

### 8.1 The Finality Problem

Proof-of-Work chains have **probabilistic finality**: a transaction is "confirmed" once enough blocks are built on top of it, making a reorganization statistically unlikely. But they are never mathematically final — a sufficiently powerful attacker can always rewrite recent history.

ADEL adds a **deterministic finality layer** through a simplified BFT (Byzantine Fault Tolerant) consensus protocol, active in both Phase 1 and Phase 2.

### 8.2 BFT Checkpoint Protocol

Every **5 blocks**, a BFT checkpoint round runs:

```
Round phases (each with a 5-second timeout):

1. PROPOSE   — the round leader broadcasts the checkpoint block
2. PREVOTE   — each validator signs and broadcasts a prevote
3. PRECOMMIT — upon receiving ≥⌈2/3 × N⌉ prevotes, broadcasts precommit
4. COMMIT    — upon receiving ≥⌈2/3 × N⌉ precommits, checkpoint is FINAL
```

A finalized checkpoint **cannot be reverted**, even by a miner with 51% of hashrate. The attacker would also need to control ≥1/3 of staked ADEL to prevent a BFT quorum.

### 8.3 Finality Parameters

```
BFT checkpoint interval : every 5 blocks
Time to finality        : ~2.5 minutes (5 × 30s)
BFT quorum              : ⌈2/3 × N⌉ votes required
Phase timeout           : 5,000 ms per phase
Vote signature          : ML-DSA-65 (post-quantum)
```

### 8.4 Safety Guarantee

The BFT layer provides **liveness** and **safety** under the standard BFT assumption: up to ⌊(N-1)/3⌋ Byzantine (malicious or offline) validators can be tolerated. With 100 validators, up to 33 can be Byzantine without breaking finality.

---

## 9. Tokenomics

### 9.1 Supply

```
Maximum supply    : 17,000,000 ADEL (hard cap, enforced in code)
Smallest unit     : 1 satoshi = 0.00000001 ADEL
Genesis reward    : 4.31253168 ADEL per block
Halving interval  : every 2,102,400 blocks (~2 years)
Emission ends     : block 8,409,600 (~8 years)
```

The 17M hard cap is enforced at the protocol level. No governance mechanism can increase it. No pre-mine, no founder allocation, no ICO tokens exist in the protocol itself.

### 9.2 Emission Curve

| Year | Block | Reward | % of Supply Mined |
|---|---|---|---|
| 0 | 0 | 4.31253168 ADEL | 0% |
| 2 | 2,102,400 | 2.15626584 ADEL | 53.3% |
| 4 | 4,204,800 | 1.07813292 ADEL | 80.0% |
| 6 | 6,307,200 | 0.53906646 ADEL | 93.3% |
| 8 | 8,409,600 | 0 ADEL | 100% |

~53% of all ADEL is mined in the first 2 years, ~80% in 4 years, and 100% after 8 years.

### 9.3 Fee Burn Mechanism

Every transaction includes an explicit fee. 30% of that fee is sent permanently to the zero-address (burn address), which has no private key and from which no funds can ever be retrieved.

**Phase 1 (PoW):** fee burn is deflationary on top of the emission. Net effect is slightly below the theoretical maximum emission.

**Phase 2 (PoS):** no new supply. Every transaction reduces the total supply. ADEL becomes a **strictly deflationary asset** once mining ends.

This mechanism creates a natural alignment between network usage and value: higher transaction volume → more ADEL burned → reduced supply → upward price pressure.

### 9.4 Miner Economics

Miners earn:
1. **Block reward:** the primary income source during Phase 1 (4.3125 ADEL, halving every ~2 years, ending at ~8 years)
2. **Transaction fees (70%):** secondary income that grows with network usage

The block reward is designed to be significant enough to attract miners during bootstrap, while the fee structure ensures long-term miner viability even as the block reward decreases.

---

## 10. Network Architecture

### 10.1 P2P Layer

ADEL uses **libp2p**, the same networking library used by Ethereum, IPFS, and Polkadot.

```
Transport     : TCP with Noise protocol encryption
Peer discovery: Kademlia DHT + mDNS (local networks)
Block gossip  : GossipSub v1.1
Peer ID       : Ed25519 identity, persisted across restarts
Ports         : 30333 (mainnet), 30334 (testnet)
Max peers     : 128 outbound + 64 inbound
```

### 10.2 Block Propagation

When a miner finds a valid block:
1. The block is immediately broadcast via GossipSub to all connected peers
2. Each peer validates the block (PoW, signatures, UTXO consistency)
3. Valid blocks are re-broadcast to their peers
4. The entire network converges on the new tip within seconds

### 10.3 Initial Block Download (IBD)

New nodes joining the network use a request-response sync protocol:
1. Connect to bootstrap peers
2. Request block headers to determine chain tip
3. Download full blocks in order
4. Validate each block before storing
5. Once at chain tip: switch to gossip mode

### 10.4 Bootstrap Nodes

ADEL maintains permanent bootstrap nodes to ensure new nodes can always find the network. Bootstrap node addresses are hardcoded in the binary but can be overridden via configuration.

---

## 11. Transaction Model

### 11.1 UTXO Model

ADEL uses the **Unspent Transaction Output (UTXO)** model, the same as Bitcoin. Each transaction consumes existing UTXOs as inputs and creates new UTXOs as outputs.

Advantages over the account model:
- **Privacy:** each transaction can use a fresh address
- **Parallelism:** non-overlapping UTXOs can be validated in parallel
- **Simplicity:** no account nonce or replay protection needed
- **Auditability:** the complete ownership history is traceable

### 11.2 Transaction Lifecycle

```
1. User constructs transaction (inputs + outputs + fee)
2. Signs with ML-DSA-65 private key
3. Broadcasts to network via P2P
4. Mempool validates: signatures + UTXO availability + fee ≥ 1 sat
5. Miner includes in next block
6. Block accepted: UTXOs spent, new UTXOs created
7. Each further block makes a reversal less likely (planned: BFT checkpoints make it final)
```

### 11.3 Mempool

```
Capacity        : 50,000 transactions
Minimum fee     : 1 satoshi
Eviction        : lowest fee-rate first when full
TTL             : 72 hours (then discarded)
Replace-By-Fee  : allowed if new_fee > old_fee × 1.10
```

### 11.4 Transaction Fees

Fees are explicit and declared by the sender. There is no implicit fee calculation. The minimum fee is **1 satoshi** — the smallest possible unit — making ADEL extremely accessible for microtransactions.

---

## 12. Security Analysis

### 12.1 51% Attack Resistance (Phase 1)

During the PoW phase, an attacker controlling >50% of network hashrate could potentially rewrite recent blocks. ADEL mitigates this through:

1. **BFT finality (planned, not active):** even with 51% hashrate, blocks older than 5 blocks (2.5 min) are protected by BFT checkpoints. An attacker cannot revert finalized blocks without also controlling ≥1/3 of staked ADEL.

2. **RandomX:** ASIC resistance keeps mining distributed across many participants, making it expensive to accumulate 51% of hashrate.

### 12.2 Nothing-at-Stake (Phase 2)

In naive PoS implementations, validators have no cost to vote on multiple chain forks ("nothing at stake"). ADEL's slashing mechanism directly addresses this: any validator caught signing conflicting blocks loses 10% of their stake permanently. This creates a strong economic disincentive against equivocation.

### 12.3 Long-Range Attacks (Phase 2)

An attacker who obtains old validator private keys could attempt to rewrite history from a point when those keys held stake. ADEL's BFT checkpoints provide **weak subjectivity** protection: checkpoints older than the unstaking period (5 days) are considered final by all nodes, making long-range rewrites practically impossible.

### 12.4 Quantum Attacks

**On transaction signing:** ML-DSA-65 is secure against quantum computers. An attacker with a quantum computer cannot derive private keys from public keys or forge signatures.

**On hashing:** BLAKE3 with 256-bit output provides ~128 bits of security against Grover's algorithm. Finding a block hash collision or reversing an address hash would require ~2^128 quantum operations — computationally infeasible for the foreseeable future.

**On P2P encryption:** Noise protocol with Ed25519 is used for transport-layer encryption. While Ed25519 is not post-quantum, transport encryption only needs to protect data in transit — it does not protect funds. Upgrading transport encryption to ML-KEM-768 is planned for a future protocol version.

### 12.5 Sybil Resistance

**Phase 1:** proof of work is inherently Sybil-resistant. Creating more node identities does not increase mining power.

**Phase 2:** proof of stake is Sybil-resistant by stake. Splitting one validator's stake across 100 validator identities provides no advantage in block selection probability.

---

## 13. Comparison with Existing Cryptocurrencies

| Property | Bitcoin | Ethereum | Solana | **ADEL** |
|---|---|---|---|---|
| Quantum-resistant signatures | No (ECDSA) | No (ECDSA) | No (Ed25519) | **Yes (ML-DSA-65)** |
| Post-quantum from genesis | No | No | No | **Yes** |
| Hard supply cap | 21M BTC | No (issuance ongoing) | No | **17M ADEL** |
| PoW algorithm | SHA-256 (ASIC) | Ethash (was GPU) | — | **RandomX (CPU)** |
| Consensus | PoW only | PoS (post-Merge) | PoH + PoS | **PoW → PoS** |
| Finality | Probabilistic | ~12 min | ~400ms (optimistic) | **Probabilistic (BFT planned)** |
| Fee burn | No | Yes (EIP-1559) | Partial | **Yes (30%)** |
| Deflationary in Phase 2 | No | Partially | No | **Yes (strictly)** |
| ASIC resistance | No | N/A | N/A | **Yes (RandomX)** |
| Mining accessible to all | No (requires ASICs) | N/A | N/A | **Yes (CPU mining)** |

---

## 14. Roadmap

### Phase 1 — Network Launch (Current)

- [x] Core protocol implementation (blocks, transactions, UTXO)
- [x] ML-DSA-65 signature scheme integrated
- [x] RandomX Proof-of-Work mining
- [ ] BFT finality layer (every 5 blocks)
- [x] P2P network (libp2p, Kademlia, GossipSub)
- [x] RocksDB persistent storage
- [x] JSON-RPC 2.0 API
- [x] CLI wallet (key generation, send, balance)
- [x] Mainnet bootstrap node live
- [x] Difficulty adjustment (every 144 blocks)
- [x] Binaries for Linux, Windows, macOS, Raspberry Pi

### Phase 2 — Ecosystem Growth

- [ ] Web block explorer (public, browser-accessible)
- [ ] Testnet faucet (for developers and testers)
- [ ] Mining pool protocol (Stratum)
- [ ] Graphical wallet application (desktop)
- [ ] Exchange listings (community-driven)
- [ ] Additional bootstrap nodes (geographic redundancy)
- [ ] Light client support (SPV)

### Phase 3 — Maturity

- [ ] Smart contract layer (post-quantum compatible VM)
- [ ] Cross-chain bridge (to Ethereum, Bitcoin)
- [ ] Hardware wallet support (Ledger, Trezor)
- [ ] Formal security audit by independent cryptographers
- [ ] ML-KEM-768 post-quantum transport encryption
- [ ] Signature aggregation research (reduce ML-DSA-65 block overhead)

### Phase 4 — PoS Transition

- [ ] PoS validator tooling and documentation
- [ ] Staking dashboard (web-based)
- [ ] Delegation mechanism (allow non-validator holders to delegate stake)
- [ ] Governance module (on-chain parameter voting)

---

## 15. Conclusion

ADEL represents a deliberate architectural choice: build a cryptocurrency that will remain secure not just today, but in the post-quantum era. By adopting NIST-standardized post-quantum cryptography at genesis, ADEL avoids the disruptive protocol migrations that Bitcoin, Ethereum, and other major cryptocurrencies will inevitably face.

The combination of:
- **RandomX** for fair, CPU-accessible mining
- **ML-DSA-65** for quantum-resistant signatures
- **Automatic PoW→PoS transition** for long-term security without inflation
- **BFT finality** for fast, irreversible settlement
- **30% fee burn** for deflationary pressure in Phase 2

...creates a monetary system designed to be sound, secure, and decentralized across the full lifecycle of the network — from the first mined block to a world where quantum computers are commonplace.

The simplest summary: ADEL is what a cryptocurrency built today, with full knowledge of where cryptography is going, would look like.

---

## 16. Technical Appendix

### A. Protocol Constants

```
MAX_SUPPLY                : 1,700,000,000,000,000 satoshis (17M ADEL)
INITIAL_BLOCK_REWARD      : 431,253,168 satoshis (4.31253168 ADEL)
HALVING_INTERVAL          : 2,102,400 blocks (~2 years)
EMISSION_ERAS             : 4
EMISSION_END_HEIGHT       : 8,409,600 blocks (~8 years)
FINAL_BLOCK_BONUS         : 11,744,000 satoshis
TARGET_BLOCK_TIME_MS      : 30,000 ms
DIFFICULTY_ADJUSTMENT_INTERVAL : 144 blocks
DIFF_RATIO_MIN            : 0.25
DIFF_RATIO_MAX            : 4.0
MAX_BLOCK_SIZE            : 2,097,152 bytes (2 MiB)
MAX_TX_PER_BLOCK          : 150,000
BFT_FINALITY_DEPTH        : 5 blocks
BFT_PHASE_TIMEOUT_MS      : 5,000 ms
BFT_QUORUM_NUMERATOR      : 2
BFT_QUORUM_DENOMINATOR    : 3
MIN_STAKE                 : 100,000,000,000 satoshis (1,000 ADEL)
MAX_VALIDATORS            : 1,024
EPOCH_LENGTH              : 7,200 blocks
UNSTAKING_PERIOD          : 14,400 blocks
SLASH_DOUBLE_SIGN_PCT     : 10%
SLASH_DOWNTIME_PCT        : 1%
DOWNTIME_THRESHOLD        : 100 blocks
MIN_VALIDATORS_FOR_POS    : 100
TRANSITION_WINDOW         : 100 blocks
COINBASE_MATURITY         : 20 blocks
MIN_TX_FEE                : 1 satoshi
FEE_BURN_PERCENT          : 30%
MLDSA65_SIG_SIZE       : 3,309 bytes
MLDSA65_PK_SIZE        : 1,952 bytes
HASH_SIZE                 : 32 bytes
CHAIN_ID_MAINNET          : 0x4144454C
DEFAULT_P2P_PORT          : 30333
DEFAULT_RPC_PORT          : 8332
ADDR_HRP_MAINNET          : "adel"
```

### B. ML-DSA-65 Security Argument

ML-DSA-65 security reduces to the **Module Learning With Errors (MLWE)** problem with parameters `(k, l, η, β, γ1, γ2) = (6, 5, 2, 196, 2^19, (q-1)/32)` over the ring `Z_q[X]/(X^256 + 1)` with `q = 8,380,417`.

The best known classical attack against these parameters requires approximately `2^128` operations. The best known quantum attack (using Grover's algorithm for lattice sieving speedup) requires approximately `2^128` quantum operations — providing NIST Security Level 3.

### C. BLAKE3 Construction

BLAKE3 is a cryptographic hash function based on the BLAKE2s compression function, extended with a Merkle tree structure for parallel hashing. It provides:
- 256-bit output
- Collision resistance: ~2^128 (classical), ~2^85 (Grover-accelerated quantum)
- Pre-image resistance: ~2^256 (classical), ~2^128 (quantum)
- Second pre-image resistance: ~2^256 (classical), ~2^128 (quantum)

### D. Address Collision Probability

ADEL addresses are 20-byte (160-bit) hashes. For a network of N users, the probability of an address collision (birthday paradox) is approximately:

```
P(collision) ≈ N² / 2^161
```

For N = 1,000,000 users: P ≈ 4.3 × 10⁻³⁷ — negligibly small.

### E. Block Hash Format

```
block_hash = BLAKE3(
    version      ||   // 2 bytes, u16 LE
    prev_hash    ||   // 32 bytes
    merkle_root  ||   // 32 bytes
    state_root   ||   // 32 bytes
    timestamp    ||   // 8 bytes, u64 LE (Unix ms)
    height       ||   // 4 bytes, u32 LE
    difficulty   ||   // 32 bytes, U256 LE
    nonce        ||   // 8 bytes, u64 LE
    tx_count     ||   // 4 bytes, u32 LE
    block_size   ||   // 4 bytes, u32 LE
    extra_data       // 27 bytes
)
// = BLAKE3 over 185 bytes → 32-byte output
```

---

*ADEL White Paper — Version 1.0 — March 2026*

*This document describes the ADEL protocol as implemented in v0.1.0. Protocol parameters may be updated in future versions via community consensus. The cryptographic specifications reference NIST FIPS 204 (ML-DSA / Dilithium) and the BLAKE3 specification.*
