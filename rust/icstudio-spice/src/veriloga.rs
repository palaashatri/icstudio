//! Bounded Verilog-A front end: lexer, recursive-descent parser, AST,
//! semantic validation, and an evaluator with finite-difference Jacobians.
//!
//! This is a clean-room implementation of a documented subset of the public
//! Verilog-AMS LRM concepts (no proprietary model code). It is deliberately
//! small: a behavioural analog block that contributes branch currents from
//! terminal voltages and parameters, with backward-Euler companion models for
//! `ddt`/`idt`, one event (`@(initial_step)`), and no digital constructs.
//!
//! # Supported subset
//!
//! ```text
//! module NAME(terminal, ...);
//!   parameter real NAME = NUMBER;
//!   parameter real NAME = NUMBER from [low:high];
//!   analog begin
//!     real local;
//!     real local = expression;
//!     local = expression;
//!     if (expression) statement else statement
//!     @(initial_step) statement
//!     I(a, b) <+ expression;
//!   end
//! endmodule
//! ```
//!
//! Expressions use numeric literals with SPICE scale suffixes (see
//! [`crate::netlist::parse_spice_value`]), references to parameters and local
//! variables, `V(a)`/`V(a,b)` terminal-voltage probes (`V(a)` is `V(a)` minus
//! ground, which is fixed at 0 V), unary `- + !`, binary `+ - * / < <= > >= ==
//! != && ||`, parentheses, the functions `exp, ln, sqrt, sin, cos, tanh, pow,
//! min, max, abs`, the dynamic operators `ddt`/`idt`, and the constants
//! `$temperature` (kelvin) and `$vt` (thermal voltage `k T / q`). `&&` and
//! `||` short-circuit.
//!
//! # Dynamic operators (transient only)
//!
//! `ddt(expr)` is the time derivative of `expr` and `idt(expr)` its time
//! integral. During a transient analysis they are discretized with the
//! engine's backward-Euler companion model, exactly like a native capacitor:
//!
//! ```text
//! ddt(X):  I_n = (X(V_n) - X(V_{n-1})) / h        dI/dV = (dX/dV) / h
//! idt(X):  I_n = I_{n-1} + h X(V_n)               dI/dV = h dX/dV
//! ```
//!
//! `h` is the time step and the subscript `n-1` the last accepted time point.
//! The Newton linearization is a conductance (`dX/dV / h` or `h dX/dV`) in
//! parallel with the equivalent current source, the same charge-based stamp
//! as [`crate::Element::Capacitor`] and [`crate::Element::Inductor`]. The
//! integral `idt` starts at zero and `ddt` starts from the charge of the
//! operating point.
//!
//! A direct evaluation without a transient context ([`EvalOptions::default`],
//! used by [`Module::evaluate`]) rejects `ddt`/`idt` with an explicit error:
//! they have no meaning in DC or AC. The circuit engine's operating point
//! treats a dynamic branch as open (`ddt`/`idt` contribute no DC current), and
//! AC analysis linearizes at that operating point without a `j omega` stamp.
//!
//! A contribution `I(a,b) <+ expr;` is the current in amperes flowing from
//! terminal `a` to terminal `b` through the branch; the engine injects `-I` at
//! `a` and `+I` at `b`. Every branch may be contributed at most once per
//! module: two contributions to the same (unordered) branch are rejected
//! rather than summed, so the branch current is unambiguous.
//!
//! `@(initial_step) statement` runs its body only at the initial step of an
//! analysis: the operating point (and, in this bounded subset, every
//! memoryless operating-point evaluation, since the front end keeps no state
//! between evaluations other than the dynamic-operator values). A parameter
//! range `from [low:high]` is inclusive and checked for the default and for
//! every override, with the parameter named in the error; the bounds are
//! numeric literals (no expressions).
//!
//! # Deliberately unsupported
//!
//! Loops (`for`, `while`, `repeat`, `forever`), `case`, arrays, string
//! literals, system functions other than `$temperature`/`$vt`, events other
//! than `@(initial_step)`, delays (`#`), voltage contributions
//! (`V(a,b) <+ ...`), branch-current probes `I(...)` inside expressions,
//! ternary `?:`, and bitwise operators are rejected with an explicit error
//! naming the construct.
//!
//! # Error model
//!
//! Every lexer and parser error carries a 1-based line and column. Semantic
//! and evaluation errors carry the position of the offending declaration or
//! expression where one exists, and are otherwise position-less.
//!
//! # Evaluator
//!
//! [`Module::evaluate`] returns branch currents keyed by
//! `(positive, negative)` terminal indices into [`Module::terminals`].
//! [`Module::evaluate_with_jacobian`] adds `dI/dV` entries computed by central
//! finite differences with a documented relative step (see
//! [`FD_RELATIVE_STEP`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use icstudio_models::{BOLTZMANN_CONSTANT, ELECTRON_CHARGE, NOMINAL_TEMPERATURE_K};

/// A 1-based source position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Position {
    /// 1-based line number.
    pub line: usize,
    /// 1-based column number, counted in characters (a tab is one column).
    pub column: usize,
}

impl Position {
    pub fn new(line: usize, column: usize) -> Self {
        Position { line, column }
    }
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}, column {}", self.line, self.column)
    }
}

/// A Verilog-A front-end error with an optional source position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerilogAError {
    message: String,
    position: Option<Position>,
}

impl VerilogAError {
    /// An error at a source position.
    pub fn new(message: impl Into<String>, position: Position) -> Self {
        VerilogAError {
            message: message.into(),
            position: Some(position),
        }
    }

