//! `witness`.

use crate::common::connect;
use apc_ups::Error;

pub fn run(tail: usize) -> Result<(), Error> {
    let mut c = connect()?;
    let v = c.call("witness_get", serde_json::json!({"n": tail}))?;
    println!("enabled         {}", v["enabled"]);
    println!("interval_s      {}", v["interval_s"]);
    println!("timeout_ms      {}", v["timeout_ms"]);
    println!("dir             {}", v["dir"].as_str().unwrap_or(""));
    let hosts: Vec<String> = v["hosts"].as_array().into_iter().flatten().map(|h| h.as_str().unwrap_or("").to_string()).collect();
    println!("hosts           {}", if hosts.is_empty() { "-".to_string() } else { hosts.join(" ") });
    println!("file            {}", v["path"].as_str().unwrap_or(""));
    println!("rows            {}", v["rows"]);
    let header: Vec<&str> = v["header"].as_array().into_iter().flatten().map(|x| x.as_str().unwrap_or("")).collect();
    if v["rows"] == serde_json::json!(0) || header.is_empty() {
        println!("(no file for today yet)");
        return Ok(());
    }
    println!();
    println!("{}", header.join(","));
    for r in v["tail"].as_array().into_iter().flatten() {
        let cells: Vec<&str> = r.as_array().into_iter().flatten().map(|x| x.as_str().unwrap_or("")).collect();
        println!("{}", cells.join(","));
    }
    Ok(())
}
