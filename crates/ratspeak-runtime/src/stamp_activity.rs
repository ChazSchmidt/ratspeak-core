//! Stamp work in Activity, stamp drops as a five-minute summary, and which
//! outbound messages a stamp is being made for (`lxmf_delivery_progress`).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use lxmf_core::stamp_events::{LxmfStampEvent, StampWork as LxmfWork};
use ratspeak_api::events;
use ratspeak_api::messaging::{DeliveryProgress, MessageStamping};
use rns_runtime::reticulum::ReticulumHandle;
use rns_runtime::stamp_events::StampEvent;
use rns_transport::messages::{TrafficTotalsRpcEntry, TransportQuery, TransportQueryResponse};
use tokio::sync::broadcast::error::RecvError;

use crate::activity::producer::{
    self, DestinationHash, MessageId, StampDrops, StampStep, StampSubject, StampTransition,
    StampWork,
};
use crate::state::AppState;

/// Drops caused by others are summarized at most this often.
pub const DROP_SUMMARY_INTERVAL: Duration = Duration::from_secs(300);
/// How often a message's stamping is checked again while one is shown.
const STAMPING_RECHECK: Duration = Duration::from_secs(1);
/// Destination stamps whose target is remembered until they end.
const MAX_PENDING_TARGETS: usize = 64;

/// Announces, path requests and link requests dropped for a missing or low stamp.
pub type DropCounts = [u64; 5];

fn drop_counts(totals: &TrafficTotalsRpcEntry) -> DropCounts {
    [
        totals.announces_dropped_no_stamp,
        totals.announces_dropped_low_stamp,
        totals.path_requests_dropped_no_stamp,
        totals.path_requests_dropped_low_stamp,
        totals.link_requests_refused_low_stamp,
    ]
}

/// The drops since the last reading. A counter that went back belongs to a
/// new transport and counts from zero.
#[derive(Default)]
pub struct DropCounter {
    last: Option<DropCounts>,
}

impl DropCounter {
    pub fn take(&mut self, now: DropCounts, span: Duration) -> StampDrops {
        let last = self.last.replace(now).unwrap_or(now);
        let delta = |i: usize| {
            if now[i] >= last[i] {
                now[i] - last[i]
            } else {
                now[i]
            }
        };
        StampDrops {
            announces_no_stamp: delta(0),
            announces_low_stamp: delta(1),
            path_requests_no_stamp: delta(2),
            path_requests_low_stamp: delta(3),
            link_requests_low_stamp: delta(4),
            span,
        }
    }
}

/// Reads the counters every [`DROP_SUMMARY_INTERVAL`] and hands over a
/// non-empty summary; the first reading is the baseline. However fast others
/// send, this is one entry per interval at most.
pub async fn summarize_drops<R, F>(mut read: R, mut summary: impl FnMut(StampDrops))
where
    R: FnMut() -> F,
    F: Future<Output = Option<DropCounts>>,
{
    let mut counter = DropCounter::default();
    if let Some(now) = read().await {
        counter.take(now, DROP_SUMMARY_INTERVAL);
    }
    let mut interval = tokio::time::interval_at(
        tokio::time::Instant::now() + DROP_SUMMARY_INTERVAL,
        DROP_SUMMARY_INTERVAL,
    );
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        interval.tick().await;
        if let Some(now) = read().await {
            let drops = counter.take(now, DROP_SUMMARY_INTERVAL);
            if !drops.is_empty() {
                summary(drops);
            }
        }
    }
}

async fn read_drop_counts(handle: &ReticulumHandle) -> Option<DropCounts> {
    match handle
        .query_control_result(TransportQuery::GetTrafficTotals)
        .await
    {
        Ok(TransportQueryResponse::TrafficTotals(totals)) => Some(drop_counts(&totals)),
        _ => None,
    }
}

fn record(state: &AppState, transition: StampTransition) {
    crate::record_activity_if_current(state, state.activity_request_fence(), || {
        Ok(producer::stamp_activity(transition))
    });
}

/// Stamp work and its effect on outbound messages, for one network session.
#[derive(Default)]
struct Stamping {
    /// Message stamps LXMF is making.
    direct_messages: HashSet<[u8; 32]>,
    /// Destinations a link stamp is being made for.
    link_destinations: HashSet<[u8; 16]>,
    /// Each destination stamp's target, from its start.
    targets: HashMap<[u8; 16], f64>,
    /// What the messages were last told.
    shown: HashMap<[u8; 32], MessageStamping>,
}

impl Stamping {
    fn subject(state: &AppState, destination: [u8; 16]) -> StampSubject {
        let own = state.lxmf.lock().ok().and_then(|lxmf| {
            lxmf.as_ref()
                .map(|mgr| (mgr.lxmf_dest_hash, mgr.propagation_dest_hash))
        });
        match own {
            Some((lxmf, _)) if lxmf == destination => StampSubject::LxmfAddress,
            Some((_, inbox)) if inbox == destination => StampSubject::OfflineInbox,
            _ => StampSubject::Other(DestinationHash::new(destination)),
        }
    }

