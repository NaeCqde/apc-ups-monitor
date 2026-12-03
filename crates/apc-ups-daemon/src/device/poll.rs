//! Status polling, event detection glue and recording of rows.
//!
//! Every row carries the wall clock taken before its own read (`at`), never the time the file
//! write happened: the sink stores rows in memory and the async writer may flush much later
//! (an fsync on a busy disk takes seconds). The values therefore describe the UPS a few
//! milliseconds after the stamped time.



use super::*;

impl State {
    pub(super) fn has_event_subscribers(&self) -> bool {
        self.w.shared.event_subs.load(Ordering::Relaxed) > 0
    }

    pub(super) fn has_snapshot_subscribers(&self) -> bool {
        self.w.shared.snapshot_subs.load(Ordering::Relaxed) > 0
    }

    pub(super) fn emit_event(&self, at: DateTime<Local>, ev: &Event) {
        if self.has_event_subscribers() {
            let ts = record::iso(at);
            let v = json!({"ts": ts, "name": ev.name, "old": ev.old, "new": ev.new});
            let _ = self.w.shared.bus.send(Message::Event(v));
        }
    }

    pub(super) fn write_row(&mut self, at: DateTime<Local>, trigger: &str, snap: &Snapshot) {
        // Never blocks: the async writer does the file I/O.
        self.w.shared.record.row(at, trigger, snap);
    }

    pub(super) fn write_event_log(&mut self, at: DateTime<Local>, ev: &Event) {
        self.w.shared.record.event(at, &ev.name, &ev.old, &ev.new);
    }

    /// Ask the writer to persist everything buffered (rare commands: set, self_test, config change).
    pub(super) fn flush_records(&self) {
        match self.w.shared.record.flush().blocking_recv() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => log_warn(&format!("record flush failed: {e}")),
            Err(_) => log_warn("record flush: writer is gone"),
        }
    }

    /// Record a lifecycle or detected event with the given snapshot, stamped `at`.
    pub(super) fn record_event(&mut self, at: DateTime<Local>, ev: Event, snap: Option<&Snapshot>, rows: bool) {
        self.emit_event(at, &ev);
        if rows {
            self.write_event_log(at, &ev);
            if let Some(s) = snap {
                self.write_row(at, &format!("event:{}", ev.name), s);
            }
        }
    }

    /// `at`: when the change was seen (the changed input report, or the start of the poll's read).
    pub(super) fn poll_events(&mut self, at: DateTime<Local>) {
        let Some(ups) = self.ups.as_mut() else { return };
        let res = ups.snapshot_where(|n| is_watched(&n.name));
        let Ok(part) = self.check(res) else { return };
        self.last_ok = Some(Instant::now());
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
            self.record_event(at, ev, Some(&full), rows);
        }
        self.last = Some(full);
    }

    /// `at`: the instant before this snapshot's read.
    pub(super) fn interval_snapshot(&mut self, at: DateTime<Local>) {
        let Some(ups) = self.ups.as_mut() else { return };
        let res = ups.snapshot();
        let Ok(snap) = self.check(res) else { return };
        self.last_ok = Some(Instant::now());
        if self.rc().mode.records_interval() {
            self.write_row(at, "interval", &snap);
        }
        if let Ok(v) = serde_json::to_value(&snap) {
            if self.has_snapshot_subscribers() {
                let _ = self.w.shared.bus.send(Message::Snapshot(v));
            }
        }
        self.last = Some(snap);
    }
}
