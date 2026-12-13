//! Pure expression evaluator for derived waveform signals (the expression
//! stack).
//!
//! [`evaluate_expression`] parses and evaluates a small arithmetic language
//! over named [`Signal`]s and returns a new materialized signal:
//!
//! ```text
//! expr    := term (('+' | '-') term)*
//! term    := factor (('*' | '/') factor)*
//! factor  := '-' factor | primary
//! primary := NUMBER
//!          | '(' expr ')'
//!          | ('deriv' | 'integ' | 'abs') '(' expr ')'
//!          | SIGNAL_NAME
//! ```
//!
//! `deriv` is [`icstudio_waveform::derivative`] and `integ` is
//! [`icstudio_waveform::integral`] over the argument's axis; `abs` is the
//! samplewise absolute value. `+`, `-`, `*`, and `/` are samplewise, with
//! numeric literals and constant subexpressions broadcast onto the signal
//! axis. Unary `-` negates samplewise.
//!
//! Signal references are matched against the keys of the supplied map
//! (longest match first), so stored names such as `v(in)`, `i(vdd)`, and
//! `s11.re` work verbatim, as do derived names. The function names
//! `deriv`/`integ`/`abs` take precedence when immediately followed by `(`
//! (allowing whitespace); a bare `abs` with no following `(` is a signal
//! reference. Unknown references are named in the error.
//!
//! Every signal operand must share an identical axis (same length and
//! elementwise-equal samples, exact `f64` equality): a mismatch is an error
//! naming the offending signal. Constants carry no axis, so an expression
//! with no signal operand at all (for example `2 + 3`) is an error — there
//! is no axis to attach the result to. Parse errors carry the byte position
//! in the expression string (`parse error at byte <pos>: ...`).
//!
//! Division by zero yields NaN at that sample (documented policy): wherever
//! the divisor sample is `0.0` (including `0 / 0`) the result sample is NaN
//! rather than an infinity, so a derived trace stays finite-or-NaN per
//! sample and downstream statistics can skip the bad samples. This also
//! applies to a constant zero divisor.
//!
//! The returned signal is named after the trimmed expression text and its
//! unit is derived from the operands (`a + b` keeps the operand unit,
//! `a * b`/`a / b` combine units, [`icstudio_waveform::derivative`] appends
//! `/x`, [`icstudio_waveform::integral`] appends `*x`). The evaluator is a
//! pure function of the expression and the supplied signals: it mutates
//! nothing and knows nothing about the result store.

use std::collections::BTreeMap;

use icstudio_results::Signal;
use icstudio_waveform::WaveformError;

/// Maximum nesting depth of parentheses, function calls, and unary operators.
const MAX_DEPTH: usize = 128;

/// Evaluates `expr` over `signals`; see the module docs for the grammar,
/// the identical-axis rule, the division-by-zero NaN policy, and the error
/// formats (parse errors carry a byte position, axis mismatches and unknown
/// signals are named).
pub fn evaluate_expression(
    expr: &str,
    signals: &BTreeMap<String, &Signal>,
) -> Result<Signal, WaveformError> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return Err(parse_error(0, "empty expression"));
    }
    let mut parser = Parser {
        expr,
        bytes: expr.as_bytes(),
        pos: 0,
        signals,
        reference_axis: None,
        depth: 0,
    };
    let value = parser.parse_expr()?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        let found = describe_byte(parser.bytes[parser.pos]);
        return Err(parse_error(
            parser.pos,
            format!("unexpected trailing input ({found}) after a complete expression"),
        ));
    }
    match value {
        Value::Signal(mut signal) => {
            signal.name = trimmed.to_string();
            Ok(signal)
        }
        Value::Const(_) => Err(WaveformError(format!(
            "expression '{trimmed}' has no signal operand to define its axis"
        ))),
    }
}

/// One evaluated subexpression: a broadcast constant or a materialized signal.
enum Value {
    Const(f64),
    Signal(Signal),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
}

impl BinOp {
    fn symbol(self) -> char {
        match self {
            BinOp::Add => '+',
            BinOp::Sub => '-',
            BinOp::Mul => '*',
            BinOp::Div => '/',
        }
    }

