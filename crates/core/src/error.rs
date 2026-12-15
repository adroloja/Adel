use thiserror::Error;

// ── Top-level error ───────────────────────────────────────────────────────────

#[derive(Debug, Error)]
pub enum AdelError {
    #[error(transparent)]
    Validation(#[from] ValidationError),
    #[error(transparent)]
    Utxo(#[from] UtxoError),
    #[error(transparent)]
    Encoding(#[from] EncodingError),
    #[error("invalid address: {0}")]
    InvalidAddress(String),
    #[error("unknown address version byte {0:#04x}")]
    UnknownAddressVersion(u8),
    #[error("address checksum mismatch")]
    AddressChecksumMismatch,
    #[error("transaction has no inputs")]
    EmptyInputs,
    #[error("transaction has no outputs")]
    EmptyOutputs,
    #[error("output amount overflow")]
    OutputOverflow,
    #[error("fee below minimum: got {got}, min {min}")]
    FeeTooLow { got: u64, min: u64 },
    #[error("block forks further back than the reorg limit")]
    ReorgLimit,
    #[error("block parent is unknown")]
    UnknownParent,
    #[error("storage error: {0}")]
    Storage(String),
    #[error("network error: {0}")]
    Network(String),
    #[error("internal error: {0}")]
    Internal(String),
}

pub type AdelResult<T> = Result<T, AdelError>;

// ── Validation errors ─────────────────────────────────────────────────────────

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ValidationError {
    // Transaction structural
    #[error("transaction has no inputs")]
    EmptyInputs,
    #[error("transaction has no outputs")]
    EmptyOutputs,
    #[error("fee below minimum: got {got}, min {min}")]
    FeeTooLow { got: u64, min: u64 },
    #[error("output amount overflow")]
    OutputOverflow,
    #[error("coinbase not mature: height {current}, matured at {matures_at}")]
    CoinbaseImmature { current: u64, matures_at: u64 },
    #[error("signature count mismatch: expected {expected}, got {got}")]
    SignatureCountMismatch { expected: usize, got: usize },

    // Signature / key
    #[error("malformed transaction or block: {0}")]
    Malformed(&'static str),
    #[error("declared fee {declared} differs from inputs minus outputs {actual}")]
    FeeMismatch { declared: u64, actual: u64 },
    #[error("invalid transaction signature")]
    InvalidSignature,
    #[error("invalid public key length: got {got} bytes")]
    InvalidPublicKeyLength { got: usize },

    // UTXO / spending
    #[error("input {index} references non-existent UTXO {txid}:{out_idx}")]
    MissingUtxo { index: usize, txid: String, out_idx: u32 },
    #[error("double-spend: input {0} appears more than once")]
    DoubleSpend(usize),
    #[error("insufficient funds: inputs={inputs}, outputs+fee={required}")]
    InsufficientFunds { inputs: u64, required: u64 },
    #[error("public key does not match UTXO recipient")]
    RecipientMismatch,

    // Block structural
    #[error("block exceeds max size: {size} > {max}")]
    BlockTooLarge { size: usize, max: usize },
    #[error("block height mismatch: expected {expected}, got {got}")]
    BlockHeightMismatch { expected: u64, got: u64 },
    #[error("invalid previous block hash")]
    InvalidPrevHash,
    #[error("invalid merkle root")]
    InvalidMerkleRoot,
    #[error("invalid block timestamp: {0}")]
    InvalidTimestamp(String),
    #[error("block hash does not meet difficulty target")]
    InsufficientWork,
    #[error("wrong difficulty target: expected {expected}, got {got}")]
    WrongDifficultyTarget { expected: String, got: String },
    #[error("too many transactions in block: {count} > {max}")]
    TooManyTransactions { count: usize, max: usize },
    #[error("missing coinbase transaction")]
    MissingCoinbase,
    #[error("multiple coinbase transactions in block")]
    MultipleCoinbase,
    #[error("coinbase reward {reward} exceeds allowed {max_allowed}")]
    ExcessiveCoinbaseReward { reward: u64, max_allowed: u64 },
    #[error("block uses wrong consensus phase")]
    WrongConsensusPhase,

    // BFT
    #[error("BFT quorum not reached: have {have}, need {need}")]
    InsufficientBftQuorum { have: usize, need: usize },
    #[error("duplicate BFT vote from validator")]
    DuplicateBftVote,

    // Transition
    #[error("PoS block submitted before PoW→PoS transition")]
    PrematurePoSBlock,
    #[error("PoW block submitted after PoW→PoS transition")]
    PostTransitionPoWBlock,
}

// ── UTXO errors ───────────────────────────────────────────────────────────────

#[derive(Debug, Error, PartialEq, Eq)]
pub enum UtxoError {
    #[error("UTXO {txid}:{idx} not found")]
    NotFound { txid: String, idx: u32 },
    #[error("UTXO {txid}:{idx} already exists (duplicate output)")]
    AlreadyExists { txid: String, idx: u32 },
    #[error("integer overflow computing total UTXO value")]
    Overflow,
}

// ── Encoding errors ───────────────────────────────────────────────────────────

#[derive(Debug, Error)]
pub enum EncodingError {
    #[error("bincode serialize error: {0}")]
    BincodeSer(String),
    #[error("bincode deserialize error: {0}")]
    BincodeDe(String),
    #[error("hex decode error: {0}")]
    Hex(String),
    #[error("invalid address: {0}")]
    InvalidAddress(String),
    #[error("address checksum mismatch")]
    ChecksumMismatch,
    #[error("unknown address version byte {0:#04x}")]
    UnknownVersion(u8),
}

impl PartialEq for EncodingError {
    fn eq(&self, other: &Self) -> bool {
        // Rough equality for tests
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }
}
impl Eq for EncodingError {}
