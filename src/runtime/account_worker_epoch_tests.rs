use super::{RUNTIME_EVENT_QUEUE_CAPACITY, scoped_worker_sender, unwrap_current_worker_event};
use crate::worker::{RuntimeEvent, WorkerEvent, WorkerEventKind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc::sync_channel};
use std::time::Duration;

#[test]
fn event_queue_memory_is_bounded() {
    // Two channels reserve slots for every enum variant, including events
    // that are normally rare. Don't let a new large inline variant bloat
    // every empty event queue again.
    let reserved = 2 * RUNTIME_EVENT_QUEUE_CAPACITY * std::mem::size_of::<RuntimeEvent>();
    assert!(
        reserved <= 768 * 1024,
        "runtime event queues reserve {reserved} bytes"
    );
}

#[test]
fn queued_old_account_results_cannot_update_reused_account_index() {
    let (tx, rx) = sync_channel(8);
    let epoch = Arc::new(AtomicU64::new(0));
    let old = scoped_worker_sender(tx.clone(), Arc::clone(&epoch), 0);
    old.send(RuntimeEvent::Worker(WorkerEvent {
        account: 0,
        request_id: 1,
        kind: WorkerEventKind::Stopped,
    }))
    .unwrap();
    let queued_old = rx.recv_timeout(Duration::from_secs(1)).unwrap();
    // Same index now points at a different account.
    epoch.store(1, Ordering::Release);
    assert!(unwrap_current_worker_event(queued_old, 1).is_none());
    old.send(RuntimeEvent::Worker(WorkerEvent {
        account: 0,
        request_id: 2,
        kind: WorkerEventKind::Stopped,
    }))
    .unwrap();
    let current = scoped_worker_sender(tx, Arc::clone(&epoch), 1);
    current
        .send(RuntimeEvent::Worker(WorkerEvent {
            account: 0,
            request_id: 3,
            kind: WorkerEventKind::Stopped,
        }))
        .unwrap();
    let received = rx.recv_timeout(Duration::from_secs(1)).unwrap();
    let Some(RuntimeEvent::Worker(event)) = unwrap_current_worker_event(received, 1) else {
        panic!("new-epoch worker event should be delivered");
    };
    assert_eq!(event.request_id, 3);
}
