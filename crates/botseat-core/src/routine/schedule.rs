//! Zero-IO 5-field Cron parser, next-fire evaluator, ≥5 min spacing check, and HMAC-SHA256 helper (`FP-036`).

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use sha2::{Digest, Sha256};

use crate::error::CoreError;

pub const MAX_CRON_SCHEDULES: usize = 8;
pub const MIN_INTERVAL_SECONDS: i32 = 300;
pub const MIN_SCHEDULE_GAP_SECONDS: i64 = 300;

/// Parsed standard 5-field POSIX Cron expression (`minute hour dom month dow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronSchedule {
    pub raw: String,
    minutes: [bool; 60],
    hours: [bool; 24],
    dom: [bool; 32],    // 1..=31
    months: [bool; 13], // 1..=12
    dow: [bool; 7],     // 0=Sun..=6=Sat
    dom_wildcard: bool,
    dow_wildcard: bool,
}

impl CronSchedule {
    pub fn parse(expr: &str) -> Result<Self, CoreError> {
        let trimmed = expr.trim();
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() != 5 {
            return Err(CoreError::validation(
                "invalid_cron_expression",
                format!(
                    "Cron expression '{trimmed}' must have exactly 5 fields (min hour dom month dow)"
                ),
            ));
        }

        let mut minutes = [false; 60];
        parse_field(parts[0], 0, 59, &mut minutes)?;

        let mut hours = [false; 24];
        parse_field(parts[1], 0, 23, &mut hours)?;

        let mut dom = [false; 32];
        let dom_wildcard = parts[2] == "*";
        parse_field(parts[2], 1, 31, &mut dom)?;

        let mut months = [false; 13];
        parse_field(parts[3], 1, 12, &mut months)?;

        let mut dow = [false; 7];
        let dow_wildcard = parts[4] == "*";
        parse_dow_field(parts[4], &mut dow)?;

        Ok(Self {
            raw: trimmed.to_owned(),
            minutes,
            hours,
            dom,
            months,
            dow,
            dom_wildcard,
            dow_wildcard,
        })
    }

    pub fn matches(&self, dt: NaiveDateTime) -> bool {
        let m = dt.minute() as usize;
        let h = dt.hour() as usize;
        let d = dt.day() as usize;
        let mo = dt.month() as usize;
        let w = dt.weekday().num_days_from_sunday() as usize;

        if !self.minutes[m] || !self.hours[h] || !self.months[mo] {
            return false;
        }
        let dom_match = self.dom[d];
        let dow_match = self.dow[w];
        match (self.dom_wildcard, self.dow_wildcard) {
            (true, true) => true,
            (true, false) => dow_match,
            (false, true) => dom_match,
            (false, false) => dom_match || dow_match,
        }
    }

    /// Find the first `NaiveDateTime` strictly after `after` (rounded up to the next minute)
    /// that matches this Cron expression, searching up to 4 years ahead.
    pub fn next_after(&self, after: NaiveDateTime) -> Option<NaiveDateTime> {
        let mut cursor = NaiveDateTime::new(
            after.date(),
            NaiveTime::from_hms_opt(after.hour(), after.minute(), 0)?,
        ) + Duration::minutes(1);

        let end_year = cursor.year() + 4;
        while cursor.year() <= end_year {
            let mo = cursor.month() as usize;
            if !self.months[mo] {
                let (ny, nmo) = if mo == 12 {
                    (cursor.year() + 1, 1)
                } else {
                    (cursor.year(), mo as u32 + 1)
                };
                cursor = NaiveDateTime::new(
                    NaiveDate::from_ymd_opt(ny, nmo, 1)?,
                    NaiveTime::from_hms_opt(0, 0, 0)?,
                );
                continue;
            }

            let d = cursor.day() as usize;
            let w = cursor.weekday().num_days_from_sunday() as usize;
            let day_ok = match (self.dom_wildcard, self.dow_wildcard) {
                (true, true) => true,
                (true, false) => self.dow[w],
                (false, true) => self.dom[d],
                (false, false) => self.dom[d] || self.dow[w],
            };
            if !day_ok {
                let next_date = cursor.date().succ_opt()?;
                cursor = NaiveDateTime::new(next_date, NaiveTime::from_hms_opt(0, 0, 0)?);
                continue;
            }

            let h = cursor.hour() as usize;
            if !self.hours[h] {
                cursor += Duration::hours(1);
                cursor = NaiveDateTime::new(
                    cursor.date(),
                    NaiveTime::from_hms_opt(cursor.hour(), 0, 0)?,
                );
                continue;
            }

            let m = cursor.minute() as usize;
            if !self.minutes[m] {
                cursor += Duration::minutes(1);
                continue;
            }

            return Some(cursor);
        }
        None
    }
}