    /// An error with no source position (for example an unknown parameter name
    /// supplied by an API caller rather than written in the source).
    pub fn without_position(message: impl Into<String>) -> Self {
        VerilogAError {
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

    fn with_context(self, context: &str) -> Self {
        VerilogAError {
            message: format!("{context}: {}", self.message),
            position: self.position,
        }
    }
}

impl fmt::Display for VerilogAError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.position {
            Some(position) => write!(f, "{position}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for VerilogAError {}

// ---------------------------------------------------------------------------
// Lexer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum TokenKind {
    Identifier(String),
    Number(f64),
    StringLiteral,
    LeftParen,
    RightParen,
    Comma,
    Semicolon,
    Equals,
    Plus,
    Minus,
    Star,
    Slash,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    EqualEqual,
    NotEqual,
    AndAnd,
    OrOr,
    Bang,
    LessPlus,
    LeftBracket,
    RightBracket,
    LeftBrace,
    RightBrace,
    At,
    Dollar,
    Hash,
    Percent,
    Question,
    Colon,
    Dot,
    Ampersand,
    Pipe,
    Caret,
    Tilde,
    EndOfInput,
}

impl TokenKind {
    fn describe(&self) -> String {
        match self {
            TokenKind::Identifier(name) => format!("identifier '{name}'"),
            TokenKind::Number(value) => format!("number {value}"),
            TokenKind::StringLiteral => "a string literal".to_string(),
            TokenKind::LeftParen => "'('".to_string(),
            TokenKind::RightParen => "')'".to_string(),
            TokenKind::Comma => "','".to_string(),
            TokenKind::Semicolon => "';'".to_string(),
            TokenKind::Equals => "'='".to_string(),
            TokenKind::Plus => "'+'".to_string(),
            TokenKind::Minus => "'-'".to_string(),
            TokenKind::Star => "'*'".to_string(),
            TokenKind::Slash => "'/'".to_string(),
            TokenKind::Less => "'<'".to_string(),
            TokenKind::LessEqual => "'<='".to_string(),
            TokenKind::Greater => "'>'".to_string(),
            TokenKind::GreaterEqual => "'>='".to_string(),
            TokenKind::EqualEqual => "'=='".to_string(),
            TokenKind::NotEqual => "'!='".to_string(),
            TokenKind::AndAnd => "'&&'".to_string(),
            TokenKind::OrOr => "'||'".to_string(),
            TokenKind::Bang => "'!'".to_string(),
            TokenKind::LessPlus => "'<+'".to_string(),
            TokenKind::LeftBracket => "'['".to_string(),
            TokenKind::RightBracket => "']'".to_string(),
            TokenKind::LeftBrace => "'{'".to_string(),
            TokenKind::RightBrace => "'}'".to_string(),
            TokenKind::At => "'@'".to_string(),
            TokenKind::Dollar => "'$'".to_string(),
            TokenKind::Hash => "'#'".to_string(),
            TokenKind::Percent => "'%'".to_string(),
            TokenKind::Question => "'?'".to_string(),
            TokenKind::Colon => "':'".to_string(),
            TokenKind::Dot => "'.'".to_string(),
            TokenKind::Ampersand => "'&'".to_string(),
            TokenKind::Pipe => "'|'".to_string(),
            TokenKind::Caret => "'^'".to_string(),
            TokenKind::Tilde => "'~'".to_string(),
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
    fn new(source: &str) -> Self {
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

    fn skip_trivia(&mut self) -> Result<(), VerilogAError> {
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
                                return Err(VerilogAError::new(
                                    "unterminated block comment",
                                    start,
                                ));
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

    /// Lexes a numeric literal: decimal digits, an optional fraction, an
    /// optional `e`/`E` exponent, and SPICE scale-suffix letters.
    fn number(&mut self, start: Position) -> Result<TokenKind, VerilogAError> {
        let mut text = String::new();
        while let Some(digit) = self.peek().filter(char::is_ascii_digit) {
            text.push(digit);
            self.advance();
        }
        if self.peek() == Some('.') {
            text.push('.');
            self.advance();
            while let Some(digit) = self.peek().filter(char::is_ascii_digit) {
                text.push(digit);
                self.advance();
            }
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            let exponent = match (self.peek_ahead(1), self.peek_ahead(2)) {
                (Some(digit), _) if digit.is_ascii_digit() => true,
                (Some('+' | '-'), Some(digit)) if digit.is_ascii_digit() => true,
                _ => false,
            };
            if exponent {
                text.push(self.advance().expect("peeked character"));
                if matches!(self.peek(), Some('+' | '-')) {
                    text.push(self.advance().expect("peeked character"));
                }
                while let Some(digit) = self.peek().filter(char::is_ascii_digit) {
                    text.push(digit);
                    self.advance();
                }
            }
        }
        while let Some(letter) = self.peek().filter(char::is_ascii_alphabetic) {
            text.push(letter);
            self.advance();
        }
        let value = crate::netlist::parse_spice_value(&text).map_err(|error| {
            VerilogAError::new(format!("invalid numeric literal '{text}': {error}"), start)
        })?;
        if !value.is_finite() {
            return Err(VerilogAError::new(
                format!("numeric literal '{text}' is not finite"),
                start,
            ));
        }
        Ok(TokenKind::Number(value))
    }

    fn string(&mut self, start: Position) -> Result<TokenKind, VerilogAError> {
        self.advance(); // opening quote
        loop {
            match self.advance() {
                None | Some('\n') => {
                    return Err(VerilogAError::new("unterminated string literal", start));
                }
                Some('"') => return Ok(TokenKind::StringLiteral),
                Some('\\') => {
                    self.advance();
                }
                Some(_) => {}
            }
        }
    }
}

fn tokenize(source: &str) -> Result<Vec<Token>, VerilogAError> {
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
            c if c.is_ascii_alphabetic() || c == '_' => {
                let mut name = String::new();
                while let Some(c) = lexer.peek() {
                    if c.is_ascii_alphanumeric() || c == '_' {
                        name.push(c);
                        lexer.advance();
                    } else {
                        break;
                    }
                }
                TokenKind::Identifier(name)
            }
            c if c.is_ascii_digit()
                || (c == '.' && lexer.peek_ahead(1).is_some_and(|n| n.is_ascii_digit())) =>
            {
                lexer.number(position)?
            }
            '"' => lexer.string(position)?,
            '(' => {
                lexer.advance();
                TokenKind::LeftParen
            }
            ')' => {
                lexer.advance();
                TokenKind::RightParen
            }
            ',' => {
                lexer.advance();
                TokenKind::Comma
            }
            ';' => {
                lexer.advance();
                TokenKind::Semicolon
            }
            '=' => {
                lexer.advance();
                if lexer.peek() == Some('=') {
                    lexer.advance();
                    TokenKind::EqualEqual
                } else {
                    TokenKind::Equals
                }
            }
            '+' => {
                lexer.advance();
                TokenKind::Plus
            }
            '-' => {
                lexer.advance();
                TokenKind::Minus
            }
            '*' => {
                lexer.advance();
                TokenKind::Star
            }
            '/' => {
                lexer.advance();
                TokenKind::Slash
            }
            '<' => {
                lexer.advance();
                match lexer.peek() {
                    Some('=') => {
                        lexer.advance();
                        TokenKind::LessEqual
                    }
                    Some('+') => {
                        lexer.advance();
                        TokenKind::LessPlus
                    }
                    _ => TokenKind::Less,
                }
            }
            '>' => {
                lexer.advance();
                if lexer.peek() == Some('=') {
                    lexer.advance();
                    TokenKind::GreaterEqual
                } else {
                    TokenKind::Greater
                }
            }
            '!' => {
                lexer.advance();
                if lexer.peek() == Some('=') {
                    lexer.advance();
                    TokenKind::NotEqual
                } else {
                    TokenKind::Bang
                }
            }
            '&' => {
                lexer.advance();
                if lexer.peek() == Some('&') {
                    lexer.advance();
                    TokenKind::AndAnd
                } else {
                    TokenKind::Ampersand
                }
            }
            '|' => {
                lexer.advance();
                if lexer.peek() == Some('|') {
                    lexer.advance();
                    TokenKind::OrOr
                } else {
                    TokenKind::Pipe
                }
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
            '@' => {
                lexer.advance();
                TokenKind::At
            }
            '$' => {
                lexer.advance();
                TokenKind::Dollar
            }
            '#' => {
                lexer.advance();
                TokenKind::Hash
            }
            '%' => {
                lexer.advance();
                TokenKind::Percent
            }
            '?' => {
                lexer.advance();
                TokenKind::Question
            }
            ':' => {
                lexer.advance();
                TokenKind::Colon
            }
            '.' => {
                lexer.advance();
                TokenKind::Dot
            }
            '^' => {
                lexer.advance();
                TokenKind::Caret
            }
            '~' => {
                lexer.advance();
                TokenKind::Tilde
            }
            other => {
                return Err(VerilogAError::new(
                    format!("unexpected character '{other}'"),
                    position,
                ));
            }
        };
        tokens.push(Token { kind, position });
    }
}

// ---------------------------------------------------------------------------
// AST
// ---------------------------------------------------------------------------

/// A parsed Verilog-A module: the bounded-subset AST.
#[derive(Debug, Clone, PartialEq)]
pub struct Module {
    pub name: String,
    pub terminals: Vec<String>,
    pub parameters: Vec<Parameter>,
    pub analog: Statement,
    pub position: Position,
}

/// One `parameter real NAME = NUMBER;` declaration, optionally with an
/// inclusive `from [low:high]` range.
#[derive(Debug, Clone, PartialEq)]
pub struct Parameter {
    pub name: String,
    pub default: f64,
    /// Inclusive `from [low:high]` bounds, if declared.
    pub range: Option<(f64, f64)>,
    pub position: Position,
}

/// One analog-block statement.
#[derive(Debug, Clone, PartialEq)]
pub struct Statement {
    pub kind: StatementKind,
    pub position: Position,
}

/// Statement forms of the bounded subset.
#[derive(Debug, Clone, PartialEq)]
pub enum StatementKind {
    /// `begin ... end`
    Block(Vec<Statement>),
    /// `real name;` or `real name = expression;`
    RealDeclaration {
        name: String,
        initializer: Option<Expression>,
    },
    /// `name = expression;`
    Assignment { name: String, value: Expression },
    /// `if (condition) statement else statement`
    Conditional {
        condition: Expression,
        then_branch: Box<Statement>,
        else_branch: Option<Box<Statement>>,
    },
    /// `I(positive, negative) <+ expression;`
    Contribution {
        positive: String,
        negative: String,
        value: Expression,
    },
    /// `@(initial_step) statement`: the body runs only at the initial step.
    InitialStep(Box<Statement>),
    /// A lone `;`.
    Empty,
}

/// One expression.
#[derive(Debug, Clone, PartialEq)]
pub struct Expression {
    pub kind: ExpressionKind,
    pub position: Position,
}

/// Expression forms of the bounded subset.
#[derive(Debug, Clone, PartialEq)]
pub enum ExpressionKind {
    /// A numeric literal (already scaled by its SPICE suffix).
    Number(f64),
    /// A parameter or local-variable reference.
    Variable(String),
    /// `V(a)` (relative to ground) or `V(a,b)`.
    Voltage {
        positive: String,
        negative: Option<String>,
    },
    /// Unary `-`, `+`, or `!`.
    Unary {
        operator: UnaryOperator,
        operand: Box<Expression>,
    },
    /// A binary arithmetic, comparison, or logical operator.
    Binary {
        operator: BinaryOperator,
        left: Box<Expression>,
        right: Box<Expression>,
    },
    /// A call of a supported math function.
    Call {
        function: Function,
        arguments: Vec<Expression>,
    },
    /// `ddt(expression)`: time derivative, transient only.
    Ddt(Box<Expression>),
    /// `idt(expression)`: time integral, transient only.
    Idt(Box<Expression>),
    /// `$temperature` in kelvin.
    Temperature,
    /// `$vt`, the thermal voltage `k T / q` in volts.
    ThermalVoltage,
}

/// Unary operators of the bounded subset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOperator {
    /// `-`
    Negate,
    /// `+`
    Identity,
    /// `!`
    Not,
}

impl UnaryOperator {
    fn symbol(self) -> &'static str {
        match self {
            UnaryOperator::Negate => "-",
            UnaryOperator::Identity => "+",
            UnaryOperator::Not => "!",
        }
    }
}

/// Binary operators of the bounded subset, in increasing precedence order:
/// `||`, `&&`, equality, relational, additive, multiplicative.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOperator {
    /// `||`
    Or,
    /// `&&`
    And,
    /// `==`
    Equal,
    /// `!=`
    NotEqual,
    /// `<`
    Less,
    /// `<=`
    LessEqual,
    /// `>`
    Greater,
    /// `>=`
    GreaterEqual,
    /// `+`
    Add,
    /// `-`
    Subtract,
    /// `*`
    Multiply,
    /// `/`
    Divide,
}

impl BinaryOperator {
    fn symbol(self) -> &'static str {
        match self {
            BinaryOperator::Or => "||",
            BinaryOperator::And => "&&",
            BinaryOperator::Equal => "==",
            BinaryOperator::NotEqual => "!=",
            BinaryOperator::Less => "<",
            BinaryOperator::LessEqual => "<=",
            BinaryOperator::Greater => ">",
            BinaryOperator::GreaterEqual => ">=",
            BinaryOperator::Add => "+",
            BinaryOperator::Subtract => "-",
            BinaryOperator::Multiply => "*",
            BinaryOperator::Divide => "/",
        }
    }
}

/// Math functions of the bounded subset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Function {
    Exp,
    Ln,
    Sqrt,
    Sin,
    Cos,
    Tanh,
    Pow,
    Min,
    Max,
    Abs,
}

impl Function {
    fn parse(name: &str) -> Option<Function> {
        match name {
            "exp" => Some(Function::Exp),
            "ln" => Some(Function::Ln),
            "sqrt" => Some(Function::Sqrt),
            "sin" => Some(Function::Sin),
            "cos" => Some(Function::Cos),
            "tanh" => Some(Function::Tanh),
            "pow" => Some(Function::Pow),
            "min" => Some(Function::Min),
            "max" => Some(Function::Max),
            "abs" => Some(Function::Abs),
            _ => None,
        }
    }

    /// Stable source name.
    pub fn name(self) -> &'static str {
        match self {
            Function::Exp => "exp",
            Function::Ln => "ln",
            Function::Sqrt => "sqrt",
            Function::Sin => "sin",
            Function::Cos => "cos",
            Function::Tanh => "tanh",
            Function::Pow => "pow",
            Function::Min => "min",
            Function::Max => "max",
            Function::Abs => "abs",
        }
    }

    /// Number of arguments the function takes.
    pub fn arity(self) -> usize {
        match self {
            Function::Pow | Function::Min | Function::Max => 2,
            _ => 1,
        }
    }
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

/// Parses one Verilog-A module from `source`.
pub fn parse_module(source: &str) -> Result<Module, VerilogAError> {
    let tokens = tokenize(source)?;
    let mut parser = Parser { tokens, index: 0 };
    let module = parser.module()?;
    if parser.current().kind != TokenKind::EndOfInput {
        return Err(parser.error(format!(
            "unexpected {} after 'endmodule'",
            parser.current().kind.describe()
        )));
    }
    Ok(module)
}

impl Module {
    /// [`parse_module`] as an associated function.
    pub fn parse(source: &str) -> Result<Module, VerilogAError> {
        parse_module(source)
    }
}

struct Parser {
    tokens: Vec<Token>,
    index: usize,
}

impl Parser {
    fn current(&self) -> &Token {
        &self.tokens[self.index]
    }

    fn position(&self) -> Position {
        self.current().position
    }

    fn peek_kind(&self, offset: usize) -> &TokenKind {
        &self.tokens[(self.index + offset).min(self.tokens.len() - 1)].kind
    }

    fn advance(&mut self) -> Token {
        let token = self.tokens[self.index].clone();
        if self.index + 1 < self.tokens.len() {
            self.index += 1;
        }
        token
    }

    fn error(&self, message: impl Into<String>) -> VerilogAError {
        VerilogAError::new(message, self.position())
    }

    fn check_identifier(&self, expected: &str) -> bool {
        matches!(&self.current().kind, TokenKind::Identifier(name) if name == expected)
    }

    fn eat_identifier(&mut self, expected: &str) -> bool {
        if self.check_identifier(expected) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: TokenKind, what: &str) -> Result<(), VerilogAError> {
        if self.current().kind == kind {
            self.advance();
            Ok(())
        } else {
            let found = self.current().kind.describe();
            Err(self.error(format!("expected {what}, found {found}")))
        }
    }

    fn identifier(&mut self, what: &str) -> Result<String, VerilogAError> {
        match &self.current().kind {
            TokenKind::Identifier(name) => {
                let name = name.clone();
                self.advance();
                Ok(name)
            }
            _ => {
                let found = self.current().kind.describe();
                Err(self.error(format!("expected {what}, found {found}")))
            }
        }
    }

    fn module(&mut self) -> Result<Module, VerilogAError> {
        let position = self.position();
        if !self.eat_identifier("module") {
            let found = self.current().kind.describe();
            return Err(self.error(format!("expected 'module', found {found}")));
        }
        let name = self.identifier("a module name")?;
        self.expect(TokenKind::LeftParen, "'(' after the module name")?;
        let mut terminals = Vec::new();
        if self.current().kind != TokenKind::RightParen {
            loop {
                terminals.push(self.identifier("a terminal name")?);
                if self.current().kind == TokenKind::Comma {
                    self.advance();
                } else {
                    break;
                }
            }
        }
        self.expect(TokenKind::RightParen, "')' after the terminal list")?;
        self.expect(TokenKind::Semicolon, "';' after the module header")?;
        let mut parameters = Vec::new();
        let mut analog = None;
        loop {
            if self.eat_identifier("endmodule") {
                break;
            }
            if self.current().kind == TokenKind::EndOfInput {
                return Err(self.error("expected 'endmodule' before the end of the source"));
            }
            if self.check_identifier("parameter") {
                parameters.push(self.parameter()?);
            } else if self.check_identifier("analog") {
                if analog.is_some() {
                    return Err(self.error("only one 'analog' block is supported per module"));
                }
                self.advance();
                analog = Some(self.statement()?);
            } else {
                let found = self.current().kind.describe();
                return Err(self.error(format!(
                    "unsupported module item {found}; only 'parameter' declarations and one 'analog' block are supported"
                )));
            }
        }
        let analog = analog.ok_or_else(|| {
            VerilogAError::new(format!("module '{name}' has no 'analog' block"), position)
        })?;
        Ok(Module {
            name,
            terminals,
            parameters,
            analog,
            position,
        })
    }

