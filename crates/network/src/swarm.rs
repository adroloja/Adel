//! libp2p Swarm manager and event loop.

use std::{
    collections::HashMap,
    path::Path,
    time::Duration,
};

use libp2p::{
    gossipsub::{self, IdentTopic, TopicHash},
    identify,
    kad::{self, store::MemoryStore},
    multiaddr::Protocol,
    noise,
    ping,
    request_response::{self, InboundRequestId, OutboundRequestId, ResponseChannel},
    swarm::SwarmEvent,
    tcp, yamux, Multiaddr, PeerId, Swarm, SwarmBuilder,
};
use futures::StreamExt as _;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use bgd_core::{Block, Transaction};

use crate::{
    behaviour::{AdelBehaviour, AdelBehaviourEvent, BincodeSyncCodec, SyncRequest, SyncResponse},
    config::NetworkConfig,
    events::{BlockRequestId, NetworkCommand, NetworkEvent},
    peer::{PeerDirection, PeerInfo, PeerManager},
    protocol::{TxAnnouncement, WireBftVote},
};

// ── Topic constants ───────────────────────────────────────────────────────────

const TOPIC_BLOCKS: &str = "/bgd/blocks/1.0";
const TOPIC_TXS:    &str = "/bgd/txs/1.0";
const TOPIC_BFT:    &str = "/bgd/bft/1.0";

// ── Ban scoring ───────────────────────────────────────────────────────────────

/// Score added per "strike". Three strikes (3 × 34 = 102 ≥ 100) = banned.
const STRIKE_SCORE: u32 = 34;

// ── IBD state ─────────────────────────────────────────────────────────────────

const SYNC_BATCH_SIZE: u16 = 500;

struct IbdState {
    sync_peer: PeerId,
    target_height: u64,
    next_height: u64,
    pending: Option<OutboundRequestId>,
}

impl IbdState {
    fn percent(&self) -> f32 {
        if self.target_height == 0 { return 100.0; }
        (self.next_height as f32 / self.target_height as f32 * 100.0).min(100.0)
    }
}

// ── SwarmManager ──────────────────────────────────────────────────────────────

/// Handle to the background libp2p swarm task.
///
/// All broadcast/command methods take `&self` (they send to an internal mpsc
/// channel).  `next_event` also takes `&self` thanks to the `Mutex` wrapper
/// around the event receiver, making `Arc<SwarmManager>` usable across tasks.
pub struct SwarmManager {
    pub local_peer_id: PeerId,
    cmd_tx: mpsc::Sender<NetworkCommand>,
    /// Interior-mutable receiver so that `next_event` can take `&self`.
    event_rx: tokio::sync::Mutex<mpsc::Receiver<NetworkEvent>>,
}

/// Load a persisted Ed25519 keypair from `path`, or generate a fresh one and
/// save it so the peer ID stays stable across restarts.
fn load_or_generate_keypair(path: Option<&Path>) -> libp2p::identity::Keypair {
    if let Some(p) = path {
        // Try to load existing keypair
        if let Ok(bytes) = std::fs::read(p) {
            if let Ok(kp) = libp2p::identity::Keypair::from_protobuf_encoding(&bytes) {
                return kp;
            }
            warn!("identity file corrupt, generating new keypair");
        }
        // Generate new and persist
        let kp = libp2p::identity::Keypair::generate_ed25519();
        if let Ok(encoded) = kp.to_protobuf_encoding() {
            if let Some(parent) = p.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            match std::fs::write(p, &encoded) {
                Ok(_)  => info!(path = %p.display(), "node identity saved"),
                Err(e) => warn!(path = %p.display(), err = %e, "failed to save identity"),
            }
        }
        kp
    } else {
        libp2p::identity::Keypair::generate_ed25519()
    }
}

impl SwarmManager {
    /// Build the swarm, subscribe to gossip topics, and spawn the event loop.
    pub async fn start(config: NetworkConfig) -> Result<Self, NetworkError> {
        let (cmd_tx, cmd_rx) = mpsc::channel::<NetworkCommand>(256);
        let (event_tx, event_rx) = mpsc::channel::<NetworkEvent>(1024);

        let keypair = load_or_generate_keypair(config.identity_path.as_deref());
        let local_peer_id = PeerId::from(keypair.public());
        info!(peer_id = %local_peer_id, "starting libp2p node");

        let swarm = build_swarm(keypair.clone(), &config)
            .map_err(|e| NetworkError::Transport(e.to_string()))?;

        tokio::spawn(swarm_task(swarm, config, cmd_rx, event_tx));

        Ok(SwarmManager {
            local_peer_id,
            cmd_tx,
            event_rx: tokio::sync::Mutex::new(event_rx),
        })
    }

