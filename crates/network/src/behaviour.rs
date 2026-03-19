//! Composite libp2p NetworkBehaviour and sync codec.

use std::io;
use async_trait::async_trait;
use futures::prelude::{AsyncRead, AsyncWrite};
use futures::AsyncReadExt;
use futures::AsyncWriteExt;
use libp2p::{
    gossipsub, identify, kad, ping,
    request_response::{self},
    swarm::NetworkBehaviour,
    StreamProtocol,
};
use libp2p::kad::store::MemoryStore;
use serde::{de::DeserializeOwned, Serialize};
use bgd_core::{Block, Hash256};

// ── Sync protocol types ───────────────────────────────────────────────────────

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum SyncRequest {
    GetStatus,
    GetBlocks { start_height: u64, max_count: u16 },
    GetMempool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum SyncResponse {
    Status  { best_height: u64, best_hash: Hash256 },
    Blocks  (Vec<Block>),
    Mempool (Vec<Hash256>),
    NotFound,
}

// ── Bincode length-delimited codec ───────────────────────────────────────────

/// Maximum frame size: 64 MiB (accommodates a 500-block IBD batch).
const MAX_FRAME: u32 = 64 * 1024 * 1024;

#[derive(Clone, Default)]
pub struct BincodeSyncCodec;

#[async_trait]
impl request_response::Codec for BincodeSyncCodec {
    type Protocol = StreamProtocol;
    type Request  = SyncRequest;
    type Response = SyncResponse;

    async fn read_request<T>(&mut self, _: &StreamProtocol, io: &mut T) -> io::Result<SyncRequest>
    where T: AsyncRead + Unpin + Send { read_frame(io).await }

    async fn read_response<T>(&mut self, _: &StreamProtocol, io: &mut T) -> io::Result<SyncResponse>
    where T: AsyncRead + Unpin + Send { read_frame(io).await }

    async fn write_request<T>(&mut self, _: &StreamProtocol, io: &mut T, req: SyncRequest) -> io::Result<()>
    where T: AsyncWrite + Unpin + Send { write_frame(io, &req).await }

    async fn write_response<T>(&mut self, _: &StreamProtocol, io: &mut T, res: SyncResponse) -> io::Result<()>
    where T: AsyncWrite + Unpin + Send { write_frame(io, &res).await }
}

async fn read_frame<T, V>(io: &mut T) -> io::Result<V>
where T: AsyncRead + Unpin + Send, V: DeserializeOwned {
    let mut buf = [0u8; 4];
    io.read_exact(&mut buf).await?;
    let len = u32::from_le_bytes(buf);
    if len > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut payload = vec![0u8; len as usize];
    io.read_exact(&mut payload).await?;
    bincode::deserialize(&payload)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
}

async fn write_frame<T, V>(io: &mut T, value: &V) -> io::Result<()>
where T: AsyncWrite + Unpin + Send, V: Serialize {
    let payload = bincode::serialize(value)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    let len = payload.len() as u32;
    if len > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "payload too large"));
    }
    io.write_all(&len.to_le_bytes()).await?;
    io.write_all(&payload).await?;
    io.flush().await
}

// ── Composite behaviour ───────────────────────────────────────────────────────

#[derive(NetworkBehaviour)]
pub struct BitgoldBehaviour {
    pub gossipsub:        gossipsub::Behaviour,
    pub kademlia:         kad::Behaviour<MemoryStore>,
    pub identify:         identify::Behaviour,
    pub ping:             ping::Behaviour,
    pub request_response: request_response::Behaviour<BincodeSyncCodec>,
}
