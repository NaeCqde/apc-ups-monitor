//! Request handling: executes commands against the device.

use crate::witness;
use super::*;

impl State {
    pub(super) fn handle(&mut self, req: Request) {
        log_debug(&format!("request {:?}", req.cmd));
        let r = self.execute(req.cmd);
        let _ = req.reply.send(r);
    }

    pub(super) fn with_ups<T>(&mut self, f: impl FnOnce(&mut Ups) -> apc_ups::Result<T>) -> Result<T, ApiError> {
        let Some(ups) = self.ups.as_mut() else { return Err(ApiError::new("no_device", "no UPS connected")) };
        let r = f(ups);
        self.check(r)
    }

    pub(super) fn with_write<T>(&mut self, f: impl FnOnce(&mut Ups) -> apc_ups::Result<T>) -> Result<T, ApiError> {
        self.with_ups(|u| {
            u.set_allow_write(true);
            let r = f(u);
            u.set_allow_write(false);
            r
        })
    }

    pub(super) fn execute(&mut self, cmd: Command) -> Reply {
        match cmd {
            Command::Snapshot => {
                let snap = self.with_ups(|u| u.snapshot())?;
                let v = serde_json::to_value(&snap).map_err(|e| ApiError::new("internal", e.to_string()))?;
                self.last = Some(snap);
                Ok(v)
            }
            Command::Set { name, value } => {
                let back = self.with_write(|u| u.set_field(&name, value))?;
                log(&format!("set {name} = {value} (read back {back})"));
                self.flush_records();
                Ok(json!({"readback": back}))
            }
            Command::SelfTest { deep } => {
                self.with_write(|u| u.self_test(if deep { TestKind::Deep } else { TestKind::Quick }))?;
                log(&format!("self test requested (deep={deep})"));
                self.flush_records();
                Ok(json!({"started": true}))
            }
            Command::Beep { mode } => {
                let m = match mode.as_str() {
                    "on" => BeeperMode::Enabled,
                    "off" => BeeperMode::Disabled,
                    "mute" => BeeperMode::Muted,
                    _ => return Err(ApiError::new("invalid_argument", "mode must be on, off or mute")),
                };
                self.with_write(|u| u.set_beeper(m))?;
                log(&format!("beeper set to {mode}"));
                Ok(json!({"mode": mode}))
            }
            Command::RecordGet => {
                let mut v = serde_json::to_value(self.rc()).map_err(|e| ApiError::new("internal", e.to_string()))?;
                if let Value::Object(m) = &mut v {
                    m.insert("stats".into(), self.w.shared.record.stats().json());
                }
                Ok(v)
            }
            Command::RecordSet(m) => self.record_set(m),
            Command::ConfigGet { key } => self.config_get(key),
            Command::ConfigSet { key, value } => self.config_set(key, value),
            Command::ConfigReload => self.config_reload(),
            Command::ConfigReset { key } => self.config_reset(key),
            Command::LogTail { n, which } => {
                let path = match which.as_str() {
                    "records" => self.w.shared.record.records_path(),
                    "events" => self.w.shared.record.events_path(),
                    _ => return Err(ApiError::new("invalid_argument", "which must be records or events")),
                };
                let (header, rows) = record::tail(&path, n).map_err(|e| ApiError::new("io_error", format!("{}: {e}", path.display())))?;
                Ok(json!({"header": header, "rows": rows}))
            }
            Command::WitnessGet { n } => Ok(witness::status(&self.w.cfg, n)),
            Command::Ping | Command::Subscribe { .. } | Command::Shutdown => Err(ApiError::new("internal", "not a device command")),
        }
    }
}
