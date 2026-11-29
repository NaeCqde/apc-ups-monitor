//! Read-only probe: print every INPUT report the device sends for N seconds.
use apc_ups::{HidTransport, Transport};
use std::time::{Duration, Instant};

fn main() {
    let secs: u64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(10);
    let t = HidTransport::open_first().expect("open");
    let end = Instant::now() + Duration::from_secs(secs);
    let mut n = 0;
    while Instant::now() < end {
        match t.read_input(200) {
            Ok(Some(b)) => {
                n += 1;
                println!("{:?} input report {:02x?}", end - Instant::now(), b);
            }
            Ok(None) => {}
            Err(e) => println!("error: {e}"),
        }
    }
    println!("{n} input reports in {secs}s");
}
