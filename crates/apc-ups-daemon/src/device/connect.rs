//! Connect / reconnect, device loss and shutdown lifecycle.



use super::*;

impl State {
    pub(super) fn lifecycle(&self) -> bool {
        self.rc().mode != Mode::Off
    }

    pub(super) fn try_connect(&mut self) {
        let mut ups = match (self.w.factory)() {
            Ok(u) => u,
            Err(Error::NoDevice) => return,
            Err(e) => {
                log_warn(&format!("cannot open UPS: {e}"));
                return;
            }
        };
        let snap = match ups.snapshot() {
            Ok(s) => s,
            Err(e) => {
                log_warn(&format!("UPS opened but not readable: {e}"));
                return;
            }
        };
        log("UPS connected");
        self.w.shared.connected.store(true, Ordering::Relaxed);
        self.det.reset();
        self.det.diff(&snap); // baseline
        self.last_input.clear();
        self.ups = Some(ups);
        let name = if std::mem::take(&mut self.first_connect) { "daemon_start" } else { "device_reconnected" };
        let rows = self.lifecycle();
        self.record_event(Event { name: name.into(), old: String::new(), new: String::new() }, Some(&snap), rows);
        self.last = Some(snap);
        let now = Instant::now();
        self.next_interval = now + Duration::from_secs_f64(self.rc().interval_s);
        self.next_poll = now;
    }

    pub(super) fn lost(&mut self, why: &Error) {
        log_warn(&format!("UPS lost: {why}; retrying every {} s", self.w.cfg.daemon.reconnect_s));
        self.ups = None;
        self.w.shared.connected.store(false, Ordering::Relaxed);
        self.next_retry = Instant::now() + self.w.cfg.daemon.reconnect();
        let rows = self.lifecycle();
        let snap = self.last.clone();
        self.record_event(Event { name: "device_disconnected".into(), old: String::new(), new: String::new() }, snap.as_ref(), rows);
    }

    pub(super) fn check<T>(&mut self, r: apc_ups::Result<T>) -> Result<T, ApiError> {
        match r {
            Ok(v) => Ok(v),
            Err(e) => {
                if matches!(e, Error::Disconnected(_)) {
                    self.lost(&e);
                }
                Err(ApiError::from(&e))
            }
        }
    }

    pub(super) fn finish(&mut self) {
        if let Some(ups) = self.ups.as_mut() {
            if let Ok(s) = ups.snapshot() {
                self.last = Some(s);
            }
        }
        if self.lifecycle() {
            let snap = self.last.clone();
            self.record_event(Event { name: "daemon_stop".into(), old: String::new(), new: String::new() }, snap.as_ref(), true);
        }
        log("device thread stopped");
    }
}
