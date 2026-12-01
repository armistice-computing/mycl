//! A trim must hold this table locked from its eligibility check through
//! removal, not sample a socket count and remove the store later.
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

const RECONNECT_GRACE: Duration = Duration::from_secs(15);
#[derive(Default)]
pub(super) struct Pins(BTreeMap<PathBuf, (usize, Instant)>);
impl Pins {
    fn acquire(&mut self, key: &Path, now: Instant) {
        self.prune(now);
        self.0.entry(key.to_owned()).or_insert((0, now)).0 += 1;
    }
    fn release(&mut self, key: &Path, now: Instant) -> bool {
        let entry = self.0.get_mut(key).expect("registered socket pin");
        entry.0 -= 1;
        if entry.0 == 0 {
            entry.1 = now;
        }
        let last = entry.0 == 0;
        self.prune(now);
        last
    }
    fn prune(&mut self, now: Instant) {
        self.0.retain(|_, (count, last)| {
            *count != 0 || now.saturating_duration_since(*last) < RECONNECT_GRACE
        });
    }
    #[allow(dead_code)]
    pub(super) fn protected(&self, key: &Path, now: Instant) -> bool {
        self.0.get(key).is_some_and(|(count, last)| {
            *count != 0 || now.saturating_duration_since(*last) < RECONNECT_GRACE
        })
    }
}
pub(super) fn pins() -> &'static Mutex<Pins> {
    static PINS: OnceLock<Mutex<Pins>> = OnceLock::new();
    PINS.get_or_init(Default::default)
}
pub(crate) struct SocketPin(PathBuf);
impl SocketPin {
    pub(crate) fn for_graph(dir: &Path) -> Result<Self, String> {
        let key = dir.join("store.oxigraph");
        pins()
            .lock()
            .map_err(|_| "store pin lock poisoned")?
            .acquire(&key, Instant::now());
        Ok(Self(key))
    }
}
impl Drop for SocketPin {
    fn drop(&mut self) {
        // Same lock order as trim. Start idle time at the final disconnect,
        // not the last query (which might have been hours earlier).
        let mut stores = super::GRAPH_STORES
            .get()
            .map(|r| r.lock().unwrap_or_else(|e| e.into_inner()));
        if let Ok(mut table) = pins().lock() {
            let now = Instant::now();
            if table.release(&self.0, now) {
                if let Some((_, touched)) = stores.as_mut().and_then(|r| r.get_mut(&self.0)) {
                    *touched = now;
                }
                log::trace!(target: "rdf_pins", "last disconnect {:?}", self.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn switch_close_and_reconnect() {
        let (a, b) = (Path::new("a"), Path::new("b"));
        let mut pins = Pins::default();
        let t = Instant::now();
        pins.acquire(a, t);
        pins.acquire(a, t);
        pins.acquire(b, t);
        pins.release(a, t);
        let later = t + RECONNECT_GRACE;
        assert!(pins.protected(a, later));
        pins.release(a, later);
        assert!(pins.protected(a, later));
        pins.acquire(a, later + Duration::from_secs(1));
        assert!(pins.protected(a, later + RECONNECT_GRACE));
        pins.release(a, later + RECONNECT_GRACE);
        assert!(!pins.protected(a, later + 2 * RECONNECT_GRACE));
        assert!(pins.protected(b, later + 2 * RECONNECT_GRACE));
    }
    #[test]
    fn dropping_upgrade_closure_releases_pin() {
        let dir = Path::new("socket-pin-drop-test");
        let pin = SocketPin::for_graph(dir).unwrap();
        let key = dir.join("store.oxigraph");
        let upgrade = move || drop(pin);
        drop(upgrade);
        assert!(!pins()
            .lock()
            .unwrap()
            .protected(&key, Instant::now() + RECONNECT_GRACE));
    }
}
