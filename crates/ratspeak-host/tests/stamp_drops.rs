//! Others' unstamped traffic reaches Activity as one summary per interval,
//! however much of it there is.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ratspeak_runtime::activity::producer::{self, StampDrops, StampTransition};
use ratspeak_runtime::activity::{ActivityRecordOutcome, ActivityRecorder};
use ratspeak_runtime::stamp_activity::{DROP_SUMMARY_INTERVAL, summarize_drops};

#[tokio::test]
async fn a_flood_of_unstamped_path_requests_is_one_summary_entry() {
    let recorder = Arc::new(ActivityRecorder::new());
    recorder.start().await.unwrap();
    let first = recorder.status().latest();
    tokio::time::pause();

    // 100 000 unstamped path requests arrive within one interval.
    let arrived = Arc::new(AtomicU64::new(0));
    let flood = arrived.clone();
    tokio::spawn(async move {
        for _ in 0..1_000 {
            flood.fetch_add(100, Ordering::Relaxed);
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    });
    let summaries: Arc<Mutex<Vec<StampDrops>>> = Arc::default();
    let seen = summaries.clone();
    let recording = recorder.clone();
    let reading = arrived.clone();
    let summarize = summarize_drops(
        move || {
            let now = reading.load(Ordering::Relaxed);
            async move { Some([0, 0, now, 0, 0]) }
        },
        move |drops| {
            seen.lock().unwrap().push(drops);
            let outcome = recording
                .record_event(|| Ok(producer::stamp_activity(StampTransition::Drops(drops))));
            assert_eq!(outcome, ActivityRecordOutcome::Accepted);
        },
    );
    let _ = tokio::time::timeout(
        DROP_SUMMARY_INTERVAL * 2 - Duration::from_secs(1),
        summarize,
    )
    .await;

    let summaries = summaries.lock().unwrap().clone();
    assert_eq!(summaries.len(), 1, "one entry for the whole flood");
    assert_eq!(summaries[0].path_requests_no_stamp, 100_000);
    assert_eq!(summaries[0].span, DROP_SUMMARY_INTERVAL);

    // The log grew by that one entry, not one per packet.
    for _ in 0..200 {
        if recorder.status().latest() != first {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let grew = recorder.status().latest().unwrap_or(0) - first.unwrap_or(0);
    assert_eq!(grew, 1, "{first:?} -> {:?}", recorder.status().latest());
}

#[tokio::test(start_paused = true)]
async fn a_quiet_interval_records_nothing() {
    let summaries = Arc::new(Mutex::new(0));
    let seen = summaries.clone();
    let summarize = summarize_drops(
        || async { Some([3, 0, 0, 0, 0]) },
        move |_| *seen.lock().unwrap() += 1,
    );
    let _ = tokio::time::timeout(DROP_SUMMARY_INTERVAL * 3, summarize).await;
    assert_eq!(*summaries.lock().unwrap(), 0);
}
