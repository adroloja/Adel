//! Reference CPU miner for `adel-pool`. Also the pool's end-to-end test client.
//!
//! ```text
//! adel-pool-miner --pool 127.0.0.1:3333 --address tadel1… --threads 4
//! ```

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use adel_consensus::pow::randomx::{prepare_fast_mode, RandomXContext};
use adel_core::{Hash256, U256};
use anyhow::{anyhow, Result};
use clap::Parser;
use serde_json::{json, Value};

#[derive(Parser)]
#[command(name = "adel-pool-miner", about = "Reference CPU miner for adel-pool")]
struct Cli {
    /// Pool host:port
    #[arg(long, default_value = "127.0.0.1:3333")]
    pool: String,
    /// Payout address (bech32m or 40 hex chars)
    #[arg(long)]
    address: String,
    /// Worker threads
    #[arg(long, default_value_t = 1)]
    threads: usize,
    /// RandomX light mode (256 MiB instead of 2 GiB, much slower)
    #[arg(long)]
    light: bool,
    /// Stop after this many seconds (0 = run until killed)
    #[arg(long, default_value_t = 0)]
    max_secs: u64,
}

#[derive(Clone)]
struct Work {
    job_id: u64,
    header: Vec<u8>,
    seed: Hash256,
    target: U256,
    slot: u64,
    offset: usize,
    shift: u32,
}

struct State {
    work: Mutex<Option<Work>>,
    generation: AtomicU64,
    writer: Mutex<TcpStream>,
    next_id: AtomicU64,
    accepted: AtomicU64,
    rejected: AtomicU64,
    stop: AtomicBool,
}

fn parse_job(p: &Value) -> Result<Work> {
    let hex32 = |k: &str| -> Result<[u8; 32]> {
        hex::decode(p[k].as_str().ok_or_else(|| anyhow!("missing {k}"))?)?
            .try_into()
            .map_err(|_| anyhow!("{k}: expected 32 bytes"))
    };
    Ok(Work {
        job_id: p["job_id"].as_u64().ok_or_else(|| anyhow!("job_id"))?,
        header: hex::decode(p["header"].as_str().ok_or_else(|| anyhow!("header"))?)?,
        seed: Hash256(hex32("seed_hash")?),
        target: U256::from_big_endian(&hex32("share_target")?),
        slot: p["nonce_slot"].as_u64().ok_or_else(|| anyhow!("nonce_slot"))?,
        offset: p["nonce_offset"].as_u64().ok_or_else(|| anyhow!("nonce_offset"))? as usize,
        shift: p["nonce_slot_shift"].as_u64().ok_or_else(|| anyhow!("nonce_slot_shift"))? as u32,
    })
}