fn parse_field(field: &str, min: usize, max: usize, out: &mut [bool]) -> Result<(), CoreError> {
    for part in field.split(',') {
        let (range_part, step) = match part.split_once('/') {
            Some((r, s)) => {
                let step_val: usize = s.parse().map_err(|_| {
                    CoreError::validation(
                        "invalid_cron_expression",
                        format!("Invalid cron step '{s}'"),
                    )
                })?;
                if step_val == 0 {
                    return Err(CoreError::validation(
                        "invalid_cron_expression",
                        "Cron step must be >= 1",
                    ));
                }
                (r, step_val)
            }
            None => (part, 1),
        };

        let (start, end) = if range_part == "*" {
            (min, max)
        } else if let Some((a, b)) = range_part.split_once('-') {
            let s: usize = a.parse().map_err(|_| {
                CoreError::validation(
                    "invalid_cron_expression",
                    format!("Invalid cron value '{a}'"),
                )
            })?;
            let e: usize = b.parse().map_err(|_| {
                CoreError::validation(
                    "invalid_cron_expression",
                    format!("Invalid cron value '{b}'"),
                )
            })?;
            if s < min || e > max || s > e {
                return Err(CoreError::validation(
                    "invalid_cron_expression",
                    format!("Cron range '{range_part}' out of bounds ({min}..={max})"),
                ));
            }
            (s, e)
        } else {
            let v: usize = range_part.parse().map_err(|_| {
                CoreError::validation(
                    "invalid_cron_expression",
                    format!("Invalid cron value '{range_part}'"),
                )
            })?;
            if v < min || v > max {
                return Err(CoreError::validation(
                    "invalid_cron_expression",
                    format!("Cron value {v} out of bounds ({min}..={max})"),
                ));
            }
            let e = if part.contains('/') { max } else { v };
            (v, e)
        };

        let mut cur = start;
        while cur <= end {
            out[cur] = true;
            cur += step;
        }
    }
    if !out.iter().any(|&b| b) {
        return Err(CoreError::validation(
            "invalid_cron_expression",
            format!("Cron field '{field}' matched no values"),
        ));
    }
    Ok(())
}

fn parse_dow_field(field: &str, out: &mut [bool; 7]) -> Result<(), CoreError> {
    let mut extended = [false; 8];
    parse_field(field, 0, 7, &mut extended)?;
    out.copy_from_slice(&extended[..7]);
    if extended[7] {
        out[0] = true;
    }
    Ok(())
}

/// Validate `interval_seconds` (must be >= 300s).
pub fn validate_interval_seconds(secs: i32) -> Result<i32, CoreError> {
    if secs < MIN_INTERVAL_SECONDS {
        return Err(CoreError::validation(
            "routine_interval_too_short",
            format!("Routine interval must be at least {MIN_INTERVAL_SECONDS} seconds (5 minutes)"),
        ));
    }
    Ok(secs)
}

/// Validate 1..=8 Cron expressions and ensure no two consecutive fires (within a single schedule
/// OR across multiple schedules) occur less than 5 minutes apart.
pub fn validate_cron_schedules(
    exprs: &[String],
    reference: NaiveDateTime,
) -> Result<Vec<CronSchedule>, CoreError> {
    if exprs.is_empty() || exprs.len() > MAX_CRON_SCHEDULES {
        return Err(CoreError::validation(
            "invalid_cron_schedules",
            format!("Cron routine requires 1..={MAX_CRON_SCHEDULES} schedules"),
        ));
    }
    let mut parsed = Vec::with_capacity(exprs.len());
    for expr in exprs {
        let sched = CronSchedule::parse(expr)?;
        // Check spacing across the next 32 firings of this expression
        let mut cur = reference;
        let mut prev: Option<NaiveDateTime> = None;
        for _ in 0..32 {
            let Some(next) = sched.next_after(cur) else {
                break;
            };
            if let Some(p) = prev
                && (next - p).num_seconds() < MIN_SCHEDULE_GAP_SECONDS
            {
                return Err(CoreError::validation(
                    "routine_schedule_too_frequent",
                    format!(
                        "Cron schedule '{}' triggers more frequently than every 5 minutes",
                        sched.raw
                    ),
                ));
            }
            prev = Some(next);
            cur = next;
        }
        parsed.push(sched);
    }

    // Cross-schedule minimum 5-minute spacing check across merged upcoming firings
    if parsed.len() > 1 {
        let mut cursors: Vec<Option<NaiveDateTime>> =
            parsed.iter().map(|s| s.next_after(reference)).collect();
        let mut prev_merged: Option<NaiveDateTime> = None;
        for _ in 0..64 {
            let Some((min_idx, &next_dt)) = cursors
                .iter()
                .enumerate()
                .filter_map(|(i, opt)| opt.as_ref().map(|dt| (i, dt)))
                .min_by_key(|&(_, dt)| *dt)
            else {
                break;
            };
            if let Some(prev_dt) = prev_merged
                && (next_dt - prev_dt).num_seconds() < MIN_SCHEDULE_GAP_SECONDS
            {
                return Err(CoreError::validation(
                    "routine_schedule_too_frequent",
                    "Combined cron schedules trigger less than 5 minutes apart",
                ));
            }
            prev_merged = Some(next_dt);
            cursors[min_idx] = parsed[min_idx].next_after(next_dt);
        }
    }

    Ok(parsed)
}

