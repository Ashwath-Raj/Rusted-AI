//! Private async Unix-domain QMP (QEMU Machine Protocol) client.
//!
//! This module is strictly private to `rusted-vm`. Raw QMP commands and sockets
//! must never be exposed to models, prompts, or tool adapters.

use crate::error::VmError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

/// Timestamp attached to an asynchronous QMP event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QmpTimestamp {
    /// Whole seconds since the epoch.
    pub seconds: u64,
    /// Sub-second microseconds.
    pub microseconds: u64,
}

/// Asynchronous event emitted by QEMU over QMP.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QmpEvent {
    /// QMP event name (for example `"SHUTDOWN"` or `"RESET"`).
    pub event: String,
    /// Optional structured event payload.
    pub data: Option<Value>,
    /// Optional QEMU timestamp.
    pub timestamp: Option<QmpTimestamp>,
}

/// Configuration for [`QmpClient`].
#[derive(Debug, Clone)]
pub(crate) struct QmpClientConfig {
    pub connect_timeout: Duration,
    pub max_frame_bytes: usize,
    pub event_queue_capacity: usize,
    pub pending_command_limit: usize,
}

struct DriverRequest {
    command: String,
    arguments: Option<Value>,
    resp_tx: oneshot::Sender<Result<Value, VmError>>,
}

/// Async QMP client communicating strictly over a local Unix-domain socket.
pub(crate) struct QmpClient {
    cmd_tx: mpsc::Sender<DriverRequest>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    driver_handle: Option<JoinHandle<()>>,
    connected: Arc<AtomicBool>,
}

impl QmpClient {
    /// Connects to a QMP Unix-domain socket, validates the greeting, and negotiates `qmp_capabilities`.
    pub(crate) async fn connect(
        socket_path: &Path,
        config: QmpClientConfig,
    ) -> Result<(Self, mpsc::Receiver<QmpEvent>), VmError> {
        let stream = tokio::time::timeout(config.connect_timeout, UnixStream::connect(socket_path))
            .await
            .map_err(|_| VmError::StartupTimeout {
                timeout: config.connect_timeout,
                detail: format!(
                    "timed out connecting to QMP socket {}",
                    socket_path.display()
                ),
            })?
            .map_err(|source| VmError::Io {
                operation: "connect QMP unix socket",
                source,
            })?;

        let (mut reader, writer) = stream.into_split();
        let mut framer = LineFramer::new(config.max_frame_bytes);

        let greeting_line = tokio::time::timeout(
            config.connect_timeout,
            read_next_non_empty_frame(&mut reader, &mut framer),
        )
        .await
        .map_err(|_| VmError::StartupTimeout {
            timeout: config.connect_timeout,
            detail: "timed out waiting for QMP greeting".to_string(),
        })??;

        let greeting_val: Value =
            serde_json::from_slice(&greeting_line).map_err(|err| VmError::QmpProtocol {
                detail: format!("malformed QMP greeting JSON: {err}"),
            })?;
        if greeting_val.get("QMP").is_none() {
            return Err(VmError::QmpProtocol {
                detail: "QMP greeting missing 'QMP' object".to_string(),
            });
        }

        let (cmd_tx, cmd_rx) = mpsc::channel(config.pending_command_limit);
        let (event_tx, event_rx) = mpsc::channel(config.event_queue_capacity);
        let (shutdown_tx, shutdown_rx) = oneshot::channel();
        let connected = Arc::new(AtomicBool::new(true));

        let driver_connected = Arc::clone(&connected);
        let max_pending = config.pending_command_limit;
        let driver_handle = tokio::spawn(async move {
            run_driver(
                reader,
                writer,
                framer,
                cmd_rx,
                event_tx,
                shutdown_rx,
                driver_connected,
                max_pending,
            )
            .await;
        });

        let mut client = Self {
            cmd_tx,
            shutdown_tx: Some(shutdown_tx),
            driver_handle: Some(driver_handle),
            connected,
        };

        if let Err(err) = client
            .execute("qmp_capabilities", None, config.connect_timeout)
            .await
        {
            client.shutdown().await;
            return Err(err);
        }

        Ok((client, event_rx))
    }

