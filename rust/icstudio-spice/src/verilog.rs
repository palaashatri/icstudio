//! Bounded gate-level Verilog front end: lexer, recursive-descent parser, and
//! lowering onto [`DigitalCircuit`] gates and DFFs.
//!
//! # Supported subset
//!
//! ```text
//! module NAME(input a, output y);        // ANSI header, 1-bit ports
//! module NAME(a, y);                    // or a plain port list ...
//!   input a; output y;                  // ... with declarations in the body
//!   wire w; reg r;
//!   assign w = ~a & y;
//!   always @(posedge clk) r <= w;
//!   always @(negedge clk) begin ... end
//!   always @(*) begin if (a) r = 1'b1; else r = 0; end
//! endmodule
//! ```
//!
//! Every declaration is 1-bit. Expressions are identifiers, `~`/`!`, bitwise
//! `& | ^`, logical `&& ||`, parentheses, and the literals `1'b0`, `1'b1`,
//! `0`, and `1`. Clocked blocks must use nonblocking assignments (`<=`) and
//! combinational blocks blocking assignments (`=`); `if`/`else` nests and
//! `begin`/`end` blocks are supported. A combinational block that would infer
//! a latch is rejected.
//!
//! # Lowering
//!
//! Each expression becomes a tree of `and`/`or`/`xor`/`not` gates driving
//! fresh nets; `if`/`else` becomes a mux (`and`/`or`/`not`) and each clocked
//! target becomes a [`Dff`]. `negedge` is lowered by inverting the clock with a
//! `not` gate, because the simulator's DFF samples a rising edge. Constants
//! are folded; a surviving literal is derived from the first module input
//! (`a ^ a` is 0, `~0` is 1), so it needs at least one input net, and that
//! input must be driven for the constant to be known.
//!
//! # Deliberately unsupported
//!
//! Multi-bit vectors and part selects, memories, submodule/gate-primitive
//! instantiation, `for`/`while`/`repeat`/`forever`, `generate`, `case`,
//! tasks/functions, `initial` blocks, parameters, initial values, delays,
//! concatenation, ternary `?:`, arithmetic and comparison operators, `x`/`z`
//! literals, and tri-state nets are rejected with an error naming the
//! construct. Every error carries a 1-based line and column.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::digital::{Dff, DigitalCircuit, Gate, GateKind, Logic};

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
// Lexer
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum TokenKind {
    Ident(String),
    Literal(Logic),
    Number(String),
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
    EndOfInput,
}

