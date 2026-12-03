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
        // Never blocks: the async writer does the file I/O.
        self.w.shared.record.row(Local::now(), trigger, snap);
    }

    pub(super) fn write_event_log(&mut self, ev: &Event) {
        self.w.shared.record.event(Local::now(), &ev.name, &ev.old, &ev.new);
    }

    /// Ask the writer to persist everything buffered (rare commands: set, self_test, config change).
    pub(super) fn flush_records(&self) {
        match self.w.shared.record.flush().blocking_recv() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => log_warn(&format!("record flush failed: {e}")),
            Err(_) => log_warn("record flush: writer is gone"),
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
