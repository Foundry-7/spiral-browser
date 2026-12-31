//! Page storage channel (M3-10): the renderer asks the browser
//! process to perform storage operations for a tab.
//!
//! The channel is separate from the main IPC transport because
//! the page storage API is synchronous inside Vortex script
//! execution, while the main transport is message-oriented and
//! owned by the async session loop. The browser process serves
//! one connection per renderer over the same per-spawn socket
//! transport family as the socket broker (`--storage` /
//! `--storage-token`), checks the per-spawn token first, and
//! decides the storage partition from its own navigation record
//! for the tab — never from a renderer-supplied origin.
//!
//! The renderer's blocking client runs on its own OS thread with
//! a current-thread runtime, connected to a bounded standard
//! channel, so synchronous script calls can wait for the browser
//! without blocking the renderer's async page loop.
//!
//! Framing is a simple `u32 LE length | postcard payload` pair
//! with a 64 MiB per-frame cap; one request is in flight at a
//! time, matching the synchronous call discipline.

use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use spiral_core::TabId;
use spiral_network::{Origin, StorageKey};
use spiral_storage::{
    IdbCursor, IdbCursorDirection, IdbCursorEntry, IdbIndexOptions, IdbIndexRecord, IdbKey,
    IdbKeyRange, IdbSchemaOp, IdbStoreOptions, IdbTxOp, IdbTxResult, OpfsEntry, ProfileMode,
    SessionId, StorageEngine, StorageError,
};

use crate::broker::NavigationGrants;

/// Largest storage-channel frame payload (bytes).
pub const MAX_STORAGE_FRAME: usize = 64 * 1024 * 1024;

/// Maximum time a synchronous script storage call waits for the
/// browser process before failing with an InvalidStateError.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// Time a renderer's storage client waits to connect its channel.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Which Web Storage area an operation addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StorageAreaWire {
    /// Local Storage (pool-scoped).
    Local,
    /// Session Storage (session-scoped).
    Session,
}

/// One storage operation requested by page script.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum StorageOp {
    /// Read a Web Storage item.
    WebGet {
        /// Area.
        area: StorageAreaWire,
        /// Item key.
        key: String,
    },
    /// Set a Web Storage item.
    WebSet {
        /// Area.
        area: StorageAreaWire,
        /// Item key.
        key: String,
        /// Item value.
        value: String,
    },
    /// Remove a Web Storage item.
    WebRemove {
        /// Area.
        area: StorageAreaWire,
        /// Item key.
        key: String,
    },
    /// Clear a Web Storage area.
    WebClear {
        /// Area.
        area: StorageAreaWire,
    },
    /// List Web Storage keys in insertion order.
    WebKeys {
        /// Area.
        area: StorageAreaWire,
    },
    /// Query an IndexedDB database's version.
    IdbVersion {
        /// Database name.
        name: String,
    },
    /// Atomically apply an IndexedDB upgrade (version and schema).
    IdbUpgrade {
        /// Database name.
        name: String,
        /// Target version.
        version: u64,
        /// Staged schema changes.
        changes: Vec<IdbSchemaOp>,
    },
    /// Delete an IndexedDB database.
    IdbDeleteDatabase {
        /// Database name.
        name: String,
    },
    /// List IndexedDB database names.
    IdbListDatabases,
    /// Create an object store.
    IdbCreateStore {
        /// Database name.
        database: String,
        /// Store name.
        store: String,
        /// Store options.
        options: IdbStoreOptions,
    },
    /// Delete an object store.
    IdbDeleteStore {
        /// Database name.
        database: String,
        /// Store name.
        store: String,
    },
    /// List object store names.
    IdbListStores {
        /// Database name.
        database: String,
    },
    /// Create an index on an object store.
    IdbCreateIndex {
        /// Database name.
        database: String,
        /// Store name.
        store: String,
        /// Index name.
        index: String,
        /// Index options.
        options: IdbIndexOptions,
    },
    /// Delete an index from an object store.
    IdbDeleteIndex {
        /// Database name.
        database: String,
        /// Store name.
        store: String,
        /// Index name.
        index: String,
    },
    /// List index names on an object store.
    IdbListIndexes {
        /// Database name.
        database: String,
        /// Store name.
        store: String,
    },
    /// Apply an atomic multi-request transaction.
    IdbTransaction {
        /// Database name.
        database: String,
        /// Requests in order.
        ops: Vec<IdbTxOp>,
    },
    /// Delete one record directly (cursor.delete backing).
    IdbDelete {
        /// Database name.
        database: String,
        /// Store name.
        store: String,
        /// Primary key.
        key: IdbKey,
    },
    /// Open a cursor snapshot.
    IdbOpenCursor {
        /// Database name.
        database: String,
        /// Store name.
        store: String,
        /// Optional index name.
        index: Option<String>,
        /// Optional key range.
        range: Option<IdbKeyRange>,
        /// Direction.
        direction: IdbCursorDirection,
        /// Key-only cursor.
        key_only: bool,
    },
    /// Advance a cursor.
    IdbCursorContinue {
        /// Cursor handle.
        cursor_id: u64,
        /// Positions to advance.
        count: u32,
    },
    /// Delete the record at a cursor position.
    IdbCursorDelete {
        /// Cursor handle.
        cursor_id: u64,
    },
    /// Close a cursor handle.
    IdbCursorClose {
        /// Cursor handle.
        cursor_id: u64,
    },
    /// Create one OPFS directory level.
    OpfsCreateDir {
        /// Relative path.
        path: String,
    },
    /// Create an OPFS directory tree.
    OpfsCreateDirAll {
        /// Relative path.
        path: String,
    },
    /// Write an OPFS file.
    OpfsWriteFile {
        /// Relative path.
        path: String,
        /// File bytes.
        contents: Vec<u8>,
    },
    /// Read an OPFS file.
    OpfsReadFile {
        /// Relative path.
        path: String,
    },
    /// Remove an OPFS file.
    OpfsRemoveFile {
        /// Relative path.
        path: String,
    },
    /// Remove an OPFS directory tree.
    OpfsRemoveDir {
        /// Relative path.
        path: String,
    },
    /// List an OPFS directory.
    OpfsListDir {
        /// Relative path.
        path: String,
    },
    /// Stat an OPFS entry.
    OpfsStat {
        /// Relative path.
        path: String,
    },
    /// `navigator.storage.estimate()`.
    Estimate,
    /// `navigator.storage.persist()`.
    Persist,
    /// `navigator.storage.persisted()`.
    Persisted,
}

