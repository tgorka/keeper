//! Pure validation and date/key helpers matching `syncular/README.md` *Rooms*
//! and `server/src/rooms/check.ts`.

use serde_json::Value;

use crate::LIMITS;

/// Whether `s` is a valid non-empty id segment (no `/` or `:`).
#[must_use]
pub fn valid_id_segment(s: &str) -> bool {
    !s.is_empty() && !s.contains('/') && !s.contains(':')
}

/// Whether `id` is a valid room id `<client_id>.<n>` (`n >= 1`, no leading zeros).
#[must_use]
pub fn valid_room_id(id: &str, client_id: &str) -> bool {
    if !valid_id_segment(id) || !valid_id_segment(client_id) {
        return false;
    }
    let Some(rest) = id.strip_prefix(client_id).and_then(|s| s.strip_prefix('.')) else {
        return false;
    };
    if rest.is_empty() || rest.starts_with('0') || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    rest.parse::<u64>().is_ok_and(|n| n >= 1)
}

/// Validate a room title against `rooms.invalid_title`.
pub fn validate_title(title: &str) -> Result<(), &'static str> {
    if title.trim().is_empty() {
        return Err("rooms.invalid_title");
    }
    if title.bytes().any(|b| b <= 0x1f || b == 0x7f) {
        return Err("rooms.invalid_title");
    }
    if title.len() > LIMITS.title_max_bytes {
        return Err("rooms.invalid_title");
    }
    Ok(())
}

/// Validate a room message body against `rooms.message_empty` and `rooms.message_too_large`.
pub fn validate_body(body: &str) -> Result<(), &'static str> {
    if body.trim().is_empty() {
        return Err("rooms.message_empty");
    }
    if body.len() > LIMITS.message_max_bytes {
        return Err("rooms.message_too_large");
    }
    Ok(())
}

/// Whether `value` nests JSON containers deeper than `max_depth`.
#[must_use]
pub fn exceeds_json_depth(value: &Value, max_depth: usize) -> bool {
    fn check(value: &Value, max_depth: usize, depth: usize) -> bool {
        match value {
            Value::Array(items) => {
                let next = depth + 1;
                if next > max_depth {
                    return true;
                }
                items.iter().any(|item| check(item, max_depth, next))
            }
            Value::Object(map) => {
                let next = depth + 1;
                if next > max_depth {
                    return true;
                }
                map.values().any(|item| check(item, max_depth, next))
            }
            _ => false,
        }
    }
    check(value, max_depth, 0)
}

/// Validate `room_messages.metadata` against `rooms.metadata_invalid` and
/// `rooms.metadata_too_large`.
pub fn validate_metadata(value: &Value) -> Result<(), &'static str> {
    if !value.is_object() {
        return Err("rooms.metadata_invalid");
    }
    if exceeds_json_depth(value, LIMITS.json_max_depth) {
        return Err("rooms.metadata_invalid");
    }
    let canonical = serde_jcs::to_string(value).map_err(|_| "rooms.metadata_invalid")?;
    if canonical.len() > LIMITS.metadata_max_bytes {
        return Err("rooms.metadata_too_large");
    }
    Ok(())
}

/// Whether `s` is a valid 26-character Crockford Base32 ULID.
#[must_use]
pub fn is_ulid(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 26 {
        return false;
    }
    // Leading digit must be 0..=7 so timestamp fits in 48 bits.
    if !matches!(bytes[0], b'0'..=b'7') {
        return false;
    }
    bytes.iter().all(|b| {
        matches!(
            b.to_ascii_uppercase(),
            b'0'..=b'9' | b'A'..=b'H' | b'J'..=b'K' | b'M'..=b'N' | b'P'..=b'T' | b'V'..=b'Z'
        )
    })
}

/// Format a UTC epoch millisecond timestamp as `YYYY-MM` (Howard Hinnant's
/// civil-from-days algorithm, zero external dependencies).
#[must_use]
pub fn utc_month(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let (year, month) = civil_year_month(days);
    format!("{year:04}-{month:02}")
}

/// Build `room_messages.page_key`: `<room_id>/<yyyy-mm>`.
#[must_use]
pub fn page_key(room_id: &str, ms: i64) -> String {
    format!("{room_id}/{}", utc_month(ms))
}