    /// Receive the next network event (returns `None` if the swarm has stopped).
    pub async fn next_event(&self) -> Option<NetworkEvent> {
        self.event_rx.lock().await.recv().await
    }

    // ── Convenience methods ──────────────────────────────────────────────────

    pub async fn broadcast_block(&self, block: Block) -> Result<(), NetworkError> {
        self.send(NetworkCommand::BroadcastBlock(Box::new(block))).await
    }

    pub async fn broadcast_tx(&self, tx: Transaction, pubkeys: Vec<Vec<u8>>) -> Result<(), NetworkError> {
        self.send(NetworkCommand::BroadcastTx(tx, pubkeys)).await
    }

    pub async fn broadcast_bft_vote(&self, vote: WireBftVote) -> Result<(), NetworkError> {
        self.send(NetworkCommand::BroadcastBftVote(vote)).await
    }

    pub async fn connect(&self, addr: Multiaddr) -> Result<(), NetworkError> {
        self.send(NetworkCommand::ConnectPeer(addr)).await
    }

    pub async fn start_ibd(&self, local_height: u64, target_height: u64) -> Result<(), NetworkError> {
        self.send(NetworkCommand::StartIbd { local_height, target_height }).await
    }

    pub async fn send_blocks(&self, request_id: BlockRequestId, blocks: Vec<Block>) -> Result<(), NetworkError> {
        self.send(NetworkCommand::SendBlocks { request_id, blocks }).await
    }

    pub async fn peers(&self) -> Result<Vec<PeerInfo>, NetworkError> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.send(NetworkCommand::GetPeers(tx)).await?;
        rx.await.map_err(|_| NetworkError::ChannelClosed)
    }

    pub async fn update_local_height(&self, height: u64) -> Result<(), NetworkError> {
        self.send(NetworkCommand::UpdateLocalHeight(height)).await
    }

    async fn send(&self, cmd: NetworkCommand) -> Result<(), NetworkError> {
        self.cmd_tx.send(cmd).await.map_err(|_| NetworkError::ChannelClosed)
    }
}

// ── Error type ────────────────────────────────────────────────────────────────

#[derive(Debug, thiserror::Error)]
pub enum NetworkError {
    #[error("transport error: {0}")]
    Transport(String),
    #[error("configuration error: {0}")]
    Config(String),
    #[error("channel closed")]
    ChannelClosed,
}

// ── Swarm builder ─────────────────────────────────────────────────────────────

fn build_swarm(
    keypair: libp2p::identity::Keypair,
    config: &NetworkConfig,
) -> Result<Swarm<AdelBehaviour>, Box<dyn std::error::Error>> {
    let local_peer_id = PeerId::from(keypair.public());

    // Gossipsub
    let gs_config = gossipsub::ConfigBuilder::default()
        .heartbeat_interval(Duration::from_secs(1))
        .validation_mode(gossipsub::ValidationMode::Strict)
        .build()
        .map_err(|e| e.to_string())?;
    let gossipsub = gossipsub::Behaviour::new(
        gossipsub::MessageAuthenticity::Signed(keypair.clone()),
        gs_config,
    )
    .map_err(|e| e.to_string())?;

    // Kademlia
    let mut kademlia = kad::Behaviour::new(local_peer_id, MemoryStore::new(local_peer_id));
    for addr_str in config.bootstrap_addrs() {
        if let Ok(addr) = addr_str.parse::<Multiaddr>() {
            // Extract peer ID from the /p2p/... component
            if let Some(Protocol::P2p(peer_id)) = addr.iter().last() {
                let addr_no_p2p: Multiaddr = addr.iter()
                    .filter(|p| !matches!(p, Protocol::P2p(_)))
                    .collect();
                kademlia.add_address(&peer_id, addr_no_p2p);
            }
        }
    }

    // Identify
    let identify = identify::Behaviour::new(
        identify::Config::new("/bgd/id/1.0.0".into(), keypair.public()),
    );

    // Ping
    let ping = ping::Behaviour::new(ping::Config::new());

    // Request-response (sync)
    let request_response = request_response::Behaviour::<BincodeSyncCodec>::new(
        [(libp2p::StreamProtocol::new("/bgd/sync/1.0"), request_response::ProtocolSupport::Full)],
        request_response::Config::default(),
    );

    let swarm = SwarmBuilder::with_existing_identity(keypair)
        .with_tokio()
        .with_tcp(tcp::Config::default(), noise::Config::new, yamux::Config::default)?
        .with_behaviour(|_| {
            Ok(AdelBehaviour { gossipsub, kademlia, identify, ping, request_response })
        })?
        .with_swarm_config(|c: libp2p::swarm::Config| c.with_idle_connection_timeout(Duration::from_secs(60)))
        .build();

    Ok(swarm)
}

