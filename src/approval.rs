//! Approval of incoming connections.
//!
//! When another PC presses **Connect** (remote desktop) or **Connect** on **Use input**, the
//! sharing PC shows a short confirmation code and waits for the user there to approve the
//! connection when that code matches the one shown on the connecting PC. The host thread
//! registers the request in an [`ApprovalCenter`] and blocks until the app window answers it
//! (or the host stops). The app window polls the center, paints the prompt over its current
//! page and answers with the clicked button.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::secure::SecureConnection;

/// How often a waiting host thread looks at its stop flag while a prompt is open.
const POLL: Duration = Duration::from_millis(50);

/// Most incoming requests that can wait for the user at the same time. Extra requests are
/// rejected at once so a peer cannot grow the queue without bound.
pub const MAX_PENDING: usize = 8;

/// Waits briefly for the other PC to close the connection after an `ApprovalDenied` was sent.
///
/// Draining the incoming bytes lets the peer read the denial before the socket is dropped:
/// closing a socket that sent its last bytes while unread data sits in the receive buffer can
/// reset the connection, and the connecting PC would lose the denial, retry and ask again.
/// Reads until the peer closes or 500 ms have passed.
pub fn drain_after_denial(conn: &mut SecureConnection) {
    let deadline = Instant::now() + Duration::from_millis(500);
    while Instant::now() < deadline {
        match conn.poll_recv() {
            Ok(Some(_)) => {}
            Ok(None) => std::thread::sleep(Duration::from_millis(2)),
            Err(_) => break,
        }
    }
}

/// What kind of incoming connection waits for approval.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalKind {
    /// A remote desktop viewer (Connect).
    Viewer,
    /// A PC that wants to use this PC's mouse and keyboard (Use input).
    Desk,
}

impl ApprovalKind {
    /// Question shown in the approval prompt for a PC named `name`.
    pub fn question(self, name: &str) -> String {
        match self {
            ApprovalKind::Viewer => {
                format!("Allow \"{name}\" to view and control this PC?")
            }
            ApprovalKind::Desk => {
                format!("Allow \"{name}\" to use this PC's mouse and keyboard?")
            }
        }
    }
}

/// How an approval request ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalOutcome {
    /// The user on the sharing PC clicked Approve.
    Approved,
    /// The user on the sharing PC clicked Deny.
    Denied,
    /// The sharing task stopped while the prompt was still open.
    Stopped,
}

/// The request at the front of the queue, as the app window sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingApproval {
    /// Identifier passed back to [`ApprovalCenter::answer`].
    pub id: u64,
    /// What the other PC wants to do.
    pub kind: ApprovalKind,
    /// Computer name the other PC sent.
    pub name: String,
    /// Short code shown on both PCs.
    pub code: String,
}

struct Slot {
    decision: Mutex<Option<bool>>,
    cv: Condvar,
}

impl std::fmt::Debug for Slot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Slot").finish_non_exhaustive()
    }
}

struct Entry {
    info: PendingApproval,
    slot: Arc<Slot>,
}

impl std::fmt::Debug for Entry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Entry").field("info", &self.info).finish()
    }
}

#[derive(Debug, Default)]
struct CenterState {
    next_id: u64,
    queue: Vec<Entry>,
    version: u64,
}

/// Queue of incoming connections that wait for the user on this PC to approve or deny them.
#[derive(Debug, Default)]
pub struct ApprovalCenter {
    inner: Mutex<CenterState>,
}

