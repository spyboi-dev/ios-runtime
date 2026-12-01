//! `NSExpression` and `NSCompoundPredicate`.
//!
//! Milestone 39. An expression is a value, a key path into the
//! evaluation context, a variable, a named function over its
//! arguments, or an aggregate over an array. A predicate compares
//! two expressions, or combines predicates with AND / OR / NOT.
//! Evaluation is strict about types: ordering a string against a
//! number is a typed error, not a silent false. Unknown keys and
//! unknown functions are typed errors too, never fabricated values.

use std::collections::HashMap;
use std::fmt;

/// Errors from expression evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpressionError {
    UnknownKey(String),
    UnknownVariable(String),
    UnknownFunction(String),
    TypeMismatch(String),
    NotAnArray(String),
    EmptyAggregate(String),
}

impl fmt::Display for ExpressionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownKey(k) => write!(f, "unknown key path: {k}"),
            Self::UnknownVariable(v) => write!(f, "unknown variable: {v}"),
            Self::UnknownFunction(n) => write!(f, "unknown function: {n}"),
            Self::TypeMismatch(m) => write!(f, "type mismatch: {m}"),
            Self::NotAnArray(m) => write!(f, "not an array: {m}"),
            Self::EmptyAggregate(m) => write!(f, "empty aggregate: {m}"),
        }
    }
}

impl std::error::Error for ExpressionError {}

/// One value an expression can produce.
#[derive(Debug, Clone, PartialEq)]
pub enum ExprValue {
    Integer(i64),
    Double(f64),
    String(String),
    Bool(bool),
    Array(Vec<ExprValue>),
    Null,
}

impl ExprValue {
    /// Numeric view: integers and doubles, nothing else.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Integer(i) => Some(*i as f64),
            Self::Double(d) => Some(*d),
            _ => None,
        }
    }

    /// Truthiness, as `NSPredicate` uses it: false is false, zero
    /// is false, an empty string or array is false, null is false,
    /// everything else is true.
    pub fn as_bool(&self) -> bool {
        match self {
            Self::Bool(b) => *b,
            Self::Integer(i) => *i != 0,
            Self::Double(d) => *d != 0.0,
            Self::String(s) => !s.is_empty(),
            Self::Array(a) => !a.is_empty(),
            Self::Null => false,
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Integer(_) => "integer",
            Self::Double(_) => "double",
            Self::String(_) => "string",
            Self::Bool(_) => "bool",
            Self::Array(_) => "array",
            Self::Null => "null",
        }
    }
}

/// What an aggregate folds an array into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AggregateOp {
    Count,
    Sum,
    Average,
    Min,
    Max,
}

/// An expression: a value, a lookup, a function call, or an
/// aggregate over an array.
#[derive(Debug, Clone)]
pub enum NSExpression {
    Constant(ExprValue),
    KeyPath(String),
    Variable(String),
    Function {
        name: String,
        args: Vec<NSExpression>,
    },
    Aggregate {
        op: AggregateOp,
        expr: Box<NSExpression>,
    },
}

/// What an expression evaluates against: named values for key
/// paths and named values for `$variables`.
#[derive(Debug)]
pub struct EvalContext<'a> {
    pub values: &'a HashMap<String, ExprValue>,
    pub variables: Option<&'a HashMap<String, ExprValue>>,
}

impl<'a> EvalContext<'a> {
    pub fn new(values: &'a HashMap<String, ExprValue>) -> Self {
        Self {
            values,
            variables: None,
        }
    }

    pub fn with_variables(
        values: &'a HashMap<String, ExprValue>,
        variables: &'a HashMap<String, ExprValue>,
    ) -> Self {
        Self {
            values,
            variables: Some(variables),
        }
    }
}

fn numeric_arg(
    name: &str,
    value: &ExprValue,
) -> Result<f64, ExpressionError> {
    value.as_f64().ok_or_else(|| {
        ExpressionError::TypeMismatch(format!(
            "{name} needs a number, got {}",
            value.type_name()
        ))
    })
}