    fn apply(self, left: f64, right: f64) -> f64 {
        match self {
            BinOp::Add => left + right,
            BinOp::Sub => left - right,
            BinOp::Mul => left * right,
            // Documented NaN policy: a zero divisor sample is NaN, never an
            // infinity (this covers 0 / 0 as well).
            BinOp::Div => {
                if right == 0.0 {
                    f64::NAN
                } else {
                    left / right
                }
            }
        }
    }
}

fn parse_error(position: usize, message: impl Into<String>) -> WaveformError {
    WaveformError(format!(
        "parse error at byte {position}: {}",
        message.into()
    ))
}

fn describe_byte(byte: u8) -> String {
    if byte.is_ascii_graphic() {
        format!("'{}'", byte as char)
    } else {
        format!("byte 0x{byte:02x}")
    }
}

fn same_axis(left: &[f64], right: &[f64]) -> bool {
    left.len() == right.len() && left.iter().zip(right.iter()).all(|(a, b)| a == b)
}

fn binary_unit(op: BinOp, left: &str, right: &str) -> String {
    match op {
        BinOp::Add | BinOp::Sub => {
            if left.is_empty() {
                right.to_string()
            } else {
                left.to_string()
            }
        }
        BinOp::Mul => {
            if left.is_empty() {
                right.to_string()
            } else if right.is_empty() || left == right {
                left.to_string()
            } else {
                format!("{left}*{right}")
            }
        }
        BinOp::Div => {
            if right.is_empty() {
                left.to_string()
            } else if left.is_empty() {
                format!("/{right}")
            } else if left == right {
                String::new()
            } else {
                format!("{left}/{right}")
            }
        }
    }
}