    /// A numeric literal with an optional leading sign.
    fn signed_number(&mut self, what: &str) -> Result<f64, VerilogAError> {
        let mut sign = 1.0;
        match self.current().kind {
            TokenKind::Minus => {
                sign = -1.0;
                self.advance();
            }
            TokenKind::Plus => {
                self.advance();
            }
            _ => {}
        }
        match self.current().kind {
            TokenKind::Number(value) => {
                self.advance();
                Ok(sign * value)
            }
            _ => {
                let found = self.current().kind.describe();
                Err(self.error(format!("expected {what}, found {found}")))
            }
        }
    }

    fn parameter(&mut self) -> Result<Parameter, VerilogAError> {
        let position = self.position();
        self.advance(); // 'parameter'
        if !self.eat_identifier("real") {
            let found = self.current().kind.describe();
            return Err(self.error(format!(
                "only 'real' parameters are supported, found {found}"
            )));
        }
        let name = self.identifier("a parameter name")?;
        self.expect(TokenKind::Equals, "'=' in the parameter declaration")?;
        let default = self.signed_number(&format!("a numeric default for parameter '{name}'"))?;
        let range = if self.eat_identifier("from") {
            self.expect(TokenKind::LeftBracket, "'[' after 'from'")?;
            let low = self.signed_number("the lower range bound")?;
            self.expect(TokenKind::Colon, "':' in the parameter range")?;
            let high = self.signed_number("the upper range bound")?;
            match self.current().kind {
                TokenKind::RightBracket => {
                    self.advance();
                }
                TokenKind::RightParen => {
                    return Err(self.error(
                        "open parameter ranges are not supported; use the inclusive 'from [low:high]'",
                    ));
                }
                _ => {
                    let found = self.current().kind.describe();
                    return Err(self.error(format!(
                        "expected ']' after the parameter range, found {found}"
                    )));
                }
            }
            Some((low, high))
        } else {
            None
        };
        self.expect(TokenKind::Semicolon, "';' after the parameter declaration")?;
        Ok(Parameter {
            name,
            default,
            range,
            position,
        })
    }

    fn statement(&mut self) -> Result<Statement, VerilogAError> {
        let position = self.position();
        match self.current().kind.clone() {
            TokenKind::Semicolon => {
                self.advance();
                Ok(Statement {
                    kind: StatementKind::Empty,
                    position,
                })
            }
            TokenKind::At => self.initial_step(position),
            TokenKind::Identifier(name) => match name.as_str() {
                "begin" => self.block(position),
                "real" => self.real_declaration(position),
                "if" => self.conditional(position),
                "for" | "while" | "repeat" | "forever" => Err(self.error(format!(
                    "loops ('{name}') are not supported in the bounded Verilog-A subset"
                ))),
                "case" | "casex" | "casez" => {
                    Err(self
                        .error("case statements are not supported in the bounded Verilog-A subset"))
                }
                "else" => Err(self.error("unexpected 'else' without a matching 'if'")),
                "end" => Err(self.error("unexpected 'end' without a matching 'begin'")),
                _ => {
                    self.advance();
                    match self.current().kind {
                        TokenKind::Equals => {
                            self.advance();
                            let value = self.expression()?;
                            self.expect(TokenKind::Semicolon, "';' after the assignment")?;
                            Ok(Statement {
                                kind: StatementKind::Assignment { name, value },
                                position,
                            })
                        }
                        TokenKind::LeftParen => self.contribution(name, position),
                        _ => {
                            let found = self.current().kind.describe();
                            Err(self.error(format!(
                                "expected '=' or '(' after '{name}', found {found}"
                            )))
                        }
                    }
                }
            },
            _ => {
                let found = self.current().kind.describe();
                Err(self.error(format!("expected a statement, found {found}")))
            }
        }
    }

    fn block(&mut self, position: Position) -> Result<Statement, VerilogAError> {
        self.advance(); // 'begin'
        let mut statements = Vec::new();
        loop {
            if self.eat_identifier("end") {
                break;
            }
            if self.check_identifier("endmodule") {
                return Err(self.error("expected 'end' before 'endmodule'"));
            }
            if self.current().kind == TokenKind::EndOfInput {
                return Err(self.error("expected 'end' to close 'begin'"));
            }
            statements.push(self.statement()?);
        }
        Ok(Statement {
            kind: StatementKind::Block(statements),
            position,
        })
    }

    fn real_declaration(&mut self, position: Position) -> Result<Statement, VerilogAError> {
        self.advance(); // 'real'
        let name = self.identifier("a local variable name after 'real'")?;
        if self.current().kind == TokenKind::LeftBracket {
            return Err(self.error("arrays are not supported in the bounded Verilog-A subset"));
        }
        let initializer = if self.current().kind == TokenKind::Equals {
            self.advance();
            Some(self.expression()?)
        } else {
            None
        };
        self.expect(TokenKind::Semicolon, "';' after the declaration")?;
        Ok(Statement {
            kind: StatementKind::RealDeclaration { name, initializer },
            position,
        })
    }

    fn conditional(&mut self, position: Position) -> Result<Statement, VerilogAError> {
        self.advance(); // 'if'
        self.expect(TokenKind::LeftParen, "'(' after 'if'")?;
        let condition = self.expression()?;
        self.expect(TokenKind::RightParen, "')' after the condition")?;
        let then_branch = Box::new(self.statement()?);
        let else_branch = if self.eat_identifier("else") {
            Some(Box::new(self.statement()?))
        } else {
            None
        };
        Ok(Statement {
            kind: StatementKind::Conditional {
                condition,
                then_branch,
                else_branch,
            },
            position,
        })
    }

    fn initial_step(&mut self, position: Position) -> Result<Statement, VerilogAError> {
        self.advance(); // '@'
        self.expect(TokenKind::LeftParen, "'(' after '@'")?;
        let event = self.identifier("an event name after '@('")?;
        if event != "initial_step" {
            return Err(self.error(format!(
                "only @(initial_step) is supported, found @({event})"
            )));
        }
        self.expect(TokenKind::RightParen, "')' after the event name")?;
        let body = Box::new(self.statement()?);
        Ok(Statement {
            kind: StatementKind::InitialStep(body),
            position,
        })
    }

    fn contribution(
        &mut self,
        name: String,
        position: Position,
    ) -> Result<Statement, VerilogAError> {
        self.advance(); // '('
        let positive = self.identifier("a terminal in the contribution")?;
        let negative = if self.current().kind == TokenKind::Comma {
            self.advance();
            Some(self.identifier("a terminal in the contribution")?)
        } else {
            None
        };
        self.expect(
            TokenKind::RightParen,
            "')' after the contribution terminals",
        )?;
        match name.as_str() {
            "I" => {}
            "V" => {
                return Err(VerilogAError::new(
                    "voltage contributions V(...) <+ ... are not supported in the bounded Verilog-A subset",
                    position,
                ));
            }
            other => {
                return Err(VerilogAError::new(
                    format!(
                        "unsupported contribution target '{other}(...)'; only I(...) contributions are supported"
                    ),
                    position,
                ));
            }
        }
        let Some(negative) = negative else {
            return Err(VerilogAError::new(
                "single-terminal contribution I(a) is not supported; use I(a,b)",
                position,
            ));
        };
        self.expect(TokenKind::LessPlus, "'<+' in the contribution")?;
        let value = self.expression()?;
        self.expect(TokenKind::Semicolon, "';' after the contribution")?;
        Ok(Statement {
            kind: StatementKind::Contribution {
                positive,
                negative,
                value,
            },
            position,
        })
    }

    fn expression(&mut self) -> Result<Expression, VerilogAError> {
        let expression = self.logical_or()?;
        match self.current().kind {
            TokenKind::Question => Err(self.error(
                "the conditional operator '?:' is not supported in the bounded Verilog-A subset",
            )),
            TokenKind::LessPlus => Err(self.error(
                "unexpected '<+': a contribution operator cannot appear inside an expression",
            )),
            _ => Ok(expression),
        }
    }