fn array_arg<'a>(
    name: &str,
    value: &'a ExprValue,
) -> Result<&'a [ExprValue], ExpressionError> {
    match value {
        ExprValue::Array(a) => Ok(a),
        other => Err(ExpressionError::NotAnArray(format!(
            "{name} needs an array, got {}",
            other.type_name()
        ))),
    }
}

impl NSExpression {
    /// A literal value.
    pub fn constant(value: ExprValue) -> Self {
        Self::Constant(value)
    }

    /// A key path into the context values. Dotted paths walk
    /// nested dictionaries, which are not modelled here: a dotted
    /// path is looked up as one key, so `"a.b"` reads key `"a.b"`.
    pub fn key_path(path: &str) -> Self {
        Self::KeyPath(path.to_string())
    }

    /// A `$variable` from the context variables.
    pub fn variable(name: &str) -> Self {
        Self::Variable(name.to_string())
    }

    /// A named function over argument expressions. Known names:
    /// `count:`, `sum:`, `average:`, `min:`, `max:` over one
    /// array argument; `uppercase:`, `lowercase:`, `length` over
    /// one string or array; `abs:` over one number.
    pub fn function(name: &str, args: Vec<NSExpression>) -> Self {
        Self::Function {
            name: name.to_string(),
            args,
        }
    }

    /// An aggregate over the array an expression evaluates to.
    pub fn aggregate(op: AggregateOp, expr: NSExpression) -> Self {
        Self::Aggregate {
            op,
            expr: Box::new(expr),
        }
    }

    pub fn evaluate(
        &self,
        ctx: &EvalContext,
    ) -> Result<ExprValue, ExpressionError> {
        match self {
            Self::Constant(v) => Ok(v.clone()),
            Self::KeyPath(path) => ctx.values.get(path).cloned().ok_or_else(|| {
                ExpressionError::UnknownKey(path.clone())
            }),
            Self::Variable(name) => ctx
                .variables
                .and_then(|vars| vars.get(name))
                .cloned()
                .ok_or_else(|| ExpressionError::UnknownVariable(name.clone())),
            Self::Function { name, args } => {
                let values: Vec<ExprValue> = args
                    .iter()
                    .map(|a| a.evaluate(ctx))
                    .collect::<Result<_, _>>()?;
                self.call_function(name, &values)
            }
            Self::Aggregate { op, expr } => {
                let value = expr.evaluate(ctx)?;
                let items = array_arg("aggregate", &value)?;
                self.fold(*op, items)
            }
        }
    }

    fn call_function(
        &self,
        name: &str,
        args: &[ExprValue],
    ) -> Result<ExprValue, ExpressionError> {
        let one = |name: &str| -> Result<&ExprValue, ExpressionError> {
            if args.len() != 1 {
                return Err(ExpressionError::TypeMismatch(format!(
                    "{name} takes one argument, got {}",
                    args.len()
                )));
            }
            Ok(&args[0])
        };
        match name {
            "count:" => {
                let items = array_arg(name, one(name)?)?;
                Ok(ExprValue::Integer(items.len() as i64))
            }
            "sum:" => {
                let items = array_arg(name, one(name)?)?;
                let mut total = 0.0;
                for item in items {
                    total += numeric_arg(name, item)?;
                }
                Ok(ExprValue::Double(total))
            }
            "average:" => {
                let items = array_arg(name, one(name)?)?;
                if items.is_empty() {
                    return Err(ExpressionError::EmptyAggregate(
                        "average of an empty array".to_string(),
                    ));
                }
                let mut total = 0.0;
                for item in items {
                    total += numeric_arg(name, item)?;
                }
                Ok(ExprValue::Double(total / items.len() as f64))
            }
            "min:" => {
                let items = array_arg(name, one(name)?)?;
                let mut best: Option<f64> = None;
                for item in items {
                    let n = numeric_arg(name, item)?;
                    best = Some(best.map_or(n, |b: f64| b.min(n)));
                }
                best.map(ExprValue::Double).ok_or_else(|| {
                    ExpressionError::EmptyAggregate("min of an empty array".to_string())
                })
            }
            "max:" => {
                let items = array_arg(name, one(name)?)?;
                let mut best: Option<f64> = None;
                for item in items {
                    let n = numeric_arg(name, item)?;
                    best = Some(best.map_or(n, |b: f64| b.max(n)));
                }
                best.map(ExprValue::Double).ok_or_else(|| {
                    ExpressionError::EmptyAggregate("max of an empty array".to_string())
                })
            }
            "uppercase:" => match one(name)? {
                ExprValue::String(s) => Ok(ExprValue::String(s.to_uppercase())),
                other => Err(ExpressionError::TypeMismatch(format!(
                    "uppercase: needs a string, got {}",
                    other.type_name()
                ))),
            },
            "lowercase:" => match one(name)? {
                ExprValue::String(s) => Ok(ExprValue::String(s.to_lowercase())),
                other => Err(ExpressionError::TypeMismatch(format!(
                    "lowercase: needs a string, got {}",
                    other.type_name()
                ))),
            },
            "length" => match one(name)? {
                ExprValue::String(s) => Ok(ExprValue::Integer(s.chars().count() as i64)),
                ExprValue::Array(a) => Ok(ExprValue::Integer(a.len() as i64)),
                other => Err(ExpressionError::TypeMismatch(format!(
                    "length needs a string or array, got {}",
                    other.type_name()
                ))),
            },
            "abs:" => {
                let n = numeric_arg(name, one(name)?)?;
                Ok(ExprValue::Double(n.abs()))
            }
            _ => Err(ExpressionError::UnknownFunction(name.to_string())),
        }
    }

