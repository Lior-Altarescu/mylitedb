use super::*;
use std::{cell::OnceCell, ops::Index, rc::Rc};

// Inherited windows share a bound term, including its parameter values and
// the results of volatile expressions. Evaluate only after WHERE and HAVING.
pub(super) struct WindowKey {
    pub term: Term,
    cache: OnceCell<Result<Vec<Cell>>>,
}

pub(super) enum Values<'a> {
    Column(&'a [Row], usize),
    Computed(&'a [Cell]),
}

impl Index<usize> for Values<'_> {
    type Output = Cell;
    fn index(&self, i: usize) -> &Cell {
        match self {
            Self::Column(rows, field) => &rows[i][*field],
            Self::Computed(values) => &values[i],
        }
    }
}

impl WindowKey {
    pub fn bind(expr: &Expr, scope: &Scope, args: &mut Args) -> Result<Rc<Self>> {
        let inner = query::positions::unwrap(expr);
        if matches!(inner, Expr::Value(ValueWithSpan { value: Literal::Number(n, _), .. }) if n.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err("3592 HY000 Window '<unnamed window>': ORDER BY or PARTITION BY uses legacy position indication which is not supported, use expression.".into());
        }
        Ok(Rc::new(Self {
            term: Term::bind(expr, scope, args)?,
            cache: OnceCell::new(),
        }))
    }

    pub fn values<'a>(&'a self, rows: &'a [Row]) -> Result<Values<'a>> {
        if let Term::Field(field) = &self.term {
            return Ok(Values::Column(rows, *field));
        }
        let values = self
            .cache
            .get_or_init(|| rows.iter().map(|r| self.term.eval(r)).collect());
        Ok(Values::Computed(values.as_ref().map_err(Clone::clone)?))
    }
}
