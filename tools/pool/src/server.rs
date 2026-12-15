//! Stratum-like TCP server: JSON, one message per line.
//!
//! Client -> server
//! ```text
//! {"id":1,"method":"login","params":{"address":"tadel1…","worker":"rig1"}}
//! {"id":2,"method":"submit","params":{"job_id":12,"nonce":281474976710913}}
//! {"id":3,"method":"ping"}
//! ```
//! Server -> client (replies carry the request `id`; notifications have none)
//! ```text
//! {"id":1,"result":{"status":"ok","slot":7},"error":null}
//! {"method":"set_difficulty","params":{"difficulty":256}}
//! {"method":"job","params":{"job_id":12,"height":40,"header":"<hex, nonce=0>",
//!   "nonce_offset":116,"nonce_slot":7,"nonce_slot_shift":48,
//!   "seed_hash":"<hex>","share_target":"<hex, big endian>","difficulty":256,"clean":true}}
//! ```
//! A miner sets `nonce = slot << 48 | counter`, writes it little-endian at
//! `nonce_offset` of the header, and computes `RandomX(seed_hash, header)`.
//! The share is valid if that hash, read big endian, is `<= share_target`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use adel_core::{address::Address, params, U256};
use anyhow::Result;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, Semaphore};
use tracing::{debug, info, warn};

use crate::config::Config;
use crate::db::Db;
use crate::job::{Job, NONCE_OFFSET, NONCE_SLOT_SHIFT};
use crate::pplns;
use crate::rpc::Rpc;

const MAX_LINE: usize = 2048;
const IDLE_TIMEOUT: Duration = Duration::from_secs(300);
const RECENT_JOBS: usize = 8;
const MAX_INVALID_RUN: u32 = 25;
const MAX_SEEN: usize = 20_000;
/// A share at the previous difficulty is still accepted this long after a change.
const DIFF_GRACE: Duration = Duration::from_secs(45);

// ── Shared state ──────────────────────────────────────────────────────────────

#[derive(Default)]
pub struct JobBook {
    pub current: Option<Arc<Job>>,
    pub recent: VecDeque<Arc<Job>>,
    pub next_id: u64,
}

pub struct Shared {
    pub cfg: Config,
    pub rpc: Rpc,
    pub db: Mutex<Db>,
    pub book: RwLock<JobBook>,
    pub jobs_tx: broadcast::Sender<Arc<Job>>,
    pub verify: Semaphore,
    pub pool_hash: [u8; 20],
    pub addr_version: u8,
    slots: Mutex<HashSet<u16>>,
    conns: Mutex<HashMap<IpAddr, usize>>,
    total_conns: AtomicU64,
    next_slot: AtomicU64,
    pub shares_ok: AtomicU64,
    pub shares_bad: AtomicU64,
    pub blocks_found: AtomicU64,
    /// Consecutive refusals by the node, per payout id.
    pub send_refusals: Mutex<HashMap<i64, u32>>,
}

impl Shared {
    pub fn new(cfg: Config, db: Db, pool_hash: [u8; 20]) -> Arc<Self> {
        let threads = if cfg.verify_threads == 0 {
            std::thread::available_parallelism().map_or(2, |n| n.get())
        } else {
            cfg.verify_threads
        };
        let (jobs_tx, _) = broadcast::channel(16);
        Arc::new(Shared {
            rpc: Rpc::new(cfg.rpc_url.clone()),
            addr_version: if cfg.mainnet { params::ADDR_VERSION_MAINNET } else { params::ADDR_VERSION_TESTNET },
            cfg,
            db: Mutex::new(db),
            book: RwLock::new(JobBook::default()),
            jobs_tx,
            verify: Semaphore::new(threads),
            pool_hash,
            slots: Mutex::new(HashSet::new()),
            conns: Mutex::new(HashMap::new()),
            total_conns: AtomicU64::new(0),
            next_slot: AtomicU64::new(1),
            shares_ok: AtomicU64::new(0),
            shares_bad: AtomicU64::new(0),
            blocks_found: AtomicU64::new(0),
            send_refusals: Mutex::new(HashMap::new()),
        })
    }