// ── Swarm task ────────────────────────────────────────────────────────────────

async fn swarm_task(
    mut swarm: Swarm<AdelBehaviour>,
    config: NetworkConfig,
    mut cmd_rx: mpsc::Receiver<NetworkCommand>,
    event_tx: mpsc::Sender<NetworkEvent>,
) {
    // Listen
    let listen_addr: Multiaddr = format!("/ip4/0.0.0.0/tcp/{}", config.listen_port)
        .parse()
        .expect("valid listen multiaddr");
    if let Err(e) = swarm.listen_on(listen_addr) {
        warn!("failed to listen: {e}");
    }

    // Subscribe to gossip topics
    let block_topic = IdentTopic::new(TOPIC_BLOCKS);
    let tx_topic    = IdentTopic::new(TOPIC_TXS);
    let bft_topic   = IdentTopic::new(TOPIC_BFT);
    let _ = swarm.behaviour_mut().gossipsub.subscribe(&block_topic);
    let _ = swarm.behaviour_mut().gossipsub.subscribe(&tx_topic);
    let _ = swarm.behaviour_mut().gossipsub.subscribe(&bft_topic);

    // Dial bootstrap peers
    for addr_str in config.bootstrap_addrs() {
        if let Ok(addr) = addr_str.parse::<Multiaddr>() {
            let _ = swarm.dial(addr);
        }
    }

    // State
    let peer_manager = PeerManager::new(config.min_connections, config.max_connections);
    let mut ibd: Option<IbdState> = None;
    // pending_responses: maps our opaque BlockRequestId → (InboundRequestId, ResponseChannel)
    let mut pending_resp: HashMap<BlockRequestId, (InboundRequestId, ResponseChannel<SyncResponse>)> = HashMap::new();
    let mut next_resp_id: u64 = 0;
    let mut local_height: u64 = 0;
    let mut maintenance = tokio::time::interval(Duration::from_secs(30));
    let block_topic_hash: TopicHash = block_topic.hash();
    let tx_topic_hash:    TopicHash = tx_topic.hash();
    let bft_topic_hash:   TopicHash = bft_topic.hash();

    loop {
        tokio::select! {
            event = swarm.next() => {
                let Some(event) = event else { break };
                handle_swarm_event(
                    event, &mut swarm, &peer_manager,
                    &event_tx, &mut ibd, &mut pending_resp, &mut next_resp_id,
                    local_height,
                    &block_topic_hash, &tx_topic_hash, &bft_topic_hash,
                ).await;
            }
            cmd = cmd_rx.recv() => {
                match cmd {
                    None => break,
                    Some(cmd) => handle_command(
                        cmd, &mut swarm, &peer_manager, &mut ibd, &mut pending_resp,
                        &mut local_height,
                    ).await,
                }
            }
            _ = maintenance.tick() => {
                // Ensure minimum outbound connections via Kademlia bootstrap
                if peer_manager.len() < config.min_connections {
                    let _ = swarm.behaviour_mut().kademlia.bootstrap();
                }
            }
        }
    }
}

