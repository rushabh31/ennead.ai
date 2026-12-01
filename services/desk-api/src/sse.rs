//! Owner: task D. Fan-out of `desk_trace` notifications.
use domain::ids::RunId;
use sqlx::postgres::PgListener;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::broadcast;
use tokio_util::sync::{CancellationToken, DropGuard};

const CHANNEL: &str = "desk_trace";
const CAPACITY: usize = 1024;
const MIN_BACKOFF: Duration = Duration::from_millis(250);
const MAX_BACKOFF: Duration = Duration::from_secs(10);

type Runs = Arc<Mutex<HashMap<RunId, broadcast::Sender<i64>>>>;

#[derive(Clone)]
pub struct SseHub {
    inner: Arc<Inner>,
}

struct Inner {
    pool: PgPool,
    runs: Runs,
    listening: AtomicBool,
    shutdown: CancellationToken,
    /// Stops the listener when the last hub handle goes away.
    _stop: DropGuard,
}

impl SseHub {
    pub fn new(pool: PgPool) -> Self {
        let shutdown = CancellationToken::new();
        Self {
            inner: Arc::new(Inner {
                pool,
                runs: Default::default(),
                listening: AtomicBool::new(false),
                _stop: shutdown.clone().drop_guard(),
                shutdown,
            }),
        }
    }

    /// New `seq` numbers of one run. Starts the listener on first use (needs a Tokio runtime).
    /// A notification only says "look again": readers query under their own tenant.
    pub fn subscribe(&self, run: RunId) -> broadcast::Receiver<i64> {
        if !self.inner.listening.swap(true, Ordering::SeqCst) {
            tokio::spawn(listen(
                self.inner.pool.clone(),
                self.inner.runs.clone(),
                self.inner.shutdown.clone(),
            ));
        }
        crate::platform::lock(&self.inner.runs)
            .entry(run)
            .or_insert_with(|| broadcast::channel(CAPACITY).0)
            .subscribe()
    }

    /// Cancelled on server shutdown.
    pub(crate) fn closed(&self) -> CancellationToken {
        self.inner.shutdown.clone()
    }

    /// Called on server shutdown so open streams can end.
    pub fn shutdown(&self) {
        self.inner.shutdown.cancel();
    }
}

/// Payload `tenant:run:seq`.
fn dispatch(runs: &Runs, payload: &str) {
    let mut parts = payload.split(':').skip(1);
    let (Some(Ok(run)), Some(Ok(seq))) = (
        parts.next().map(str::parse::<RunId>),
        parts.next().map(str::parse::<i64>),
    ) else {
        tracing::warn!(payload, "unexpected desk_trace payload");
        return;
    };
    let mut runs = crate::platform::lock(runs);
    if runs.get(&run).is_some_and(|tx| tx.send(seq).is_err()) {
        // No stream is watching this run any more.
        runs.remove(&run);
    }
}

async fn connect(pool: &PgPool) -> Result<PgListener, sqlx::Error> {
    let mut listener = PgListener::connect_with(pool).await?;
    listener.listen(CHANNEL).await?;
    Ok(listener)
}

/// One LISTEN connection for the process, reconnecting with backoff. Streams also tick every
/// second, so a gap here only delays delivery.
async fn listen(pool: PgPool, runs: Runs, shutdown: CancellationToken) {
    let mut backoff = MIN_BACKOFF;
    while !pool.is_closed() {
        let session = async {
            let mut listener = connect(&pool).await?;
            loop {
                let notification = listener.recv().await?;
                backoff = MIN_BACKOFF;
                dispatch(&runs, notification.payload());
            }
            #[allow(unreachable_code)]
            Ok::<(), sqlx::Error>(())
        };
        tokio::select! {
            _ = shutdown.cancelled() => return,
            result = session => if let Err(error) = result {
                tracing::warn!(%error, "trace listener disconnected");
            },
        }
        tokio::select! {
            _ = shutdown.cancelled() => return,
            _ = tokio::time::sleep(backoff) => {}
        }
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}
