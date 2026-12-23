// This file is derived from keel (https://github.com/horacehoff/keel),
// Copyright 2026 Horace Hoff, licensed under the Apache License, Version 2.0.
// It has been modified by the candela authors. See the NOTICE file.
use crate::cold_path;
use crate::macros::region_len;
use logos::Lexer;
use logos::Logos;
use smol_strc::SmolStr;

impl std::fmt::Display for Token<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Token::Macro(m) => write!(f, "the macro '{}!'", m.name),
            Token::Identifier(_) => write!(f, "an identifier"),
            Token::Int(_) => write!(f, "an integer"),
            Token::Float(_) | Token::DotDigits(_) => write!(f, "a float"),
            Token::String(_) => write!(f, "a string"),
            Token::LBrace => write!(f, "'{{'"),
            Token::RBrace => write!(f, "'}}'"),
            Token::LParen => write!(f, "'('"),
            Token::RParen => write!(f, "')'"),
            Token::LBracket => write!(f, "'['"),
            Token::RBracket => write!(f, "']'"),
            Token::FatArrow => write!(f, "'=>'"),
            Token::At => write!(f, "'@'"),
            Token::Question => write!(f, "'?'"),
            Token::Throw => write!(f, "'throw'"),
            Token::Is => write!(f, "'is'"),
            Token::As => write!(f, "'as'"),
            other => write!(f, "{other:?}"),
        }
    }
}

/// Why the lexer refused the text it was looking at.
///
/// [`LexErr::UnknownToken`] is what no rule matching leaves behind, and is the
/// default the lexer fills in. The other variants come from a rule that matched
/// and then rejected what it read, so the parser reports the mistake the
/// literal made rather than a bare unknown token.
#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
pub enum LexErr {
    #[default]
    UnknownToken,
    /// An integer literal outside what `int` holds.
    IntOutOfRange,
    /// A float literal outside what `float` holds, such as `1e400`.
    FloatOutOfRange,
    /// A number whose exponent marker carries no digits, such as `1e`.
    FloatExponentMissingDigits,
    /// A `"` the file ends after without a closing one.
    UnterminatedString,
    /// A `'`, which opens nothing: strings are written in double quotes.
    SingleQuote,
    /// A name such as `t$1`, which only a macro expansion writes: it is how a
    /// name a macro's template binds stays apart from the names around it.
    ExpansionName,
    /// A `\` in a string followed by a character that starts no escape, such
    /// as `\d`. `at` is the backslash's byte offset in the literal.
    UnknownEscape { at: u32, escaped: char },
    /// A `\x` or `\u` escape whose digits name no character: `\x` wants two
    /// hex digits up to `7F`, `\u` one to six in braces naming a Unicode
    /// scalar value. `at` is the backslash's byte offset in the literal and
    /// `len` the bytes the escape spans.
    MalformedEscape { at: u32, len: u32, kind: char },
}