/// Result payload of one [`StorageOp`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum StorageReply {
    /// No value.
    Empty,
    /// Optional string.
    Text(Option<String>),
    /// String list.
    Strings(Vec<String>),
    /// Unsigned number.
    Number(u64),
    /// Optional unsigned number.
    OptionalNumber(Option<u64>),
    /// Boolean.
    Bool(bool),
    /// Optional bytes.
    Bytes(Option<Vec<u8>>),
    /// Key/value records.
    BytesVec(Vec<(IdbKey, Vec<u8>)>),
    /// Open result: previous version (None when newly created)
    /// and the resulting version.
    OpenInfo {
        /// Version before the open (`None` when absent).
        old_version: Option<u64>,
        /// Version after the open.
        version: u64,
    },
    /// Transaction results.
    TxResults(Vec<IdbTxResult>),
    /// Cursor position.
    Cursor(IdbCursor),
    /// OPFS directory listing.
    OpfsEntries(Vec<OpfsEntry>),
    /// OPFS stat.
    OpfsEntry(OpfsEntry),
    /// Storage estimate.
    Estimate {
        /// Used bytes.
        usage_bytes: u64,
        /// Pool quota.
        quota_bytes: u64,
    },
    /// Index query records.
    IndexRecords(Vec<IdbIndexRecord>),
}

/// A DOM-exception-shaped storage failure on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageFailureWire {
    /// DOM exception name (e.g. `QuotaExceededError`).
    pub name: String,
    /// Human-readable detail.
    pub message: String,
}

impl StorageFailureWire {
    /// Wire shape of an engine error.
    #[must_use]
    pub fn from_engine(err: &StorageError) -> Self {
        Self {
            name: err
                .dom_exception_name()
                .unwrap_or("InvalidStateError")
                .to_string(),
            message: err.to_string(),
        }
    }

    /// A failure local to the renderer client (channel problems).
    #[must_use]
    pub fn local(message: impl Into<String>) -> Self {
        Self {
            name: "InvalidStateError".to_string(),
            message: message.into(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
enum ClientMessage {
    Hello { token: String },
    Call { id: u64, tab_id: u64, op: StorageOp },
}

#[derive(Debug, Serialize, Deserialize)]
enum ServerMessage {
    HelloOk,
    Reply {
        id: u64,
        result: Result<StorageReply, StorageFailureWire>,
    },
}

fn protocol_error(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// Write one length-prefixed frame.
async fn write_frame<S: AsyncWrite + Unpin>(stream: &mut S, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_STORAGE_FRAME {
        return Err(protocol_error(format!(
            "storage frame is {} bytes, over the {MAX_STORAGE_FRAME}-byte limit",
            payload.len()
        )));
    }
    let len = u32::try_from(payload.len())
        .map_err(|_| protocol_error("storage frame length overflow"))?;
    stream.write_all(&len.to_le_bytes()).await?;
    stream.write_all(payload).await?;
    stream.flush().await?;
    Ok(())
}

/// Read one length-prefixed frame; `Ok(None)` is a clean close at
/// a frame boundary.
async fn read_frame<S: AsyncRead + Unpin>(stream: &mut S) -> io::Result<Option<Vec<u8>>> {
    let mut header = [0u8; 4];
    match stream.read_exact(&mut header).await {
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err),
    }
    let len = u32::from_le_bytes(header) as usize;
    if len > MAX_STORAGE_FRAME {
        return Err(protocol_error(format!(
            "storage frame announces {len} bytes, over the {MAX_STORAGE_FRAME}-byte limit"
        )));
    }
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).await?;
    Ok(Some(payload))
}

fn encode<T: Serialize>(message: &T) -> io::Result<Vec<u8>> {
    postcard::to_allocvec(message).map_err(|err| protocol_error(format!("encode: {err}")))
}

fn decode<'a, T: Deserialize<'a>>(payload: &'a [u8]) -> io::Result<T> {
    let (message, rest) = postcard::take_from_bytes(payload)
        .map_err(|err| protocol_error(format!("decode: {err}")))?;
    if !rest.is_empty() {
        return Err(protocol_error(format!(
            "trailing bytes after storage payload: {} unconsumed",
            rest.len()
        )));
    }
    Ok(message)
}

fn token_matches(expected: &str, given: &str) -> bool {
    let (left, right) = (expected.as_bytes(), given.as_bytes());
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

struct PendingCall {
    id: u64,
    tab_id: u64,
    op: StorageOp,
    reply: std::sync::mpsc::SyncSender<Result<StorageReply, StorageFailureWire>>,
}

/// The renderer's blocking storage client. One call is in flight
/// at a time; the worker thread owns the connection runtime.
pub struct StorageClient {
    calls: std::sync::mpsc::Sender<PendingCall>,
    next_id: AtomicU64,
}

impl StorageClient {
    /// Connect to the browser's storage endpoint, present the
    /// per-spawn token, and start the worker thread.
    ///
    /// # Errors
    ///
    /// A message describing why the channel could not be opened.
    pub async fn connect(endpoint: &str, token: &str) -> Result<Arc<Self>, String> {
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let (calls_tx, calls_rx) = std::sync::mpsc::channel::<PendingCall>();
        let endpoint = endpoint.to_string();
        let token = token.to_string();
        std::thread::Builder::new()
            .name("spiral-storage-client".to_string())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(err) => {
                        let _ = ready_tx.send(Err(format!("storage runtime: {err}")));
                        return;
                    }
                };
                runtime.block_on(async move {
                    match open_client_stream(&endpoint).await {
                        Ok(mut stream) => {
                            run_client_session(&mut stream, &token, calls_rx, ready_tx).await;
                        }
                        Err(err) => {
                            let _ =
                                ready_tx.send(Err(format!("storage connect {endpoint:?}: {err}")));
                        }
                    }
                });
            })
            .map_err(|err| format!("storage client thread: {err}"))?;
        match ready_rx.recv_timeout(CONNECT_TIMEOUT) {
            Ok(Ok(())) => {}
            Ok(Err(err)) => return Err(err),
            Err(err) => return Err(format!("storage client did not connect: {err}")),
        }
        Ok(Arc::new(Self {
            calls: calls_tx,
            next_id: AtomicU64::new(1),
        }))
    }

    /// Perform one operation synchronously, waiting for the
    /// browser process's reply.
    pub fn call(&self, tab_id: u64, op: StorageOp) -> Result<StorageReply, StorageFailureWire> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
        self.calls
            .send(PendingCall {
                id,
                tab_id,
                op,
                reply: reply_tx,
            })
            .map_err(|_| StorageFailureWire::local("storage channel is closed"))?;
        reply_rx
            .recv_timeout(CALL_TIMEOUT)
            .map_err(|err| match err {
                std::sync::mpsc::RecvTimeoutError::Timeout => {
                    StorageFailureWire::local("storage request timed out")
                }
                std::sync::mpsc::RecvTimeoutError::Disconnected => {
                    StorageFailureWire::local("storage channel closed during request")
                }
            })?
    }
}