    fn fold(
        &self,
        op: AggregateOp,
        items: &[ExprValue],
    ) -> Result<ExprValue, ExpressionError> {
        match op {
            AggregateOp::Count => Ok(ExprValue::Integer(items.len() as i64)),
            AggregateOp::Sum => {
                let mut total = 0.0;
                for item in items {
                    total += numeric_arg("sum", item)?;
                }
                Ok(ExprValue::Double(total))
            }
            AggregateOp::Average => {
                if items.is_empty() {
                    return Err(ExpressionError::EmptyAggregate(
                        "average of an empty array".to_string(),
                    ));
                }
                let mut total = 0.0;
                for item in items {
                    total += numeric_arg("average", item)?;
                }
                Ok(ExprValue::Double(total / items.len() as f64))
            }
            AggregateOp::Min => {
                let mut best: Option<f64> = None;
                for item in items {
                    let n = numeric_arg("min", item)?;
                    best = Some(best.map_or(n, |b: f64| b.min(n)));
                }
                best.map(ExprValue::Double).ok_or_else(|| {
                    ExpressionError::EmptyAggregate("min of an empty array".to_string())
                })
            }
            AggregateOp::Max => {
                let mut best: Option<f64> = None;
                for item in items {
                    let n = numeric_arg("max", item)?;
                    best = Some(best.map_or(n, |b: f64| b.max(n)));
                }
                best.map(ExprValue::Double).ok_or_else(|| {
                    ExpressionError::EmptyAggregate("max of an empty array".to_string())
                })
            }
        }
    }
}

/// One comparison between two expressions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComparisonOp {
    Equal,
    NotEqual,
    GreaterThan,
    LessThan,
    GreaterThanOrEqual,
    LessThanOrEqual,
    /// Substring for strings, membership for arrays.
    Contains,
    BeginsWith,
    EndsWith,
    /// Left value is a member of the right array.
    In,
}

/// How a compound predicate combines its subpredicates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompoundKind {
    And,
    Or,
    Not,
}

/// A predicate: a constant, a comparison, or a compound of
/// subpredicates.
#[derive(Debug, Clone)]
pub enum NSPredicate {
    Value(bool),
    Comparison {
        left: NSExpression,
        op: ComparisonOp,
        right: NSExpression,
    },
    Compound(NSCompoundPredicate),
}

/// `NSCompoundPredicate`: AND / OR over any number of
/// subpredicates, NOT over exactly one.
#[derive(Debug, Clone)]
pub struct NSCompoundPredicate {
    pub kind: CompoundKind,
    pub subpredicates: Vec<NSPredicate>,
}

