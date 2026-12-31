use super::*;
use bigdecimal::BigDecimal;
use time::{PlainDateTime, SignedDuration};

const BAD_ORDER: &str = "3587 HY000 Window '<unnamed window>' with RANGE N PRECEDING/FOLLOWING frame requires exactly one ORDER BY expression, of numeric or temporal type";

pub(super) enum Offset {
    Number(BigDecimal),
    Interval {
        amount: i64,
        unit: String,
        calendar: bool,
    },
}

impl Offset {
    pub(super) fn parse(expr: &Expr, args: &mut Args) -> Result<Self> {
        let (value, unit) = match expr {
            Expr::Interval(i) => (
                i.value.as_ref(),
                Some(
                    i.leading_field
                        .as_ref()
                        .ok_or("expected interval unit")?
                        .to_string(),
                ),
            ),
            _ => (expr, None),
        };
        let cell = match value {
            Expr::Value(ValueWithSpan {
                value: Literal::Number(n, _),
                ..
            }) => Cell::Text(n.clone()),
            Expr::Value(ValueWithSpan {
                value: Literal::SingleQuotedString(n),
                ..
            }) if unit.is_some() => Cell::Text(n.clone()),
            Expr::Value(ValueWithSpan {
                value: Literal::Placeholder(p),
                ..
            }) if p == "?" => Term::bind(value, &vec![], args)?.eval(&[])?,
            Expr::UnaryOp {
                op: UnaryOperator::Minus,
                ..
            } if unit.is_some() => return Err(INVALID_BOUND.into()),
            _ => return Err("expected a numeric or interval RANGE offset".into()),
        };
        if let Some(unit) = unit.as_deref().filter(|u| u.contains('_')) {
            require(cell != Cell::Null, INVALID_BOUND)?;
            let (amount, normalized) =
                temporal::compound::interval(&functions::string(&cell), unit)?;
            require(amount >= 0, INVALID_BOUND)?;
            return Ok(Self::Interval {
                amount,
                unit: normalized,
                calendar: unit.starts_with("DAY_") || unit == "YEAR_MONTH",
            });
        }
        let n = cell.big().map_err(|_| INVALID_BOUND)?;
        require(n >= BigDecimal::from(0), INVALID_BOUND)?;
        if let Some(unit) = unit {
            use bigdecimal::ToPrimitive;
            if unit == "SECOND" && !n.is_integer() {
                let micros = (n * BigDecimal::from(1_000_000))
                    .to_i64()
                    .ok_or(INVALID_BOUND)?;
                return Ok(Self::Interval {
                    amount: micros,
                    unit: "MICROSECOND".into(),
                    calendar: false,
                });
            }
            require(n.is_integer(), INVALID_BOUND)?;
            Ok(Self::Interval {
                amount: n.to_i64().ok_or(INVALID_BOUND)?,
                calendar: matches!(unit.as_str(), "DAY" | "WEEK" | "MONTH" | "QUARTER" | "YEAR"),
                unit,
            })
        } else {
            Ok(Self::Number(n))
        }
    }

    fn validate(&self, ty: RangeType) -> Result<()> {
        let temporal = ty == RangeType::Temporal;
        let number = ty == RangeType::Number;
        match self {
            Self::Number(_) => require(number, "3588 HY000 Window '<unnamed window>' with RANGE frame has ORDER BY expression of datetime type. Only INTERVAL bound value allowed."),
            Self::Interval { .. } => require(temporal, "3589 HY000 Window '<unnamed window>' with RANGE frame has ORDER BY expression of numeric type, INTERVAL bound value not allowed."),
        }
    }
}

// Resolve from declarations, including unchosen branches and empty inputs.
#[derive(Clone, Copy, PartialEq)]
enum RangeType {
    Number,
    Temporal,
}

fn range_type<'a>(term: &Term, kind: &impl Fn(usize) -> Option<&'a DataType>) -> Result<RangeType> {
    use RangeType::*;
    let declared = |ty: &DataType| {
        use DataType::*;
        if matches!(ty, Date | Datetime(_) | Timestamp(..) | Time(..)) {
            Ok(Temporal)
        } else if numbers::bounds(ty).is_some()
            || matches!(ty, Decimal(_) | Float(_) | Double(_) | DoublePrecision)
        {
            Ok(Number)
        } else {
            Err(BAD_ORDER.into())
        }
    };
    match term {
        Term::Field(index) => declared(kind(*index).ok_or(BAD_ORDER)?),
        Term::Cast(_, ty) => declared(ty),
        Term::Shift(..) => Ok(Temporal),
        Term::Binary(..) | Term::Not(_) | Term::IsNull(..) | Term::In(..) | Term::Round(..) => {
            Ok(Number)
        }
        Term::Const(
            Cell::Num(_) | Cell::Unsigned(_) | Cell::Fixed(_) | Cell::Wide(_) | Cell::Real(_),
        ) => Ok(Number),
        Term::Func(name, _)
            if matches!(
                name.as_str(),
                "ABS"
                    | "FLOOR"
                    | "CEIL"
                    | "CEILING"
                    | "YEAR"
                    | "MONTH"
                    | "DAY"
                    | "LENGTH"
                    | "CHAR_LENGTH"
            ) =>
        {
            Ok(Number)
        }
        Term::Func(name, _) if matches!(name.as_str(), "DATE" | "TIME") => Ok(Temporal),
        Term::Func(name, args) if name == "NULLIF" => range_type(&args[0], kind),
        Term::Func(name, args) if matches!(name.as_str(), "COALESCE" | "IFNULL" | "IF") => {
            branch_type(args.iter().skip(usize::from(name == "IF")), kind)
        }
        Term::Case(arms, default) => branch_type(
            arms.iter()
                .map(|(_, value)| value)
                .chain(std::iter::once(default.as_ref())),
            kind,
        ),
        _ => Err(BAD_ORDER.into()),
    }
}