/// Recursive-descent parser/evaluator over one expression string.
struct Parser<'a> {
    expr: &'a str,
    bytes: &'a [u8],
    pos: usize,
    signals: &'a BTreeMap<String, &'a Signal>,
    /// Axis (and owning signal name) every signal operand must match: the
    /// axis of the first signal operand encountered, left to right.
    reference_axis: Option<(&'a str, &'a [f64])>,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn parse_expr(&mut self) -> Result<Value, WaveformError> {
        let mut left = self.parse_term()?;
        loop {
            let op = match self.peek() {
                Some(b'+') => BinOp::Add,
                Some(b'-') => BinOp::Sub,
                _ => return Ok(left),
            };
            self.pos += 1;
            let right = self.parse_term()?;
            left = combine(left, right, op)?;
        }
    }

    fn parse_term(&mut self) -> Result<Value, WaveformError> {
        let mut left = self.parse_factor()?;
        loop {
            let op = match self.peek() {
                Some(b'*') => BinOp::Mul,
                Some(b'/') => BinOp::Div,
                _ => return Ok(left),
            };
            self.pos += 1;
            let right = self.parse_factor()?;
            left = combine(left, right, op)?;
        }
    }

    fn parse_factor(&mut self) -> Result<Value, WaveformError> {
        if self.peek() == Some(b'-') {
            let start = self.pos;
            self.pos += 1;
            self.depth += 1;
            if self.depth > MAX_DEPTH {
                return Err(parse_error(
                    start,
                    "expression is nested too deeply (unary '-' here)",
                ));
            }
            let operand = self.parse_factor();
            self.depth -= 1;
            return Ok(negate(operand?));
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<Value, WaveformError> {
        let start = {
            self.skip_ws();
            self.pos
        };
        let Some(byte) = self.bytes.get(self.pos).copied() else {
            return Err(parse_error(
                start,
                "expected a number, a signal name, a function call, or '(' but the expression ended",
            ));
        };
        if byte.is_ascii_digit()
            || (byte == b'.' && self.bytes.get(self.pos + 1).is_some_and(u8::is_ascii_digit))
        {
            return self.parse_number(start);
        }
        if byte == b'(' {
            self.pos += 1;
            self.depth += 1;
            if self.depth > MAX_DEPTH {
                return Err(parse_error(
                    start,
                    "expression is nested too deeply ('(' here)",
                ));
            }
            let inner = self.parse_expr();
            self.depth -= 1;
            let inner = inner?;
            self.expect_close(start)?;
            return Ok(inner);
        }
        if let Some(function) = self.peek_function() {
            return self.parse_function(function, start);
        }
        if let Some((name, signal)) = self.match_signal() {
            self.pos += name.len();
            return self.signal_value(name, signal);
        }
        if byte.is_ascii_alphabetic() || byte == b'_' {
            return Err(self.unknown_signal(start));
        }
        Err(parse_error(
            start,
            format!(
                "expected a number, a signal name, a function call, or '(' but found {}",
                describe_byte(byte)
            ),
        ))
    }

    fn expect_close(&mut self, context_start: usize) -> Result<(), WaveformError> {
        match self.peek() {
            Some(b')') => {
                self.pos += 1;
                Ok(())
            }
            Some(other) => Err(parse_error(
                self.pos,
                format!("expected ')' but found {}", describe_byte(other)),
            )),
            None => Err(parse_error(
                self.pos,
                format!(
                    "expected ')' to close the group starting at byte {context_start} but the expression ended"
                ),
            )),
        }
    }

    /// `(name, name_len)` when the input at the cursor is `deriv(`, `integ(`,
    /// or `abs(` (whitespace allowed before the parenthesis).
    fn peek_function(&self) -> Option<(&'static str, usize)> {
        for name in ["deriv", "integ", "abs"] {
            let Some(rest) = self.expr.get(self.pos..) else {
                continue;
            };
            if !rest.starts_with(name) {
                continue;
            }
            let after_name = self.pos + name.len();
            // `derivx(` is an identifier, not the `deriv` function.
            if self
                .bytes
                .get(after_name)
                .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
            {
                continue;
            }
            let mut cursor = after_name;
            while cursor < self.bytes.len() && self.bytes[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if self.bytes.get(cursor) == Some(&b'(') {
                return Some((name, cursor));
            }
        }
        None
    }

    fn parse_function(
        &mut self,
        function: (&'static str, usize),
        start: usize,
    ) -> Result<Value, WaveformError> {
        let (name, paren) = function;
        self.pos = paren + 1;
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(parse_error(
                start,
                format!("expression is nested too deeply ('{name}(' here)"),
            ));
        }
        let argument = self.parse_expr();
        self.depth -= 1;
        let argument = argument?;
        self.expect_close(start)?;
        apply_function(name, argument, start)
    }

    /// Longest signal name at the cursor, provided the following byte cannot
    /// extend the token into a different (longer) name.
    fn match_signal(&self) -> Option<(&'a str, &'a Signal)> {
        let rest = self.expr.get(self.pos..)?;
        let mut best: Option<(&str, &Signal)> = None;
        for (name, signal) in self.signals.iter() {
            if name.is_empty() || !rest.starts_with(name.as_str()) {
                continue;
            }
            let after = self.pos + name.len();
            if let Some(byte) = self.bytes.get(after)
                && (byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'('))
            {
                continue;
            }
            if best.is_none_or(|(candidate, _)| name.len() > candidate.len()) {
                best = Some((name.as_str(), signal));
            }
        }
        best
    }

    /// Builds the value of one signal reference, enforcing the identical-axis
    /// rule against the first signal operand seen so far.
    fn signal_value(
        &mut self,
        map_name: &'a str,
        signal: &'a Signal,
    ) -> Result<Value, WaveformError> {
        icstudio_waveform::validate(signal)?;
        match self.reference_axis {
            None => {
                self.reference_axis = Some((map_name, &signal.axis));
            }
            Some((reference_name, reference_axis)) => {
                if !same_axis(signal.axis.as_slice(), reference_axis) {
                    return Err(WaveformError(format!(
                        "axis mismatch for signal '{map_name}': its axis does not match \
                         the axis of signal '{reference_name}'"
                    )));
                }
            }
        }
        Ok(Value::Signal(signal.clone()))
    }

    /// Consumes one identifier-shaped token (including a balanced `(...)`
    /// suffix, so `v(nope)` is named whole) and reports it as unknown.
    fn unknown_signal(&mut self, start: usize) -> WaveformError {
        while self.pos < self.bytes.len() {
            let byte = self.bytes[self.pos];
            if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.') {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.bytes.get(self.pos) == Some(&b'(') {
            let mut depth = 0usize;
            while self.pos < self.bytes.len() {
                match self.bytes[self.pos] {
                    b'(' => depth += 1,
                    b')' => {
                        depth -= 1;
                        self.pos += 1;
                        if depth == 0 {
                            break;
                        }
                        continue;
                    }
                    _ => {}
                }
                self.pos += 1;
            }
        }
        let name = &self.expr[start..self.pos];
        WaveformError(format!("unknown signal '{name}' at byte {start}"))
    }

    fn parse_number(&mut self, start: usize) -> Result<Value, WaveformError> {
        while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
            self.pos += 1;
        }
        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                self.pos += 1;
            }
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                return Err(parse_error(
                    start,
                    format!(
                        "invalid numeric literal '{}': the exponent has no digits",
                        &self.expr[start..self.pos]
                    ),
                ));
            }
            while self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                self.pos += 1;
            }
        }
        let text = &self.expr[start..self.pos];
        let value: f64 = text
            .parse()
            .map_err(|_| parse_error(start, format!("invalid numeric literal '{text}'")))?;
        if !value.is_finite() {
            return Err(parse_error(
                start,
                format!("numeric literal '{text}' is not finite"),
            ));
        }
        Ok(Value::Const(value))
    }
}