impl NSCompoundPredicate {
    pub fn and(subpredicates: Vec<NSPredicate>) -> Self {
        Self {
            kind: CompoundKind::And,
            subpredicates,
        }
    }

    pub fn or(subpredicates: Vec<NSPredicate>) -> Self {
        Self {
            kind: CompoundKind::Or,
            subpredicates,
        }
    }

    pub fn not(predicate: NSPredicate) -> Self {
        Self {
            kind: CompoundKind::Not,
            subpredicates: vec![predicate],
        }
    }

    pub fn evaluate(&self, ctx: &EvalContext) -> Result<bool, ExpressionError> {
        match self.kind {
            CompoundKind::And => {
                for p in &self.subpredicates {
                    if !p.evaluate(ctx)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            CompoundKind::Or => {
                for p in &self.subpredicates {
                    if p.evaluate(ctx)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            CompoundKind::Not => {
                if self.subpredicates.len() != 1 {
                    return Err(ExpressionError::TypeMismatch(
                        "NOT takes exactly one subpredicate".to_string(),
                    ));
                }
                Ok(!self.subpredicates[0].evaluate(ctx)?)
            }
        }
    }
}

fn compare_values(
    left: &ExprValue,
    op: ComparisonOp,
    right: &ExprValue,
) -> Result<bool, ExpressionError> {
    match op {
        ComparisonOp::Equal => Ok(left == right
            || matches!(
                (left.as_f64(), right.as_f64()),
                (Some(a), Some(b)) if a == b
            )),
        ComparisonOp::NotEqual => Ok(!(left == right
            || matches!(
                (left.as_f64(), right.as_f64()),
                (Some(a), Some(b)) if a == b
            ))),
        ComparisonOp::GreaterThan
        | ComparisonOp::LessThan
        | ComparisonOp::GreaterThanOrEqual
        | ComparisonOp::LessThanOrEqual => {
            let (a, b) = match (left, right) {
                (ExprValue::Integer(_), ExprValue::Integer(_))
                | (ExprValue::Double(_), ExprValue::Double(_))
                | (ExprValue::Integer(_), ExprValue::Double(_))
                | (ExprValue::Double(_), ExprValue::Integer(_)) => {
                    (left.as_f64().unwrap(), right.as_f64().unwrap())
                }
                (ExprValue::String(a), ExprValue::String(b)) => {
                    let ord = a.cmp(b);
                    return Ok(match op {
                        ComparisonOp::GreaterThan => ord.is_gt(),
                        ComparisonOp::LessThan => ord.is_lt(),
                        ComparisonOp::GreaterThanOrEqual => ord.is_ge(),
                        ComparisonOp::LessThanOrEqual => ord.is_le(),
                        _ => unreachable!(),
                    });
                }
                _ => {
                    return Err(ExpressionError::TypeMismatch(format!(
                        "cannot order {} against {}",
                        left.type_name(),
                        right.type_name()
                    )));
                }
            };
            Ok(match op {
                ComparisonOp::GreaterThan => a > b,
                ComparisonOp::LessThan => a < b,
                ComparisonOp::GreaterThanOrEqual => a >= b,
                ComparisonOp::LessThanOrEqual => a <= b,
                _ => unreachable!(),
            })
        }
        ComparisonOp::Contains => match (left, right) {
            (ExprValue::String(hay), ExprValue::String(needle)) => {
                Ok(hay.contains(needle.as_str()))
            }
            (ExprValue::Array(items), needle) => Ok(items.contains(needle)),
            _ => Err(ExpressionError::TypeMismatch(format!(
                "CONTAINS needs strings or an array, got {} and {}",
                left.type_name(),
                right.type_name()
            ))),
        },
        ComparisonOp::BeginsWith => match (left, right) {
            (ExprValue::String(hay), ExprValue::String(prefix)) => {
                Ok(hay.starts_with(prefix.as_str()))
            }
            _ => Err(ExpressionError::TypeMismatch(format!(
                "BEGINSWITH needs strings, got {} and {}",
                left.type_name(),
                right.type_name()
            ))),
        },
        ComparisonOp::EndsWith => match (left, right) {
            (ExprValue::String(hay), ExprValue::String(suffix)) => {
                Ok(hay.ends_with(suffix.as_str()))
            }
            _ => Err(ExpressionError::TypeMismatch(format!(
                "ENDSWITH needs strings, got {} and {}",
                left.type_name(),
                right.type_name()
            ))),
        },
        ComparisonOp::In => match right {
            ExprValue::Array(items) => Ok(items.contains(left)),
            _ => Err(ExpressionError::TypeMismatch(format!(
                "IN needs an array on the right, got {}",
                right.type_name()
            ))),
        },
    }
}

impl NSPredicate {
    /// A comparison of two expressions.
    pub fn comparison(
        left: NSExpression,
        op: ComparisonOp,
        right: NSExpression,
    ) -> Self {
        Self::Comparison { left, op, right }
    }

    pub fn evaluate(&self, ctx: &EvalContext) -> Result<bool, ExpressionError> {
        match self {
            Self::Value(b) => Ok(*b),
            Self::Comparison { left, op, right } => {
                let l = left.evaluate(ctx)?;
                let r = right.evaluate(ctx)?;
                compare_values(&l, *op, &r)
            }
            Self::Compound(c) => c.evaluate(ctx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(pairs: &[(&str, ExprValue)]) -> HashMap<String, ExprValue> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    fn eval(expr: &NSExpression, values: &HashMap<String, ExprValue>) -> ExprValue {
        expr.evaluate(&EvalContext::new(values)).unwrap()
    }

    fn pred(p: &NSPredicate, values: &HashMap<String, ExprValue>) -> bool {
        p.evaluate(&EvalContext::new(values)).unwrap()
    }

    #[test]
    fn constant_and_key_path_evaluate() {
        let values = ctx(&[
            ("name", ExprValue::String("Ada".to_string())),
            ("age", ExprValue::Integer(36)),
        ]);
        assert_eq!(
            eval(&NSExpression::constant(ExprValue::Integer(42)), &values),
            ExprValue::Integer(42)
        );
        assert_eq!(
            eval(&NSExpression::key_path("name"), &values),
            ExprValue::String("Ada".to_string())
        );
        assert_eq!(
            eval(&NSExpression::key_path("age"), &values),
            ExprValue::Integer(36)
        );
    }

    #[test]
    fn unknown_key_is_a_typed_error() {
        let values = ctx(&[]);
        let err = NSExpression::key_path("missing")
            .evaluate(&EvalContext::new(&values))
            .unwrap_err();
        assert_eq!(err, ExpressionError::UnknownKey("missing".to_string()));
    }

    #[test]
    fn variables_resolve_from_their_own_map() {
        let values = ctx(&[]);
        let vars = ctx(&[("limit", ExprValue::Integer(21))]);
        let out = NSExpression::variable("limit")
            .evaluate(&EvalContext::with_variables(&values, &vars))
            .unwrap();
        assert_eq!(out, ExprValue::Integer(21));
    }

    #[test]
    fn sum_and_count_functions_over_arrays() {
        let values = ctx(&[(
            "scores",
            ExprValue::Array(vec![
                ExprValue::Integer(10),
                ExprValue::Integer(11),
                ExprValue::Integer(21),
            ]),
        )]);
        assert_eq!(
            eval(
                &NSExpression::function("sum:", vec![NSExpression::key_path("scores")]),
                &values
            ),
            ExprValue::Double(42.0)
        );
        assert_eq!(
            eval(
                &NSExpression::function("count:", vec![NSExpression::key_path("scores")]),
                &values
            ),
            ExprValue::Integer(3)
        );
    }

    #[test]
    fn aggregate_average_and_unknown_function() {
        let values = ctx(&[(
            "scores",
            ExprValue::Array(vec![ExprValue::Integer(21), ExprValue::Integer(21)]),
        )]);
        assert_eq!(
            eval(
                &NSExpression::aggregate(
                    AggregateOp::Average,
                    NSExpression::key_path("scores")
                ),
                &values
            ),
            ExprValue::Double(21.0)
        );
        let err = NSExpression::function("nope:", vec![NSExpression::key_path("scores")])
            .evaluate(&EvalContext::new(&values))
            .unwrap_err();
        assert_eq!(
            err,
            ExpressionError::UnknownFunction("nope:".to_string())
        );
    }

    #[test]
    fn string_functions_and_abs() {
        let values = ctx(&[("word", ExprValue::String("hello".to_string()))]);
        assert_eq!(
            eval(
                &NSExpression::function(
                    "uppercase:",
                    vec![NSExpression::key_path("word")]
                ),
                &values
            ),
            ExprValue::String("HELLO".to_string())
        );
        assert_eq!(
            eval(
                &NSExpression::function("length", vec![NSExpression::key_path("word")]),
                &values
            ),
            ExprValue::Integer(5)
        );
        assert_eq!(
            eval(
                &NSExpression::function(
                    "abs:",
                    vec![NSExpression::constant(ExprValue::Integer(-21))]
                ),
                &values
            ),
            ExprValue::Double(21.0)
        );
    }

    #[test]
    fn comparison_ops_cover_numbers_strings_and_in() {
        let values = ctx(&[
            ("age", ExprValue::Integer(21)),
            ("name", ExprValue::String("Ada Lovelace".to_string())),
            (
                "tags",
                ExprValue::Array(vec![ExprValue::String("math".to_string())]),
            ),
        ]);
        let age = |op: ComparisonOp, n: i64| {
            NSPredicate::comparison(
                NSExpression::key_path("age"),
                op,
                NSExpression::constant(ExprValue::Integer(n)),
            )
        };
        assert!(pred(&age(ComparisonOp::GreaterThanOrEqual, 21), &values));
        assert!(!pred(&age(ComparisonOp::LessThan, 21), &values));
        assert!(pred(
            &NSPredicate::comparison(
                NSExpression::key_path("name"),
                ComparisonOp::Contains,
                NSExpression::constant(ExprValue::String("Love".to_string())),
            ),
            &values
        ));
        assert!(pred(
            &NSPredicate::comparison(
                NSExpression::constant(ExprValue::String("math".to_string())),
                ComparisonOp::In,
                NSExpression::key_path("tags"),
            ),
            &values
        ));
    }

    #[test]
    fn ordering_mismatched_types_is_an_error() {
        let values = ctx(&[("name", ExprValue::String("Ada".to_string()))]);
        let err = NSPredicate::comparison(
            NSExpression::key_path("name"),
            ComparisonOp::GreaterThan,
            NSExpression::constant(ExprValue::Integer(1)),
        )
        .evaluate(&EvalContext::new(&values))
        .unwrap_err();
        assert!(matches!(err, ExpressionError::TypeMismatch(_)));
    }

    #[test]
    fn compound_and_or_not_compose() {
        let values = ctx(&[
            ("age", ExprValue::Integer(21)),
            ("active", ExprValue::Bool(true)),
        ]);
        let over_18 = NSPredicate::comparison(
            NSExpression::key_path("age"),
            ComparisonOp::GreaterThanOrEqual,
            NSExpression::constant(ExprValue::Integer(18)),
        );
        let active = NSPredicate::comparison(
            NSExpression::key_path("active"),
            ComparisonOp::Equal,
            NSExpression::constant(ExprValue::Bool(true)),
        );
        let both = NSPredicate::Compound(NSCompoundPredicate::and(vec![
            over_18.clone(),
            active.clone(),
        ]));
        assert!(pred(&both, &values));
        let either = NSPredicate::Compound(NSCompoundPredicate::or(vec![
            over_18.clone(),
            NSPredicate::Value(false),
        ]));
        assert!(pred(&either, &values));
        let not_active = NSPredicate::Compound(NSCompoundPredicate::not(active));
        assert!(!pred(&not_active, &values));
        let nested = NSPredicate::Compound(NSCompoundPredicate::and(vec![
            NSPredicate::Compound(NSCompoundPredicate::or(vec![
                over_18,
                NSPredicate::Value(false),
            ])),
            NSPredicate::Value(true),
        ]));
        assert!(pred(&nested, &values));
    }
}