/// Compute the earliest next trigger `NaiveDateTime` across a set of parsed Cron schedules.
pub fn compute_next_cron_naive(
    schedules: &[CronSchedule],
    after: NaiveDateTime,
) -> Option<NaiveDateTime> {
    schedules.iter().filter_map(|s| s.next_after(after)).min()
}

/// Pure zero-dependency RFC 2104 HMAC-SHA256 returning the raw 32-byte digest.
pub fn hmac_sha256_bytes(secret: &[u8], payload: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = [0u8; BLOCK_SIZE];
    if secret.len() > BLOCK_SIZE {
        let hashed = Sha256::digest(secret);
        key_block[..32].copy_from_slice(&hashed);
    } else {
        key_block[..secret.len()].copy_from_slice(secret);
    }

    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(payload);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    let digest = outer.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Pure zero-dependency RFC 2104 HMAC-SHA256 returning lowercase hex digest.
pub fn hmac_sha256_hex(secret: &[u8], payload: &[u8]) -> String {
    hex::encode(hmac_sha256_bytes(secret, payload))
}

/// Constant-time byte slice equality.
pub fn constant_time_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Verify an HMAC-SHA256 webhook signature (supports optional `sha256=` prefix like GitHub).
pub fn verify_webhook_hmac_sha256(secret: &[u8], payload: &[u8], signature_header: &str) -> bool {
    let cleaned = signature_header
        .trim()
        .strip_prefix("sha256=")
        .unwrap_or(signature_header.trim())
        .to_ascii_lowercase();
    let expected = hmac_sha256_hex(secret, payload);
    constant_time_eq_bytes(expected.as_bytes(), cleaned.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cron_enforces_5min_min_gap_and_verifies_hmac() {
        let base = NaiveDate::from_ymd_opt(2026, 6, 1)
            .unwrap()
            .and_hms_opt(10, 0, 0)
            .unwrap();

        // Every minute -> rejected (< 5 min gap)
        assert!(validate_cron_schedules(&["* * * * *".to_owned()], base).is_err());
        assert!(validate_cron_schedules(&["*/3 * * * *".to_owned()], base).is_err());

        // Every 5 minutes -> accepted
        let ok = validate_cron_schedules(&["*/5 * * * *".to_owned()], base).unwrap();
        let next = compute_next_cron_naive(&ok, base).unwrap();
        assert_eq!(
            next,
            NaiveDate::from_ymd_opt(2026, 6, 1)
                .unwrap()
                .and_hms_opt(10, 5, 0)
                .unwrap()
        );

        // Two individually valid schedules firing only 2 minutes apart -> rejected
        assert!(
            validate_cron_schedules(&["0 * * * *".to_owned(), "2 * * * *".to_owned()], base)
                .is_err()
        );
        // Two schedules firing 10 minutes apart -> accepted
        assert!(
            validate_cron_schedules(&["0 * * * *".to_owned(), "10 * * * *".to_owned()], base)
                .is_ok()
        );

        // > 8 schedules rejected
        let nine: Vec<String> = (0..9).map(|i| format!("0 {} * * *", i)).collect();
        assert!(validate_cron_schedules(&nine, base).is_err());

        assert!(validate_interval_seconds(299).is_err());
        assert_eq!(validate_interval_seconds(300).unwrap(), 300);

        let sig = format!("sha256={}", hmac_sha256_hex(b"whsec_123", b"{\"ok\":true}"));
        assert!(verify_webhook_hmac_sha256(
            b"whsec_123",
            b"{\"ok\":true}",
            &sig
        ));
        assert!(!verify_webhook_hmac_sha256(
            b"wrong",
            b"{\"ok\":true}",
            &sig
        ));
    }
}
