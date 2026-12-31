pub(crate) mod arithmetic;
pub(crate) mod compound;
mod days;
mod duration;
mod epoch;
pub(crate) mod format;
mod period;
mod week;
mod zones;
use super::*;
use time::{Date, PlainDateTime, SignedDuration};
pub(crate) use zones::Zone;
use Cell::*;
const BAD: &str = "1292 22007 Incorrect datetime value";
fn calendar_date(year: i32, month: u32, day: u32) -> Option<Date> {
    Date::from_calendar_date(
        year,
        time::Month::try_from(u8::try_from(month).ok()?).ok()?,
        day.try_into().ok()?,
    )
    .ok()
}

pub(crate) fn from_micros(us: i64) -> Option<PlainDateTime> {
    let utc = time::UtcDateTime::from_unix_timestamp_nanos(i128::from(us) * 1000).ok()?;
    Some(utc.date().with_time(utc.time()))
}

pub(crate) fn seconds_of_day(dt: PlainDateTime) -> u32 {
    u32::from(dt.hour()) * 3600 + u32::from(dt.minute()) * 60 + u32::from(dt.second())
}

pub(crate) fn sql_datetime(dt: PlainDateTime, precision: u32) -> String {
    let mut text = format!(
        "{} {:02}:{:02}:{:02}",
        dt.date(),
        dt.hour(),
        dt.minute(),
        dt.second()
    );
    if precision > 0 {
        text.push_str(&format!(
            ".{:0width$}",
            dt.nanosecond() / 10u32.pow(9 - precision),
            width = precision as usize
        ));
    }
    text
}

fn display_datetime(dt: PlainDateTime) -> String {
    let precision = match dt.nanosecond() {
        0 => 0,
        n if n % 1_000_000 == 0 => 3,
        n if n % 1_000 == 0 => 6,
        _ => 9,
    };
    sql_datetime(dt, precision)
}