#[derive(Logos, Debug, PartialEq, Clone, Copy)]
#[logos(error = LexErr)]
// True while lexing the text a macro expanded to, the one place a name of the
// form `t$1` may stand.
#[logos(extras = bool)]
#[logos(skip r"[ \t\r\n\f]+")] // Ignore whitespace
#[logos(skip(r"//[^\n\r]*", allow_greedy = true))] // Ignore comments
pub enum Token<'a> {
    // ASSIGNEMENT OPS
    #[token("+=")]
    AssignOpAdd,
    #[token("-=")]
    AssignOpSub,
    #[token("*=")]
    AssignOpMul,
    #[token("/=")]
    AssignOpDiv,
    #[token("%=")]
    AssignOpMod,
    #[token("^=")]
    AssignOpPow,
    #[token("&=")]
    AssignOpBitAnd,
    #[token("|=")]
    AssignOpBitOr,
    #[token("^^=")]
    AssignOpBitXor,
    #[token("<<=")]
    AssignOpShl,
    #[token(">>=")]
    AssignOpShr,

    // OPS
    #[token("||")]
    OpOr,
    /// `|`: the separator between the members of a union type, and bitwise or
    /// in an expression. A type and an expression are read by different
    /// parsers, so the one token serves both.
    #[token("|")]
    Pipe,
    #[token("&&")]
    OpAnd,
    #[token("&")]
    OpBitAnd,
    /// `^^`: bitwise xor. `^` is the power operator, so xor takes the doubled
    /// spelling the way `&&` and `||` take theirs.
    #[token("^^")]
    OpBitXor,
    #[token("~")]
    OpBitNot,
    #[token("<<")]
    OpShl,
    /// `>>`: shift right in an expression, and the two closing `>` of a nested
    /// type-argument list such as `Box<Box<int>>`. The type parser splits it;
    /// see `Parser::next_type_list_close`.
    #[token(">>")]
    OpShr,
    #[token("==")]
    OpEq,
    #[token("!=")]
    OpNEq,
    #[token("<=")]
    OpInfEq,
    #[token("<")]
    OpInf,
    #[token(">=")]
    OpSupEq,
    #[token(">")]
    OpSup,
    #[token("+")]
    OpAdd,
    #[token("-")]
    OpSub,
    #[token("*")]
    OpMul,
    #[token("/")]
    OpDiv,
    #[token("%")]
    OpMod,
    #[token("^")]
    OpPow,
    #[token("!")]
    OpNot,
    #[token("=")]
    Equals,
    #[token("null")]
    Null,
    #[token("false")]
    False,
    #[token("true")]
    True,
    #[token("dylib")]
    Dylib,
    #[token("host")]
    Host,
    #[token("import")]
    Import,
    /// `as`: a module alias in an import, and a checked downcast in an
    /// expression (`v as int`).
    #[token("as")]
    As,
    /// `is`: a type test (`v is int`) or a variant test (`v is Some(x)`).
    #[token("is")]
    Is,
    #[token("fn")]
    Function,
    #[token("if")]
    If,
    #[token("else")]
    Else,
    #[token("match")]
    Match,
    #[token("while")]
    While,
    #[token("for")]
    For,
    #[token("in")]
    In,
    #[token("try")]
    Try,
    #[token("catch")]
    Catch,
    #[token("struct")]
    Struct,
    #[token("enum")]
    Enum,
    #[token("impl")]
    Impl,
    #[token("return")]
    Return,
    #[token("break")]
    Break,
    #[token("continue")]
    Continue,
    #[token("loop")]
    Loop,
    #[token("let")]
    Let,
    #[token("(")]
    LParen,
    #[token(")")]
    RParen,
    #[token("[")]
    LBracket,
    #[token("]")]
    RBracket,
    #[token("{")]
    LBrace,
    #[token("}")]
    RBrace,
    #[token(",")]
    Comma,
    #[token("...")]
    Ellipsis,
    #[token("..")]
    RangeDot,
    /// `..=`, a range that holds its high end.
    #[token("..=")]
    RangeDotEq,
    #[token(".")]
    Dot,
    #[token("::")]
    DoubleColon,
    #[token(":")]
    Colon,
    #[token(";")]
    SemiColon,
    /// `@`: opens an attribute, as in `@cfg(web)`.
    #[token("@")]
    At,
    /// `$`: names a fragment in a macro declaration, `$x: expr`, and stands for
    /// what it matched in the template.
    #[token("$")]
    Dollar,
    /// `?`: after an `Option` or a `Result`, hands a `None` or an `Err` back
    /// to the caller and reads the value out of a `Some` or an `Ok`.
    #[token("?")]
    Question,
    /// `throw`: raises an error, as in `throw "kind";`.
    #[token("throw")]
    Throw,
    #[token("=>")]
    /// =>
    FatArrow,
    #[token("->")]
    /// ->
    Arrow,

    #[regex(r#"\"(?:[^\"\\]|\\.)*\""#, read_string)]
    // The same opening with no closing quote, which only wins when the file
    // ends first, so the report names the string rather than a stray symbol.
    #[regex(r#"\"(?:[^\"\\]|\\.)*\\?"#, unterminated_string)]
    #[token("'", single_quote)]
    String(&'a str),

    /// A macro invocation, `name!( ... )`. The pattern matches the head; the
    /// callback consumes the region, which no other token rule can describe
    /// because its end is found by balancing parentheses rather than by a
    /// regular expression.
    #[regex(r"[a-zA-Z_][a-zA-Z0-9_]*!\(", lex_macro)]
    Macro(MacroToken<'a>),

    #[regex("[a-zA-Z_][a-zA-Z0-9_]*", |lex| lex.slice())]
    #[regex(r"[a-zA-Z_][a-zA-Z0-9_]*\$[0-9]+", expansion_name)]
    Identifier(&'a str),

    // Three spellings of the same type: a decimal point, an exponent, or both.
    // The exponent form is what lets a constant like 6.02e23 be written at the
    // scale it is quoted at. A float with nothing before its point, `.5`, is
    // read as [`Token::DotDigits`] instead; see there.
    // Every spelling hands its slice to the same `read_float` callback, which
    // clippy reads as a repeated attribute argument.
    #[allow(clippy::duplicated_attributes)]
    #[regex(r"[0-9]+[.][0-9]+", read_float)]
    #[regex(r"([0-9]*[.])?[0-9]+[eE][+-]?[0-9]+", read_float)]
    // An exponent marker with nothing after it. The rule exists so the number
    // is refused as a number, rather than read as a smaller one followed by a
    // name the file never declared.
    #[regex(r"([0-9]*[.])?[0-9]+[eE][+-]?", exponent_without_digits)]
    Float(f64),

    /// A `.` followed by digits, `.5` or `.0`, kept as the text it was written
    /// as. After a value it reads a tuple element, `t.0`, which is why it is
    /// not a float: `t.10` is element ten, where the float would be `0.1`.
    /// Anywhere else it is the float literal `.5` has always been.
    #[regex(r"[.][0-9]+", |lex| lex.slice())]
    DotDigits(&'a str),

    // `9223372036854775808` on its own is one past `int`, and is accepted
    // because the only way to write the smallest `int` is to negate it: the
    // '-' is a separate token, so the literal is read before the sign reaches
    // it.
    #[regex(r"[0-9]+", |lex| {
        let slice = lex.slice();
        match lexical_core::parse::<i64>(slice.as_bytes()) {
            Ok(v) => Ok(v),
            _ => match lexical_core::parse::<u64>(slice.as_bytes()) {
                Ok(v) if v == (i64::MAX as u64) + 1 => Ok(i64::MIN),
                _ => {
                    cold_path();
                    Err(LexErr::IntOutOfRange)
                }
            },
        }
    })]
    Int(i64),
}