// ── Event handler ─────────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
async fn handle_swarm_event(
    event: SwarmEvent<AdelBehaviourEvent>,
    swarm: &mut Swarm<AdelBehaviour>,
    peer_manager: &PeerManager,
    event_tx: &mpsc::Sender<NetworkEvent>,
    ibd: &mut Option<IbdState>,
    pending_resp: &mut HashMap<BlockRequestId, (InboundRequestId, ResponseChannel<SyncResponse>)>,
    next_resp_id: &mut u64,
    local_height: u64,
    block_topic: &TopicHash,
    tx_topic: &TopicHash,
    bft_topic: &TopicHash,
) {
    match event {
        SwarmEvent::NewListenAddr { address, .. } => {
            info!(addr = %address, "listening");
        }
        SwarmEvent::ConnectionEstablished { peer_id, endpoint, .. } => {
            let address  = endpoint.get_remote_address().clone();
            let direction = if endpoint.is_dialer() { PeerDirection::Outbound } else { PeerDirection::Inbound };
            let info = PeerInfo::new(peer_id.to_string(), address.to_string(), direction);
            peer_manager.add(info);
            info!(peer = %peer_id, "connection established");
            let _ = event_tx.send(NetworkEvent::PeerConnected { peer_id, address }).await;

            // Start IBD immediately after first outbound connection if not already in progress
            if ibd.is_none() && direction == PeerDirection::Outbound {
                // Request status from peer
                let _ = swarm.behaviour_mut().request_response.send_request(&peer_id, SyncRequest::GetStatus);
            }
        }
        SwarmEvent::ConnectionClosed { peer_id, .. } => {
            peer_manager.remove(&peer_id.to_string());
            debug!(peer = %peer_id, "connection closed");
            let _ = event_tx.send(NetworkEvent::PeerDisconnected { peer_id }).await;
        }
        SwarmEvent::OutgoingConnectionError { peer_id, error, .. } => {
            warn!(peer = ?peer_id, err = %error, "outgoing connection failed");
        }
        SwarmEvent::Behaviour(behaviour_event) => {
            handle_behaviour_event(
                behaviour_event, swarm, peer_manager, event_tx, ibd,
                pending_resp, next_resp_id, local_height, block_topic, tx_topic, bft_topic,
            ).await;
        }
        _ => {}
    }
}