pub(super) fn date(t: &str) -> Result<Date> {
    let (year, month, day) = if t.len() == 8 && t.bytes().all(|c| c.is_ascii_digit()) {
        (&t[..4], &t[4..6], &t[6..])
    } else {
        let (year, rest) = t.split_once('-').ok_or(BAD)?;
        let (month, day) = rest.split_once('-').ok_or(BAD)?;
        require(month.len() <= 2 && day.len() <= 2, BAD)?;
        (year, month, day)
    };
    require(
        [year, month, day]
            .iter()
            .all(|s| s.bytes().all(|c| c.is_ascii_digit())),
        BAD,
    )?;
    let d = calendar_date(
        year.parse().map_err(|_| BAD)?,
        month.parse().map_err(|_| BAD)?,
        day.parse().map_err(|_| BAD)?,
    )
    .ok_or(BAD)?;
    require((1000..=9999).contains(&d.year()), BAD)?;
    Ok(d)
}
pub(super) fn fraction_width(t: &str) -> u32 {
    t.split_once('.').map_or(0, |(_, s)| {
        s.bytes().take_while(u8::is_ascii_digit).take(6).count() as u32
    })
}
pub(super) fn parts(t: &str) -> Result<(i64, i64, i64, u32)> {
    let (t, frac) = t.split_once('.').unwrap_or((t, ""));
    require(
        frac.len() <= 9 && frac.bytes().all(|b| b.is_ascii_digit()),
        BAD,
    )?;
    let mut pieces = t.split(':');
    let mut part = || pieces.next().ok_or(BAD)?.parse::<i64>().map_err(|_| BAD);
    let (h, m, s) = (part()?, part()?, part()?);
    require(
        pieces.next().is_none()
            && (0..839).contains(&h)
            && (0..60).contains(&m)
            && (0..60).contains(&s),
        BAD,
    )?;
    Ok((h, m, s, format!("{frac:0<9}").parse().map_err(|_| BAD)?))
}
pub(super) fn datetime(t: &str) -> Result<PlainDateTime> {
    let (local, displacement) = parse_datetime(t)?;
    let local = match displacement {
        Some(delta) => ZONE.get().local(local - delta),
        None => local,
    };
    require((1000..=9999).contains(&local.year()), BAD)?;
    Ok(local)
}
fn parse_datetime(t: &str) -> Result<(PlainDateTime, Option<SignedDuration>)> {
    if t.len() == 14 && t.bytes().all(|c| c.is_ascii_digit()) {
        let d = date(&t[..8])?
            .with_hms(
                t[8..10].parse().map_err(|_| BAD)?,
                t[10..12].parse().map_err(|_| BAD)?,
                t[12..].parse().map_err(|_| BAD)?,
            )
            .map_err(|_| BAD)?;
        return Ok((d, None));
    }
    let (d, t) = t.split_once([' ', 'T']).unwrap_or((t, "00:00:00"));
    // A literal displacement is exactly ±HH:MM. Interpret it in the
    // current session before applying the target column's storage rules.
    let (time, delta) = if let Some(i) = t.find(['+', '-']) {
        let (time, zone) = t.split_at(i);
        require(
            zone.len() == 6 && zone.as_bytes()[3] == b':' && zone != "-00:00",
            BAD,
        )?;
        (
            time,
            Some(SignedDuration::minutes(offset(zone).ok_or(BAD)?)),
        )
    } else {
        (t, None)
    };
    let (h, m, s, n) = parts(time)?;
    let local = date(d)?
        .with_hms_nano(h.try_into().map_err(|_| BAD)?, m as u8, s as u8, n)
        .map_err(|_| BAD)?;
    Ok((local, delta))
}
pub(super) fn normalize(kind: &DataType, t: &str) -> Result<String> {
    let p = match kind {
        DataType::Date => return Ok(date(t)?.to_string()),
        DataType::Time(p, _) | DataType::Timestamp(p, _) | DataType::Datetime(p) => p.unwrap_or(0),
        _ => return Err(BAD.into()),
    };
    require(p <= 6, "1426 42000 Too-big precision")?;
    let unit = 10u32.pow(9 - p as u32);
    let rounding = if TRUNCATE.get() { 0 } else { unit / 2 };
    let suffix = |ns: u32| {
        if p == 0 {
            String::new()
        } else {
            format!(".{:0width$}", ns / unit, width = p as usize)
        }
    };
    if matches!(kind, DataType::Time(..)) {
        let (h, m, s, n) = parts(t.strip_prefix('-').unwrap_or(t))?;
        let n = (n + rounding) / unit * unit;
        let seconds = h * 3600 + m * 60 + s + (n / 1000000000) as i64;
        // TIME ends at exactly ±838:59:59, even with fractional precision.
        require(
            seconds < 3020399 || (seconds == 3020399 && n % 1_000_000_000 == 0),
            BAD,
        )?;
        return Ok(format!(
            "{}{:02}:{:02}:{:02}{}",
            if t.starts_with('-') && (seconds != 0 || n != 0) {
                "-"
            } else {
                ""
            },
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60,
            suffix(n % 1000000000)
        ));
    }
    let timestamp = matches!(kind, DataType::Timestamp(..));
    let (local, displacement) = parse_datetime(t)?;
    let mut d = match (timestamp, displacement) {
        (true, Some(delta)) => local - delta,
        (true, None) => ZONE.get().utc(local, true)?,
        (false, Some(delta)) => ZONE.get().local(local - delta),
        (false, None) => local,
    };
    d += SignedDuration::nanoseconds(rounding as i64);
    require((1000..=9999).contains(&d.year()), BAD)?;
    if timestamp {
        require(
            (1..=2147483647).contains(&d.assume_utc().unix_timestamp()),
            BAD,
        )?;
    }
    Ok(format!("{}{}", sql_datetime(d, 0), suffix(d.nanosecond())))
}
pub(super) fn arity(name: &str) -> Option<usize> {
    match name {
        "TO_DAYS" | "TO_SECONDS" | "FROM_DAYS" | "WEEK" | "YEARWEEK" | "WEEKOFYEAR" | "YEAR"
        | "MONTH" | "DAY" | "DAYOFMONTH" | "DAYOFYEAR" | "DAYOFWEEK" | "WEEKDAY" | "QUARTER"
        | "DATE" | "HOUR" | "MINUTE" | "SECOND" | "MICROSECOND" | "LAST_DAY" => Some(1),
        "FROM_UNIXTIME" | "UNIX_TIMESTAMP" | "TIME_TO_SEC" | "SEC_TO_TIME" | "DAYNAME"
        | "MONTHNAME" => Some(1),
        "MAKETIME" | "TIMESTAMPDIFF" | "TIMESTAMPADD" | "CONVERT_TZ" => Some(3),
        "PERIOD_ADD" | "PERIOD_DIFF" | "MAKEDATE" | "DATEDIFF" | "ADDDATE" | "SUBDATE"
        | "DATE_FORMAT" | "TIME_FORMAT" => Some(2),
        _ => None,
    }
}
pub(super) fn eval(name: &str, a: &[Cell]) -> Result<Cell> {
    if matches!(name, "WEEK" | "YEARWEEK" | "WEEKOFYEAR") {
        let Some(dt) = days::read(&a[0], false) else {
            return Ok(Null);
        };
        let (default_mode, version) = CALENDAR.get();
        let legacy = version.is_mysql8();
        let mode = match a.get(1) {
            None if name == "WEEKOFYEAR" => 3,
            None if name == "WEEK" => i64::from(default_mode),
            Some(Null) if !legacy => return Ok(Num(0)),
            None | Some(Null) => 0,
            Some(v) => days::integer(v),
        };
        // On newer servers a negative signed mode uses the calendar
        // year and a zero-based Sunday week even for YEARWEEK.
        if !legacy && (mode as i32) < 0 {
            let year = if name == "YEARWEEK" {
                i64::from(dt.year()) * 100
            } else {
                0
            };
            return Ok(Num(year + week::number(dt.date(), 0, false)));
        }
        return Ok(Num(week::number(dt.date(), mode, name == "YEARWEEK")));
    }
    if a.contains(&Null) {
        return Ok(Null);
    }
    if matches!(name, "PERIOD_ADD" | "PERIOD_DIFF" | "MAKEDATE") {
        return period::eval(name, a);
    }
    if matches!(name, "TIME_FORMAT" | "DATE_FORMAT") {
        return Ok(format::eval(&a[0], &a[1], name == "TIME_FORMAT").map_or(Null, Text));
    }
    if name == "FROM_DAYS" {
        return Ok(days::from_number(&a[0]));
    }
    if matches!(name, "TO_DAYS" | "TO_SECONDS") {
        return Ok(days::to_number(&a[0], name == "TO_SECONDS"));
    }
    if name == "FROM_UNIXTIME" {
        return epoch::from_unix(a);
    }
    match name {
        "MAKETIME" => return Ok(duration::make(a)),
        "SEC_TO_TIME" => return Ok(duration::from_seconds(&a[0])),
        "TIME_TO_SEC" => return Ok(duration::to_seconds(&a[0])),
        _ => {}
    }
    if name == "TIMESTAMPDIFF" || name == "TIMESTAMPADD" {
        let Text(unit) = &a[0] else {
            return Err(BAD.into());
        };
        if name == "TIMESTAMPADD" {
            return interval(a[2].clone(), a[1].clone(), unit, false);
        }
        let (Ok(start), Ok(end)) = (
            datetime(&functions::string(&a[1])),
            datetime(&functions::string(&a[2])),
        ) else {
            return Ok(Null);
        };
        return difference(unit, start, end).map(Num);
    }
    let text;
    let t = match &a[0] {
        Num(n) => {
            text = n.to_string();
            &text
        }
        Text(t) => t,
        _ => return Err(BAD.into()),
    };
    if matches!(name, "HOUR" | "MINUTE" | "SECOND" | "MICROSECOND") {
        let (h, m, s, n) = parts(
            t.split_once(' ')
                .map_or(t.as_str(), |(_, t)| t)
                .trim_start_matches('-'),
        )?;
        return Ok(Num(match name {
            "HOUR" => h,
            "MINUTE" => m,
            "SECOND" => s,
            _ => (n / 1000) as i64,
        }));
    }
    if matches!(name, "CONVERT_TZ" | "UNIX_TIMESTAMP") {
        return epoch::convert(name, t, a);
    }
    let Ok(dt) = datetime(t) else { return Ok(Null) };
    let d = dt.date();
    Ok(match name {
        "DAYNAME" => Text(d.weekday().to_string()),
        "MONTHNAME" => Text(d.month().to_string()),
        "YEAR" => Num(d.year() as i64),
        "MONTH" => Num(d.month() as i64),
        "QUARTER" => Num(((d.month() as u8 - 1) / 3 + 1) as i64),
        "DAY" | "DAYOFMONTH" => Num(d.day() as i64),
        "DAYOFYEAR" => Num(d.ordinal() as i64),
        "DAYOFWEEK" => Num(d.weekday().number_from_sunday() as i64),
        "WEEKDAY" => Num(d.weekday().number_days_from_monday() as i64),
        "DATE" => Text(d.to_string()),
        "LAST_DAY" => Text(
            d.replace_day(d.month().length(d.year()))
                .map_err(|_| BAD)?
                .to_string(),
        ),
        "DATEDIFF" => {
            let Text(other) = &a[1] else {
                return Err(BAD.into());
            };
            Num((d - datetime(other)?.date()).whole_days())
        }
        _ => {
            let Num(days) = a[1] else {
                return Err(BAD.into());
            };
            let delta = SignedDuration::seconds(days.checked_mul(86_400).ok_or(BAD)?);
            let dt = if name == "ADDDATE" {
                dt.checked_add(delta)
            } else {
                dt.checked_sub(delta)
            }
            .ok_or(BAD)?;
            Text(if t.len() > 10 {
                display_datetime(dt)
            } else {
                dt.date().to_string()
            })
        }
    })
}

