//! Many byte streams over one pipe.
//!
//! A bot computer on Windows cannot share a Unix socket with the host, so the guest's connections
//! are carried over the one stream Docker gives the host (the container's stdin and stdout). This
//! module is only the carrier: it knows nothing about what the streams say. The host and the
//! guest both run it, so the same code is on both ends.
//!
//! Frame: `kind (1) | connection id (4, big endian) | length (4, big endian) | payload`.

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::{
    AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, DuplexStream, duplex, split,
};
use tokio::sync::mpsc;

const OPEN: u8 = 1;
const DATA: u8 = 2;
const CLOSE: u8 = 3;
const HEADER: usize = 9;

/// The most bytes one DATA frame may carry. A larger length is a protocol error.
pub const MAX_PAYLOAD: usize = 64 * 1024;
/// The most connections open at once. More are refused with CLOSE.
pub const MAX_STREAMS: usize = 64;
/// Buffer between a connection's user and the carrier.
const PIPE_BYTES: usize = 256 * 1024;
/// Frames waiting to be written, and chunks waiting for one connection.
const QUEUE: usize = 64;

type Frame = (u8, u32, Vec<u8>);
type Conns = Arc<Mutex<HashMap<u32, mpsc::Sender<Vec<u8>>>>>;

/// One end of the carrier. Cheap to clone.
#[derive(Clone)]
pub struct Mux {
    out: mpsc::Sender<Frame>,
    conns: Conns,
    next_id: Arc<AtomicU32>,
}

impl Mux {
    /// Starts the carrier over `reader` and `writer`. The receiver yields a stream for every
    /// connection the other end opens. It closes when the carrier does.
    pub fn start<R, W>(reader: R, writer: W) -> (Self, mpsc::Receiver<DuplexStream>)
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (out, out_rx) = mpsc::channel::<Frame>(QUEUE);
        let (incoming_tx, incoming_rx) = mpsc::channel::<DuplexStream>(QUEUE);
        let conns: Conns = Arc::new(Mutex::new(HashMap::new()));
        let mux = Self {
            out,
            conns,
            next_id: Arc::new(AtomicU32::new(1)),
        };
        tokio::spawn(write_frames(writer, out_rx));
        tokio::spawn(read_frames(reader, mux.clone(), incoming_tx));
        (mux, incoming_rx)
    }

    /// Opens a connection to the other end.
    pub async fn open(&self) -> io::Result<DuplexStream> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let stream = self.attach(id)?;
        self.out
            .send((OPEN, id, Vec::new()))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "carrier closed"))?;
        Ok(stream)
    }

    /// Wires connection `id` to a new in-memory stream and returns the user's end of it.
    fn attach(&self, id: u32) -> io::Result<DuplexStream> {
        let (user, inner) = duplex(PIPE_BYTES);
        let (mut from_user, mut to_user) = split(inner);
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(QUEUE);
        {
            let mut conns = self.conns.lock().map_err(|_| poisoned())?;
            if conns.len() >= MAX_STREAMS {
                return Err(io::Error::other("too many open connections"));
            }
            conns.insert(id, tx);
        }
        // Carrier to user.
        tokio::spawn(async move {
            while let Some(chunk) = rx.recv().await {
                if to_user.write_all(&chunk).await.is_err() {
                    return;
                }
            }
            let _ = to_user.shutdown().await;
        });
        // User to carrier.
        let out = self.out.clone();
        let conns = Arc::clone(&self.conns);
        tokio::spawn(async move {
            let mut buf = vec![0u8; MAX_PAYLOAD];
            loop {
                match from_user.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if out.send((DATA, id, buf[..n].to_vec())).await.is_err() {
                            return;
                        }
                    }
                }
            }
            if let Ok(mut c) = conns.lock() {
                c.remove(&id);
            }
            let _ = out.send((CLOSE, id, Vec::new())).await;
        });
        Ok(user)
    }
}

fn poisoned() -> io::Error {
    io::Error::other("mux state poisoned")
}

async fn write_frames<W: AsyncWrite + Unpin>(mut writer: W, mut rx: mpsc::Receiver<Frame>) {
    while let Some((kind, id, payload)) = rx.recv().await {
        let mut buf = Vec::with_capacity(HEADER + payload.len());
        buf.push(kind);
        buf.extend_from_slice(&id.to_be_bytes());
        buf.extend_from_slice(
            &u32::try_from(payload.len())
                .unwrap_or(u32::MAX)
                .to_be_bytes(),
        );
        buf.extend_from_slice(&payload);
        if writer.write_all(&buf).await.is_err() || writer.flush().await.is_err() {
            return;
        }
    }
}

