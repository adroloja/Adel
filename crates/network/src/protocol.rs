//! Wire protocol message types.
//!
//! Each message is prefixed with a 1-byte MessageId discriminant and a
//! 4-byte little-endian payload length, then the bincode-serialized payload.

use bgd_core::{
    block::{Block, BlockHeader},
    transaction::Transaction,
    Hash256, TxHash,
};
use serde::{Deserialize, Serialize};

/// A BFT vote as transmitted over the wire.
///
/// The consensus crate holds the full in-memory `BftVote`; this is the
/// serializable subset needed by the network layer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WireBftVote {
    /// Hash of the block being voted on.
    pub block_hash: Hash256,
    /// `BLAKE3(validator_public_key)` — identifies the voter.
    pub voter_pubkey_hash: [u8; 32],
    /// BFT round this vote was cast in.
    pub round: u32,
    /// 0x01 = Prevote, 0x02 = Precommit.
    pub vote_type: u8,
    /// Dilithium3 signature (~3,293 bytes).
    pub signature: Vec<u8>,
}

/// Message type discriminants (1 byte each).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum MessageId {
    // Connection management
    Handshake      = 0x00,
    // Block propagation
    NewBlock       = 0x01,
    NewBlockHeader = 0x02,
    // Transaction propagation
    TxBroadcast    = 0x03,
    TxBatch        = 0x04,
    // Sync
    GetBlocks      = 0x10,
    GetHeaders     = 0x11,
    BlockResponse  = 0x12,
    HeaderResponse = 0x13,
    GetMempool     = 0x14,
    MempoolResponse = 0x15,
    // BFT
    BftVote        = 0x20,
    BftFinality    = 0x21,
    // Utility
    Ping           = 0xFE,
    Pong           = 0xFF,
}

// ── Message payloads ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Handshake {
    /// Protocol version
    pub version: u32,
    /// 4-byte chain magic
    pub network_magic: [u8; 4],
    /// Genesis block hash
    pub genesis_hash: Hash256,
    /// Sender's current best height
    pub best_height: u64,
    /// Sender's best block hash
    pub best_hash: Hash256,
    /// User-agent string (e.g. "bgd/0.1.0")
    pub user_agent: String,
    /// Capabilities bitmask (reserved, set to 0)
    pub capabilities: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GetBlocks {
    /// Request blocks starting from this height
    pub start_height: u64,
    /// Maximum number of blocks to return (≤ 500)
    pub max_count: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GetHeaders {
    pub start_height: u64,
    pub max_count: u16,
}

/// A transaction broadcast over the P2P network, including the Dilithium3
/// public keys needed to verify its signatures on the receiving end.
///
/// One entry in `pubkeys` per entry in `tx.signatures`, in the same order.
/// Each entry is the raw 1952-byte Dilithium3 public key.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TxAnnouncement {
    pub tx:      Transaction,
    pub pubkeys: Vec<Vec<u8>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TxBatch {
    pub transactions: Vec<Transaction>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BftFinality {
    pub checkpoint_height: u64,
    pub block_hash: Hash256,
    /// Aggregated precommit votes (≥ 2/3 quorum)
    pub votes: Vec<WireBftVote>,
}

/// The top-level enum over all network messages.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Message {
    Handshake(Handshake),
    NewBlock(Box<Block>),
    NewBlockHeader(BlockHeader),
    TxBroadcast(TxAnnouncement),
    TxBatch(TxBatch),
    GetBlocks(GetBlocks),
    GetHeaders(GetHeaders),
    BlockResponse(Vec<Block>),
    HeaderResponse(Vec<BlockHeader>),
    BftVote(WireBftVote),
    BftFinality(BftFinality),
    Ping(u64),
    Pong(u64),
    GetMempool,
    MempoolResponse(Vec<TxHash>),
}

impl Message {
    pub fn id(&self) -> MessageId {
        match self {
            Message::Handshake(_)      => MessageId::Handshake,
            Message::NewBlock(_)       => MessageId::NewBlock,
            Message::NewBlockHeader(_) => MessageId::NewBlockHeader,
            Message::TxBroadcast(_)    => MessageId::TxBroadcast,
            Message::TxBatch(_)        => MessageId::TxBatch,
            Message::GetBlocks(_)      => MessageId::GetBlocks,
            Message::GetHeaders(_)     => MessageId::GetHeaders,
            Message::BlockResponse(_)  => MessageId::BlockResponse,
            Message::HeaderResponse(_) => MessageId::HeaderResponse,
            Message::BftVote(_)        => MessageId::BftVote,
            Message::BftFinality(_)    => MessageId::BftFinality,
            Message::Ping(_)           => MessageId::Ping,
            Message::Pong(_)           => MessageId::Pong,
            Message::GetMempool        => MessageId::GetMempool,
            Message::MempoolResponse(_) => MessageId::MempoolResponse,
        }
    }

    /// Serialize to bytes: [msg_id(1)] [len(4 LE)] [payload]
    pub fn encode(&self) -> Result<Vec<u8>, bincode::Error> {
        let payload = bincode::serialize(self)?;
        let mut out = Vec::with_capacity(5 + payload.len());
        out.push(self.id() as u8);
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&payload);
        Ok(out)
    }

    /// Deserialize from the payload slice (after stripping the 5-byte header).
    pub fn decode(bytes: &[u8]) -> Result<Self, bincode::Error> {
        bincode::deserialize(bytes)
    }
}