pub(super) fn valid_event_time(local: PlainDateTime) -> bool {
    matches!(ZONE.get().utc(local, false).and_then(|utc| epoch::unix(utc, 0)), Ok(Num(n)) if n > 0)
}

pub(super) fn shift_datetime(
    dt: PlainDateTime,
    n: i64,
    unit: &str,
) -> Result<Option<PlainDateTime>> {
    let new = match unit {
        "MICROSECOND" => dt.checked_add(SignedDuration::microseconds(n)),
        "YEAR" | "QUARTER" | "MONTH" => {
            let scale = match unit {
                "YEAR" => 12,
                "QUARTER" => 3,
                _ => 1,
            };
            let index = i64::from(dt.year()) * 12 + dt.month() as i64 - 1;
            let Some(target) = n.checked_mul(scale).and_then(|m| index.checked_add(m)) else {
                return Ok(None);
            };
            let Ok(year) = i32::try_from(target.div_euclid(12)) else {
                return Ok(None);
            };
            let month = time::Month::try_from((target.rem_euclid(12) + 1) as u8).unwrap();
            // MySQL clamps the original day to the end of the target month.
            Date::from_calendar_date(year, month, dt.day().min(month.length(year)))
                .ok()
                .map(|day| day.with_time(dt.time()))
        }
        _ => {
            let multiplier = match unit {
                "DAY" => 86400,
                "HOUR" => 3600,
                "MINUTE" => 60,
                "SECOND" => 1,
                "WEEK" => 604800,
                _ => return Err("unsupported interval".into()),
            };
            dt.checked_add(SignedDuration::seconds(
                n.checked_mul(multiplier).ok_or(BAD)?,
            ))
        }
    };
    Ok(new)
}