    /// Executes a QMP command with a bounded deadline and returns its `"return"` JSON value.
    pub(crate) async fn execute(
        &self,
        command: &str,
        arguments: Option<Value>,
        timeout: Duration,
    ) -> Result<Value, VmError> {
        let (resp_tx, resp_rx) = oneshot::channel();
        let req = DriverRequest {
            command: command.to_string(),
            arguments,
            resp_tx,
        };

        let result = tokio::time::timeout(timeout, async {
            self.cmd_tx
                .send(req)
                .await
                .map_err(|_| VmError::QmpDisconnected {
                    detail: "QMP driver task is no longer running".to_string(),
                })?;

            resp_rx.await.map_err(|_| VmError::QmpDisconnected {
                detail: "QMP response channel closed before reply".to_string(),
            })?
        })
        .await;

        match result {
            Ok(Ok(val)) => Ok(val),
            Ok(Err(VmError::QmpCommandFailed { class, desc, .. })) => {
                Err(VmError::QmpCommandFailed {
                    command: command.to_string(),
                    class,
                    desc,
                })
            }
            Ok(Err(err)) => Err(err),
            Err(_) => Err(VmError::QmpTimeout {
                command: command.to_string(),
                timeout,
            }),
        }
    }

    /// Returns true if the QMP driver task is still connected.
    pub(crate) fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    /// Cleanly shuts down the QMP driver task and waits briefly for completion.
    pub(crate) async fn shutdown(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.driver_handle.take() {
            let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
        }
        self.connected.store(false, Ordering::Release);
    }
}

impl Drop for QmpClient {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.driver_handle.take() {
            handle.abort();
        }
        self.connected.store(false, Ordering::Release);
    }
}

struct LineFramer {
    buf: Vec<u8>,
    max_frame_bytes: usize,
}

impl LineFramer {
    fn new(max_frame_bytes: usize) -> Self {
        Self {
            buf: Vec::new(),
            max_frame_bytes,
        }
    }

    fn push_and_drain(&mut self, chunk: &[u8]) -> Result<Vec<Vec<u8>>, VmError> {
        let mut frames = Vec::new();
        let mut start = 0usize;

        for (idx, &byte) in chunk.iter().enumerate() {
            if byte == b'\n' {
                let segment = &chunk[start..idx];
                if self.buf.len().saturating_add(segment.len()) > self.max_frame_bytes {
                    return Err(VmError::QmpProtocol {
                        detail: format!(
                            "QMP frame exceeded maximum {} bytes",
                            self.max_frame_bytes
                        ),
                    });
                }
                self.buf.extend_from_slice(segment);
                if self.buf.last() == Some(&b'\r') {
                    self.buf.pop();
                }
                frames.push(std::mem::take(&mut self.buf));
                start = idx + 1;
            }
        }

        let remainder = &chunk[start..];
        if self.buf.len().saturating_add(remainder.len()) > self.max_frame_bytes {
            return Err(VmError::QmpProtocol {
                detail: format!("QMP frame exceeded maximum {} bytes", self.max_frame_bytes),
            });
        }
        self.buf.extend_from_slice(remainder);
        Ok(frames)
    }
}

