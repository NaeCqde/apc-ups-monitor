//! CSV recording: pure row formatting, the dated files and the async writer.
//!
//! Layout: `<dir>/records/records-YYYY-MM-DD.csv`, `<dir>/events/events-YYYY-MM-DD.csv`.
//! The device thread only pushes timestamped messages into [`RecordSink`]; the writer task does the I/O.

mod csv;
mod daily;
mod migrate;
mod policy;
mod sink;
mod writer_async;

pub use csv::{csv_escape, iso, parse_csv_line, tail};
pub use daily::DailyFile;
pub use migrate::migrate_legacy;
pub use sink::{Msg, RecordSink, RecordStats, SinkReceiver, WriterConfig};
pub use writer_async::{await_reply, spawn};

use apc_ups::Snapshot;
use chrono::{DateTime, Local};

/// Header of the event log.
pub const EVENT_HEADER: &str = "ts,field,old,new";

/// Header line of a records file for this snapshot's fields.
pub fn record_header(snap: &Snapshot) -> String {
    csv::header_for(snap).iter().map(|h| csv_escape(h)).collect::<Vec<_>>().join(",")
}

/// One records row (without the newline).
pub fn record_line(now: DateTime<Local>, trigger: &str, snap: &Snapshot) -> String {
    let mut cells = vec![csv_escape(&iso(now)), csv_escape(trigger)];
    cells.extend(snap.fields.iter().map(|f| csv_escape(&f.value.to_string())));
    cells.join(",")
}

/// One event log row (without the newline).
pub fn event_line(now: DateTime<Local>, field: &str, old: &str, new: &str) -> String {
    [iso(now).as_str(), field, old, new].map(csv_escape).join(",")
}