pub(super) fn interval(value: Cell, amount: Cell, unit: &str, subtract: bool) -> Result<Cell> {
    if value == Null || amount == Null {
        return Ok(Null);
    }
    let (Text(t), Num(mut n)) = (value.raw(), amount) else {
        return Err(BAD.into());
    };
    if subtract {
        n = n.checked_neg().ok_or(BAD)?;
    }
    let dt = datetime(&t)?;
    let new = shift_datetime(dt, n, unit)?;
    Ok(match new {
        Some(d) if (1000..=9999).contains(&d.year()) => Text(if unit == "MICROSECOND" {
            sql_datetime(d, 6)
        } else if matches!(t.len(), 8 | 10) && !matches!(unit, "HOUR" | "MINUTE" | "SECOND") {
            d.date().to_string()
        } else {
            display_datetime(d)
        }),
        _ => Null,
    })
}

// Read the host clock lazily once per top-level statement. Nested triggers and
// multiple rows in a batch INSERT must see the same timestamp.
thread_local! {static START:std::cell::Cell<Option<PlainDateTime>>=const{std::cell::Cell::new(None)};}
thread_local! {static TRUNCATE:std::cell::Cell<bool>=const{std::cell::Cell::new(false)};}
pub(crate) fn truncate_fraction(mode: Option<&str>) -> bool {
    mode.is_some_and(|s| s.contains("TIME_TRUNCATE_FRACTIONAL"))
}

