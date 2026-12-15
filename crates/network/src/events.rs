use libp2p::{gossipsub::MessageId, Multiaddr, PeerId};
use adel_core::{Block, Transaction};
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
    ///
    /// Gossip is not forwarded until it is answered with
    /// `NetworkCommand::ReportValidation`.
    BlockGossip     { from: PeerId, message_id: MessageId, block: Box<Block> },
    /// New transaction received via gossip
    TxGossip        { from: PeerId, message_id: MessageId, tx: Transaction },
    /// BFT vote received via gossip
    BftVoteGossip   { from: PeerId, vote: WireBftVote },
    /// A single block received during IBD (ordered from peer)
    SyncBlock       { from: PeerId, block: Box<Block> },
    /// IBD progress
    SyncProgress    { current: u64, target: u64, percent: f32 },
    /// IBD completed
    SyncDone,
    /// A remote peer wants blocks; respond with NetworkCommand::SendBlocks
    BlocksRequested { peer_id: PeerId, start_height: u64, max_count: u16, request_id: BlockRequestId },
    /// Round-trip latency measured by the ping behaviour
    Latency         { peer_id: PeerId, latency_ms: u64 },
}

/// Outcome of validating a gossip message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Valid: relay it.
    Accept,
    /// Not provably bad (duplicate, orphan, policy): do not relay.
    Ignore,
    /// Invalid: do not relay and penalise the sender.
    Reject,
}

#[derive(Debug)]
pub enum NetworkCommand {
    BroadcastBlock(Box<Block>),
    BroadcastTx(Transaction),
    /// Verdict on a gossip message: forward it, drop it, or drop and penalise.
    ReportValidation { from: PeerId, message_id: MessageId, verdict: Verdict },
    /// The peer sent something invalid outside gossip.
    Penalize(PeerId),
    /// Ask a peer for its height and sync from it (e.g. after an orphan block).
    SyncFrom(PeerId),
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