    fn binary(
        &mut self,
        next: fn(&mut Self) -> Result<Expression, VerilogAError>,
        operators: &[(TokenKind, BinaryOperator)],
    ) -> Result<Expression, VerilogAError> {
        let mut left = next(self)?;
        loop {
            let operator = operators
                .iter()
                .find(|(token, _)| token == &self.current().kind)
                .map(|(_, operator)| *operator);
            let Some(operator) = operator else {
                break;
            };
            let position = self.position();
            self.advance();
            let right = next(self)?;
            left = Expression {
                kind: ExpressionKind::Binary {
                    operator,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                position,
            };
        }
        Ok(left)
    }

    fn logical_or(&mut self) -> Result<Expression, VerilogAError> {
        self.binary(Self::logical_and, &[(TokenKind::OrOr, BinaryOperator::Or)])
    }

    fn logical_and(&mut self) -> Result<Expression, VerilogAError> {
        self.binary(Self::equality, &[(TokenKind::AndAnd, BinaryOperator::And)])
    }

    fn equality(&mut self) -> Result<Expression, VerilogAError> {
        self.binary(
            Self::relational,
            &[
                (TokenKind::EqualEqual, BinaryOperator::Equal),
                (TokenKind::NotEqual, BinaryOperator::NotEqual),
            ],
        )
    }

    fn relational(&mut self) -> Result<Expression, VerilogAError> {
        self.binary(
            Self::additive,
            &[
                (TokenKind::Less, BinaryOperator::Less),
                (TokenKind::LessEqual, BinaryOperator::LessEqual),
                (TokenKind::Greater, BinaryOperator::Greater),
                (TokenKind::GreaterEqual, BinaryOperator::GreaterEqual),
            ],
        )
    }

    fn additive(&mut self) -> Result<Expression, VerilogAError> {
        self.binary(
            Self::multiplicative,
            &[
                (TokenKind::Plus, BinaryOperator::Add),
                (TokenKind::Minus, BinaryOperator::Subtract),
            ],
        )
    }

    fn multiplicative(&mut self) -> Result<Expression, VerilogAError> {
        let mut left = self.unary()?;
        loop {
            let position = self.position();
            let operator = match self.current().kind {
                TokenKind::Star => {
                    if *self.peek_kind(1) == TokenKind::Star {
                        return Err(
                            self.error("the '**' power operator is not supported; use pow(x, y)")
                        );
                    }
                    BinaryOperator::Multiply
                }
                TokenKind::Slash => BinaryOperator::Divide,
                TokenKind::Percent => {
                    return Err(self.error("the '%' operator is not supported"));
                }
                _ => break,
            };
            self.advance();
            let right = self.unary()?;
            left = Expression {
                kind: ExpressionKind::Binary {
                    operator,
                    left: Box::new(left),
                    right: Box::new(right),
                },
                position,
            };
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Expression, VerilogAError> {
        let position = self.position();
        let operator = match self.current().kind {
            TokenKind::Minus => Some(UnaryOperator::Negate),
            TokenKind::Plus => Some(UnaryOperator::Identity),
            TokenKind::Bang => Some(UnaryOperator::Not),
            TokenKind::Tilde => {
                return Err(self.error("the bitwise '~' operator is not supported"));
            }
            _ => None,
        };
        if let Some(operator) = operator {
            self.advance();
            let operand = self.unary()?;
            return Ok(Expression {
                kind: ExpressionKind::Unary {
                    operator,
                    operand: Box::new(operand),
                },
                position,
            });
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<Expression, VerilogAError> {
        let position = self.position();
        match self.current().kind.clone() {
            TokenKind::Number(value) => {
                self.advance();
                Ok(Expression {
                    kind: ExpressionKind::Number(value),
                    position,
                })
            }
            TokenKind::StringLiteral => {
                Err(self.error("string literals are not supported in the bounded Verilog-A subset"))
            }
            TokenKind::LeftBrace => Err(self
                .error("concatenation '{...}' is not supported in the bounded Verilog-A subset")),
            TokenKind::Dollar => {
                self.advance();
                match self.current().kind.clone() {
                    TokenKind::Identifier(name) => {
                        self.advance();
                        match name.as_str() {
                            "temperature" => Ok(Expression {
                                kind: ExpressionKind::Temperature,
                                position,
                            }),
                            "vt" => Ok(Expression {
                                kind: ExpressionKind::ThermalVoltage,
                                position,
                            }),
                            other => Err(self.error(format!(
                                "unsupported system function '${other}'; the bounded subset has $temperature and $vt"
                            ))),
                        }
                    }
                    _ => {
                        let found = self.current().kind.describe();
                        Err(self.error(format!(
                            "expected a system-function name after '$', found {found}"
                        )))
                    }
                }
            }
            TokenKind::LeftBracket => {
                Err(self.error("arrays are not supported in the bounded Verilog-A subset"))
            }
            TokenKind::LeftParen => {
                self.advance();
                let expression = self.expression()?;
                self.expect(TokenKind::RightParen, "')' after the expression")?;
                Ok(expression)
            }
            TokenKind::Identifier(name) => {
                self.advance();
                if self.current().kind == TokenKind::LeftBracket {
                    return Err(
                        self.error(format!("arrays are not supported (indexing '{name}[...]')"))
                    );
                }
                if self.current().kind == TokenKind::LeftParen {
                    return self.call(name, position);
                }
                Ok(Expression {
                    kind: ExpressionKind::Variable(name),
                    position,
                })
            }
            _ => {
                let found = self.current().kind.describe();
                Err(self.error(format!("expected an expression, found {found}")))
            }
        }
    }

    fn call(&mut self, name: String, position: Position) -> Result<Expression, VerilogAError> {
        self.advance(); // '('
        if name == "V" {
            let positive = self.identifier("a terminal in V(...)")?;
            let negative = if self.current().kind == TokenKind::Comma {
                self.advance();
                Some(self.identifier("a terminal in V(...)")?)
            } else {
                None
            };
            self.expect(TokenKind::RightParen, "')' after the V(...) probe")?;
            return Ok(Expression {
                kind: ExpressionKind::Voltage { positive, negative },
                position,
            });
        }
        if name == "I" {
            return Err(VerilogAError::new(
                "branch-current probes I(...) are not supported in expressions; only V(...) probes are",
                position,
            ));
        }
        if name == "ddt" || name == "idt" {
            let argument = self.expression()?;
            self.expect(TokenKind::RightParen, "')' after the ddt/idt argument")?;
            let kind = if name == "ddt" {
                ExpressionKind::Ddt(Box::new(argument))
            } else {
                ExpressionKind::Idt(Box::new(argument))
            };
            return Ok(Expression { kind, position });
        }
        let Some(function) = Function::parse(&name) else {
            return Err(VerilogAError::new(
                format!(
                    "unknown function '{name}'; supported functions are exp, ln, sqrt, sin, cos, tanh, pow, min, max, abs"
                ),
                position,
            ));
        };
        let mut arguments = Vec::new();
        if self.current().kind != TokenKind::RightParen {
            loop {
                arguments.push(self.expression()?);
                if self.current().kind == TokenKind::Comma {
                    self.advance();
                } else {
                    break;
                }
            }
        }
        self.expect(TokenKind::RightParen, "')' after the function arguments")?;
        if arguments.len() != function.arity() {
            return Err(VerilogAError::new(
                format!(
                    "function '{}' takes {} argument(s), found {}",
                    function.name(),
                    function.arity(),
                    arguments.len()
                ),
                position,
            ));
        }
        Ok(Expression {
            kind: ExpressionKind::Call {
                function,
                arguments,
            },
            position,
        })
    }
}

// ---------------------------------------------------------------------------
// Semantic validation
// ---------------------------------------------------------------------------

impl Module {
    /// Index of a declared terminal, in declaration order.
    pub fn terminal_index(&self, name: &str) -> Option<usize> {
        self.terminals.iter().position(|terminal| terminal == name)
    }

    /// The default of a declared parameter.
    pub fn parameter_default(&self, name: &str) -> Option<f64> {
        self.parameters
            .iter()
            .find(|parameter| parameter.name == name)
            .map(|parameter| parameter.default)
    }

    /// Checks the module's semantics:
    ///
    /// - at least one terminal, and unique terminal and parameter names that
    ///   do not collide with each other;
    /// - every parameter has a finite default;
    /// - every local variable is declared exactly once and does not shadow a
    ///   terminal or parameter;
    /// - every identifier used is a declared local or parameter, every probed
    ///   or contributed terminal is declared, and a terminal is never used as
    ///   a bare value;
    /// - at least one contribution, no branch contributed twice, and no
    ///   contribution from a terminal to itself.
    pub fn validate(&self) -> Result<(), VerilogAError> {
        if self.terminals.is_empty() {
            return Err(VerilogAError::new(
                format!("module '{}' must declare at least one terminal", self.name),
                self.position,
            ));
        }
        let mut seen_terminals = BTreeSet::new();
        for terminal in &self.terminals {
            if !seen_terminals.insert(terminal.clone()) {
                return Err(VerilogAError::new(
                    format!("duplicate terminal '{terminal}' in module '{}'", self.name),
                    self.position,
                ));
            }
        }
        let mut seen_parameters = BTreeSet::new();
        for parameter in &self.parameters {
            if !seen_parameters.insert(parameter.name.clone()) {
                return Err(VerilogAError::new(
                    format!("duplicate parameter '{}'", parameter.name),
                    parameter.position,
                ));
            }
            if seen_terminals.contains(&parameter.name) {
                return Err(VerilogAError::new(
                    format!(
                        "parameter '{}' collides with a terminal name",
                        parameter.name
                    ),
                    parameter.position,
                ));
            }
            if !parameter.default.is_finite() {
                return Err(VerilogAError::new(
                    format!("parameter '{}' has a non-finite default", parameter.name),
                    parameter.position,
                ));
            }
            if let Some((low, high)) = parameter.range {
                if !low.is_finite() || !high.is_finite() || low > high {
                    return Err(VerilogAError::new(
                        format!(
                            "parameter '{}' has an invalid range [{low}:{high}]",
                            parameter.name
                        ),
                        parameter.position,
                    ));
                }
                if parameter.default < low || parameter.default > high {
                    return Err(VerilogAError::new(
                        format!(
                            "parameter '{}' default {} is outside its declared range [{low}:{high}]",
                            parameter.name, parameter.default
                        ),
                        parameter.position,
                    ));
                }
            }
        }
        let mut locals = BTreeSet::new();
        self.collect_locals(&self.analog, &mut locals)?;
        let mut validator = Validator {
            terminals: &self.terminals,
            parameters: &self.parameters,
            locals: &locals,
            contributions: BTreeMap::new(),
        };
        validator.statement(&self.analog)?;
        if validator.contributions.is_empty() {
            return Err(VerilogAError::new(
                format!("module '{}' has no contribution", self.name),
                self.position,
            ));
        }
        Ok(())
    }

    fn collect_locals(
        &self,
        statement: &Statement,
        locals: &mut BTreeSet<String>,
    ) -> Result<(), VerilogAError> {
        match &statement.kind {
            StatementKind::Block(statements) => {
                for statement in statements {
                    self.collect_locals(statement, locals)?;
                }
            }
            StatementKind::RealDeclaration { name, .. } => {
                if self.terminal_index(name).is_some()
                    || self
                        .parameters
                        .iter()
                        .any(|parameter| &parameter.name == name)
                {
                    return Err(VerilogAError::new(
                        format!(
                            "local variable '{name}' collides with a terminal or parameter name"
                        ),
                        statement.position,
                    ));
                }
                if !locals.insert(name.clone()) {
                    return Err(VerilogAError::new(
                        format!("local variable '{name}' is declared more than once"),
                        statement.position,
                    ));
                }
            }
            StatementKind::Conditional {
                then_branch,
                else_branch,
                ..
            } => {
                self.collect_locals(then_branch, locals)?;
                if let Some(else_branch) = else_branch {
                    self.collect_locals(else_branch, locals)?;
                }
            }
            StatementKind::InitialStep(body) => self.collect_locals(body, locals)?,
            _ => {}
        }
        Ok(())
    }
}

struct Validator<'a> {
    terminals: &'a [String],
    parameters: &'a [Parameter],
    locals: &'a BTreeSet<String>,
    /// Unordered branch key to its first (positive, negative, position).
    contributions: BTreeMap<(usize, usize), (String, String, Position)>,
}

impl Validator<'_> {
    fn terminal_index(&self, name: &str) -> Option<usize> {
        self.terminals.iter().position(|terminal| terminal == name)
    }

    fn is_parameter(&self, name: &str) -> bool {
        self.parameters
            .iter()
            .any(|parameter| parameter.name == name)
    }

    fn statement(&mut self, statement: &Statement) -> Result<(), VerilogAError> {
        match &statement.kind {
            StatementKind::Block(statements) => {
                for statement in statements {
                    self.statement(statement)?;
                }
            }
            StatementKind::RealDeclaration { initializer, .. } => {
                if let Some(initializer) = initializer {
                    self.expression(initializer)?;
                }
            }
            StatementKind::Assignment { name, value } => {
                if !self.locals.contains(name) {
                    return Err(VerilogAError::new(
                        format!("assignment to undeclared local variable '{name}'"),
                        statement.position,
                    ));
                }
                self.expression(value)?;
            }
            StatementKind::Conditional {
                condition,
                then_branch,
                else_branch,
            } => {
                self.expression(condition)?;
                self.statement(then_branch)?;
                if let Some(else_branch) = else_branch {
                    self.statement(else_branch)?;
                }
            }
            StatementKind::Contribution {
                positive,
                negative,
                value,
            } => {
                let a = self.terminal_index(positive).ok_or_else(|| {
                    VerilogAError::new(
                        format!("contribution references undeclared terminal '{positive}'"),
                        statement.position,
                    )
                })?;
                let b = self.terminal_index(negative).ok_or_else(|| {
                    VerilogAError::new(
                        format!("contribution references undeclared terminal '{negative}'"),
                        statement.position,
                    )
                })?;
                if a == b {
                    return Err(VerilogAError::new(
                        format!(
                            "contribution I({positive},{negative}) connects a terminal to itself"
                        ),
                        statement.position,
                    ));
                }
                let key = (a.min(b), a.max(b));
                if let Some((first_positive, first_negative, first_position)) =
                    self.contributions.get(&key)
                {
                    return Err(VerilogAError::new(
                        format!(
                            "branch ({first_positive},{first_negative}) is contributed more than once (first at {first_position})"
                        ),
                        statement.position,
                    ));
                }
                self.contributions.insert(
                    key,
                    (positive.clone(), negative.clone(), statement.position),
                );
                self.expression(value)?;
            }
            StatementKind::InitialStep(body) => self.statement(body)?,
            StatementKind::Empty => {}
        }
        Ok(())
    }

    fn expression(&self, expression: &Expression) -> Result<(), VerilogAError> {
        match &expression.kind {
            ExpressionKind::Number(value) => {
                if !value.is_finite() {
                    return Err(VerilogAError::new(
                        format!("numeric literal {value} is not finite"),
                        expression.position,
                    ));
                }
                Ok(())
            }
            ExpressionKind::Variable(name) => {
                if self.locals.contains(name) || self.is_parameter(name) {
                    Ok(())
                } else if self.terminal_index(name).is_some() {
                    Err(VerilogAError::new(
                        format!(
                            "terminal '{name}' cannot be used as a value; probe it with V({name})"
                        ),
                        expression.position,
                    ))
                } else {
                    Err(VerilogAError::new(
                        format!("unknown identifier '{name}'"),
                        expression.position,
                    ))
                }
            }
            ExpressionKind::Voltage { positive, negative } => {
                if self.terminal_index(positive).is_none() {
                    return Err(VerilogAError::new(
                        format!("V(...) probes undeclared terminal '{positive}'"),
                        expression.position,
                    ));
                }
                if let Some(negative) = negative
                    && self.terminal_index(negative).is_none()
                {
                    return Err(VerilogAError::new(
                        format!("V(...) probes undeclared terminal '{negative}'"),
                        expression.position,
                    ));
                }
                Ok(())
            }
            ExpressionKind::Unary { operand, .. } => self.expression(operand),
            ExpressionKind::Binary { left, right, .. } => {
                self.expression(left)?;
                self.expression(right)
            }
            ExpressionKind::Call { arguments, .. } => {
                for argument in arguments {
                    self.expression(argument)?;
                }
                Ok(())
            }
            ExpressionKind::Ddt(operand) | ExpressionKind::Idt(operand) => self.expression(operand),
            ExpressionKind::Temperature | ExpressionKind::ThermalVoltage => Ok(()),
        }
    }
}

// ---------------------------------------------------------------------------
// Evaluator
// ---------------------------------------------------------------------------

/// Relative voltage step of the central finite-difference Jacobian.
///
/// The step for terminal `t` is `FD_RELATIVE_STEP * max(|V_t|, FD_VOLTAGE_SCALE)`.
/// With a 1 V floor and 1e-6 relative step, the truncation error (`h^2 f'''/6`)
/// and the rounding error (`eps |f| / h`) balance for currents spanning many
/// decades: parameters only scale `f` and `f'` together, so a derivative's
/// relative error is independent of the parameter magnitude.
pub const FD_RELATIVE_STEP: f64 = 1e-6;

/// Voltage scale (in volts) that floors the finite-difference step near 0 V.
pub const FD_VOLTAGE_SCALE: f64 = 1.0;

/// Temperature (K) used by [`EvalOptions::default`]: the reference engine's
/// nominal 300.15 K.
pub const DEFAULT_TEMPERATURE_K: f64 = NOMINAL_TEMPERATURE_K;

/// How the dynamic operators `ddt`/`idt` are evaluated.
///
/// A direct evaluation ([`EvalOptions::default`]) is [`DynamicsMode::Disabled`]:
/// a dynamic operator has no meaning without a time step and is an error.
/// The circuit engine selects [`DynamicsMode::OperatingPoint`] for its
/// operating point (the branch is open) and [`DynamicsMode::Transient`] for
/// each backward-Euler step.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum DynamicsMode<'a> {
    /// DC or AC: evaluating a dynamic operator is an error.
    #[default]
    Disabled,
    /// Operating point: dynamic branches are open. `ddt` records its operand
    /// (the initial charge) and `idt` records a zero integral.
    OperatingPoint,
    /// One backward-Euler transient step, with the operator values committed
    /// at the previous accepted time point.
    Transient {
        /// Step size in seconds.
        time_step: f64,
        /// Previous operator value keyed by the operator's source position.
        previous: &'a BTreeMap<Position, f64>,
    },
}

/// Options for one evaluation: temperature, initial-step flag, and dynamic
/// operator handling.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EvalOptions<'a> {
    /// Device temperature in kelvin (`$temperature`; `$vt = k T / q`).
    pub temperature_k: f64,
    /// Whether `@(initial_step)` blocks run.
    pub initial_step: bool,
    /// Dynamic-operator mode (DC/AC, operating point, or transient step).
    pub dynamics: DynamicsMode<'a>,
}

impl Default for EvalOptions<'_> {
    fn default() -> Self {
        EvalOptions {
            temperature_k: DEFAULT_TEMPERATURE_K,
            initial_step: true,
            dynamics: DynamicsMode::Disabled,
        }
    }
}

impl EvalOptions<'_> {
    /// Thermal voltage `k T / q` at the option temperature (V).
    pub fn thermal_voltage(&self) -> f64 {
        BOLTZMANN_CONSTANT * self.temperature_k / ELECTRON_CHARGE
    }
}