// Functions and triggers inherit the current clock and zone, but run
// conversions under their creation-time fractional seconds mode.
pub(crate) fn with_truncation<T>(truncate: bool, run: impl FnOnce() -> T) -> T {
    let previous = TRUNCATE.replace(truncate);
    let value = run();
    TRUNCATE.set(previous);
    value
}
thread_local! {
    static CALENDAR: std::cell::Cell<(u8, Version)> = const { std::cell::Cell::new((0, Version::V84)) };
}
pub(crate) fn legacy_calendar() -> bool {
    CALENDAR.get().1.is_mysql8()
}

pub(crate) fn session_midnight() -> PlainDateTime {
    ZONE.get().local(clock()).date().midnight()
}

pub(crate) fn begin_statement(
    zone: Option<&str>,
    mode: Option<&str>,
    week_format: u8,
    version: Version,
) {
    CALENDAR.set((week_format, version));
    TRUNCATE.set(truncate_fraction(mode));
    ZONE.set(zone.and_then(Zone::find).unwrap_or(Zone::UTC));
    START.with(|t| t.set(None))
}
pub(crate) fn wall_millis() -> i64 {
    #[cfg(target_arch = "wasm32")]
    let ms = {
        #[wasm_bindgen]
        extern "C" {
            #[wasm_bindgen(js_namespace=Date,js_name=now)]
            fn millis() -> f64;
        }
        millis() as i64
    };
    #[cfg(not(target_arch = "wasm32"))]
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    ms
}
pub(crate) fn clock() -> PlainDateTime {
    START.with(|t| {
        if let Some(d) = t.get() {
            return d;
        }
        let ms = wall_millis();
        let d = ms
            .checked_mul(1000)
            .and_then(from_micros)
            .unwrap_or_else(|| from_micros(0).unwrap());
        t.set(Some(d));
        d
    })
}
pub(super) fn current(e: &Expr) -> Option<Result<Term>> {
    let (name, args) = match e {
        Expr::Function(f) => (f.name.to_string().to_ascii_uppercase(), Some(&f.args)),
        Expr::Identifier(i)
            if i.quote_style.is_none()
                && matches!(
                    i.value.to_ascii_uppercase().as_str(),
                    "CURRENT_TIMESTAMP" | "CURRENT_DATE" | "CURRENT_TIME"
                ) =>
        {
            (i.value.to_ascii_uppercase(), None)
        }
        _ => return None,
    };
    if name == "UNIX_TIMESTAMP"
        && matches!(args, Some(FunctionArguments::List(l)) if l.args.is_empty())
    {
        return Some(Ok(Term::Clock(name, 0)));
    }
    if !matches!(
        name.as_str(),
        "NOW"
            | "CURDATE"
            | "CURTIME"
            | "CURRENT_DATE"
            | "CURRENT_TIME"
            | "CURRENT_TIMESTAMP"
            | "UTC_TIMESTAMP"
            | "UTC_DATE"
            | "UTC_TIME"
    ) {
        return None;
    }
    let p = match args {
        None | Some(FunctionArguments::None) => Some(0),
        Some(FunctionArguments::List(l)) => match l.args.as_slice() {
            [] => Some(0),
            [FunctionArg::Unnamed(FunctionArgExpr::Expr(Expr::Value(ValueWithSpan {
                value: Literal::Number(n, _),
                ..
            })))] => n.parse::<u32>().ok(),
            _ => None,
        },
        _ => None,
    };
    Some(
        p.filter(|&p| p <= 6)
            .map(|p| Term::Clock(name, p))
            .ok_or("1426 42000 Invalid timestamp precision".into()),
    )
}
pub(super) fn current_value(name: &str, p: u32) -> Cell {
    if name == "UNIX_TIMESTAMP" {
        return Num(clock().assume_utc().unix_timestamp());
    }
    let d = if name.starts_with("UTC_") {
        clock()
    } else {
        ZONE.get().local(clock())
    };
    if matches!(name, "CURRENT_DATE" | "UTC_DATE" | "CURDATE") {
        return Text(d.date().to_string());
    }
    let mut out = if matches!(name, "CURRENT_TIME" | "UTC_TIME" | "CURTIME") {
        format!("{:02}:{:02}:{:02}", d.hour(), d.minute(), d.second())
    } else {
        sql_datetime(d, 0)
    };
    if p > 0 {
        out.push_str(&format!(
            ".{:0width$}",
            d.nanosecond() / 10u32.pow(9 - p),
            width = p as usize
        ));
    }
    Text(out)
}

