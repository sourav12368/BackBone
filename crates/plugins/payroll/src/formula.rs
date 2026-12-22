//! The pay-item formula language: numbers, variables, `+ - * /`, comparisons, and the
//! functions `min`, `max`, `round` and `if`. Nothing else parses.
//!
//! Numbers are fixed-point with six decimal places, so `0.1 + 0.2` is exactly `0.3` and
//! the same formula gives the same pay on every machine. Money enters as whole minor
//! units (pence or cents) and `round(x, 0)` brings a result back to whole units. Rounding
//! is half away from zero. A formula that divides by zero or overflows is an error, never
//! a guess.
//!
//! Grammar, lowest precedence first:
//!
//! ```text
//! expr    = sum [ ("<" | "<=" | ">" | ">=" | "==" | "!=") sum ]
//! sum     = term { ("+" | "-") term }
//! term    = unary { ("*" | "/") unary }
//! unary   = "-" unary | primary
//! primary = number | name | func "(" expr { "," expr } ")" | "(" expr ")"
//! ```
//!
//! A comparison gives 1 or 0, and `if(c, a, b)` takes `a` when `c` is not 0.

use std::fmt;

const SCALE: i128 = 1_000_000;
const DECIMALS: usize = 6;
const MAX_LEN: usize = 500;
const MAX_DEPTH: usize = 32;
const MAX_NAME: usize = 40;
const MAX_ABS: i128 = 1_000_000_000_000 * SCALE;

/// A fixed-point number with six decimal places.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Fixed(i128);

impl Fixed {
    pub const ZERO: Self = Self(0);

    /// A whole number, such as an amount in minor units.
    pub fn from_whole(n: i64) -> Self {
        Self(i128::from(n) * SCALE)
    }

    /// The value rounded half away from zero to a whole number, or `None` if it does not
    /// fit in an `i64`.
    pub fn to_whole(self) -> Option<i64> {
        i64::try_from(round_div(self.0, SCALE)).ok()
    }

    fn checked(raw: i128) -> Result<Self, EvalError> {
        if raw.abs() > MAX_ABS {
            Err(EvalError::Overflow)
        } else {
            Ok(Self(raw))
        }
    }
}

impl fmt::Display for Fixed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sign = if self.0 < 0 { "-" } else { "" };
        let abs = self.0.abs();
        let (whole, frac) = (abs / SCALE, abs % SCALE);
        if frac == 0 {
            write!(f, "{sign}{whole}")
        } else {
            let frac = format!("{frac:06}");
            write!(f, "{sign}{whole}.{}", frac.trim_end_matches('0'))
        }
    }
}