async fn handle_behaviour_event(
    event: AdelBehaviourEvent,
    swarm: &mut Swarm<AdelBehaviour>,
    peer_manager: &PeerManager,
    event_tx: &mpsc::Sender<NetworkEvent>,
    ibd: &mut Option<IbdState>,
    pending_resp: &mut HashMap<BlockRequestId, (InboundRequestId, ResponseChannel<SyncResponse>)>,
    next_resp_id: &mut u64,
    local_height: u64,
    block_topic: &TopicHash,
    tx_topic: &TopicHash,
    bft_topic: &TopicHash,
) {
    match event {
        // ── Gossipsub ────────────────────────────────────────────────────────
        AdelBehaviourEvent::Gossipsub(gossipsub::Event::Message { propagation_source, message, .. }) => {
            let topic = &message.topic;
            if topic == block_topic {
                match bincode::deserialize::<Block>(&message.data) {
                    Ok(block) => {
                        let _ = event_tx.send(NetworkEvent::BlockGossip {
                            from: propagation_source,
                            block: Box::new(block),
                        }).await;
                    }
                    Err(_) => {
                        // Invalid block data = strike
                        if peer_manager.add_ban_score(&propagation_source.to_string(), STRIKE_SCORE) {
                            warn!(peer = %propagation_source, "peer banned: invalid gossip block");
                            let _ = swarm.disconnect_peer_id(propagation_source);
                            let _ = event_tx.send(NetworkEvent::PeerBanned { peer_id: propagation_source }).await;
                        }
                    }
                }
            } else if topic == tx_topic {
                match bincode::deserialize::<TxAnnouncement>(&message.data) {
                    Ok(ann) => {
                        let _ = event_tx.send(NetworkEvent::TxGossip {
                            from: propagation_source,
                            tx:      ann.tx,
                            pubkeys: ann.pubkeys,
                        }).await;
                    }
                    Err(_) => {
                        if peer_manager.add_ban_score(&propagation_source.to_string(), STRIKE_SCORE) {
                            warn!(peer = %propagation_source, "peer banned: invalid gossip tx");
                            let _ = swarm.disconnect_peer_id(propagation_source);
                            let _ = event_tx.send(NetworkEvent::PeerBanned { peer_id: propagation_source }).await;
                        }
                    }
                }
            } else if topic == bft_topic {
                match bincode::deserialize::<WireBftVote>(&message.data) {
                    Ok(vote) => {
                        let _ = event_tx.send(NetworkEvent::BftVoteGossip {
                            from: propagation_source,
                            vote,
                        }).await;
                    }
                    Err(_) => {
                        if peer_manager.add_ban_score(&propagation_source.to_string(), STRIKE_SCORE) {
                            warn!(peer = %propagation_source, "peer banned: invalid gossip bft vote");
                            let _ = swarm.disconnect_peer_id(propagation_source);
                            let _ = event_tx.send(NetworkEvent::PeerBanned { peer_id: propagation_source }).await;
                        }
                    }
                }
            }
        }

        // ── Kademlia ─────────────────────────────────────────────────────────
        AdelBehaviourEvent::Kademlia(kad::Event::OutboundQueryProgressed {
            result: kad::QueryResult::Bootstrap(Ok(_)), ..
        }) => {
            debug!("kademlia bootstrap succeeded");
        }
        AdelBehaviourEvent::Kademlia(kad::Event::RoutingUpdated { peer, .. }) => {
            debug!(peer = %peer, "routing table updated");
        }

        // ── Identify ──────────────────────────────────────────────────────────
        AdelBehaviourEvent::Identify(identify::Event::Received { peer_id, info, .. }) => {
            // Add the peer's listen addresses to our routing table
            for addr in info.listen_addrs {
                swarm.behaviour_mut().kademlia.add_address(&peer_id, addr);
            }
        }

        // ── Ping ─────────────────────────────────────────────────────────────
        AdelBehaviourEvent::Ping(ping::Event { peer, result: Ok(duration), .. }) => {
            let latency_ms = duration.as_millis() as u64;
            debug!(peer = %peer, latency_ms, "ping");
            let _ = event_tx.send(NetworkEvent::Latency { peer_id: peer, latency_ms }).await;
        }
        AdelBehaviourEvent::Ping(ping::Event { peer, result: Err(failure), .. }) => {
            warn!(peer = %peer, err = %failure, "ping failure");
        }

        // ── Request-Response ──────────────────────────────────────────────────
        AdelBehaviourEvent::RequestResponse(request_response::Event::Message { peer, message, .. }) => {
            match message {
                // A remote peer is requesting blocks/status from us
                request_response::Message::Request { request_id, request, channel } => {
                    match request {
                        SyncRequest::GetStatus => {
                            let _ = swarm.behaviour_mut().request_response.send_response(
                                channel,
                                SyncResponse::Status { best_height: local_height, best_hash: bgd_core::Hash256::ZERO },
                            );
                        }
                        SyncRequest::GetBlocks { start_height, max_count } => {
                            // Emit event so caller can respond with blocks
                            let bid = BlockRequestId(*next_resp_id);
                            *next_resp_id += 1;
                            pending_resp.insert(bid, (request_id, channel));
                            let _ = event_tx.send(NetworkEvent::BlocksRequested {
                                peer_id: peer,
                                start_height,
                                max_count,
                                request_id: bid,
                            }).await;
                        }
                        SyncRequest::GetMempool => {
                            let _ = swarm.behaviour_mut().request_response.send_response(
                                channel, SyncResponse::Mempool(vec![]),
                            );
                        }
                    }
                }
                // A response to our earlier GetBlocks / GetStatus request
                request_response::Message::Response { request_id, response } => {
                    // Check if this is an IBD response
                    let is_ibd = ibd.as_ref()
                        .and_then(|s| s.pending)
                        .map(|id| id == request_id)
                        .unwrap_or(false);

                    if is_ibd {
                        match response {
                            SyncResponse::Status { best_height, .. } => {
                                // Initiate IBD with this peer if their height > ours
                                if let Some(state) = ibd.as_mut() {
                                    if best_height > state.next_height {
                                        state.target_height = best_height;
                                        state.pending = None;
                                        // Send first batch request
                                        let rid = swarm.behaviour_mut().request_response.send_request(
                                            &peer,
                                            SyncRequest::GetBlocks {
                                                start_height: state.next_height,
                                                max_count: SYNC_BATCH_SIZE,
                                            },
                                        );
                                        state.pending = Some(rid);
                                    }
                                }
                            }
                            SyncResponse::Blocks(blocks) => {
                                if let Some(state) = ibd.as_mut() {
                                    state.pending = None;
                                    let batch = blocks.len() as u64;
                                    for block in blocks {
                                        let _ = event_tx.send(NetworkEvent::SyncBlock {
                                            block: Box::new(block),
                                        }).await;
                                    }
                                    state.next_height += batch;
                                    let percent = state.percent();
                                    let _ = event_tx.send(NetworkEvent::SyncProgress {
                                        current: state.next_height,
                                        target: state.target_height,
                                        percent,
                                    }).await;

                                    if state.next_height >= state.target_height || batch == 0 {
                                        info!(height = state.target_height, "IBD complete");
                                        let _ = event_tx.send(NetworkEvent::SyncDone).await;
                                        *ibd = None;
                                    } else {
                                        let rid = swarm.behaviour_mut().request_response.send_request(
                                            &peer,
                                            SyncRequest::GetBlocks {
                                                start_height: state.next_height,
                                                max_count: SYNC_BATCH_SIZE,
                                            },
                                        );
                                        state.pending = Some(rid);
                                    }
                                }
                            }
                            _ => {}
                        }
                    } else {
                        // Status response for deciding IBD start
                        if let SyncResponse::Status { best_height, .. } = response {
                            if ibd.is_none() && best_height > 0 {
                                info!(peer = %peer, target = best_height, "starting IBD");
                                let rid = swarm.behaviour_mut().request_response.send_request(
                                    &peer,
                                    SyncRequest::GetBlocks { start_height: 0, max_count: SYNC_BATCH_SIZE },
                                );
                                *ibd = Some(IbdState {
                                    sync_peer: peer,
                                    target_height: best_height,
                                    next_height: 0,
                                    pending: Some(rid),
                                });
                            }
                        }
                    }
                }
            }
        }
        AdelBehaviourEvent::RequestResponse(request_response::Event::OutboundFailure { peer, error, .. }) => {
            warn!(peer = %peer, err = %error, "outbound request failed");
            // If IBD peer failed, clear IBD state to allow retry with another peer
            if ibd.as_ref().map(|s| s.sync_peer == peer).unwrap_or(false) {
                warn!("IBD peer disconnected, pausing sync");
                *ibd = None;
            }
        }
        _ => {}
    }
}