thread_local! {static ZONE:std::cell::Cell<Zone>=const{std::cell::Cell::new(Zone::UTC)};}
pub(crate) fn offset(label: &str) -> Option<i64> {
    if label.trim_end_matches(' ').eq_ignore_ascii_case("SYSTEM") {
        return Some(0);
    }
    if !matches!(label.as_bytes().first(), Some(b'+' | b'-')) {
        return None;
    }
    let (h, m) = label[1..].split_once(':')?;
    if m.is_empty() || !h.bytes().chain(m.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h = if h.is_empty() {
        0
    } else {
        h.parse::<u8>().ok()? as i64
    };
    let m = m.parse::<u8>().ok()? as i64;
    let minutes = (60 * h + m) * if label.starts_with('-') { -1 } else { 1 };
    (m < 60 && (-839..=840).contains(&minutes)).then_some(minutes)
}
pub(super) fn session_zone(value: &str) -> Result<String> {
    if let Some(Zone::Named(name, _)) = Zone::find(value) {
        return Ok(name.into());
    }
    let n = offset(value)
        .ok_or_else(|| format!("1298 HY000 Unknown or incorrect time zone: '{value}'"))?;
    if value.trim_end_matches(' ').eq_ignore_ascii_case("SYSTEM") {
        return Ok("SYSTEM".into());
    }
    Ok(format!(
        "{}{:02}:{:02}",
        if n < 0 { '-' } else { '+' },
        n.abs() / 60,
        n.abs() % 60
    ))
}
pub(crate) fn timestamp_epoch(utc: &str) -> Result<Cell> {
    epoch::unix(datetime(utc)?, fraction_width(utc))
}
pub(crate) fn display_timestamp(utc: &str) -> String {
    if let Ok(dt) = datetime(utc) {
        format!(
            "{}{}",
            sql_datetime(ZONE.get().local(dt), 0),
            utc.get(19..).unwrap_or("")
        )
    } else {
        utc.into()
    }
}

fn difference(unit: &str, start: PlainDateTime, end: PlainDateTime) -> Result<i64> {
    // Calendar units count complete anniversaries. Sub-month units use elapsed time.
    if matches!(unit, "YEAR" | "QUARTER" | "MONTH") {
        let (lo, hi, sign) = if start <= end {
            (start, end, 1)
        } else {
            (end, start, -1)
        };
        let months = i64::from(hi.year() - lo.year()) * 12 + i64::from(hi.month() as u8)
            - i64::from(lo.month() as u8)
            - i64::from((hi.day(), hi.time()) < (lo.day(), lo.time()));
        return Ok(sign * months
            / match unit {
                "YEAR" => 12,
                "QUARTER" => 3,
                _ => 1,
            });
    }
    let duration = end - start;
    Ok(match unit {
        "MICROSECOND" => duration.whole_microseconds().try_into().map_err(|_| BAD)?,
        "SECOND" => duration.whole_seconds(),
        "MINUTE" => duration.whole_minutes(),
        "HOUR" => duration.whole_hours(),
        "DAY" => duration.whole_days(),
        "WEEK" => duration.whole_weeks(),
        _ => return Err("1064 42000 Unknown interval unit".into()),
    })
}