impl TokenKind {
    fn describe(&self) -> String {
        match self {
            TokenKind::Ident(name) => format!("identifier '{name}'"),
            TokenKind::Literal(value) => format!("literal '{value}'"),
            TokenKind::Number(text) => format!("number '{text}'"),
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

    /// Lexes a decimal or 1-bit binary literal.
    fn number(&mut self, start: Position) -> Result<TokenKind, VerilogError> {
        let mut digits = String::new();
        while let Some(digit) = self.peek().filter(char::is_ascii_digit) {
            digits.push(digit);
            self.advance();
        }
        if self.peek() == Some('\'') {
            self.advance();
            let Some(base) = self.advance() else {
                return Err(VerilogError::new("unterminated literal", start));
            };
            if base != 'b' && base != 'B' {
                return Err(VerilogError::new(
                    "only 1-bit binary literals (1'b0, 1'b1) are supported",
                    start,
                ));
            }
            let mut value = String::new();
            while let Some(character) = self.peek() {
                if character.is_ascii_alphanumeric() || character == '_' {
                    value.push(character);
                    self.advance();
                } else {
                    break;
                }
            }
            if digits != "1" {
                return Ok(TokenKind::Number(format!("{digits}'{base}{value}")));
            }
            return match value.as_str() {
                "0" => Ok(TokenKind::Literal(Logic::Zero)),
                "1" => Ok(TokenKind::Literal(Logic::One)),
                _ => Ok(TokenKind::Number(format!("{digits}'{base}{value}"))),
            };
        }
        match digits.as_str() {
            "0" => Ok(TokenKind::Literal(Logic::Zero)),
            "1" => Ok(TokenKind::Literal(Logic::One)),
            _ => Ok(TokenKind::Number(digits)),
        }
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
    position: Position,
}

#[derive(Debug, Clone)]
struct Assign {
    target: String,
    expression: Expr,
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
        name: String,
        nonblocking: bool,
        expression: Expr,
        position: Position,
    },
    If {
        condition: Expr,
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
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Parser {
        Parser { tokens, index: 0 }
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

    fn reject_range(&mut self, what: &str) -> Result<(), VerilogError> {
        if self.check(&TokenKind::LeftBracket) {
            return Err(self.error(format!(
                "multi-bit vectors are not supported ({what} ranges '[..]' are outside the bounded subset)"
            )));
        }
        Ok(())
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
            let mut inherited: Option<(Direction, Option<NetKind>)> = None;
            loop {
                let port_position = self.position();
                let explicit_direction = self.direction_keyword();
                let explicit_kind = self.net_kind_keyword();
                let (direction, kind) = if let Some(direction) = explicit_direction {
                    let entry = (direction, explicit_kind);
                    inherited = Some(entry);
                    (Some(entry.0), entry.1)
                } else if explicit_kind.is_some() {
                    match inherited {
                        Some((direction, _)) => {
                            let entry = (direction, explicit_kind);
                            inherited = Some(entry);
                            (Some(entry.0), entry.1)
                        }
                        None => {
                            return Err(VerilogError::new(
                                "'wire'/'reg' in a port list needs a direction ('input'/'output')",
                                port_position,
                            ));
                        }
                    }
                } else if let Some((direction, kind)) = inherited {
                    // A bare name after a directed port keeps that direction.
                    (Some(direction), kind)
                } else {
                    (None, None)
                };
                self.reject_range("a port")?;
                let port = self.identifier("a port name")?;
                self.reject_range("a port")?;
                if direction.is_some() {
                    declarations.push(Declaration {
                        name: port,
                        direction,
                        kind,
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
                let target = self.identifier("an assign target")?;
                if self.check(&TokenKind::LeftBracket) {
                    return Err(self.error("part selects are not supported"));
                }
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
        loop {
            self.reject_range("a net")?;
            let name = self.identifier("a net name")?;
            if self.check(&TokenKind::LeftBracket) {
                return Err(self.error("memories are not supported"));
            }
            declarations.push(Declaration {
                name,
                direction,
                kind,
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
        let name = self.identifier("an assignment target")?;
        if self.check(&TokenKind::LeftBracket) {
            return Err(self.error("part selects are not supported"));
        }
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
            name,
            nonblocking,
            expression,
            position,
        }])
    }

    fn expression(&mut self) -> Result<Expr, VerilogError> {
        let expr = self.logical_or()?;
        let unsupported = match self.peek_kind() {
            TokenKind::Question => Some("the conditional operator '?:'"),
            TokenKind::EqualEqual => Some("equality '=='"),
            TokenKind::NotEqual => Some("inequality '!='"),
            TokenKind::Less => Some("relational '<'"),
            TokenKind::Greater => Some("relational '>'"),
            TokenKind::LessEqual => Some("relational '<='"),
            TokenKind::Plus => Some("arithmetic '+'"),
            TokenKind::Minus => Some("arithmetic '-'"),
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

    fn logical_or(&mut self) -> Result<Expr, VerilogError> {
        let mut expr = self.logical_and()?;
        while self.check(&TokenKind::OrOr) {
            let position = self.position();
            self.advance();
            let right = self.logical_and()?;
            expr = Expr::or(expr, right, position);
        }
        Ok(expr)
    }

    fn logical_and(&mut self) -> Result<Expr, VerilogError> {
        let mut expr = self.bit_or()?;
        while self.check(&TokenKind::AndAnd) {
            let position = self.position();
            self.advance();
            let right = self.bit_or()?;
            expr = Expr::and(expr, right, position);
        }
        Ok(expr)
    }

    fn bit_or(&mut self) -> Result<Expr, VerilogError> {
        let mut expr = self.bit_xor()?;
        while self.check(&TokenKind::Pipe) {
            let position = self.position();
            self.advance();
            let right = self.bit_xor()?;
            expr = Expr::or(expr, right, position);
        }
        Ok(expr)
    }

    fn bit_xor(&mut self) -> Result<Expr, VerilogError> {
        let mut expr = self.bit_and()?;
        while self.check(&TokenKind::Caret) {
            let position = self.position();
            self.advance();
            let right = self.bit_and()?;
            expr = Expr::xor(expr, right, position);
        }
        Ok(expr)
    }

    fn bit_and(&mut self) -> Result<Expr, VerilogError> {
        let mut expr = self.unary()?;
        while self.check(&TokenKind::Ampersand) {
            let position = self.position();
            self.advance();
            let right = self.unary()?;
            expr = Expr::and(expr, right, position);
        }
        Ok(expr)
    }

    fn unary(&mut self) -> Result<Expr, VerilogError> {
        let position = self.position();
        if self.eat(&TokenKind::Tilde) || self.eat(&TokenKind::Bang) {
            let inner = self.unary()?;
            return Ok(Expr::not(inner, position));
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<Expr, VerilogError> {
        let position = self.position();
        match self.peek_kind().clone() {
            TokenKind::Ident(name) => {
                self.advance();
                Ok(Expr::ident(&name, position))
            }
            TokenKind::Literal(value) => {
                self.advance();
                Ok(Expr::new(ExprKind::Literal(value), position))
            }
            TokenKind::Number(text) => Err(VerilogError::new(
                format!("unsupported literal '{text}': only 1-bit 0/1 literals are supported"),
                position,
            )),
            TokenKind::LeftParen => {
                self.advance();
                let expr = self.expression()?;
                self.expect(TokenKind::RightParen, "')'")?;
                Ok(expr)
            }
            TokenKind::LeftBrace => Err(VerilogError::new(
                "concatenation '{...}' is not supported in the bounded Verilog subset",
                position,
            )),
            TokenKind::Minus | TokenKind::Plus => Err(VerilogError::new(
                "unary arithmetic is not supported in the bounded Verilog subset",
                position,
            )),
            _ => Err(self.error(format!(
                "expected an expression, found {}",
                self.describe_current()
            ))),
        }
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

struct Lowerer {
    circuit: DigitalCircuit,
    declared: BTreeMap<String, Position>,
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
                lowerer.circuit.inputs.push(declaration.name.clone());
                lowerer
                    .drivers
                    .insert(declaration.name.clone(), "a module input".to_string());
            }
        }
        let mut seen_outputs = BTreeSet::new();
        for declaration in &ir.declarations {
            if declaration.direction == Some(Direction::Output)
                && seen_outputs.insert(declaration.name.clone())
            {
                lowerer.circuit.outputs.push(declaration.name.clone());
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
            let operand = lowerer.lower_expr(&assign.expression)?;
            lowerer.drive_assign(&assign.target, operand, assign.position)?;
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

    /// Merges every declaration, rejecting conflicting duplicates.
    fn declare(&mut self, ir: &ModuleIr) -> Result<(), VerilogError> {
        for declaration in &ir.declarations {
            let name = &declaration.name;
            self.declared
                .entry(name.clone())
                .or_insert(declaration.position);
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
        name: &str,
        operand: Operand,
        position: Position,
    ) -> Result<(), VerilogError> {
        self.check_target(name, position, TargetKind::Assign)?;
        self.record_driver(
            name,
            format!("an assign at line {}", position.line),
            position,
        )?;
        self.connect(name, operand, position)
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
                let mut env = BTreeMap::new();
                self.exec(&block.statements, &mut env, Mode::Combinational)?;
                for (name, expr) in env {
                    self.check_target(&name, block.position, TargetKind::Always)?;
                    self.record_driver(
                        &name,
                        format!("an always block at line {}", block.position.line),
                        block.position,
                    )?;
                    let operand = self.lower_expr(&expr)?;
                    self.connect(&name, operand, block.position)?;
                }
            }
            AlwaysKind::PosEdge(clock) | AlwaysKind::NegEdge(clock) => {
                let negedge = matches!(block.kind, AlwaysKind::NegEdge(_));
                let clock_net = self.clock_net(clock, negedge, block.position)?;
                let mut env = BTreeMap::new();
                self.exec(&block.statements, &mut env, Mode::Clocked)?;
                for (name, expr) in env {
                    self.check_target(&name, block.position, TargetKind::Always)?;
                    self.record_driver(
                        &name,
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
                        q: name,
                    });
                }
            }
        }
        Ok(())
    }

    /// Symbolically executes one always block, tracking the expression that
    /// currently drives every assigned variable.
    fn exec(
        &mut self,
        statements: &[Stmt],
        env: &mut BTreeMap<String, Expr>,
        mode: Mode,
    ) -> Result<(), VerilogError> {
        for statement in statements {
            match statement {
                Stmt::Assign {
                    name,
                    nonblocking,
                    expression,
                    position,
                } => {
                    self.check_target(name, *position, TargetKind::Always)?;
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
                    let resolved = self.resolve(expression, env, mode == Mode::Combinational);
                    env.insert(name.clone(), resolved);
                }
                Stmt::If {
                    condition,
                    then_branch,
                    else_branch,
                    position,
                } => {
                    let condition = self.resolve(condition, env, mode == Mode::Combinational);
                    let base = env.clone();
                    let mut then_env = base.clone();
                    self.exec(then_branch, &mut then_env, mode)?;
                    let mut else_env = base.clone();
                    if let Some(branch) = else_branch {
                        self.exec(branch, &mut else_env, mode)?;
                    }
                    let keys: BTreeSet<String> =
                        then_env.keys().chain(else_env.keys()).cloned().collect();
                    let mut merged = base.clone();
                    for key in keys {
                        let then_expr = then_env.get(&key).cloned();
                        let else_expr = else_env.get(&key).cloned();
                        if mode == Mode::Combinational
                            && (then_expr.is_none() || else_expr.is_none())
                            && !base.contains_key(&key)
                        {
                            return Err(VerilogError::new(
                                format!(
                                    "combinational always block infers a latch: '{key}' is not assigned on every path"
                                ),
                                *position,
                            ));
                        }
                        let fallback = |key: &str| {
                            base.get(key)
                                .cloned()
                                .unwrap_or_else(|| Expr::ident(key, *position))
                        };
                        let then_expr = then_expr.unwrap_or_else(|| fallback(&key));
                        let else_expr = else_expr.unwrap_or_else(|| fallback(&key));
                        merged.insert(
                            key,
                            mux_expr(condition.clone(), then_expr, else_expr, *position),
                        );
                    }
                    *env = merged;
                }
            }
        }
        Ok(())
    }

    /// Substitutes the current environment into an expression. Only blocking
    /// (combinational) semantics substitute; clocked RHS expressions read the
    /// old state.
    fn resolve(&self, expr: &Expr, env: &BTreeMap<String, Expr>, substitute: bool) -> Expr {
        if !substitute {
            return expr.clone();
        }
        match &expr.kind {
            ExprKind::Ident(name) => env.get(name).cloned().unwrap_or_else(|| expr.clone()),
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
                if !self.declared.contains_key(name) {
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

        let error = failure("module m(input a);\n  wire [1:0]\nendmodule\n");
        assert_eq!(error.position().unwrap().line, 2);
        assert!(error.message().contains("multi-bit vectors"), "{error}");
    }

    #[test]
    fn unsupported_constructs_are_named() {
        let cases = [
            (
                "module m(input a); reg [3:0] x; endmodule",
                "multi-bit vectors",
            ),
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
}