/// Branch currents keyed by `(positive, negative)` terminal index.
type BranchCurrents = BTreeMap<(usize, usize), f64>;
/// Dynamic-operator values keyed by source position.
type Dynamics = BTreeMap<Position, f64>;

/// Branch currents and their voltage derivatives at one bias point.
#[derive(Debug, Clone, PartialEq)]
pub struct Evaluation {
    /// Branch current in amperes, keyed by `(positive, negative)` terminal
    /// indices into [`Module::terminals`].
    pub currents: BranchCurrents,
    /// `jacobian[branch][terminal]` is `dI_branch / dV_terminal` in siemens.
    pub jacobian: BTreeMap<(usize, usize), Vec<f64>>,
    /// Value of every dynamic operator reached during the evaluation, keyed by
    /// its source position: the charge `X` for `ddt`, the integral for `idt`.
    /// Committing this map at an accepted time point is the state for the next
    /// step.
    pub dynamics: Dynamics,
}

impl Module {
    /// Evaluates every contribution at the given terminal voltages and
    /// parameter overrides, returning branch currents.
    ///
    /// `node_voltages` must hold one finite voltage per declared terminal,
    /// keyed by terminal name (ground is not a terminal: `V(a)` is relative to
    /// ground, fixed at 0 V). `parameters` overrides declared parameter
    /// defaults; an unknown name is an error, never ignored. The module is
    /// validated first.
    pub fn evaluate(
        &self,
        node_voltages: &BTreeMap<String, f64>,
        parameters: &BTreeMap<String, f64>,
    ) -> Result<BTreeMap<(usize, usize), f64>, VerilogAError> {
        self.evaluate_with_options(node_voltages, parameters, &EvalOptions::default())
    }

    /// [`Module::evaluate`] under explicit [`EvalOptions`] (temperature,
    /// initial-step flag, and dynamic-operator mode).
    pub fn evaluate_with_options(
        &self,
        node_voltages: &BTreeMap<String, f64>,
        parameters: &BTreeMap<String, f64>,
        options: &EvalOptions<'_>,
    ) -> Result<BTreeMap<(usize, usize), f64>, VerilogAError> {
        self.validate()?;
        let voltages = self.terminal_voltages(node_voltages)?;
        let parameters = self.parameter_values(parameters)?;
        self.evaluate_voltages(&voltages, &parameters, options)
            .map(|(currents, _)| currents)
    }

    /// [`Module::evaluate`] plus the Jacobian `dI/dV` of every branch with
    /// respect to every terminal voltage, by central finite differences (see
    /// [`FD_RELATIVE_STEP`]).
    ///
    /// A contribution that appears or disappears between the two perturbed
    /// points (a branch inside an `if`) is treated as zero on the side where it
    /// is missing, so the derivative is one-sided at such a discontinuity.
    pub fn evaluate_with_jacobian(
        &self,
        node_voltages: &BTreeMap<String, f64>,
        parameters: &BTreeMap<String, f64>,
    ) -> Result<Evaluation, VerilogAError> {
        self.evaluate_with_jacobian_and_options(node_voltages, parameters, &EvalOptions::default())
    }

    /// [`Module::evaluate_with_jacobian`] under explicit [`EvalOptions`].
    ///
    /// The returned [`Evaluation::dynamics`] belongs to the base point; the
    /// perturbed Jacobian evaluations discard theirs.
    pub fn evaluate_with_jacobian_and_options(
        &self,
        node_voltages: &BTreeMap<String, f64>,
        parameters: &BTreeMap<String, f64>,
        options: &EvalOptions<'_>,
    ) -> Result<Evaluation, VerilogAError> {
        self.validate()?;
        let voltages = self.terminal_voltages(node_voltages)?;
        let parameters = self.parameter_values(parameters)?;
        let (currents, dynamics) = self.evaluate_voltages(&voltages, &parameters, options)?;
        let mut jacobian: BTreeMap<(usize, usize), Vec<f64>> = currents
            .keys()
            .map(|branch| (*branch, vec![0.0; self.terminals.len()]))
            .collect();
        for terminal in 0..self.terminals.len() {
            let step = FD_RELATIVE_STEP * voltages[terminal].abs().max(FD_VOLTAGE_SCALE);
            let mut forward = voltages.clone();
            let mut backward = voltages.clone();
            forward[terminal] += step;
            backward[terminal] -= step;
            let name = &self.terminals[terminal];
            let forward_currents = self
                .evaluate_voltages(&forward, &parameters, options)
                .map_err(|error| {
                    error.with_context(&format!(
                        "while evaluating the Jacobian for terminal '{name}'"
                    ))
                })?
                .0;
            let backward_currents = self
                .evaluate_voltages(&backward, &parameters, options)
                .map_err(|error| {
                    error.with_context(&format!(
                        "while evaluating the Jacobian for terminal '{name}'"
                    ))
                })?
                .0;
            for (branch, row) in jacobian.iter_mut() {
                let forward = forward_currents.get(branch).copied().unwrap_or(0.0);
                let backward = backward_currents.get(branch).copied().unwrap_or(0.0);
                let derivative = (forward - backward) / (2.0 * step);
                if !derivative.is_finite() {
                    return Err(VerilogAError::without_position(format!(
                        "non-finite Jacobian entry for branch {branch:?} with respect to terminal '{name}'"
                    )));
                }
                row[terminal] = derivative;
            }
        }
        Ok(Evaluation {
            currents,
            jacobian,
            dynamics,
        })
    }

    fn terminal_voltages(
        &self,
        node_voltages: &BTreeMap<String, f64>,
    ) -> Result<Vec<f64>, VerilogAError> {
        let mut voltages = Vec::with_capacity(self.terminals.len());
        for terminal in &self.terminals {
            match node_voltages.get(terminal) {
                Some(value) if value.is_finite() => voltages.push(*value),
                Some(value) => {
                    return Err(VerilogAError::without_position(format!(
                        "voltage of terminal '{terminal}' is not finite ({value})"
                    )));
                }
                None => {
                    return Err(VerilogAError::without_position(format!(
                        "no voltage supplied for terminal '{terminal}'"
                    )));
                }
            }
        }
        Ok(voltages)
    }

    fn parameter_values(
        &self,
        overrides: &BTreeMap<String, f64>,
    ) -> Result<BTreeMap<String, f64>, VerilogAError> {
        let mut values: BTreeMap<String, f64> = self
            .parameters
            .iter()
            .map(|parameter| (parameter.name.clone(), parameter.default))
            .collect();
        for (name, value) in overrides {
            if !values.contains_key(name) {
                return Err(VerilogAError::without_position(format!(
                    "unknown parameter '{name}' for module '{}'",
                    self.name
                )));
            }
            if !value.is_finite() {
                return Err(VerilogAError::without_position(format!(
                    "parameter '{name}' is not finite ({value})"
                )));
            }
            values.insert(name.clone(), *value);
        }
        for parameter in &self.parameters {
            if let Some((low, high)) = parameter.range {
                let value = values[&parameter.name];
                if value < low || value > high {
                    return Err(VerilogAError::without_position(format!(
                        "parameter '{}' = {value} is outside its declared range [{low}:{high}]",
                        parameter.name
                    )));
                }
            }
        }
        Ok(values)
    }