fn branch_type<'a, 'b>(
    values: impl Iterator<Item = &'b Term>,
    kind: &impl Fn(usize) -> Option<&'a DataType>,
) -> Result<RangeType> {
    let mut result = None;
    for value in values {
        if matches!(value, Term::Const(Cell::Null)) {
            continue;
        }
        let ty = range_type(value, kind)?;
        require(result.is_none_or(|prior| prior == ty), BAD_ORDER)?;
        result = Some(ty);
    }
    result.ok_or_else(|| BAD_ORDER.into())
}

impl Window {
    fn offsets(&self) -> impl Iterator<Item = &Offset> {
        [&self.start, &self.end]
            .into_iter()
            .filter_map(|b| match b {
                Bound::Range(offset, _) => Some(offset),
                _ => None,
            })
    }

    pub(crate) fn validate_range<'a>(
        &self,
        kind: impl Fn(usize) -> Option<&'a DataType>,
    ) -> Result<()> {
        for offset in self.offsets() {
            let [(key, _)] = self.order.as_slice() else {
                return Err(BAD_ORDER.into());
            };
            offset.validate(range_type(&key.term, &kind)?)?;
        }
        Ok(())
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Null,
    Number(BigDecimal),
    Time(PlainDateTime),
    DateTime(PlainDateTime),
}

impl Key {
    fn from_cell(value: &Cell) -> Result<Self> {
        if value == &Cell::Null {
            return Ok(Self::Null);
        }
        if let Cell::Text(s) = value.raw() {
            if s.contains(':') && !s.contains(' ') {
                // Use a common midnight to order signed TIME durations past 24h.
                let (h, m, sec, ns) = temporal::parts(s.trim_start_matches('-'))?;
                let delta =
                    SignedDuration::seconds(h * 3600 + m * 60 + sec) + SignedDuration::nanoseconds(ns.into());
                let midnight = temporal::session_midnight();
                return Ok(Self::Time(if s.starts_with('-') {
                    midnight - delta
                } else {
                    midnight + delta
                }));
            }
            return Ok(Self::DateTime(temporal::datetime(&s)?));
        }
        Ok(Self::Number(value.big()?))
    }

    fn shift(&self, offset: &Offset, subtract: bool) -> Result<Self> {
        match (self, offset) {
            (Self::Null, _) => Ok(Self::Null),
            (Self::Number(n), Offset::Number(d)) => {
                Ok(Self::Number(if subtract { n - d } else { n + d }))
            }
            (
                Self::Time(t) | Self::DateTime(t),
                Offset::Interval {
                    amount,
                    unit,
                    calendar,
                },
            ) => {
                let n = if subtract { -*amount } else { *amount };
                let shifted = temporal::shift_datetime(*t, n, unit)?
                    .ok_or("1292 22007 Incorrect datetime value")?;
                // In 8.4 a calendar interval promotes TIME to a DATETIME
                // boundary beyond the duration keys. Newer profiles compare
                // both sides relative to the session's current date.
                Ok(
                    if matches!(self, Self::Time(_)) && !(*calendar && temporal::legacy_calendar())
                    {
                        Self::Time(shifted)
                    } else {
                        Self::DateTime(shifted)
                    },
                )
            }
            _ => Err(BAD_ORDER.into()),
        }
    }
}

pub(super) struct Keys {
    values: Vec<Key>,
    ascending: bool,
}

impl Keys {
    pub(super) fn new(
        w: &Window,
        order: &[(window_key::Values, bool)],
        len: usize,
    ) -> Result<Option<Self>> {
        if w.offsets().next().is_none() {
            return Ok(None);
        }
        let [(column, ascending)] = order else {
            return Err(BAD_ORDER.into());
        };
        Ok(Some(Self {
            values: (0..len)
                .map(|i| Key::from_cell(&column[i]))
                .collect::<Result<_>>()?,
            ascending: *ascending,
        }))
    }

    fn cmp(&self, a: &Key, b: &Key) -> std::cmp::Ordering {
        if self.ascending {
            a.cmp(b)
        } else {
            b.cmp(a)
        }
    }

    pub(super) fn compare(&self, a: usize, b: usize) -> std::cmp::Ordering {
        self.cmp(&self.values[a], &self.values[b])
    }

    pub(super) fn index(
        &self,
        ids: &[usize],
        i: usize,
        end: bool,
        offset: &Offset,
        preceding: bool,
    ) -> Result<usize> {
        let target = self.values[ids[i]].shift(offset, preceding == self.ascending)?;
        // Include every peer at either endpoint. End is exclusive.
        Ok(ids.partition_point(|&id| {
            let ord = self.cmp(&self.values[id], &target);
            ord.is_lt() || (end && ord.is_eq())
        }))
    }
}