/// The UTC month immediately before `yyyy_mm`, or `None` if malformed.
#[must_use]
pub fn previous_month(yyyy_mm: &str) -> Option<String> {
    let (y, m) = yyyy_mm.split_once('-')?;
    let year: i32 = y.parse().ok()?;
    let month: u32 = m.parse().ok()?;
    if !(1..=12).contains(&month) {
        return None;
    }
    if month == 1 {
        Some(format!("{:04}-12", year - 1))
    } else {
        Some(format!("{year:04}-{:02}", month - 1))
    }
}

/// All `YYYY-MM` months from `start_ms` through `end_ms` inclusive, ascending.
#[must_use]
pub fn months_between(start_ms: i64, end_ms: i64) -> Vec<String> {
    if end_ms < start_ms {
        return Vec::new();
    }
    let (mut y, mut m) = civil_year_month(start_ms.div_euclid(86_400_000));
    let (end_y, end_m) = civil_year_month(end_ms.div_euclid(86_400_000));
    let mut out = Vec::new();
    while (y, m) <= (end_y, end_m) {
        out.push(format!("{y:04}-{m:02}"));
        if m == 12 {
            y += 1;
            m = 1;
        } else {
            m += 1;
        }
    }
    out
}

fn civil_year_month(days_since_unix_epoch: i64) -> (i32, u32) {
    let z = days_since_unix_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year as i32, m as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn title_and_body_bounds() {
        assert_eq!(validate_title("   "), Err("rooms.invalid_title"));
        assert_eq!(validate_title("a\nb"), Err("rooms.invalid_title"));
        assert_eq!(validate_title("a\x7fb"), Err("rooms.invalid_title"));
        assert!(validate_title(&"a".repeat(LIMITS.title_max_bytes)).is_ok());
        assert_eq!(
            validate_title(&"a".repeat(LIMITS.title_max_bytes + 1)),
            Err("rooms.invalid_title")
        );

        assert_eq!(validate_body(" \t\n "), Err("rooms.message_empty"));
        assert!(validate_body(&"x".repeat(LIMITS.message_max_bytes)).is_ok());
        assert_eq!(
            validate_body(&"x".repeat(LIMITS.message_max_bytes + 1)),
            Err("rooms.message_too_large")
        );
    }

    #[test]
    fn metadata_depth_and_size_bounds() {
        assert_eq!(
            validate_metadata(&json!([1, 2])),
            Err("rooms.metadata_invalid")
        );
        let mut ok_nested = json!("leaf");
        for _ in 0..LIMITS.json_max_depth {
            ok_nested = json!({ "a": ok_nested });
        }
        assert!(validate_metadata(&ok_nested).is_ok());
        let too_deep = json!({ "a": ok_nested });
        assert_eq!(validate_metadata(&too_deep), Err("rooms.metadata_invalid"));

        let huge = json!({ "data": "x".repeat(LIMITS.metadata_max_bytes) });
        assert_eq!(validate_metadata(&huge), Err("rooms.metadata_too_large"));
    }

    #[test]
    fn room_id_and_utc_month_rules() {
        assert!(valid_room_id("dev-a.1", "dev-a"));
        assert!(valid_room_id("dev-a.42", "dev-a"));
        assert!(!valid_room_id("dev-a.0", "dev-a"));
        assert!(!valid_room_id("dev-a.01", "dev-a"));
        assert!(!valid_room_id("dev-b.1", "dev-a"));
        assert!(!valid_room_id("dev/a.1", "dev/a"));

        // 1792454400000 ms is 2026-10-20T00:00:00Z (used in rooms.vectors.json).
        assert_eq!(utc_month(1_792_454_400_000), "2026-10");
        assert_eq!(page_key("dev-a.1", 1_792_454_400_000), "dev-a.1/2026-10");
        assert_eq!(previous_month("2026-01").as_deref(), Some("2025-12"));
        assert_eq!(previous_month("2026-10").as_deref(), Some("2026-09"));
        assert_eq!(
            months_between(1_764_547_200_000, 1_769_904_000_000),
            vec!["2025-12", "2026-01", "2026-02"]
        );
    }

    #[test]
    fn ulid_check() {
        assert!(is_ulid("01J00000000000000000000001"));
        assert!(!is_ulid("not-a-ulid"));
        assert!(!is_ulid("81J00000000000000000000001"));
    }
}