    fn evaluate_voltages(
        &self,
        voltages: &[f64],
        parameters: &BTreeMap<String, f64>,
        options: &EvalOptions<'_>,
    ) -> Result<(BranchCurrents, Dynamics), VerilogAError> {
        let mut evaluator = Evaluator {
            module: self,
            voltages,
            parameters,
            temperature_k: options.temperature_k,
            initial_step: options.initial_step,
            dynamics_mode: options.dynamics,
            locals: BTreeMap::new(),
            currents: BTreeMap::new(),
            dynamics: BTreeMap::new(),
        };
        evaluator.statement(&self.analog)?;
        Ok((evaluator.currents, evaluator.dynamics))
    }
}

struct Evaluator<'a> {
    module: &'a Module,
    voltages: &'a [f64],
    parameters: &'a BTreeMap<String, f64>,
    temperature_k: f64,
    initial_step: bool,
    dynamics_mode: DynamicsMode<'a>,
    locals: BTreeMap<String, f64>,
    currents: BTreeMap<(usize, usize), f64>,
    dynamics: BTreeMap<Position, f64>,
}

fn boolean(value: bool) -> f64 {
    if value { 1.0 } else { 0.0 }
}

impl Evaluator<'_> {
    fn terminal(&self, name: &str, position: Position) -> Result<usize, VerilogAError> {
        self.module
            .terminal_index(name)
            .ok_or_else(|| VerilogAError::new(format!("unknown terminal '{name}'"), position))
    }

    fn statement(&mut self, statement: &Statement) -> Result<(), VerilogAError> {
        match &statement.kind {
            StatementKind::Block(statements) => {
                for statement in statements {
                    self.statement(statement)?;
                }
            }
            StatementKind::RealDeclaration { name, initializer } => {
                let value = match initializer {
                    Some(initializer) => self.expression(initializer)?,
                    None => 0.0,
                };
                self.locals.insert(name.clone(), value);
            }
            StatementKind::Assignment { name, value } => {
                let value = self.expression(value)?;
                if !self.locals.contains_key(name) {
                    return Err(VerilogAError::new(
                        format!("assignment to undeclared local variable '{name}'"),
                        statement.position,
                    ));
                }
                self.locals.insert(name.clone(), value);
            }
            StatementKind::Conditional {
                condition,
                then_branch,
                else_branch,
            } => {
                if self.expression(condition)? != 0.0 {
                    self.statement(then_branch)?;
                } else if let Some(else_branch) = else_branch {
                    self.statement(else_branch)?;
                }
            }
            StatementKind::Contribution {
                positive,
                negative,
                value,
            } => {
                let a = self.terminal(positive, statement.position)?;
                let b = self.terminal(negative, statement.position)?;
                let current = self.expression(value)?;
                if self.currents.insert((a, b), current).is_some() {
                    return Err(VerilogAError::new(
                        format!("branch ({positive},{negative}) is contributed more than once"),
                        statement.position,
                    ));
                }
            }
            StatementKind::InitialStep(body) => {
                if self.initial_step {
                    self.statement(body)?;
                }
            }
            StatementKind::Empty => {}
        }
        Ok(())
    }

    fn expression(&mut self, expression: &Expression) -> Result<f64, VerilogAError> {
        let value = match &expression.kind {
            ExpressionKind::Number(value) => *value,
            ExpressionKind::Variable(name) => {
                match self.locals.get(name).or_else(|| self.parameters.get(name)) {
                    Some(value) => *value,
                    None => {
                        return Err(VerilogAError::new(
                            format!("unknown identifier '{name}'"),
                            expression.position,
                        ));
                    }
                }
            }
            ExpressionKind::Voltage { positive, negative } => {
                let index = self.terminal(positive, expression.position)?;
                let mut value = self.voltages[index];
                if let Some(negative) = negative {
                    let index = self.terminal(negative, expression.position)?;
                    value -= self.voltages[index];
                }
                value
            }
            ExpressionKind::Unary { operator, operand } => {
                let value = self.expression(operand)?;
                match operator {
                    UnaryOperator::Negate => -value,
                    UnaryOperator::Identity => value,
                    UnaryOperator::Not => boolean(value == 0.0),
                }
            }
            ExpressionKind::Binary {
                operator,
                left,
                right,
            } => {
                let left = self.expression(left)?;
                match operator {
                    BinaryOperator::And if left == 0.0 => return Ok(0.0),
                    BinaryOperator::Or if left != 0.0 => return Ok(1.0),
                    _ => {}
                }
                let right = self.expression(right)?;
                match operator {
                    BinaryOperator::Add => left + right,
                    BinaryOperator::Subtract => left - right,
                    BinaryOperator::Multiply => left * right,
                    BinaryOperator::Divide => {
                        if right == 0.0 {
                            return Err(VerilogAError::new(
                                "division by zero",
                                expression.position,
                            ));
                        }
                        left / right
                    }
                    BinaryOperator::Less => boolean(left < right),
                    BinaryOperator::LessEqual => boolean(left <= right),
                    BinaryOperator::Greater => boolean(left > right),
                    BinaryOperator::GreaterEqual => boolean(left >= right),
                    BinaryOperator::Equal => boolean(left == right),
                    BinaryOperator::NotEqual => boolean(left != right),
                    BinaryOperator::And => boolean(right != 0.0),
                    BinaryOperator::Or => boolean(right != 0.0),
                }
            }
            ExpressionKind::Call {
                function,
                arguments,
            } => {
                let mut values = Vec::with_capacity(arguments.len());
                for argument in arguments {
                    values.push(self.expression(argument)?);
                }
                match function {
                    Function::Exp => values[0].exp(),
                    Function::Ln => values[0].ln(),
                    Function::Sqrt => values[0].sqrt(),
                    Function::Sin => values[0].sin(),
                    Function::Cos => values[0].cos(),
                    Function::Tanh => values[0].tanh(),
                    Function::Pow => values[0].powf(values[1]),
                    Function::Min => values[0].min(values[1]),
                    Function::Max => values[0].max(values[1]),
                    Function::Abs => values[0].abs(),
                }
            }
            ExpressionKind::Ddt(operand) => {
                let value = self.expression(operand)?;
                match self.dynamics_mode {
                    DynamicsMode::Disabled => {
                        return Err(VerilogAError::new(
                            "ddt(...) requires a transient analysis; it has no meaning in DC or AC",
                            expression.position,
                        ));
                    }
                    DynamicsMode::OperatingPoint => {
                        // Open branch: the operand is the initial charge.
                        self.dynamics.insert(expression.position, value);
                        0.0
                    }
                    DynamicsMode::Transient {
                        time_step,
                        previous,
                    } => {
                        if !(time_step.is_finite() && time_step > 0.0) {
                            return Err(VerilogAError::new(
                                format!(
                                    "ddt(...) needs a positive finite time step, got {time_step}"
                                ),
                                expression.position,
                            ));
                        }
                        let previous = previous.get(&expression.position).copied().unwrap_or(0.0);
                        self.dynamics.insert(expression.position, value);
                        (value - previous) / time_step
                    }
                }
            }
            ExpressionKind::Idt(operand) => match self.dynamics_mode {
                DynamicsMode::Disabled => {
                    return Err(VerilogAError::new(
                        "idt(...) requires a transient analysis; it has no meaning in DC or AC",
                        expression.position,
                    ));
                }
                DynamicsMode::OperatingPoint => {
                    // Open branch with a zero initial integral; the argument is
                    // not evaluated at the operating point.
                    self.dynamics.insert(expression.position, 0.0);
                    0.0
                }
                DynamicsMode::Transient {
                    time_step,
                    previous,
                } => {
                    if !(time_step.is_finite() && time_step > 0.0) {
                        return Err(VerilogAError::new(
                            format!("idt(...) needs a positive finite time step, got {time_step}"),
                            expression.position,
                        ));
                    }
                    let value = self.expression(operand)?;
                    let previous = previous.get(&expression.position).copied().unwrap_or(0.0);
                    let integral = previous + time_step * value;
                    self.dynamics.insert(expression.position, integral);
                    integral
                }
            },
            ExpressionKind::Temperature => self.temperature_k,
            ExpressionKind::ThermalVoltage => {
                BOLTZMANN_CONSTANT * self.temperature_k / ELECTRON_CHARGE
            }
        };
        if value.is_finite() {
            Ok(value)
        } else {
            Err(VerilogAError::new(
                format!(
                    "expression produced a non-finite value ({value}); check for overflow or a domain error in exp/ln/sqrt/pow"
                ),
                expression.position,
            ))
        }
    }
}

// ---------------------------------------------------------------------------
// Canonical source printing (parse round trips)
// ---------------------------------------------------------------------------

impl Module {
    /// Canonical source text of the module.
    ///
    /// Reparsing the result yields the same canonical text again (the printer
    /// is a fixed point): `if` branches and the analog block are always
    /// printed as `begin ... end` blocks and every expression is fully
    /// parenthesized, so precedence never needs to be reconstructed.
    pub fn to_source(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("module {}(", self.name));
        out.push_str(&self.terminals.join(", "));
        out.push_str(");\n");
        for parameter in &self.parameters {
            out.push_str(&format!(
                "  parameter real {} = {}",
                parameter.name,
                format_number(parameter.default)
            ));
            if let Some((low, high)) = parameter.range {
                out.push_str(&format!(
                    " from [{}:{}]",
                    format_number(low),
                    format_number(high)
                ));
            }
            out.push_str(";\n");
        }
        out.push_str("  analog begin\n");
        write_block_body(&self.analog, 2, &mut out);
        out.push_str("  end\nendmodule\n");
        out
    }
}

fn format_number(value: f64) -> String {
    format!("{value:?}")
}

fn write_block_body(statement: &Statement, indent: usize, out: &mut String) {
    match &statement.kind {
        StatementKind::Block(statements) => {
            for statement in statements {
                write_statement(statement, indent, out);
            }
        }
        _ => write_statement(statement, indent, out),
    }
}

fn write_statement(statement: &Statement, indent: usize, out: &mut String) {
    let pad = "  ".repeat(indent);
    match &statement.kind {
        StatementKind::Block(statements) => {
            out.push_str(&format!("{pad}begin\n"));
            for statement in statements {
                write_statement(statement, indent + 1, out);
            }
            out.push_str(&format!("{pad}end\n"));
        }
        StatementKind::RealDeclaration { name, initializer } => {
            out.push_str(&format!("{pad}real {name}"));
            if let Some(initializer) = initializer {
                out.push_str(" = ");
                write_expression(initializer, out);
            }
            out.push_str(";\n");
        }
        StatementKind::Assignment { name, value } => {
            out.push_str(&format!("{pad}{name} = "));
            write_expression(value, out);
            out.push_str(";\n");
        }
        StatementKind::Conditional {
            condition,
            then_branch,
            else_branch,
        } => {
            out.push_str(&format!("{pad}if ("));
            write_expression(condition, out);
            out.push_str(") begin\n");
            write_block_body(then_branch, indent + 1, out);
            out.push_str(&format!("{pad}end"));
            if let Some(else_branch) = else_branch {
                out.push_str(" else begin\n");
                write_block_body(else_branch, indent + 1, out);
                out.push_str(&format!("{pad}end"));
            }
            out.push('\n');
        }
        StatementKind::Contribution {
            positive,
            negative,
            value,
        } => {
            out.push_str(&format!("{pad}I({positive},{negative}) <+ "));
            write_expression(value, out);
            out.push_str(";\n");
        }
        StatementKind::InitialStep(body) => {
            out.push_str(&format!("{pad}@(initial_step) begin\n"));
            write_block_body(body, indent + 1, out);
            out.push_str(&format!("{pad}end\n"));
        }
        StatementKind::Empty => out.push_str(&format!("{pad};\n")),
    }
}