    fn on_lxmf(&mut self, state: &AppState, event: LxmfStampEvent) {
        let (step, cost, elapsed) = match event {
            LxmfStampEvent::Started { cost, .. } => (StampStep::Started, cost, None),
            LxmfStampEvent::Finished { cost, elapsed, .. } => {
                (StampStep::Finished, cost, Some(elapsed))
            }
            LxmfStampEvent::Cancelled { cost, elapsed, .. } => {
                (StampStep::Cancelled, cost, Some(elapsed))
            }
            LxmfStampEvent::TimedOut { cost, elapsed, .. } => {
                (StampStep::TimedOut, cost, Some(elapsed))
            }
            LxmfStampEvent::Failed { cost, elapsed, .. } => {
                (StampStep::Failed, cost, Some(elapsed))
            }
            _ => return,
        };
        let work = match event.work() {
            LxmfWork::Message { message_id } => {
                if step == StampStep::Started {
                    self.direct_messages.insert(message_id);
                } else {
                    self.direct_messages.remove(&message_id);
                }
                StampWork::Message(MessageId::new(message_id))
            }
            LxmfWork::Propagation { .. } => StampWork::Propagation,
            LxmfWork::Peering { peer } => StampWork::Peering(DestinationHash::new(peer)),
            _ => return,
        };
        record(
            state,
            StampTransition::Lxmf {
                work,
                step,
                cost,
                elapsed,
            },
        );
    }

    fn on_rns(&mut self, state: &AppState, event: StampEvent) {
        let transition = match event {
            StampEvent::DestinationStampStarted {
                destination_hash,
                target,
            } => {
                if self.targets.len() < MAX_PENDING_TARGETS {
                    self.targets.insert(destination_hash, target);
                }
                StampTransition::Announce {
                    subject: Self::subject(state, destination_hash),
                    step: StampStep::Started,
                    cost: Some(target),
                    elapsed: None,
                }
            }
            StampEvent::DestinationStampFinished {
                destination_hash,
                elapsed,
                ..
            } => self.announce_end(state, destination_hash, StampStep::Finished, elapsed),
            StampEvent::DestinationStampCancelled {
                destination_hash,
                elapsed,
            } => self.announce_end(state, destination_hash, StampStep::Cancelled, elapsed),
            StampEvent::DestinationStampFailed {
                destination_hash,
                elapsed,
            } => self.announce_end(state, destination_hash, StampStep::Failed, elapsed),
            // A path response waiting on the same stamp says nothing more.
            StampEvent::AnnounceHeld {
                destination_hash,
                path_response: false,
            } => StampTransition::AnnounceHeld {
                subject: Self::subject(state, destination_hash),
            },
            StampEvent::AnnounceReleased {
                destination_hash,
                path_response: false,
            } => StampTransition::AnnounceReleased {
                subject: Self::subject(state, destination_hash),
            },
            StampEvent::LinkRequestStampStarted {
                destination_hash,
                cost,
                announced,
            } => {
                self.link_destinations.insert(destination_hash);
                StampTransition::Link {
                    destination: DestinationHash::new(destination_hash),
                    step: StampStep::Started,
                    cost,
                    announced,
                    elapsed: None,
                }
            }
            StampEvent::LinkRequestStampFinished {
                destination_hash,
                cost,
                elapsed,
            } => self.link_end(destination_hash, StampStep::Finished, cost, elapsed),
            StampEvent::LinkRequestStampCancelled {
                destination_hash,
                cost,
                elapsed,
            } => self.link_end(destination_hash, StampStep::Cancelled, cost, elapsed),
            StampEvent::LinkRequestStampTimedOut {
                destination_hash,
                cost,
                elapsed,
            } => self.link_end(destination_hash, StampStep::TimedOut, cost, elapsed),
            StampEvent::LinkRequestStampFailed {
                destination_hash,
                cost,
                elapsed,
            } => self.link_end(destination_hash, StampStep::Failed, cost, elapsed),
            StampEvent::PathRequestStampGenerated { elapsed, .. } => {
                StampTransition::PathRequestGenerated { elapsed }
            }
            StampEvent::PathRequestStampTimedOut { elapsed, .. } => {
                StampTransition::PathRequestTimedOut { elapsed }
            }
            _ => return,
        };
        record(state, transition);
    }

    fn announce_end(
        &mut self,
        state: &AppState,
        destination: [u8; 16],
        step: StampStep,
        elapsed: Duration,
    ) -> StampTransition {
        StampTransition::Announce {
            subject: Self::subject(state, destination),
            step,
            cost: self.targets.remove(&destination),
            elapsed: Some(elapsed),
        }
    }

    fn link_end(
        &mut self,
        destination: [u8; 16],
        step: StampStep,
        cost: f64,
        elapsed: Duration,
    ) -> StampTransition {
        self.link_destinations.remove(&destination);
        StampTransition::Link {
            destination: DestinationHash::new(destination),
            step,
            cost,
            announced: true,
            elapsed: Some(elapsed),
        }
    }

