# Mainnet launch checklist

Mainnet has not launched. A mainnet node refuses to start until step 1 is done.

## Before launch

- [ ] External review of consensus and cryptography.
- [ ] Some weeks of public testnet on the final consensus rules.
- [ ] Recalibrate `GENESIS_DIFFICULTY_BITS` for the hashrate expected at launch.
- [ ] Your own miners ready on several machines, in different places.
- [ ] At least three seed nodes on different providers.
- [ ] Legal advice for the countries where the coin will be promoted.

## Launch day

1. In `crates/node/src/genesis.rs` set `MAINNET_LAUNCH` to the launch time and
   the genesis message. A headline of that day proves nobody mined before it.
2. Add the seed addresses to `MAINNET_SEEDS` in `crates/network/src/config.rs`.
3. Add a test that fixes the mainnet genesis hash, like the testnet one.
4. Release, deploy the seeds, start mining.

## First months: defence against a majority attack

Little hashrate means rented CPUs can rewrite recent blocks.

- **Checkpoints.** In every release, add a block that is at least 100 deep to
  `CHECKPOINTS_MAINNET` in `crates/core/src/params.rs` (get its hash with the
  `getblockhash` RPC method). A node can also take its own:
  `[consensus] checkpoints = ["height:hash"]` in `node.toml`.
  Say publicly that checkpoints go away once the network is large enough:
  until then users are trusting whoever publishes them.
- **Confirmations.** Ask for 60 (about 30 minutes) on large payments; exchanges
  should ask for more.
- **Monitoring.** `python scripts/monitor.py --watch 60` warns of deep
  reorganisations, stalls, hashrate jumps and isolation.
- **Mining spread.** Run your own hashrate and a pool, but encourage other pools
  and solo miners: a pool with most of the hashrate is itself the 51 % risk.

## Already in the protocol

- Difficulty adjusts on every block (LWMA), so hashrate that comes and goes
  does not stall the chain.
- No reorganisation deeper than 100 blocks is followed.
- Miners use RandomX fast mode, so attackers have no software advantage.

## Not ready

Proof of Stake and BFT finality exist only as unwired code with known serious
flaws (see the audit). Do not enable them or advertise them.
