//! `events`.

use crate::common::connect;
use apc_ups::Error;
use serde_json::{json, Value};

fn print_event(e: &Value) {
    let s = |k: &str| e[k].as_str().unwrap_or("").to_string();
    println!("{} {} {} -> {}", s("ts"), s("name"), s("old"), s("new"));
}

pub fn run(follow: bool, n: usize) -> Result<(), Error> {
    let mut c = connect()?;
    let tail = c.call("log_tail", json!({"n": n, "which": "events"}));
    match tail {
        Ok(t) => {
            for r in t["rows"].as_array().into_iter().flatten() {
                let g = |i: usize| r[i].as_str().unwrap_or("");
                println!("{} {} {} -> {}", g(0), g(1), g(2), g(3));
            }
        }
        Err(Error::Remote { .. }) if follow => {} // no events.csv yet
        Err(e) => return Err(e),
    }
    if follow {
        let mut sub = connect()?;
        sub.call("subscribe", json!({"events": true}))?;
        while let Some(m) = sub.next_message()? {
            print_event(&m["event"]);
        }
    }
    Ok(())
}