fn send(state: &State, value: Value) -> Result<()> {
    let mut w = state.writer.lock().unwrap();
    writeln!(w, "{value}")?;
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let stream = TcpStream::connect(&cli.pool)?;
    stream.set_nodelay(true).ok();
    let reader = BufReader::new(stream.try_clone()?);
    let state = Arc::new(State {
        work: Mutex::new(None),
        generation: AtomicU64::new(0),
        writer: Mutex::new(stream),
        next_id: AtomicU64::new(2),
        accepted: AtomicU64::new(0),
        rejected: AtomicU64::new(0),
        stop: AtomicBool::new(false),
    });

    send(&state, json!({"id": 1, "method": "login", "params": {"address": cli.address, "worker": "ref-miner"}}))?;

    // Reader: jobs and replies.
    {
        let state = state.clone();
        std::thread::spawn(move || {
            for line in reader.lines() {
                let Ok(line) = line else { break };
                let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
                match msg["method"].as_str() {
                    Some("job") => match parse_job(&msg["params"]) {
                        Ok(w) => {
                            println!("job {} (share target {:#x})", w.job_id, w.target >> 200);
                            // Publish work and generation together, under the lock.
                            let mut slot = state.work.lock().unwrap();
                            *slot = Some(w);
                            state.generation.fetch_add(1, Ordering::SeqCst);
                        }
                        Err(e) => eprintln!("bad job: {e}"),
                    },
                    Some("set_difficulty") => println!("difficulty -> {}", msg["params"]["difficulty"]),
                    _ => {
                        if let Some(err) = msg["error"].as_object() {
                            // Stale shares right after a new block are normal.
                            state.rejected.fetch_add(1, Ordering::Relaxed);
                            println!("rejected: {}", err["message"]);
                        } else if msg["result"]["accepted"] == json!(true) {
                            let n = state.accepted.fetch_add(1, Ordering::Relaxed) + 1;
                            if msg["result"]["block"] == json!(true) {
                                println!("*** BLOCK FOUND (share #{n}) ***");
                            } else {
                                println!("share accepted (#{n})");
                            }
                        }
                    }
                }
            }
            println!("connection closed");
            state.stop.store(true, Ordering::SeqCst);
        });
    }

    let threads = cli.threads.max(1);
    let hashes = Arc::new(AtomicU64::new(0));
    let mut handles = Vec::new();
    for t in 0..threads {
        let state = state.clone();
        let hashes = hashes.clone();
        let fast = !cli.light;
        handles.push(std::thread::spawn(move || worker(t as u64, threads as u64, fast, state, hashes)));
    }

    let started = Instant::now();
    let mut last = (Instant::now(), 0u64);
    while !state.stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_secs(10));
        let h = hashes.load(Ordering::Relaxed);
        let rate = (h - last.1) as f64 / last.0.elapsed().as_secs_f64();
        last = (Instant::now(), h);
        println!(
            "{rate:.0} H/s | accepted {} rejected {}",
            state.accepted.load(Ordering::Relaxed),
            state.rejected.load(Ordering::Relaxed)
        );
        if cli.max_secs > 0 && started.elapsed().as_secs() >= cli.max_secs {
            state.stop.store(true, Ordering::SeqCst);
        }
    }
    for h in handles {
        let _ = h.join();
    }
    Ok(())
}

fn worker(thread: u64, threads: u64, fast: bool, state: Arc<State>, hashes: Arc<AtomicU64>) {
    let mut generation = 0;
    let mut work: Option<Work> = None;
    let mut vm: Option<(Hash256, RandomXContext)> = None;
    let mut counter = thread;
    while !state.stop.load(Ordering::SeqCst) {
        if state.generation.load(Ordering::SeqCst) != generation || work.is_none() {
            // Read work and generation under the same lock: otherwise a job
            // published in between is loaded twice and its nonces are repeated.
            let (w, g) = {
                let slot = state.work.lock().unwrap();
                (slot.clone(), state.generation.load(Ordering::SeqCst))
            };
            work = w;
            generation = g;
            counter = thread;
            let Some(w) = &work else {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            };
            if !matches!(&vm, Some((s, _)) if *s == w.seed) {
                // Drop the old VM first: it holds the old 2 GiB dataset.
                drop(vm.take());
                let fast = fast
                    && prepare_fast_mode(&w.seed)
                        .map_err(|e| eprintln!("fast mode unavailable: {e}"))
                        .is_ok();
                let ctx = if fast {
                    RandomXContext::new_fast(&w.seed)
                } else {
                    RandomXContext::new_light(&w.seed)
                };
                vm = Some((w.seed, ctx));
            }
        }
        let (w, (_, ctx)) = match (&work, &vm) {
            (Some(w), Some(v)) => (w, v),
            _ => continue,
        };
        let mut header = w.header.clone();
        for _ in 0..32 {
            let nonce = (w.slot << w.shift) | counter;
            header[w.offset..w.offset + 8].copy_from_slice(&nonce.to_le_bytes());
            let hash = ctx.hash(&header);
            hashes.fetch_add(1, Ordering::Relaxed);
            if U256::from_big_endian(&hash.0) <= w.target {
                let id = state.next_id.fetch_add(1, Ordering::Relaxed);
                let _ = send(&state, json!({"id": id, "method": "submit", "params": {"job_id": w.job_id, "nonce": nonce}}));
            }
            counter += threads;
        }
    }
}