/// A macro invocation as the lexer sees it: the name, and the raw text of the
/// region it opens. `body` is `None` for a region that the file ends before
/// closing, which the parser reports against the invocation.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct MacroToken<'a> {
    pub name: &'a str,
    pub body: Option<&'a str>,
}

/// Reads a float literal, refusing one whose value is past what `float` holds.
///
/// The number parser answers an infinity for a literal that overflows, which
/// would leave the program running on a value nobody wrote. The sign is a token
/// of its own, so both ends of the range are refused here.
fn read_float<'a>(lex: &Lexer<'a, Token<'a>>) -> Result<f64, LexErr> {
    let value = lexical_core::parse::<f64>(lex.slice().as_bytes()).unwrap();
    if value.is_infinite() {
        cold_path();
        return Err(LexErr::FloatOutOfRange);
    }
    Ok(value)
}

/// Refuses a number whose exponent marker has no digits after it.
const fn unterminated_string<'a>(_: &mut Lexer<'a, Token<'a>>) -> Result<&'a str, LexErr> {
    cold_path();
    Err(LexErr::UnterminatedString)
}

/// A name a macro's template binds, renamed apart for one expansion. Only the
/// text an expansion produced may hold one.
fn expansion_name<'a>(lex: &Lexer<'a, Token<'a>>) -> Result<&'a str, LexErr> {
    if lex.extras {
        Ok(lex.slice())
    } else {
        cold_path();
        Err(LexErr::ExpansionName)
    }
}

const fn single_quote<'a>(_: &mut Lexer<'a, Token<'a>>) -> Result<&'a str, LexErr> {
    cold_path();
    Err(LexErr::SingleQuote)
}

const fn exponent_without_digits<'a>(_: &mut Lexer<'a, Token<'a>>) -> Result<f64, LexErr> {
    cold_path();
    Err(LexErr::FloatExponentMissingDigits)
}

/// Consumes the region opened by a `name!(` head and yields it whole. The token
/// the lexer emits therefore spans the entire invocation, so the parser can
/// place both the region body and any error inside it in the file.
fn lex_macro<'a>(lex: &mut Lexer<'a, Token<'a>>) -> MacroToken<'a> {
    let head = lex.slice();
    let name = &head[..head.len() - 2];
    let rest = lex.remainder();
    let Some(len) = region_len(rest) else {
        cold_path();
        lex.bump(rest.len());
        return MacroToken { name, body: None };
    };
    lex.bump(len + 1);
    MacroToken {
        name,
        body: Some(&rest[..len]),
    }
}