/// Samplewise negation (constants fold).
fn negate(value: Value) -> Value {
    match value {
        Value::Const(value) => Value::Const(-value),
        Value::Signal(mut signal) => {
            signal.name = format!("-{}", signal.name);
            signal.values = signal.values.iter().map(|sample| -sample).collect();
            Value::Signal(signal)
        }
    }
}

/// Applies `deriv`/`integ`/`abs` to a parsed argument.
fn apply_function(name: &str, argument: Value, start: usize) -> Result<Value, WaveformError> {
    match (name, argument) {
        ("abs", Value::Const(value)) => Ok(Value::Const(value.abs())),
        ("abs", Value::Signal(mut signal)) => {
            signal.name = format!("abs({})", signal.name);
            signal.values = signal.values.iter().map(|sample| sample.abs()).collect();
            Ok(Value::Signal(signal))
        }
        ("deriv", Value::Signal(signal)) => icstudio_waveform::derivative(&signal)
            .map(Value::Signal)
            .map_err(|error| WaveformError(format!("deriv({}): {}", signal.name, error.0))),
        ("integ", Value::Signal(signal)) => icstudio_waveform::integral(&signal)
            .map(Value::Signal)
            .map_err(|error| WaveformError(format!("integ({}): {}", signal.name, error.0))),
        (function, Value::Const(_)) => Err(WaveformError(format!(
            "{function}() at byte {start}: the argument must be a signal, not a constant"
        ))),
        (function, Value::Signal(_)) => Err(WaveformError(format!(
            "unknown function '{function}' at byte {start}"
        ))),
    }
}