async fn read_next_non_empty_frame(
    reader: &mut OwnedReadHalf,
    framer: &mut LineFramer,
) -> Result<Vec<u8>, VmError> {
    let mut chunk = [0u8; 4096];
    loop {
        let n = reader
            .read(&mut chunk)
            .await
            .map_err(|source| VmError::Io {
                operation: "read QMP greeting",
                source,
            })?;
        if n == 0 {
            return Err(VmError::QmpDisconnected {
                detail: "QMP peer closed connection before greeting".to_string(),
            });
        }
        let frames = framer.push_and_drain(&chunk[..n])?;
        for frame in frames {
            if !frame.iter().all(|b| b.is_ascii_whitespace()) {
                return Ok(frame);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_driver(
    mut reader: OwnedReadHalf,
    mut writer: OwnedWriteHalf,
    mut framer: LineFramer,
    mut cmd_rx: mpsc::Receiver<DriverRequest>,
    event_tx: mpsc::Sender<QmpEvent>,
    mut shutdown_rx: oneshot::Receiver<()>,
    connected: Arc<AtomicBool>,
    max_pending: usize,
) {
    let mut pending: HashMap<u64, oneshot::Sender<Result<Value, VmError>>> = HashMap::new();
    let mut next_id: u64 = 1;
    let mut read_buf = [0u8; 4096];

    loop {
        tokio::select! {
            _ = &mut shutdown_rx => {
                fail_all_disconnected(&mut pending, "QMP client shut down");
                break;
            }
            maybe_req = cmd_rx.recv() => {
                let Some(req) = maybe_req else {
                    fail_all_disconnected(&mut pending, "QMP client closed");
                    break;
                };
                if pending.len() >= max_pending {
                    let _ = req.resp_tx.send(Err(VmError::QmpProtocol {
                        detail: "in-flight QMP command limit reached".to_string(),
                    }));
                    continue;
                }
                let id = next_id;
                next_id = next_id.saturating_add(1);

                let payload = match req.arguments {
                    Some(args) => serde_json::json!({
                        "execute": req.command,
                        "arguments": args,
                        "id": id,
                    }),
                    None => serde_json::json!({
                        "execute": req.command,
                        "id": id,
                    }),
                };

                let mut serialized = match serde_json::to_vec(&payload) {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        let _ = req.resp_tx.send(Err(VmError::QmpProtocol {
                            detail: format!("failed to serialize QMP command: {err}"),
                        }));
                        continue;
                    }
                };
                serialized.push(b'\n');

                if let Err(err) = writer.write_all(&serialized).await {
                    let detail = format!("QMP socket write failed: {err}");
                    let _ = req.resp_tx.send(Err(VmError::QmpDisconnected {
                        detail: detail.clone(),
                    }));
                    fail_all_disconnected(&mut pending, &detail);
                    break;
                }
                let _ = writer.flush().await;
                pending.insert(id, req.resp_tx);
            }
            read_res = reader.read(&mut read_buf) => {
                match read_res {
                    Ok(0) => {
                        fail_all_disconnected(&mut pending, "QMP peer closed connection (EOF)");
                        break;
                    }
                    Ok(n) => {
                        match framer.push_and_drain(&read_buf[..n]) {
                            Ok(frames) => {
                                for frame in frames {
                                    if frame.iter().all(|b| b.is_ascii_whitespace()) {
                                        continue;
                                    }
                                    if let Err(err) = handle_frame(&frame, &mut pending, &event_tx) {
                                        fail_all_protocol(&mut pending, &err);
                                        connected.store(false, Ordering::Release);
                                        return;
                                    }
                                }
                            }
                            Err(err) => {
                                fail_all_protocol(&mut pending, &err);
                                connected.store(false, Ordering::Release);
                                return;
                            }
                        }
                    }
                    Err(err) => {
                        fail_all_disconnected(&mut pending, &format!("QMP socket read failed: {err}"));
                        break;
                    }
                }
            }
        }
    }

    connected.store(false, Ordering::Release);
}

fn handle_frame(
    frame: &[u8],
    pending: &mut HashMap<u64, oneshot::Sender<Result<Value, VmError>>>,
    event_tx: &mpsc::Sender<QmpEvent>,
) -> Result<(), VmError> {
    let val: Value = serde_json::from_slice(frame).map_err(|err| VmError::QmpProtocol {
        detail: format!("malformed QMP JSON frame: {err}"),
    })?;

    let Some(obj) = val.as_object() else {
        return Err(VmError::QmpProtocol {
            detail: "QMP frame must be a JSON object".to_string(),
        });
    };

    if let Some(id_val) = obj.get("id") {
        let Some(id) = id_val.as_u64() else {
            return Err(VmError::QmpProtocol {
                detail: "QMP response 'id' must be an unsigned integer".to_string(),
            });
        };

        let Some(tx) = pending.remove(&id) else {
            tracing::warn!(qmp_id = id, "ignoring QMP response with unknown id");
            return Ok(());
        };

        if let Some(ret) = obj.get("return") {
            let _ = tx.send(Ok(ret.clone()));
            return Ok(());
        }

        if let Some(err_val) = obj.get("error") {
            let class = err_val
                .get("class")
                .and_then(Value::as_str)
                .unwrap_or("GenericError")
                .to_string();
            let desc = err_val
                .get("desc")
                .and_then(Value::as_str)
                .unwrap_or("unknown QMP error")
                .to_string();
            let _ = tx.send(Err(VmError::QmpCommandFailed {
                command: String::new(),
                class,
                desc,
            }));
            return Ok(());
        }

        let _ = tx.send(Err(VmError::QmpProtocol {
            detail: "QMP response missing 'return' or 'error' field".to_string(),
        }));
        return Ok(());
    }

    if let Some(event_val) = obj.get("event") {
        let Some(event_name) = event_val.as_str() else {
            return Err(VmError::QmpProtocol {
                detail: "QMP event 'event' field must be a string".to_string(),
            });
        };
        let data = obj.get("data").cloned();
        let timestamp = obj
            .get("timestamp")
            .cloned()
            .and_then(|v| serde_json::from_value::<QmpTimestamp>(v).ok());
        let event = QmpEvent {
            event: event_name.to_string(),
            data,
            timestamp,
        };
        if let Err(err) = event_tx.try_send(event) {
            tracing::warn!(error = %err, "dropping QMP event because bounded event queue is full or closed");
        }
        return Ok(());
    }

    Err(VmError::QmpProtocol {
        detail: "QMP message missing both 'id' and 'event'".to_string(),
    })
}

fn fail_all_disconnected(
    pending: &mut HashMap<u64, oneshot::Sender<Result<Value, VmError>>>,
    detail: &str,
) {
    for (_, tx) in pending.drain() {
        let _ = tx.send(Err(VmError::QmpDisconnected {
            detail: detail.to_string(),
        }));
    }
}

fn fail_all_protocol(
    pending: &mut HashMap<u64, oneshot::Sender<Result<Value, VmError>>>,
    err: &VmError,
) {
    let detail = err.to_string();
    for (_, tx) in pending.drain() {
        let _ = tx.send(Err(VmError::QmpProtocol {
            detail: detail.clone(),
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::net::UnixListener;

    fn test_config() -> QmpClientConfig {
        QmpClientConfig {
            connect_timeout: Duration::from_secs(2),
            max_frame_bytes: 4096,
            event_queue_capacity: 16,
            pending_command_limit: 8,
        }
    }

    struct TempSocketDir {
        dir: PathBuf,
    }

    impl TempSocketDir {
        fn new(label: &str) -> Result<Self, std::io::Error> {
            let pid = std::process::id();
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!("rusted-vm-qmp-{label}-{pid}-{nanos}"));
            std::fs::create_dir_all(&dir)?;
            Ok(Self { dir })
        }

        fn socket_path(&self) -> PathBuf {
            self.dir.join("qmp.sock")
        }
    }

    impl Drop for TempSocketDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    const GREETING: &str = "{\"QMP\":{\"version\":{\"qemu\":{\"micro\":0,\"minor\":2,\"major\":8},\"package\":\"\"},\"capabilities\":[]}}\n";

    #[tokio::test]
    async fn qmp_handles_fragmented_and_coalesced_messages()
    -> Result<(), Box<dyn std::error::Error>> {
        let tmp = TempSocketDir::new("frag-coal")?;
        let sock = tmp.socket_path();
        let listener = UnixListener::bind(&sock)?;

        let server = tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let (read_half, mut write_half) = stream.into_split();
            let mut lines = BufReader::new(read_half).lines();

            // Send greeting fragmented into two writes.
            let mid = GREETING.len() / 2;
            let _ = write_half.write_all(&GREETING.as_bytes()[..mid]).await;
            tokio::time::sleep(Duration::from_millis(10)).await;
            let _ = write_half.write_all(&GREETING.as_bytes()[mid..]).await;

            // Read qmp_capabilities (id=1)
            let _ = lines.next_line().await;
            let _ = write_half.write_all(b"{\"return\":{},\"id\":1}\n").await;

            // Read two commands and reply with coalesced frame containing event + both responses.
            let _ = lines.next_line().await;
            let _ = lines.next_line().await;
            let coalesced = concat!(
                "{\"event\":\"STOP\",\"timestamp\":{\"seconds\":10,\"microseconds\":5}}\n",
                "{\"return\":{\"status\":\"running\"},\"id\":2}\n",
                "{\"return\":{\"ok\":true},\"id\":3}\n"
            );
            let _ = write_half.write_all(coalesced.as_bytes()).await;
        });

        let (mut client, mut events) = QmpClient::connect(&sock, test_config()).await?;
        let (r1, r2) = tokio::join!(
            client.execute("query-status", None, Duration::from_secs(2)),
            client.execute("query-version", None, Duration::from_secs(2))
        );
        assert_eq!(r1?["status"], "running");
        assert_eq!(r2?["ok"], true);

        let ev = tokio::time::timeout(Duration::from_secs(1), events.recv())
            .await?
            .ok_or("missing event")?;
        assert_eq!(ev.event, "STOP");

        client.shutdown().await;
        let _ = server.await;
        Ok(())
    }

    #[tokio::test]
    async fn qmp_correlates_out_of_order_and_ignores_unknown_ids()
    -> Result<(), Box<dyn std::error::Error>> {
        let tmp = TempSocketDir::new("ooo-unknown")?;
        let sock = tmp.socket_path();
        let listener = UnixListener::bind(&sock)?;

        let server = tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let (read_half, mut write_half) = stream.into_split();
            let mut lines = BufReader::new(read_half).lines();
            let _ = write_half.write_all(GREETING.as_bytes()).await;
            let _ = lines.next_line().await;
            let _ = write_half.write_all(b"{\"return\":{},\"id\":1}\n").await;

            let _ = lines.next_line().await;
            let _ = lines.next_line().await;
            // Unknown ID 999, then out-of-order id=3 before id=2, interleaved with event.
            let payload = concat!(
                "{\"return\":{\"ghost\":true},\"id\":999}\n",
                "{\"return\":{\"seq\":3},\"id\":3}\n",
                "{\"event\":\"RESET\"}\n",
                "{\"return\":{\"seq\":2},\"id\":2}\n"
            );
            let _ = write_half.write_all(payload.as_bytes()).await;
        });

        let (mut client, mut events) = QmpClient::connect(&sock, test_config()).await?;
        let (r2, r3) = tokio::join!(
            client.execute("cmd-a", None, Duration::from_secs(2)),
            client.execute("cmd-b", None, Duration::from_secs(2))
        );
        assert_eq!(r2?["seq"], 2);
        assert_eq!(r3?["seq"], 3);

        let ev = tokio::time::timeout(Duration::from_secs(1), events.recv())
            .await?
            .ok_or("missing event")?;
        assert_eq!(ev.event, "RESET");

        client.shutdown().await;
        let _ = server.await;
        Ok(())
    }

    #[tokio::test]
    async fn qmp_rejects_malformed_json_and_oversized_frames()
    -> Result<(), Box<dyn std::error::Error>> {
        // Malformed JSON
        let tmp_bad = TempSocketDir::new("bad-json")?;
        let sock_bad = tmp_bad.socket_path();
        let listener_bad = UnixListener::bind(&sock_bad)?;
        let srv_bad = tokio::spawn(async move {
            if let Ok((stream, _)) = listener_bad.accept().await {
                let (r, mut w) = stream.into_split();
                let mut lines = BufReader::new(r).lines();
                let _ = w.write_all(GREETING.as_bytes()).await;
                let _ = lines.next_line().await;
                let _ = w.write_all(b"{\"return\":{},\"id\":1}\n").await;
                let _ = lines.next_line().await;
                let _ = w.write_all(b"{not-valid-json\n").await;
            }
        });
        let (mut client_bad, _) = QmpClient::connect(&sock_bad, test_config()).await?;
        let res = client_bad
            .execute("query-status", None, Duration::from_secs(2))
            .await;
        assert!(matches!(res, Err(VmError::QmpProtocol { .. })));
        client_bad.shutdown().await;
        let _ = srv_bad.await;

        // Oversized frame
        let tmp_big = TempSocketDir::new("oversized")?;
        let sock_big = tmp_big.socket_path();
        let listener_big = UnixListener::bind(&sock_big)?;
        let srv_big = tokio::spawn(async move {
            if let Ok((stream, _)) = listener_big.accept().await {
                let (r, mut w) = stream.into_split();
                let mut lines = BufReader::new(r).lines();
                let _ = w.write_all(GREETING.as_bytes()).await;
                let _ = lines.next_line().await;
                let _ = w.write_all(b"{\"return\":{},\"id\":1}\n").await;
                let _ = lines.next_line().await;
                let huge = vec![b'a'; 5000];
                let _ = w.write_all(&huge).await;
                let _ = w.write_all(b"\n").await;
            }
        });
        let (mut client_big, _) = QmpClient::connect(&sock_big, test_config()).await?;
        let res_big = client_big
            .execute("query-status", None, Duration::from_secs(2))
            .await;
        assert!(matches!(res_big, Err(VmError::QmpProtocol { .. })));
        client_big.shutdown().await;
        let _ = srv_big.await;
        Ok(())
    }

    #[tokio::test]
    async fn qmp_handles_timeout_and_disconnect() -> Result<(), Box<dyn std::error::Error>> {
        let tmp = TempSocketDir::new("timeout-disc")?;
        let sock = tmp.socket_path();
        let listener = UnixListener::bind(&sock)?;

        let server = tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                let (r, mut w) = stream.into_split();
                let mut lines = BufReader::new(r).lines();
                let _ = w.write_all(GREETING.as_bytes()).await;
                let _ = lines.next_line().await;
                let _ = w.write_all(b"{\"return\":{},\"id\":1}\n").await;
                // Read command 2 and intentionally do not reply so timeout triggers.
                let _ = lines.next_line().await;
                tokio::time::sleep(Duration::from_millis(150)).await;
                // Drop connection so command 3 sees disconnect.
                drop(w);
            }
        });

        let (mut client, _) = QmpClient::connect(&sock, test_config()).await?;
        let timeout_res = client
            .execute("slow-cmd", None, Duration::from_millis(50))
            .await;
        assert!(matches!(timeout_res, Err(VmError::QmpTimeout { .. })));

        tokio::time::sleep(Duration::from_millis(150)).await;
        let disc_res = client
            .execute("after-close", None, Duration::from_secs(1))
            .await;
        assert!(matches!(disc_res, Err(VmError::QmpDisconnected { .. })));

        client.shutdown().await;
        let _ = server.await;
        Ok(())
    }
}
