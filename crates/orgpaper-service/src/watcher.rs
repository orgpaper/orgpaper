//! Directory watcher: `notify` recursive watch with our own debounce
//! (notify has no debouncer in the offline dependency set; editors doing
//! atomic save-replace also kill naive watches, hence watching the whole
//! directory tree and revalidating by content hash in the service).
//!
//! Events arrive as batched path sets on an mpsc channel. The service
//! compares hashes against the index, so our own writes never surface as
//! external changes.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

pub struct WatcherHandle {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl WatcherHandle {
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for WatcherHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Watch `dir` recursively; after `debounce` quiet, emit the set of
/// changed paths. Returns the receiver and a handle (drop to stop).
pub fn spawn_watcher(
    dir: PathBuf,
    debounce: Duration,
) -> Result<(mpsc::Receiver<Vec<PathBuf>>, WatcherHandle), String> {
    let (out_tx, out_rx) = mpsc::channel::<Vec<PathBuf>>();
    let (ping_tx, ping_rx) = mpsc::channel::<()>();
    let pending: Arc<Mutex<HashSet<PathBuf>>> = Arc::new(Mutex::new(HashSet::new()));
    let pending_cb = Arc::clone(&pending);

    let mut watcher = RecommendedWatcher::new(
        move |res: notify::Result<notify::Event>| {
            if let Ok(event) = res {
                let interesting = matches!(
                    event.kind,
                    EventKind::Modify(_) | EventKind::Create(_) | EventKind::Remove(_)
                );
                if interesting {
                    if let Ok(mut set) = pending_cb.lock() {
                        for p in event.paths {
                            set.insert(p);
                        }
                    }
                    let _ = ping_tx.send(());
                }
            }
        },
        notify::Config::default(),
    )
    .map_err(|e| format!("cannot create watcher: {e}"))?;
    watcher
        .watch(&dir, RecursiveMode::Recursive)
        .map_err(|e| format!("cannot watch {}: {e}", dir.display()))?;
    // Keep the watcher alive for the thread's lifetime.
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = Arc::clone(&stop);
    let pending_thread = Arc::clone(&pending);
    let thread = std::thread::spawn(move || {
        let _watcher = watcher;
        while !stop_thread.load(Ordering::Relaxed) {
            // Wait for a ping with a stop check.
            match ping_rx.recv_timeout(Duration::from_millis(50)) {
                Ok(()) => {
                    // Debounce: drain pings until quiet for `debounce`.
                    loop {
                        if stop_thread.load(Ordering::Relaxed) {
                            break;
                        }
                        match ping_rx.recv_timeout(debounce) {
                            Ok(()) => continue,
                            Err(mpsc::RecvTimeoutError::Timeout) => break,
                            Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        }
                    }
                    let batch: Vec<PathBuf> = pending_thread
                        .lock()
                        .map(|mut s| s.drain().collect())
                        .unwrap_or_default();
                    if !batch.is_empty() {
                        if out_tx.send(batch).is_err() {
                            return;
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    });
    Ok((
        out_rx,
        WatcherHandle {
            stop,
            thread: Some(thread),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn emits_debounced_change() {
        let dir = std::env::temp_dir().join(format!("orgpaper-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (rx, mut handle) = spawn_watcher(dir.clone(), Duration::from_millis(60)).unwrap();
        let file = dir.join("a.org");
        std::fs::write(&file, "* One\n").unwrap();
        let batch = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("watcher should emit");
        assert!(batch.iter().any(|p| p.ends_with("a.org")), "{batch:?}");
        handle.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
