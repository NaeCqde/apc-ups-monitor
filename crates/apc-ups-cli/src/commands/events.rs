//! `events`.

use crate::common::{clean, connect};
use apc_ups::Error;
use serde_json::{json, Value};

fn print_event(e: &Value) {
    let s = |k: &str| e[k].as_str().unwrap_or("").to_string();
    println!("{} {} {} -> {}", clean(&s("ts")), clean(&s("name")), clean(&s("old")), clean(&s("new")));
}

pub fn run(follow: bool, n: usize) -> Result<(), Error> {
    let mut c = connect()?;
    let tail = c.call("log_tail", json!({"n": n, "which": "events"}));
    match tail {
        Ok(t) => {
            for r in t["rows"].as_array().into_iter().flatten() {
                let g = |i: usize| r[i].as_str().unwrap_or("");
                println!("{} {} {} -> {}", clean(g(0)), clean(g(1)), clean(g(2)), clean(g(3)));
            }
        }
        Err(Error::Remote { .. }) if follow => {} // no event file yet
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