/// Samplewise binary combination; constants broadcast onto the signal axis.
fn combine(left: Value, right: Value, op: BinOp) -> Result<Value, WaveformError> {
    match (left, right) {
        (Value::Const(a), Value::Const(b)) => Ok(Value::Const(op.apply(a, b))),
        (Value::Signal(signal), Value::Const(value)) => {
            let name = format!("({} {} {value})", signal.name, op.symbol());
            let unit = binary_unit(op, &signal.unit, "");
            let values = signal
                .values
                .iter()
                .map(|sample| op.apply(*sample, value))
                .collect();
            Ok(Value::Signal(Signal {
                name,
                unit,
                axis: signal.axis,
                values,
            }))
        }
        (Value::Const(value), Value::Signal(signal)) => {
            let name = format!("({value} {} {})", op.symbol(), signal.name);
            let unit = binary_unit(op, "", &signal.unit);
            let values = signal
                .values
                .iter()
                .map(|sample| op.apply(value, *sample))
                .collect();
            Ok(Value::Signal(Signal {
                name,
                unit,
                axis: signal.axis,
                values,
            }))
        }
        (Value::Signal(left), Value::Signal(right)) => {
            if !same_axis(&left.axis, &right.axis) {
                return Err(WaveformError(format!(
                    "axis mismatch for signal '{}': its axis does not match the axis of \
                     signal '{}'",
                    right.name, left.name
                )));
            }
            let name = format!("({} {} {})", left.name, op.symbol(), right.name);
            let unit = binary_unit(op, &left.unit, &right.unit);
            let values = left
                .values
                .iter()
                .zip(right.values.iter())
                .map(|(a, b)| op.apply(*a, *b))
                .collect();
            Ok(Value::Signal(Signal {
                name,
                unit,
                axis: left.axis,
                values,
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    /// Builds the `String`-keyed signal map the evaluator takes.
    fn refs<'a>(
        pairs: impl IntoIterator<Item = (&'a str, &'a Signal)>,
    ) -> BTreeMap<String, &'a Signal> {
        pairs
            .into_iter()
            .map(|(name, signal)| (name.to_string(), signal))
            .collect()
    }

    fn signal(name: &str, axis: Vec<f64>, values: Vec<f64>) -> Signal {
        Signal {
            name: name.to_string(),
            unit: "V".to_string(),
            axis,
            values,
        }
    }

    /// `sin` and `cos` over `[0, 2*pi]` on `samples` points, endpoints pinned
    /// to the analytic zeros/peaks so boundary samples are exact.
    fn trig(samples: usize) -> (Signal, Signal) {
        let axis: Vec<f64> = (0..samples)
            .map(|index| 2.0 * PI * index as f64 / (samples - 1) as f64)
            .collect();
        let sin_values: Vec<f64> = axis.iter().map(|x| x.sin()).collect();
        let cos_values: Vec<f64> = axis.iter().map(|x| x.cos()).collect();
        (
            signal("sin", axis.clone(), sin_values),
            signal("cos", axis, cos_values),
        )
    }

    fn close(actual: f64, expected: f64, tolerance: f64, context: &str) {
        assert!(
            (actual - expected).abs() < tolerance,
            "{context}: {actual} != {expected} (tolerance {tolerance})"
        );
    }

    #[test]
    fn sin_cos_algebra_matches_on_a_grid() {
        let (sin, cos) = trig(401);
        let signals = refs([("sin", &sin), ("cos", &cos)]);

        let sum = evaluate_expression("sin+cos", &signals).unwrap();
        assert_eq!(sum.name, "sin+cos");
        assert_eq!(sum.axis, sin.axis);
        for (x, value) in sum.axis.iter().zip(&sum.values) {
            close(*value, x.sin() + x.cos(), 1e-12, "sin+cos");
        }

        let product = evaluate_expression("sin*cos", &signals).unwrap();
        for (x, value) in product.axis.iter().zip(&product.values) {
            close(*value, 0.5 * (2.0 * x).sin(), 1e-12, "sin*cos = sin(2x)/2");
        }

        // Precedence, parentheses, constants, and unary minus.
        let mixed = evaluate_expression("2*sin - cos/2 + 1", &signals).unwrap();
        for (x, value) in mixed.axis.iter().zip(&mixed.values) {
            close(*value, 2.0 * x.sin() - 0.5 * x.cos() + 1.0, 1e-12, "mixed");
        }
        let grouped = evaluate_expression("-(sin+cos)*3", &signals).unwrap();
        for (x, value) in grouped.axis.iter().zip(&grouped.values) {
            close(
                *value,
                -3.0 * (x.sin() + x.cos()),
                1e-12,
                "grouped negation",
            );
        }
        let constant_first = evaluate_expression("10 - sin", &signals).unwrap();
        for (x, value) in constant_first.axis.iter().zip(&constant_first.values) {
            close(*value, 10.0 - x.sin(), 1e-12, "const - sin");
        }
    }

    #[test]
    fn parenthesised_signal_names_are_references_not_calls() {
        let a = signal("v(in)", vec![0.0, 1.0, 2.0], vec![1.0, 2.0, 3.0]);
        let b = signal("v(out)", vec![0.0, 1.0, 2.0], vec![10.0, 20.0, 30.0]);
        let signals = refs([("v(in)", &a), ("v(out)", &b)]);

        let result = evaluate_expression("v(in)*2 - v(out)/10", &signals).unwrap();
        assert_eq!(result.values, vec![1.0, 2.0, 3.0]);
        // Dotted names and function arguments over parenthesised names.
        let c = signal("s11.re", vec![0.0, 1.0, 2.0], vec![0.5, 0.5, 0.5]);
        let signals = refs([("v(in)", &a), ("s11.re", &c)]);
        let dotted = evaluate_expression("v(in) + s11.re", &signals).unwrap();
        assert_eq!(dotted.values, vec![1.5, 2.5, 3.5]);
        let derived = evaluate_expression("deriv(v(in))", &signals).unwrap();
        assert_eq!(derived.values, vec![1.0, 1.0, 1.0]);
    }

    #[test]
    fn deriv_of_sine_matches_cosine_within_tolerance() {
        let (sin, _cos) = trig(2001);
        let signals = refs([("sin", &sin)]);
        let result = evaluate_expression("deriv(sin)", &signals).unwrap();
        assert_eq!(result.axis, sin.axis);
        let step = 2.0 * PI / 2000.0;
        let last = result.values.len() - 1;
        for (index, (&x, &slope)) in result.axis.iter().zip(&result.values).enumerate() {
            let tolerance = if index == 0 || index == last {
                step
            } else {
                step * step
            };
            close(slope, x.cos(), tolerance, "deriv(sin) ~ cos");
        }
    }

    #[test]
    fn integ_of_a_step_is_a_ramp() {
        // Constant 2 integrand: the trapezoidal integral is exactly 2*x.
        let step = signal("step", vec![0.0, 0.5, 1.0, 2.0], vec![2.0; 4]);
        let signals = refs([("step", &step)]);
        let result = evaluate_expression("integ(step)", &signals).unwrap();
        assert_eq!(result.values, vec![0.0, 1.0, 2.0, 4.0]);
        assert_eq!(result.unit, "V*x", "integ appends *x to the unit");

        // A unit step (0 before t=1, 1 after) integrates to a ramp that
        // stays near zero before the edge and then grows with slope 1.
        let unit_step = signal(
            "clk",
            vec![0.0, 0.5, 1.0, 1.5, 2.0],
            vec![0.0, 0.0, 0.0, 1.0, 1.0],
        );
        let signals = refs([("clk", &unit_step)]);
        let ramp = evaluate_expression("integ(clk)", &signals).unwrap();
        assert_eq!(ramp.values[0], 0.0);
        assert_eq!(ramp.values[2], 0.0);
        close(ramp.values[3], 0.25, 1e-12, "trapezoid across the edge");
        close(ramp.values[4], 0.75, 1e-12, "ramp after the edge");
    }

    #[test]
    fn abs_is_samplewise_and_composes() {
        let a = signal("a", vec![0.0, 1.0, 2.0], vec![-2.0, 0.0, 3.0]);
        let b = signal("b", vec![0.0, 1.0, 2.0], vec![1.0, -4.0, -3.0]);
        let signals = refs([("a", &a), ("b", &b)]);
        assert_eq!(
            evaluate_expression("abs(a)", &signals).unwrap().values,
            vec![2.0, 0.0, 3.0]
        );
        assert_eq!(
            evaluate_expression("abs(a-b)", &signals).unwrap().values,
            vec![3.0, 4.0, 6.0]
        );
        assert_eq!(
            evaluate_expression("abs(-2)", &signals)
                .map(|_| ())
                .unwrap_err()
                .0,
            "expression 'abs(-2)' has no signal operand to define its axis"
        );
    }

    #[test]
    fn division_by_zero_yields_nan_at_that_sample() {
        let a = signal("a", vec![0.0, 1.0, 2.0], vec![1.0, 2.0, 3.0]);
        let b = signal("b", vec![0.0, 1.0, 2.0], vec![1.0, 0.0, 2.0]);
        let signals = refs([("a", &a), ("b", &b)]);

        let ratio = evaluate_expression("a/b", &signals).unwrap();
        assert_eq!(ratio.values[0], 1.0);
        assert!(
            ratio.values[1].is_nan(),
            "zero divisor -> NaN: {:?}",
            ratio.values
        );
        assert_eq!(ratio.values[2], 1.5);

        // 0 / 0 is NaN too, and a constant zero divisor NaNs every sample.
        let zero_over_zero = evaluate_expression("(a-a)/(b-b)", &signals).unwrap();
        assert!(
            zero_over_zero.values.iter().all(|v| v.is_nan()),
            "{zero_over_zero:?}"
        );
        let by_const = evaluate_expression("a/0", &signals).unwrap();
        assert!(by_const.values.iter().all(|v| v.is_nan()), "{by_const:?}");
    }

    #[test]
    fn axis_mismatch_names_the_offending_signal() {
        let a = signal("a", vec![0.0, 1.0, 2.0], vec![1.0, 2.0, 3.0]);
        let shifted = signal("b", vec![0.0, 1.0, 3.0], vec![1.0, 2.0, 3.0]);
        let shorter = signal("c", vec![0.0, 1.0], vec![1.0, 2.0]);
        let signals = refs([("a", &a), ("b", &shifted), ("c", &shorter)]);

        let error = evaluate_expression("a+b", &signals).unwrap_err();
        assert!(error.0.contains("axis mismatch"), "{error}");
        assert!(
            error.0.contains("'b'"),
            "names the mismatched signal: {error}"
        );
        assert!(
            error.0.contains("'a'"),
            "names the reference signal: {error}"
        );

        let error = evaluate_expression("a+c", &signals).unwrap_err();
        assert!(error.0.contains("'c'"), "{error}");

        // Order does not matter: the second operand is the offender.
        let error = evaluate_expression("b+a", &signals).unwrap_err();
        assert!(error.0.contains("'a'"), "{error}");
    }

    #[test]
    fn unknown_signals_are_named() {
        let a = signal("a", vec![0.0, 1.0], vec![1.0, 2.0]);
        let signals = refs([("a", &a)]);

        let error = evaluate_expression("a + mystery", &signals).unwrap_err();
        assert!(error.0.contains("unknown signal 'mystery'"), "{error}");
        assert!(error.0.contains("byte 4"), "{error}");

        let error = evaluate_expression("v(nope) + a", &signals).unwrap_err();
        assert!(error.0.contains("unknown signal 'v(nope)'"), "{error}");

        let error = evaluate_expression("deriv(mystery)", &signals).unwrap_err();
        assert!(error.0.contains("unknown signal 'mystery'"), "{error}");
    }

    #[test]
    fn parse_errors_carry_the_byte_position() {
        let a = signal("a", vec![0.0, 1.0], vec![1.0, 2.0]);
        let b = signal("b", vec![0.0, 1.0], vec![3.0, 4.0]);
        let signals = refs([("a", &a), ("b", &b)]);

        // '*' at byte 4 cannot start a factor.
        let error = evaluate_expression("a + * b", &signals).unwrap_err();
        assert!(error.0.contains("parse error at byte 4"), "{error}");
        assert!(error.0.contains("'*'"), "{error}");

        // The expression ends where an operand is required.
        let error = evaluate_expression("a +", &signals).unwrap_err();
        assert!(error.0.contains("parse error at byte 3"), "{error}");

        // Unclosed group.
        let error = evaluate_expression("(a+b", &signals).unwrap_err();
        assert!(error.0.contains("parse error at byte 4"), "{error}");
        assert!(error.0.contains("expected ')'"), "{error}");

        // Trailing garbage after a complete expression.
        let error = evaluate_expression("a b", &signals).unwrap_err();
        assert!(error.0.contains("parse error at byte 2"), "{error}");

        // Empty input and bad exponents are located too.
        let error = evaluate_expression("  ", &signals).unwrap_err();
        assert!(error.0.contains("parse error at byte 0"), "{error}");
        let error = evaluate_expression("a + 1e", &signals).unwrap_err();
        assert!(error.0.contains("parse error at byte 4"), "{error}");
        assert!(error.0.contains("1e"), "{error}");
    }

    #[test]
    fn constants_need_a_signal_axis_and_functions_need_signals() {
        let a = signal("a", vec![0.0, 1.0], vec![1.0, 2.0]);
        let signals = refs([("a", &a)]);

        let error = evaluate_expression("2 + 3", &signals).unwrap_err();
        assert!(error.0.contains("no signal operand"), "{error}");

        let error = evaluate_expression("deriv(2)", &signals).unwrap_err();
        assert!(error.0.contains("deriv()"), "{error}");
        assert!(error.0.contains("not a constant"), "{error}");

        let error = evaluate_expression("integ(2)", &signals).unwrap_err();
        assert!(error.0.contains("integ()"), "{error}");

        // Functions compose over scaled/grouped arguments: integ(2*a) is the
        // integral of [2, 4] over axis [0, 1], i.e. [0, 3].
        let integrated = evaluate_expression("integ(2*a)", &signals).unwrap();
        assert_eq!(integrated.values, vec![0.0, 3.0]);
    }

    #[test]
    fn numbers_support_fractions_and_exponents() {
        let a = signal("a", vec![0.0, 1.0, 2.0], vec![1.0, 2.0, 3.0]);
        let signals = refs([("a", &a)]);
        let result = evaluate_expression(".5*a + 1e1", &signals).unwrap();
        assert_eq!(result.values, vec![10.5, 11.0, 11.5]);
        let result = evaluate_expression("a * 2.5e-1", &signals).unwrap();
        assert_eq!(result.values, vec![0.25, 0.5, 0.75]);
    }
}
