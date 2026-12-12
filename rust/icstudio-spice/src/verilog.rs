//! Bounded gate-level Verilog front end: lexer, recursive-descent parser, and
//! lowering onto [`DigitalCircuit`] gates and DFFs.
//!
//! # Supported subset
//!
//! ```text
//! module NAME(input a, output [3:0] y);   // ANSI header
//! module NAME(a, y);                     // or a plain port list ...
//!   input [3:0] a; output y;              // ... with declarations in the body
//!   wire [1:0] w; reg [3:0] r;
//!   assign w = a[1:0] ^ {2{r[0]}};
//!   always @(posedge clk) r <= r + 1;
//!   always @(negedge clk) begin ... end
//!   always @(*) begin if (w) r = 4'd0; else r = 4'hF; end
//! endmodule
//! ```
//!
//! Declarations are 1-bit unless they carry a range `[msb:lsb]`; both
//! descending (`[3:0]`) and ascending (`[0:3]`) ranges are accepted. Vector
//! expressions are bit-selects `name[i]`, constant part-selects `name[hi:lo]`,
//! concatenation `{a, b}`, replication `{n{a}}`, sized literals (`4'b1010`,
//! `8'hFF`, `3'd5`), plain decimals, identifiers, `~`/`!`, bitwise `& | ^`,
//! logical `&& ||`, `+ -`, comparisons `== != < <= > >=`, and parentheses.
//! Clocked blocks must use nonblocking assignments (`<=`) and combinational
//! blocks blocking assignments (`=`); `if`/`else` nests and `begin`/`end`
//! blocks are supported. A combinational block that would infer a latch is
//! rejected.
//!
//! # Width rules
//!
//! Every expression has a width in bits:
//!
//! - An identifier or select has the width of its declaration or select.
//! - A sized literal has exactly its size. A plain decimal or unsized based
//!   literal is at least 32 bits ([`UNSIZED_LITERAL_WIDTH`]), widened to hold
//!   its value; a sized literal keeps its low bits when the written value
//!   needs more, exactly like Verilog.
//! - `~` keeps its operand's width. `& | ^` use the wider operand (the
//!   narrower one is zero-extended). `+ -` do the same and add one
//!   carry/borrow bit so `{cout, sum} = a + b` works; the top bit is the carry
//!   out for `+` and the carry out (no-borrow indicator) for `-`.
//! - Comparisons `== != < <= > >=` compare the zero-extended operands and
//!   yield one bit (unsigned ordering).
//! - `&& || !` reduce each operand with OR first (any nonzero bit is true) and
//!   yield one bit.
//! - `{a, b}` is the sum of the element widths and `{n{a}}` is `n` times the
//!   inner width.
//!
//! At an assignment the right-hand side is zero-extended to the target width.
//! A *wider* right-hand side is truncated only when the target is a bit/part
//! select (the explicit truncation), or the right-hand side is an operator
//! result (operations are evaluated at operand width and truncated to the
//! target), or it is an unsized literal whose value fits. Otherwise the
//! assignment is rejected, so a wider stored value never loses bits silently.
//!
//! # Bit ordering and net expansion
//!
//! A ranged declaration expands to one scalar net per index, named
//! `name[index]`. The right bound is always the least significant bit (the
//! Verilog rule), so `[0:3]` has index 0 as its MSB. Ports and selected bits
//! are listed least-significant first. A part-select `name[a:b]` names every
//! index between `a` and `b`; selected bits keep their declaration
//! significance. Declarations must precede use, and vectors are bounded by
//! [`MAX_VECTOR_WIDTH`] bits after expansion.
//!
//! # Lowering
//!
//! Each expression becomes a tree of `and`/`or`/`xor`/`not` gates driving
//! fresh nets; `if`/`else` becomes a mux (`and`/`or`/`not`), vectors become
//! one gate cone per bit, and each clocked target becomes one [`Dff`] per bit.
//! Addition and subtraction are ripple carry. `negedge` is lowered by
//! inverting the clock with a `not` gate, because the simulator's DFF samples
//! a rising edge. Constants are folded; a surviving literal is derived from
//! the first module input (`a ^ a` is 0, `~0` is 1), so it needs at least one
//! input net, and that input must be driven for the constant to be known.
//!
//! # Deliberately unsupported
//!
//! Memories, submodule/gate-primitive instantiation,
//! `for`/`while`/`repeat`/`forever`, `generate`, `case`, tasks/functions,
//! `initial` blocks, parameters, initial values, delays, ternary `?:`,
//! multiplication/division/modulo, shifts, variable (non-constant) selects,
//! `x`/`z` literals, and tri-state nets are rejected with an error naming the
//! construct. Every error carries a 1-based line and column.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::digital::{Dff, DigitalCircuit, Gate, GateKind, Logic};

/// Largest vector, literal, concatenation, or replication this front end
/// expands. Ranges and widths beyond it are rejected instead of allocating.
const MAX_VECTOR_WIDTH: usize = 4096;
/// Minimum width of an unsized literal (Verilog's 32-bit default); wider
/// values grow to fit.
const UNSIZED_LITERAL_WIDTH: usize = 32;

/// A 1-based source position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Position {
    /// 1-based line number.
    pub line: usize,
    /// 1-based column number, counted in characters.
    pub column: usize,
}

impl Position {
    /// A position at `line`/`column`.
    pub fn new(line: usize, column: usize) -> Position {
        Position { line, column }
    }
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}, column {}", self.line, self.column)
    }
}

/// A Verilog front-end error with an optional source position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerilogError {
    message: String,
    position: Option<Position>,
}

impl VerilogError {
    /// An error at a source position.
    pub fn new(message: impl Into<String>, position: Position) -> VerilogError {
        VerilogError {
            message: message.into(),
            position: Some(position),
        }
    }

    /// An error with no source position.
    pub fn without_position(message: impl Into<String>) -> VerilogError {
        VerilogError {
            message: message.into(),
            position: None,
        }
    }

    /// The human-readable message, without the position prefix.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The source position, when the error is tied to source text.
    pub fn position(&self) -> Option<Position> {
        self.position
    }
}

impl fmt::Display for VerilogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.position {
            Some(position) => write!(f, "{position}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for VerilogError {}

// ---------------------------------------------------------------------------
// Expressions
// ---------------------------------------------------------------------------

/// A 1-bit expression.
#[derive(Debug, Clone, PartialEq)]
struct Expr {
    kind: ExprKind,
    position: Position,
}

#[derive(Debug, Clone, PartialEq)]
enum ExprKind {
    Ident(String),
    Literal(Logic),
    Not(Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Xor(Box<Expr>, Box<Expr>),
    Mux(Box<Expr>, Box<Expr>, Box<Expr>),
}

impl Expr {
    fn new(kind: ExprKind, position: Position) -> Expr {
        Expr { kind, position }
    }

    fn ident(name: &str, position: Position) -> Expr {
        Expr::new(ExprKind::Ident(name.to_string()), position)
    }

    fn not(inner: Expr, position: Position) -> Expr {
        Expr::new(ExprKind::Not(Box::new(inner)), position)
    }

    fn and(left: Expr, right: Expr, position: Position) -> Expr {
        Expr::new(ExprKind::And(Box::new(left), Box::new(right)), position)
    }

    fn or(left: Expr, right: Expr, position: Position) -> Expr {
        Expr::new(ExprKind::Or(Box::new(left), Box::new(right)), position)
    }

    fn xor(left: Expr, right: Expr, position: Position) -> Expr {
        Expr::new(ExprKind::Xor(Box::new(left), Box::new(right)), position)
    }

    fn mux(condition: Expr, yes: Expr, no: Expr, position: Position) -> Expr {
        Expr::new(
            ExprKind::Mux(Box::new(condition), Box::new(yes), Box::new(no)),
            position,
        )
    }
}

/// Builds an `if`/`else` mux expression, folding the trivial cases.
fn mux_expr(condition: Expr, yes: Expr, no: Expr, position: Position) -> Expr {
    if yes == no {
        return yes;
    }
    match (&yes.kind, &no.kind) {
        (ExprKind::Literal(Logic::One), ExprKind::Literal(Logic::Zero)) => condition,
        (ExprKind::Literal(Logic::Zero), ExprKind::Literal(Logic::One)) => {
            Expr::not(condition, position)
        }
        _ => Expr::mux(condition, yes, no, position),
    }
}

// ---------------------------------------------------------------------------
// Vectors
// ---------------------------------------------------------------------------

/// A vector range `[left:right]` from a declaration.
///
/// The right bound is always the least significant bit, matching Verilog:
/// `[3:0]` is the usual descending range and `[0:3]` is ascending with index 0
/// as the MSB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Range {
    left: usize,
    right: usize,
}

impl Range {
    fn width(self) -> usize {
        self.left.abs_diff(self.right) + 1
    }

    fn contains(self, index: usize) -> bool {
        let low = self.left.min(self.right);
        let high = self.left.max(self.right);
        (low..=high).contains(&index)
    }

    /// Every index, least significant first.
    fn indices(self) -> Vec<usize> {
        if self.left >= self.right {
            (self.right..=self.left).collect()
        } else {
            (self.left..=self.right).rev().collect()
        }
    }
}

impl fmt::Display for Range {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}:{}]", self.left, self.right)
    }
}

/// The net name of one bit: `name` for a 1-bit scalar, `name[index]` for a
/// ranged declaration.
fn bit_net_name(name: &str, range: Option<Range>, index: usize) -> String {
    match range {
        None => name.to_string(),
        Some(_) => format!("{name}[{index}]"),
    }
}

/// How a vector expression got its width, which decides whether an assignment
/// may truncate it. See the module docs' width rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WidthKind {
    /// A stored value: identifier, select, concatenation, or sized literal.
    Value,
    /// An operator result, evaluated at operand width.
    Operation,
    /// An unsized literal, which adapts to its context.
    Unsized,
}

/// A multi-bit expression: `bits[0]` is the least significant bit.
#[derive(Debug, Clone, PartialEq)]
struct VecExpr {
    bits: Vec<Expr>,
    position: Position,
    kind: WidthKind,
}

impl VecExpr {
    fn new(bits: Vec<Expr>, position: Position, kind: WidthKind) -> VecExpr {
        debug_assert!(!bits.is_empty(), "a vector expression has at least one bit");
        VecExpr {
            bits,
            position,
            kind,
        }
    }

    fn value(bits: Vec<Expr>, position: Position) -> VecExpr {
        VecExpr::new(bits, position, WidthKind::Value)
    }

    fn operation(bits: Vec<Expr>, position: Position) -> VecExpr {
        VecExpr::new(bits, position, WidthKind::Operation)
    }

    fn width(&self) -> usize {
        self.bits.len()
    }

    /// Zero-extends to `width`, which must not be smaller.
    fn extend(&self, width: usize, position: Position) -> VecExpr {
        let mut bits = self.bits.clone();
        while bits.len() < width {
            bits.push(literal_expr(false, position));
        }
        VecExpr::new(bits, position, self.kind)
    }
}

fn literal_expr(one: bool, position: Position) -> Expr {
    Expr::new(
        ExprKind::Literal(if one { Logic::One } else { Logic::Zero }),
        position,
    )
}

/// Applies a two-input scalar operator bit by bit over the wider width.
fn vector_bitwise(
    left: &VecExpr,
    right: &VecExpr,
    op: fn(Expr, Expr, Position) -> Expr,
    position: Position,
) -> VecExpr {
    let width = left.width().max(right.width());
    let left = left.extend(width, position);
    let right = right.extend(width, position);
    let bits = left
        .bits
        .into_iter()
        .zip(right.bits)
        .map(|(left, right)| op(left, right, position))
        .collect();
    VecExpr::operation(bits, position)
}

fn vector_not(expr: &VecExpr, position: Position) -> VecExpr {
    let bits = expr
        .bits
        .iter()
        .cloned()
        .map(|bit| Expr::not(bit, position))
        .collect();
    VecExpr::operation(bits, position)
}

/// Ripple-carry add (`subtract == false`) or two's-complement subtract.
///
/// The result is one bit wider than the operands: the top bit is the carry out
/// for `+` and the carry out (no-borrow indicator) for `-`.
fn vector_add_sub(left: &VecExpr, right: &VecExpr, subtract: bool, position: Position) -> VecExpr {
    let width = left.width().max(right.width());
    let left = left.extend(width, position);
    let right = right.extend(width, position);
    let mut carry = literal_expr(subtract, position);
    let mut bits = Vec::with_capacity(width + 1);
    for index in 0..width {
        let a = left.bits[index].clone();
        let b = if subtract {
            Expr::not(right.bits[index].clone(), position)
        } else {
            right.bits[index].clone()
        };
        let half = Expr::xor(a.clone(), b.clone(), position);
        bits.push(Expr::xor(half.clone(), carry.clone(), position));
        let both = Expr::and(a, b, position);
        let propagated = Expr::and(carry, half, position);
        carry = Expr::or(both, propagated, position);
    }
    bits.push(carry);
    VecExpr::operation(bits, position)
}

/// Bitwise equality of the zero-extended operands as one scalar expression.
fn equal_bits(left: &VecExpr, right: &VecExpr, position: Position) -> Expr {
    let width = left.width().max(right.width());
    let left = left.extend(width, position);
    let right = right.extend(width, position);
    let mut equal = literal_expr(true, position);
    for index in 0..width {
        let differs = Expr::xor(
            left.bits[index].clone(),
            right.bits[index].clone(),
            position,
        );
        equal = Expr::and(equal, Expr::not(differs, position), position);
    }
    equal
}

/// Unsigned `left < right` over the zero-extended operands.
///
/// Scans from the LSB and lets each more significant bit override the lower
/// result: `less = (!a & b) | ((a == b) & less)`.
fn less_than_bits(left: &VecExpr, right: &VecExpr, position: Position) -> Expr {
    let width = left.width().max(right.width());
    let left = left.extend(width, position);
    let right = right.extend(width, position);
    let mut less = literal_expr(false, position);
    for index in 0..width {
        let a = left.bits[index].clone();
        let b = right.bits[index].clone();
        let bit_less = Expr::and(Expr::not(a.clone(), position), b.clone(), position);
        let differs = Expr::xor(a, b, position);
        let same = Expr::not(differs, position);
        less = Expr::or(bit_less, Expr::and(same, less, position), position);
    }
    less
}

