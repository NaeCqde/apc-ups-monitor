//! Status polling, event detection glue and recording of rows.



use super::*;

impl State {
    pub(super) fn has_event_subscribers(&self) -> bool {
        self.w.shared.event_subs.load(Ordering::Relaxed) > 0
    }

    pub(super) fn has_snapshot_subscribers(&self) -> bool {
        self.w.shared.snapshot_subs.load(Ordering::Relaxed) > 0
    }

    pub(super) fn emit_event(&self, ev: &Event) {
        if self.has_event_subscribers() {
            let ts = record::iso(Local::now());
            let v = json!({"ts": ts, "name": ev.name, "old": ev.old, "new": ev.new});
            let _ = self.w.shared.bus.send(Message::Event(v));
        }
    }

    pub(super) fn write_row(&mut self, trigger: &str, snap: &Snapshot) {
        if let Err(e) = self.writer.write(Local::now(), trigger, snap) {
            log_warn(&format!("record write failed: {e}"));
        }
    }

    pub(super) fn write_event_log(&mut self, ev: &Event) {
        if let Err(e) = self.events.append(Local::now(), &ev.name, &ev.old, &ev.new) {
            log_warn(&format!("event log write failed: {e}"));
        }
    }

    /// Record a lifecycle or detected event with the given snapshot.
    pub(super) fn record_event(&mut self, ev: Event, snap: Option<&Snapshot>, rows: bool) {
        self.emit_event(&ev);
        if rows {
            self.write_event_log(&ev);
            if let Some(s) = snap {
                self.write_row(&format!("event:{}", ev.name), s);
            }
        }
    }

    pub(super) fn poll_events(&mut self) {
        let Some(ups) = self.ups.as_mut() else { return };
        let res = ups.snapshot_where(|n| is_watched(&n.name));
        let Ok(part) = self.check(res) else { return };
        let events = self.det.diff(&part);
        if events.is_empty() {
            return;
        }
        let Some(ups) = self.ups.as_mut() else { return };
        let res = ups.snapshot();
        let Ok(full) = self.check(res) else { return };
        let rows = self.rc().mode.records_events();
        for ev in events {
            log(&format!("event {} {} -> {}", ev.name, ev.old, ev.new));
            self.record_event(ev, Some(&full), rows);
        }
        self.last = Some(full);
    }

    pub(super) fn interval_snapshot(&mut self) {
        let Some(ups) = self.ups.as_mut() else { return };
        let res = ups.snapshot();
        let Ok(snap) = self.check(res) else { return };
        if self.rc().mode.records_interval() {
            self.write_row("interval", &snap);
        }
        if let Ok(v) = serde_json::to_value(&snap) {
            if self.has_snapshot_subscribers() {
                let _ = self.w.shared.bus.send(Message::Snapshot(v));
            }
        }
        self.last = Some(snap);
    }
}
