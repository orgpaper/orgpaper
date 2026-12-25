use super::*;

impl OrgService {
    /// Start the org-protocol listener: a Unix socket in the
    /// runtime dir (`org-protocol.sock`, per-user and session
    /// scoped) accepting one URL per line from short-lived client
    /// processes (the `.desktop` handler simply forwards the URL
    /// here when an instance is already running; see
    /// `forward_to_running_instance`).
    pub fn start_protocol(&self) {
        #[cfg(unix)]
        {
            use std::io::{BufRead, BufReader};
            use std::os::unix::fs::PermissionsExt;
            use std::os::unix::net::{UnixListener, UnixStream};
            let sock = crate::config::protocol_socket_path();
            let Some(dir) = sock.parent().map(|p| p.to_path_buf()) else {
                return;
            };
            if std::fs::create_dir_all(&dir).is_err() {
                return;
            }
            // Per-user only: the runtime dir is already 0700 on
            // systemd sessions, but a fallback temp dir is not.
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
            // A live listener means another instance owns the
            // socket; never unlink it from under them. A failed
            // connect means the file is stale and safe to remove.
            if UnixStream::connect(&sock).is_ok() {
                return;
            }
            let _ = std::fs::remove_file(&sock);
            let listener = match UnixListener::bind(&sock) {
                Ok(l) => l,
                Err(_) => return,
            };
            let _ = std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600));
            let (tx, rx) = mpsc::channel::<String>();
            let handle = std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { continue };
                    let mut reader = BufReader::new(stream);
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_ok() {
                        let line = line.trim().to_string();
                        if !line.is_empty() {
                            let _ = tx.send(line);
                        }
                    }
                }
            });
            if let Ok(mut slot) = self.protocol_rx.lock() {
                *slot = Some(rx);
            }
            if let Ok(mut slot) = self._protocol_thread.lock() {
                *slot = Some(handle);
            }
            // Same-process URL (launched with an org-protocol: arg):
            // handled by the app via `initial_protocol_url`.
            let _ = sock;
        }
        #[cfg(not(unix))]
        {}
    }

    pub fn register_org_protocol(&self, exe: &Path) -> Result<(), String> {
        self.platform.register_org_protocol(exe)
    }

    /// Queue a URL received as this process's own launch argument.
    pub fn queue_protocol_url(&self, url: String) {
        // Reuse the socket channel when present; otherwise stash it
        // in the lock slot as a pre-created channel with one item.
        let mut guard = match self.protocol_rx.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        if guard.is_none() {
            let (tx, rx) = mpsc::channel::<String>();
            let _ = tx.send(url);
            *guard = Some(rx);
        } else {
            // The listener thread owns the channel sender; queue
            // locally instead (drained by poll_protocol).
            if let Ok(mut q) = self.protocol_local.lock() {
                q.push(url);
            }
        }
    }

    /// Drain queued org-protocol URLs (one per line from clients).
    pub fn poll_protocol(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Ok(mut q) = self.protocol_local.lock() {
            out.append(&mut *q);
        }
        if let Ok(guard) = self.protocol_rx.lock() {
            if let Some(rx) = guard.as_ref() {
                while let Ok(u) = rx.try_recv() {
                    out.push(u);
                }
            }
        }
        out
    }

    /// Forward a URL to a running instance over its socket; when no
    /// instance answers, returns false (caller launches a new one,
    /// which receives the URL as its own initial request).
    pub fn forward_to_running_instance(url: &str) -> bool {
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::net::UnixStream;
            let sock = crate::config::protocol_socket_path();
            if let Ok(mut s) = UnixStream::connect(&sock) {
                let _ = writeln!(s, "{url}");
                return true;
            }
        }
        false
    }

    // -- links --------------------------------------------------------------

    /// Resolve a link given its raw path part (as written after `[[`),
    /// relative to `source_file`. Links are classified by orgcst rules.
    pub fn resolve_link(&self, source_file: &Path, raw: &str) -> Resolution {
        let c = classify_link_for(raw);
        orgpaper_core::link::resolve(source_file, &c)
    }

    /// Resolve an already-classified link (the editor's shape-aware
    /// classification of the actual link node).
    pub fn resolve_classified(&self, source_file: &Path, c: &orgcst::ClassifiedLink) -> Resolution {
        orgpaper_core::link::resolve(source_file, c)
    }

    /// Resolve with the source document's `#+LINK:` abbreviations
    /// (supplied by the editor from its live parse, so unsaved
    /// definitions count).
    pub fn resolve_classified_with_abbrevs(
        &self,
        source_file: &Path,
        c: &orgcst::ClassifiedLink,
        abbrevs: &[(String, String)],
    ) -> Resolution {
        orgpaper_core::link::resolve_with_abbrevs(source_file, c, abbrevs)
    }

    /// Native OS context menu (NSMenu on macOS). See
    /// `Platform::popup_menu` for the return-value contract.
    pub fn native_menu_supported(&self) -> bool {
        self.platform.native_menu_supported()
    }

    pub fn popup_menu(&self, items: &[orgpaper_platform::NativeMenuEntry]) -> Option<Option<i32>> {
        self.platform.popup_menu(items)
    }

    pub fn open_external(&self, path: &Path) -> Result<(), String> {
        self.platform.open_external(path)
    }

    pub fn open_url(&self, url: &str) -> Result<(), String> {
        self.platform.open_url(url)
    }

    pub fn reveal(&self, path: &Path) -> Result<(), String> {
        self.platform.reveal(path)
    }

    pub fn trash(&self, path: &Path) -> Result<(), String> {
        self.platform.trash(path)
    }
}