// ── Command handler ───────────────────────────────────────────────────────────

async fn handle_command(
    cmd: NetworkCommand,
    swarm: &mut Swarm<AdelBehaviour>,
    peer_manager: &PeerManager,
    ibd: &mut Option<IbdState>,
    pending_resp: &mut HashMap<BlockRequestId, (InboundRequestId, ResponseChannel<SyncResponse>)>,
    local_height: &mut u64,
) {
    match cmd {
        NetworkCommand::BroadcastBlock(block) => {
            if let Ok(data) = bincode::serialize(&*block) {
                let topic = IdentTopic::new(TOPIC_BLOCKS);
                if let Err(e) = swarm.behaviour_mut().gossipsub.publish(topic, data) {
                    warn!("gossip block publish failed: {e}");
                }
            }
        }
        NetworkCommand::BroadcastTx(tx, pubkeys) => {
            let ann = TxAnnouncement { tx, pubkeys };
            if let Ok(data) = bincode::serialize(&ann) {
                let topic = IdentTopic::new(TOPIC_TXS);
                if let Err(e) = swarm.behaviour_mut().gossipsub.publish(topic, data) {
                    warn!("gossip tx publish failed: {e}");
                }
            }
        }
        NetworkCommand::BroadcastBftVote(vote) => {
            if let Ok(data) = bincode::serialize(&vote) {
                let topic = IdentTopic::new(TOPIC_BFT);
                if let Err(e) = swarm.behaviour_mut().gossipsub.publish(topic, data) {
                    warn!("gossip bft publish failed: {e}");
                }
            }
        }
        NetworkCommand::ConnectPeer(addr) => {
            if let Err(e) = swarm.dial(addr) {
                warn!("dial failed: {e}");
            }
        }
        NetworkCommand::DisconnectPeer(peer_id) => {
            let _ = swarm.disconnect_peer_id(peer_id);
        }
        NetworkCommand::StartIbd { local_height: ibd_start, target_height } => {
            // Find a connected peer to sync from
            let peers = peer_manager.all();
            if let Some(peer) = peers.first() {
                if let Ok(peer_id) = peer.peer_id.parse::<PeerId>() {
                    info!(target = target_height, "IBD initiated by caller");
                    let rid = swarm.behaviour_mut().request_response.send_request(
                        &peer_id,
                        SyncRequest::GetBlocks {
                            start_height: ibd_start,
                            max_count: SYNC_BATCH_SIZE,
                        },
                    );
                    *ibd = Some(IbdState {
                        sync_peer: peer_id,
                        target_height,
                        next_height: ibd_start,
                        pending: Some(rid),
                    });
                }
            }
        }
        NetworkCommand::SendBlocks { request_id, blocks } => {
            if let Some((_inbound_id, channel)) = pending_resp.remove(&request_id) {
                let _ = swarm.behaviour_mut().request_response
                    .send_response(channel, SyncResponse::Blocks(blocks));
            }
        }
        NetworkCommand::GetPeers(reply) => {
            let _ = reply.send(peer_manager.all());
        }
        NetworkCommand::UpdateLocalHeight(h) => {
            *local_height = h;
        }
    }
}
