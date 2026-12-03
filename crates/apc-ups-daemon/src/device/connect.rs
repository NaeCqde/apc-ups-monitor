//! Connect / reconnect, device loss and shutdown lifecycle.



use super::*;

/// One field as a short string for the daemon log.
fn field(snap: &Snapshot, name: &str) -> String {
    match snap.get(name) {
        Some(f) => match &f.text {
            Some(t) => t.clone(),
            None if f.unit.is_empty() => f.raw.to_string(),
            // The unit is added by the caller, so it appears once and where we want it.
            None => f.value.to_string(),
        },
        None => "?".into(),
    }
}

/// The numbers that matter, on one line, for the moment communication is lost.
fn brief(snap: &Snapshot) -> String {
    format!(
        "in={}V ac={} load={}% batt={}V/{}% runtime={}s discharge={} overload={} replace={}",
        field(snap, "input.voltage"),
        field(snap, "status.ac_present"),
        field(snap, "ups.load_pct"),
        field(snap, "battery.voltage"),
        field(snap, "battery.charge_pct"),
        field(snap, "battery.runtime"),
        field(snap, "status.discharging"),
        field(snap, "status.overload"),
        field(snap, "status.need_replacement"),
    )
}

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
        let at = Local::now();
        let snap = match ups.snapshot() {
            Ok(s) => s,
            Err(e) => {
                log_warn(&format!("UPS opened but not readable: {e}"));
                return;
            }
        };
        match self.lost_at.take() {
            Some(t) => log(&format!(
                "UPS connected after {:.2}s without communication ({})",
                t.elapsed().as_secs_f64(),
                brief(&snap)
            )),
            None => log(&format!("UPS connected ({})", brief(&snap))),
        };
        self.w.shared.connected.store(true, Ordering::Relaxed);
        self.det.reset();
        self.det.diff(&snap); // baseline
        self.last_input.clear();
        self.ups = Some(ups);
        self.last_ok = Some(Instant::now());
        let name = if std::mem::take(&mut self.first_connect) { "daemon_start" } else { "device_reconnected" };
        let rows = self.lifecycle();
        self.record_event(at, Event { name: name.into(), old: String::new(), new: String::new() }, Some(&snap), rows);
        self.last = Some(snap);
        let now = Instant::now();
        self.next_interval = now + Duration::from_secs_f64(self.rc().interval_s);
        self.next_poll = now;
    }

    pub(super) fn lost(&mut self, why: &Error) {
        let now = Instant::now();
        let at = Local::now();
        let quiet = self.last_ok.map(|t| now.saturating_duration_since(t)).unwrap_or_default();
        let state = self.last.as_ref().map(brief).unwrap_or_else(|| "no snapshot yet".into());
        log_warn(&format!(
            "UPS lost {:.2}s after the last reading: {why}; last state {state}; retrying every {} s",
            quiet.as_secs_f64(),
            self.w.cfg.daemon.reconnect_s
        ));
        self.ups = None;
        self.lost_at = Some(now);
        self.w.shared.connected.store(false, Ordering::Relaxed);
        self.next_retry = Instant::now() + self.w.cfg.daemon.reconnect();
        let rows = self.lifecycle();
        let snap = self.last.clone();
        self.record_event(at, Event { name: "device_disconnected".into(), old: String::new(), new: String::new() }, snap.as_ref(), rows);
        // `record_event` above stamped the last state it reported as `event:device_disconnected`.
        // No extra row: the same state under a second trigger would only duplicate the format.
        // Sync it now - this is the row a post-mortem needs most.
        if rows {
            self.flush_records();
        }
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
        let at = Local::now();
        if let Some(ups) = self.ups.as_mut() {
            if let Ok(s) = ups.snapshot() {
                self.last = Some(s);
            }
        }
        if self.lifecycle() {
            let snap = self.last.clone();
            self.record_event(at, Event { name: "daemon_stop".into(), old: String::new(), new: String::new() }, snap.as_ref(), true);
        }
        log("device thread stopped");
    }
}