impl ApprovalCenter {
    /// A new, empty center.
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks the user on this PC. Blocks until the app window answers (`Approved` or `Denied`)
    /// or `stop` is set (`Stopped`). Requests are answered in the order they arrive.
    pub fn ask(
        &self,
        kind: ApprovalKind,
        name: &str,
        code: &str,
        stop: &AtomicBool,
    ) -> ApprovalOutcome {
        let slot = Arc::new(Slot {
            decision: Mutex::new(None),
            cv: Condvar::new(),
        });
        let id = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.queue.len() >= MAX_PENDING {
                return ApprovalOutcome::Denied;
            }
            let id = inner.next_id;
            inner.next_id = inner.next_id.wrapping_add(1);
            inner.queue.push(Entry {
                info: PendingApproval {
                    id,
                    kind,
                    name: name.to_owned(),
                    code: code.to_owned(),
                },
                slot: Arc::clone(&slot),
            });
            inner.version = inner.version.wrapping_add(1);
            id
        };
        let outcome = loop {
            if stop.load(Ordering::Acquire) {
                break ApprovalOutcome::Stopped;
            }
            let decision = slot.decision.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(approve) = *decision {
                break if approve {
                    ApprovalOutcome::Approved
                } else {
                    ApprovalOutcome::Denied
                };
            }
            let _ = slot
                .cv
                .wait_timeout(decision, POLL)
                .unwrap_or_else(|e| e.into_inner());
        };
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let before = inner.queue.len();
        inner.queue.retain(|entry| entry.info.id != id);
        if inner.queue.len() != before {
            inner.version = inner.version.wrapping_add(1);
        }
        outcome
    }

    /// Version that changes whenever the waiting queue changes. The UI uses it to skip
    /// cloning the pending request while nothing changed.
    pub fn version(&self) -> u64 {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.version
    }

    /// The request the app window should show now: the oldest one that is still waiting.
    pub fn pending(&self) -> Option<PendingApproval> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.queue.first().map(|entry| entry.info.clone())
    }

    /// Answers the pending request with identifier `id`. Returns `false` when no such request
    /// is waiting (it was already answered or its host stopped).
    pub fn answer(&self, id: u64, approve: bool) -> bool {
        let entry = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let index = inner.queue.iter().position(|entry| entry.info.id == id);
            let entry = index.map(|index| inner.queue.remove(index));
            if entry.is_some() {
                inner.version = inner.version.wrapping_add(1);
            }
            entry
        };
        let Some(entry) = entry else {
            return false;
        };
        {
            let mut decision = entry
                .slot
                .decision
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *decision = Some(approve);
        }
        entry.slot.cv.notify_all();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    fn wait_for_pending(center: &ApprovalCenter) -> PendingApproval {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(pending) = center.pending() {
                return pending;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "no approval request arrived"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn approve_and_deny_reach_the_waiting_host() {
        let center = Arc::new(ApprovalCenter::new());
        let stop = Arc::new(AtomicBool::new(false));
        for approve in [true, false] {
            let host_center = Arc::clone(&center);
            let host_stop = Arc::clone(&stop);
            let handle = thread::spawn(move || {
                host_center.ask(ApprovalKind::Viewer, "AI-PC", "482 913", &host_stop)
            });
            let pending = wait_for_pending(&center);
            assert_eq!(pending.kind, ApprovalKind::Viewer);
            assert_eq!(pending.name, "AI-PC");
            assert_eq!(pending.code, "482 913");
            assert!(center.answer(pending.id, approve));
            let outcome = handle.join().expect("ask thread");
            assert_eq!(
                outcome,
                if approve {
                    ApprovalOutcome::Approved
                } else {
                    ApprovalOutcome::Denied
                }
            );
            assert_eq!(center.pending(), None);
        }
        // A second answer for the same request changes nothing.
        assert!(!center.answer(0, true));
    }

    #[test]
    fn stopping_the_host_withdraws_the_request() {
        let center = Arc::new(ApprovalCenter::new());
        let stop = Arc::new(AtomicBool::new(false));
        let host_center = Arc::clone(&center);
        let host_stop = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            host_center.ask(ApprovalKind::Desk, "Stue-PC", "111 222", &host_stop)
        });
        let _pending = wait_for_pending(&center);
        stop.store(true, Ordering::Release);
        let outcome = handle.join().expect("ask thread");
        assert_eq!(outcome, ApprovalOutcome::Stopped);
        assert_eq!(center.pending(), None);
    }

    #[test]
    fn requests_are_shown_in_arrival_order() {
        let center = Arc::new(ApprovalCenter::new());
        let stop = Arc::new(AtomicBool::new(false));
        let mut handles = Vec::new();
        let host_center = Arc::clone(&center);
        let host_stop = Arc::clone(&stop);
        handles.push(thread::spawn(move || {
            host_center.ask(ApprovalKind::Viewer, "First-PC", "100 200", &host_stop)
        }));
        // Wait until the first request is queued before starting the second, so the arrival
        // order is the same on every run.
        let first = wait_for_pending(&center);
        assert_eq!(first.name, "First-PC");
        let host_center = Arc::clone(&center);
        let host_stop = Arc::clone(&stop);
        handles.push(thread::spawn(move || {
            host_center.ask(ApprovalKind::Desk, "Second-PC", "300 400", &host_stop)
        }));
        // Wait until both requests are registered.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while center.inner.lock().unwrap().queue.len() < 2 {
            assert!(
                std::time::Instant::now() < deadline,
                "second request missing"
            );
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(center.pending().expect("first").name, "First-PC");
        assert!(center.answer(first.id, true));
        let second = wait_for_pending(&center);
        assert_eq!(second.kind, ApprovalKind::Desk);
        assert_eq!(second.name, "Second-PC");
        assert!(center.answer(second.id, false));
        let outcomes: Vec<ApprovalOutcome> = handles
            .into_iter()
            .map(|handle| handle.join().expect("ask thread"))
            .collect();
        assert!(outcomes.contains(&ApprovalOutcome::Approved));
        assert!(outcomes.contains(&ApprovalOutcome::Denied));
        assert_eq!(center.pending(), None);
    }

    #[test]
    fn full_queue_rejects_excess_requests_and_version_changes_with_the_queue() {
        let center = Arc::new(ApprovalCenter::new());
        let stop = Arc::new(AtomicBool::new(false));
        let start_version = center.version();
        let mut handles = Vec::new();
        for n in 0..MAX_PENDING {
            let host_center = Arc::clone(&center);
            let host_stop = Arc::clone(&stop);
            let name = format!("PC-{n}");
            let ask_name = name.clone();
            handles.push((
                name,
                thread::spawn(move || {
                    host_center.ask(ApprovalKind::Viewer, &ask_name, "100 200", &host_stop)
                }),
            ));
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let len = center.inner.lock().unwrap().queue.len();
            if len == MAX_PENDING {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "queue did not fill");
            thread::sleep(Duration::from_millis(5));
        }
        assert_ne!(center.version(), start_version);
        let full_version = center.version();
        assert_eq!(
            center.ask(ApprovalKind::Desk, "Extra-PC", "300 400", &stop),
            ApprovalOutcome::Denied
        );
        assert_eq!(
            center.version(),
            full_version,
            "rejected request must not change the queue"
        );
        let first = center.pending().expect("first pending");
        assert!(center.answer(first.id, false));
        assert_ne!(center.version(), full_version);
        let mut answered = None;
        let mut waiting = Vec::new();
        for (name, handle) in handles {
            if name == first.name {
                answered = Some(handle);
            } else {
                waiting.push(handle);
            }
        }
        assert_eq!(
            answered
                .expect("answered thread")
                .join()
                .expect("ask thread"),
            ApprovalOutcome::Denied
        );
        stop.store(true, Ordering::Release);
        for handle in waiting {
            handle.join().expect("ask thread");
        }
        assert_eq!(center.pending(), None);
    }

    #[test]
    fn questions_name_the_pc_and_the_request() {
        assert!(
            ApprovalKind::Viewer
                .question("AI-PC")
                .contains("\"AI-PC\" to view and control this PC")
        );
        assert!(
            ApprovalKind::Desk
                .question("Stue-PC")
                .contains("\"Stue-PC\" to use this PC's mouse and keyboard")
        );
    }
}
