mod idle_policy;
mod socket_pins;
use crate::storage::display_path;
use oxigraph::store::Store;
pub(crate) use socket_pins::SocketPin;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, RwLock, RwLockReadGuard},
};

type Entries = BTreeMap<PathBuf, (Arc<Store>, std::time::Instant)>;
static GRAPH_STORES: OnceLock<Mutex<Entries>> = OnceLock::new();

/// Process-wide lifecycle barrier for every Oxigraph store path.
///
/// Store checkpoints are safe while an already-open store is being written,
/// but the durable flusher must not take its registry snapshot while another
/// thread is opening, evicting, or replacing a path. Without this barrier, a
/// first open after enumeration was mistaken for a closed store and its live
/// RocksDB directory was plain-copied. A same-ID publication could likewise
/// replace a path after the flusher captured the old incarnation's `Arc`,
/// producing a snapshot with the replacement manifest and the old RDF store.
///
/// Physical opens/cache misses and evictions take a shared guard. A cache hit
/// may return without the guard: it cannot add a path incarnation that was not
/// already present in the flusher's registry snapshot, and evictions remain
/// fenced. The durable flusher takes the exclusive guard from registry
/// enumeration through checkpoints and the plain-file walk. The enumeration
/// helpers themselves deliberately do not acquire this lock, because the
/// flusher already owns it exclusively.
pub(crate) fn rdf_store_lifecycle_gate() -> &'static RwLock<()> {
    static GATE: OnceLock<RwLock<()>> = OnceLock::new();
    GATE.get_or_init(|| RwLock::new(()))
}

pub(crate) fn rdf_store_lifecycle_read_guard() -> Result<RwLockReadGuard<'static, ()>, String> {
    rdf_store_lifecycle_gate()
        .read()
        .map_err(|_| "Oxigraph store lifecycle gate poisoned".to_string())
}

pub(super) fn open_graph_store(graph_dir: &Path) -> Result<Arc<Store>, String> {
    let store_path = graph_dir.join("store.oxigraph");

    // Existing handles are already in any registry snapshot a concurrent
    // durable flush could have taken. Keep this hot path independent of the
    // lifecycle gate so normal RDF requests do not wait behind an EFS walk.
    if let Some(stores) = GRAPH_STORES.get() {
        let mut stores = stores
            .lock()
            .map_err(|_| "Oxigraph store cache lock poisoned".to_string())?;
        if store_path.is_dir() {
            if let Some((store, touched)) = stores.get_mut(&store_path) {
                *touched = std::time::Instant::now();
                return Ok(Arc::clone(store));
            }
        }
    }

    // A cache miss can introduce a new physical path incarnation, so double
    // check only after joining the lifecycle barrier.
    let _lifecycle_guard = rdf_store_lifecycle_read_guard()?;
    let mut stores = GRAPH_STORES
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .map_err(|_| "Oxigraph store cache lock poisoned".to_string())?;

    if store_path.is_dir() {
        if let Some((store, touched)) = stores.get_mut(&store_path) {
            *touched = std::time::Instant::now();
            return Ok(Arc::clone(store));
        }
    } else {
        // Failed graph-creation cleanup can remove a graph directory while
        // this process still has its old path-keyed handle cached. Never hand
        // that detached RocksDB generation to a later same-id create.
        stores.remove(&store_path);
    }

    // A cached store whose directory is gone can never be handed out again
    // (the lookup above refuses it); keeping it only holds its files open.
    stores.retain(|path, _| path.is_dir());
    let store =
        Arc::new(Store::open(&store_path).map_err(|error| {
            format!("open Oxigraph store {}: {error}", display_path(&store_path))
        })?);
    stores.insert(store_path, (Arc::clone(&store), std::time::Instant::now()));
    let count = stores.len();
    drop(stores);
    drop(_lifecycle_guard);
    notify_store_open(count);
    Ok(store)
}

// One maintenance thread per process, created on the first physical open.
// A bounded channel coalesces bursts. A fixed deadline prevents frequent
// opens from postponing the idle sweep indefinitely.
fn notify_store_open(count: usize) {
    use std::sync::mpsc::{sync_channel, RecvTimeoutError, SyncSender};
    use std::time::{Duration, Instant};
    type Worker = Option<(idle_policy::Policy, SyncSender<()>)>;
    static WORKER: OnceLock<Worker> = OnceLock::new();
    let Some((policy, signal)) = WORKER.get_or_init(|| {
        let policy = idle_policy::Policy::configured();
        if policy.max_open.is_none() && policy.idle_for.is_none() {
            return None;
        }
        let (send, recv) = sync_channel(1);
        let tick = policy
            .idle_for
            .unwrap_or(Duration::from_secs(60))
            .min(Duration::from_secs(60));
        match std::thread::Builder::new()
            .name("rdf-store-trim".into())
            .spawn(move || {
                let mut deadline = Instant::now() + tick;
                loop {
                    match recv.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                        Err(RecvTimeoutError::Disconnected) => break,
                        Ok(()) | Err(RecvTimeoutError::Timeout) => {}
                    }
                    if let Err(error) = trim_idle_graph_stores(policy.max_open, policy.idle_for) {
                        log::warn!("RDF store trim skipped: {error}");
                    }
                    if Instant::now() >= deadline {
                        deadline = Instant::now() + tick;
                    }
                }
            }) {
            Ok(_) => Some((policy, send)),
            Err(error) => {
                log::warn!("RDF store trim unavailable: {error}");
                None
            }
        }
    }) else {
        return;
    };
    if policy.max_open.is_some_and(|limit| count > limit) {
        let _ = signal.try_send(());
    }
}

