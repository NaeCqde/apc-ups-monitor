//! `set`, `test`, `beep`: the commands that WRITE to the UPS.

use crate::common::{connect, open, require_yes};
use crate::{BeepArg, TestArg};
use apc_ups::{BeeperMode, Error, TestKind};
use serde_json::json;

pub fn set(direct: bool, field: String, value: f64, yes: bool) -> Result<(), Error> {
    require_yes(yes, "set")?;
    let back = if direct {
        open(true)?.set_field(&field, value)?
    } else {
        connect()?.call("set", json!({"name": field, "value": value}))?["readback"].as_f64().unwrap_or(f64::NAN)
    };
    println!("{field} = {back} (read back)");
    if (back - value).abs() > 1e-9 {
        eprintln!("warning: read-back differs from the requested value {value}");
    }
    Ok(())
}

pub fn test(direct: bool, kind: TestArg, yes: bool) -> Result<(), Error> {
    require_yes(yes, "test")?;
    if direct {
        open(true)?.self_test(match kind {
            TestArg::Quick => TestKind::Quick,
            TestArg::Deep => TestKind::Deep,
        })?;
    } else {
        connect()?.call("self_test", json!({"deep": matches!(kind, TestArg::Deep)}))?;
    }
    println!("self test requested; check `apc-ups-monitor status` (last test) later");
    Ok(())
}

pub fn beep(direct: bool, mode: BeepArg, yes: bool) -> Result<(), Error> {
    require_yes(yes, "beep")?;
    let name = match mode {
        BeepArg::On => "on",
        BeepArg::Off => "off",
        BeepArg::Mute => "mute",
    };
    if direct {
        open(true)?.set_beeper(match mode {
            BeepArg::On => BeeperMode::Enabled,
            BeepArg::Off => BeeperMode::Disabled,
            BeepArg::Mute => BeeperMode::Muted,
        })?;
    } else {
        connect()?.call("beep", json!({"mode": name}))?;
    }
    println!("beeper {name}");
    Ok(())
}