#[cfg(unix)]
async fn open_client_stream(endpoint: &str) -> io::Result<tokio::net::UnixStream> {
    tokio::net::UnixStream::connect(endpoint).await
}

#[cfg(windows)]
async fn open_client_stream(
    endpoint: &str,
) -> io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    let deadline = std::time::Instant::now() + CONNECT_TIMEOUT;
    loop {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(endpoint) {
            Ok(client) => return Ok(client),
            Err(err) => {
                if std::time::Instant::now() >= deadline {
                    return Err(err);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }
}

#[cfg(not(any(unix, windows)))]
async fn open_client_stream(_endpoint: &str) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "page storage channels are supported on Unix and Windows only",
    ))
}

#[cfg(not(any(unix, windows)))]
async fn run_client_session<S: AsyncRead + AsyncWrite + Unpin>(
    _stream: &mut S,
    _token: &str,
    _calls: std::sync::mpsc::Receiver<PendingCall>,
    ready: std::sync::mpsc::Sender<Result<(), String>>,
) {
    let _ = ready.send(Err("unsupported platform".to_string()));
}

#[cfg(any(unix, windows))]
async fn run_client_session<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    token: &str,
    calls: std::sync::mpsc::Receiver<PendingCall>,
    ready: std::sync::mpsc::Sender<Result<(), String>>,
) {
    let hello = match encode(&ClientMessage::Hello {
        token: token.to_string(),
    }) {
        Ok(bytes) => bytes,
        Err(err) => {
            let _ = ready.send(Err(err.to_string()));
            return;
        }
    };
    if let Err(err) = write_frame(stream, &hello).await {
        let _ = ready.send(Err(format!("storage hello send: {err}")));
        return;
    }
    match read_frame(stream).await {
        Ok(Some(frame)) => match decode::<ServerMessage>(&frame) {
            Ok(ServerMessage::HelloOk) => {}
            Ok(_) => {
                let _ = ready.send(Err("storage hello answered unexpectedly".to_string()));
                return;
            }
            Err(err) => {
                let _ = ready.send(Err(format!("storage hello decode: {err}")));
                return;
            }
        },
        Ok(None) => {
            let _ = ready.send(Err("storage channel closed during hello".to_string()));
            return;
        }
        Err(err) => {
            let _ = ready.send(Err(format!("storage hello reply: {err}")));
            return;
        }
    }
    let _ = ready.send(Ok(()));
    while let Ok(call) = calls.recv() {
        let message = match encode(&ClientMessage::Call {
            id: call.id,
            tab_id: call.tab_id,
            op: call.op,
        }) {
            Ok(bytes) => bytes,
            Err(err) => {
                let _ = call
                    .reply
                    .send(Err(StorageFailureWire::local(err.to_string())));
                return;
            }
        };
        if let Err(err) = write_frame(stream, &message).await {
            let _ = call.reply.send(Err(StorageFailureWire::local(format!(
                "storage send: {err}"
            ))));
            return;
        }
        let frame = match read_frame(stream).await {
            Ok(Some(frame)) => frame,
            Ok(None) => {
                let _ = call
                    .reply
                    .send(Err(StorageFailureWire::local("storage channel closed")));
                return;
            }
            Err(err) => {
                let _ = call.reply.send(Err(StorageFailureWire::local(format!(
                    "storage reply read: {err}"
                ))));
                return;
            }
        };
        match decode::<ServerMessage>(&frame) {
            Ok(ServerMessage::Reply { id, result }) if id == call.id => {
                let _ = call.reply.send(result);
            }
            Ok(ServerMessage::Reply { .. }) => {
                let _ = call
                    .reply
                    .send(Err(StorageFailureWire::local("storage reply id mismatch")));
                return;
            }
            Ok(ServerMessage::HelloOk) => {
                let _ = call
                    .reply
                    .send(Err(StorageFailureWire::local("unexpected storage hello")));
                return;
            }
            Err(err) => {
                let _ = call.reply.send(Err(StorageFailureWire::local(format!(
                    "storage reply decode: {err}"
                ))));
                return;
            }
        }
    }
}

fn wire_error(message: impl Into<String>) -> StorageFailureWire {
    StorageFailureWire {
        name: "InvalidStateError".to_string(),
        message: message.into(),
    }
}

/// Resolve the browser-decided storage identity for one tab:
/// the tab must be served by this renderer and have a recorded
/// navigation document; origin parsing and partition choice never
/// accept a renderer-supplied value.
fn tab_storage_key(
    grants: &NavigationGrants,
    tab_id: u64,
) -> Result<StorageKey, StorageFailureWire> {
    let document = grants
        .document(TabId(tab_id))
        .ok_or_else(|| wire_error(format!("tab {tab_id} has no recorded document")))?;
    let url = document.as_str();
    let origin = Origin::parse(&url)
        .ok_or_else(|| wire_error("recorded document has no parseable origin"))?;
    Ok(StorageKey::first_party(origin))
}

