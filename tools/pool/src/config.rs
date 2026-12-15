use clap::Parser;
use std::net::SocketAddr;
use std::path::PathBuf;

#[derive(Debug, Clone, Parser)]
#[command(name = "adel-pool", about = "ADEL mining pool (PPLNS)")]
pub struct Config {
    /// JSON-RPC URL of the Adel node. Set ADEL_RPC_TOKEN if it needs a token.
    #[arg(long, default_value = "http://127.0.0.1:8332")]
    pub rpc_url: String,

    /// Address miners connect to. Put it behind a firewall rule or proxy.
    #[arg(long, default_value = "0.0.0.0:3333")]
    pub listen: SocketAddr,

    /// Pool wallet keypair JSON; created if missing. It receives the
    /// coinbase and signs payouts: keep it private and backed up.
    #[arg(long, default_value = "./pool_keypair.json")]
    pub keypair_file: PathBuf,

    /// SQLite accounting database.
    #[arg(long, default_value = "./pool.db")]
    pub db_path: PathBuf,

    /// Run on mainnet instead of testnet.
    #[arg(long)]
    pub mainnet: bool,

    /// Pool fee in basis points (100 = 1%).
    #[arg(long, default_value_t = 100)]
    pub fee_bps: u64,

    /// PPLNS window as a multiple of the network difficulty.
    #[arg(long, default_value_t = 2)]
    pub pplns_factor: u64,

    /// Smallest balance (satoshis) that is paid out.
    #[arg(long, default_value_t = 100_000_000)]
    pub min_payout: u64,

    /// Seconds between payout rounds.
    #[arg(long, default_value_t = 600)]
    pub payout_interval: u64,

    /// Network fee (satoshis) of each payout transaction; paid by the pool.
    #[arg(long, default_value_t = 50_000)]
    pub payout_fee: u64,

    /// Most recipients in one payout transaction.
    #[arg(long, default_value_t = 60)]
    pub payout_batch: usize,

    /// Difficulty a new miner starts at.
    #[arg(long, default_value_t = 256)]
    pub initial_diff: u64,

    /// Smallest share difficulty vardiff may assign.
    #[arg(long, default_value_t = 16)]
    pub min_diff: u64,

    /// Target seconds between shares of one miner.
    #[arg(long, default_value_t = 15)]
    pub share_secs: u64,

    /// Seconds before an unchanged job is rebuilt with fresh transactions.
    #[arg(long, default_value_t = 30)]
    pub job_refresh: u64,

    /// Connections allowed per source IP.
    #[arg(long, default_value_t = 16)]
    pub max_conns_per_ip: usize,

    /// Total connections allowed.
    #[arg(long, default_value_t = 2000)]
    pub max_conns: usize,

    /// Threads that verify RandomX shares (0 = number of CPUs).
    #[arg(long, default_value_t = 0)]
    pub verify_threads: usize,
}
