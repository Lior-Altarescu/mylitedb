// Extend the MySQL dialect at comparison precedence so the parser handles
// nested expressions, parameters and boolean operators on either side.
use super::word;
use sqlparser::{
    ast::{BinaryOperator, Expr, Statement},
    dialect::{Dialect, MySqlDialect, Precedence},
    parser::{Parser, ParserError},
    tokenizer::Token,
};

#[derive(Debug)]
pub(super) struct MemberDialect;

fn member(p: &Parser) -> bool {
    word(&p.peek_token().token) == "MEMBER" && word(&p.peek_nth_token(1).token) == "OF"
}

impl Dialect for MemberDialect {
    fn dialect(&self) -> std::any::TypeId {
        std::any::TypeId::of::<MySqlDialect>()
    }
    fn is_identifier_start(&self, c: char) -> bool {
        MySqlDialect {}.is_identifier_start(c)
    }
    fn is_identifier_part(&self, c: char) -> bool {
        MySqlDialect {}.is_identifier_part(c)
    }
    fn supports_limit_comma(&self) -> bool {
        true
    }
    fn supports_create_table_select(&self) -> bool {
        true
    }
    fn require_interval_qualifier(&self) -> bool {
        true
    }
    fn parse_statement(&self, p: &mut Parser) -> Option<Result<Statement, ParserError>> {
        MySqlDialect {}.parse_statement(p)
    }
    fn get_next_precedence(&self, p: &Parser) -> Option<Result<u8, ParserError>> {
        member(p).then(|| Ok(self.prec_value(Precedence::Eq)))
    }
    fn parse_infix(
        &self,
        p: &mut Parser,
        left: &Expr,
        precedence: u8,
    ) -> Option<Result<Expr, ParserError>> {
        if !member(p) {
            return MySqlDialect {}.parse_infix(p, left, precedence);
        }
        p.next_token();
        p.next_token();
        Some((|| {
            p.expect_token(&Token::LParen)?;
            let right = p.parse_expr()?;
            p.expect_token(&Token::RParen)?;
            Ok(Expr::BinaryOp {
                left: Box::new(left.clone()),
                op: BinaryOperator::Custom("MEMBER OF".into()),
                right: Box::new(Expr::Nested(Box::new(right))),
            })
        })())
    }
}
