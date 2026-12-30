//! Contact of the identities with their controller, from the `controller`
//! events. The status does not report it: an identity without a controller
//! stays active and keeps its services.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::model::{Event, TunnelStatus};

/// Shorter losses are not shown. The daemon also reports one while it switches
/// an identity off.
const GRACE: Duration = Duration::from_secs(10);

/// Identities without contact, and since when.
#[derive(Default)]
pub struct Contact(Mutex<HashMap<String, Instant>>);

impl Contact {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Instant>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Note a `controller` event. The daemon gives no reason for a loss.
    pub fn follow(&self, event: &Event, now: Instant) {
        let (true, Some(id)) = (event.op == "controller", event.identity_id()) else {
            return;
        };
        match event.action.as_deref() {
            Some("connected") => {
                self.lock().remove(id);
            }
            Some("disconnected") => {
                self.lock().entry(id.to_owned()).or_insert(now);
            }
            _ => {}
        }
    }

    /// Forget identities that are switched off: they start over later.
    pub fn forget_inactive(&self, status: &TunnelStatus) {
        self.lock()
            .retain(|id, _| status.active_identity(id).is_ok());
    }

    /// Forget everything. The daemon does not repeat the state to a new
    /// connection.
    pub fn forget_all(&self) {
        self.lock().clear();
    }

    /// Return true when the controller of `identifier` is out of reach for
    /// longer than [`GRACE`].
    pub fn is_lost(&self, identifier: &str, now: Instant) -> bool {
        self.lock()
            .get(identifier)
            .is_some_and(|since| now.saturating_duration_since(*since) > GRACE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "/ids/a.json";

    fn controller(action: &str) -> Event {
        serde_json::from_value(serde_json::json!({
            "Op": "controller", "Action": action, "Identifier": ID, "Fingerprint": "abc"
        }))
        .unwrap()
    }

    fn status(active: bool) -> TunnelStatus {
        serde_json::from_value(serde_json::json!({
            "Identities": [{"Identifier": ID, "Active": active}]
        }))
        .unwrap()
    }

    #[test]
    fn a_loss_counts_after_the_grace_time_and_until_the_contact_is_back() {
        let contact = Contact::default();
        let t0 = Instant::now();
        let later = t0 + GRACE + Duration::from_secs(1);
        contact.follow(&controller("disconnected"), t0);
        assert!(!contact.is_lost(ID, t0 + GRACE));
        assert!(contact.is_lost(ID, later));
        assert!(!contact.is_lost("/ids/b.json", later));
        // A second report does not start the time again.
        contact.follow(&controller("disconnected"), later);
        assert!(contact.is_lost(ID, later));
        contact.follow(&controller("connected"), later);
        assert!(!contact.is_lost(ID, later + GRACE * 2));
    }

    #[test]
    fn switching_off_and_a_new_connection_start_over() {
        let t0 = Instant::now();
        let later = t0 + GRACE * 2;
        let contact = Contact::default();
        contact.follow(&controller("disconnected"), t0);
        contact.forget_inactive(&status(true));
        assert!(contact.is_lost(ID, later));
        contact.forget_inactive(&status(false));
        assert!(!contact.is_lost(ID, later));
        contact.follow(&controller("disconnected"), t0);
        contact.forget_all();
        assert!(!contact.is_lost(ID, later));
    }

    #[test]
    fn events_of_routers_do_not_count() {
        let contact = Contact::default();
        let t0 = Instant::now();
        let mut event = controller("disconnected");
        event.op = "router".into();
        contact.follow(&event, t0);
        assert!(!contact.is_lost(ID, t0 + GRACE * 2));
    }
}