async fn read_frames<R: AsyncRead + Unpin>(
    mut reader: R,
    mux: Mux,
    incoming: mpsc::Sender<DuplexStream>,
) {
    let mut header = [0u8; HEADER];
    loop {
        if reader.read_exact(&mut header).await.is_err() {
            break;
        }
        let kind = header[0];
        let id = u32::from_be_bytes([header[1], header[2], header[3], header[4]]);
        let len = u32::from_be_bytes([header[5], header[6], header[7], header[8]]) as usize;
        if len > MAX_PAYLOAD {
            break;
        }
        let mut payload = vec![0u8; len];
        if reader.read_exact(&mut payload).await.is_err() {
            break;
        }
        match kind {
            OPEN => match mux.attach(id) {
                Ok(stream) => {
                    if incoming.send(stream).await.is_err() {
                        // Nobody is accepting: refuse it.
                        let _ = mux.out.send((CLOSE, id, Vec::new())).await;
                    }
                }
                Err(_) => {
                    let _ = mux.out.send((CLOSE, id, Vec::new())).await;
                }
            },
            DATA => {
                let tx = mux.conns.lock().ok().and_then(|c| c.get(&id).cloned());
                if let Some(tx) = tx {
                    // If the user hung up, the other end learns from our CLOSE.
                    let _ = tx.send(payload).await;
                }
            }
            CLOSE => {
                if let Ok(mut c) = mux.conns.lock() {
                    c.remove(&id);
                }
            }
            _ => break,
        }
    }
    // The carrier is gone: end every connection.
    if let Ok(mut c) = mux.conns.lock() {
        c.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (
        (Mux, mpsc::Receiver<DuplexStream>),
        (Mux, mpsc::Receiver<DuplexStream>),
    ) {
        let (a, b) = duplex(1 << 20);
        let (ar, aw) = split(a);
        let (br, bw) = split(b);
        (Mux::start(ar, aw), Mux::start(br, bw))
    }

    #[tokio::test]
    async fn a_connection_carries_bytes_both_ways() {
        let ((a, _a_in), (_b, mut b_in)) = pair();
        let mut ours = a.open().await.unwrap();
        let mut theirs = b_in.recv().await.unwrap();
        ours.write_all(b"ping").await.unwrap();
        let mut got = [0u8; 4];
        theirs.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"ping");
        theirs.write_all(b"pong").await.unwrap();
        ours.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"pong");
    }

    #[tokio::test]
    async fn connections_do_not_see_each_other() {
        let ((a, _a_in), (_b, mut b_in)) = pair();
        let mut one = a.open().await.unwrap();
        let mut two = a.open().await.unwrap();
        let mut one_far = b_in.recv().await.unwrap();
        let mut two_far = b_in.recv().await.unwrap();
        one.write_all(b"1111").await.unwrap();
        two.write_all(b"2222").await.unwrap();
        let mut got = [0u8; 4];
        one_far.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"1111");
        two_far.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"2222");
    }

    #[tokio::test]
    async fn more_than_one_frame_of_data_arrives_whole() {
        let ((a, _a_in), (_b, mut b_in)) = pair();
        let mut ours = a.open().await.unwrap();
        let mut theirs = b_in.recv().await.unwrap();
        let data: Vec<u8> = (0..500_000u32).map(|i| (i % 251) as u8).collect();
        let send = data.clone();
        let writer = tokio::spawn(async move {
            ours.write_all(&send).await.unwrap();
            ours.shutdown().await.unwrap();
        });
        let mut got = Vec::new();
        theirs.read_to_end(&mut got).await.unwrap();
        writer.await.unwrap();
        assert_eq!(got, data);
    }

    #[tokio::test]
    async fn closing_one_end_ends_the_other() {
        let ((a, _a_in), (_b, mut b_in)) = pair();
        let mut ours = a.open().await.unwrap();
        let mut theirs = b_in.recv().await.unwrap();
        ours.shutdown().await.unwrap();
        let mut rest = Vec::new();
        theirs.read_to_end(&mut rest).await.unwrap();
        assert!(rest.is_empty());
    }

    #[tokio::test]
    async fn an_oversized_frame_ends_the_carrier() {
        let (host, far) = duplex(1 << 16);
        let (hr, hw) = split(host);
        let (_mux, mut incoming) = Mux::start(hr, hw);
        let (_fr, mut fw) = split(far);
        let mut bad = vec![OPEN];
        bad.extend_from_slice(&1u32.to_be_bytes());
        bad.extend_from_slice(&u32::try_from(MAX_PAYLOAD + 1).unwrap().to_be_bytes());
        fw.write_all(&bad).await.unwrap();
        assert!(incoming.recv().await.is_none());
    }

    #[tokio::test]
    async fn the_number_of_open_connections_is_capped() {
        let ((a, _a_in), (_b, _b_in)) = pair();
        let mut held = Vec::new();
        for _ in 0..MAX_STREAMS {
            held.push(a.open().await.unwrap());
        }
        assert!(a.open().await.is_err());
    }
}