/// Divide, rounding half away from zero.
fn round_div(n: i128, d: i128) -> i128 {
    let (q, r) = (n / d, n % d);
    if r.abs() * 2 >= d.abs() {
        q + if (n < 0) == (d < 0) { 1 } else { -1 }
    } else {
        q
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    TooLong,
    TooDeep,
    /// A character the language does not use, with its position.
    Unexpected(usize),
    /// The formula ended too soon or has leftover text.
    Incomplete,
    BadNumber(usize),
    UnknownFunction(String),
    WrongArguments(String),
    NameTooLong,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvalError {
    UnknownVariable(String),
    DivideByZero,
    Overflow,
    /// The places argument of `round` is not a whole number from 0 to 6.
    BadPlaces,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Num(Fixed),
    Name(String),
    Plus,
    Minus,
    Star,
    Slash,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    Open,
    Close,
    Comma,
}

fn tokenize(text: &str) -> Result<Vec<(Token, usize)>, ParseError> {
    if text.len() > MAX_LEN {
        return Err(ParseError::TooLong);
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        let start = i;
        let token = match c {
            ' ' | '\t' => {
                i += 1;
                continue;
            }
            '+' => Token::Plus,
            '-' => Token::Minus,
            '*' => Token::Star,
            '/' => Token::Slash,
            '(' => Token::Open,
            ')' => Token::Close,
            ',' => Token::Comma,
            '<' if next == Some('=') => {
                i += 1;
                Token::Le
            }
            '<' => Token::Lt,
            '>' if next == Some('=') => {
                i += 1;
                Token::Ge
            }
            '>' => Token::Gt,
            '=' if next == Some('=') => {
                i += 1;
                Token::Eq
            }
            '!' if next == Some('=') => {
                i += 1;
                Token::Ne
            }
            '0'..='9' | '.' => {
                let mut j = i;
                while j < chars.len() && (chars[j].is_ascii_digit() || chars[j] == '.') {
                    j += 1;
                }
                let literal: String = chars[i..j].iter().collect();
                i = j - 1;
                Token::Num(number(&literal).ok_or(ParseError::BadNumber(start))?)
            }
            'a'..='z' | '_' => {
                let mut j = i;
                while j < chars.len()
                    && (chars[j].is_ascii_lowercase()
                        || chars[j].is_ascii_digit()
                        || chars[j] == '_')
                {
                    j += 1;
                }
                if j - i > MAX_NAME {
                    return Err(ParseError::NameTooLong);
                }
                let name: String = chars[i..j].iter().collect();
                i = j - 1;
                Token::Name(name)
            }
            _ => return Err(ParseError::Unexpected(start)),
        };
        out.push((token, start));
        i += 1;
    }
    Ok(out)
}

/// `12`, `12.5`, `.5`; at most six decimals, one dot, at least one digit.
fn number(text: &str) -> Option<Fixed> {
    let (whole, frac) = match text.split_once('.') {
        Some((w, f)) => (w, f),
        None => (text, ""),
    };
    if (whole.is_empty() && frac.is_empty())
        || frac.contains('.')
        || frac.len() > DECIMALS
        || whole.len() > 12
    {
        return None;
    }
    let whole: i128 = if whole.is_empty() {
        0
    } else {
        whole.parse().ok()?
    };
    let mut frac_digits = frac.to_owned();
    frac_digits.extend(std::iter::repeat_n('0', DECIMALS - frac.len()));
    let frac: i128 = frac_digits.parse().ok()?;
    Some(Fixed(whole * SCALE + frac))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Node {
    Num(Fixed),
    Var(String),
    Neg(Box<Node>),
    Bin(Op, Box<Node>, Box<Node>),
    Call(Func, Vec<Node>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Func {
    Min,
    Max,
    Round,
    If,
}

struct Parser {
    tokens: Vec<(Token, usize)>,
    at: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.at).map(|t| &t.0)
    }

    fn take(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.at).map(|t| t.0.clone());
        self.at += 1;
        token
    }

    fn expr(&mut self, depth: usize) -> Result<Node, ParseError> {
        if depth > MAX_DEPTH {
            return Err(ParseError::TooDeep);
        }
        let left = self.sum(depth)?;
        let op = match self.peek() {
            Some(Token::Lt) => Op::Lt,
            Some(Token::Le) => Op::Le,
            Some(Token::Gt) => Op::Gt,
            Some(Token::Ge) => Op::Ge,
            Some(Token::Eq) => Op::Eq,
            Some(Token::Ne) => Op::Ne,
            _ => return Ok(left),
        };
        self.at += 1;
        let right = self.sum(depth)?;
        Ok(Node::Bin(op, Box::new(left), Box::new(right)))
    }

    fn sum(&mut self, depth: usize) -> Result<Node, ParseError> {
        let mut left = self.term(depth)?;
        while let Some(op) = match self.peek() {
            Some(Token::Plus) => Some(Op::Add),
            Some(Token::Minus) => Some(Op::Sub),
            _ => None,
        } {
            self.at += 1;
            let right = self.term(depth)?;
            left = Node::Bin(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn term(&mut self, depth: usize) -> Result<Node, ParseError> {
        let mut left = self.unary(depth)?;
        while let Some(op) = match self.peek() {
            Some(Token::Star) => Some(Op::Mul),
            Some(Token::Slash) => Some(Op::Div),
            _ => None,
        } {
            self.at += 1;
            let right = self.unary(depth)?;
            left = Node::Bin(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn unary(&mut self, depth: usize) -> Result<Node, ParseError> {
        if depth > MAX_DEPTH {
            return Err(ParseError::TooDeep);
        }
        if self.peek() == Some(&Token::Minus) {
            self.at += 1;
            return Ok(Node::Neg(Box::new(self.unary(depth + 1)?)));
        }
        self.primary(depth)
    }

    fn primary(&mut self, depth: usize) -> Result<Node, ParseError> {
        let position = self.tokens.get(self.at).map_or(0, |t| t.1);
        match self.take().ok_or(ParseError::Incomplete)? {
            Token::Num(n) => Ok(Node::Num(n)),
            Token::Open => {
                let inner = self.expr(depth + 1)?;
                self.expect_close()?;
                Ok(inner)
            }
            Token::Name(name) if self.peek() == Some(&Token::Open) => {
                self.at += 1;
                let func = match name.as_str() {
                    "min" => Func::Min,
                    "max" => Func::Max,
                    "round" => Func::Round,
                    "if" => Func::If,
                    _ => return Err(ParseError::UnknownFunction(name)),
                };
                let mut args = vec![self.expr(depth + 1)?];
                while self.peek() == Some(&Token::Comma) {
                    self.at += 1;
                    args.push(self.expr(depth + 1)?);
                }
                self.expect_close()?;
                let ok = match func {
                    Func::Min | Func::Max => args.len() >= 2,
                    Func::Round => args.len() == 2,
                    Func::If => args.len() == 3,
                };
                if ok {
                    Ok(Node::Call(func, args))
                } else {
                    Err(ParseError::WrongArguments(name))
                }
            }
            Token::Name(name) => Ok(Node::Var(name)),
            _ => Err(ParseError::Unexpected(position)),
        }
    }

    fn expect_close(&mut self) -> Result<(), ParseError> {
        match self.take() {
            Some(Token::Close) => Ok(()),
            _ => Err(ParseError::Incomplete),
        }
    }
}

/// A parsed formula. Parsing never evaluates anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Formula(Node);

impl Formula {
    pub fn parse(text: &str) -> Result<Self, ParseError> {
        let mut parser = Parser {
            tokens: tokenize(text)?,
            at: 0,
        };
        let node = parser.expr(0)?;
        if parser.at != parser.tokens.len() {
            return Err(ParseError::Incomplete);
        }
        Ok(Self(node))
    }

    /// The variable names the formula reads, sorted, each once.
    pub fn variables(&self) -> Vec<String> {
        fn walk(node: &Node, out: &mut Vec<String>) {
            match node {
                Node::Num(_) => {}
                Node::Var(name) => out.push(name.clone()),
                Node::Neg(inner) => walk(inner, out),
                Node::Bin(_, a, b) => {
                    walk(a, out);
                    walk(b, out);
                }
                Node::Call(_, args) => args.iter().for_each(|a| walk(a, out)),
            }
        }
        let mut out = Vec::new();
        walk(&self.0, &mut out);
        out.sort();
        out.dedup();
        out
    }

    /// Evaluate with `lookup` supplying each variable's value.
    pub fn eval(&self, lookup: &dyn Fn(&str) -> Option<Fixed>) -> Result<Fixed, EvalError> {
        eval(&self.0, lookup)
    }
}

fn eval(node: &Node, lookup: &dyn Fn(&str) -> Option<Fixed>) -> Result<Fixed, EvalError> {
    match node {
        Node::Num(n) => Ok(*n),
        Node::Var(name) => lookup(name).ok_or_else(|| EvalError::UnknownVariable(name.clone())),
        Node::Neg(inner) => Fixed::checked(-eval(inner, lookup)?.0),
        Node::Bin(op, a, b) => {
            let (a, b) = (eval(a, lookup)?.0, eval(b, lookup)?.0);
            let truth = |t: bool| Fixed(if t { SCALE } else { 0 });
            match op {
                Op::Add => Fixed::checked(a + b),
                Op::Sub => Fixed::checked(a - b),
                Op::Mul => Fixed::checked(round_div(
                    a.checked_mul(b).ok_or(EvalError::Overflow)?,
                    SCALE,
                )),
                Op::Div => {
                    if b == 0 {
                        return Err(EvalError::DivideByZero);
                    }
                    Fixed::checked(round_div(
                        a.checked_mul(SCALE).ok_or(EvalError::Overflow)?,
                        b,
                    ))
                }
                Op::Lt => Ok(truth(a < b)),
                Op::Le => Ok(truth(a <= b)),
                Op::Gt => Ok(truth(a > b)),
                Op::Ge => Ok(truth(a >= b)),
                Op::Eq => Ok(truth(a == b)),
                Op::Ne => Ok(truth(a != b)),
            }
        }
        Node::Call(func, args) => match func {
            Func::Min | Func::Max => {
                let mut best = eval(&args[0], lookup)?;
                for arg in &args[1..] {
                    let value = eval(arg, lookup)?;
                    best = if *func == Func::Min {
                        best.min(value)
                    } else {
                        best.max(value)
                    };
                }
                Ok(best)
            }
            Func::Round => {
                let value = eval(&args[0], lookup)?;
                let places = eval(&args[1], lookup)?;
                if places.0 % SCALE != 0 || !(0..=DECIMALS as i128 * SCALE).contains(&places.0) {
                    return Err(EvalError::BadPlaces);
                }
                let step = 10_i128.pow((DECIMALS as i128 - places.0 / SCALE) as u32);
                Fixed::checked(round_div(value.0, step) * step)
            }
            // Only the branch taken is evaluated, so the other may divide by zero.
            Func::If => {
                if eval(&args[0], lookup)?.0 != 0 {
                    eval(&args[1], lookup)
                } else {
                    eval(&args[2], lookup)
                }
            }
        },
    }
}

#[cfg(test)]
mod tests;
