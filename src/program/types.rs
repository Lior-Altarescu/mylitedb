use super::*;

#[derive(Clone)]
pub(crate) struct Signature {
    pub inputs: Vec<VariableType>,
    pub output: VariableType,
}

#[derive(Clone, Copy)]
pub(crate) enum VariableType {
    Integer(integer::IntegerType),
    Decimal(decimal::DecimalType),
    Temporal(dates::TemporalType),
    Varchar(usize, Option<&'static str>),
    Char(usize, Option<&'static str>),
    Text(Option<&'static str>),
    Binary { size: usize, fixed: bool },
    Json,
}

fn text_options(tokens: &[Token]) -> Result<(Option<&'static str>, &[Token])> {
    let (charset, rest) = match tokens {
        [c, s, name, tail @ ..] if word(c) == "CHARACTER" && word(s) == "SET" => (Some(name), tail),
        [c, name, tail @ ..] if word(c) == "CHARSET" => (Some(name), tail),
        _ => (None, tokens),
    };
    let Some(name) = charset else {
        if let [c, name, tail @ ..] = rest {
            if word(c) == "COLLATE" {
                return Ok((Some(collation::resolve(&ident(name)?)?), tail));
            }
        }
        return Ok((None, rest));
    };
    let name = ident(name)?;
    let charset = schema::server_charset(&name)
        .ok_or_else(|| format!("1115 42000 Unknown character set: '{name}'"))?;
    let default = schema::server_collation(charset);
    if let [c, name, tail @ ..] = rest {
        if word(c) == "COLLATE" {
            let name = ident(name)?;
            if name == default {
                return Ok((Some(default), tail));
            }
            let mode = collation::resolve(&name)?;
            require(
                mode.split('_').next() == Some(charset),
                "1253 42000 Collation does not match character set",
            )?;
            return Ok((Some(mode), tail));
        }
    }
    Ok((Some(default), rest))
}

impl VariableType {
    pub(super) fn parse<'a>(ty: &Token, rest: &'a [Token]) -> Result<(Self, &'a [Token])> {
        match word(ty).as_str() {
            "DECIMAL" | "NUMERIC" | "DEC" | "FIXED" => {
                let (ty, rest) = decimal::DecimalType::parse(rest)?;
                Ok((Self::Decimal(ty), rest))
            }
            name @ ("DATE" | "TIME" | "DATETIME" | "TIMESTAMP" | "YEAR") => {
                let (ty, rest) = dates::TemporalType::parse(name, rest)?;
                Ok((Self::Temporal(ty), rest))
            }
            name @ ("VARCHAR" | "CHAR" | "BINARY" | "VARBINARY") => {
                let (size, tail) = match rest {
                    [Token::LParen, Token::Number(size, _), Token::RParen, tail @ ..] => {
                        (size.parse::<usize>().map_err(|_| "invalid length")?, tail)
                    }
                    _ if matches!(name, "CHAR" | "BINARY") => (1, rest),
                    _ => return Err("1064 42000 Expected length".into()),
                };
                let fixed = matches!(name, "CHAR" | "BINARY");
                require(
                    size <= if fixed { 255 } else { 65535 },
                    "1074 42000 Column length too big",
                )?;
                if matches!(name, "BINARY" | "VARBINARY") {
                    return Ok((Self::Binary { size, fixed }, tail));
                }
                let (mode, tail) = text_options(tail)?;
                let width = match mode.and_then(|m| m.split('_').next()) {
                    Some("utf8mb3") => 3,
                    Some("latin1" | "ascii") => 1,
                    _ => 4,
                };
                require(size * width <= 65535, "1074 42000 Column length too big")?;
                Ok((
                    if fixed {
                        Self::Char(size, mode)
                    } else {
                        Self::Varchar(size, mode)
                    },
                    tail,
                ))
            }
            "TEXT" => {
                let (mode, tail) = text_options(rest)?;
                Ok((Self::Text(mode), tail))
            }
            "JSON" => Ok((Self::Json, rest)),
            _ => {
                let (ty, rest) = integer::IntegerType::parse(ty, rest)?;
                Ok((Self::Integer(ty), rest))
            }
        }
    }

    pub(crate) fn convert(
        self,
        value: Cell,
        input: bool,
        relaxed: bool,
        warnings: &mut Vec<(u16, String)>,
    ) -> Result<Cell> {
        if value == Cell::Null {
            return Ok(value);
        }
        if let Self::Json = self {
            return table::cast(value, &DataType::JSON);
        }
        if let Self::Integer(ty) = self {
            return ty.convert(value, relaxed, warnings);
        }
        if let Self::Decimal(ty) = self {
            return ty.convert(value, relaxed, warnings);
        }
        if let Self::Temporal(ty) = self {
            return ty.convert(value, relaxed, warnings);
        }
        if let Self::Binary { size, fixed } = self {
            let mut bytes = match value {
                Cell::Bytes(b) => b,
                _ => functions::string(&value).into_bytes(),
            };
            if bytes.len() > size {
                require(
                    relaxed,
                    "1406 22001 Data too long for binary routine variable",
                )?;
                warnings.push((1265, "Data truncated for routine variable".into()));
                bytes.truncate(size);
            }
            if fixed {
                bytes.resize(size, 0);
            }
            return Ok(Cell::Bytes(bytes));
        }
        let mut text = functions::string(&value);
        // VARCHAR counts Unicode characters. TEXT limits the encoded bytes.
        let end = match self {
            Self::Varchar(size, _) | Self::Char(size, _) => {
                text.char_indices().nth(size).map(|(i, _)| i)
            }
            Self::Text(_) if text.len() > 65535 => {
                let mut end = 65535;
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                Some(end)
            }
            _ => None,
        };
        if let Some(end) = end {
            if !relaxed {
                if !input {
                    return Err("1265 01000 Data truncated for routine variable".into());
                }
                require(
                    text[end..].bytes().all(|c| c == b' '),
                    "1406 22001 Data too long for routine parameter",
                )?;
            }
            warnings.push((1265, "Data truncated for routine variable".into()));
            text.truncate(end);
        }
        if matches!(self, Self::Char(..)) {
            text.truncate(text.trim_end_matches(' ').len());
        }
        match self {
            Self::Varchar(_, Some(mode)) | Self::Char(_, Some(mode)) | Self::Text(Some(mode)) => {
                match collation::convert(Cell::Text(text), mode)? {
                    Cell::Collated(label) if label.collation != mode => {
                        Ok(collation::Label::make(label.raw, mode))
                    }
                    converted => Ok(converted),
                }
            }
            _ => Ok(Cell::Text(text)),
        }
    }

    pub(crate) fn metadata(self, version: Version, charset: u16, out: bool) -> Value {
        let (ty, length, flags) = match self {
            Self::Temporal(t) => {
                return t.metadata(charset, out || !matches!(version, Version::V84))
            }
            Self::Decimal(d) => return d.metadata(),
            Self::Integer(i) => {
                let (ty, length, flags) = i.metadata();
                return json!({"type":ty, "length":length, "flags":flags, "charset":63});
            }
            Self::Json => return json!({"type":245, "length":u32::MAX, "flags":144, "charset":63}),
            Self::Binary { size, fixed } => {
                let ty = if fixed { 254 } else { 253 };
                return json!({"type":ty, "length":size, "flags":128, "charset":63});
            }
            Self::Varchar(size, _) => (253, size * 4, 0),
            Self::Char(size, _) => (254, size * 4, 0),
            Self::Text(_) => (252, if out { 65535 } else { 65535 * 4 }, 16),
        };
        json!({"type":ty, "length":length, "flags":flags, "charset":if out {63} else {charset}})
    }
}