fn write_expression(expression: &Expression, out: &mut String) {
    match &expression.kind {
        ExpressionKind::Number(value) => out.push_str(&format_number(*value)),
        ExpressionKind::Variable(name) => out.push_str(name),
        ExpressionKind::Voltage { positive, negative } => {
            out.push_str("V(");
            out.push_str(positive);
            if let Some(negative) = negative {
                out.push(',');
                out.push_str(negative);
            }
            out.push(')');
        }
        ExpressionKind::Unary { operator, operand } => {
            out.push('(');
            out.push_str(operator.symbol());
            write_expression(operand, out);
            out.push(')');
        }
        ExpressionKind::Binary {
            operator,
            left,
            right,
        } => {
            out.push('(');
            write_expression(left, out);
            out.push(' ');
            out.push_str(operator.symbol());
            out.push(' ');
            write_expression(right, out);
            out.push(')');
        }
        ExpressionKind::Call {
            function,
            arguments,
        } => {
            out.push_str(function.name());
            out.push('(');
            for (index, argument) in arguments.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                write_expression(argument, out);
            }
            out.push(')');
        }
        ExpressionKind::Ddt(operand) => {
            out.push_str("ddt(");
            write_expression(operand, out);
            out.push(')');
        }
        ExpressionKind::Idt(operand) => {
            out.push_str("idt(");
            write_expression(operand, out);
            out.push(')');
        }
        ExpressionKind::Temperature => out.push_str("$temperature"),
        ExpressionKind::ThermalVoltage => out.push_str("$vt"),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(source: &str) -> Module {
        parse_module(source).unwrap_or_else(|error| panic!("parse failed: {error}"))
    }

    fn validate_error(source: &str) -> VerilogAError {
        let module = parse(source);
        module
            .validate()
            .expect_err("expected the module to be rejected")
    }

    const RESISTOR: &str = "\
module resistor(p, n);
  parameter real r = 1k;
  analog begin
    I(p, n) <+ V(p, n) / r;
  end
endmodule
";

    #[test]
    fn parses_a_resistor_module() {
        let module = parse(RESISTOR);
        assert_eq!(module.name, "resistor");
        assert_eq!(module.terminals, vec!["p", "n"]);
        assert_eq!(module.parameters.len(), 1);
        assert_eq!(module.parameters[0].name, "r");
        assert_eq!(module.parameters[0].default, 1000.0);
        module.validate().unwrap();
    }

    #[test]
    fn numeric_literals_use_spice_suffixes() {
        let source = "\
module m(a, b);
  parameter real a1 = 1k;
  parameter real a2 = 2.5u;
  parameter real a3 = 1meg;
  parameter real a4 = 1e-3;
  parameter real a5 = -3m;
  parameter real a6 = 10;
  analog I(a, b) <+ 1n;
endmodule
";
        let module = parse(source);
        let defaults: Vec<f64> = module.parameters.iter().map(|p| p.default).collect();
        let expected = [1e3, 2.5e-6, 1e6, 1e-3, -3e-3, 10.0];
        for (actual, expected) in defaults.iter().zip(expected) {
            assert!(
                (actual - expected).abs() <= expected.abs() * 1e-12,
                "expected {expected}, got {actual}"
            );
        }
    }

    #[test]
    fn canonical_source_round_trips() {
        let source = "\
module rich(p, n);
  parameter real r = 1k;
  parameter real gain = 2.5u;
  analog begin
    real v;
    real i = 0;
    v = V(p,n);
    if (v > 0 && !(v == 0)) begin
      i = exp(v / 0.025852) - 1;
    end else begin
      i = max(min(v, 1), -1) + pow(abs(v), 2) + tanh(v) + sin(v) + cos(v);
    end
    I(p,n) <+ i * r + gain;
  end
endmodule
";
        let first = parse(source);
        let canonical = first.to_source();
        let second = parse(&canonical);
        assert_eq!(canonical, second.to_source());
        assert_eq!(first, parse(source), "parsing is deterministic");
    }

    #[test]
    fn errors_carry_line_and_column() {
        let source = "module m(a, b);\n  analog begin\n    I(a,b) <+ 1 +;\n  end\nendmodule\n";
        let error = parse_module(source).expect_err("expected a parse error");
        assert_eq!(error.position(), Some(Position::new(3, 18)));
        assert!(error.message().contains("expected an expression"));
        assert!(error.to_string().starts_with("line 3, column 18:"));
    }

    #[test]
    fn rejects_unsupported_constructs_explicitly() {
        let cases: &[(&str, &str)] = &[
            (
                "module m(a,b); analog begin for (i = 0; i < 1; i = i + 1) ; end endmodule",
                "loops",
            ),
            (
                "module m(a,b); analog begin while (1) ; end endmodule",
                "loops",
            ),
            (
                "module m(a,b); analog begin case (V(a,b)) 0: ; endcase end endmodule",
                "case statements",
            ),
            (
                "module m(a,b); analog I(a,b) <+ ddt(V(a,b), V(a,b)); endmodule",
                "expected ')' after the ddt/idt argument",
            ),
            (
                "module m(a,b); analog I(a,b) <+ $random; endmodule",
                "unsupported system function '$random'",
            ),
            (
                "module m(a,b); analog begin @(cross(V(a,b))) I(a,b) <+ 1; end endmodule",
                "only @(initial_step) is supported",
            ),
            (
                "module m(a,b); analog begin real x[3]; end endmodule",
                "arrays",
            ),
            (
                "module m(a,b); analog I(a,b) <+ \"text\"; endmodule",
                "string literals",
            ),
            (
                "module m(a,b); analog V(a,b) <+ 1; endmodule",
                "voltage contributions",
            ),
            (
                "module m(a,b); analog I(a) <+ 1; endmodule",
                "single-terminal contribution",
            ),
            (
                "module m(a,b); analog I(a,b) <+ V(a,b) ? 1 : 2; endmodule",
                "conditional operator",
            ),
            (
                "module m(a,b); analog I(a,b) <+ unknown_function(V(a,b)); endmodule",
                "unknown function",
            ),
            (
                "module m(a,b); analog I(a,b) <+ I(a,b); endmodule",
                "branch-current probes",
            ),
            (
                "module m(a,b); analog I(a,b) <+ 1 % 2; endmodule",
                "the '%' operator",
            ),
            (
                "module m(a,b); analog I(a,b) <+ 2 ** 3; endmodule",
                "power operator",
            ),
            (
                "module m(a,b); analog I(a,b) <+ exp(V(a,b), V(a,b)); endmodule",
                "takes 1 argument",
            ),
        ];
        for (source, expected) in cases {
            let error = parse_module(source).expect_err(source);
            assert!(
                error.message().contains(expected),
                "source {source:?}: expected message containing {expected:?}, got {:?}",
                error.message()
            );
            assert!(
                error.position().is_some(),
                "source {source:?} has no position"
            );
        }
    }

    #[test]
    fn rejects_duplicate_and_colliding_declarations() {
        let error = validate_error("module m(a, a); analog I(a,g) <+ 1; endmodule");
        assert!(error.message().contains("duplicate terminal 'a'"));

        let error = validate_error(
            "module m(a,b); parameter real r = 1; parameter real r = 2; analog I(a,b) <+ r; endmodule",
        );
        assert!(error.message().contains("duplicate parameter 'r'"));

        let error =
            validate_error("module m(a,b); parameter real a = 1; analog I(a,b) <+ 1; endmodule");
        assert!(error.message().contains("collides with a terminal"));

        let error = validate_error(
            "module m(a,b); analog begin real x; real x; I(a,b) <+ x; end endmodule",
        );
        assert!(error.message().contains("declared more than once"));
    }

    #[test]
    fn rejects_undeclared_terminals_and_values() {
        let error = validate_error("module m(a); analog I(a,b) <+ 1; endmodule");
        assert!(error.message().contains("undeclared terminal 'b'"));

        let error = validate_error("module m(a,b); analog I(a,b) <+ V(a,c); endmodule");
        assert!(error.message().contains("undeclared terminal 'c'"));

        let error = validate_error("module m(a,b); analog I(a,b) <+ a; endmodule");
        assert!(error.message().contains("cannot be used as a value"));

        let error = validate_error("module m(a,b); analog I(a,b) <+ q; endmodule");
        assert!(error.message().contains("unknown identifier 'q'"));

        let error = validate_error("module m(a,b); analog begin x = 1; I(a,b) <+ x; end endmodule");
        assert!(error.message().contains("undeclared local variable 'x'"));
    }

    #[test]
    fn rejects_modules_without_a_contribution() {
        let error = validate_error("module m(a); analog begin real x; x = 1; end endmodule");
        assert!(error.message().contains("no contribution"));
    }

    #[test]
    fn rejects_duplicate_branch_contributions() {
        let error =
            validate_error("module m(a,b); analog begin I(a,b) <+ 1; I(b,a) <+ 2; end endmodule");
        assert!(error.message().contains("contributed more than once"));

        let error = validate_error("module m(a); analog I(a,a) <+ 1; endmodule");
        assert!(error.message().contains("connects a terminal to itself"));
    }

    #[test]
    fn evaluates_branch_currents_and_jacobians() {
        let module = parse(RESISTOR);
        let mut node_voltages = BTreeMap::new();
        node_voltages.insert("p".to_string(), 2.0);
        node_voltages.insert("n".to_string(), 0.5);
        let parameters = BTreeMap::new();
        let currents = module.evaluate(&node_voltages, &parameters).unwrap();
        assert_eq!(currents.len(), 1);
        let current = currents[&(0, 1)];
        assert!((current - 1.5e-3).abs() <= 1.5e-3 * 1e-12);

        let evaluation = module
            .evaluate_with_jacobian(&node_voltages, &parameters)
            .unwrap();
        let row = &evaluation.jacobian[&(0, 1)];
        assert_eq!(row.len(), 2);
        assert!((row[0] - 1e-3).abs() <= 1e-3 * 1e-6, "dI/dVp = {}", row[0]);
        assert!((row[1] + 1e-3).abs() <= 1e-3 * 1e-6, "dI/dVn = {}", row[1]);
    }

    #[test]
    fn evaluator_defaults_parameters_and_rejects_unknown_ones() {
        let module = parse(RESISTOR);
        let mut node_voltages = BTreeMap::new();
        node_voltages.insert("p".to_string(), 1.0);
        node_voltages.insert("n".to_string(), 0.0);

        let default = module.evaluate(&node_voltages, &BTreeMap::new()).unwrap()[&(0, 1)];
        assert!((default - 1e-3).abs() <= 1e-12);

        let mut overrides = BTreeMap::new();
        overrides.insert("r".to_string(), 2000.0);
        let overridden = module.evaluate(&node_voltages, &overrides).unwrap()[&(0, 1)];
        assert!((overridden - 5e-4).abs() <= 1e-12);

        let mut unknown = BTreeMap::new();
        unknown.insert("typo".to_string(), 1.0);
        let error = module.evaluate(&node_voltages, &unknown).unwrap_err();
        assert!(error.message().contains("unknown parameter 'typo'"));

        let mut missing = BTreeMap::new();
        missing.insert("p".to_string(), 1.0);
        let error = module.evaluate(&missing, &BTreeMap::new()).unwrap_err();
        assert!(
            error
                .message()
                .contains("no voltage supplied for terminal 'n'")
        );
    }

    #[test]
    fn division_by_zero_and_non_finite_results_are_runtime_errors() {
        let module = parse("module m(p,n); analog I(p,n) <+ V(p,n) / (V(p,n) - V(p,n)); endmodule");
        let mut voltages = BTreeMap::new();
        voltages.insert("p".to_string(), 1.0);
        voltages.insert("n".to_string(), 0.0);
        let error = module.evaluate(&voltages, &BTreeMap::new()).unwrap_err();
        assert!(error.message().contains("division by zero"));

        let module = parse("module m(p,n); analog I(p,n) <+ sqrt(V(p,n)); endmodule");
        let mut negative = BTreeMap::new();
        negative.insert("p".to_string(), -1.0);
        negative.insert("n".to_string(), 0.0);
        let error = module.evaluate(&negative, &BTreeMap::new()).unwrap_err();
        assert!(error.message().contains("non-finite value"));

        let module = parse("module m(p,n); analog I(p,n) <+ ln(V(p,n)); endmodule");
        let mut zero = BTreeMap::new();
        zero.insert("p".to_string(), 0.0);
        zero.insert("n".to_string(), 0.0);
        let error = module.evaluate(&zero, &BTreeMap::new()).unwrap_err();
        assert!(error.message().contains("non-finite value"));
    }

    #[test]
    fn conditionals_and_short_circuiting_work() {
        let module = parse(
            "module m(p,n); parameter real r = 1k; analog begin real i; if (V(p,n) > 0) i = V(p,n)/r; else i = -V(p,n)/r; I(p,n) <+ i; end endmodule",
        );
        let mut voltages = BTreeMap::new();
        voltages.insert("p".to_string(), 1.0);
        voltages.insert("n".to_string(), 0.0);
        assert!(
            (module.evaluate(&voltages, &BTreeMap::new()).unwrap()[&(0, 1)] - 1e-3).abs() < 1e-12
        );
        voltages.insert("p".to_string(), -2.0);
        assert!(
            (module.evaluate(&voltages, &BTreeMap::new()).unwrap()[&(0, 1)] - 2e-3).abs() < 1e-12
        );

        // && short-circuits, so the division is never evaluated at 0 V.
        let module = parse(
            "module m(p,n); analog begin real i; if (V(p,n) != 0 && 1 / V(p,n) > 1) i = 1; else i = 0; I(p,n) <+ i; end endmodule",
        );
        let mut zero = BTreeMap::new();
        zero.insert("p".to_string(), 0.0);
        zero.insert("n".to_string(), 0.0);
        assert_eq!(
            module.evaluate(&zero, &BTreeMap::new()).unwrap()[&(0, 1)],
            0.0
        );
    }

    #[test]
    fn jacobian_of_a_diode_matches_the_analytic_conductance() {
        let module = parse(
            "module d(a,c); parameter real is = 1e-14; parameter real vt = 0.025852; analog I(a,c) <+ is * (exp(V(a,c)/vt) - 1); endmodule",
        );
        let voltage = 0.6;
        let mut voltages = BTreeMap::new();
        voltages.insert("a".to_string(), voltage);
        voltages.insert("c".to_string(), 0.0);
        let evaluation = module
            .evaluate_with_jacobian(&voltages, &BTreeMap::new())
            .unwrap();
        let analytic = 1e-14 / 0.025852 * (voltage / 0.025852).exp();
        let row = &evaluation.jacobian[&(0, 1)];
        assert!(
            (row[0] - analytic).abs() <= analytic * 1e-6,
            "finite-difference {} vs analytic {}",
            row[0],
            analytic
        );
        assert!((row[1] + analytic).abs() <= analytic * 1e-6);
    }

    #[test]
    fn evaluation_is_deterministic() {
        let module = parse(RESISTOR);
        let mut voltages = BTreeMap::new();
        voltages.insert("p".to_string(), 3.3);
        voltages.insert("n".to_string(), 1.1);
        let first = module
            .evaluate_with_jacobian(&voltages, &BTreeMap::new())
            .unwrap();
        let second = module
            .evaluate_with_jacobian(&voltages, &BTreeMap::new())
            .unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn parses_dynamics_temperature_and_initial_step() {
        let module = parse(
            "\
module m(p, n);
  parameter real c = 1n from [1p:1u];
  analog begin
    real q;
    @(initial_step) q = 0;
    I(p,n) <+ ddt(c * V(p,n)) + idt(V(p,n)) + $temperature + $vt;
  end
endmodule
",
        );
        module.validate().unwrap();
        assert_eq!(module.parameters[0].range, Some((1e-12, 1e-6)));
        let canonical = module.to_source();
        assert_eq!(canonical, parse(&canonical).to_source());
    }

    #[test]
    fn parameter_ranges_are_validated() {
        let module = parse(
            "module m(a,b); parameter real r = 1k from [100:10k]; analog I(a,b) <+ r; endmodule",
        );
        module.validate().unwrap();

        let error = validate_error(
            "module m(a,b); parameter real r = 1k from [2k:5k]; analog I(a,b) <+ r; endmodule",
        );
        assert!(
            error.message().contains("parameter 'r'"),
            "{}",
            error.message()
        );
        assert!(
            error.message().contains("outside its declared range"),
            "{}",
            error.message()
        );

        let error = validate_error(
            "module m(a,b); parameter real r = 1 from [5:2]; analog I(a,b) <+ r; endmodule",
        );
        assert!(
            error.message().contains("invalid range"),
            "{}",
            error.message()
        );

        // An override is checked against the range and names the parameter.
        let module = parse(
            "module m(a,b); parameter real r = 1k from [100:2k]; analog I(a,b) <+ r; endmodule",
        );
        let mut voltages = BTreeMap::new();
        voltages.insert("a".to_string(), 0.0);
        voltages.insert("b".to_string(), 0.0);
        let mut parameters = BTreeMap::new();
        parameters.insert("r".to_string(), 3e3);
        let error = module.evaluate(&voltages, &parameters).unwrap_err();
        assert!(
            error.message().contains("parameter 'r' = 3000"),
            "{}",
            error.message()
        );
        assert!(
            error.message().contains("[100:2000]"),
            "{}",
            error.message()
        );
    }

    #[test]
    fn temperature_and_vt_are_the_documented_constants() {
        let module = parse("module m(p,n); analog I(p,n) <+ $temperature + $vt; endmodule");
        let mut voltages = BTreeMap::new();
        voltages.insert("p".to_string(), 0.0);
        voltages.insert("n".to_string(), 0.0);
        let current = module.evaluate(&voltages, &BTreeMap::new()).unwrap()[&(0, 1)];
        let expected =
            NOMINAL_TEMPERATURE_K + BOLTZMANN_CONSTANT * NOMINAL_TEMPERATURE_K / ELECTRON_CHARGE;
        assert!(
            (current - expected).abs() <= expected * 1e-12,
            "$temperature + $vt = {current}, expected {expected}"
        );

        let options = EvalOptions {
            temperature_k: 350.0,
            ..EvalOptions::default()
        };
        let hot = module
            .evaluate_with_options(&voltages, &BTreeMap::new(), &options)
            .unwrap()[&(0, 1)];
        let expected_hot = 350.0 + BOLTZMANN_CONSTANT * 350.0 / ELECTRON_CHARGE;
        assert!(
            (hot - expected_hot).abs() <= expected_hot * 1e-12,
            "hot $temperature + $vt = {hot}, expected {expected_hot}"
        );
    }

    #[test]
    fn initial_step_body_runs_only_at_the_initial_step() {
        let module = parse(
            "\
module m(p,n);
  analog begin
    real x = 2.0;
    @(initial_step) x = 5.0;
    I(p,n) <+ x * V(p,n);
  end
endmodule
",
        );
        let mut voltages = BTreeMap::new();
        voltages.insert("p".to_string(), 1.0);
        voltages.insert("n".to_string(), 0.0);
        let initial = module.evaluate(&voltages, &BTreeMap::new()).unwrap()[&(0, 1)];
        assert!((initial - 5.0).abs() <= 1e-12, "initial step: {initial}");
        let options = EvalOptions {
            initial_step: false,
            ..EvalOptions::default()
        };
        let later = module
            .evaluate_with_options(&voltages, &BTreeMap::new(), &options)
            .unwrap()[&(0, 1)];
        assert!((later - 2.0).abs() <= 1e-12, "later step: {later}");
    }

    #[test]
    fn ddt_and_idt_error_without_a_transient_context() {
        for operator in ["ddt", "idt"] {
            let module = parse(&format!(
                "module m(p,n); analog I(p,n) <+ {operator}(V(p,n)); endmodule"
            ));
            let mut voltages = BTreeMap::new();
            voltages.insert("p".to_string(), 1.0);
            voltages.insert("n".to_string(), 0.0);
            let error = module.evaluate(&voltages, &BTreeMap::new()).unwrap_err();
            assert!(error.message().contains(operator), "{}", error.message());
            assert!(error.message().contains("transient"), "{}", error.message());
            assert!(error.message().contains("DC or AC"), "{}", error.message());
        }
    }

    #[test]
    fn ddt_and_idt_use_backward_euler_companions() {
        let mut voltages = BTreeMap::new();
        voltages.insert("p".to_string(), 2.0);
        voltages.insert("n".to_string(), 0.0);
        let empty = BTreeMap::new();

        // ddt: I = (X(V) - X_prev) / h and dI/dV = (dX/dV) / h.
        let capacitor = parse(
            "module m(p,n); parameter real c = 1n; analog I(p,n) <+ ddt(c * V(p,n)); endmodule",
        );
        let first = EvalOptions {
            dynamics: DynamicsMode::Transient {
                time_step: 1e-6,
                previous: &empty,
            },
            ..EvalOptions::default()
        };
        let evaluation = capacitor
            .evaluate_with_jacobian_and_options(&voltages, &BTreeMap::new(), &first)
            .unwrap();
        let current = evaluation.currents[&(0, 1)];
        assert!(
            (current - 2e-3).abs() <= 2e-3 * 1e-12,
            "ddt current {current}"
        );
        let conductance = evaluation.jacobian[&(0, 1)][0];
        assert!(
            (conductance - 1e-3).abs() <= 1e-3 * 1e-5,
            "ddt conductance {conductance}"
        );
        let committed = evaluation.dynamics.clone();
        assert_eq!(committed.len(), 1);
        let charge = *committed.values().next().unwrap();
        assert!((charge - 2e-9).abs() <= 2e-9 * 1e-12, "ddt charge {charge}");

        // The same voltage on the next step carries no current.
        let second = EvalOptions {
            dynamics: DynamicsMode::Transient {
                time_step: 1e-6,
                previous: &committed,
            },
            ..EvalOptions::default()
        };
        let next = capacitor
            .evaluate_with_options(&voltages, &BTreeMap::new(), &second)
            .unwrap()[&(0, 1)];
        assert!(next.abs() <= 1e-18, "ddt steady current {next}");

        // idt: I = I_prev + h X(V): a constant 2 V input ramps by 2 uA per
        // microsecond.
        let integrator = parse("module m(p,n); analog I(p,n) <+ idt(V(p,n)); endmodule");
        let first = EvalOptions {
            dynamics: DynamicsMode::Transient {
                time_step: 1e-6,
                previous: &empty,
            },
            ..EvalOptions::default()
        };
        let evaluation = integrator
            .evaluate_with_jacobian_and_options(&voltages, &BTreeMap::new(), &first)
            .unwrap();
        assert!((evaluation.currents[&(0, 1)] - 2e-6).abs() <= 2e-6 * 1e-12);
        let committed = evaluation.dynamics.clone();
        let second = EvalOptions {
            dynamics: DynamicsMode::Transient {
                time_step: 1e-6,
                previous: &committed,
            },
            ..EvalOptions::default()
        };
        let next = integrator
            .evaluate_with_options(&voltages, &BTreeMap::new(), &second)
            .unwrap()[&(0, 1)];
        assert!(
            (next - 4e-6).abs() <= 4e-6 * 1e-12,
            "idt second step {next}"
        );
    }
}