/// A string literal as written, refused when one of its escapes names no
/// character, so [`parse_string`] only ever sees escapes it can decode.
fn read_string<'a>(lex: &Lexer<'a, Token<'a>>) -> Result<&'a str, LexErr> {
    let s = lex.slice();
    let mut from = 0;
    while let Some(i) = memchr::memchr(b'\\', &s.as_bytes()[from..]) {
        let at = from + i;
        match read_escape(&s[at + 1..]) {
            Ok((_, len)) => from = at + 1 + len,
            Err(bad) => {
                cold_path();
                let at = at as u32;
                return Err(match bad {
                    BadEscape::Unknown(escaped) => LexErr::UnknownEscape { at, escaped },
                    BadEscape::Malformed { kind, len } => LexErr::MalformedEscape {
                        at,
                        len: len as u32 + 1,
                        kind,
                    },
                });
            }
        }
    }
    Ok(s)
}

/// Why an escape names no character.
enum BadEscape {
    /// The character after the backslash starts no escape.
    Unknown(char),
    /// A `\x` or `\u` (`kind`) whose digits are missing or out of range,
    /// spanning `len` bytes after the backslash.
    Malformed { kind: char, len: usize },
}

/// The character the escape after a `\` stands for, and how many bytes of
/// `after` it takes: `\n` `\t` `\r` `\0` `\\` `\"`, `\x41` for an ASCII
/// character, and `\u{1F600}` for any Unicode scalar value.
fn read_escape(after: &str) -> Result<(char, usize), BadEscape> {
    let bytes = after.as_bytes();
    let simple = match bytes.first() {
        Some(b'n') => '\n',
        Some(b't') => '\t',
        Some(b'r') => '\r',
        Some(b'0') => '\0',
        Some(b'\\') => '\\',
        Some(b'"') => '"',
        Some(b'x') => {
            let digits = bytes[1..]
                .iter()
                .take(2)
                .take_while(|b| b.is_ascii_hexdigit())
                .count();
            let code = (digits == 2)
                .then(|| u8::from_str_radix(&after[1..3], 16).ok())
                .flatten()
                .filter(u8::is_ascii);
            return match code {
                Some(code) => Ok((char::from(code), 3)),
                None => Err(BadEscape::Malformed {
                    kind: 'x',
                    len: 1 + digits,
                }),
            };
        }
        Some(b'u') => {
            let close = (bytes.get(1) == Some(&b'{'))
                .then(|| bytes[2..].iter().take(7).position(|&b| b == b'}'))
                .flatten();
            let code = close
                .filter(|&n| (1..=6).contains(&n))
                .map(|n| &after[2..2 + n])
                .filter(|digits| digits.bytes().all(|b| b.is_ascii_hexdigit()))
                .and_then(|digits| u32::from_str_radix(digits, 16).ok())
                .and_then(char::from_u32);
            return match (code, close) {
                (Some(c), Some(n)) => Ok((c, n + 3)),
                (_, Some(n)) => Err(BadEscape::Malformed {
                    kind: 'u',
                    len: n + 3,
                }),
                (_, None) => Err(BadEscape::Malformed {
                    kind: 'u',
                    len: if bytes.get(1) == Some(&b'{') { 2 } else { 1 },
                }),
            };
        }
        _ => {
            // The literal's pattern puts a character after every backslash.
            let c = after.chars().next().unwrap_or('\\');
            return Err(BadEscape::Unknown(c));
        }
    };
    Ok((simple, 1))
}

/// Strips the surrounding quotes and decodes the escapes. The lexer has
/// already refused a literal with an escape [`read_escape`] cannot decode.
pub fn parse_string(s: &str) -> SmolStr {
    let inner = &s[1..s.len() - 1]; // Strip the surrounding quotes

    // Return the stripped string directly if it doesn't contain any escape sequences
    let Some(first_escape) = memchr::memchr(b'\\', inner.as_bytes()) else {
        return SmolStr::from(inner);
    };
    let mut processed = String::with_capacity(inner.len());

    // Find returns the first occurence, so we know that inner[..first_escape] does not contain any escape sequence
    processed.push_str(&inner[..first_escape]);
    let mut to_process = &inner[first_escape..];
    while let Some(escape_seq_idx) = memchr::memchr(b'\\', to_process.as_bytes()) {
        processed.push_str(&to_process[..escape_seq_idx]);
        let after = &to_process[escape_seq_idx + 1..];
        // Every literal handed here went through `read_string`, so an escape
        // always decodes; a backslash that did not would stay as text.
        if let Ok((c, len)) = read_escape(after) {
            processed.push(c);
            to_process = &after[len..];
        } else {
            processed.push('\\');
            to_process = after;
        }
    }
    processed.push_str(to_process);
    SmolStr::from(processed)
}
