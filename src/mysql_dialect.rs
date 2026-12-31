// Preserve sqlparser's MySQL-specific branches while extending its expression grammar.
use sqlparser::ast::Value;
use sqlparser::{
    ast::{BinaryOperator as Op, Expr, Statement, UnaryOperator},
    dialect::{Dialect, MySqlDialect as Base},
    keywords::Keyword,
    parser::{Parser, ParserError},
    tokenizer::Token,
};
#[derive(Debug)]
pub(crate) struct MySqlDialect {}
impl Dialect for MySqlDialect {
    fn dialect(&self) -> std::any::TypeId {
        Base {}.dialect()
    }
    fn is_identifier_start(&self, ch: char) -> bool {
        Base {}.is_identifier_start(ch)
    }
    fn is_identifier_part(&self, ch: char) -> bool {
        Base {}.is_identifier_part(ch)
    }
    fn is_delimited_identifier_start(&self, ch: char) -> bool {
        Base {}.is_delimited_identifier_start(ch)
    }
    fn identifier_quote_style(&self, id: &str) -> Option<char> {
        Base {}.identifier_quote_style(id)
    }
    fn supports_string_literal_backslash_escape(&self) -> bool {
        true
    }
    fn supports_numeric_prefix(&self) -> bool {
        true
    }
    fn require_interval_qualifier(&self) -> bool {
        true
    }
    fn supports_limit_comma(&self) -> bool {
        true
    }
    fn supports_table_partitions(&self) -> bool {
        true
    }
    fn supports_set_names(&self) -> bool {
        true
    }
    fn supports_bitwise_shift_operators(&self) -> bool {
        true
    }
    fn supports_alter_column_position(&self) -> bool {
        true
    }
    fn supports_key_column_option(&self) -> bool {
        true
    }
    fn supports_create_table_select(&self) -> bool {
        true
    }
    fn parse_statement(&self, p: &mut Parser) -> Option<Result<Statement, ParserError>> {
        Base {}.parse_statement(p)
    }
    fn get_next_precedence(&self, p: &Parser) -> Option<Result<u8, ParserError>> {
        // Shifts bind between & (23) and + (30). MySQL ^ binds more
        // tightly than multiplication (40), below unary minus and ~.
        Some(Ok(match p.peek_token().token {
            Token::ShiftLeft | Token::ShiftRight => 25,
            Token::Caret => 42,
            // Extract the JSON value before applying unary or binary arithmetic.
            Token::Arrow | Token::LongArrow => 50,
            _ => return None,
        }))
    }
    fn parse_prefix(&self, p: &mut Parser) -> Option<Result<Expr, ParserError>> {
        // The tokenizer represents MySQL 0b literals as numeric-prefix
        // identifiers. Leave quoted names and ordinary identifiers alone.
        let bit_token = |t: Token| match t {
            Token::SingleQuotedByteStringLiteral(s) => Some(s),
            Token::Word(w) if w.quote_style.is_none() => w
                .value
                .strip_prefix("0b")
                .filter(|s| !s.is_empty() && s.bytes().all(|b| matches!(b, b'0' | b'1')))
                .map(str::to_owned),
            _ => None,
        };
        if let Token::Word(w) = p.peek_token().token {
            // sqlparser recognizes only single-field interval units. Limit
            // the extension to window bounds until scalar functions support them.
            if w.keyword == Keyword::INTERVAL {
                if let (Token::Word(unit), Token::Word(bound)) =
                    (p.peek_nth_token(2).token, p.peek_nth_token(3).token)
                {
                    let name = unit.value.to_ascii_uppercase();
                    if unit.quote_style.is_none()
                        && matches!(bound.keyword, Keyword::PRECEDING | Keyword::FOLLOWING)
                        && crate::temporal::compound::scales(&name).is_some()
                    {
                        use sqlparser::ast::{DateTimeField, Ident, Interval};
                        p.next_token();
                        return Some(p.parse_value().map(|value| {
                            p.next_token();
                            Expr::Interval(Interval {
                                value: Box::new(Expr::Value(value.into())),
                                leading_field: Some(DateTimeField::Custom(Ident::new(name))),
                                leading_precision: None,
                                last_field: None,
                                fractional_seconds_precision: None,
                            })
                        }));
                    }
                }
            }
            let introduced = w.quote_style.is_none() && w.value.eq_ignore_ascii_case("_binary");
            if introduced || w.value.starts_with("0b") {
                if let Some(bits) = bit_token(p.peek_nth_token(usize::from(introduced)).token) {
                    p.next_token();
                    let value = Value::SingleQuotedByteStringLiteral(bits);
                    return Some(Ok(if introduced {
                        p.next_token();
                        Expr::Prefixed {
                            prefix: sqlparser::ast::Ident::new(w.value),
                            value: Box::new(Expr::Value(value.into())),
                        }
                    } else {
                        Expr::Value(value.into())
                    }));
                }
            }
        }
        let op = match p.peek_token().token {
            Token::Tilde => UnaryOperator::BitwiseNot,
            Token::Minus => UnaryOperator::Minus,
            Token::Plus => UnaryOperator::Plus,
            _ => return None,
        };
        p.next_token();
        Some(p.parse_subexpr(43).map(|e| Expr::UnaryOp {
            op,
            expr: Box::new(e),
        }))
    }
    fn parse_infix(
        &self,
        p: &mut Parser,
        lhs: &Expr,
        precedence: u8,
    ) -> Option<Result<Expr, ParserError>> {
        let op = match p.peek_token().token {
            Token::ShiftLeft => Op::PGBitwiseShiftLeft,
            Token::ShiftRight => Op::PGBitwiseShiftRight,
            Token::Word(w) if w.keyword == Keyword::DIV => Op::MyIntegerDivide,
            _ => return None,
        };
        p.next_token();
        Some(p.parse_subexpr(precedence).map(|rhs| Expr::BinaryOp {
            left: Box::new(lhs.clone()),
            op,
            right: Box::new(rhs),
        }))
    }
}
