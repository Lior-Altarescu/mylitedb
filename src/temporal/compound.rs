use super::*;

pub(crate) fn scales(unit: &str) -> Option<&'static [i64]> {
    Some(match unit {
        "YEAR_MONTH" => &[12, 1],
        "DAY_SECOND" => &[86400, 3600, 60, 1],
        "DAY_MINUTE" => &[86400, 3600, 60],
        "DAY_HOUR" => &[86400, 3600],
        "HOUR_SECOND" => &[3600, 60, 1],
        "HOUR_MINUTE" => &[3600, 60],
        "MINUTE_SECOND" => &[60, 1],
        "DAY_MICROSECOND" => &[86_400_000_000, 3_600_000_000, 60_000_000, 1_000_000, 1],
        "HOUR_MICROSECOND" => &[3_600_000_000, 60_000_000, 1_000_000, 1],
        "MINUTE_MICROSECOND" => &[60_000_000, 1_000_000, 1],
        "SECOND_MICROSECOND" => &[1_000_000, 1],
        _ => return None,
    })
}

// Short forms use the least significant fields, e.g. '2:30' DAY_SECOND
// means two minutes and thirty seconds.
pub(crate) fn interval(text: &str, unit: &str) -> Result<(i64, String)> {
    let scales = scales(unit).ok_or("1064 42000 Invalid interval unit")?;
    let invalid = || format!("1525 HY000 Incorrect INTERVAL value: '{text}'");
    let text = text.trim();
    let negative = text.starts_with('-');
    let unsigned = text.strip_prefix(['-', '+']).unwrap_or(text);
    let mut total = 0i64;
    let mut weights = scales.iter().rev();
    for (index, part) in unsigned
        .rsplit(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .enumerate()
    {
        let n = if index == 0 && unit.ends_with("_MICROSECOND") {
            let digits = &part[..part.len().min(6)];
            digits.parse::<i64>().map_err(|_| invalid())? * 10i64.pow(6 - digits.len() as u32)
        } else {
            part.parse::<i64>().map_err(|_| invalid())?
        };
        let factor = *weights.next().ok_or_else(invalid)?;
        total = total
            .checked_add(n.checked_mul(factor).ok_or_else(invalid)?)
            .ok_or_else(invalid)?;
    }
    let normalized = if unit == "YEAR_MONTH" {
        "MONTH"
    } else if unit.ends_with("_MICROSECOND") {
        "MICROSECOND"
    } else {
        "SECOND"
    };
    Ok((if negative { -total } else { total }, normalized.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compound_offsets_are_right_aligned() {
        for (s, unit, n) in [
            ("1 02:03:04", "DAY_SECOND", 93784),
            ("1 02:03", "DAY_MINUTE", 93780),
            ("1 02", "DAY_HOUR", 93600),
            ("-2:03", "HOUR_MINUTE", -7380),
            ("7", "MINUTE_SECOND", 7),
            ("2:30", "DAY_SECOND", 150),
        ] {
            assert_eq!(interval(s, unit).unwrap(), (n, "SECOND".into()));
        }
        assert_eq!(interval("1-2", "YEAR_MONTH").unwrap(), (14, "MONTH".into()));
        assert!(interval("9223372036854775807:1", "HOUR_SECOND").is_err());
        assert!(interval("1:2:3", "MINUTE_SECOND").is_err());
    }
}
