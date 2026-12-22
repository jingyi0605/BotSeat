//! Serialized zero-restart container timezone synchronization (`box-clock`, `FP-052`).

use std::fs;
use std::path::Path;
use std::sync::Mutex;

use botseat_core::CoreError;

pub struct BoxClock {
    current_tz: Mutex<Option<String>>,
    apply_to_system: bool,
}

impl Default for BoxClock {
    fn default() -> Self {
        Self::new(false)
    }
}

impl BoxClock {
    pub fn new(apply_to_system: bool) -> Self {
        Self {
            current_tz: Mutex::new(None),
            apply_to_system,
        }
    }

    /// Validate an IANA timezone name (e.g. `Asia/Shanghai`, `UTC`, `America/New_York`).
    pub fn validate_timezone(tz: &str) -> Result<String, CoreError> {
        let trimmed = tz.trim();
        if trimmed.is_empty() || trimmed.len() > 64 {
            return Err(CoreError::validation(
                "invalid_time_zone",
                "Timezone must be 1..=64 characters",
            ));
        }
        if trimmed.contains("..") || trimmed.starts_with('/') || trimmed.contains('\0') {
            return Err(CoreError::validation(
                "invalid_time_zone",
                "Timezone contains forbidden path characters",
            ));
        }
        if !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'+' | b':'))
        {
            return Err(CoreError::validation(
                "invalid_time_zone",
                "Timezone contains unsupported characters",
            ));
        }
        Ok(trimmed.to_owned())
    }

    /// Synchronize timezone serially; returns `Ok(true)` if changed, `Ok(false)` if deduplicated.
    pub fn sync(&self, raw_tz: &str) -> Result<bool, CoreError> {
        let tz = Self::validate_timezone(raw_tz)?;
        let mut guard = self.current_tz.lock().expect("box-clock mutex poisoned");
        if guard.as_deref() == Some(tz.as_str()) {
            return Ok(false);
        }

        if self.apply_to_system {
            let zoneinfo = Path::new("/usr/share/zoneinfo").join(&tz);
            if zoneinfo.is_file() {
                let _ = fs::write("/etc/timezone", format!("{tz}\n"));
                #[cfg(unix)]
                {
                    let _ = fs::remove_file("/etc/localtime");
                    let _ = std::os::unix::fs::symlink(&zoneinfo, "/etc/localtime");
                }
            }
        }

        *guard = Some(tz);
        Ok(true)
    }

    pub fn current(&self) -> Option<String> {
        self.current_tz
            .lock()
            .expect("box-clock mutex poisoned")
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deduplicates_identical_timezone_and_rejects_traversal() {
        let clock = BoxClock::new(false);
        assert!(clock.sync("Asia/Shanghai").unwrap());
        assert!(!clock.sync("Asia/Shanghai").unwrap());
        assert!(clock.sync("UTC").unwrap());
        assert_eq!(clock.current().as_deref(), Some("UTC"));
        assert!(clock.sync("../etc/passwd").is_err());
    }
}