/// Comparison operators over vectors; the result is one bit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompareOp {
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
}

fn vector_compare(left: &VecExpr, right: &VecExpr, op: CompareOp, position: Position) -> VecExpr {
    let bit = match op {
        CompareOp::Equal => equal_bits(left, right, position),
        CompareOp::NotEqual => Expr::not(equal_bits(left, right, position), position),
        CompareOp::Less => less_than_bits(left, right, position),
        CompareOp::LessEqual => {
            let less = less_than_bits(left, right, position);
            let equal = equal_bits(left, right, position);
            Expr::or(less, equal, position)
        }
        CompareOp::Greater => less_than_bits(right, left, position),
        CompareOp::GreaterEqual => Expr::not(less_than_bits(left, right, position), position),
    };
    VecExpr::operation(vec![bit], position)
}

/// `&&`/`||` over the truthiness (reduce-or) of both operands, one bit.
fn vector_logical(left: &VecExpr, right: &VecExpr, and: bool, position: Position) -> VecExpr {
    let left = reduce_or_bits(left);
    let right = reduce_or_bits(right);
    let bit = if and {
        Expr::and(left, right, position)
    } else {
        Expr::or(left, right, position)
    };
    VecExpr::operation(vec![bit], position)
}

/// Reduces a vector to its truthiness: the OR of every bit.
fn reduce_or_bits(expr: &VecExpr) -> Expr {
    let mut bits = expr.bits.iter().cloned();
    let first = bits.next().expect("a vector expression is never empty");
    bits.fold(first, |left, right| Expr::or(left, right, expr.position))
}

/// Concatenates parts, the last part being the least significant.
fn concat_parts(parts: &[VecExpr], position: Position) -> Result<VecExpr, VerilogError> {
    let mut bits = Vec::new();
    for part in parts.iter().rev() {
        bits.extend(part.bits.iter().cloned());
    }
    if bits.len() > MAX_VECTOR_WIDTH {
        return Err(VerilogError::new(
            format!(
                "a concatenation of {} bits exceeds the {MAX_VECTOR_WIDTH}-bit limit",
                bits.len()
            ),
            position,
        ));
    }
    Ok(VecExpr::value(bits, position))
}

fn replicate(count: usize, part: &VecExpr, position: Position) -> Result<VecExpr, VerilogError> {
    if count == 0 {
        return Err(VerilogError::new(
            "a replication count must be positive",
            position,
        ));
    }
    let width = part.width().saturating_mul(count);
    if width > MAX_VECTOR_WIDTH {
        return Err(VerilogError::new(
            format!("a replication of {width} bits exceeds the {MAX_VECTOR_WIDTH}-bit limit"),
            position,
        ));
    }
    let mut bits = Vec::with_capacity(width);
    for _ in 0..count {
        bits.extend(part.bits.iter().cloned());
    }
    Ok(VecExpr::value(bits, position))
}

/// Fits `expr` to `width` under the documented assignment policy.
fn fit_width(
    expr: &VecExpr,
    width: usize,
    target_is_select: bool,
    position: Position,
) -> Result<VecExpr, VerilogError> {
    if expr.width() == width {
        return Ok(expr.clone());
    }
    if expr.width() < width {
        return Ok(expr.extend(width, position));
    }
    if target_is_select || expr.kind == WidthKind::Operation {
        return Ok(VecExpr::new(
            expr.bits[..width].to_vec(),
            position,
            WidthKind::Value,
        ));
    }
    if expr.kind == WidthKind::Unsized {
        let fits = expr.bits[width..]
            .iter()
            .all(|bit| matches!(&bit.kind, ExprKind::Literal(Logic::Zero)));
        if fits {
            return Ok(VecExpr::new(
                expr.bits[..width].to_vec(),
                position,
                WidthKind::Value,
            ));
        }
        return Err(VerilogError::new(
            format!(
                "the unsized literal value does not fit in {width} bits; write a wider target or an explicit part-select"
            ),
            position,
        ));
    }
    Err(VerilogError::new(
        format!(
            "assignment of a {}-bit value to a {}-bit target would truncate; add an explicit part-select or bit-select",
            expr.width(),
            width
        ),
        position,
    ))
}

// ---------------------------------------------------------------------------
// Lexer
// ---------------------------------------------------------------------------

/// A numeric literal token: `[size]'[base]digits` or a plain decimal.
#[derive(Debug, Clone, PartialEq, Eq)]
struct NumberToken {
    /// The size written before the base, when present.
    width: Option<usize>,
    /// 2, 8, 10, or 16.
    base: u32,
    /// Digits with underscores removed, as written.
    digits: String,
}

