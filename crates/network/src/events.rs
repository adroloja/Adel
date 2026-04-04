use libp2p::{Multiaddr, PeerId};
use bgd_core::{Block, Transaction};
use crate::protocol::WireBftVote;

/// Opaque ID for a pending blocks request from a remote peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockRequestId(pub u64);

#[derive(Debug)]
pub enum NetworkEvent {
    PeerConnected   { peer_id: PeerId, address: Multiaddr },
    PeerDisconnected { peer_id: PeerId },
    PeerBanned      { peer_id: PeerId },
    /// New block received via gossip (full block)
    BlockGossip     { from: PeerId, block: Box<Block> },
    /// New transaction received via gossip (with pubkeys for signature verification)
    TxGossip        { from: PeerId, tx: Transaction, pubkeys: Vec<Vec<u8>> },
    /// BFT vote received via gossip
    BftVoteGossip   { from: PeerId, vote: WireBftVote },
    /// A single block received during IBD (ordered from peer)
    SyncBlock       { block: Box<Block> },
    /// IBD progress
    SyncProgress    { current: u64, target: u64, percent: f32 },
    /// IBD completed
    SyncDone,
    /// A remote peer wants blocks; respond with NetworkCommand::SendBlocks
    BlocksRequested { peer_id: PeerId, start_height: u64, max_count: u16, request_id: BlockRequestId },
    /// Round-trip latency measured by the ping behaviour
    Latency         { peer_id: PeerId, latency_ms: u64 },
}

#[derive(Debug)]
pub enum NetworkCommand {
    BroadcastBlock(Box<Block>),
    BroadcastTx(Transaction, Vec<Vec<u8>>),
    BroadcastBftVote(WireBftVote),
    ConnectPeer(Multiaddr),
    DisconnectPeer(PeerId),
    /// Start Initial Block Download from height `local_height` up to `target`
    StartIbd { local_height: u64, target_height: u64 },
    /// Respond to a BlocksRequested event
    SendBlocks { request_id: BlockRequestId, blocks: Vec<Block> },
    /// Query current peer list
    GetPeers(tokio::sync::oneshot::Sender<Vec<crate::peer::PeerInfo>>),
    /// Update the local chain height so we can answer GetStatus requests correctly
    UpdateLocalHeight(u64),
}