    /// Tells each message whose stamping changed.
    fn publish(&mut self, state: &AppState) {
        let now = state
            .lxmf
            .lock()
            .ok()
            .and_then(|lxmf| {
                lxmf.as_ref().map(|mgr| {
                    mgr.stamping_messages(&self.direct_messages, &self.link_destinations)
                })
            })
            .unwrap_or_default();
        let ended: Vec<_> = self
            .shown
            .keys()
            .filter(|id| !now.contains_key(*id))
            .copied()
            .collect();
        for id in ended {
            self.shown.remove(&id);
            emit_stamping(state, id, None, None);
        }
        for (id, (kind, destination)) in now {
            if self.shown.insert(id, kind) != Some(kind) {
                emit_stamping(state, id, Some(kind), destination);
            }
        }
    }

    fn clear(&mut self, state: &AppState) {
        for (id, _) in std::mem::take(&mut self.shown) {
            emit_stamping(state, id, None, None);
        }
    }
}

fn emit_stamping(
    state: &AppState,
    id: [u8; 32],
    stamping: Option<MessageStamping>,
    destination: Option<[u8; 16]>,
) {
    let msg_id = hex::encode(id);
    let client_msg_id = state
        .msg_id_map
        .lock()
        .ok()
        .and_then(|map| map.get(&msg_id).cloned());
    state.emit::<events::LxmfDeliveryProgress>(&DeliveryProgress {
        step: "sending".into(),
        msg_id,
        client_msg_id,
        method: match stamping {
            Some(MessageStamping::Propagation) => "propagated".into(),
            _ => String::new(),
        },
        progress: None,
        link_id: None,
        dest_hash: destination.map(hex::encode).unwrap_or_default(),
        attempts: 0,
        representation: String::new(),
        queued_deliveries: 0,
        in_flight_deliveries: 0,
        reason: None,
        stamping,
    });
}

/// Records the discoverable servers Reticulum won't list this start, once each.
pub fn record_discovery_held(state: &AppState, config_dir: &std::path::Path) {
    let Some(content) = crate::rns_config::read_config(config_dir) else {
        return;
    };
    for (name, kind) in crate::rns_config::discovery_held_interface_types(&content, false) {
        let class = match kind.as_str() {
            "TCPServerInterface" => producer::InterfaceClass::TcpServer,
            "BackboneInterface" => producer::InterfaceClass::BackboneServer,
            "TCPClientInterface" => producer::InterfaceClass::TcpClient,
            "RNodeInterface" | "RNodeMultiInterface" => producer::InterfaceClass::RNode,
            "AutoInterface" => producer::InterfaceClass::Auto,
            _ => producer::InterfaceClass::Unknown,
        };
        crate::record_activity_if_current(state, state.activity_request_fence(), || {
            Ok(producer::interface_discovery_held(
                producer::ConnectionName::new(name)?,
                class,
            ))
        });
    }
}

/// Runs until `shutdown`: stamp events into Activity and message stamping,
/// and the drop summary.
pub async fn run(
    state: Arc<AppState>,
    handle: ReticulumHandle,
    shutdown: rns_runtime::lifecycle::ShutdownSignal,
) {
    if shutdown.is_triggered() {
        return;
    }
    let mut rns_events = handle.subscribe_stamp_events();
    let mut lxmf_events = lxmf_core::stamp_events::subscribe();
    let mut stamping = Stamping::default();
    let summary_state = state.clone();
    let drops = summarize_drops(
        || read_drop_counts(&handle),
        move |drops| record(&summary_state, StampTransition::Drops(drops)),
    );
    tokio::pin!(drops);
    let mut recheck = tokio::time::interval(STAMPING_RECHECK);
    recheck.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _ = shutdown.wait() => break,
            event = rns_events.recv() => match event {
                Ok(event) => stamping.on_rns(&state, event),
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            },
            event = lxmf_events.recv() => match event {
                Ok(event) => stamping.on_lxmf(&state, event),
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            },
            _ = recheck.tick(), if !stamping.shown.is_empty() => {}
            () = &mut drops => {}
        }
        stamping.publish(&state);
    }
    stamping.clear(&state);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_are_counted_since_the_last_reading() {
        let mut counter = DropCounter::default();
        assert!(
            counter
                .take([5, 0, 9, 0, 2], DROP_SUMMARY_INTERVAL)
                .is_empty()
        );
        let drops = counter.take([7, 1, 9, 0, 3], DROP_SUMMARY_INTERVAL);
        assert_eq!(
            (
                drops.announces_no_stamp,
                drops.announces_low_stamp,
                drops.path_requests_no_stamp,
                drops.link_requests_low_stamp
            ),
            (2, 1, 0, 1)
        );
        // A restarted transport counts from zero.
        assert_eq!(
            counter
                .take([1, 1, 4, 0, 3], DROP_SUMMARY_INTERVAL)
                .path_requests_no_stamp,
            4
        );
    }
}