impl NumberToken {
    fn text(&self) -> String {
        if self.width.is_none() && self.base == 10 {
            return self.digits.clone();
        }
        let base = match self.base {
            2 => 'b',
            8 => 'o',
            10 => 'd',
            _ => 'h',
        };
        match self.width {
            Some(width) => format!("{width}'{base}{}", self.digits),
            None => format!("'{base}{}", self.digits),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum TokenKind {
    Ident(String),
    Number(NumberToken),
    LeftParen,
    RightParen,
    LeftBracket,
    RightBracket,
    LeftBrace,
    RightBrace,
    Comma,
    Semicolon,
    Colon,
    Dot,
    Hash,
    At,
    Star,
    Question,
    Equals,
    LessEqual,
    EqualEqual,
    NotEqual,
    Tilde,
    Bang,
    Ampersand,
    Pipe,
    Caret,
    AndAnd,
    OrOr,
    Plus,
    Minus,
    Slash,
    Percent,
    Less,
    Greater,
    GreaterEqual,
    EndOfInput,
}

impl TokenKind {
    fn describe(&self) -> String {
        match self {
            TokenKind::Ident(name) => format!("identifier '{name}'"),
            TokenKind::Number(number) => format!("number '{}'", number.text()),
            TokenKind::LeftParen => "'('".to_string(),
            TokenKind::RightParen => "')'".to_string(),
            TokenKind::LeftBracket => "'['".to_string(),
            TokenKind::RightBracket => "']'".to_string(),
            TokenKind::LeftBrace => "'{'".to_string(),
            TokenKind::RightBrace => "'}'".to_string(),
            TokenKind::Comma => "','".to_string(),
            TokenKind::Semicolon => "';'".to_string(),
            TokenKind::Colon => "':'".to_string(),
            TokenKind::Dot => "'.'".to_string(),
            TokenKind::Hash => "'#'".to_string(),
            TokenKind::At => "'@'".to_string(),
            TokenKind::Star => "'*'".to_string(),
            TokenKind::Question => "'?'".to_string(),
            TokenKind::Equals => "'='".to_string(),
            TokenKind::LessEqual => "'<='".to_string(),
            TokenKind::EqualEqual => "'=='".to_string(),
            TokenKind::NotEqual => "'!='".to_string(),
            TokenKind::Tilde => "'~'".to_string(),
            TokenKind::Bang => "'!'".to_string(),
            TokenKind::Ampersand => "'&'".to_string(),
            TokenKind::Pipe => "'|'".to_string(),
            TokenKind::Caret => "'^'".to_string(),
            TokenKind::AndAnd => "'&&'".to_string(),
            TokenKind::OrOr => "'||'".to_string(),
            TokenKind::Plus => "'+'".to_string(),
            TokenKind::Minus => "'-'".to_string(),
            TokenKind::Slash => "'/'".to_string(),
            TokenKind::Percent => "'%'".to_string(),
            TokenKind::Less => "'<'".to_string(),
            TokenKind::Greater => "'>'".to_string(),
            TokenKind::GreaterEqual => "'>='".to_string(),
            TokenKind::EndOfInput => "end of input".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Token {
    kind: TokenKind,
    position: Position,
}

struct Lexer {
    characters: Vec<char>,
    index: usize,
    line: usize,
    column: usize,
}

impl Lexer {
    fn new(source: &str) -> Lexer {
        Lexer {
            characters: source.chars().collect(),
            index: 0,
            line: 1,
            column: 1,
        }
    }

    fn position(&self) -> Position {
        Position::new(self.line, self.column)
    }

    fn peek(&self) -> Option<char> {
        self.characters.get(self.index).copied()
    }

    fn peek_ahead(&self, offset: usize) -> Option<char> {
        self.characters.get(self.index + offset).copied()
    }

    fn advance(&mut self) -> Option<char> {
        let character = self.peek()?;
        self.index += 1;
        if character == '\n' {
            self.line += 1;
            self.column = 1;
        } else {
            self.column += 1;
        }
        Some(character)
    }

    fn skip_trivia(&mut self) -> Result<(), VerilogError> {
        loop {
            match self.peek() {
                Some(' ' | '\t' | '\r' | '\n') => {
                    self.advance();
                }
                Some('/') if self.peek_ahead(1) == Some('/') => {
                    while let Some(character) = self.advance() {
                        if character == '\n' {
                            break;
                        }
                    }
                }
                Some('/') if self.peek_ahead(1) == Some('*') => {
                    let start = self.position();
                    self.advance();
                    self.advance();
                    loop {
                        match self.advance() {
                            None => {
                                return Err(VerilogError::new("unterminated block comment", start));
                            }
                            Some('*') if self.peek() == Some('/') => {
                                self.advance();
                                break;
                            }
                            Some(_) => {}
                        }
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn identifier(&mut self) -> String {
        let mut name = String::new();
        while let Some(character) = self.peek() {
            if character.is_ascii_alphanumeric() || character == '_' || character == '$' {
                name.push(character);
                self.advance();
            } else {
                break;
            }
        }
        name
    }

    /// Lexes a decimal, sized, or unsized based literal.
    fn number(&mut self, start: Position) -> Result<TokenKind, VerilogError> {
        let mut size = String::new();
        while let Some(digit) = self.peek().filter(char::is_ascii_digit) {
            size.push(digit);
            self.advance();
        }
        if self.peek() != Some('\'') {
            return Ok(TokenKind::Number(NumberToken {
                width: None,
                base: 10,
                digits: size,
            }));
        }
        self.advance();
        let Some(base_character) = self.advance() else {
            return Err(VerilogError::new("unterminated literal", start));
        };
        let base = match base_character.to_ascii_lowercase() {
            'b' => 2,
            'o' => 8,
            'd' => 10,
            'h' => 16,
            other => {
                return Err(VerilogError::new(
                    format!("unsupported literal base '{other}': use 'b, 'o, 'd, or 'h"),
                    start,
                ));
            }
        };
        let mut digits = String::new();
        while let Some(character) = self.peek() {
            if !character.is_ascii_alphanumeric() && character != '_' {
                break;
            }
            if character != '_' {
                digits.push(character);
            }
            self.advance();
        }
        if digits.is_empty() {
            return Err(VerilogError::new("literal has no digits", start));
        }
        let width = if size.is_empty() {
            None
        } else {
            Some(size.parse::<usize>().map_err(|_| {
                VerilogError::new(format!("literal size '{size}' is too large"), start)
            })?)
        };
        Ok(TokenKind::Number(NumberToken {
            width,
            base,
            digits,
        }))
    }
}

fn tokenize(source: &str) -> Result<Vec<Token>, VerilogError> {
    let mut lexer = Lexer::new(source);
    let mut tokens = Vec::new();
    loop {
        lexer.skip_trivia()?;
        let position = lexer.position();
        let Some(character) = lexer.peek() else {
            tokens.push(Token {
                kind: TokenKind::EndOfInput,
                position,
            });
            return Ok(tokens);
        };
        let kind = match character {
            c if c.is_ascii_alphabetic() || c == '_' => TokenKind::Ident(lexer.identifier()),
            c if c.is_ascii_digit() => lexer.number(position)?,
            '(' => {
                lexer.advance();
                TokenKind::LeftParen
            }
            ')' => {
                lexer.advance();
                TokenKind::RightParen
            }
            '[' => {
                lexer.advance();
                TokenKind::LeftBracket
            }
            ']' => {
                lexer.advance();
                TokenKind::RightBracket
            }
            '{' => {
                lexer.advance();
                TokenKind::LeftBrace
            }
            '}' => {
                lexer.advance();
                TokenKind::RightBrace
            }
            ',' => {
                lexer.advance();
                TokenKind::Comma
            }
            ';' => {
                lexer.advance();
                TokenKind::Semicolon
            }
            ':' => {
                lexer.advance();
                TokenKind::Colon
            }
            '.' => {
                lexer.advance();
                TokenKind::Dot
            }
            '#' => {
                lexer.advance();
                TokenKind::Hash
            }
            '@' => {
                lexer.advance();
                TokenKind::At
            }
            '*' => {
                lexer.advance();
                TokenKind::Star
            }
            '?' => {
                lexer.advance();
                TokenKind::Question
            }
            '=' if lexer.peek_ahead(1) == Some('=') => {
                lexer.advance();
                lexer.advance();
                TokenKind::EqualEqual
            }
            '=' => {
                lexer.advance();
                TokenKind::Equals
            }
            '<' if lexer.peek_ahead(1) == Some('=') => {
                lexer.advance();
                lexer.advance();
                TokenKind::LessEqual
            }
            '<' => {
                lexer.advance();
                TokenKind::Less
            }
            '>' if lexer.peek_ahead(1) == Some('=') => {
                lexer.advance();
                lexer.advance();
                TokenKind::GreaterEqual
            }
            '>' => {
                lexer.advance();
                TokenKind::Greater
            }
            '!' if lexer.peek_ahead(1) == Some('=') => {
                lexer.advance();
                lexer.advance();
                TokenKind::NotEqual
            }
            '!' => {
                lexer.advance();
                TokenKind::Bang
            }
            '&' if lexer.peek_ahead(1) == Some('&') => {
                lexer.advance();
                lexer.advance();
                TokenKind::AndAnd
            }
            '&' => {
                lexer.advance();
                TokenKind::Ampersand
            }
            '|' if lexer.peek_ahead(1) == Some('|') => {
                lexer.advance();
                lexer.advance();
                TokenKind::OrOr
            }
            '|' => {
                lexer.advance();
                TokenKind::Pipe
            }
            '^' => {
                lexer.advance();
                TokenKind::Caret
            }
            '~' => {
                lexer.advance();
                TokenKind::Tilde
            }
            '+' => {
                lexer.advance();
                TokenKind::Plus
            }
            '-' => {
                lexer.advance();
                TokenKind::Minus
            }
            '/' => {
                lexer.advance();
                TokenKind::Slash
            }
            '%' => {
                lexer.advance();
                TokenKind::Percent
            }
            '$' => {
                return Err(VerilogError::new(
                    "system tasks and directives ('$...') are not supported",
                    position,
                ));
            }
            '`' => {
                return Err(VerilogError::new(
                    "compiler directives ('`...') are not supported",
                    position,
                ));
            }
            other => {
                return Err(VerilogError::new(
                    format!("unexpected character '{other}'"),
                    position,
                ));
            }
        };
        tokens.push(Token { kind, position });
    }
}

/// The numeric value of a literal when it is a plain non-negative integer that
/// fits in a machine word (used for range bounds, select indices, and
/// replication counts).
fn number_value(number: &NumberToken) -> Option<usize> {
    let mut value: usize = 0;
    for digit in number.digits.chars() {
        let digit = digit.to_digit(number.base)? as usize;
        value = value
            .checked_mul(number.base as usize)?
            .checked_add(digit)?;
    }
    Some(value)
}

/// Expands literal digits to bits, least significant first.
fn digits_to_bits(digits: &str, base: u32) -> Result<Vec<bool>, String> {
    if digits
        .chars()
        .any(|digit| matches!(digit.to_ascii_lowercase(), 'x' | 'z' | '?'))
    {
        return Err("x/z literals are not supported in the bounded Verilog subset".to_string());
    }
    match base {
        2 | 8 | 16 => {
            let per_digit = match base {
                2 => 1,
                8 => 3,
                _ => 4,
            };
            let mut bits = Vec::new();
            for character in digits.chars().rev() {
                let value = character
                    .to_digit(base)
                    .ok_or_else(|| format!("invalid base-{base} digit '{character}'"))?;
                for index in 0..per_digit {
                    bits.push((value >> index) & 1 == 1);
                }
            }
            while bits.len() > 1 && bits.last() == Some(&false) {
                bits.pop();
            }
            Ok(bits)
        }
        10 => {
            // Arbitrary precision: base 2^32 limbs, value = value * 10 + digit.
            let mut limbs: Vec<u32> = vec![0];
            for character in digits.chars() {
                let digit = character
                    .to_digit(10)
                    .ok_or_else(|| format!("invalid decimal digit '{character}'"))?;
                let mut carry = u64::from(digit);
                for limb in &mut limbs {
                    let value = u64::from(*limb) * 10 + carry;
                    *limb = value as u32;
                    carry = value >> 32;
                }
                if carry > 0 {
                    limbs.push(carry as u32);
                }
            }
            let mut bits = Vec::new();
            for limb in &limbs {
                for index in 0..32 {
                    bits.push((limb >> index) & 1 == 1);
                }
            }
            while bits.len() > 1 && bits.last() == Some(&false) {
                bits.pop();
            }
            Ok(bits)
        }
        other => Err(format!("unsupported literal base {other}")),
    }
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

/// Port or net direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Input,
    Output,
}

impl Direction {
    fn name(self) -> &'static str {
        match self {
            Direction::Input => "input",
            Direction::Output => "output",
        }
    }
}

/// Wire versus reg.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NetKind {
    Wire,
    Reg,
}

#[derive(Debug, Clone)]
struct Declaration {
    name: String,
    direction: Option<Direction>,
    kind: Option<NetKind>,
    range: Option<Range>,
    position: Position,
}

/// An assignment target: a whole net or a constant bit/part select of it.
#[derive(Debug, Clone)]
struct LValue {
    /// Base net name.
    name: String,
    /// Selected slot positions within the declaration, least significant first.
    slots: Vec<usize>,
    /// Matching scalar net names, least significant first.
    nets: Vec<String>,
    /// Whether the source wrote an explicit select (which permits truncation).
    explicit: bool,
}

#[derive(Debug, Clone)]
struct Assign {
    target: LValue,
    expression: VecExpr,
    position: Position,
}

#[derive(Debug, Clone)]
enum AlwaysKind {
    PosEdge(String),
    NegEdge(String),
    Combinational,
}

#[derive(Debug, Clone)]
struct AlwaysBlock {
    kind: AlwaysKind,
    statements: Vec<Stmt>,
    position: Position,
}

#[derive(Debug, Clone)]
enum Stmt {
    Assign {
        target: LValue,
        nonblocking: bool,
        expression: VecExpr,
        position: Position,
    },
    If {
        condition: VecExpr,
        then_branch: Vec<Stmt>,
        else_branch: Option<Vec<Stmt>>,
        position: Position,
    },
}

/// The parsed module before lowering.
#[derive(Debug, Clone)]
struct ModuleIr {
    name: String,
    /// Port names from a non-ANSI header, with positions, to be declared later.
    ports: Vec<(String, Position)>,
    declarations: Vec<Declaration>,
    assigns: Vec<Assign>,
    always_blocks: Vec<AlwaysBlock>,
}

struct Parser {
    tokens: Vec<Token>,
    index: usize,
    /// Ranges of names declared so far; declarations must precede use.
    ranges: BTreeMap<String, Option<Range>>,
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Parser {
        Parser {
            tokens,
            index: 0,
            ranges: BTreeMap::new(),
        }
    }

    fn position(&self) -> Position {
        self.tokens[self.index].position
    }

    fn peek_kind(&self) -> &TokenKind {
        &self.tokens[self.index].kind
    }

    fn describe_current(&self) -> String {
        self.peek_kind().describe()
    }

    fn advance(&mut self) -> Token {
        let token = self.tokens[self.index].clone();
        if self.index + 1 < self.tokens.len() {
            self.index += 1;
        }
        token
    }

    fn at_end(&self) -> bool {
        matches!(self.peek_kind(), TokenKind::EndOfInput)
    }

    fn check(&self, expected: &TokenKind) -> bool {
        std::mem::discriminant(self.peek_kind()) == std::mem::discriminant(expected)
    }

    fn eat(&mut self, expected: &TokenKind) -> bool {
        if self.check(expected) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, expected: TokenKind, what: &str) -> Result<Token, VerilogError> {
        if self.check(&expected) {
            Ok(self.advance())
        } else {
            Err(self.error(format!(
                "expected {what}, found {}",
                self.describe_current()
            )))
        }
    }

    fn error(&self, message: impl Into<String>) -> VerilogError {
        VerilogError::new(message, self.position())
    }

    fn keyword(&mut self, word: &str) -> bool {
        if let TokenKind::Ident(name) = self.peek_kind()
            && name == word
        {
            self.advance();
            return true;
        }
        false
    }

    fn identifier(&mut self, what: &str) -> Result<String, VerilogError> {
        match self.peek_kind().clone() {
            TokenKind::Ident(name) => {
                self.advance();
                Ok(name)
            }
            _ => Err(self.error(format!(
                "expected {what}, found {}",
                self.describe_current()
            ))),
        }
    }

    fn direction_keyword(&mut self) -> Option<Direction> {
        if self.keyword("input") {
            Some(Direction::Input)
        } else if self.keyword("output") {
            Some(Direction::Output)
        } else {
            None
        }
    }

    fn net_kind_keyword(&mut self) -> Option<NetKind> {
        if self.keyword("wire") {
            Some(NetKind::Wire)
        } else if self.keyword("reg") {
            Some(NetKind::Reg)
        } else {
            None
        }
    }

    fn peek_at(&self, offset: usize) -> &TokenKind {
        let index = (self.index + offset).min(self.tokens.len() - 1);
        &self.tokens[index].kind
    }

    /// Parses a constant non-negative integer (a range bound, select index, or
    /// replication count).
    fn constant_usize(&mut self, what: &str) -> Result<usize, VerilogError> {
        let position = self.position();
        match self.peek_kind().clone() {
            TokenKind::Number(number) => {
                self.advance();
                number_value(&number).ok_or_else(|| {
                    VerilogError::new(
                        format!(
                            "{what} must be a non-negative integer constant that fits in a machine word"
                        ),
                        position,
                    )
                })
            }
            _ => Err(VerilogError::new(
                format!(
                    "{what} must be a constant integer; non-constant selects and variable indices are not supported"
                ),
                position,
            )),
        }
    }

    /// Parses an optional `[msb:lsb]` range.
    fn range(&mut self, what: &str) -> Result<Option<Range>, VerilogError> {
        if !self.check(&TokenKind::LeftBracket) {
            return Ok(None);
        }
        let position = self.position();
        self.advance();
        let left = self.constant_usize("a range bound")?;
        self.expect(TokenKind::Colon, "':' between range bounds")?;
        let right = self.constant_usize("a range bound")?;
        self.expect(TokenKind::RightBracket, "']' after a range")?;
        let range = Range { left, right };
        if range.width() > MAX_VECTOR_WIDTH {
            return Err(VerilogError::new(
                format!(
                    "{what} width {} exceeds the {MAX_VECTOR_WIDTH}-bit limit",
                    range.width()
                ),
                position,
            ));
        }
        Ok(Some(range))
    }

    fn declare_range(&mut self, name: &str, range: Option<Range>) {
        self.ranges.insert(name.to_string(), range);
    }

    fn lookup_range(&self, name: &str) -> Option<Option<Range>> {
        self.ranges.get(name).copied()
    }

    fn undeclared(&self, name: &str, position: Position) -> VerilogError {
        VerilogError::new(
            format!("undeclared net '{name}'; declarations must precede use"),
            position,
        )
    }

    /// Every bit net of a declared name, least significant first.
    fn vector_bits(&self, name: &str, position: Position) -> Result<Vec<Expr>, VerilogError> {
        let range = self
            .lookup_range(name)
            .ok_or_else(|| self.undeclared(name, position))?;
        Ok(match range {
            None => vec![Expr::ident(name, position)],
            Some(range) => range
                .indices()
                .into_iter()
                .map(|index| Expr::ident(&bit_net_name(name, Some(range), index), position))
                .collect(),
        })
    }

    /// Parses `[n]` or `[n:m]` and resolves it to selected indices, least
    /// significant first, validating them against the declaration.
    fn select_indices(
        &mut self,
        name: &str,
        position: Position,
    ) -> Result<Vec<usize>, VerilogError> {
        self.expect(TokenKind::LeftBracket, "'['")?;
        let first = self.constant_usize("a bit-select index")?;
        let (low, high) = if self.eat(&TokenKind::Colon) {
            let second = self.constant_usize("a part-select bound")?;
            (first.min(second), first.max(second))
        } else {
            (first, first)
        };
        self.expect(TokenKind::RightBracket, "']' after a select")?;
        let range = self
            .lookup_range(name)
            .ok_or_else(|| self.undeclared(name, position))?;
        match range {
            None => {
                if high != 0 {
                    return Err(VerilogError::new(
                        format!("select [{low}:{high}] is out of range for 1-bit net '{name}'"),
                        position,
                    ));
                }
                Ok(vec![0])
            }
            Some(range) => {
                if !range.contains(low) || !range.contains(high) {
                    return Err(VerilogError::new(
                        format!("select [{low}:{high}] is out of range for '{name}'{range}"),
                        position,
                    ));
                }
                Ok(range
                    .indices()
                    .into_iter()
                    .filter(|index| (low..=high).contains(index))
                    .collect())
            }
        }
    }

    fn lvalue(&mut self, what: &str) -> Result<LValue, VerilogError> {
        let position = self.position();
        let name = self.identifier(what)?;
        let range = self
            .lookup_range(&name)
            .ok_or_else(|| self.undeclared(&name, position))?;
        let all = range.map(Range::indices).unwrap_or_else(|| vec![0]);
        let (selected, explicit) = if self.check(&TokenKind::LeftBracket) {
            (self.select_indices(&name, position)?, true)
        } else {
            (all.clone(), false)
        };
        let slots = selected
            .iter()
            .map(|index| {
                all.iter()
                    .position(|candidate| candidate == index)
                    .expect("selected indices come from the declaration")
            })
            .collect();
        let nets = selected
            .iter()
            .map(|index| bit_net_name(&name, range, *index))
            .collect();
        Ok(LValue {
            name,
            slots,
            nets,
            explicit,
        })
    }

    fn module(&mut self) -> Result<ModuleIr, VerilogError> {
        if !self.keyword("module") {
            return Err(self.error("expected 'module'"));
        }
        let name = self.identifier("a module name")?;
        let mut ports = Vec::new();
        let mut declarations = Vec::new();
        self.expect(TokenKind::LeftParen, "'(' after the module name")?;
        if !self.check(&TokenKind::RightParen) {
            let mut inherited: Option<(Direction, Option<NetKind>, Option<Range>)> = None;
            loop {
                let port_position = self.position();
                let explicit_direction = self.direction_keyword();
                let explicit_kind = self.net_kind_keyword();
                let explicit_range = self.range("a port")?;
                let (direction, kind, range) = if let Some(direction) = explicit_direction {
                    let entry = (direction, explicit_kind, explicit_range);
                    inherited = Some(entry);
                    (Some(direction), explicit_kind, explicit_range)
                } else if explicit_kind.is_some() || explicit_range.is_some() {
                    match inherited {
                        Some((direction, _, _)) => {
                            let entry = (direction, explicit_kind, explicit_range);
                            inherited = Some(entry);
                            (Some(direction), explicit_kind, explicit_range)
                        }
                        None => {
                            return Err(VerilogError::new(
                                "'wire'/'reg' or a range in a port list needs a direction ('input'/'output')",
                                port_position,
                            ));
                        }
                    }
                } else if let Some(entry) = inherited {
                    // A bare name after a directed port keeps that direction,
                    // net kind, and range.
                    (Some(entry.0), entry.1, entry.2)
                } else {
                    (None, None, None)
                };
                let port = self.identifier("a port name")?;
                self.declare_range(&port, range);
                if direction.is_some() {
                    declarations.push(Declaration {
                        name: port,
                        direction,
                        kind,
                        range,
                        position: port_position,
                    });
                } else {
                    ports.push((port, port_position));
                }
                if self.eat(&TokenKind::Comma) {
                    continue;
                }
                break;
            }
        }
        self.expect(TokenKind::RightParen, "')' after the port list")?;
        self.expect(TokenKind::Semicolon, "';' after the module header")?;

        let mut assigns = Vec::new();
        let mut always_blocks = Vec::new();
        loop {
            if self.keyword("endmodule") {
                break;
            }
            if self.at_end() {
                return Err(self.error("expected 'endmodule'"));
            }
            let position = self.position();
            if self.keyword("inout") {
                return Err(VerilogError::new(
                    "inout ports are not supported in the bounded Verilog subset",
                    position,
                ));
            }
            if let Some(direction) = self.direction_keyword() {
                let kind = self.net_kind_keyword();
                self.body_declaration(&mut declarations, Some(direction), kind, position)?;
            } else if let Some(kind) = self.net_kind_keyword() {
                self.body_declaration(&mut declarations, None, Some(kind), position)?;
            } else if self.keyword("assign") {
                let target = self.lvalue("an assign target")?;
                self.expect(TokenKind::Equals, "'=' in an assign")?;
                let expression = self.expression()?;
                self.expect(TokenKind::Semicolon, "';' after an assign")?;
                assigns.push(Assign {
                    target,
                    expression,
                    position,
                });
            } else if self.keyword("always") {
                always_blocks.push(self.always(position)?);
            } else if self.keyword("initial") {
                return Err(VerilogError::new(
                    "initial blocks are not supported",
                    position,
                ));
            } else if self.keyword("parameter") || self.keyword("localparam") {
                return Err(VerilogError::new("parameters are not supported", position));
            } else if self.keyword("generate") {
                return Err(VerilogError::new(
                    "generate blocks are not supported",
                    position,
                ));
            } else if self.keyword("for") {
                return Err(VerilogError::new("for loops are not supported", position));
            } else if self.keyword("task") || self.keyword("function") {
                return Err(VerilogError::new(
                    "tasks and functions are not supported",
                    position,
                ));
            } else if self.keyword("begin") {
                return Err(VerilogError::new(
                    "unexpected 'begin' outside an always block",
                    position,
                ));
            } else if let TokenKind::Ident(identifier) = self.peek_kind().clone() {
                self.advance();
                if matches!(
                    self.peek_kind(),
                    TokenKind::Ident(_) | TokenKind::LeftParen | TokenKind::Hash
                ) {
                    return Err(VerilogError::new(
                        format!(
                            "instantiation of '{identifier}' is not supported: submodules, gate primitives, and memories are outside the bounded subset"
                        ),
                        position,
                    ));
                }
                return Err(VerilogError::new(
                    format!(
                        "unexpected identifier '{identifier}'; expected a declaration, assign, or always block"
                    ),
                    position,
                ));
            } else {
                return Err(self.error(format!(
                    "unexpected {}; expected a declaration, assign, always block, or 'endmodule'",
                    self.describe_current()
                )));
            }
        }
        if !self.at_end() {
            return Err(
                self.error("content after 'endmodule': only one module per file is supported")
            );
        }
        Ok(ModuleIr {
            name,
            ports,
            declarations,
            assigns,
            always_blocks,
        })
    }

    fn body_declaration(
        &mut self,
        declarations: &mut Vec<Declaration>,
        direction: Option<Direction>,
        kind: Option<NetKind>,
        position: Position,
    ) -> Result<(), VerilogError> {
        let range = self.range("a net")?;
        loop {
            let name = self.identifier("a net name")?;
            if self.check(&TokenKind::LeftBracket) {
                return Err(self.error("memories are not supported"));
            }
            self.declare_range(&name, range);
            declarations.push(Declaration {
                name,
                direction,
                kind,
                range,
                position,
            });
            if self.eat(&TokenKind::Comma) {
                continue;
            }
            break;
        }
        self.expect(TokenKind::Semicolon, "';' after the declaration")?;
        Ok(())
    }

    fn always(&mut self, position: Position) -> Result<AlwaysBlock, VerilogError> {
        self.expect(TokenKind::At, "'@' after 'always'")?;
        let kind = if self.eat(&TokenKind::Star) {
            AlwaysKind::Combinational
        } else {
            self.expect(TokenKind::LeftParen, "'(' or '*' after '@'")?;
            let kind = if self.keyword("posedge") {
                AlwaysKind::PosEdge(self.identifier("a clock net")?)
            } else if self.keyword("negedge") {
                AlwaysKind::NegEdge(self.identifier("a clock net")?)
            } else if self.eat(&TokenKind::Star) {
                AlwaysKind::Combinational
            } else {
                return Err(self.error(
                    "only 'always @(posedge CLK)', 'always @(negedge CLK)', and 'always @(*)' are supported",
                ));
            };
            if self.check(&TokenKind::Comma) || self.keyword("or") {
                return Err(
                    self.error("sensitivity lists with more than one signal are not supported")
                );
            }
            self.expect(TokenKind::RightParen, "')' after the sensitivity list")?;
            kind
        };
        let statements = self.statement()?;
        Ok(AlwaysBlock {
            kind,
            statements,
            position,
        })
    }

    fn statement(&mut self) -> Result<Vec<Stmt>, VerilogError> {
        let position = self.position();
        if self.keyword("begin") {
            if self.check(&TokenKind::Colon) {
                return Err(self.error("named begin/end blocks are not supported"));
            }
            let mut statements = Vec::new();
            loop {
                if self.keyword("end") {
                    break;
                }
                if self.at_end() {
                    return Err(self.error("expected 'end'"));
                }
                statements.extend(self.statement()?);
            }
            return Ok(statements);
        }
        if self.keyword("if") {
            self.expect(TokenKind::LeftParen, "'(' after 'if'")?;
            let condition = self.expression()?;
            self.expect(TokenKind::RightParen, "')' after the if condition")?;
            let then_branch = self.statement()?;
            let else_branch = if self.keyword("else") {
                Some(self.statement()?)
            } else {
                None
            };
            return Ok(vec![Stmt::If {
                condition,
                then_branch,
                else_branch,
                position,
            }]);
        }
        for keyword in ["case", "casex", "casez"] {
            if self.keyword(keyword) {
                return Err(VerilogError::new(
                    "case statements are not supported in the bounded Verilog subset",
                    position,
                ));
            }
        }
        for keyword in ["for", "while", "repeat", "forever"] {
            if self.keyword(keyword) {
                return Err(VerilogError::new(
                    format!("{keyword} loops are not supported in the bounded Verilog subset"),
                    position,
                ));
            }
        }
        if self.keyword("disable") {
            return Err(VerilogError::new(
                "'disable' statements are not supported",
                position,
            ));
        }
        if self.check(&TokenKind::Semicolon) {
            self.advance();
            return Ok(Vec::new());
        }
        let target = self.lvalue("an assignment target")?;
        let nonblocking = if self.eat(&TokenKind::Equals) {
            false
        } else if self.eat(&TokenKind::LessEqual) {
            true
        } else {
            return Err(self.error("expected '=' or '<=' in an assignment"));
        };
        let expression = self.expression()?;
        self.expect(TokenKind::Semicolon, "';' after an assignment")?;
        Ok(vec![Stmt::Assign {
            target,
            nonblocking,
            expression,
            position,
        }])
    }

    fn expression(&mut self) -> Result<VecExpr, VerilogError> {
        let expr = self.logical_or()?;
        let unsupported = match self.peek_kind() {
            TokenKind::Question => Some("the conditional operator '?:'"),
            TokenKind::Star => Some("arithmetic '*'"),
            TokenKind::Slash => Some("arithmetic '/'"),
            TokenKind::Percent => Some("arithmetic '%'"),
            _ => None,
        };
        if let Some(name) = unsupported {
            return Err(self.error(format!(
                "{name} is not supported in the bounded Verilog subset"
            )));
        }
        Ok(expr)
    }

    fn logical_or(&mut self) -> Result<VecExpr, VerilogError> {
        let mut expr = self.logical_and()?;
        while self.check(&TokenKind::OrOr) {
            let position = self.position();
            self.advance();
            let right = self.logical_and()?;
            expr = vector_logical(&expr, &right, false, position);
        }
        Ok(expr)
    }

    fn logical_and(&mut self) -> Result<VecExpr, VerilogError> {
        let mut expr = self.bit_or()?;
        while self.check(&TokenKind::AndAnd) {
            let position = self.position();
            self.advance();
            let right = self.bit_or()?;
            expr = vector_logical(&expr, &right, true, position);
        }
        Ok(expr)
    }

    fn bit_or(&mut self) -> Result<VecExpr, VerilogError> {
        let mut expr = self.bit_xor()?;
        while self.check(&TokenKind::Pipe) {
            let position = self.position();
            self.advance();
            let right = self.bit_xor()?;
            expr = vector_bitwise(&expr, &right, Expr::or, position);
        }
        Ok(expr)
    }

    fn bit_xor(&mut self) -> Result<VecExpr, VerilogError> {
        let mut expr = self.bit_and()?;
        while self.check(&TokenKind::Caret) {
            let position = self.position();
            self.advance();
            let right = self.bit_and()?;
            expr = vector_bitwise(&expr, &right, Expr::xor, position);
        }
        Ok(expr)
    }

    fn bit_and(&mut self) -> Result<VecExpr, VerilogError> {
        let mut expr = self.equality()?;
        while self.check(&TokenKind::Ampersand) {
            let position = self.position();
            self.advance();
            let right = self.equality()?;
            expr = vector_bitwise(&expr, &right, Expr::and, position);
        }
        Ok(expr)
    }

    fn equality(&mut self) -> Result<VecExpr, VerilogError> {
        let mut expr = self.relational()?;
        loop {
            let position = self.position();
            let op = match self.peek_kind() {
                TokenKind::EqualEqual => CompareOp::Equal,
                TokenKind::NotEqual => CompareOp::NotEqual,
                _ => break,
            };
            self.advance();
            let right = self.relational()?;
            expr = vector_compare(&expr, &right, op, position);
        }
        Ok(expr)
    }

    fn relational(&mut self) -> Result<VecExpr, VerilogError> {
        let mut expr = self.additive()?;
        loop {
            let position = self.position();
            let op = match self.peek_kind() {
                TokenKind::Less => CompareOp::Less,
                TokenKind::LessEqual => CompareOp::LessEqual,
                TokenKind::Greater => CompareOp::Greater,
                TokenKind::GreaterEqual => CompareOp::GreaterEqual,
                _ => break,
            };
            self.advance();
            let right = self.additive()?;
            expr = vector_compare(&expr, &right, op, position);
        }
        Ok(expr)
    }

    fn additive(&mut self) -> Result<VecExpr, VerilogError> {
        let mut expr = self.unary()?;
        loop {
            let position = self.position();
            let subtract = match self.peek_kind() {
                TokenKind::Plus => false,
                TokenKind::Minus => true,
                _ => break,
            };
            self.advance();
            let right = self.unary()?;
            expr = vector_add_sub(&expr, &right, subtract, position);
        }
        Ok(expr)
    }

    fn unary(&mut self) -> Result<VecExpr, VerilogError> {
        let position = self.position();
        if self.eat(&TokenKind::Tilde) {
            let inner = self.unary()?;
            return Ok(vector_not(&inner, position));
        }
        if self.eat(&TokenKind::Bang) {
            let inner = self.unary()?;
            let truth = reduce_or_bits(&inner);
            return Ok(VecExpr::operation(
                vec![Expr::not(truth, position)],
                position,
            ));
        }
        if self.check(&TokenKind::Minus) || self.check(&TokenKind::Plus) {
            return Err(VerilogError::new(
                "unary arithmetic is not supported in the bounded Verilog subset",
                position,
            ));
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<VecExpr, VerilogError> {
        let position = self.position();
        match self.peek_kind().clone() {
            TokenKind::Ident(name) => {
                self.advance();
                let bits = if self.check(&TokenKind::LeftBracket) {
                    let range = self.lookup_range(&name).flatten();
                    self.select_indices(&name, position)?
                        .into_iter()
                        .map(|index| Expr::ident(&bit_net_name(&name, range, index), position))
                        .collect()
                } else {
                    self.vector_bits(&name, position)?
                };
                Ok(VecExpr::value(bits, position))
            }
            TokenKind::Number(number) => {
                self.advance();
                self.number_expr(number, position)
            }
            TokenKind::LeftParen => {
                self.advance();
                let expr = self.expression()?;
                self.expect(TokenKind::RightParen, "')'")?;
                Ok(expr)
            }
            TokenKind::LeftBrace => {
                self.advance();
                self.concat(position)
            }
            _ => Err(self.error(format!(
                "expected an expression, found {}",
                self.describe_current()
            ))),
        }
    }

    fn number_expr(
        &mut self,
        number: NumberToken,
        position: Position,
    ) -> Result<VecExpr, VerilogError> {
        let value = digits_to_bits(&number.digits, number.base)
            .map_err(|message| VerilogError::new(message, position))?;
        let width = match number.width {
            Some(0) => {
                return Err(VerilogError::new(
                    "a literal size must be positive",
                    position,
                ));
            }
            Some(width) => width,
            None => value.len().max(UNSIZED_LITERAL_WIDTH),
        };
        if width > MAX_VECTOR_WIDTH {
            return Err(VerilogError::new(
                format!("a {width}-bit literal exceeds the {MAX_VECTOR_WIDTH}-bit limit"),
                position,
            ));
        }
        let bits = (0..width)
            .map(|index| literal_expr(value.get(index).copied().unwrap_or(false), position))
            .collect();
        Ok(VecExpr::new(
            bits,
            position,
            if number.width.is_some() {
                WidthKind::Value
            } else {
                WidthKind::Unsized
            },
        ))
    }

    fn concat(&mut self, position: Position) -> Result<VecExpr, VerilogError> {
        if self.check(&TokenKind::RightBrace) {
            return Err(self.error("an empty concatenation '{}' is not allowed"));
        }
        let mut parts = Vec::new();
        loop {
            let replication = matches!(self.peek_kind(), TokenKind::Number(_))
                && matches!(self.peek_at(1), TokenKind::LeftBrace);
            if replication {
                let count_position = self.position();
                let count = self.constant_usize("a replication count")?;
                self.expect(TokenKind::LeftBrace, "'{' after a replication count")?;
                let inner = self.expression()?;
                self.expect(TokenKind::RightBrace, "'}' after a replication body")?;
                parts.push(replicate(count, &inner, count_position)?);
            } else {
                parts.push(self.expression()?);
            }
            if self.eat(&TokenKind::Comma) {
                continue;
            }
            break;
        }
        self.expect(TokenKind::RightBrace, "'}' after a concatenation")?;
        concat_parts(&parts, position)
    }
}

// ---------------------------------------------------------------------------
// Lowering
// ---------------------------------------------------------------------------

/// A lowered 1-bit operand: either a net or a folded constant.
#[derive(Debug, Clone, PartialEq)]
enum Operand {
    Net(String),
    Constant(Logic),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Clocked,
    Combinational,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetKind {
    Assign,
    Always,
}

/// Per-variable assignment slots used by always-block execution.
type Env = BTreeMap<String, Vec<Option<Expr>>>;

struct Lowerer {
    circuit: DigitalCircuit,
    declared: BTreeMap<String, Position>,
    ranges: BTreeMap<String, Option<Range>>,
    /// Expanded net names per declaration, least significant first.
    bit_names: BTreeMap<String, Vec<String>>,
    /// Expanded net name to `(base name, slot)`.
    net_slots: BTreeMap<String, (String, usize)>,
    bit_nets: BTreeSet<String>,
    directions: BTreeMap<String, Direction>,
    kinds: BTreeMap<String, NetKind>,
    drivers: BTreeMap<String, String>,
    uses: BTreeMap<String, Position>,
    reserved: BTreeSet<String>,
    counter: usize,
    clock_inversions: BTreeMap<String, String>,
    zero_net: Option<String>,
    one_net: Option<String>,
}

impl Lowerer {
    fn build(ir: &ModuleIr) -> Result<DigitalCircuit, VerilogError> {
        let reserved: BTreeSet<String> = ir
            .declarations
            .iter()
            .map(|declaration| declaration.name.clone())
            .chain(ir.ports.iter().map(|(name, _)| name.clone()))
            .collect();
        let mut lowerer = Lowerer {
            circuit: DigitalCircuit::new(&ir.name),
            declared: BTreeMap::new(),
            ranges: BTreeMap::new(),
            bit_names: BTreeMap::new(),
            net_slots: BTreeMap::new(),
            bit_nets: BTreeSet::new(),
            directions: BTreeMap::new(),
            kinds: BTreeMap::new(),
            drivers: BTreeMap::new(),
            uses: BTreeMap::new(),
            reserved,
            counter: 0,
            clock_inversions: BTreeMap::new(),
            zero_net: None,
            one_net: None,
        };
        lowerer.declare(ir)?;

        for declaration in &ir.declarations {
            if declaration.direction == Some(Direction::Input)
                && lowerer.kinds.get(&declaration.name) == Some(&NetKind::Reg)
            {
                return Err(VerilogError::new(
                    format!("input '{}' cannot be declared reg", declaration.name),
                    declaration.position,
                ));
            }
        }
        let mut seen_inputs = BTreeSet::new();
        for declaration in &ir.declarations {
            if declaration.direction == Some(Direction::Input)
                && seen_inputs.insert(declaration.name.clone())
            {
                let nets = lowerer
                    .bit_names
                    .get(&declaration.name)
                    .cloned()
                    .unwrap_or_else(|| vec![declaration.name.clone()]);
                for net in nets {
                    lowerer.circuit.inputs.push(net.clone());
                    lowerer.drivers.insert(net, "a module input".to_string());
                }
            }
        }
        let mut seen_outputs = BTreeSet::new();
        for declaration in &ir.declarations {
            if declaration.direction == Some(Direction::Output)
                && seen_outputs.insert(declaration.name.clone())
            {
                let nets = lowerer
                    .bit_names
                    .get(&declaration.name)
                    .cloned()
                    .unwrap_or_else(|| vec![declaration.name.clone()]);
                lowerer.circuit.outputs.extend(nets);
            }
        }

        for (name, position) in &ir.ports {
            if !lowerer.directions.contains_key(name) {
                return Err(VerilogError::new(
                    format!("port '{name}' has no input/output declaration"),
                    *position,
                ));
            }
        }

        for assign in &ir.assigns {
            lowerer.drive_assign(&assign.target, &assign.expression, assign.position)?;
        }
        for block in &ir.always_blocks {
            lowerer.run_always(block)?;
        }
        for (net, position) in &lowerer.uses {
            if !lowerer.drivers.contains_key(net) {
                return Err(VerilogError::new(
                    format!("net '{net}' is used but never driven"),
                    *position,
                ));
            }
        }
        let outputs = lowerer.circuit.outputs.clone();
        for output in outputs {
            if !lowerer.drivers.contains_key(&output) {
                let position = lowerer
                    .declared
                    .get(&output)
                    .copied()
                    .unwrap_or_else(|| Position::new(1, 1));
                return Err(VerilogError::new(
                    format!("output '{output}' is not driven"),
                    position,
                ));
            }
        }
        lowerer.circuit.validate().map_err(|error| {
            VerilogError::without_position(format!("lowered circuit is invalid: {}", error.0))
        })?;
        Ok(lowerer.circuit)
    }

    /// Merges every declaration, rejecting conflicting duplicates, then
    /// expands each declaration into its scalar bit nets.
    fn declare(&mut self, ir: &ModuleIr) -> Result<(), VerilogError> {
        for declaration in &ir.declarations {
            let name = &declaration.name;
            self.declared
                .entry(name.clone())
                .or_insert(declaration.position);
            match self.ranges.get(name) {
                None => {
                    self.ranges.insert(name.clone(), declaration.range);
                }
                Some(existing) if *existing != declaration.range => {
                    let describe = |range: Option<Range>| {
                        range
                            .map(|range| range.to_string())
                            .unwrap_or_else(|| "1 bit".to_string())
                    };
                    return Err(VerilogError::new(
                        format!(
                            "net '{name}' is declared with conflicting widths ({} and {})",
                            describe(*existing),
                            describe(declaration.range),
                        ),
                        declaration.position,
                    ));
                }
                Some(_) => {}
            }
            if let Some(direction) = declaration.direction {
                if let Some(existing) = self.directions.get(name) {
                    if *existing != direction {
                        return Err(VerilogError::new(
                            format!(
                                "net '{name}' is declared both {} and {}",
                                existing.name(),
                                direction.name()
                            ),
                            declaration.position,
                        ));
                    }
                    return Err(VerilogError::new(
                        format!(
                            "net '{name}' has more than one {} declaration",
                            direction.name()
                        ),
                        declaration.position,
                    ));
                }
                self.directions.insert(name.clone(), direction);
            }
            if let Some(kind) = declaration.kind {
                if let Some(existing) = self.kinds.get(name) {
                    if *existing != kind {
                        return Err(VerilogError::new(
                            format!("net '{name}' is declared both wire and reg"),
                            declaration.position,
                        ));
                    }
                    return Err(VerilogError::new(
                        format!("net '{name}' has more than one net-kind declaration"),
                        declaration.position,
                    ));
                }
                self.kinds.insert(name.clone(), kind);
            }
        }
        let ranges = self.ranges.clone();
        for (name, range) in &ranges {
            let indices = range.map(Range::indices).unwrap_or_else(|| vec![0]);
            let mut nets = Vec::with_capacity(indices.len());
            for (slot, index) in indices.into_iter().enumerate() {
                let net = bit_net_name(name, *range, index);
                self.bit_nets.insert(net.clone());
                self.net_slots.insert(net.clone(), (name.clone(), slot));
                nets.push(net);
            }
            self.bit_names.insert(name.clone(), nets);
        }
        Ok(())
    }

    fn fresh(&mut self, prefix: &str) -> String {
        loop {
            let candidate = format!("{prefix}{}", self.counter);
            self.counter += 1;
            if !self.reserved.contains(&candidate) {
                self.reserved.insert(candidate.clone());
                return candidate;
            }
        }
    }

    fn make_gate(&mut self, kind: GateKind, inputs: Vec<String>) -> String {
        let output = self.fresh("__t");
        let name = self.fresh("__g");
        self.circuit.gates.push(Gate {
            name,
            kind,
            inputs,
            output: output.clone(),
            delay: 0.0,
        });
        output
    }

    fn record_use(&mut self, name: &str, position: Position) {
        self.uses.entry(name.to_string()).or_insert(position);
    }

    fn record_driver(
        &mut self,
        name: &str,
        description: String,
        position: Position,
    ) -> Result<(), VerilogError> {
        if let Some(previous) = self.drivers.insert(name.to_string(), description) {
            return Err(VerilogError::new(
                format!("net '{name}' is driven more than once (first by {previous})"),
                position,
            ));
        }
        Ok(())
    }

    fn check_target(
        &self,
        name: &str,
        position: Position,
        target: TargetKind,
    ) -> Result<(), VerilogError> {
        if !self.declared.contains_key(name) {
            return Err(VerilogError::new(
                format!("undeclared net '{name}'"),
                position,
            ));
        }
        if self.directions.get(name) == Some(&Direction::Input) {
            return Err(VerilogError::new(
                format!("input '{name}' cannot be driven"),
                position,
            ));
        }
        let kind = self.kinds.get(name).copied().unwrap_or(NetKind::Wire);
        match (kind, target) {
            (NetKind::Reg, TargetKind::Assign) => Err(VerilogError::new(
                format!(
                    "assign target '{name}' is declared reg; a continuous assignment needs a wire"
                ),
                position,
            )),
            (NetKind::Wire, TargetKind::Always) => Err(VerilogError::new(
                format!("net '{name}' assigned in an always block must be declared reg"),
                position,
            )),
            _ => Ok(()),
        }
    }

    fn drive_assign(
        &mut self,
        target: &LValue,
        expression: &VecExpr,
        position: Position,
    ) -> Result<(), VerilogError> {
        self.check_target(&target.name, position, TargetKind::Assign)?;
        let bits = fit_width(expression, target.nets.len(), target.explicit, position)?;
        for (net, bit) in target.nets.iter().zip(bits.bits.iter()) {
            self.record_driver(
                net,
                format!("an assign at line {}", position.line),
                position,
            )?;
            let operand = self.lower_expr(bit)?;
            self.connect(net, operand, position)?;
        }
        Ok(())
    }

    /// Adds the `buf` gate that drives `name` from `operand`.
    fn connect(
        &mut self,
        name: &str,
        operand: Operand,
        position: Position,
    ) -> Result<(), VerilogError> {
        if let Operand::Net(net) = &operand
            && net == name
        {
            return Err(VerilogError::new(
                format!(
                    "net '{name}' is assigned to itself, which would create a combinational loop"
                ),
                position,
            ));
        }
        let source = self.operand_net(operand, position)?;
        let gate = self.fresh("__g");
        self.circuit.gates.push(Gate {
            name: gate,
            kind: GateKind::Buf,
            inputs: vec![source],
            output: name.to_string(),
            delay: 0.0,
        });
        Ok(())
    }

    fn clock_net(
        &mut self,
        clock: &str,
        negedge: bool,
        position: Position,
    ) -> Result<String, VerilogError> {
        if !self.declared.contains_key(clock) {
            return Err(VerilogError::new(
                format!("unknown identifier '{clock}'"),
                position,
            ));
        }
        if self.ranges.get(clock).copied().flatten().is_some() {
            return Err(VerilogError::new(
                format!("clock net '{clock}' must be a single bit"),
                position,
            ));
        }
        self.record_use(clock, position);
        if !negedge {
            return Ok(clock.to_string());
        }
        if let Some(net) = self.clock_inversions.get(clock) {
            return Ok(net.clone());
        }
        let output = self.fresh("__clk_n");
        let gate = self.fresh("__g");
        self.circuit.gates.push(Gate {
            name: gate,
            kind: GateKind::Not,
            inputs: vec![clock.to_string()],
            output: output.clone(),
            delay: 0.0,
        });
        self.clock_inversions
            .insert(clock.to_string(), output.clone());
        Ok(output)
    }

    fn run_always(&mut self, block: &AlwaysBlock) -> Result<(), VerilogError> {
        match &block.kind {
            AlwaysKind::Combinational => {
                let mut env = Env::new();
                self.exec(&block.statements, &mut env, Mode::Combinational)?;
                for (name, slots) in env {
                    self.check_target(&name, block.position, TargetKind::Always)?;
                    for (slot, value) in slots.into_iter().enumerate() {
                        let net = self.slot_net(&name, slot);
                        let Some(expr) = value else {
                            return Err(VerilogError::new(
                                format!(
                                    "combinational always block infers a latch: '{net}' is not assigned on every path"
                                ),
                                block.position,
                            ));
                        };
                        self.record_driver(
                            &net,
                            format!("an always block at line {}", block.position.line),
                            block.position,
                        )?;
                        let operand = self.lower_expr(&expr)?;
                        self.connect(&net, operand, block.position)?;
                    }
                }
            }
            AlwaysKind::PosEdge(clock) | AlwaysKind::NegEdge(clock) => {
                let negedge = matches!(block.kind, AlwaysKind::NegEdge(_));
                let clock_net = self.clock_net(clock, negedge, block.position)?;
                let mut env = Env::new();
                self.exec(&block.statements, &mut env, Mode::Clocked)?;
                for (name, slots) in env {
                    self.check_target(&name, block.position, TargetKind::Always)?;
                    for (slot, value) in slots.into_iter().enumerate() {
                        let Some(expr) = value else {
                            continue;
                        };
                        let net = self.slot_net(&name, slot);
                        self.record_driver(
                            &net,
                            format!("an always block at line {}", block.position.line),
                            block.position,
                        )?;
                        let operand = self.lower_expr(&expr)?;
                        let d = self.operand_net(operand, block.position)?;
                        let dff = self.fresh("__ff");
                        self.circuit.dffs.push(Dff {
                            name: dff,
                            clock: clock_net.clone(),
                            d,
                            q: net,
                        });
                    }
                }
            }
        }
        Ok(())
    }

    /// The scalar net name of one slot of a declaration.
    fn slot_net(&self, name: &str, slot: usize) -> String {
        self.bit_names
            .get(name)
            .and_then(|nets| nets.get(slot))
            .cloned()
            .unwrap_or_else(|| name.to_string())
    }

    /// Symbolically executes one always block, tracking the expression that
    /// currently drives every assigned bit.
    fn exec(&mut self, statements: &[Stmt], env: &mut Env, mode: Mode) -> Result<(), VerilogError> {
        for statement in statements {
            match statement {
                Stmt::Assign {
                    target,
                    nonblocking,
                    expression,
                    position,
                } => {
                    self.check_target(&target.name, *position, TargetKind::Always)?;
                    match (mode, nonblocking) {
                        (Mode::Clocked, false) => {
                            return Err(VerilogError::new(
                                "blocking assignment '=' in a clocked always block is not supported",
                                *position,
                            ));
                        }
                        (Mode::Combinational, true) => {
                            return Err(VerilogError::new(
                                "nonblocking assignment '<=' in a combinational always block is not supported",
                                *position,
                            ));
                        }
                        _ => {}
                    }
                    // Blocking assignments read earlier updates; nonblocking
                    // assignments always read the old state.
                    let resolved = self.resolve_vec(expression, env, mode == Mode::Combinational);
                    let bits =
                        fit_width(&resolved, target.slots.len(), target.explicit, *position)?;
                    let width = self.bit_names.get(&target.name).map(Vec::len).unwrap_or(1);
                    let slots = env
                        .entry(target.name.clone())
                        .or_insert_with(|| vec![None; width]);
                    for (slot, bit) in target.slots.iter().zip(bits.bits) {
                        slots[*slot] = Some(bit);
                    }
                }
                Stmt::If {
                    condition,
                    then_branch,
                    else_branch,
                    position,
                } => {
                    let condition = reduce_or_bits(&self.resolve_vec(
                        condition,
                        env,
                        mode == Mode::Combinational,
                    ));
                    let base = env.clone();
                    let mut then_env = base.clone();
                    self.exec(then_branch, &mut then_env, mode)?;
                    let mut else_env = base.clone();
                    if let Some(branch) = else_branch {
                        self.exec(branch, &mut else_env, mode)?;
                    }
                    let names: BTreeSet<String> = then_env
                        .keys()
                        .chain(else_env.keys())
                        .chain(base.keys())
                        .cloned()
                        .collect();
                    let mut merged = base.clone();
                    for name in names {
                        let width = self.bit_names.get(&name).map(Vec::len).unwrap_or(1);
                        let entry = merged
                            .entry(name.clone())
                            .or_insert_with(|| vec![None; width]);
                        for (slot, slot_value) in entry.iter_mut().enumerate() {
                            let base_val = base
                                .get(&name)
                                .and_then(|slots| slots.get(slot))
                                .cloned()
                                .flatten();
                            let then_val = then_env
                                .get(&name)
                                .and_then(|slots| slots.get(slot))
                                .cloned()
                                .flatten();
                            let else_val = else_env
                                .get(&name)
                                .and_then(|slots| slots.get(slot))
                                .cloned()
                                .flatten();
                            if then_val.is_none() && else_val.is_none() {
                                continue;
                            }
                            if mode == Mode::Combinational
                                && base_val.is_none()
                                && (then_val.is_none() || else_val.is_none())
                            {
                                return Err(VerilogError::new(
                                    format!(
                                        "combinational always block infers a latch: '{}' is not assigned on every path",
                                        self.slot_net(&name, slot)
                                    ),
                                    *position,
                                ));
                            }
                            let identity = Expr::ident(&self.slot_net(&name, slot), *position);
                            let then_expr = then_val
                                .or_else(|| base_val.clone())
                                .unwrap_or_else(|| identity.clone());
                            let else_expr =
                                else_val.or_else(|| base_val.clone()).unwrap_or(identity);
                            *slot_value =
                                Some(mux_expr(condition.clone(), then_expr, else_expr, *position));
                        }
                    }
                    *env = merged;
                }
            }
        }
        Ok(())
    }

    fn resolve_vec(&self, expr: &VecExpr, env: &Env, substitute: bool) -> VecExpr {
        VecExpr::new(
            expr.bits
                .iter()
                .map(|bit| self.resolve(bit, env, substitute))
                .collect(),
            expr.position,
            expr.kind,
        )
    }

    /// Substitutes the current environment into an expression. Only blocking
    /// (combinational) semantics substitute; clocked RHS expressions read the
    /// old state.
    fn resolve(&self, expr: &Expr, env: &Env, substitute: bool) -> Expr {
        if !substitute {
            return expr.clone();
        }
        match &expr.kind {
            ExprKind::Ident(net) => {
                if let Some((name, slot)) = self.net_slots.get(net)
                    && let Some(value) = env
                        .get(name)
                        .and_then(|slots| slots.get(*slot))
                        .cloned()
                        .flatten()
                {
                    return value;
                }
                expr.clone()
            }
            ExprKind::Literal(_) => expr.clone(),
            ExprKind::Not(inner) => Expr::not(self.resolve(inner, env, substitute), expr.position),
            ExprKind::And(left, right) => Expr::and(
                self.resolve(left, env, substitute),
                self.resolve(right, env, substitute),
                expr.position,
            ),
            ExprKind::Or(left, right) => Expr::or(
                self.resolve(left, env, substitute),
                self.resolve(right, env, substitute),
                expr.position,
            ),
            ExprKind::Xor(left, right) => Expr::xor(
                self.resolve(left, env, substitute),
                self.resolve(right, env, substitute),
                expr.position,
            ),
            ExprKind::Mux(condition, yes, no) => Expr::mux(
                self.resolve(condition, env, substitute),
                self.resolve(yes, env, substitute),
                self.resolve(no, env, substitute),
                expr.position,
            ),
        }
    }

    fn lower_expr(&mut self, expr: &Expr) -> Result<Operand, VerilogError> {
        match &expr.kind {
            ExprKind::Ident(name) => {
                if !self.bit_nets.contains(name) {
                    return Err(VerilogError::new(
                        format!("unknown identifier '{name}'"),
                        expr.position,
                    ));
                }
                self.record_use(name, expr.position);
                Ok(Operand::Net(name.clone()))
            }
            ExprKind::Literal(value) => Ok(Operand::Constant(*value)),
            ExprKind::Not(inner) => {
                let operand = self.lower_expr(inner)?;
                self.not_operand(operand)
            }
            ExprKind::And(left, right) => {
                let left = self.lower_expr(left)?;
                let right = self.lower_expr(right)?;
                self.binary(GateKind::And, left, right, expr.position)
            }
            ExprKind::Or(left, right) => {
                let left = self.lower_expr(left)?;
                let right = self.lower_expr(right)?;
                self.binary(GateKind::Or, left, right, expr.position)
            }
            ExprKind::Xor(left, right) => {
                let left = self.lower_expr(left)?;
                let right = self.lower_expr(right)?;
                self.binary(GateKind::Xor, left, right, expr.position)
            }
            ExprKind::Mux(condition, yes, no) => {
                let condition = self.lower_expr(condition)?;
                let yes = self.lower_expr(yes)?;
                let no = self.lower_expr(no)?;
                self.mux(condition, yes, no, expr.position)
            }
        }
    }

    fn not_operand(&mut self, operand: Operand) -> Result<Operand, VerilogError> {
        match operand {
            Operand::Constant(Logic::Zero) => Ok(Operand::Constant(Logic::One)),
            Operand::Constant(Logic::One) => Ok(Operand::Constant(Logic::Zero)),
            Operand::Constant(other) => Ok(Operand::Constant(other)),
            Operand::Net(net) => Ok(Operand::Net(self.make_gate(GateKind::Not, vec![net]))),
        }
    }

    fn binary(
        &mut self,
        kind: GateKind,
        left: Operand,
        right: Operand,
        position: Position,
    ) -> Result<Operand, VerilogError> {
        use Logic::{One, Zero};
        match kind {
            GateKind::And => match (left, right) {
                (Operand::Constant(Zero), _) | (_, Operand::Constant(Zero)) => {
                    Ok(Operand::Constant(Zero))
                }
                (Operand::Constant(One), other) | (other, Operand::Constant(One)) => Ok(other),
                (left, right) => self.gate_binary(GateKind::And, left, right, position),
            },
            GateKind::Or => match (left, right) {
                (Operand::Constant(One), _) | (_, Operand::Constant(One)) => {
                    Ok(Operand::Constant(One))
                }
                (Operand::Constant(Zero), other) | (other, Operand::Constant(Zero)) => Ok(other),
                (left, right) => self.gate_binary(GateKind::Or, left, right, position),
            },
            GateKind::Xor => match (left, right) {
                (Operand::Constant(Zero), other) | (other, Operand::Constant(Zero)) => Ok(other),
                (Operand::Constant(One), other) | (other, Operand::Constant(One)) => {
                    self.not_operand(other)
                }
                (left, right) => self.gate_binary(GateKind::Xor, left, right, position),
            },
            _ => self.gate_binary(kind, left, right, position),
        }
    }

    fn gate_binary(
        &mut self,
        kind: GateKind,
        left: Operand,
        right: Operand,
        position: Position,
    ) -> Result<Operand, VerilogError> {
        let left = self.operand_net(left, position)?;
        let right = self.operand_net(right, position)?;
        Ok(Operand::Net(self.make_gate(kind, vec![left, right])))
    }

    fn mux(
        &mut self,
        condition: Operand,
        yes: Operand,
        no: Operand,
        position: Position,
    ) -> Result<Operand, VerilogError> {
        use Logic::{One, Zero};
        if yes == no {
            return Ok(yes);
        }
        match condition {
            Operand::Constant(Zero) => return Ok(no),
            Operand::Constant(One) => return Ok(yes),
            _ => {}
        }
        match (&yes, &no) {
            (Operand::Constant(One), Operand::Constant(Zero)) => return Ok(condition),
            (Operand::Constant(Zero), Operand::Constant(One)) => {
                return self.not_operand(condition);
            }
            (Operand::Constant(One), _) => {
                return self.binary(GateKind::Or, condition, no, position);
            }
            (Operand::Constant(Zero), _) => {
                let not = self.not_operand(condition)?;
                return self.binary(GateKind::And, not, no, position);
            }
            (_, Operand::Constant(One)) => {
                let not = self.not_operand(condition)?;
                return self.binary(GateKind::Or, not, yes, position);
            }
            (_, Operand::Constant(Zero)) => {
                return self.binary(GateKind::And, condition, yes, position);
            }
            _ => {}
        }
        let not_condition = self.not_operand(condition.clone())?;
        let when_true = self.binary(GateKind::And, condition, yes, position)?;
        let when_false = self.binary(GateKind::And, not_condition, no, position)?;
        self.binary(GateKind::Or, when_true, when_false, position)
    }

    fn operand_net(
        &mut self,
        operand: Operand,
        position: Position,
    ) -> Result<String, VerilogError> {
        match operand {
            Operand::Net(net) => Ok(net),
            Operand::Constant(Logic::Zero) => self.constant(false, position),
            Operand::Constant(Logic::One) => self.constant(true, position),
            Operand::Constant(other) => Err(VerilogError::new(
                format!("literal '{other}' cannot be lowered"),
                position,
            )),
        }
    }

    /// Materializes a constant net. `a ^ a` is 0 and `~0` is 1, so the first
    /// module input is enough (and is required).
    fn constant(&mut self, one: bool, position: Position) -> Result<String, VerilogError> {
        if one {
            if let Some(net) = &self.one_net {
                return Ok(net.clone());
            }
            let zero = self.constant(false, position)?;
            let net = self.make_gate(GateKind::Not, vec![zero]);
            self.one_net = Some(net.clone());
            return Ok(net);
        }
        if let Some(net) = &self.zero_net {
            return Ok(net.clone());
        }
        let seed = self.circuit.inputs.first().cloned().ok_or_else(|| {
            VerilogError::new(
                "a constant expression needs at least one module input to derive the constant from",
                position,
            )
        })?;
        let net = self.make_gate(GateKind::Xor, vec![seed.clone(), seed]);
        self.zero_net = Some(net.clone());
        Ok(net)
    }
}

/// Parses one Verilog module and lowers it to a gate-level
/// [`DigitalCircuit`].
///
/// See the module documentation for the supported subset and the rejection
/// rules. The returned circuit is validated, so it is ready for
/// [`DigitalCircuit::simulate`].
pub fn parse_verilog(source: &str) -> Result<DigitalCircuit, VerilogError> {
    let tokens = tokenize(source)?;
    let mut parser = Parser::new(tokens);
    let module = parser.module()?;
    Lowerer::build(&module)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::digital::DigitalTrace;

    fn circuit(source: &str) -> DigitalCircuit {
        parse_verilog(source).unwrap_or_else(|error| panic!("parse failed: {error}"))
    }

    fn failure(source: &str) -> VerilogError {
        parse_verilog(source).unwrap_err()
    }

    fn inputs(entries: &[(&str, &[(f64, Logic)])]) -> BTreeMap<String, Vec<(f64, Logic)>> {
        entries
            .iter()
            .map(|(net, events)| (net.to_string(), events.to_vec()))
            .collect()
    }

    /// Value of a net at `time` (the last transition at or before it).
    fn held(trace: &DigitalTrace, net: &str, time: f64) -> Logic {
        let mut value = Logic::X;
        for (transition_time, transition_value) in trace.transitions(net) {
            if *transition_time <= time {
                value = *transition_value;
            }
        }
        value
    }

    #[test]
    fn assign_only_mux_lowers_to_gates() {
        let circuit = circuit(
            "\
module mux2(input sel, input a, input b, output y);
  assign y = (sel & a) | (~sel & b);
endmodule
",
        );
        assert_eq!(circuit.inputs, ["sel", "a", "b"]);
        assert_eq!(circuit.outputs, ["y"]);
        let trace = circuit
            .simulate(
                inputs(&[
                    ("sel", &[(0.0, Logic::Zero), (5.0, Logic::One)]),
                    ("a", &[(0.0, Logic::One)]),
                    ("b", &[(0.0, Logic::Zero)]),
                ]),
                10.0,
                1000,
            )
            .unwrap();
        assert_eq!(held(&trace, "y", 1.0), Logic::Zero);
        assert_eq!(held(&trace, "y", 6.0), Logic::One);
    }

    #[test]
    fn dff_with_posedge_samples_on_rising_edges() {
        let circuit = circuit(
            "\
module dff(input clk, input d, output reg q);
  always @(posedge clk) q <= d;
endmodule
",
        );
        let trace = circuit
            .simulate(
                inputs(&[
                    (
                        "clk",
                        &[
                            (0.0, Logic::Zero),
                            (5.0, Logic::One),
                            (10.0, Logic::Zero),
                            (15.0, Logic::One),
                        ],
                    ),
                    ("d", &[(0.0, Logic::One), (12.0, Logic::Zero)]),
                ]),
                20.0,
                1000,
            )
            .unwrap();
        assert_eq!(
            trace.transitions("q"),
            [(0.0, Logic::Zero), (5.0, Logic::One), (15.0, Logic::Zero)]
        );
    }

    #[test]
    fn negedge_dff_inverts_the_clock() {
        let circuit = circuit(
            "\
module toggle(input clk, output reg q);
  always @(negedge clk) q <= ~q;
endmodule
",
        );
        let trace = circuit
            .simulate(
                inputs(&[(
                    "clk",
                    &[
                        (0.0, Logic::One),
                        (5.0, Logic::Zero),
                        (10.0, Logic::One),
                        (15.0, Logic::Zero),
                        (20.0, Logic::One),
                        (25.0, Logic::Zero),
                    ],
                )]),
                30.0,
                1000,
            )
            .unwrap();
        // q toggles on falling edges at 5, 15, and 25.
        assert_eq!(
            trace.transitions("q"),
            [
                (0.0, Logic::Zero),
                (5.0, Logic::One),
                (15.0, Logic::Zero),
                (25.0, Logic::One)
            ]
        );
    }

    #[test]
    fn four_bit_counter_from_single_bit_dffs() {
        let circuit = circuit(
            "\
module counter(input clk, output reg q0, output reg q1, output reg q2, output reg q3);
  always @(posedge clk) begin
    q0 <= ~q0;
    q1 <= q1 ^ q0;
    q2 <= q2 ^ (q0 & q1);
    q3 <= q3 ^ (q0 & q1 & q2);
  end
endmodule
",
        );
        assert_eq!(circuit.dffs.len(), 4);
        let clock: Vec<(f64, Logic)> = (0..=32)
            .map(|step| {
                (
                    step as f64 * 5.0,
                    if step % 2 == 0 {
                        Logic::Zero
                    } else {
                        Logic::One
                    },
                )
            })
            .collect();
        let trace = circuit
            .simulate(inputs(&[("clk", &clock)]), 200.0, 100_000)
            .unwrap();
        for edge in 1..=16u32 {
            let time = (edge * 10 - 5) as f64;
            let expected = edge % 16;
            for bit in 0..4 {
                let net = format!("q{bit}");
                let expected = if (expected >> bit) & 1 == 1 {
                    Logic::One
                } else {
                    Logic::Zero
                };
                assert_eq!(held(&trace, &net, time), expected, "edge {edge}, bit {bit}");
            }
        }
    }

    #[test]
    fn combinational_always_lowers_if_else() {
        let circuit = circuit(
            "\
module pick(input en, input a, input b, output reg y);
  always @(*) begin
    if (en) y = a; else y = b;
  end
endmodule
",
        );
        let trace = circuit
            .simulate(
                inputs(&[
                    ("en", &[(0.0, Logic::Zero), (5.0, Logic::One)]),
                    ("a", &[(0.0, Logic::One)]),
                    ("b", &[(0.0, Logic::Zero)]),
                ]),
                10.0,
                1000,
            )
            .unwrap();
        assert_eq!(held(&trace, "y", 1.0), Logic::Zero);
        assert_eq!(held(&trace, "y", 6.0), Logic::One);
    }

    #[test]
    fn logical_operators_match_bitwise_on_one_bit() {
        let circuit = circuit(
            "\
module logic_ops(input a, input b, output y);
  assign y = (a && b) || (!a && !b);
endmodule
",
        );
        let trace = circuit
            .simulate(
                inputs(&[
                    ("a", &[(0.0, Logic::Zero), (5.0, Logic::One)]),
                    ("b", &[(0.0, Logic::Zero), (7.0, Logic::One)]),
                ]),
                10.0,
                1000,
            )
            .unwrap();
        // y is 1 exactly when a == b.
        assert_eq!(held(&trace, "y", 1.0), Logic::One);
        assert_eq!(held(&trace, "y", 6.0), Logic::Zero);
        assert_eq!(held(&trace, "y", 8.0), Logic::One);
    }

    #[test]
    fn clocked_if_else_lowers_to_a_mux() {
        let circuit = circuit(
            "\
module flop(input clk, input rst, input d, output reg q);
  always @(posedge clk) begin
    if (rst) q <= 1'b0; else q <= d;
  end
endmodule
",
        );
        let trace = circuit
            .simulate(
                inputs(&[
                    (
                        "clk",
                        &[
                            (0.0, Logic::Zero),
                            (5.0, Logic::One),
                            (10.0, Logic::Zero),
                            (15.0, Logic::One),
                            (20.0, Logic::Zero),
                            (25.0, Logic::One),
                        ],
                    ),
                    ("rst", &[(0.0, Logic::One), (12.0, Logic::Zero)]),
                    ("d", &[(0.0, Logic::One), (22.0, Logic::Zero)]),
                ]),
                30.0,
                1000,
            )
            .unwrap();
        // Reset forces 0 at the first edge; afterwards d (= 1) is captured.
        assert_eq!(
            trace.transitions("q"),
            [(0.0, Logic::Zero), (15.0, Logic::One), (25.0, Logic::Zero)]
        );
    }

    #[test]
    fn parse_errors_carry_line_and_column() {
        let error = failure("module m(input a, output y);\nassign y = a & ;\nendmodule\n");
        assert_eq!(error.position().unwrap().line, 2);
        assert_eq!(error.position().unwrap().column, 16);
        assert!(
            error.message().contains("expected an expression"),
            "{error}"
        );

        let error = failure("module m(input a, output y);\nassign y = a\nendmodule\n");
        assert_eq!(error.position().unwrap(), Position::new(3, 1));

        let error = failure("/* never closed\nmodule m; endmodule\n");
        assert_eq!(error.position().unwrap(), Position::new(1, 1));
        assert!(
            error.message().contains("unterminated block comment"),
            "{error}"
        );

        let error = failure("module m(input a);\n  wire [1:0] ;\nendmodule\n");
        assert_eq!(error.position().unwrap().line, 2);
        assert!(error.message().contains("expected a net name"), "{error}");
    }

    #[test]
    fn unsupported_constructs_are_named() {
        let cases = [
            (
                "module m(input a, output y); sub u1(y, a); endmodule",
                "instantiation",
            ),
            ("module m(input a); reg mem [0:3]; endmodule", "memories"),
            (
                "module m(input a, output reg y); always @(*) for (;;) y = a; endmodule",
                "for loops",
            ),
            (
                "module m(input a); generate endgenerate endmodule",
                "generate",
            ),
            (
                "module m(input a); task t; endtask endmodule",
                "tasks and functions",
            ),
            (
                "module m(input a, output reg y); always @(*) y <= a; endmodule",
                "nonblocking assignment",
            ),
            (
                "module m(input a, output reg y); always @(*) case (a) 1'b0: y = 0; endcase endmodule",
                "case statements",
            ),
            (
                "module m(input a); initial a = 0; endmodule",
                "initial blocks",
            ),
            (
                "module m(input a, output reg y); always @(posedge a) y = a; endmodule",
                "blocking assignment",
            ),
        ];
        for (source, needle) in cases {
            let error = failure(source);
            assert!(
                error.message().contains(needle),
                "{source}: expected '{needle}', got {error}"
            );
        }
    }

    #[test]
    fn combinational_latch_is_rejected() {
        let error = failure(
            "module m(input en, input a, output reg y);\nalways @(*) if (en) y = a;\nendmodule\n",
        );
        assert!(error.message().contains("infers a latch"), "{error}");
        assert_eq!(error.position().unwrap().line, 2);
    }

    #[test]
    fn multiple_drivers_are_rejected() {
        let error =
            failure("module m(input a, output y);\nassign y = a;\nassign y = ~a;\nendmodule\n");
        assert!(error.message().contains("driven more than once"), "{error}")
    }

    #[test]
    fn undriven_output_is_rejected() {
        let error = failure("module m(input a, output y); endmodule");
        assert!(
            error.message().contains("output 'y' is not driven"),
            "{error}"
        );
    }

    #[test]
    fn constants_are_lowered_and_simulated() {
        let circuit = circuit(
            "\
module constants(input a, output zero, output one, output also_zero, output also_one);
  assign zero = 1'b0;
  assign one = 1'b1;
  assign also_zero = a & 0;
  assign also_one = a | 1;
endmodule
",
        );
        let trace = circuit
            .simulate(inputs(&[("a", &[(0.0, Logic::One)])]), 5.0, 100)
            .unwrap();
        assert_eq!(held(&trace, "zero", 1.0), Logic::Zero);
        assert_eq!(held(&trace, "one", 1.0), Logic::One);
        assert_eq!(held(&trace, "also_zero", 1.0), Logic::Zero);
        assert_eq!(held(&trace, "also_one", 1.0), Logic::One);
    }

    #[test]
    fn non_ansi_header_and_body_declarations_work() {
        let circuit = circuit(
            "\
module gated(a, b, y);
  input a, b;
  output y;
  wire n;
  assign n = a & b;
  assign y = ~n;
endmodule
",
        );
        assert_eq!(circuit.inputs, ["a", "b"]);
        assert_eq!(circuit.outputs, ["y"]);
        let trace = circuit
            .simulate(
                inputs(&[("a", &[(0.0, Logic::One)]), ("b", &[(0.0, Logic::One)])]),
                5.0,
                100,
            )
            .unwrap();
        assert_eq!(held(&trace, "y", 1.0), Logic::Zero);
    }

    #[test]
    fn ansi_port_directions_carry_across_commas() {
        let circuit = circuit(
            "\
module carry(input a, b, output y, z);
  assign y = a & b;
  assign z = a | b;
endmodule
",
        );
        assert_eq!(circuit.inputs, ["a", "b"]);
        assert_eq!(circuit.outputs, ["y", "z"]);
    }

    #[test]
    fn reg_assigned_by_assign_is_rejected() {
        let error = failure("module m(input a, output reg y); assign y = a; endmodule");
        assert!(error.message().contains("declared reg"), "{error}");
    }

    #[test]
    fn wire_assigned_in_always_is_rejected() {
        let error = failure("module m(input a, output y); always @(*) y = a; endmodule");
        assert!(error.message().contains("must be declared reg"), "{error}");
    }

    // -- vectors ------------------------------------------------------------

    /// Reads a vector's bits as an unsigned integer (net names `name[bit]`).
    fn held_vector(trace: &DigitalTrace, name: &str, width: usize, time: f64) -> u32 {
        let mut value = 0u32;
        for bit in 0..width {
            if held(trace, &format!("{name}[{bit}]"), time) == Logic::One {
                value |= 1 << bit;
            }
        }
        value
    }

    /// A simulation map that holds every named net at one value from time 0.
    fn constant_inputs(entries: &[(String, Logic)]) -> BTreeMap<String, Vec<(f64, Logic)>> {
        entries
            .iter()
            .map(|(net, value)| (net.clone(), vec![(0.0, *value)]))
            .collect()
    }

    /// One `(name[bit], value)` entry per bit of a vector value.
    fn vector_inputs(name: &str, width: usize, value: u32) -> Vec<(String, Logic)> {
        (0..width)
            .map(|bit| {
                (
                    format!("{name}[{bit}]"),
                    if (value >> bit) & 1 == 1 {
                        Logic::One
                    } else {
                        Logic::Zero
                    },
                )
            })
            .collect()
    }

    fn logic(one: bool) -> Logic {
        if one { Logic::One } else { Logic::Zero }
    }

    #[test]
    fn vector_declarations_and_ports_expand_to_bits() {
        let circuit = circuit(
            "\
module expand(input [3:0] a, output [0:1] y, output z);
  wire [1:0] w;
  reg r;
  assign w = a[1:0];
  assign y = w;
  assign z = a[3];
endmodule
",
        );
        assert_eq!(circuit.inputs, ["a[0]", "a[1]", "a[2]", "a[3]"]);
        // y is [0:1]: index 0 is the MSB, so least-significant-first expansion
        // is y[1], y[0].
        assert_eq!(circuit.outputs, ["y[1]", "y[0]", "z"]);
    }

    #[test]
    fn four_bit_ripple_carry_adder_full_truth_table() {
        let circuit = circuit(
            "\
module adder(input [3:0] a, b, output [4:0] sum);
  assign sum = a + b;
endmodule
",
        );
        assert_eq!(circuit.inputs.len(), 8);
        assert_eq!(circuit.outputs.len(), 5);
        for a in 0u32..16 {
            for b in 0u32..16 {
                let mut entries = vector_inputs("a", 4, a);
                entries.extend(vector_inputs("b", 4, b));
                let trace = circuit
                    .simulate(constant_inputs(&entries), 5.0, 100_000)
                    .unwrap();
                assert_eq!(held_vector(&trace, "sum", 5, 1.0), a + b, "a={a} b={b}");
            }
        }
    }

    #[test]
    fn subtraction_extends_the_carry_chain() {
        let circuit = circuit(
            "module sub(input [3:0] a, input [3:0] b, output [4:0] diff); assign diff = a - b; endmodule",
        );
        for a in 0u32..16 {
            for b in 0u32..16 {
                let mut entries = vector_inputs("a", 4, a);
                entries.extend(vector_inputs("b", 4, b));
                let trace = circuit
                    .simulate(constant_inputs(&entries), 5.0, 100_000)
                    .unwrap();
                // The top bit is the carry out (no borrow), not a sign bit.
                let expected = (a.wrapping_sub(b) & 0xF) | if a >= b { 0x10 } else { 0 };
                assert_eq!(held_vector(&trace, "diff", 5, 1.0), expected, "a={a} b={b}");
            }
        }
    }

    #[test]
    fn two_bit_two_to_one_mux() {
        let circuit = circuit(
            "\
module mux2(input sel, input [1:0] a, input [1:0] b, output [1:0] y);
  assign y = ({2{sel}} & a) | ({2{~sel}} & b);
endmodule
",
        );
        for sel in 0u32..2 {
            for a in 0u32..4 {
                for b in 0u32..4 {
                    let mut entries = vector_inputs("a", 2, a);
                    entries.extend(vector_inputs("b", 2, b));
                    entries.push(("sel".to_string(), logic(sel == 1)));
                    let trace = circuit
                        .simulate(constant_inputs(&entries), 5.0, 10_000)
                        .unwrap();
                    let expected = if sel == 1 { a } else { b };
                    assert_eq!(
                        held_vector(&trace, "y", 2, 1.0),
                        expected,
                        "sel={sel} a={a} b={b}"
                    );
                }
            }
        }
    }

    #[test]
    fn four_bit_counter_from_a_vector_reg() {
        let circuit = circuit(
            "\
module counter(input clk, output reg [3:0] q);
  always @(posedge clk) q <= q + 1;
endmodule
",
        );
        assert_eq!(circuit.dffs.len(), 4);
        let clock: Vec<(f64, Logic)> = (0..=40)
            .map(|step| {
                (
                    step as f64 * 5.0,
                    if step % 2 == 0 {
                        Logic::Zero
                    } else {
                        Logic::One
                    },
                )
            })
            .collect();
        let trace = circuit
            .simulate(inputs(&[("clk", &clock)]), 400.0, 100_000)
            .unwrap();
        for edge in 1..=16u32 {
            let time = (edge * 10 - 5) as f64;
            assert_eq!(held_vector(&trace, "q", 4, time), edge % 16, "edge {edge}");
        }
    }

    #[test]
    fn vector_if_conditions_use_reduce_or_truthiness() {
        let circuit = circuit(
            "\
module gated_toggle(input clk, input [1:0] sel, output reg q);
  always @(posedge clk) if (sel) q <= ~q;
endmodule
",
        );
        let clock: Vec<(f64, Logic)> = (0..=10)
            .map(|step| {
                (
                    step as f64 * 5.0,
                    if step % 2 == 0 {
                        Logic::Zero
                    } else {
                        Logic::One
                    },
                )
            })
            .collect();
        let trace = circuit
            .simulate(
                inputs(&[
                    ("clk", &clock),
                    // Only bit 0 is set: reduce-or still sees it as true.
                    ("sel[0]", &[(0.0, Logic::Zero), (12.0, Logic::One)]),
                    ("sel[1]", &[(0.0, Logic::Zero)]),
                ]),
                60.0,
                10_000,
            )
            .unwrap();
        assert_eq!(held(&trace, "q", 6.0), Logic::Zero);
        assert_eq!(held(&trace, "q", 16.0), Logic::One);
        assert_eq!(held(&trace, "q", 26.0), Logic::Zero);
    }

    #[test]
    fn clocked_part_select_nonblocking_assignments() {
        let circuit = circuit(
            "\
module split(input clk, input [1:0] d, output reg [3:0] q);
  always @(posedge clk) begin
    q[1:0] <= d;
    q[3:2] <= ~d;
  end
endmodule
",
        );
        assert_eq!(circuit.dffs.len(), 4);
        let clock = [
            (0.0, Logic::Zero),
            (5.0, Logic::One),
            (10.0, Logic::Zero),
            (15.0, Logic::One),
        ];
        let trace = circuit
            .simulate(
                inputs(&[
                    ("clk", &clock),
                    ("d[0]", &[(0.0, Logic::One), (12.0, Logic::Zero)]),
                    ("d[1]", &[(0.0, Logic::Zero), (12.0, Logic::One)]),
                ]),
                20.0,
                10_000,
            )
            .unwrap();
        // First edge: d = 01 -> q = {~01, 01} = 1001.
        assert_eq!(held_vector(&trace, "q", 4, 6.0), 0b1001);
        // Second edge: d = 10 -> q = {~10, 10} = 0110.
        assert_eq!(held_vector(&trace, "q", 4, 16.0), 0b0110);
    }

    #[test]
    fn part_select_assignment_updates_a_slice() {
        let circuit = circuit(
            "\
module slice(input [3:0] d, output reg [3:0] q);
  always @(*) begin
    q = 4'b0000;
    q[3:2] = d[1:0];
  end
endmodule
",
        );
        for d in 0u32..16 {
            let trace = circuit
                .simulate(constant_inputs(&vector_inputs("d", 4, d)), 5.0, 10_000)
                .unwrap();
            assert_eq!(held_vector(&trace, "q", 4, 1.0), (d & 3) << 2, "d={d}");
        }
    }

    #[test]
    fn concatenation_and_replication() {
        let circuit = circuit(
            "\
module cat(input [1:0] a, input b, output [4:0] y, output [3:0] z);
  assign y = {a, b, 2'b10};
  assign z = {2{a}};
endmodule
",
        );
        for a in 0u32..4 {
            for b in 0u32..2 {
                let mut entries = vector_inputs("a", 2, a);
                entries.push(("b".to_string(), logic(b == 1)));
                let trace = circuit
                    .simulate(constant_inputs(&entries), 5.0, 10_000)
                    .unwrap();
                assert_eq!(
                    held_vector(&trace, "y", 5, 1.0),
                    (a << 3) | (b << 2) | 2,
                    "a={a} b={b}"
                );
                assert_eq!(held_vector(&trace, "z", 4, 1.0), (a << 2) | a);
            }
        }
    }

    #[test]
    fn literal_widths_bases_and_defaults() {
        let circuit = circuit(
            "\
module literals(input a, output [7:0] h, output [2:0] d, output [3:0] b, output [15:0] wide, output [3:0] hex);
  assign h = 8'hA5;
  assign d = 3'd5;
  assign b = 4'b1010;
  assign wide = 300;
  assign hex = 4'hFF;
endmodule
",
        );
        let trace = circuit
            .simulate(inputs(&[("a", &[(0.0, Logic::One)])]), 5.0, 10_000)
            .unwrap();
        assert_eq!(held_vector(&trace, "h", 8, 1.0), 0xA5);
        assert_eq!(held_vector(&trace, "d", 3, 1.0), 5);
        assert_eq!(held_vector(&trace, "b", 4, 1.0), 0b1010);
        // An unsized decimal is 32 bits wide but fits the 16-bit target.
        assert_eq!(held_vector(&trace, "wide", 16, 1.0), 300);
        // A sized literal keeps its low bits when the value is too wide.
        assert_eq!(held_vector(&trace, "hex", 4, 1.0), 0xF);
    }

    #[test]
    fn ascending_ranges_keep_the_right_bound_as_lsb() {
        let circuit = circuit(
            "\
module ascending(input [0:3] a, output [0:3] y, output [0:3] inc, output [1:0] part);
  assign y = a;
  assign inc = a + 1;
  assign part = a[0:1];
endmodule
",
        );
        // a[3] is the LSB of [0:3], so driving it alone makes a == 1.
        let mut entries = vec![("a[3]".to_string(), Logic::One)];
        for index in 0..3 {
            entries.push((format!("a[{index}]"), Logic::Zero));
        }
        let trace = circuit
            .simulate(constant_inputs(&entries), 5.0, 10_000)
            .unwrap();
        assert_eq!(held(&trace, "y[3]", 1.0), Logic::One);
        assert_eq!(held(&trace, "y[0]", 1.0), Logic::Zero);
        // a + 1 == 2: value bit 1 is a[2].
        assert_eq!(held(&trace, "inc[2]", 1.0), Logic::One);
        assert_eq!(held(&trace, "inc[3]", 1.0), Logic::Zero);

        // a[1] is value bit 2. part = a[0:1] keeps declaration significance:
        // a[0] is the MSB of the select, so part = {a[0], a[1]} = 2'b01.
        let mut entries = vec![("a[1]".to_string(), Logic::One)];
        for index in [0, 2, 3] {
            entries.push((format!("a[{index}]"), Logic::Zero));
        }
        let trace = circuit
            .simulate(constant_inputs(&entries), 5.0, 10_000)
            .unwrap();
        assert_eq!(held(&trace, "part[0]", 1.0), Logic::One);
        assert_eq!(held(&trace, "part[1]", 1.0), Logic::Zero);
    }

    #[test]
    fn truncation_policy_is_enforced() {
        // A wider stored value cannot silently drop bits.
        let error = failure("module m(input [3:0] x, output [1:0] y); assign y = x; endmodule");
        assert!(error.message().contains("truncate"), "{error}");
        // A sized literal wider than the target is a stored value too.
        let error = failure("module m(input a, output [1:0] y); assign y = 4'b1010; endmodule");
        assert!(error.message().contains("truncate"), "{error}");
        // An unsized literal must fit.
        let error = failure("module m(input a, output [1:0] y); assign y = 4; endmodule");
        assert!(error.message().contains("does not fit"), "{error}");

        // Explicit truncation (part-select target) and operator results are
        // allowed and truncate to the target width.
        let circuit = circuit(
            "\
module m(input [3:0] x, output [1:0] a, output [1:0] b, output reg [1:0] d);
  assign a = x[1:0];
  assign b = x + 1;
  always @(*) d[1:0] = x;
endmodule
",
        );
        let trace = circuit
            .simulate(constant_inputs(&vector_inputs("x", 4, 0b1010)), 5.0, 10_000)
            .unwrap();
        assert_eq!(held_vector(&trace, "a", 2, 1.0), 0b10);
        assert_eq!(held_vector(&trace, "b", 2, 1.0), 0b11);
        assert_eq!(held_vector(&trace, "d", 2, 1.0), 0b10);
    }

    #[test]
    fn out_of_range_selects_are_rejected() {
        for source in [
            "module m(input [3:0] x, output y); assign y = x[4]; endmodule",
            "module m(input [3:0] x, output y); assign y = x[4:3]; endmodule",
            "module m(input [3:0] x, output y); assign y = x[2:4]; endmodule",
            "module m(input a, output y); assign y = a[1]; endmodule",
        ] {
            let error = failure(source);
            assert!(
                error.message().contains("out of range"),
                "{source}: {error}"
            );
        }
    }

    #[test]
    fn undeclared_vectors_and_variable_selects_are_rejected() {
        let error = failure("module m(input a, output y); assign y = missing[0]; endmodule");
        assert!(error.message().contains("undeclared"), "{error}");
        let error =
            failure("module m(input [3:0] x, input i, output y); assign y = x[i]; endmodule");
        assert!(error.message().contains("non-constant"), "{error}");
    }

    #[test]
    fn non_ansi_vector_declarations_and_vector_if_else() {
        let circuit = circuit(
            "\
module pick(d, sel, y);
  input [3:0] d;
  input [1:0] sel;
  output reg [3:0] y;
  always @(*) begin
    if (sel) y = d; else y = 4'b0000;
  end
endmodule
",
        );
        for sel in 0u32..4 {
            let mut entries = vector_inputs("d", 4, 0b1011);
            entries.extend(vector_inputs("sel", 2, sel));
            let trace = circuit
                .simulate(constant_inputs(&entries), 5.0, 10_000)
                .unwrap();
            let expected = if sel != 0 { 0b1011 } else { 0 };
            assert_eq!(held_vector(&trace, "y", 4, 1.0), expected, "sel={sel}");
        }
    }

    #[test]
    fn partial_combinational_assignment_is_a_latch() {
        let error =
            failure("module m(input a, output reg [1:0] q); always @(*) q[0] = a; endmodule");
        assert!(error.message().contains("infers a latch"), "{error}");
    }

    #[test]
    fn vector_comparisons_yield_one_bit() {
        let circuit = circuit(
            "\
module compare(input [3:0] a, input [3:0] b, output eq, output ne, output lt, output le, output gt, output ge);
  assign eq = a == b;
  assign ne = a != b;
  assign lt = a < b;
  assign le = a <= b;
  assign gt = a > b;
  assign ge = a >= b;
endmodule
",
        );
        for a in 0u32..16 {
            for b in 0u32..16 {
                let mut entries = vector_inputs("a", 4, a);
                entries.extend(vector_inputs("b", 4, b));
                let trace = circuit
                    .simulate(constant_inputs(&entries), 5.0, 100_000)
                    .unwrap();
                for (net, expected) in [
                    ("eq", a == b),
                    ("ne", a != b),
                    ("lt", a < b),
                    ("le", a <= b),
                    ("gt", a > b),
                    ("ge", a >= b),
                ] {
                    assert_eq!(held(&trace, net, 1.0), logic(expected), "a={a} b={b} {net}");
                }
            }
        }
    }
}