    fn alloc_slot(&self) -> Option<u16> {
        let mut used = self.slots.lock().unwrap();
        for _ in 0..=u16::MAX as u32 {
            let s = (self.next_slot.fetch_add(1, Ordering::Relaxed) % 65_535 + 1) as u16;
            if used.insert(s) {
                return Some(s);
            }
        }
        None
    }

    fn free_slot(&self, slot: u16) {
        self.slots.lock().unwrap().remove(&slot);
    }

    fn try_connect(&self, ip: IpAddr) -> bool {
        if self.total_conns.load(Ordering::Relaxed) as usize >= self.cfg.max_conns {
            return false;
        }
        let mut conns = self.conns.lock().unwrap();
        let n = conns.entry(ip).or_default();
        if *n >= self.cfg.max_conns_per_ip {
            return false;
        }
        *n += 1;
        self.total_conns.fetch_add(1, Ordering::Relaxed);
        true
    }

    fn disconnect(&self, ip: IpAddr) {
        let mut conns = self.conns.lock().unwrap();
        if let Some(n) = conns.get_mut(&ip) {
            *n -= 1;
            if *n == 0 {
                conns.remove(&ip);
            }
        }
        self.total_conns.fetch_sub(1, Ordering::Relaxed);
    }

    fn find_job(&self, id: u64) -> Option<Arc<Job>> {
        let book = self.book.read().unwrap();
        book.recent.iter().find(|j| j.id == id).cloned()
    }

    pub fn current_job(&self) -> Option<Arc<Job>> {
        self.book.read().unwrap().current.clone()
    }

    /// Parse a miner address (bech32m or 40 hex chars) for this network.
    pub fn parse_address(&self, text: &str) -> Option<[u8; 20]> {
        if let Ok(a) = Address::from_bech32(text) {
            return (a.version == self.addr_version).then_some(a.hash);
        }
        let bytes = hex::decode(text).ok()?;
        bytes.try_into().ok()
    }
}

// ── Job manager ───────────────────────────────────────────────────────────────