fn execute_op(
    engine: &Arc<Mutex<StorageEngine>>,
    grants: &NavigationGrants,
    tab_id: u64,
    op: StorageOp,
) -> Result<StorageReply, StorageFailureWire> {
    let storage_key = tab_storage_key(grants, tab_id)?;
    let session = SessionId(tab_id);
    let mut guard = engine
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let engine = &mut *guard;
    let pool_session = if engine.profile() == ProfileMode::Ephemeral {
        Some(session)
    } else {
        None
    };
    let fail = |err: StorageError| StorageFailureWire::from_engine(&err);
    match op {
        StorageOp::WebGet { area, key } => match area {
            StorageAreaWire::Local => engine
                .local_get(pool_session, &storage_key, &key)
                .map(StorageReply::Text)
                .map_err(fail),
            StorageAreaWire::Session => Ok(StorageReply::Text(engine.session_get(
                session,
                &storage_key,
                &key,
            ))),
        },
        StorageOp::WebSet { area, key, value } => match area {
            StorageAreaWire::Local => engine
                .local_set(pool_session, &storage_key, &key, &value)
                .map(|()| StorageReply::Empty)
                .map_err(fail),
            StorageAreaWire::Session => engine
                .session_set(session, &storage_key, &key, &value)
                .map(|()| StorageReply::Empty)
                .map_err(fail),
        },
        StorageOp::WebRemove { area, key } => match area {
            StorageAreaWire::Local => engine
                .local_remove(pool_session, &storage_key, &key)
                .map(|()| StorageReply::Empty)
                .map_err(fail),
            StorageAreaWire::Session => {
                engine.session_remove(session, &storage_key, &key);
                Ok(StorageReply::Empty)
            }
        },
        StorageOp::WebClear { area } => match area {
            StorageAreaWire::Local => engine
                .local_clear(pool_session, &storage_key)
                .map(|()| StorageReply::Empty)
                .map_err(fail),
            StorageAreaWire::Session => {
                engine.session_clear(session, &storage_key);
                Ok(StorageReply::Empty)
            }
        },
        StorageOp::WebKeys { area } => match area {
            StorageAreaWire::Local => engine
                .local_keys(pool_session, &storage_key)
                .map(StorageReply::Strings)
                .map_err(fail),
            StorageAreaWire::Session => Ok(StorageReply::Strings(
                engine.session_keys(session, &storage_key),
            )),
        },
        StorageOp::IdbVersion { name } => engine
            .idb_database_version(pool_session, &storage_key, &name)
            .map(StorageReply::OptionalNumber)
            .map_err(fail),
        StorageOp::IdbUpgrade {
            name,
            version,
            changes,
        } => {
            let (old_version, opened) = engine
                .idb_upgrade(pool_session, &storage_key, &name, version, &changes)
                .map_err(fail)?;
            Ok(StorageReply::OpenInfo {
                old_version,
                version: opened,
            })
        }
        StorageOp::IdbDeleteDatabase { name } => engine
            .idb_delete_database(pool_session, &storage_key, &name)
            .map(|()| StorageReply::Empty)
            .map_err(fail),
        StorageOp::IdbListDatabases => engine
            .idb_list_databases(pool_session, &storage_key)
            .map(StorageReply::Strings)
            .map_err(fail),
        StorageOp::IdbCreateStore {
            database,
            store,
            options,
        } => engine
            .idb_create_store(pool_session, &storage_key, &database, &store, options)
            .map(|()| StorageReply::Empty)
            .map_err(fail),
        StorageOp::IdbDeleteStore { database, store } => engine
            .idb_delete_store(pool_session, &storage_key, &database, &store)
            .map(|()| StorageReply::Empty)
            .map_err(fail),
        StorageOp::IdbListStores { database } => engine
            .idb_list_stores(pool_session, &storage_key, &database)
            .map(StorageReply::Strings)
            .map_err(fail),
        StorageOp::IdbCreateIndex {
            database,
            store,
            index,
            options,
        } => engine
            .idb_create_index(
                pool_session,
                &storage_key,
                &database,
                &store,
                &index,
                options,
            )
            .map(|()| StorageReply::Empty)
            .map_err(fail),
        StorageOp::IdbDeleteIndex {
            database,
            store,
            index,
        } => engine
            .idb_delete_index(pool_session, &storage_key, &database, &store, &index)
            .map(|()| StorageReply::Empty)
            .map_err(fail),
        StorageOp::IdbListIndexes { database, store } => engine
            .idb_list_indexes(pool_session, &storage_key, &database, &store)
            .map(StorageReply::Strings)
            .map_err(fail),
        StorageOp::IdbTransaction { database, ops } => engine
            .idb_transaction(pool_session, &storage_key, &database, ops)
            .map(StorageReply::TxResults)
            .map_err(fail),
        StorageOp::IdbDelete {
            database,
            store,
            key,
        } => engine
            .idb_delete(pool_session, &storage_key, &database, &store, &key)
            .map(|_| StorageReply::Empty)
            .map_err(fail),
        StorageOp::IdbOpenCursor {
            database,
            store,
            index,
            range,
            direction,
            key_only,
        } => engine
            .idb_open_cursor(
                pool_session,
                &storage_key,
                &database,
                &store,
                index.as_deref(),
                range.as_ref(),
                direction,
                key_only,
            )
            .map(StorageReply::Cursor)
            .map_err(fail),
        StorageOp::IdbCursorContinue { cursor_id, count } => engine
            .idb_cursor_continue(pool_session, &storage_key, cursor_id, count)
            .map(StorageReply::Cursor)
            .map_err(fail),
        StorageOp::IdbCursorDelete { cursor_id } => engine
            .idb_cursor_delete(pool_session, &storage_key, cursor_id)
            .map(|()| StorageReply::Empty)
            .map_err(fail),
        StorageOp::IdbCursorClose { cursor_id } => engine
            .idb_cursor_close(pool_session, &storage_key, cursor_id)
            .map(StorageReply::Bool)
            .map_err(fail),
        StorageOp::OpfsCreateDir { path } => engine
            .opfs_create_dir(pool_session, &storage_key, &path)
            .map(|()| StorageReply::Empty)
            .map_err(fail),
        StorageOp::OpfsCreateDirAll { path } => engine
            .opfs_create_dir_all(pool_session, &storage_key, &path)
            .map(|()| StorageReply::Empty)
            .map_err(fail),
        StorageOp::OpfsWriteFile { path, contents } => engine
            .opfs_write_file(pool_session, &storage_key, &path, &contents)
            .map(|()| StorageReply::Empty)
            .map_err(fail),
        StorageOp::OpfsReadFile { path } => engine
            .opfs_read_file(pool_session, &storage_key, &path)
            .map(|bytes| StorageReply::Bytes(Some(bytes)))
            .map_err(fail),
        StorageOp::OpfsRemoveFile { path } => engine
            .opfs_remove_file(pool_session, &storage_key, &path)
            .map(|()| StorageReply::Empty)
            .map_err(fail),
        StorageOp::OpfsRemoveDir { path } => engine
            .opfs_remove_dir(pool_session, &storage_key, &path)
            .map(|()| StorageReply::Empty)
            .map_err(fail),
        StorageOp::OpfsListDir { path } => engine
            .opfs_list_dir(pool_session, &storage_key, &path)
            .map(StorageReply::OpfsEntries)
            .map_err(fail),
        StorageOp::OpfsStat { path } => engine
            .opfs_stat(pool_session, &storage_key, &path)
            .map(StorageReply::OpfsEntry)
            .map_err(fail),
        StorageOp::Estimate => engine
            .estimate(pool_session)
            .map(|estimate| StorageReply::Estimate {
                usage_bytes: estimate.usage_bytes,
                quota_bytes: estimate.quota_bytes,
            })
            .map_err(fail),
        StorageOp::Persist => engine
            .persist(pool_session, &storage_key)
            .map(StorageReply::Bool)
            .map_err(fail),
        StorageOp::Persisted => engine
            .persisted(pool_session, &storage_key)
            .map(StorageReply::Bool)
            .map_err(fail),
    }
}

