//! Live configuration: apply, persist, config_* and record_set commands.



use super::*;

impl State {
    pub(super) fn configure_writers(&mut self) {
        let dc = &self.w.cfg.daemon;
        let rc = &self.w.cfg.record;
        self.w.shared.record.configure(WriterConfig {
            records_dir: rc.records_dir(),
            events_dir: rc.events_dir(),
            fsync: dc.fsync,
            fsync_interval_s: dc.fsync_interval_s,
        });
    }

    /// Make `new` the running config: every live setting takes effect now.
    pub(super) fn apply(&mut self, new: Config) {
        let old = std::mem::replace(&mut self.w.cfg, new);
        let cfg = self.w.cfg.clone();
        self.configure_writers();
        self.det.set_voltage_delta(cfg.record.voltage_delta_v);
        crate::set_log_level(cfg.daemon.log_level);
        // `[witness]` is live too: the task starts, stops or re-reads its settings on every change.
        let _ = self.w.shared.witness.send(Some(crate::witness::settings(&cfg)));
        let now = Instant::now();
        if cfg.record != old.record {
            self.next_interval = now;
            self.next_poll = now;
        }
        if cfg.daemon.reconnect_s != old.daemon.reconnect_s && self.ups.is_none() {
            self.next_retry = self.next_retry.min(now + cfg.daemon.reconnect());
        }
        for c in old.changes(&cfg) {
            log(&format!("config {} = {} (was {}){}", c.key, c.new, c.old, if c.live { "" } else { ", restart required" }));
        }
    }

    /// Persist `new` (if a path is known), then apply it.
    pub(super) fn commit(&mut self, new: Config) -> Result<Vec<crate::config::Change>, ApiError> {
        if let Some(p) = &self.w.cfg_path {
            new.save(p).map_err(|e| ApiError::new("io_error", e))?;
        }
        let ch = self.w.cfg.changes(&new);
        self.apply(new);
        self.flush_records();
        Ok(ch)
    }

    pub(super) fn config_err(e: String) -> ApiError {
        ApiError::new("invalid_argument", e)
    }

    pub(super) fn config_get(&self, key: Option<String>) -> Reply {
        let cfg = &self.w.cfg;
        match key {
            None => Ok(cfg.describe(self.w.cfg_path.as_deref())),
            Some(k) => {
                let value = cfg.get(&k).map_err(Self::config_err)?;
                let spec = crate::config::KEYS.iter().find(|s| s.key == k);
                Ok(json!({"key": k, "value": value, "default": Config::default().get(&k).ok(), "live": spec.map(|s| s.live)}))
            }
        }
    }

    pub(super) fn config_set(&mut self, key: String, value: Value) -> Reply {
        let new = self.w.cfg.set(&key, value).map_err(Self::config_err)?;
        self.config_result(&key, new)
    }

    pub(super) fn config_result(&mut self, key: &str, new: Config) -> Reply {
        let old_v = self.w.cfg.get(key).map_err(Self::config_err)?;
        let new_v = new.get(key).map_err(Self::config_err)?;
        let live = crate::config::KEYS.iter().find(|s| s.key == key).is_none_or(|s| s.live);
        self.commit(new)?;
        let restart = !live && old_v != new_v;
        Ok(json!({"key": key, "old": old_v, "new": new_v, "applied": !restart, "restart_required": restart}))
    }

    pub(super) fn config_reset(&mut self, key: Option<String>) -> Reply {
        let new = self.w.cfg.reset(key.as_deref()).map_err(Self::config_err)?;
        if let Some(k) = key {
            return self.config_result(&k, new);
        }
        let ch = self.commit(new)?;
        Ok(json!({"changed": ch.iter().map(crate::config::Change::to_json).collect::<Vec<_>>()}))
    }

    pub(super) fn config_reload(&mut self) -> Reply {
        let Some(p) = self.w.cfg_path.clone() else { return Err(ApiError::new("invalid_argument", "daemon has no config file")) };
        let new = Config::load(&p).map_err(|e| ApiError::new("invalid_config", e))?;
        let ch = self.w.cfg.changes(&new);
        self.apply(new);
        self.flush_records();
        log(&format!("config reloaded from {}: {} change(s)", p.display(), ch.len()));
        Ok(json!({"path": p.display().to_string(), "changed": ch.iter().map(crate::config::Change::to_json).collect::<Vec<_>>()}))
    }

    pub(super) fn record_set(&mut self, m: serde_json::Map<String, Value>) -> Reply {
        let mut new = self.w.cfg.clone();
        for (k, v) in m {
            if self.w.cfg.get(&format!("record.{k}")).is_err() && crate::config::removed_key_message(&format!("record.{k}")).is_none() {
                return Err(ApiError::new("invalid_argument", format!("unknown record setting: {k}")));
            }
            new = new.set(&format!("record.{k}"), v).map_err(Self::config_err)?;
        }
        self.commit(new)?;
        serde_json::to_value(self.rc()).map_err(|e| ApiError::new("internal", e.to_string()))
    }
}
