pub(super) use crate::temporal::compound::interval;

// EVERY stores the count in the smallest field of the compound unit.
// Date arithmetic and clock ticks use seconds for non-calendar intervals.
pub(super) fn scale(unit: &str) -> i64 {
    match unit {
        "DAY_HOUR" => 3600,
        "DAY_MINUTE" | "HOUR_MINUTE" => 60,
        _ => 1,
    }
}

pub(super) fn display(n: u32, unit: &str) -> String {
    let n = i64::from(n) * scale(unit);
    let (days, hours, minutes, seconds) = (n / 86400, n / 3600 % 24, n / 60 % 60, n % 60);
    match unit {
        "YEAR_MONTH" => format!("'{}-{}'", n / 12, n % 12),
        "DAY_SECOND" => format!("'{days} {hours}:{minutes}:{seconds}'"),
        "DAY_MINUTE" => format!("'{days} {hours}:{minutes}'"),
        "DAY_HOUR" => format!("'{days} {hours}'"),
        "HOUR_SECOND" => format!("'{}:{minutes}:{seconds}'", n / 3600),
        "HOUR_MINUTE" => format!("'{}:{minutes}'", n / 3600),
        "MINUTE_SECOND" => format!("'{}:{seconds}'", n / 60),
        _ => n.to_string(),
    }
}