// Lock order: lifecycle, registry, pins. Drop the store before unlocking, so a
// concurrent cache miss cannot race RocksDB releasing the directory lock.
pub(crate) fn trim_idle_graph_stores(
    max_open: Option<usize>,
    idle_for: Option<std::time::Duration>,
) -> Result<usize, String> {
    let _gate = rdf_store_lifecycle_read_guard()?;
    let Some(registry) = GRAPH_STORES.get() else {
        return Ok(0);
    };
    let mut stores = registry
        .lock()
        .map_err(|_| "Oxigraph store cache lock poisoned")?;
    let pins = socket_pins::pins()
        .lock()
        .map_err(|_| "store pin lock poisoned")?;
    let now = std::time::Instant::now();
    let victims = (idle_policy::Policy { max_open, idle_for }).victims(
        now,
        stores.iter().map(|(key, (store, touched))| {
            (
                key.clone(),
                *touched,
                !pins.protected(key, now) && Arc::strong_count(store) == 1,
            )
        }),
    );
    let mut count = 0;
    for key in victims {
        if close_if_unowned(&mut stores, &key) {
            count += 1;
        }
    }
    Ok(count)
}

fn close_if_unowned(stores: &mut Entries, key: &Path) -> bool {
    let Some((path, (store, touched))) = stores.remove_entry(key) else {
        return false;
    };
    // Checkpoint Weak identities are not readers. try_unwrap arbitrates
    // atomically with an upgrade racing the earlier eligibility scan.
    match Arc::try_unwrap(store) {
        Ok(store) => {
            drop(store);
            true
        }
        Err(store) => {
            stores.insert(path, (store, touched));
            false
        }
    }
}

/// Drop the process cache's ownership of one graph store at its lifecycle
/// boundary. Active callers may retain their own `Arc`, but a future open will
/// never resolve through the deleted graph incarnation's cached handle.
pub(crate) fn evict_graph_store(graph_dir: &Path) -> Result<(), String> {
    let _lifecycle_guard = rdf_store_lifecycle_read_guard()?;
    let Some(stores) = GRAPH_STORES.get() else {
        return Ok(());
    };
    stores
        .lock()
        .map_err(|_| "Oxigraph store cache lock poisoned".to_string())?
        .remove(&graph_dir.join("store.oxigraph"));
    Ok(())
}