/// Serve one renderer's storage channel until it closes. The
/// first frame must name the per-spawn token; anything else
/// closes the channel. Requests are answered strictly in order
/// and every partition decision runs through the browser's own
/// `grants` record.
pub async fn serve_storage_connection<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    token: &str,
    grants: NavigationGrants,
    engine: Arc<Mutex<StorageEngine>>,
) -> Result<(), String> {
    let frame = read_frame(stream)
        .await
        .map_err(|err| format!("storage recv hello: {err}"))?
        .ok_or_else(|| "storage channel closed before hello".to_string())?;
    match decode::<ClientMessage>(&frame).map_err(|err| err.to_string())? {
        ClientMessage::Hello { token: given } if token_matches(token, &given) => {}
        _ => return Err("storage hello token missing or wrong; closing".to_string()),
    }
    let hello_ok = encode(&ServerMessage::HelloOk).map_err(|err| err.to_string())?;
    write_frame(stream, &hello_ok)
        .await
        .map_err(|err| format!("storage send hello ok: {err}"))?;
    while let Some(frame) = read_frame(stream)
        .await
        .map_err(|err| format!("storage recv: {err}"))?
    {
        let message = decode::<ClientMessage>(&frame).map_err(|err| err.to_string())?;
        match message {
            ClientMessage::Hello { .. } => {
                return Err("storage second hello on one channel".to_string());
            }
            ClientMessage::Call { id, tab_id, op } => {
                let result = execute_op(&engine, &grants, tab_id, op);
                let payload =
                    encode(&ServerMessage::Reply { id, result }).map_err(|err| err.to_string())?;
                write_frame(stream, &payload)
                    .await
                    .map_err(|err| format!("storage send reply: {err}"))?;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Renderer-side StorageBackend adapter (M3-10)
// ---------------------------------------------------------------------

use spiral_vortex::builtins::storage as vs;

/// One tab's Vortex storage backend over the renderer's blocking
/// storage channel. Every call is tagged with the tab id; the
/// browser process binds the partition from its own records.
pub struct RendererStorageBackend {
    tab_id: u64,
    client: Arc<StorageClient>,
}

impl RendererStorageBackend {
    /// Build a backend for `tab_id` over `client`.
    #[must_use]
    pub fn new(tab_id: u64, client: Arc<StorageClient>) -> Self {
        Self { tab_id, client }
    }

    fn call(&self, op: StorageOp) -> Result<StorageReply, vs::StorageFailure> {
        self.client
            .call(self.tab_id, op)
            .map_err(|failure| vs::StorageFailure::new(failure.name, failure.message))
    }

    fn unexpected(op: &str) -> vs::StorageFailure {
        vs::StorageFailure::new(
            "InvalidStateError",
            format!("unexpected storage reply for {op}"),
        )
    }
}

fn area_wire(area: vs::StorageArea) -> StorageAreaWire {
    match area {
        vs::StorageArea::Local => StorageAreaWire::Local,
        vs::StorageArea::Session => StorageAreaWire::Session,
    }
}

fn key_wire(key: &vs::KeyValue) -> IdbKey {
    match key {
        vs::KeyValue::Number(number) => IdbKey::Number(*number),
        vs::KeyValue::Text(text) => IdbKey::Text(text.clone()),
        vs::KeyValue::Array(items) => IdbKey::Array(items.iter().map(key_wire).collect()),
    }
}

fn key_local(key: IdbKey) -> vs::KeyValue {
    match key {
        IdbKey::Number(number) => vs::KeyValue::Number(number),
        IdbKey::Text(text) => vs::KeyValue::Text(text),
        IdbKey::Array(items) => vs::KeyValue::Array(items.into_iter().map(key_local).collect()),
    }
}

fn range_wire(range: &vs::KeyRange) -> IdbKeyRange {
    IdbKeyRange {
        lower: range.lower.as_ref().map(key_wire),
        upper: range.upper.as_ref().map(key_wire),
        lower_open: range.lower_open,
        upper_open: range.upper_open,
    }
}

fn direction_wire(direction: vs::CursorDirection) -> IdbCursorDirection {
    match direction {
        vs::CursorDirection::Next => IdbCursorDirection::Next,
        vs::CursorDirection::NextUnique => IdbCursorDirection::NextUnique,
        vs::CursorDirection::Prev => IdbCursorDirection::Prev,
        vs::CursorDirection::PrevUnique => IdbCursorDirection::PrevUnique,
    }
}

fn schema_change_wire(change: &vs::SchemaChange) -> IdbSchemaOp {
    match change {
        vs::SchemaChange::CreateStore { store, options } => IdbSchemaOp::CreateStore {
            store: store.clone(),
            options: IdbStoreOptions {
                auto_increment: options.auto_increment,
                key_path: options.key_path.clone(),
            },
        },
        vs::SchemaChange::DeleteStore { store } => IdbSchemaOp::DeleteStore {
            store: store.clone(),
        },
        vs::SchemaChange::CreateIndex {
            store,
            index,
            options,
        } => IdbSchemaOp::CreateIndex {
            store: store.clone(),
            index: index.clone(),
            options: IdbIndexOptions {
                key_path: options.key_path.clone(),
                unique: options.unique,
                multi_entry: options.multi_entry,
            },
        },
        vs::SchemaChange::DeleteIndex { store, index } => IdbSchemaOp::DeleteIndex {
            store: store.clone(),
            index: index.clone(),
        },
    }
}

fn tx_op_wire(op: &vs::TxOp) -> IdbTxOp {
    match op {
        vs::TxOp::Put { store, key, value } => IdbTxOp::Put {
            store: store.clone(),
            key: key.as_ref().map(key_wire),
            value: value.clone(),
        },
        vs::TxOp::Add { store, key, value } => IdbTxOp::Add {
            store: store.clone(),
            key: key.as_ref().map(key_wire),
            value: value.clone(),
        },
        vs::TxOp::Get { store, key } => IdbTxOp::Get {
            store: store.clone(),
            key: key_wire(key),
        },
        vs::TxOp::GetAll { store, range } => IdbTxOp::GetAll {
            store: store.clone(),
            range: range.as_ref().map(range_wire),
        },
        vs::TxOp::GetAllKeys { store, range } => IdbTxOp::GetAllKeys {
            store: store.clone(),
            range: range.as_ref().map(range_wire),
        },
        vs::TxOp::Count { store, range } => IdbTxOp::Count {
            store: store.clone(),
            range: range.as_ref().map(range_wire),
        },
        vs::TxOp::Delete { store, key } => IdbTxOp::Delete {
            store: store.clone(),
            key: key_wire(key),
        },
        vs::TxOp::Clear { store } => IdbTxOp::Clear {
            store: store.clone(),
        },
        vs::TxOp::OpenCursor {
            store,
            index,
            range,
            direction,
            key_only,
        } => IdbTxOp::OpenCursor {
            store: store.clone(),
            index: index.clone(),
            range: range.as_ref().map(range_wire),
            direction: direction_wire(*direction),
            key_only: *key_only,
        },
        vs::TxOp::IndexGet { store, index, key } => IdbTxOp::IndexGet {
            store: store.clone(),
            index: index.clone(),
            key: key_wire(key),
        },
        vs::TxOp::IndexGetAll {
            store,
            index,
            range,
        } => IdbTxOp::IndexGetAll {
            store: store.clone(),
            index: index.clone(),
            range: range.as_ref().map(range_wire),
        },
        vs::TxOp::IndexGetAllKeys {
            store,
            index,
            range,
        } => IdbTxOp::IndexGetAllKeys {
            store: store.clone(),
            index: index.clone(),
            range: range.as_ref().map(range_wire),
        },
        vs::TxOp::IndexCount {
            store,
            index,
            range,
        } => IdbTxOp::IndexCount {
            store: store.clone(),
            index: index.clone(),
            range: range.as_ref().map(range_wire),
        },
    }
}

fn cursor_entry_local(entry: IdbCursorEntry) -> vs::CursorEntry {
    vs::CursorEntry {
        key: key_local(entry.key),
        primary_key: key_local(entry.primary_key),
        value: entry.value,
    }
}

fn tx_result_local(result: IdbTxResult) -> vs::TxResult {
    match result {
        IdbTxResult::Key(key) => vs::TxResult::Key(key_local(key)),
        IdbTxResult::Value(value) => vs::TxResult::Value(value),
        IdbTxResult::Entries(entries) => vs::TxResult::Entries(
            entries
                .into_iter()
                .map(|(key, value)| (key_local(key), value))
                .collect(),
        ),
        IdbTxResult::Keys(keys) => vs::TxResult::Keys(keys.into_iter().map(key_local).collect()),
        IdbTxResult::Count(count) => vs::TxResult::Count(count),
        IdbTxResult::Cursor(entries) => {
            vs::TxResult::Cursor(entries.into_iter().map(cursor_entry_local).collect())
        }
        IdbTxResult::IndexRecords(records) => vs::TxResult::IndexRecords(
            records
                .into_iter()
                .map(|record| vs::IndexRecord {
                    key: key_local(record.key),
                    primary_key: key_local(record.primary_key),
                    value: record.value,
                })
                .collect(),
        ),
        IdbTxResult::Done => vs::TxResult::Done,
    }
}

fn cursor_local(cursor: IdbCursor) -> vs::CursorInfo {
    vs::CursorInfo {
        id: cursor.id,
        key: cursor.key.map(key_local),
        primary_key: cursor.primary_key.map(key_local),
        value: cursor.value,
    }
}

fn opfs_entry_local(entry: OpfsEntry) -> vs::OpfsEntryInfo {
    vs::OpfsEntryInfo {
        name: entry.name,
        kind: match entry.kind {
            spiral_storage::OpfsNodeKind::Directory => vs::OpfsKind::Directory,
            spiral_storage::OpfsNodeKind::File => vs::OpfsKind::File,
        },
        size: entry.size,
    }
}

impl vs::StorageBackend for RendererStorageBackend {
    fn web_get(
        &self,
        area: vs::StorageArea,
        key: &str,
    ) -> Result<Option<String>, vs::StorageFailure> {
        match self.call(StorageOp::WebGet {
            area: area_wire(area),
            key: key.to_string(),
        })? {
            StorageReply::Text(value) => Ok(value),
            _ => Err(Self::unexpected("web_get")),
        }
    }

    fn web_set(
        &self,
        area: vs::StorageArea,
        key: &str,
        value: &str,
    ) -> Result<(), vs::StorageFailure> {
        self.call(StorageOp::WebSet {
            area: area_wire(area),
            key: key.to_string(),
            value: value.to_string(),
        })
        .map(|_| ())
    }

    fn web_remove(&self, area: vs::StorageArea, key: &str) -> Result<(), vs::StorageFailure> {
        self.call(StorageOp::WebRemove {
            area: area_wire(area),
            key: key.to_string(),
        })
        .map(|_| ())
    }

    fn web_clear(&self, area: vs::StorageArea) -> Result<(), vs::StorageFailure> {
        self.call(StorageOp::WebClear {
            area: area_wire(area),
        })
        .map(|_| ())
    }

    fn web_keys(&self, area: vs::StorageArea) -> Result<Vec<String>, vs::StorageFailure> {
        match self.call(StorageOp::WebKeys {
            area: area_wire(area),
        })? {
            StorageReply::Strings(keys) => Ok(keys),
            _ => Err(Self::unexpected("web_keys")),
        }
    }

    fn idb_version(&self, name: &str) -> Result<Option<u64>, vs::StorageFailure> {
        match self.call(StorageOp::IdbVersion {
            name: name.to_string(),
        })? {
            StorageReply::OptionalNumber(version) => Ok(version),
            _ => Err(Self::unexpected("idb_version")),
        }
    }

    fn idb_upgrade(
        &self,
        name: &str,
        version: u64,
        changes: Vec<vs::SchemaChange>,
    ) -> Result<vs::OpenInfo, vs::StorageFailure> {
        let wire_changes = changes.iter().map(schema_change_wire).collect();
        match self.call(StorageOp::IdbUpgrade {
            name: name.to_string(),
            version,
            changes: wire_changes,
        })? {
            StorageReply::OpenInfo {
                old_version,
                version,
            } => Ok(vs::OpenInfo {
                old_version,
                version,
            }),
            _ => Err(Self::unexpected("idb_upgrade")),
        }
    }

    fn idb_delete_database(&self, name: &str) -> Result<(), vs::StorageFailure> {
        self.call(StorageOp::IdbDeleteDatabase {
            name: name.to_string(),
        })
        .map(|_| ())
    }

    fn idb_list_databases(&self) -> Result<Vec<String>, vs::StorageFailure> {
        match self.call(StorageOp::IdbListDatabases)? {
            StorageReply::Strings(names) => Ok(names),
            _ => Err(Self::unexpected("idb_list_databases")),
        }
    }

    fn idb_create_store(
        &self,
        database: &str,
        store: &str,
        options: vs::StoreOptions,
    ) -> Result<(), vs::StorageFailure> {
        self.call(StorageOp::IdbCreateStore {
            database: database.to_string(),
            store: store.to_string(),
            options: IdbStoreOptions {
                auto_increment: options.auto_increment,
                key_path: options.key_path,
            },
        })
        .map(|_| ())
    }

    fn idb_delete_store(&self, database: &str, store: &str) -> Result<(), vs::StorageFailure> {
        self.call(StorageOp::IdbDeleteStore {
            database: database.to_string(),
            store: store.to_string(),
        })
        .map(|_| ())
    }

    fn idb_list_stores(&self, database: &str) -> Result<Vec<String>, vs::StorageFailure> {
        match self.call(StorageOp::IdbListStores {
            database: database.to_string(),
        })? {
            StorageReply::Strings(names) => Ok(names),
            _ => Err(Self::unexpected("idb_list_stores")),
        }
    }

    fn idb_create_index(
        &self,
        database: &str,
        store: &str,
        index: &str,
        options: vs::IndexOptions,
    ) -> Result<(), vs::StorageFailure> {
        self.call(StorageOp::IdbCreateIndex {
            database: database.to_string(),
            store: store.to_string(),
            index: index.to_string(),
            options: IdbIndexOptions {
                key_path: options.key_path,
                unique: options.unique,
                multi_entry: options.multi_entry,
            },
        })
        .map(|_| ())
    }

    fn idb_delete_index(
        &self,
        database: &str,
        store: &str,
        index: &str,
    ) -> Result<(), vs::StorageFailure> {
        self.call(StorageOp::IdbDeleteIndex {
            database: database.to_string(),
            store: store.to_string(),
            index: index.to_string(),
        })
        .map(|_| ())
    }

    fn idb_list_indexes(
        &self,
        database: &str,
        store: &str,
    ) -> Result<Vec<String>, vs::StorageFailure> {
        match self.call(StorageOp::IdbListIndexes {
            database: database.to_string(),
            store: store.to_string(),
        })? {
            StorageReply::Strings(names) => Ok(names),
            _ => Err(Self::unexpected("idb_list_indexes")),
        }
    }

    fn idb_transaction(
        &self,
        database: &str,
        ops: Vec<vs::TxOp>,
    ) -> Result<Vec<vs::TxResult>, vs::StorageFailure> {
        let wire_ops = ops.iter().map(tx_op_wire).collect();
        match self.call(StorageOp::IdbTransaction {
            database: database.to_string(),
            ops: wire_ops,
        })? {
            StorageReply::TxResults(results) => {
                Ok(results.into_iter().map(tx_result_local).collect())
            }
            _ => Err(Self::unexpected("idb_transaction")),
        }
    }

    fn idb_open_cursor(
        &self,
        database: &str,
        store: &str,
        index: Option<&str>,
        range: Option<&vs::KeyRange>,
        direction: vs::CursorDirection,
        key_only: bool,
    ) -> Result<vs::CursorInfo, vs::StorageFailure> {
        match self.call(StorageOp::IdbOpenCursor {
            database: database.to_string(),
            store: store.to_string(),
            index: index.map(str::to_string),
            range: range.map(range_wire),
            direction: direction_wire(direction),
            key_only,
        })? {
            StorageReply::Cursor(cursor) => Ok(cursor_local(cursor)),
            _ => Err(Self::unexpected("idb_open_cursor")),
        }
    }

    fn idb_cursor_continue(
        &self,
        cursor_id: u64,
        count: u32,
    ) -> Result<vs::CursorInfo, vs::StorageFailure> {
        match self.call(StorageOp::IdbCursorContinue { cursor_id, count })? {
            StorageReply::Cursor(cursor) => Ok(cursor_local(cursor)),
            _ => Err(Self::unexpected("idb_cursor_continue")),
        }
    }

    fn idb_delete_record(
        &self,
        database: &str,
        store: &str,
        key: vs::KeyValue,
    ) -> Result<(), vs::StorageFailure> {
        self.call(StorageOp::IdbDelete {
            database: database.to_string(),
            store: store.to_string(),
            key: key_wire(&key),
        })
        .map(|_| ())
    }

    fn idb_cursor_close(&self, cursor_id: u64) -> Result<bool, vs::StorageFailure> {
        match self.call(StorageOp::IdbCursorClose { cursor_id })? {
            StorageReply::Bool(value) => Ok(value),
            _ => Err(Self::unexpected("idb_cursor_close")),
        }
    }

    fn opfs_create_dir(&self, path: &str) -> Result<(), vs::StorageFailure> {
        self.call(StorageOp::OpfsCreateDir {
            path: path.to_string(),
        })
        .map(|_| ())
    }

    fn opfs_create_dir_all(&self, path: &str) -> Result<(), vs::StorageFailure> {
        self.call(StorageOp::OpfsCreateDirAll {
            path: path.to_string(),
        })
        .map(|_| ())
    }

    fn opfs_write_file(&self, path: &str, contents: Vec<u8>) -> Result<(), vs::StorageFailure> {
        self.call(StorageOp::OpfsWriteFile {
            path: path.to_string(),
            contents,
        })
        .map(|_| ())
    }

    fn opfs_read_file(&self, path: &str) -> Result<Vec<u8>, vs::StorageFailure> {
        match self.call(StorageOp::OpfsReadFile {
            path: path.to_string(),
        })? {
            StorageReply::Bytes(Some(bytes)) => Ok(bytes),
            _ => Err(Self::unexpected("opfs_read_file")),
        }
    }

    fn opfs_remove_file(&self, path: &str) -> Result<(), vs::StorageFailure> {
        self.call(StorageOp::OpfsRemoveFile {
            path: path.to_string(),
        })
        .map(|_| ())
    }

    fn opfs_remove_dir(&self, path: &str) -> Result<(), vs::StorageFailure> {
        self.call(StorageOp::OpfsRemoveDir {
            path: path.to_string(),
        })
        .map(|_| ())
    }

    fn opfs_list_dir(&self, path: &str) -> Result<Vec<vs::OpfsEntryInfo>, vs::StorageFailure> {
        match self.call(StorageOp::OpfsListDir {
            path: path.to_string(),
        })? {
            StorageReply::OpfsEntries(entries) => {
                Ok(entries.into_iter().map(opfs_entry_local).collect())
            }
            _ => Err(Self::unexpected("opfs_list_dir")),
        }
    }

    fn opfs_stat(&self, path: &str) -> Result<vs::OpfsEntryInfo, vs::StorageFailure> {
        match self.call(StorageOp::OpfsStat {
            path: path.to_string(),
        })? {
            StorageReply::OpfsEntry(entry) => Ok(opfs_entry_local(entry)),
            _ => Err(Self::unexpected("opfs_stat")),
        }
    }

    fn estimate(&self) -> Result<(u64, u64), vs::StorageFailure> {
        match self.call(StorageOp::Estimate)? {
            StorageReply::Estimate {
                usage_bytes,
                quota_bytes,
            } => Ok((usage_bytes, quota_bytes)),
            _ => Err(Self::unexpected("estimate")),
        }
    }

    fn persist(&self) -> Result<bool, vs::StorageFailure> {
        match self.call(StorageOp::Persist)? {
            StorageReply::Bool(value) => Ok(value),
            _ => Err(Self::unexpected("persist")),
        }
    }

    fn persisted(&self) -> Result<bool, vs::StorageFailure> {
        match self.call(StorageOp::Persisted)? {
            StorageReply::Bool(value) => Ok(value),
            _ => Err(Self::unexpected("persisted")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frame_round_trip_and_cap() {
        let message = ServerMessage::Reply {
            id: 7,
            result: Ok(StorageReply::Text(Some("value".to_string()))),
        };
        let bytes = encode(&message).unwrap();
        let decoded: ServerMessage = decode(&bytes).unwrap();
        match decoded {
            ServerMessage::Reply { id, result } => {
                assert_eq!(id, 7);
                assert!(matches!(
                    result,
                    Ok(StorageReply::Text(Some(ref text))) if text == "value"
                ));
            }
            _ => panic!("expected Reply"),
        }
        assert!(decode::<ServerMessage>(&[0xff]).is_err());
        assert!(write_frame_cap_check());
    }

    fn write_frame_cap_check() -> bool {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut sink = Vec::new();
            write_frame(&mut sink, &vec![0u8; MAX_STORAGE_FRAME + 1])
                .await
                .is_err()
        })
    }

    #[test]
    fn token_comparison_is_exact() {
        assert!(token_matches("abcd", "abcd"));
        assert!(!token_matches("abcd", "abce"));
        assert!(!token_matches("abcd", "abc"));
    }

    #[test]
    fn cursor_handles_are_bound_to_the_callers_partition() {
        let grants = NavigationGrants::default();
        let victim = spiral_core::Url::parse("https://victim.example/").unwrap();
        let attacker = spiral_core::Url::parse("https://attacker.example/").unwrap();
        grants.note_document(TabId(1), &victim);
        grants.note_document(TabId(2), &attacker);
        let engine = Arc::new(Mutex::new(StorageEngine::new(ProfileMode::Persistent)));
        let call = |tab_id: u64, op: StorageOp| execute_op(&engine, &grants, tab_id, op);

        assert!(call(
            1,
            StorageOp::IdbUpgrade {
                name: "db".to_string(),
                version: 1,
                changes: Vec::new(),
            }
        )
        .is_ok());
        assert!(call(
            1,
            StorageOp::IdbCreateStore {
                database: "db".to_string(),
                store: "s".to_string(),
                options: IdbStoreOptions::default(),
            }
        )
        .is_ok());
        assert!(call(
            1,
            StorageOp::IdbTransaction {
                database: "db".to_string(),
                ops: vec![
                    IdbTxOp::Put {
                        store: "s".to_string(),
                        key: Some(IdbKey::Text("a".into())),
                        value: b"one".to_vec(),
                    },
                    IdbTxOp::Put {
                        store: "s".to_string(),
                        key: Some(IdbKey::Text("b".into())),
                        value: b"two".to_vec(),
                    },
                ],
            }
        )
        .is_ok());
        let cursor_id = match call(
            1,
            StorageOp::IdbOpenCursor {
                database: "db".to_string(),
                store: "s".to_string(),
                index: None,
                range: None,
                direction: IdbCursorDirection::Next,
                key_only: false,
            },
        )
        .unwrap()
        {
            StorageReply::Cursor(cursor) => {
                assert_ne!(cursor.id, 0);
                assert_eq!(cursor.key, Some(IdbKey::Text("a".into())));
                cursor.id
            }
            other => panic!("expected cursor, got {other:?}"),
        };

        assert!(call(
            2,
            StorageOp::IdbCursorContinue {
                cursor_id,
                count: 1,
            }
        )
        .is_err());
        assert!(call(2, StorageOp::IdbCursorDelete { cursor_id }).is_err());
        assert!(call(2, StorageOp::IdbCursorClose { cursor_id }).is_err());

        match call(
            1,
            StorageOp::IdbTransaction {
                database: "db".to_string(),
                ops: vec![IdbTxOp::Get {
                    store: "s".to_string(),
                    key: IdbKey::Text("a".into()),
                }],
            },
        )
        .unwrap()
        {
            StorageReply::TxResults(results) => {
                assert_eq!(results, vec![IdbTxResult::Value(Some(b"one".to_vec()))]);
            }
            other => panic!("expected transaction results, got {other:?}"),
        }
        match call(
            1,
            StorageOp::IdbCursorContinue {
                cursor_id,
                count: 1,
            },
        )
        .unwrap()
        {
            StorageReply::Cursor(cursor) => {
                assert_eq!(cursor.key, Some(IdbKey::Text("b".into())));
            }
            other => panic!("expected cursor, got {other:?}"),
        }
    }
}