/// Polls the node and publishes a new job when the tip moves or the job ages.
pub async fn run_jobs(shared: Arc<Shared>) {
    loop {
        match shared.rpc.template().await {
            Ok(t) => {
                let (new_tip, stale) = {
                    let book = shared.book.read().unwrap();
                    match &book.current {
                        None => (true, true),
                        Some(c) => (
                            hex::encode(c.prev_hash) != t.prev_hash,
                            c.created.elapsed() > Duration::from_secs(shared.cfg.job_refresh),
                        ),
                    }
                };
                if new_tip || stale {
                    let id = shared.book.read().unwrap().next_id + 1;
                    match Job::from_template(&t, id, shared.pool_hash, new_tip) {
                        Ok(job) => {
                            let job = Arc::new(job);
                            {
                                let mut book = shared.book.write().unwrap();
                                book.next_id = id;
                                if new_tip {
                                    book.recent.clear();
                                }
                                book.recent.push_back(job.clone());
                                while book.recent.len() > RECENT_JOBS {
                                    book.recent.pop_front();
                                }
                                book.current = Some(job.clone());
                            }
                            if new_tip {
                                info!(height = job.height, "new job (new tip)");
                            }
                            let _ = shared.jobs_tx.send(job);
                        }
                        Err(e) => warn!("bad template: {e}"),
                    }
                }
            }
            Err(e) => warn!("getworktemplate failed: {e}"),
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

// ── Listener ──────────────────────────────────────────────────────────────────

pub async fn run_listener(shared: Arc<Shared>) -> Result<()> {
    let listener = TcpListener::bind(shared.cfg.listen).await?;
    info!("pool listening on {}", shared.cfg.listen);
    loop {
        let (sock, peer) = listener.accept().await?;
        if !shared.try_connect(peer.ip()) {
            debug!(%peer, "connection refused: limit reached");
            continue;
        }
        let shared = shared.clone();
        tokio::spawn(async move {
            let ip = peer.ip();
            if let Err(e) = session(shared.clone(), sock, peer).await {
                debug!(%peer, "session ended: {e}");
            }
            shared.disconnect(ip);
        });
    }
}

// ── Session ───────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct Request {
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

struct Session {
    address_hex: String,
    slot: u16,
    diff: u64,
    prev_diff: u64,
    diff_changed: Instant,
    seen: HashSet<(u64, u64)>,
    seen_tip: [u8; 32],
    invalid_run: u32,
    window_start: Instant,
    window_shares: u32,
}

fn reply(id: &Option<Value>, result: Value) -> String {
    format!("{}\n", json!({"id": id, "result": result, "error": null}))
}

fn error(id: &Option<Value>, code: i32, message: &str) -> String {
    format!("{}\n", json!({"id": id, "result": null, "error": {"code": code, "message": message}}))
}

fn job_message(job: &Job, slot: u16, diff: u64) -> String {
    let mut target = [0u8; 32];
    pplns::share_target(diff).to_big_endian(&mut target);
    format!(
        "{}\n",
        json!({"method": "job", "params": {
            "job_id": job.id,
            "height": job.height,
            "header": hex::encode(job.header_bytes()),
            "nonce_offset": NONCE_OFFSET,
            "nonce_slot": slot,
            "nonce_slot_shift": NONCE_SLOT_SHIFT,
            "seed_hash": hex::encode(job.seed.0),
            "share_target": hex::encode(target),
            "difficulty": diff,
            "clean": job.clean,
        }})
    )
}

/// Read up to one line (at most `MAX_LINE` + 1 bytes) into `buf`. Cancel safe:
/// bytes already read stay in `buf` and the next call continues the line.
async fn read_chunk<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
) -> std::io::Result<usize> {
    (&mut *reader).take(MAX_LINE as u64 + 1).read_until(b'\n', buf).await
}

async fn session(shared: Arc<Shared>, sock: TcpStream, peer: SocketAddr) -> Result<()> {
    sock.set_nodelay(true).ok();
    let (rd, mut wr) = sock.into_split();
    let mut reader = BufReader::new(rd);
    let mut jobs_rx = shared.jobs_tx.subscribe();
    let mut buf: Vec<u8> = Vec::new();
    let mut sess: Option<Session> = None;
    let mut last_activity = Instant::now();

    let result: Result<()> = async {
        loop {
            tokio::select! {
                n = read_chunk(&mut reader, &mut buf) => {
                    if n? == 0 {
                        return Ok(()); // closed
                    }
                    if buf.last() != Some(&b'\n') {
                        if buf.len() > MAX_LINE {
                            anyhow::bail!("line too long");
                        }
                        continue; // partial line, keep reading
                    }
                    last_activity = Instant::now();
                    let line = std::mem::take(&mut buf);
                    let req: Request = match serde_json::from_slice(&line) {
                        Ok(r) => r,
                        Err(_) => {
                            wr.write_all(error(&None, -32700, "parse error").as_bytes()).await?;
                            continue;
                        }
                    };
                    let out = handle_request(&shared, &mut sess, req, peer).await;
                    for msg in out {
                        wr.write_all(msg.as_bytes()).await?;
                    }
                    if let Some(s) = &sess {
                        if s.invalid_run >= MAX_INVALID_RUN || s.seen.len() > MAX_SEEN {
                            anyhow::bail!("too many invalid shares");
                        }
                    }
                }
                job = jobs_rx.recv() => {
                    let job = match job {
                        Ok(j) => j,
                        Err(broadcast::error::RecvError::Lagged(_)) => match shared.current_job() {
                            Some(j) => j,
                            None => continue,
                        },
                        Err(_) => return Ok(()),
                    };
                    if let Some(s) = &mut sess {
                        if job.clean {
                            s.seen.clear();
                        }
                        wr.write_all(job_message(&job, s.slot, s.diff).as_bytes()).await?;
                    }
                }
                _ = tokio::time::sleep_until(tokio::time::Instant::from_std(last_activity + IDLE_TIMEOUT)) => {
                    anyhow::bail!("idle timeout");
                }
            }
        }
    }
    .await;

    if let Some(s) = sess {
        shared.free_slot(s.slot);
    }
    result
}

async fn handle_request(
    shared: &Arc<Shared>,
    sess: &mut Option<Session>,
    req: Request,
    peer: SocketAddr,
) -> Vec<String> {
    match req.method.as_str() {
        "ping" => vec![reply(&req.id, json!("pong"))],
        "login" => {
            if sess.is_some() {
                return vec![error(&req.id, -2, "already logged in")];
            }
            let Some(addr_text) = req.params.get("address").and_then(Value::as_str) else {
                return vec![error(&req.id, -1, "missing address")];
            };
            let Some(hash) = shared.parse_address(addr_text) else {
                return vec![error(&req.id, -1, "invalid address for this network")];
            };
            let Some(job) = shared.current_job() else {
                return vec![error(&req.id, -3, "pool has no work yet")];
            };
            let Some(slot) = shared.alloc_slot() else {
                return vec![error(&req.id, -4, "no free slots")];
            };
            let net_diff = pplns::net_difficulty(job.net_target);
            let diff = shared.cfg.initial_diff.clamp(shared.cfg.min_diff.max(1), net_diff.max(1));
            info!(%peer, address = addr_text, slot, diff, "miner logged in");
            *sess = Some(Session {
                address_hex: hex::encode(hash),
                slot,
                diff,
                prev_diff: diff,
                diff_changed: Instant::now() - DIFF_GRACE,
                seen: HashSet::new(),
                seen_tip: job.prev_hash,
                invalid_run: 0,
                window_start: Instant::now(),
                window_shares: 0,
            });
            vec![
                reply(&req.id, json!({"status": "ok", "slot": slot})),
                format!("{}\n", json!({"method": "set_difficulty", "params": {"difficulty": diff}})),
                job_message(&job, slot, diff),
            ]
        }
        "submit" => {
            let Some(s) = sess.as_mut() else {
                return vec![error(&req.id, -5, "not logged in")];
            };
            let (Some(job_id), Some(nonce)) = (
                req.params.get("job_id").and_then(Value::as_u64),
                req.params.get("nonce").and_then(Value::as_u64),
            ) else {
                return vec![error(&req.id, -1, "job_id and nonce are required")];
            };
            match submit(shared, s, job_id, nonce).await {
                Ok(Submit::Share) => {
                    let mut out = vec![reply(&req.id, json!({"accepted": true}))];
                    out.extend(retarget(shared, s));
                    out
                }
                Ok(Submit::Block) => {
                    let mut out = vec![reply(&req.id, json!({"accepted": true, "block": true}))];
                    out.extend(retarget(shared, s));
                    out
                }
                Err((code, msg)) => vec![error(&req.id, code, msg)],
            }
        }
        _ => vec![error(&req.id, -32601, "unknown method")],
    }
}

enum Submit {
    Share,
    Block,
}

async fn submit(
    shared: &Arc<Shared>,
    s: &mut Session,
    job_id: u64,
    nonce: u64,
) -> std::result::Result<Submit, (i32, &'static str)> {
    let Some(job) = shared.find_job(job_id) else {
        return Err((21, "stale job"));
    };
    if job.prev_hash != s.seen_tip {
        s.seen.clear();
        s.seen_tip = job.prev_hash;
    }
    if (nonce >> NONCE_SLOT_SHIFT) as u16 != s.slot {
        s.invalid_run += 1;
        shared.shares_bad.fetch_add(1, Ordering::Relaxed);
        return Err((23, "nonce is outside this miner's slot"));
    }
    if !s.seen.insert((job_id, nonce)) {
        s.invalid_run += 1;
        return Err((22, "duplicate share"));
    }

    // RandomX is expensive: bound how many hashes run at once.
    let permit = shared.verify.acquire().await.map_err(|_| (50, "shutting down"))?;
    let header = job.header_with_nonce(nonce);
    let seed = job.seed;
    let hash_val = tokio::task::spawn_blocking(move || {
        U256::from_big_endian(&adel_consensus::pow::pow_hash(&header, &seed).0)
    })
    .await
    .map_err(|_| (50, "verification failed"))?;
    drop(permit);

    // Which difficulty did this hash reach? Current first, previous within the grace window.
    let weight = if hash_val <= pplns::share_target(s.diff) {
        Some(s.diff)
    } else if s.diff_changed.elapsed() < DIFF_GRACE && hash_val <= pplns::share_target(s.prev_diff) {
        Some(s.prev_diff)
    } else {
        None
    };
    let is_block = hash_val <= job.net_target;
    let weight = match (weight, is_block) {
        (Some(w), _) => w,
        // A block-level hash is always a share, even if vardiff is above it.
        (None, true) => s.diff,
        (None, false) => {
            s.invalid_run += 1;
            shared.shares_bad.fetch_add(1, Ordering::Relaxed);
            return Err((23, "low difficulty share"));
        }
    };

    s.invalid_run = 0;
    s.window_shares += 1;
    shared.shares_ok.fetch_add(1, Ordering::Relaxed);
    let now = unix_secs();
    if let Err(e) = shared.db.lock().unwrap().add_share(&s.address_hex, weight, job.height, now) {
        warn!("could not record share: {e}");
        return Err((50, "pool database error"));
    }

    if is_block {
        found_block(shared, &job, nonce).await;
        return Ok(Submit::Block);
    }
    Ok(Submit::Share)
}

/// Submit a solved block to the node and, if it becomes the tip, fix the
/// credits of the PPLNS window.
async fn found_block(shared: &Arc<Shared>, job: &Arc<Job>, nonce: u64) {
    let block = job.block(nonce);
    let hash = hex::encode(block.header.hash());
    let raw = match bincode::serialize(&block) {
        Ok(b) => hex::encode(b),
        Err(e) => {
            warn!("cannot serialise block: {e}");
            return;
        }
    };
    match shared.rpc.submit_block(&raw).await {
        Ok(status) if status == "ok" => {
            info!(height = job.height, %hash, reward = job.reward, "BLOCK FOUND");
            shared.blocks_found.fetch_add(1, Ordering::Relaxed);
            let net_diff = pplns::net_difficulty(job.net_target);
            let window = pplns::window_weight(shared.cfg.pplns_factor, net_diff);
            let (net, fee) = pplns::split_reward(job.reward, shared.cfg.fee_bps);
            let mut db = shared.db.lock().unwrap();
            let result = db.window_shares(window).and_then(|shares| {
                let credits = pplns::distribute(shares, window, net);
                info!(miners = credits.len(), net, fee, "credits fixed for block");
                db.insert_block(&hash, job.height, job.reward, &credits)
            });
            match result {
                Ok(()) => {
                    if let Err(e) = db.prune_shares(window) {
                        warn!("prune failed: {e}");
                    }
                }
                Err(e) => warn!(%hash, "BLOCK ACCEPTED BUT CREDITS NOT SAVED: {e}"),
            }
        }
        Ok(status) => info!(height = job.height, %status, "block not on the best chain"),
        Err(e) => warn!(height = job.height, "node rejected the block: {e}"),
    }
}

/// Adjust the miner's difficulty so it submits about one share per `share_secs`.
fn retarget(shared: &Arc<Shared>, s: &mut Session) -> Vec<String> {
    let elapsed = s.window_start.elapsed().as_secs_f64();
    if s.window_shares < 6 && elapsed < 90.0 {
        return Vec::new();
    }
    let Some(job) = shared.current_job() else {
        return Vec::new();
    };
    let avg = (elapsed / s.window_shares.max(1) as f64).max(0.01);
    let ratio = (shared.cfg.share_secs as f64 / avg).clamp(0.25, 4.0);
    let net_diff = pplns::net_difficulty(job.net_target).max(1);
    let new = ((s.diff as f64 * ratio) as u64).clamp(shared.cfg.min_diff.max(1), net_diff);
    s.window_start = Instant::now();
    s.window_shares = 0;
    // Ignore changes under 25%: they are noise.
    if new.abs_diff(s.diff) * 4 < s.diff {
        return Vec::new();
    }
    info!(address = %s.address_hex, from = s.diff, to = new, "vardiff");
    s.prev_diff = s.diff;
    s.diff = new;
    s.diff_changed = Instant::now();
    vec![
        format!("{}\n", json!({"method": "set_difficulty", "params": {"difficulty": new}})),
        job_message(&job, s.slot, new),
    ]
}

pub fn unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
