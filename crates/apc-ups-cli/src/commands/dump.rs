//! `dump`.

use crate::common::{fmt_value, get_snapshot};
use apc_ups::Error;

pub fn run(direct: bool) -> Result<(), Error> {
    let s = get_snapshot(direct)?;
    println!("{:<40} {:>4} {:>6} {:>6} {:>12}  {:<3} decoded", "name", "rpt", "page", "usage", "raw", "rw");
    for f in &s.fields {
        println!(
            "{:<40} {:02x} {:>6x} {:>6x} {:>12}  {:<3} {}",
            f.name,
            f.report_id,
            f.usage_page,
            f.usage,
            f.raw,
            if f.writable { "rw" } else { "ro" },
            fmt_value(f)
        );
    }
    Ok(())
}