/// Snapshot the currently-open per-graph stores as `(store_path, store)` pairs.
/// Used by the durable-plane flusher to back up live RocksDB dirs via a
/// consistent checkpoint rather than copying their files underneath writers.
#[cfg_attr(feature = "desktop", allow(dead_code))]
pub(crate) fn open_graph_stores() -> Vec<(PathBuf, Arc<Store>)> {
    let Some(stores) = GRAPH_STORES.get() else {
        return Vec::new();
    };
    match stores.lock() {
        Ok(stores) => stores
            .iter()
            .map(|(path, (store, _))| (path.clone(), Arc::clone(store)))
            .collect(),
        Err(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxigraph::model::{GraphNameRef, NamedNodeRef, QuadRef};
    use uuid::Uuid;

    #[test]
    fn weak_checkpoint_identity_does_not_pin_but_upgraded_reader_does() {
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path();
        let store = Arc::new(Store::open(key).unwrap());
        let identity = Arc::downgrade(&store);
        let touched = std::time::Instant::now();
        let mut entries = Entries::from([(key.to_owned(), (store, touched))]);
        let reader = identity.upgrade().unwrap();
        assert!(!close_if_unowned(&mut entries, key));
        assert!(Arc::ptr_eq(&entries[key].0, &reader));
        assert_eq!(entries[key].1, touched);
        drop(reader);
        assert!(close_if_unowned(&mut entries, key));
        assert!(identity.upgrade().is_none());
        assert!(Store::open(key).is_ok());
    }

    #[test]
    fn final_socket_disconnect_starts_store_idle_clock() {
        let graph = tempfile::tempdir().unwrap();
        let key = graph.path().join("store.oxigraph");
        let store = open_graph_store(graph.path()).unwrap();
        let first = SocketPin::for_graph(graph.path()).unwrap();
        let last = SocketPin::for_graph(graph.path()).unwrap();
        let registry = GRAPH_STORES.get().unwrap();
        let before = registry.lock().unwrap()[&key].1;
        drop(first);
        assert_eq!(registry.lock().unwrap()[&key].1, before);
        let closing = std::time::Instant::now();
        drop(last);
        assert!(registry.lock().unwrap()[&key].1 >= closing);
        drop(store);
        evict_graph_store(graph.path()).unwrap();
    }

    fn insert_named_quad(store: &Store, subject: &str, object: &str) {
        store
            .insert(QuadRef::new(
                NamedNodeRef::new(subject).expect("subject IRI"),
                NamedNodeRef::new("http://example.com/p").expect("predicate IRI"),
                NamedNodeRef::new(object).expect("object IRI"),
                GraphNameRef::DefaultGraph,
            ))
            .expect("insert test quad");
    }

    #[test]
    fn missing_store_directory_never_reuses_a_stale_cached_handle() {
        let graph_dir =
            std::env::temp_dir().join(format!("garden-rdf-store-incarnation-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&graph_dir).expect("create first graph incarnation");
        let first = open_graph_store(&graph_dir).expect("open first store incarnation");
        let first_weak = Arc::downgrade(&first);
        drop(first);

        std::fs::remove_dir_all(&graph_dir).expect("remove first store incarnation");
        std::fs::create_dir_all(&graph_dir).expect("create replacement graph incarnation");
        let second = open_graph_store(&graph_dir).expect("open replacement store incarnation");
        assert!(
            first_weak.upgrade().is_none(),
            "replacement open retained the detached cached store"
        );

        evict_graph_store(&graph_dir).expect("evict replacement store");
        drop(second);
        let _ = std::fs::remove_dir_all(&graph_dir);
    }

    #[test]
    fn explicit_eviction_opens_a_prepopulated_replacement_store_at_the_same_path() {
        let graph_dir = std::env::temp_dir().join(format!(
            "garden-rdf-store-populated-replacement-{}",
            Uuid::new_v4()
        ));
        std::fs::create_dir_all(&graph_dir).expect("create first graph incarnation");
        let first = open_graph_store(&graph_dir).expect("open first store incarnation");
        insert_named_quad(
            &first,
            "http://example.com/old",
            "http://example.com/old-value",
        );
        assert_eq!(first.len().expect("first store length"), 1);
        let first_weak = Arc::downgrade(&first);

        // This is the lifecycle ordering used by failed duplicate cleanup:
        // evict the process cache before deleting the graph directory.
        evict_graph_store(&graph_dir).expect("evict first store incarnation");
        drop(first);
        assert!(
            first_weak.upgrade().is_none(),
            "explicit eviction retained the detached store"
        );
        std::fs::remove_dir_all(&graph_dir).expect("remove first graph incarnation");

        // Model a replacement producer that populates its RocksDB directory
        // before the shared cache sees the path again.
        std::fs::create_dir_all(&graph_dir).expect("create replacement graph incarnation");
        let replacement = Store::open(graph_dir.join("store.oxigraph"))
            .expect("create populated replacement store");
        insert_named_quad(
            &replacement,
            "http://example.com/new-one",
            "http://example.com/new-value-one",
        );
        insert_named_quad(
            &replacement,
            "http://example.com/new-two",
            "http://example.com/new-value-two",
        );
        drop(replacement);

        let reopened = open_graph_store(&graph_dir).expect("open replacement through cache");
        assert_eq!(
            reopened.len().expect("replacement store length"),
            2,
            "same-path reopen returned the stale one-quad store"
        );

        evict_graph_store(&graph_dir).expect("evict replacement store");
        drop(reopened);
        let _ = std::fs::remove_dir_all(&graph_dir);
    }
}

#[cfg(test)]
mod dead_store_tests {
    use super::*;

    #[test]
    fn a_store_whose_directory_is_gone_is_let_go_when_another_is_opened() {
        let root = tempfile::tempdir().expect("root");
        let gone = root.path().join("gone");
        let kept = root.path().join("kept");
        std::fs::create_dir_all(&gone).unwrap();
        std::fs::create_dir_all(&kept).unwrap();
        let weak = Arc::downgrade(&open_graph_store(&gone).expect("open the first store"));
        assert!(weak.upgrade().is_some(), "the cache holds the open store");
        std::fs::remove_dir_all(&gone).unwrap();
        let _kept = open_graph_store(&kept).expect("open the second store");
        assert!(
            weak.upgrade().is_none(),
            "the dead store's files are still held open"
        );
    }
}
