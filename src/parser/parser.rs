// This file is derived from keel (https://github.com/horacehoff/keel),
// Copyright 2026 Horace Hoff, licensed under the Apache License, Version 2.0.
// It has been modified by the candela authors. See the NOTICE file.
use crate::BOLD;
use crate::RED;
use crate::RESET;
use crate::cfg;
use crate::cfg::Cfg;
use crate::compiler::attributes::AttrOn;
use crate::compiler::attributes::AttrParamTypeExpr;
use crate::compiler::attributes::AttrValueExpr;
use crate::compiler::attributes::AttributeDecl;
use crate::compiler::attributes::AttributeParamDecl;
use crate::compiler::attributes::AttributeTargetKind;
use crate::compiler::attributes::AttributeUse;
use crate::compiler::compiler_data::Source;
use crate::compiler::expr::ForeignFn;
use crate::compiler::expr::ForeignParams;
use crate::compiler::expr::OPERATOR_SYMBOLS;
use crate::compiler::expr::PatternLet;
use crate::compiler::expr::TRAILING_ARG;
use crate::compiler::expr::{Expr, ImportBinding, LetAnnotation, Span, var_assign};
use crate::compiler::patterns::Pattern;
use crate::compiler::type_system::FnTypeExpr;
use crate::compiler::type_system::GenericType;
use crate::compiler::type_system::ImplTemplate;
use crate::compiler::type_system::TypeExpr;
use crate::compiler::type_system::TypeParams;
use crate::compiler::type_system::tuple_name;
use crate::errors::BLUE;
use crate::errors::blue;
use crate::errors::crash;
use crate::macros;
use crate::macros::Expansion;
use crate::macros::MAX_EXPANSION_DEPTH;
use ariadne::Color;
use ariadne::Label;
use ariadne::Report;
use ariadne::ReportKind;
use blocks::parse_condition_block;
use blocks::parse_const;
use blocks::parse_enum_declare;
use blocks::parse_eval_block;
use blocks::parse_for_loop;
use blocks::parse_function;
use blocks::parse_impl_block;
use blocks::parse_loop_block;
use blocks::parse_match;
use blocks::parse_struct_declare;
use blocks::parse_try_catch_block;
use blocks::parse_while_block;
use candela_vm::errors::build_report;
use declared_macros::MacroDef;
use declared_macros::MacroScope;
use lexer::LexErr;
use lexer::MacroToken;
use lexer::parse_string;
use logos::SpannedIter;
use parser_expr::add_op;
use parser_expr::parse_expr;
use rustc_hash::FxHashSet;
use smol_strc::SmolStr;
use std::cell::RefCell;
use std::hint::{cold_path, unreachable_unchecked};
use std::io::Write;
use std::iter::Peekable;
use std::rc::Rc;

use lexer::Token;
use logos::Logos;

mod blocks;
pub mod declared_macros;
mod lexer;
mod parser_expr;
mod pattern;
mod term;

type TokenIter<'a> = Peekable<SpannedIter<'a, Token<'a>>>;

struct ParserCtx<'a> {
    src: &'a Source,
    /// The configuration `@cfg(...)` attributes are read against.
    cfg: &'a Cfg,
}

struct Parser<'a> {
    input: TokenIter<'a>,
    ctx: ParserCtx<'a>,
    last_token_end: usize,
    /// Set while parsing the source a macro expanded to. That source is not in
    /// the file, so every span the sub-parse produces is the span of the macro
    /// invocation instead: expressions spliced into the program point at the
    /// macro site, and so does any error raised while parsing them.
    span_override: Option<Span>,
    /// How many terms, blocks and types enclose the one being parsed. Each
    /// level is one recursive descent frame, so this is what bounds the stack
    /// the parser (and the compiler walking the tree it builds) can use.
    nesting: u32,
    /// The second `>` of a `>>` that closed one level of a nested type-argument
    /// list, waiting to be read as a token of its own. `Box<Box<int>>` ends in
    /// one token and closes two lists, so the inner list takes the first half
    /// and leaves the second here for the list around it.
    pending_gt: Option<Span>,
    /// How many `@cfg` attributes that evaluated false enclose what is being
    /// parsed. Code under one is parsed, so its syntax is checked on every
    /// configuration, and then dropped; a macro inside it is not expanded,
    /// since the expander may exist only where the code is compiled.
    inactive: u32,
    /// How many loops of the function being parsed enclose the code being
    /// parsed, which is where a `break` or a `continue` has a loop to leave.
    /// A function body starts again from none.
    loops: u32,
    /// The `let`s that take apart the parameters of the function being read
    /// that are written as patterns, which open its body.
    param_lets: Vec<Expr>,
    /// The attributes written on the parts of the declaration being read (its
    /// fields, variants or parameters), which the file's item list takes with
    /// the declaration.
    part_uses: Vec<(AttrOn, Box<[AttributeUse]>)>,
    /// What the `impl` block just read is for, which the attributes in front
    /// of it are written on, and the attributes on its methods and their
    /// parameters, by each method's index in the file's items.
    impl_on: Option<AttrOn>,
    impl_uses: Vec<(usize, AttrOn, Box<[AttributeUse]>)>,
    /// The indices in the file's items of its `const` declarations.
    consts: Vec<usize>,
    /// The macros the file has declared or imported so far, which a use
    /// further down expands through. Shared with the parsers of expansions.
    macros: Rc<RefCell<MacroScope>>,
    /// The names of the macros the file declares, in order.
    declared_macros: Vec<SmolStr>,
    /// Set when the macro use about to be read is a whole statement,
    /// `name!(...);`, where an expansion that is a block runs as one and needs
    /// no value.
    macro_statement: std::cell::Cell<bool>,
}

/// The deepest that terms, blocks and types may nest.
///
/// A level is one term inside another (`(`, `[`, `-`, a call argument, a
/// struct field), one block inside another, or one type inside another; a
/// macro expansion parsed inside an expression counts the levels around the
/// invocation. The json parser caps documents at the same depth.
pub const MAX_NESTING_DEPTH: u32 = 128;

#[derive(Clone)]
enum ParserErr<'a> {
    UnexpectedEOF,
    UnknownToken,
    /// An integer literal outside the range `int` holds.
    IntLiteralOutOfRange,
    /// A float literal outside the range `float` holds.
    FloatLiteralOutOfRange,
    /// A number whose exponent marker carries no digits.
    FloatExponentMissingDigits,
    /// A string the file ends inside.
    UnterminatedString,
    /// A `'`, where a string wants a `"`.
    SingleQuote,
    /// A string escape that starts with a character no escape starts with.
    UnknownEscape(char),
    /// A `\x` or `\u` escape whose digits name no character.
    MalformedEscape(char),
    /// (expected, received)
    UnexpectedToken(Token<'a>, Token<'a>, &'static str),
    /// (expected, received)
    UnexpectedTokenStr(&'static str, Token<'a>, &'static str),
    ArrayElementsMissingComma,
    InlineConditionNoElseBlock,
    DivisionByZero,
    ModuloByZero,
    IntegerNegativeExponent,
    /// A literal shift by a negative count, or by 64 or more, which `int` has
    /// no result for. Carries the count that was written.
    ShiftCountOutOfRange(i64),
    ArgumentsMissingCommaSeparator,
    TryBlockNoCatch,
    MatchBlockNoNonWildcardArm,
    MatchBlockZeroArms,
    /// An expression arm of a `match` followed by another arm with no `,`
    /// between them.
    MatchArmMissingComma,
    /// `_` written as one of a pattern's `|` alternatives, where it would
    /// make the others pointless. The wildcard stands alone, as the last arm.
    MatchWildcardAlternative,
    /// A `fn` declaration written inside a block rather than at the top level
    /// of a file.
    NestedFunctionDeclaration,
    /// The removed `import std::string;` form; carries the path segments
    /// joined with `/` so the error suggests the exact replacement.
    LegacyNamespacedImport(String),
    ImportPathBadExtension,
    /// An import with no `as` whose path ends in a segment that cannot be
    /// written as a name, such as `my-lib`. Carries the segment.
    ImportNameNotIdentifier(String),
    /// `as name` and a `{ ... }` list on one import.
    ImportAliasWithItems,
    /// `{}` with no item in it.
    ImportItemsEmpty,
    /// `export import` that binds the module under a name instead of naming
    /// the items it passes on.
    ExportImportWithoutItems,
    /// `import "m" { * };`: an import names its items or binds the module.
    GlobImport,
    /// `name!(` whose region the file ends before closing.
    UnterminatedMacroRegion(&'a str),
    /// `name!(...)` with no expander registered for `name`.
    UnknownMacro(&'a str),
    /// (macro name, what the expander said)
    MacroExpansionFailed(&'a str, String),
    /// The expander returned more than one expression.
    MacroExpansionTrailingTokens(&'a str),
    /// Macros expanded into one another past [`MAX_EXPANSION_DEPTH`].
    MacroRecursionLimit(&'a str),
    /// A `macro` declaration that does not have the shape one has; carries
    /// what is wrong.
    MacroDeclaration(String),
    /// (the use as the macro writes it, what did not match)
    MacroNoMatch(String, String),
    /// A macro name the file already declares or imports.
    MacroDeclaredTwice(String),
    /// A use of a macro the file declares further down.
    MacroDeclaredBelow(&'a str),
    /// `module::name!(...)` where the module offers no such macro.
    UnknownMacroPath(String),
    /// A name of the form `t$1`, which only a macro expansion writes.
    ExpansionName,
    /// Terms, blocks or types nested past [`MAX_NESTING_DEPTH`].
    NestingTooDeep,
    /// An operator token after `fn` in an `impl` block that a type cannot
    /// define. Carries the symbol that was written.
    OperatorMethodUnknown(&'static str),
    /// An attribute other than `@cfg` in front of something that is not a
    /// declaration: a statement, or a closure's or a host function's
    /// parameter.
    AttributeWrongTarget,
    /// An attribute with nothing after it to apply to.
    AttributeWithoutItem,
    /// `throw(...)`, the call spelling `throw` had before it was a statement.
    ThrowCall,
    /// A `break` or a `continue`, named here, with no loop around it in its
    /// function.
    OutsideLoop(&'static str),
    /// `(a,)`: a tuple of one element, which candela does not have.
    TupleOfOne,
    /// A parameter named `self` anywhere but first in an `impl` function
    /// (true) or in a function outside an `impl` block (false).
    MisplacedReceiver(bool),
    /// A type parameter an `impl<T>` declares that is not one of the type's
    /// arguments in the header. Carries the parameter.
    ImplParamUnbound(String),
    /// An argument passed in order after one passed by name.
    PositionalAfterNamed,
    /// A `host` or `dylib` entry written the removed C way, `int f(int);`.
    /// Carries the entry rewritten the new way, when it could be read.
    OldHostSignature(String),
    /// A block used as a value whose last statement is not an expression
    /// without a `;`, nor a `return`, `throw`, `break` or `continue`.
    ValueBlockWithoutValue,
    /// A token where a pattern goes that no pattern starts with.
    PatternExpected(Token<'a>),
    /// The `else` block of a `let ... else` that can reach its end.
    LetElseMustLeave,
}

impl ParserErr<'_> {
    /// Stable, machine-readable identifier for this parser error, mirroring
    /// `ErrType::kind` on the runtime side.
    const fn kind(&self) -> &'static str {
        match self {
            ParserErr::UnexpectedEOF => "unexpected_eof",
            ParserErr::UnknownToken => "unknown_token",
            ParserErr::IntLiteralOutOfRange => "int_literal_out_of_range",
            ParserErr::FloatLiteralOutOfRange => "float_literal_out_of_range",
            ParserErr::FloatExponentMissingDigits => "float_exponent_missing_digits",
            ParserErr::UnterminatedString => "unterminated_string",
            ParserErr::UnknownEscape(_) => "unknown_escape",
            ParserErr::MalformedEscape(_) => "malformed_escape",
            ParserErr::SingleQuote => "single_quote",
            ParserErr::UnexpectedToken(..) | ParserErr::UnexpectedTokenStr(..) => {
                "unexpected_token"
            }
            ParserErr::ArrayElementsMissingComma => "array_elements_missing_comma",
            ParserErr::InlineConditionNoElseBlock => "inline_condition_no_else_block",
            ParserErr::ValueBlockWithoutValue => "value_block_without_value",
            ParserErr::PatternExpected(_) => "pattern_expected",
            ParserErr::LetElseMustLeave => "let_else_must_leave",
            ParserErr::DivisionByZero => "division_by_zero",
            ParserErr::ModuloByZero => "modulo_by_zero",
            ParserErr::IntegerNegativeExponent => "integer_negative_exponent",
            ParserErr::ShiftCountOutOfRange(_) => "shift_count_out_of_range",
            ParserErr::ArgumentsMissingCommaSeparator => "arguments_missing_comma_separator",
            ParserErr::TryBlockNoCatch => "try_block_no_catch",
            ParserErr::MatchBlockNoNonWildcardArm => "match_block_no_non_wildcard_arm",
            ParserErr::MatchBlockZeroArms => "match_block_zero_arms",
            ParserErr::MatchArmMissingComma => "match_arm_missing_comma",
            ParserErr::MatchWildcardAlternative => "match_wildcard_alternative",
            ParserErr::NestedFunctionDeclaration => "nested_function_declaration",
            ParserErr::LegacyNamespacedImport(_) => "legacy_namespaced_import",
            ParserErr::ImportPathBadExtension => "import_path_bad_extension",
            ParserErr::ImportNameNotIdentifier(_) => "import_name_not_identifier",
            ParserErr::ImportAliasWithItems => "import_alias_with_items",
            ParserErr::ImportItemsEmpty => "import_items_empty",
            ParserErr::ExportImportWithoutItems => "export_import_without_items",
            ParserErr::GlobImport => "glob_import",
            ParserErr::UnterminatedMacroRegion(_) => "unterminated_macro_region",
            ParserErr::UnknownMacro(_) | ParserErr::UnknownMacroPath(_) => "unknown_macro",
            ParserErr::MacroExpansionFailed(..) => "macro_expansion_failed",
            ParserErr::MacroExpansionTrailingTokens(_) => "macro_expansion_trailing_tokens",
            ParserErr::MacroRecursionLimit(_) => "macro_recursion_limit",
            ParserErr::MacroDeclaration(_) => "macro_declaration",
            ParserErr::MacroNoMatch(..) => "macro_no_match",
            ParserErr::MacroDeclaredTwice(_) => "macro_declared_twice",
            ParserErr::MacroDeclaredBelow(_) => "macro_declared_below",
            ParserErr::ExpansionName => "expansion_name",
            ParserErr::NestingTooDeep => "nesting_too_deep",
            ParserErr::OperatorMethodUnknown(_) => "operator_method_unknown",
            ParserErr::AttributeWrongTarget => "attribute_wrong_target",
            ParserErr::AttributeWithoutItem => "attribute_without_item",
            ParserErr::ThrowCall => "throw_call",
            ParserErr::OutsideLoop(_) => "outside_loop",
            ParserErr::TupleOfOne => "tuple_of_one",
            ParserErr::MisplacedReceiver(_) => "misplaced_receiver",
            ParserErr::ImplParamUnbound(_) => "impl_param_unbound",
            ParserErr::PositionalAfterNamed => "positional_after_named",
            ParserErr::OldHostSignature(_) => "old_host_signature",
        }
    }
}

/// The parser error a refused token earns, so a literal the lexer read and
/// rejected reports what was wrong with it.
const fn lex_err(e: LexErr) -> ParserErr<'static> {
    match e {
        LexErr::UnknownToken => ParserErr::UnknownToken,
        LexErr::IntOutOfRange => ParserErr::IntLiteralOutOfRange,
        LexErr::FloatOutOfRange => ParserErr::FloatLiteralOutOfRange,
        LexErr::FloatExponentMissingDigits => ParserErr::FloatExponentMissingDigits,
        LexErr::UnterminatedString => ParserErr::UnterminatedString,
        LexErr::SingleQuote => ParserErr::SingleQuote,
        LexErr::ExpansionName => ParserErr::ExpansionName,
        LexErr::UnknownEscape { escaped, .. } => ParserErr::UnknownEscape(escaped),
        LexErr::MalformedEscape { kind, .. } => ParserErr::MalformedEscape(kind),
    }
}

#[cold]
#[inline(never)]
fn throw_parser_error(src: &Source, Span { start, end }: Span, t: ParserErr) -> ! {
    let kind = t.kind();
    let err_message = match t {
        ParserErr::UnexpectedEOF => "Unexpected EOF",
        ParserErr::UnknownToken => "Unknown token",
        ParserErr::IntLiteralOutOfRange => &format!(
            "This number does not fit an {BLUE}{BOLD}int{RESET}, which holds {} to {}. A wider value goes in a {BLUE}{BOLD}float{RESET}",
            i64::MIN,
            i64::MAX
        ),
        ParserErr::FloatLiteralOutOfRange => &format!(
            "This number does not fit a {BLUE}{BOLD}float{RESET}, which holds {:e} to {:e}",
            f64::MIN,
            f64::MAX
        ),
        ParserErr::FloatExponentMissingDigits => {
            "This exponent has no digits after it. Write the power, as in 1e3 or 2.5e-1"
        }
        ParserErr::UnterminatedString => {
            "This string is never closed: the file ends before its closing '\"'"
        }
        ParserErr::UnknownEscape(escaped) => &format!(
            "{RED}{BOLD}\\{escaped}{RESET} is not an escape. A string knows {BLUE}{BOLD}\\n \\t \\r \\0 \\\\ \\\"{RESET}, {BLUE}{BOLD}\\x41{RESET} and {BLUE}{BOLD}\\u{{1F600}}{RESET}; write {BLUE}{BOLD}\\\\{RESET} for a backslash"
        ),
        ParserErr::MalformedEscape('x') => &format!(
            "{BLUE}{BOLD}\\x{RESET} takes two hex digits naming an ASCII character, 00 to 7F, as in {BLUE}{BOLD}\\x41{RESET}. Any other character is written {BLUE}{BOLD}\\u{{...}}{RESET}"
        ),
        ParserErr::MalformedEscape(_) => &format!(
            "{BLUE}{BOLD}\\u{RESET} takes one to six hex digits in braces naming a Unicode character, as in {BLUE}{BOLD}\\u{{1F600}}{RESET}"
        ),
        ParserErr::SingleQuote => &format!(
            "Strings are written in double quotes, as in {BLUE}{BOLD}\"a\"{RESET}. candela has no character type, so a single character is a string too"
        ),
        ParserErr::UnexpectedToken(expected, received, msg) => &format_args!(
            "Expected {BLUE}{BOLD}{expected}{RESET}, but got {RED}{BOLD}{received}{RESET}. {msg}"
        )
        .to_string(),
        ParserErr::UnexpectedTokenStr(expected, received, msg) => &format_args!(
            "Expected {BLUE}{BOLD}{expected}{RESET}, but got {RED}{BOLD}{received}{RESET}. {msg}"
        )
        .to_string(),
        ParserErr::ArrayElementsMissingComma => "Array elements must be separated by a comma",
        ParserErr::InlineConditionNoElseBlock => &format!(
            "An {BLUE}{BOLD}if{RESET} used as a value has an {BLUE}{BOLD}else{RESET}, so it has a value whichever way it goes"
        ),
        ParserErr::PatternExpected(found) => &format!(
            "Expected a pattern but found {found}. A pattern is {BLUE}{BOLD}_{RESET}, a name, a literal, a range {BLUE}{BOLD}1..5{RESET}, a tuple {BLUE}{BOLD}(a, b){RESET}, a variant {BLUE}{BOLD}Some(x){RESET} or a struct {BLUE}{BOLD}Point {{ x, y }}{RESET}"
        ),
        ParserErr::LetElseMustLeave => &format!(
            "The {BLUE}{BOLD}else{RESET} of a {BLUE}{BOLD}let{RESET} runs when the pattern does not fit, so nothing is bound after it: it ends in {BLUE}{BOLD}return{RESET}, {BLUE}{BOLD}throw{RESET}, {BLUE}{BOLD}break{RESET} or {BLUE}{BOLD}continue{RESET}"
        ),
        ParserErr::ValueBlockWithoutValue => &format!(
            "This block is used as a value, so it ends in an expression with no {BOLD}';'{RESET}, its value, or in {BLUE}{BOLD}return{RESET}, {BLUE}{BOLD}throw{RESET}, {BLUE}{BOLD}break{RESET} or {BLUE}{BOLD}continue{RESET}"
        ),
        ParserErr::DivisionByZero => "Division by zero",
        ParserErr::ModuloByZero => "Modulo by zero",
        ParserErr::IntegerNegativeExponent => "Integers cannot be raised to a negative exponent",
        ParserErr::ShiftCountOutOfRange(count) => &format_args!(
            "An {BLUE}{BOLD}int{RESET} is 64 bits wide, so it cannot be shifted by {RED}{BOLD}{count}{RESET}. The count must be between 0 and 63"
        )
        .to_string(),
        ParserErr::ArgumentsMissingCommaSeparator => "Arguments must be separated by a comma",
        ParserErr::TryBlockNoCatch => &format!(
            "A {BLUE}{BOLD}try{RESET} block must have at least one {BLUE}{BOLD}catch{RESET} block"
        ),
        ParserErr::MatchBlockNoNonWildcardArm => &format!(
            "{BLUE}{BOLD}Match blocks{RESET} must have {BOLD}at least one non-wildcard arm{RESET}"
        ),
        ParserErr::MatchBlockZeroArms => &format!(
            "{BLUE}{BOLD}Match blocks{RESET} must have {BOLD}at least one arm{RESET}"
        ),
        ParserErr::MatchArmMissingComma => &format!(
            "An arm written {BLUE}{BOLD}pattern => expression{RESET} ends with a {BOLD}','{RESET} before the next arm"
        ),
        ParserErr::MatchWildcardAlternative => &format!(
            "{BLUE}{BOLD}_{RESET} stands alone as the last arm of a match, not as one of a pattern's {BOLD}|{RESET} alternatives"
        ),
        ParserErr::ThrowCall => &format!(
            "{BLUE}{BOLD}throw{RESET} is a statement, not a function. Write {BLUE}{BOLD}throw \"kind\";{RESET} with no parentheses"
        ),
        ParserErr::NestedFunctionDeclaration => {
            "Functions declare at the top level of a file, not inside a block. Move this declaration out of the enclosing block"
        }
        ParserErr::LegacyNamespacedImport(path) => &format!(
            "This import form was removed. Write {BLUE}{BOLD}import \"{path}\";{RESET} instead: a quoted path with no extension imports the library from the shipped library directory"
        ),
        ParserErr::ImportPathBadExtension => &format!(
            "An import path either ends in {BLUE}{BOLD}.cdl{RESET} (a file import) or has no extension (a library import from the shipped library directory)"
        ),
        ParserErr::ImportNameNotIdentifier(segment) => &format!(
            "An import binds the module under the last segment of its path, and {RED}{BOLD}{segment}{RESET} is not a name. Give it one with {BLUE}{BOLD}as{RESET}: {BLUE}{BOLD}import \"...\" as name;{RESET}"
        ),
        ParserErr::ImportAliasWithItems => &format!(
            "An import either binds the module under a name ({BLUE}{BOLD}as name{RESET}) or names the items it brings in ({BLUE}{BOLD}{{ a, b }}{RESET}), not both. Write two imports of the same path"
        ),
        ParserErr::ImportItemsEmpty => &format!(
            "Name at least one item between the braces, or drop them to bind the module: {BLUE}{BOLD}import \"std/json\";{RESET}"
        ),
        ParserErr::ExportImportWithoutItems => &format!(
            "An {BLUE}{BOLD}export import{RESET} passes items on to the files importing this one, so it names them: {BLUE}{BOLD}export import \"./shapes.cdl\" {{ Circle, area }};{RESET}"
        ),
        ParserErr::GlobImport => &format!(
            "An import names the items it brings in, {BLUE}{BOLD}import \"./shapes.cdl\" {{ Circle, area }};{RESET}, or binds the module to reach them through, {BLUE}{BOLD}import \"./shapes.cdl\";{RESET} and then {BLUE}{BOLD}shapes::Circle{RESET}. {RED}{BOLD}{{ * }}{RESET} is not an import list"
        ),
        ParserErr::UnterminatedMacroRegion(name) => &format!(
            "This {BLUE}{BOLD}{name}!{RESET} region is never closed: the file ends before its ')'"
        ),
        ParserErr::UnknownMacro(name) => &format!(
            "No macro named {RED}{BOLD}{name}!{RESET} is in scope. A macro is declared with {BLUE}{BOLD}macro {name}(...) => ...;{RESET} above its use, imported from a module, or registered by the program embedding candela"
        ),
        ParserErr::MacroExpansionFailed(name, message) => {
            &format!("The {BLUE}{BOLD}{name}!{RESET} macro rejected this region: {message}")
        }
        ParserErr::MacroExpansionTrailingTokens(name) => &format!(
            "The {BLUE}{BOLD}{name}!{RESET} macro expanded to more than one expression. A macro stands where an expression stands, so it expands to exactly one"
        ),
        ParserErr::MacroDeclaration(ref message) => message.as_str(),
        ParserErr::MacroNoMatch(usage, message) => &format!(
            "This use does not match {BLUE}{BOLD}{usage}{RESET}: {message}"
        ),
        ParserErr::MacroDeclaredTwice(name) => &format!(
            "This file already has a macro {RED}{BOLD}{name}!{RESET}. Rename one of them"
        ),
        ParserErr::MacroDeclaredBelow(name) => &format!(
            "The macro {RED}{BOLD}{name}!{RESET} is declared further down. A macro is declared above its first use, the way an import is"
        ),
        ParserErr::UnknownMacroPath(path) => &format!(
            "The module offers no macro {RED}{BOLD}{path}!{RESET}. A module offers the macros it declares and the ones its export imports name"
        ),
        ParserErr::ExpansionName => &format!(
            "A name with {RED}{BOLD}${RESET} and digits is how a macro expansion keeps the names its template binds apart, so a program cannot write one"
        ),
        ParserErr::MacroRecursionLimit(name) => &format!(
            "Expanding this macro reached {RED}{BOLD}{name}!{RESET} more than {MAX_EXPANSION_DEPTH} macros deep. An expansion may use another macro, but the chain has to end"
        ),
        ParserErr::NestingTooDeep => &format!(
            "This is nested more than {MAX_NESTING_DEPTH} levels deep. Move the inner part into a variable or a function"
        ),
        ParserErr::OperatorMethodUnknown(symbol) => &format!(
            "A type does not define {RED}{BOLD}{symbol}{RESET}. The operators it defines are {BLUE}{BOLD}{OPERATOR_SYMBOLS}{RESET}{}",
            match symbol {
                "!=" => ", and != comes from the == it defines",
                ">" => ", and > comes from the < it defines",
                ">=" => ", and >= comes from the <= it defines",
                _ => "",
            }
        ),
        ParserErr::AttributeWrongTarget => &format!(
            "Only {BLUE}{BOLD}@cfg(...){RESET} applies here. The attributes a host block declares go in front of a declaration: a fn, a method, a parameter, a const, a struct, a field, an enum, a variant or an impl block"
        ),
        ParserErr::AttributeWithoutItem => {
            "An attribute applies to the declaration or statement after it, and nothing follows this one"
        }
        ParserErr::OutsideLoop(keyword) => &format!(
            "{BLUE}{BOLD}{keyword}{RESET} belongs inside a {BLUE}{BOLD}for{RESET}, {BLUE}{BOLD}while{RESET} or {BLUE}{BOLD}loop{RESET} body, and this function has none around it. A loop in the function that calls this one does not count"
        ),
        ParserErr::TupleOfOne => &format!(
            "A tuple holds at least two values. Drop the {BOLD}','{RESET} to group one value: {BLUE}{BOLD}(a){RESET}"
        ),
        ParserErr::MisplacedReceiver(true) => &format!(
            "{BLUE}{BOLD}self{RESET} names a method's receiver, so it is the first parameter: {BLUE}{BOLD}fn area(self, scale: float){RESET}"
        ),
        ParserErr::MisplacedReceiver(false) => &format!(
            "{BLUE}{BOLD}self{RESET} names the receiver of a method, and only a function in an {BLUE}{BOLD}impl{RESET} block has one. Give this parameter another name"
        ),
        ParserErr::PositionalAfterNamed => &format!(
            "An argument passed in order comes before every argument passed by name, as in {BLUE}{BOLD}window(800, 600, title: \"x\"){RESET}"
        ),
        ParserErr::OldHostSignature(rewritten) => &format!(
            "A {BLUE}{BOLD}host{RESET} or {BLUE}{BOLD}dylib{RESET} entry is declared like a function, with named parameters: {BLUE}{BOLD}{rewritten}{RESET}"
        ),
        ParserErr::ImplParamUnbound(param) => &format!(
            "{RED}{BOLD}{param}{RESET} is declared here but is not one of the type's arguments. An impl block's type parameters stand for the type's arguments: {BLUE}{BOLD}impl<T> Cell<T>{RESET}"
        ),
    };
    if crate::errors::diagnostics_enabled() {
        crate::errors::emit_diagnostic(
            src.filename.as_str(),
            (start as usize)..(end as usize),
            crate::errors::strip_ansi(err_message),
            kind,
        );
    }
    let mut out = candela_vm::captured_output::stderr();
    let _ = writeln!(out, "{RED}CANDELA ERROR{RESET}");
    let report = build_report(
        ReportKind::Error,
        (src.filename.as_str(), (start as usize)..(end as usize)),
    )
    .with_label(
        Label::new((src.filename.as_str(), (start as usize)..(end as usize)))
            .with_message(err_message)
            .with_color(Color::Red),
    )
    .finish();

    // A stderr that refuses the report costs the report. Raising here would
    // replace the error in the source with an unrelated one about the stream.
    let _ = report.write(
        (
            src.filename.as_str(),
            ariadne::Source::from(src.contents.as_str()),
        ),
        &mut out,
    );

    #[cfg(debug_assertions)]
    panic!();

    #[cfg(not(any(
        debug_assertions,
        all(target_arch = "wasm32", target_os = "unknown"),
        feature = "embed"
    )))]
    std::process::exit(1);

    #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
    wasm_bindgen::throw_str("candela_error");

    #[cfg(all(feature = "embed", not(debug_assertions)))]
    panic!();
}

impl<'a> Parser<'a> {
    /// The span the file sees for a token this parser just read; see
    /// [`Parser::span_override`].
    #[inline(always)]
    const fn placed(&self, span: Span) -> Span {
        match self.span_override {
            Some(macro_span) => macro_span,
            None => span,
        }
    }
    #[inline(always)]
    fn eof_span(&self) -> Span {
        let end = self.ctx.src.contents.len();
        self.placed((end, end).into())
    }
    #[cold]
    #[inline(never)]
    fn error(&self, span: Span, error: ParserErr) -> ! {
        throw_parser_error(self.ctx.src, span, error)
    }
    /// Reports the text the lexer refused at `span`. A string the file ends
    /// inside spans the rest of the file, so it is reported at its opening
    /// quote.
    #[cold]
    #[inline(never)]
    fn lex_error(&self, span: Span, error: LexErr) -> ! {
        let span = match error {
            LexErr::UnterminatedString => Span {
                start: span.start,
                end: span.start + 1,
            },
            // An escape is reported where it is written, unless the string
            // came out of a macro, whose errors sit at the invocation.
            LexErr::UnknownEscape { at, escaped } if self.span_override.is_none() => Span {
                start: span.start + at,
                end: span.start + at + 1 + escaped.len_utf8() as u32,
            },
            LexErr::MalformedEscape { at, len, .. } if self.span_override.is_none() => Span {
                start: span.start + at,
                end: span.start + at + len,
            },
            _ => span,
        };
        self.error(span, lex_err(error))
    }
    /// Opens one nesting level for the construct starting at `span`, or raises
    /// [`ParserErr::NestingTooDeep`] at it. Pair with [`Parser::leave`].
    #[inline(always)]
    fn enter(&mut self, span: Span) {
        if self.nesting >= MAX_NESTING_DEPTH {
            cold_path();
            self.error(span, ParserErr::NestingTooDeep);
        }
        self.nesting += 1;
    }
    #[inline(always)]
    const fn leave(&mut self) {
        self.nesting -= 1;
    }
    #[inline(always)]
    fn next_token(&mut self) -> (Token<'a>, Span) {
        if let Some(span) = self.pending_gt.take() {
            let span = self.placed(span);
            self.last_token_end = span.end as usize;
            return (Token::OpSup, span);
        }
        let t = self.input.next().unwrap_or_else(
            #[cold]
            || {
                self.error(self.eof_span(), ParserErr::UnexpectedEOF);
            },
        );
        let span = self.placed((t.1.start, t.1.end).into());
        self.last_token_end = span.end as usize;
        (
            t.0.unwrap_or_else(
                #[cold]
                |e| self.lex_error(span, e),
            ),
            span,
        )
    }
    #[inline(always)]
    fn peek_token(&mut self) -> Token<'a> {
        if self.pending_gt.is_some() {
            return Token::OpSup;
        }
        let Some((t, start, end)) = self
            .input
            .peek()
            .map(|(t, span)| (*t, span.start, span.end))
        else {
            self.error(self.eof_span(), ParserErr::UnexpectedEOF);
        };
        t.unwrap_or_else(
            #[cold]
            |e| self.lex_error(self.placed((start, end).into()), e),
        )
    }
    #[inline(always)]
    fn peek_token_span(&mut self) -> Span {
        if let Some(span) = self.pending_gt {
            return self.placed(span);
        }
        let Some((_, start, end)) = self
            .input
            .peek()
            .map(|(t, span)| (*t, span.start, span.end))
        else {
            self.error(self.eof_span(), ParserErr::UnexpectedEOF);
        };
        self.placed(Span {
            start: start as u32,
            end: end as u32,
        })
    }
    #[inline(always)]
    fn peek_token_opt(&mut self) -> Option<Token<'a>> {
        if self.pending_gt.is_some() {
            return Some(Token::OpSup);
        }
        let (t, start, end) = self
            .input
            .peek()
            .map(|(t, span)| (*t, span.start, span.end))?;
        Some(t.unwrap_or_else(
            #[cold]
            |e| self.lex_error(self.placed((start, end).into()), e),
        ))
    }
    #[inline(always)]
    fn peek_token_opt_span(&mut self) -> Option<Span> {
        if let Some(span) = self.pending_gt {
            return Some(self.placed(span));
        }
        let span = self
            .input
            .peek()
            .map(|x| (x.1.start as u32, x.1.end as u32).into())?;
        Some(self.placed(span))
    }
    #[inline(always)]
    fn next_token_expect(&mut self, expected: Token, msg: &'static str) -> Span {
        let (next_token, span) = self.next_token();
        if next_token != expected {
            self.error(span, ParserErr::UnexpectedToken(expected, next_token, msg));
        }
        span
    }
    /// Reads the `>` that closes a type-argument or type-parameter list.
    ///
    /// The two closing `>` of `Box<Box<int>>` lex as one `>>`, the shift
    /// operator, because the lexer reads the longest token it can and knows
    /// nothing of where it stands. The inner list takes the first half here and
    /// leaves the second for the list around it.
    fn next_type_list_close(&mut self, msg: &'static str) -> Span {
        if self.peek_token_opt() == Some(Token::OpShr) {
            let (_, span) = self.next_token();
            let middle = span.start + 1;
            self.pending_gt = Some((middle, span.end).into());
            self.last_token_end = middle as usize;
            return (span.start, middle).into();
        }
        self.next_token_expect(Token::OpSup, msg)
    }
    #[inline(always)]
    fn next_token_expect_closer(
        &mut self,
        opener: Token,
        opener_span: Span,
        expected_closer: Token,
    ) -> u32 {
        if let Some(t) = self.peek_token_opt() {
            if t == expected_closer {
                self.next_token().1.end
            } else {
                let span = self.peek_token_span();
                error_unclosed_delimiter(
                    self,
                    opener,
                    opener_span,
                    expected_closer,
                    Some((t, span)),
                );
            }
        } else {
            error_unclosed_delimiter(self, opener, opener_span, expected_closer, None);
        }
    }
    #[inline(never)]
    #[cold]
    pub fn throw_parser_err<'b, F: Fn() -> Report<'b, (&'b str, core::ops::Range<usize>)>>(
        &self,
        report: F,
        span: Span,
        message: &str,
        code: &str,
    ) -> ! {
        if crate::errors::diagnostics_enabled() {
            crate::errors::emit_diagnostic(
                self.ctx.src.filename.as_str(),
                (span.start as usize)..(span.end as usize),
                crate::errors::strip_ansi(message),
                code,
            );
        }
        let report = report();

        let _ = report.write(
            (
                self.ctx.src.filename.as_str(),
                ariadne::Source::from(self.ctx.src.contents.as_str()),
            ),
            candela_vm::captured_output::stderr(),
        );

        crash();
    }
}

// Call after DoubleColon is skipped
// Returns end
fn parse_namespace(parser: &mut Parser<'_>, initial: SmolStr) -> (Box<[SmolStr]>, u32) {
    let mut namespace: Vec<SmolStr> = Vec::with_capacity(2);
    namespace.push(initial);
    let end = extend_namespace(parser, &mut namespace);
    (Box::from(namespace), end)
}

/// Reads the segments behind a `::` that is already consumed, appending each to
/// `namespace` and answering where the last one ends. A path whose middle
/// segment carries type arguments (`g::Slot<int>::Filled`) comes through here
/// twice, once for each side of the list.
fn extend_namespace(parser: &mut Parser<'_>, namespace: &mut Vec<SmolStr>) -> u32 {
    let mut end: u32;
    loop {
        let (next_token, span) = parser.next_token();
        if let Token::Identifier(i) = next_token {
            namespace.push(SmolStr::new(i));
            end = span.end;
        } else {
            cold_path();
            parser.error(
                span,
                ParserErr::UnexpectedToken(
                    Token::Identifier(""),
                    next_token,
                    "Wrong namespace syntax",
                ),
            );
        }
        if parser.peek_token() == Token::DoubleColon {
            // Consume the separator so the next turn of the loop reads the
            // segment behind it. Without this the loop takes the `::` itself
            // for a segment, which caps a path at two of them.
            parser.next_token();
            continue;
        }
        return end;
    }
}

// Must be called after LParen is skipped
fn parse_args(parser: &mut Parser<'_>) -> (Box<[Expr]>, Box<[Span]>, u32) {
    let mut args = Vec::with_capacity(4);
    let mut arg_markers: Vec<Span> = Vec::with_capacity(4);
    loop {
        if parser.peek_token() == Token::RParen {
            let mut end = parser.next_token().1.end;
            // `xs.each() fn(x) { ... }`: a closure right after the closing
            // parenthesis is the argument of the callee's last parameter.
            if parser.peek_token_opt() == Some(Token::Function)
                && second_token_is(parser, Token::LParen)
            {
                let start = parser.peek_token_span().start;
                let closure = term::parse_term(parser, true);
                end = parser.last_token_end as u32;
                args.push(Expr::NamedArg(
                    SmolStr::new_static(TRAILING_ARG),
                    Box::new(closure),
                    (start, end).into(),
                ));
                arg_markers.push((start, end).into());
            }
            return (Box::from(args), Box::from(arg_markers), end);
        }
        let arg_start: u32 = parser.peek_token_span().start;
        // `name: value` passes an argument by the parameter's name. Positional
        // arguments come first.
        let mut ahead = parser.input.clone().map(|(t, _)| t.ok());
        if let (Some(Some(Token::Identifier(name))), Some(Some(Token::Colon))) =
            (ahead.next(), ahead.next())
        {
            let name_span = parser.next_token().1;
            parser.next_token();
            let value = parse_expr(parser);
            args.push(Expr::NamedArg(
                SmolStr::new(name),
                Box::new(value),
                name_span,
            ));
        } else {
            let arg = parse_expr(parser);
            if matches!(args.last(), Some(Expr::NamedArg(..))) {
                cold_path();
                parser.error(
                    (arg_start, parser.last_token_end as u32).into(),
                    ParserErr::PositionalAfterNamed,
                );
            }
            args.push(arg);
        }
        arg_markers.push((arg_start, parser.peek_token_span().start).into());
        if parser.peek_token() == Token::Comma {
            parser.next_token();
        } else if !(parser.peek_token() == Token::RParen) {
            cold_path();
            let span = parser.peek_token_span();
            parser.error(span, ParserErr::ArgumentsMissingCommaSeparator);
        }
    }
}

/// Expands one `name!( ... )` invocation and parses what the expander returned
/// in its place. `span` covers the whole invocation.
fn expand_macro(parser: &Parser<'_>, region: MacroToken<'_>, span: Span) -> Expr {
    let statement = parser.macro_statement.take();
    let Some(body) = region.body else {
        cold_path();
        parser.error(span, ParserErr::UnterminatedMacroRegion(region.name));
    };
    // Code a `@cfg` drops is never compiled, so what the macro would expand
    // to does not matter, and the expander may not exist in this build.
    if parser.inactive > 0 {
        return Expr::Null;
    }
    let declared = parser.macros.borrow().get(region.name).cloned();
    if let Some(def) = declared {
        return expand_declared(parser, &def, region.name, body, span, statement);
    }
    if declared_below(parser, region.name, span) {
        cold_path();
        parser.error(span, ParserErr::MacroDeclaredBelow(region.name));
    }
    // Held until this expansion is parsed, so a macro reached through a chain
    // of other macros counts the whole chain. At the cap `span` is already the
    // outermost invocation, which is the one the reader wrote.
    let Some(_level) = macros::Depth::enter() else {
        parser.error(span, ParserErr::MacroRecursionLimit(region.name));
    };
    match macros::expand(region.name, body) {
        Expansion::Text(expansion) => {
            parse_expansion(parser, region.name, &expansion, span, statement)
        }
        Expansion::Null => Expr::Null,
        Expansion::Unknown => {
            cold_path();
            parser.error(span, ParserErr::UnknownMacro(region.name));
        }
        Expansion::Failed(error) => {
            cold_path();
            // `name!(` is the name plus two characters, all ASCII, so the body
            // starts that many bytes into the invocation.
            let body_start = span.start + region.name.len() as u32 + 2;
            let error_span = match error.offset {
                Some(offset) => {
                    let start = body_start + (offset.min(body.len()) as u32);
                    (start, (start + 1).min(body_start + body.len() as u32)).into()
                }
                None => span,
            };
            parser.error(
                error_span,
                ParserErr::MacroExpansionFailed(region.name, error.message),
            );
        }
    }
}

/// Expands `module::name!( ... )`, a macro reached through the name an import
/// bound its module under.
fn expand_macro_path(
    parser: &Parser<'_>,
    module: &str,
    region: MacroToken<'_>,
    span: Span,
) -> Expr {
    let statement = parser.macro_statement.take();
    let Some(body) = region.body else {
        cold_path();
        parser.error(span, ParserErr::UnterminatedMacroRegion(region.name));
    };
    if parser.inactive > 0 {
        return Expr::Null;
    }
    let path = format!("{module}::{}", region.name);
    let declared = parser.macros.borrow().get(path.as_str()).cloned();
    let Some(def) = declared else {
        cold_path();
        parser.error(span, ParserErr::UnknownMacroPath(path));
    };
    expand_declared(parser, &def, region.name, body, span, statement)
}

/// Expands a use of a macro the program declares and parses the result in
/// its place.
fn expand_declared(
    parser: &Parser<'_>,
    def: &MacroDef,
    name: &str,
    body: &str,
    span: Span,
    statement: bool,
) -> Expr {
    let Some(_level) = macros::Depth::enter() else {
        parser.error(span, ParserErr::MacroRecursionLimit(name));
    };
    let text = declared_macros::expand(def, body).unwrap_or_else(|message| {
        cold_path();
        parser.error(span, ParserErr::MacroNoMatch(def.usage(), message));
    });
    // An expansion inside another is part of the outer one's text.
    if parser.span_override.is_none() {
        macros::record_expansion(&parser.ctx.src.filename, span, &text);
    }
    parse_expansion(parser, name, &text, span, statement)
}

/// Whether the file declares a macro `name` after `span`, where a use above
/// it cannot reach it.
fn declared_below(parser: &Parser<'_>, name: &str, span: Span) -> bool {
    let rest = parser
        .ctx
        .src
        .contents
        .get(span.end as usize..)
        .unwrap_or("");
    let mut from = 0;
    while let Some(at) = rest[from..].find("macro") {
        let after = rest[from + at + 5..].trim_start();
        if let Some(tail) = after.strip_prefix(name)
            && tail.trim_start().starts_with('(')
        {
            return true;
        }
        from += at + 5;
    }
    false
}

/// Parses `expansion` as a single expression, placed at the macro invocation
/// `span`. The expanded text is not in any file, so every span it produces is
/// the invocation's own; a program compiled from it reports against the macro
/// the reader wrote, not against text they cannot see.
fn parse_expansion(
    parser: &Parser<'_>,
    macro_name: &str,
    expansion: &str,
    span: Span,
    statement: bool,
) -> Expr {
    let mut sub = Parser {
        input: Token::lexer_with_extras(expansion, true)
            .spanned()
            .peekable(),
        ctx: ParserCtx {
            src: parser.ctx.src,
            cfg: parser.ctx.cfg,
        },
        last_token_end: span.end as usize,
        span_override: Some(span),
        nesting: parser.nesting,
        pending_gt: None,
        inactive: parser.inactive,
        loops: parser.loops,
        param_lets: Vec::new(),
        part_uses: Vec::new(),
        impl_on: None,
        impl_uses: Vec::new(),
        consts: Vec::new(),
        macros: Rc::clone(&parser.macros),
        declared_macros: Vec::new(),
        macro_statement: std::cell::Cell::new(false),
    };
    // A block, an `if`, a `match` or a loop standing as a whole statement
    // runs as one, and needs no value.
    let expr = match sub.peek_token_opt() {
        Some(Token::LBrace) if statement => {
            Expr::EvalBlock(Box::from(blocks::parse_block_in(&mut sub, Tail::Value).0))
        }
        Some(Token::If | Token::Match | Token::While | Token::For | Token::Loop) if statement => {
            parse_statement(&mut sub, Tail::No).map_or(Expr::Null, |(e, _)| e)
        }
        _ => parse_expr(&mut sub),
    };
    if sub.peek_token_opt().is_some() {
        cold_path();
        sub.error(span, ParserErr::MacroExpansionTrailingTokens(macro_name));
    }
    expr
}

/// The kinds `src` names in `catch "kind"` clauses, and its other strings.
///
/// Each kind comes with where it is written. A kind no other string literal
/// spells and no built-in error carries is one nothing in the program can
/// raise.
#[must_use]
pub fn catch_kinds_and_strings(src: &str) -> (Vec<(SmolStr, Span)>, Vec<SmolStr>) {
    let mut kinds = Vec::new();
    let mut strings = Vec::new();
    let mut after_catch = false;
    for (token, range) in Token::lexer(src).spanned() {
        match token {
            Ok(Token::String(s)) if after_catch => {
                kinds.push((
                    lexer::parse_string(s),
                    (range.start as u32, range.end as u32).into(),
                ));
            }
            Ok(Token::String(s)) => strings.push(lexer::parse_string(s)),
            _ => {}
        }
        after_catch = matches!(token, Ok(Token::Catch));
    }
    (kinds, strings)
}

/// Whether the block being read may end in an expression with no `;`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tail {
    /// It may not: every statement ends in `;` or a block.
    No,
    /// A block used as a value, whose last expression is its value.
    Value,
    /// A function body, which hands back its value with `return` instead.
    /// An expression there with no `;` is reported as such.
    FnBody,
}

/// How a block's last statement ends it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockEnd {
    /// An expression with no `;`, the block's value; carries where the `;`
    /// would go.
    Value(u32),
    /// `return`, `throw`, `break` or `continue`, or a statement whose every
    /// way through ends in one: control never reaches the block's end.
    Jump,
    /// Any other statement, or none.
    Statement,
}

impl BlockEnd {
    /// How a statement that is not a value ends a block.
    fn of(statement: &Expr) -> Self {
        if statement.diverges() {
            Self::Jump
        } else {
            Self::Statement
        }
    }
}

/// Reads one statement and how it ends the block. In a block used as a value
/// (`tail` is [`Tail::Value`]) the last statement may be its value.
fn parse_statement(parser: &mut Parser<'_>, tail: Tail) -> Option<(Expr, BlockEnd)> {
    let mut token = parser.peek_token_opt()?;
    // A statement a `@cfg` turns off is parsed and dropped, and the statement
    // after it stands in its place.
    while token == Token::At {
        let (active, uses) = parse_attributes(parser);
        if let Some(first) = uses.first() {
            cold_path();
            parser.error(first.span, ParserErr::AttributeWrongTarget);
        }
        if matches!(parser.peek_token_opt(), None | Some(Token::RBrace)) {
            cold_path();
            let span = parser
                .peek_token_opt_span()
                .unwrap_or_else(|| parser.eof_span());
            parser.error(span, ParserErr::AttributeWithoutItem);
        }
        if active {
            return parse_statement(parser, tail);
        }
        parser.inactive += 1;
        let _ = parse_statement(parser, Tail::No);
        parser.inactive -= 1;
        token = parser.peek_token_opt()?;
    }
    let t_span = parser.peek_token_span();
    let statement = match token {
        Token::If => return Some(parse_condition_block(parser, t_span.start, tail)),
        Token::Match => return Some(parse_match(parser, tail)),
        Token::LBrace => return Some(parse_eval_block(parser, tail)),
        Token::While => Some(parse_while_block(parser)),
        Token::For => Some(parse_for_loop(parser)),
        // Only `parse_file` accepts a function declaration. Reaching one here
        // means it was written inside a block, where it would otherwise parse
        // and then be dropped without ever being registered.
        // `fn(` opens an anonymous function, an expression.
        Token::Function if second_token_is(parser, Token::LParen) => {
            return Some(parse_line(parser, token, tail));
        }
        Token::Function => {
            cold_path();
            parser.error(t_span, ParserErr::NestedFunctionDeclaration);
        }
        Token::Loop => Some(parse_loop_block(parser)),
        Token::Try => Some(parse_try_catch_block(parser)),
        Token::Struct => Some(local_declaration(parser, parse_struct_declare)),
        Token::Enum => Some(local_declaration(parser, parse_enum_declare)),
        Token::RBrace => None,
        t => {
            parser.macro_statement.set(macro_statement_ahead(parser));
            return Some(parse_line(parser, t, tail));
        }
    };
    statement.map(|statement| {
        let end = BlockEnd::of(&statement);
        (statement, end)
    })
}

/// A struct or an enum declared inside a function, whose fields and variants
/// take no attribute but `@cfg`: a host reads the attributes of top-level
/// declarations only.
fn local_declaration(parser: &mut Parser<'_>, parse: fn(&mut Parser<'_>) -> Expr) -> Expr {
    let before = parser.part_uses.len();
    let declared = parse(parser);
    if let Some((_, uses)) = parser.part_uses.get(before) {
        cold_path();
        parser.error(uses[0].span, ParserErr::AttributeWrongTarget);
    }
    declared
}

/// Whether the statement ahead is one macro use and its `;`: `name!(...);`
/// or `module::name!(...);`.
fn macro_statement_ahead(parser: &Parser<'_>) -> bool {
    let at = |n: usize| parser.input.clone().nth(n).and_then(|(t, _)| t.ok());
    let macro_at = match at(0) {
        Some(Token::Macro(_)) => 0,
        Some(Token::Identifier(_)) if at(1) == Some(Token::DoubleColon) => 2,
        _ => return false,
    };
    matches!(at(macro_at), Some(Token::Macro(_))) && at(macro_at + 1) == Some(Token::SemiColon)
}

fn parse_var_declare(parser: &mut Parser<'_>) -> Expr {
    let (t, let_span) = parser.next_token();
    debug_assert_eq!(t, Token::Let);
    // A name alone binds, whatever its case: `let PI = 3.14;`.
    let pattern = match parser.peek_token() {
        Token::Identifier(name)
            if name != "_"
                && parser
                    .input
                    .clone()
                    .nth(1)
                    .is_some_and(|(t, _)| matches!(t, Ok(Token::Colon | Token::Equals))) =>
        {
            let span = parser.next_token().1;
            Pattern::Bind(SmolStr::new(name), span)
        }
        _ => pattern::parse_pattern(parser, true),
    };
    // `let name: Type = value;` declares the variable's type, and a pattern's
    // the type of the value it takes apart.
    let annotation = if parser.peek_token_opt() == Some(Token::Colon) {
        parser.next_token();
        let start = parser.peek_token_span().start;
        let ty = parse_type(parser);
        Some((ty, Span::from((start, parser.last_token_end as u32))))
    } else {
        None
    };
    parser.next_token_expect(
        Token::Equals,
        "Variable declarations need a '=' to separate the name from the value.",
    );
    let value_start = parser.peek_token_span().start;
    // After a pattern, `else` runs where the pattern does not fit; after a
    // name, it is the value's fallback, `let n = s.parse<int>() else 0;`.
    let var_value = if let Pattern::Bind(..) = pattern {
        parse_expr(parser)
    } else {
        parser_expr::parse_range(parser, true)
    };
    let value_span = Span::from((value_start, parser.last_token_end as u32));
    let annotation = annotation.map(|(ty, span)| LetAnnotation {
        ty,
        span,
        value_span,
    });
    let otherwise = if parser.peek_token_opt() == Some(Token::Else) {
        parser.next_token();
        let (code, end, span) = blocks::parse_block_in(parser, Tail::No);
        if end != BlockEnd::Jump {
            cold_path();
            parser.error(span, ParserErr::LetElseMustLeave);
        }
        Some(Box::from(code))
    } else {
        None
    };
    if let (Pattern::Bind(name, _), None) = (&pattern, &otherwise) {
        return Expr::VarDeclare(name.clone(), Box::new(var_value), annotation.map(Box::new));
    }
    Expr::LetPattern(Box::new(PatternLet {
        span: let_span.extend(pattern.span()),
        pattern,
        value: var_value,
        annotation,
        otherwise,
    }))
}

fn parse_var_assign(input: &mut Parser<'_>, e: Expr, e_start: u32) -> Expr {
    let (t, _) = input.next_token();
    debug_assert_eq!(t, Token::Equals);
    let e_end = input.peek_token_span().end;
    let v_start = input.peek_token_span().start;
    let v = parse_expr(input);
    let v_end = input.peek_token_span().start;
    var_assign(e, v, (e_start, e_end).into(), (v_start, v_end).into())
}

fn parse_op_var_assign(input: &mut Parser<'_>, e: Expr, e_start: u32, op: Token<'_>) -> Expr {
    let operand_end = input.last_token_end as u32;
    let (t, _) = input.next_token();
    debug_assert_eq!(t, op);
    let e_end = input.peek_token_span().end;
    let v_start = input.peek_token_span().start;
    let v = parse_expr(input);
    let v_end = input.last_token_end as u32;
    let op = match op {
        Token::AssignOpAdd => Token::OpAdd,
        Token::AssignOpSub => Token::OpSub,
        Token::AssignOpMul => Token::OpMul,
        Token::AssignOpDiv => Token::OpDiv,
        Token::AssignOpMod => Token::OpMod,
        Token::AssignOpPow => Token::OpPow,
        Token::AssignOpBitAnd => Token::OpBitAnd,
        Token::AssignOpBitOr => Token::Pipe,
        Token::AssignOpBitXor => Token::OpBitXor,
        Token::AssignOpShl => Token::OpShl,
        Token::AssignOpShr => Token::OpShr,
        _ => unsafe { unreachable_unchecked() },
    };
    var_assign(
        e.clone(),
        add_op(
            input,
            op,
            e,
            v,
            (e_start, operand_end).into(),
            (v_start, v_end).into(),
        ),
        (e_start, e_end).into(),
        (v_start, v_end).into(),
    )
}

fn parse_return(input: &mut Parser<'_>) -> Expr {
    let (t, _) = input.next_token();
    debug_assert_eq!(t, Token::Return);
    // A `return` with no value ends at its `;`, or, as a match arm's
    // expression, at the `,` or `}` after it.
    if matches!(
        input.peek_token_opt(),
        Some(Token::SemiColon | Token::Comma | Token::RBrace)
    ) {
        Expr::ReturnVal(Box::new(None))
    } else {
        let e = parse_expr(input);
        Expr::ReturnVal(Box::new(Some(e)))
    }
}

/// `throw kind;`: raises an error of kind `kind`, a string. The statement is
/// kept as a call of `throw`, which is a keyword and so names nothing a
/// program can declare.
fn parse_throw(input: &mut Parser<'_>) -> Expr {
    let (t, throw_span) = input.next_token();
    debug_assert_eq!(t, Token::Throw);
    if input.peek_token_opt() == Some(Token::LParen) {
        cold_path();
        input.error(throw_span, ParserErr::ThrowCall);
    }
    let start = input.peek_token_span().start;
    let kind = parse_expr(input);
    let end = input.last_token_end as u32;
    Expr::FunctionCall(
        Box::new([kind]),
        Box::from([SmolStr::new_static("throw")]),
        throw_span.extend((start, end).into()),
        Box::from([Span::from((start, end))]),
        Box::from([]),
    )
}

/// `return`, `throw`, `break` or `continue`, the statements that leave the
/// code around them, when `peek` starts one. A line and a statement match's
/// expression arm both read them here, so `1 => break,` leaves the loop the
/// way `1 => { break; }` does.
fn parse_jump(input: &mut Parser<'_>, peek: Token<'_>) -> Option<Expr> {
    let (keyword, jump) = match peek {
        Token::Return => return Some(parse_return(input)),
        Token::Throw => return Some(parse_throw(input)),
        Token::Break => ("break", Expr::Break),
        Token::Continue => ("continue", Expr::Continue),
        _ => return None,
    };
    let (_, span) = input.next_token();
    if input.loops == 0 {
        cold_path();
        input.error(span, ParserErr::OutsideLoop(keyword));
    }
    Some(jump)
}

/// Reads a statement that is not a block: a `let`, an assignment, a jump or
/// an expression, with its `;`. As the last statement of a block used as a
/// value (`tail`), an expression or a jump may leave the `;` off.
fn parse_line(input: &mut Parser<'_>, peek: Token<'_>, tail: Tail) -> (Expr, BlockEnd) {
    let start = input.peek_token_span().start;
    let mut is_value = false;
    let line_code = if peek == Token::Let {
        parse_var_declare(input)
    } else if let Some(jump) = parse_jump(input, peek) {
        jump
    } else {
        let e_start = input.peek_token_span().start;
        let e = parse_expr(input);
        let peek_token = input.peek_token_opt();
        match peek_token {
            Some(Token::Equals) => parse_var_assign(input, e, e_start),
            Some(
                op @ (Token::AssignOpAdd
                | Token::AssignOpSub
                | Token::AssignOpMul
                | Token::AssignOpDiv
                | Token::AssignOpMod
                | Token::AssignOpPow
                | Token::AssignOpBitAnd
                | Token::AssignOpBitOr
                | Token::AssignOpBitXor
                | Token::AssignOpShl
                | Token::AssignOpShr),
            ) => parse_op_var_assign(input, e, e_start, op),
            _ => {
                is_value = true;
                e
            }
        }
    };
    let end = BlockEnd::of(&line_code);
    match input.peek_token_opt() {
        Some(Token::SemiColon) => {
            input.next_token();
            (line_code, end)
        }
        Some(Token::RBrace) if tail == Tail::Value && (is_value || end == BlockEnd::Jump) => {
            let at = input.last_token_end as u32;
            let end = if end == BlockEnd::Jump {
                end
            } else {
                BlockEnd::Value(at)
            };
            (line_code, end)
        }
        // `xs.each() fn(x) { ... }` ends in the closure's block, which ends
        // the statement the way the block of an `if` does.
        _ if is_value && ends_in_trailing_block(input, &line_code) => (line_code, end),
        // A function body does not end in its value the way a block used as
        // a value does, so the help names the `return` that hands one back.
        Some(Token::RBrace) if tail == Tail::FnBody && is_value => {
            cold_path();
            let text = &input.ctx.src.contents[start as usize..input.last_token_end];
            let help = format!(
                "All statements end with a ';'. To hand the value back, write {}",
                blue(format_args!("return {text};"))
            );
            error_missing_semicolon_at(input, input.last_token_end as u32, Some(&help));
        }
        _ => error_missing_semicolon(input),
    }
}

#[cold]
#[inline(never)]
fn error_unclosed_delimiter(
    parser: &Parser<'_>,
    opener_token: Token,
    opener_span: Span,
    expected_closer_token: Token,
    end: Option<(Token, Span)>,
) -> ! {
    let message = if let Some((actual_closer_token, _)) = end {
        format!(
            "This {opener_token} is never closed: expected {expected_closer_token} but found {actual_closer_token}"
        )
    } else {
        format!(
            "This {opener_token} is never closed: expected {expected_closer_token} but the file ends here"
        )
    };
    parser.throw_parser_err(
        || {
            let mut report = build_report(
                ariadne::ReportKind::Error,
                (parser.ctx.src.filename.as_str(), opener_span.into()),
            )
            .with_message("Unclosed delimiter")
            .with_label(
                Label::new((parser.ctx.src.filename.as_str(), opener_span.into()))
                    .with_message(format_args!("This {opener_token} is never closed"))
                    .with_color(ariadne::Color::Red),
            );

            if let Some((actual_closer_token, actual_closer_token_span)) = end {
                report = report.with_label(
                    Label::new((
                        parser.ctx.src.filename.as_str(),
                        actual_closer_token_span.into(),
                    ))
                    .with_message(format_args!(
                        "Expected {expected_closer_token} but found {actual_closer_token}"
                    ))
                    .with_color(ariadne::Color::Red),
                );
            } else {
                report = report
                    .with_label(
                        Label::new((parser.ctx.src.filename.as_str(), parser.eof_span().into()))
                            .with_message(format_args!(
                                "Expected {expected_closer_token} but the file ends here"
                            ))
                            .with_color(ariadne::Color::Red),
                    )
                    .with_help(format_args!(
                        "Add a {} here to close it",
                        blue(expected_closer_token)
                    ));
            }

            report.finish()
        },
        opener_span,
        &message,
        "unclosed_delimiter",
    )
}

/// Whether `e`, just read, is a call whose last argument is a closure after
/// the parentheses with a `{ ... }` body.
fn ends_in_trailing_block(parser: &Parser<'_>, e: &Expr) -> bool {
    let (Expr::FunctionCall(args, ..)
    | Expr::ObjFunctionCall(_, args, ..)
    | Expr::CallValue(_, args, ..)) = e
    else {
        return false;
    };
    matches!(args.last(), Some(Expr::NamedArg(name, ..)) if name == TRAILING_ARG)
        && parser.ctx.src.contents.as_bytes()[..parser.last_token_end].ends_with(b"}")
}

#[cold]
#[inline(never)]
fn error_missing_semicolon(parser: &Parser<'_>) -> ! {
    error_missing_semicolon_at(parser, parser.last_token_end as u32, None)
}

/// Reports a statement that ends at `at` with no `;` after it.
#[cold]
#[inline(never)]
fn error_missing_semicolon_at(parser: &Parser<'_>, at: u32, help: Option<&str>) -> ! {
    let span: Span = (at, at).into();
    let at = at as usize;
    parser.throw_parser_err(
        || {
            build_report(
                ariadne::ReportKind::Error,
                (parser.ctx.src.filename.as_str(), (at..at)),
            )
            .with_message("Missing semicolon")
            .with_label(
                Label::new((parser.ctx.src.filename.as_str(), (at..at)))
                    .with_message(format_args!("Add a {} here", blue(';')))
                    .with_color(ariadne::Color::Blue),
            )
            .with_help(help.unwrap_or("All statements end with a ';'"))
            .finish()
        },
        span,
        "Missing semicolon",
        "missing_semicolon",
    )
}

/// Reads the statements of a block up to its `}`, and how the last one ends
/// it.
fn parse_code(input: &mut Parser<'_>, tail: Tail) -> (Vec<Expr>, BlockEnd) {
    let mut output: Vec<Expr> = Vec::with_capacity(4);
    let mut end = BlockEnd::Statement;
    while let Some((e, e_end)) = parse_statement(input, tail) {
        // Only the last statement can leave the `;` off.
        if let BlockEnd::Value(at) = end {
            cold_path();
            error_missing_semicolon_at(input, at, None);
        }
        end = e_end;
        output.push(e);
    }
    (output, end)
}

fn parse_file_import(parser: &mut Parser<'_>, exported: Option<Span>) -> Expr {
    let (t, Span { start, end: _ }) = parser.next_token();
    debug_assert_eq!(t, Token::Import);
    let start = exported.map_or(start, |span| span.start);
    let (next_token, span) = parser.next_token();
    // One import form: a quoted path.
    //   * A path ending in `.cdl` is a file import, resolved next to the
    //     importing file (with the shipped library directory as fallback).
    //   * A path with no extension is a library import: the resolver appends
    //     `.cdl` and looks it up in the shipped library directory only
    //     (`import "std/string";` -> `std/string.cdl`).
    let (path, is_logical, mut end) = if let Token::String(s) = next_token {
        let raw = parse_string(s);
        if raw.ends_with(".cdl") {
            (raw, false, span.end)
        } else {
            let last_segment = raw.rsplit(['/', '\\']).next().unwrap_or(raw.as_str());
            if last_segment.contains('.') {
                cold_path();
                parser.error(span, ParserErr::ImportPathBadExtension);
            }
            let mut with_ext = String::with_capacity(raw.len() + 4);
            with_ext.push_str(raw.as_str());
            with_ext.push_str(".cdl");
            (SmolStr::new(&with_ext), true, span.end)
        }
    } else if let Token::Identifier(first) = next_token {
        // The old namespaced form (`import std::string;`) parses far enough to
        // suggest the exact replacement, then errors.
        let mut segments = String::from(first);
        let mut end = span.end;
        while parser.peek_token_opt() == Some(Token::DoubleColon) {
            parser.next_token();
            let (seg_token, seg_span) = parser.next_token();
            if let Token::Identifier(seg) = seg_token {
                segments.push('/');
                segments.push_str(seg);
                end = seg_span.end;
            } else {
                break;
            }
        }
        cold_path();
        parser.error(
            (span.start, end).into(),
            ParserErr::LegacyNamespacedImport(segments),
        );
    } else {
        cold_path();
        parser.error(
            span,
            ParserErr::UnexpectedToken(
                Token::String(""),
                next_token,
                "An import is a quoted path: import \"./local.cdl\"; for a file, import \"std/string\"; for a library.",
            ),
        );
    };
    let mut binding = if parser.peek_token_opt() == Some(Token::As) {
        parser.next_token();
        let (next_token, span) = parser.next_token();
        let alias = if let Token::Identifier(id) = next_token {
            SmolStr::new(id)
        } else {
            cold_path();
            parser.error(
                span,
                ParserErr::UnexpectedToken(
                    Token::Identifier(""),
                    next_token,
                    "Module aliases must be identifiers.",
                ),
            );
        };
        end = span.end;
        Some(ImportBinding::Namespace(alias))
    } else {
        None
    };
    if parser.peek_token_opt() == Some(Token::LBrace) {
        let brace = parser.peek_token_span();
        if binding.is_some() {
            cold_path();
            parser.error(brace, ParserErr::ImportAliasWithItems);
        }
        parser.next_token();
        let mut items: Vec<(SmolStr, Span)> = Vec::new();
        // `{ * }` is refused, naming the two spellings that bring items in.
        if parser.peek_token() == Token::OpMul {
            cold_path();
            let star = parser.peek_token_span();
            parser.error(star, ParserErr::GlobImport);
        }
        loop {
            let (token, span) = parser.next_token();
            match token {
                Token::RBrace => {
                    end = span.end;
                    break;
                }
                Token::Identifier(name) => {
                    items.push((SmolStr::new(name), span));
                    match parser.next_token() {
                        (Token::Comma, _) => {}
                        (Token::RBrace, span) => {
                            end = span.end;
                            break;
                        }
                        (other, span) => {
                            cold_path();
                            parser.error(
                                span,
                                ParserErr::UnexpectedToken(
                                    Token::RBrace,
                                    other,
                                    "Items in an import are names separated by commas: import \"std/assert\" { eq, ne };",
                                ),
                            );
                        }
                    }
                }
                other => {
                    cold_path();
                    parser.error(
                        span,
                        ParserErr::UnexpectedToken(
                            Token::Identifier(""),
                            other,
                            "Items in an import are names separated by commas: import \"std/assert\" { eq, ne };",
                        ),
                    );
                }
            }
        }
        if items.is_empty() {
            cold_path();
            parser.error((brace.start, end).into(), ParserErr::ImportItemsEmpty);
        }
        binding = Some(ImportBinding::Items(items.into_boxed_slice()));
    }
    // An `export import` passes on what it brings in, so it has to bring
    // items in rather than bind a name.
    if exported.is_some() && !matches!(binding, Some(ImportBinding::Items(_))) {
        cold_path();
        parser.error((start, end).into(), ParserErr::ExportImportWithoutItems);
    }
    // With neither, the module is bound under the last segment of its path:
    // `std/json` binds `json`, `./geometry.cdl` binds `geometry`.
    let binding = binding.unwrap_or_else(|| {
        let segment = module_name(&path);
        if !is_identifier(segment) {
            cold_path();
            parser.error(
                (start, end).into(),
                ParserErr::ImportNameNotIdentifier(segment.to_owned()),
            );
        }
        ImportBinding::Namespace(SmolStr::new(segment))
    });
    parser.next_token_expect(
        Token::SemiColon,
        "Import statements must end with a semicolon",
    );
    if parser.inactive == 0 {
        bind_imported_macros(parser, &path, is_logical, &binding, (start, end).into());
    }
    Expr::ImportFile(
        path,
        binding,
        is_logical,
        (start, end).into(),
        exported.is_some(),
    )
}

/// Puts the macros the imported module offers in the file's scope: behind
/// the module's name, or by name for the ones an item list names.
fn bind_imported_macros(
    parser: &Parser<'_>,
    path: &str,
    is_logical: bool,
    binding: &ImportBinding,
    span: Span,
) {
    let Some(offered) = macros::module_macros(path, is_logical) else {
        return;
    };
    match binding {
        ImportBinding::Namespace(module) => {
            for def in offered.iter() {
                bind_macro(
                    parser,
                    SmolStr::new(format!("{module}::{}", def.name)),
                    Rc::clone(def),
                    span,
                );
            }
        }
        ImportBinding::Items(items) => {
            for (item, item_span) in items {
                if let Some(def) = offered.iter().find(|def| def.name == *item) {
                    bind_macro(parser, item.clone(), Rc::clone(def), *item_span);
                }
            }
        }
    }
}

/// The name an import binds its module under when it says no other: the last
/// segment of the path, without the `.cdl` the file name ends in.
#[must_use]
pub fn module_name(path: &str) -> &str {
    let last = path.rsplit(['/', '\\']).next().unwrap_or(path);
    last.strip_suffix(".cdl").unwrap_or(last)
}

/// Whether `text` is one name a program can write: a single identifier token,
/// so neither a keyword nor something with a `-` in it.
fn is_identifier(text: &str) -> bool {
    let mut lexer = Token::lexer(text);
    matches!(lexer.next(), Some(Ok(Token::Identifier(_)))) && lexer.next().is_none()
}

fn parse_type(parser: &mut Parser<'_>) -> TypeExpr {
    let span = parser.peek_token_span();
    parser.enter(span);
    let t = parse_type_inner(parser);
    parser.leave();
    t
}

fn parse_type_inner(parser: &mut Parser<'_>) -> TypeExpr {
    let t = parse_atomic_type(parser);
    if parser.peek_token() == Token::Pipe {
        let mut poly = Vec::with_capacity(2);
        poly.push(t);
        while parser.peek_token() == Token::Pipe {
            parser.next_token();
            poly.push(parse_atomic_type(parser));
        }
        TypeExpr::Union(poly.into_boxed_slice())
    } else {
        t
    }
}

fn parse_atomic_type(parser: &mut Parser<'_>) -> TypeExpr {
    let (next_token, span) = parser.next_token();
    let mut t = if next_token == Token::Function {
        // `fn(A, B) -> R`: a position that holds a function of that shape. The
        // return type runs to the end of the type, so the `[]` in
        // `fn(int) -> int[]` belongs to it; parenthesise the whole type to make
        // a list of functions.
        parser.next_token_expect(
            Token::LParen,
            "A function type needs a parameter list: fn(int, int) -> int",
        );
        let mut args: Vec<TypeExpr> = Vec::new();
        while parser.peek_token() != Token::RParen {
            args.push(parse_type(parser));
            if parser.peek_token() == Token::Comma {
                parser.next_token();
            } else {
                break;
            }
        }
        parser.next_token_expect(Token::RParen, "Unmatched '(' in a function type");
        let return_type = if parser.peek_token() == Token::Arrow {
            parser.next_token();
            Some(parse_type(parser))
        } else {
            None
        };
        TypeExpr::Fn(Box::new(FnTypeExpr {
            args: args.into_boxed_slice(),
            return_type,
            span: (span.start, parser.last_token_end as u32).into(),
        }))
    } else if next_token == Token::LParen {
        // A parenthesised type, which is what puts a function type under a
        // list suffix: `(fn(int) -> int)[]`. With a comma it is a tuple type,
        // `(int, string)`, the generic struct every tuple of that size
        // instantiates. Empty, `()`, it is the type of no value.
        let inner = if parser.peek_token() == Token::RParen {
            TypeExpr::Identifier(SmolStr::new_static("()"), span)
        } else {
            parse_type(parser)
        };
        if parser.peek_token() == Token::Comma {
            let mut args = vec![inner];
            while parser.peek_token() == Token::Comma {
                let comma = parser.next_token().1;
                if parser.peek_token() == Token::RParen {
                    if args.len() == 1 {
                        cold_path();
                        parser.error(comma, ParserErr::TupleOfOne);
                    }
                    break;
                }
                args.push(parse_type(parser));
            }
            parser.next_token_expect(Token::RParen, "Unmatched '(' in a type");
            TypeExpr::Generic(Box::new(GenericType {
                namespace: Box::from([]),
                name: tuple_name(args.len()),
                args: args.into_boxed_slice(),
                span: (span.start, parser.last_token_end as u32).into(),
            }))
        } else {
            parser.next_token_expect(Token::RParen, "Unmatched '(' in a type");
            inner
        }
    } else if next_token == Token::LBrace {
        let key_t = parse_type(parser);
        parser.next_token_expect(
            Token::Colon,
            "A colon must separate key and value types in map types",
        );
        let value_t = parse_type(parser);
        parser.next_token_expect(Token::RBrace, "Unmatched '{'");
        TypeExpr::Map(Box::new(key_t), Box::new(value_t))
    } else if let Token::Identifier(i) = next_token {
        if parser.peek_token() == Token::DoubleColon {
            parser.next_token();
            let (path, end) = parse_namespace(parser, SmolStr::new(i));
            // A generic type a module declares carries its arguments on the
            // name at the end of the path, `g::Slot<int>`, the same place a
            // name written on its own carries them. What is left of the path
            // is the module it comes from.
            if parser.peek_token() == Token::OpInf {
                let mut path = path.into_vec();
                let name = path.pop().unwrap_or_else(|| SmolStr::new(i));
                let args = parse_type_args(parser);
                TypeExpr::Generic(Box::new(GenericType {
                    namespace: Box::from(path),
                    name,
                    args,
                    span: (span.start, parser.last_token_end as u32).into(),
                }))
            } else {
                TypeExpr::NamespacedIdentifier(path, (span.start, end).into())
            }
        } else if parser.peek_token() == Token::OpInf {
            // A generic type applied to its arguments. A type position is never
            // ambiguous, so this needs no lookahead: `<` here can only open a
            // type-argument list.
            let args = parse_type_args(parser);
            TypeExpr::Generic(Box::new(GenericType {
                namespace: Box::from([]),
                name: SmolStr::new(i),
                args,
                span: (span.start, parser.last_token_end as u32).into(),
            }))
        } else {
            TypeExpr::Identifier(SmolStr::new(i), span)
        }
    } else {
        cold_path();
        parser.error(
            span,
            ParserErr::UnexpectedToken(Token::Identifier(""), next_token, "Invalid type"),
        );
    };
    // `T[]` is a list of `T`, and `T?` an `Option<T>`; both read left to
    // right, so `int?[]` is a list of options and `int[]?` an optional list.
    loop {
        match parser.peek_token_opt() {
            Some(Token::LBracket) => {
                parser.next_token();
                parser.next_token_expect(Token::RBracket, "Unmatched '['");
                t = TypeExpr::Array(Box::new(t));
            }
            Some(Token::Question) => {
                let question = parser.next_token().1;
                t = optional_type(t, question);
            }
            // `T!E`: a `Result<T, E>`.
            Some(Token::OpNot) => {
                let bang = parser.next_token().1;
                let error = parse_atomic_type(parser);
                t = TypeExpr::Generic(Box::new(GenericType {
                    namespace: Box::from([]),
                    name: SmolStr::new_static("Result"),
                    args: Box::from([t, error]),
                    span: bang,
                }));
            }
            _ => break,
        }
    }
    t
}

/// `T?`: the type `Option<T>`, written where `?` follows `T` at `question`.
fn optional_type(t: TypeExpr, question: Span) -> TypeExpr {
    TypeExpr::Generic(Box::new(GenericType {
        namespace: Box::from([]),
        name: SmolStr::new_static("Option"),
        args: Box::from([t]),
        span: question,
    }))
}

/// Walks a copy of the token stream to decide whether the `<` an identifier is
/// followed by opens a type-argument list or is a comparison.
///
/// `a < b` and `a < b && c > d` are comparisons and must stay comparisons, so
/// the walk accepts only well-formed type tokens and commits only when the list
/// closes with `>` immediately followed by `(` (a call), `{` (a struct literal,
/// where one is allowed) or `::` (a variant of a generic enum). It reports by
/// returning: the parser cannot fail and retry, so a walk that raised an error
/// would abort the compile over an ordinary comparison.
struct TypeArgScan<'a> {
    input: TokenIter<'a>,
    /// The second half of a `>>` the walk has already read. See
    /// [`Parser::next_type_list_close`], which splits the same token when the
    /// list is parsed for real.
    pending_gt: bool,
}

impl<'a> TypeArgScan<'a> {
    fn peek(&mut self) -> Option<Token<'a>> {
        if self.pending_gt {
            return Some(Token::OpSup);
        }
        self.input.peek().and_then(|(t, _)| t.ok())
    }

    fn eat(&mut self, expected: Token<'a>) -> bool {
        if self.peek() == Some(expected) {
            if self.pending_gt {
                self.pending_gt = false;
            } else {
                self.input.next();
            }
            true
        } else {
            false
        }
    }

    /// The `>` that closes a list, which is the first half of a `>>` where two
    /// lists close at once.
    fn eat_gt(&mut self) -> bool {
        if self.eat(Token::OpSup) {
            return true;
        }
        if self.peek() == Some(Token::OpShr) {
            self.input.next();
            self.pending_gt = true;
            return true;
        }
        false
    }

    fn identifier(&mut self) -> bool {
        if matches!(self.peek(), Some(Token::Identifier(_))) {
            self.input.next();
            true
        } else {
            false
        }
    }

    /// `<Type, Type, ...>`, the `<` included.
    fn args(&mut self) -> bool {
        if !self.eat(Token::OpInf) {
            return false;
        }
        loop {
            if !self.type_expr() {
                return false;
            }
            if !self.eat(Token::Comma) {
                return self.eat_gt();
            }
        }
    }

    fn type_expr(&mut self) -> bool {
        loop {
            if !self.atomic_type() {
                return false;
            }
            if !self.eat(Token::Pipe) {
                return true;
            }
        }
    }

    fn atomic_type(&mut self) -> bool {
        if self.eat(Token::LBrace) {
            if !self.type_expr() || !self.eat(Token::Colon) || !self.type_expr() {
                return false;
            }
            if !self.eat(Token::RBrace) {
                return false;
            }
        } else if self.eat(Token::LParen) {
            // A tuple type, `(int, string)`. Only the form with a comma counts:
            // a parenthesised single type is also a parenthesised expression,
            // so `f(a < (b) > (c))` stays the two comparisons it has always
            // been, while `(b, c)` was never an expression before tuples.
            if !self.type_expr() || !self.eat(Token::Comma) || !self.type_expr() {
                return false;
            }
            while self.eat(Token::Comma) {
                if self.peek() == Some(Token::RParen) {
                    break;
                }
                if !self.type_expr() {
                    return false;
                }
            }
            if !self.eat(Token::RParen) {
                return false;
            }
        } else {
            if !self.identifier() {
                return false;
            }
            while self.eat(Token::DoubleColon) {
                if !self.identifier() {
                    return false;
                }
            }
            if self.peek() == Some(Token::OpInf) && !self.args() {
                return false;
            }
        }
        loop {
            if self.eat(Token::LBracket) {
                if !self.eat(Token::RBracket) {
                    return false;
                }
            } else if self.eat(Token::OpNot) {
                if !self.atomic_type() {
                    return false;
                }
            } else if !self.eat(Token::Question) {
                return true;
            }
        }
    }
}

/// What a type-argument list may be followed by at the position it is read.
///
/// The list only counts as one when the `>` closes right before one of these,
/// which is what tells `Cell<int>{ .. }` from the comparison `a < b`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TypeArgFollow {
    /// A term: a call, a struct literal, or an enum-variant path.
    Term,
    /// A term in a position where a struct literal cannot start, which is the
    /// header of an `if`, `while` or `for`.
    TermNoStruct,
    /// A method call, which is always the call parentheses.
    Call,
}

/// Whether the `<` ahead opens a type-argument list. See [`TypeArgScan`].
///
/// Kept out of line: the walk's own state would otherwise enlarge every
/// `parse_term` frame, and expression parsing recurses once per nesting level.
#[inline(never)]
fn type_args_ahead(parser: &Parser<'_>, follow: TypeArgFollow) -> bool {
    debug_assert!(
        parser.pending_gt.is_none(),
        "the half of a '>>' left over from a type list is read before any expression"
    );
    let mut scan = TypeArgScan {
        input: parser.input.clone(),
        pending_gt: false,
    };
    if !scan.args() {
        return false;
    }
    match scan.peek() {
        Some(Token::LParen) => true,
        Some(Token::DoubleColon) => follow != TypeArgFollow::Call,
        Some(Token::LBrace) => follow == TypeArgFollow::Term,
        _ => false,
    }
}

/// Whether the token after the next one is `expected`.
fn second_token_is(parser: &Parser<'_>, expected: Token<'_>) -> bool {
    matches!(parser.input.clone().nth(1), Some((Ok(t), _)) if t == expected)
}

/// Whether the `{` just read opens a block used as a value rather than a map
/// literal. A map's first key is followed by `:` before anything closes it;
/// a block starts with a statement keyword, or its first statement ends in
/// `;`, `=` or the block's own `}`. `{}` is the empty map.
fn block_ahead(parser: &Parser<'_>) -> bool {
    let mut input = parser.input.clone();
    let first = match input.peek() {
        Some((Ok(t), _)) => *t,
        _ => return false,
    };
    match first {
        Token::RBrace => return false,
        Token::Let
        | Token::Return
        | Token::Throw
        | Token::Break
        | Token::Continue
        | Token::If
        | Token::While
        | Token::For
        | Token::Loop
        | Token::Match
        | Token::Try
        | Token::Struct
        | Token::Enum
        | Token::LBrace
        | Token::At => return true,
        _ => {}
    }
    let mut depth = 0u32;
    for (token, _) in input {
        let Ok(token) = token else {
            return false;
        };
        match token {
            Token::LParen | Token::LBracket | Token::LBrace => depth += 1,
            Token::RParen | Token::RBracket => depth = depth.saturating_sub(1),
            Token::RBrace if depth == 0 => return true,
            Token::RBrace => depth -= 1,
            Token::Colon | Token::Comma if depth == 0 => return false,
            Token::SemiColon
            | Token::Equals
            | Token::AssignOpAdd
            | Token::AssignOpSub
            | Token::AssignOpMul
            | Token::AssignOpDiv
            | Token::AssignOpMod
            | Token::AssignOpPow
            | Token::AssignOpBitAnd
            | Token::AssignOpBitOr
            | Token::AssignOpBitXor
            | Token::AssignOpShl
            | Token::AssignOpShr
                if depth == 0 =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

/// Parses `<Type, Type, ...>` where a type-argument list is already known to
/// start. The opening `<` has not been consumed.
fn parse_type_args(parser: &mut Parser<'_>) -> Box<[TypeExpr]> {
    parser.next_token_expect(Token::OpInf, "A type argument list starts with '<'.");
    let mut args: Vec<TypeExpr> = Vec::with_capacity(2);
    loop {
        args.push(parse_type(parser));
        if parser.peek_token() == Token::Comma {
            parser.next_token();
        } else {
            break;
        }
    }
    parser.next_type_list_close("A type argument list ends with '>'.");
    Box::from(args)
}

/// Parses the `<T, U>` a declaration may carry after its name, naming the type
/// parameters its body may use. Returns an empty list when there is none.
fn parse_type_params(parser: &mut Parser<'_>) -> TypeParams {
    if parser.peek_token_opt() != Some(Token::OpInf) {
        return Box::from([]);
    }
    parser.next_token();
    let mut params: Vec<SmolStr> = Vec::with_capacity(2);
    loop {
        let (next_token, span) = parser.next_token();
        if let Token::Identifier(name) = next_token {
            params.push(SmolStr::new(name));
        } else {
            cold_path();
            parser.error(
                span,
                ParserErr::UnexpectedToken(
                    Token::Identifier(""),
                    next_token,
                    "Type parameters must be identifiers.",
                ),
            );
        }
        if parser.peek_token() == Token::Comma {
            parser.next_token();
        } else {
            break;
        }
    }
    parser.next_type_list_close("A type parameter list ends with '>'.");
    Box::from(params)
}

fn parse_dylib_import(parser: &mut Parser<'_>) -> Expr {
    let (t, Span { start, end: _ }) = parser.next_token();
    debug_assert_eq!(t, Token::Dylib);
    let (next_token, span) = parser.next_token();
    let path = if let Token::String(s) = next_token {
        SmolStr::new(parse_string(s))
    } else {
        cold_path();
        parser.error(
            span,
            ParserErr::UnexpectedToken(Token::String(""), next_token, "Paths must be strings."),
        );
    };
    parser.next_token_expect(Token::LBrace, "Blocks need to start with '{'.");
    let (fn_signatures, end) = parse_fn_signature_block(parser, None, None);
    Expr::ImportDylib(path, fn_signatures, (start, end).into())
}

/// Parses a brace-delimited block of function declarations shared by
/// `dylib "..." { ... }` and `host "..." { ... }`. The opening `{` must already
/// have been consumed; this consumes through the closing `}` and returns the
/// parsed declarations together with the end offset of the `}`.
///
/// Each function is declared the way a candela function is, with named
/// parameters, defaults and a `-> Type` return, and a `;` in place of the
/// body: `fn noise(seed: int, octaves: int = 4) -> float;`. `fn log(...);`
/// takes any number of arguments of any type, in a `host` block.
///
/// `structs` is where a `host` block collects the structs it declares; a
/// `dylib` block passes `None` and declares none.
fn parse_fn_signature_block(
    parser: &mut Parser<'_>,
    mut structs: Option<&mut Vec<Expr>>,
    mut attributes: Option<&mut Vec<AttributeDecl>>,
) -> (Box<[ForeignFn]>, u32) {
    let mut fn_signatures: Vec<ForeignFn> = Vec::new();
    let end: u32;
    loop {
        if parser.peek_token() == Token::RBrace {
            end = parser.next_token().1.end;
            break;
        }
        if parser.peek_token() == Token::Struct
            && let Some(structs) = structs.as_deref_mut()
        {
            let declared = parse_struct_declare(parser);
            if let Expr::StructDeclare(_, _, span, type_params, _) = &declared
                && !type_params.is_empty()
            {
                cold_path();
                parser.error(
                    *span,
                    ParserErr::UnexpectedToken(
                        Token::LBrace,
                        Token::OpInf,
                        "A struct a host block declares takes no type parameters.",
                    ),
                );
            }
            structs.push(declared);
            continue;
        }
        // `attribute name ... on fn;`.
        if parser.peek_token() == Token::Identifier("attribute")
            && let Some(attributes) = attributes.as_deref_mut()
            && opens_attribute_decl(parser)
        {
            let (_, start) = parser.next_token();
            attributes.push(parse_attribute_decl(parser, start.start));
            continue;
        }
        if parser.peek_token() != Token::Function {
            cold_path();
            let span = parser.peek_token_span();
            parser.error(
                span,
                ParserErr::OldHostSignature(old_signature_rewritten(parser)),
            );
        }
        parser.next_token();
        let (t, fn_name_span) = parser.next_token();
        let Token::Identifier(fn_name) = t else {
            cold_path();
            parser.error(
                fn_name_span,
                ParserErr::UnexpectedToken(
                    Token::Identifier(""),
                    t,
                    "Function names must be identifiers.",
                ),
            );
        };
        let (types, params) = if parser
            .input
            .clone()
            .nth(1)
            .is_some_and(|(t, _)| t == Ok(Token::Ellipsis))
        {
            // `fn log(...)`: any number of arguments of any type, delivered
            // to the registered closure as a slice. Carried through as a
            // reserved sentinel type the host resolver recognises.
            parser.next_token();
            let span = parser.next_token().1;
            parser.next_token_expect(Token::RParen, "Unmatched '('");
            (
                Box::from([TypeExpr::Identifier(SmolStr::new_static("..."), span)]),
                ForeignParams::default(),
            )
        } else {
            let before = parser.part_uses.len();
            let (args, defaults) = blocks::parse_params(parser, false);
            if let Some((_, uses)) = parser.part_uses.get(before) {
                cold_path();
                parser.error(uses[0].span, ParserErr::AttributeWrongTarget);
            }
            if !parser.param_lets.is_empty() {
                cold_path();
                parser.error(
                    fn_name_span,
                    ParserErr::UnexpectedTokenStr(
                        "a parameter name",
                        Token::LParen,
                        "A host or dylib parameter is a name: fn f(x: int).",
                    ),
                );
            }
            let mut types = Vec::with_capacity(args.len());
            let mut names = Vec::with_capacity(args.len());
            for (name, ty) in args {
                let Some(ty) = ty else {
                    cold_path();
                    parser.error(
                        fn_name_span,
                        ParserErr::UnexpectedTokenStr(
                            "a type",
                            Token::Comma,
                            "Every parameter of a host or dylib function declares its type: fn f(x: int).",
                        ),
                    );
                };
                types.push(ty);
                names.push(name);
            }
            (
                types.into_boxed_slice(),
                ForeignParams {
                    names: names.into_boxed_slice(),
                    defaults,
                },
            )
        };
        let return_type = if parser.peek_token() == Token::Arrow {
            parser.next_token();
            parse_type(parser)
        } else {
            TypeExpr::Identifier(SmolStr::new_static("null"), fn_name_span)
        };
        parser.next_token_expect(
            Token::SemiColon,
            "A host or dylib function declaration ends with ';'",
        );
        fn_signatures.push((
            SmolStr::new(fn_name),
            types,
            return_type,
            fn_name_span,
            params,
        ));
    }
    (fn_signatures.into_boxed_slice(), end)
}

/// The removed C-style entry ahead, `int f(int, string);`, rewritten the way
/// it is declared now, for the error that refuses it. The parameters get
/// placeholder names, since the old form had none.
fn old_signature_rewritten(parser: &Parser<'_>) -> String {
    let text = parser.ctx.src.contents.as_str();
    let start = parser
        .input
        .clone()
        .next()
        .map_or(text.len(), |(_, span)| span.start);
    let rest = &text[start.min(text.len())..];
    let entry = rest.split([';', '}']).next().unwrap_or_default().trim();
    let Some((head, args)) = entry.split_once('(') else {
        return String::from("fn name(x: int) -> int;");
    };
    let mut head: Vec<&str> = head.split_whitespace().collect();
    let name = head.pop().unwrap_or("name");
    let ret = head.join(" ");
    let params: Vec<String> = args
        .trim_end_matches(')')
        .split(',')
        .map(str::trim)
        .filter(|ty| !ty.is_empty())
        .enumerate()
        .map(|(i, ty)| {
            if ty == "..." {
                ty.to_owned()
            } else {
                format!("{}: {ty}", char::from(b'a' + (i % 26) as u8))
            }
        })
        .collect();
    let ret = if ret.is_empty() {
        String::new()
    } else {
        format!(" -> {ret}")
    };
    format!("fn {name}({}){ret};", params.join(", "))
}

/// Parses a `host "namespace" { signatures... }` block. The namespace names a
/// table of Rust closures registered on the embedding [`crate::Engine`]; the
/// signatures are type-checked at compile time exactly like `dylib` signatures.
fn parse_host_block(parser: &mut Parser<'_>) -> Expr {
    let (t, Span { start, end: _ }) = parser.next_token();
    debug_assert_eq!(t, Token::Host);
    let (next_token, span) = parser.next_token();
    let namespace = if let Token::String(s) = next_token {
        SmolStr::new(parse_string(s))
    } else {
        cold_path();
        parser.error(
            span,
            ParserErr::UnexpectedToken(
                Token::String(""),
                next_token,
                "Host namespaces must be strings.",
            ),
        );
    };
    parser.next_token_expect(Token::LBrace, "Blocks need to start with '{'.");
    let mut structs: Vec<Expr> = Vec::new();
    let mut attributes: Vec<AttributeDecl> = Vec::new();
    let (fn_signatures, end) =
        parse_fn_signature_block(parser, Some(&mut structs), Some(&mut attributes));
    Expr::HostBlock(
        namespace,
        fn_signatures,
        (start, end).into(),
        structs.into_boxed_slice(),
        attributes.into_boxed_slice(),
    )
}

#[inline(always)]
fn parse_file(
    parser: &mut Parser<'_>,
    impls: &mut Vec<ImplTemplate>,
    attributes: &mut Vec<(usize, AttrOn, Box<[AttributeUse]>)>,
) -> (Vec<Expr>, Vec<usize>) {
    let mut output: Vec<Expr> = Vec::with_capacity(2);
    // parse file statements
    while parser.peek_token_opt().is_some() {
        let (active, uses) = if parser.peek_token() == Token::At {
            let (active, uses) = parse_attributes(parser);
            if parser.peek_token_opt().is_none() {
                cold_path();
                let span = parser.eof_span();
                parser.error(span, ParserErr::AttributeWithoutItem);
            }
            if !uses.is_empty()
                && !matches!(
                    parser.peek_token(),
                    Token::Function
                        | Token::Struct
                        | Token::Enum
                        | Token::Impl
                        | Token::Identifier("const")
                )
            {
                cold_path();
                parser.error(uses[0].span, ParserErr::AttributeWrongTarget);
            }
            (active, uses)
        } else {
            (true, Vec::new())
        };
        if !active {
            parser.inactive += 1;
            parse_item(parser, &mut Vec::new(), &mut Vec::new());
            parser.inactive -= 1;
            parser.part_uses.clear();
            parser.impl_uses.clear();
            parser.impl_on = None;
            continue;
        }
        let first = output.len();
        parse_item(parser, &mut output, impls);
        if let Some(on) = parser.impl_on.take() {
            if !uses.is_empty() {
                attributes.push((first, on, uses.into_boxed_slice()));
            }
            attributes.append(&mut parser.impl_uses);
        } else if output.len() > first {
            let index = output.len() - 1;
            if !uses.is_empty() {
                attributes.push((index, AttrOn::Item, uses.into_boxed_slice()));
            }
            attributes.extend(parser.part_uses.drain(..).map(|(on, u)| (index, on, u)));
        }
    }
    (output, std::mem::take(&mut parser.consts))
}

/// Parses one top-level declaration into `output`.
fn parse_item(parser: &mut Parser<'_>, output: &mut Vec<Expr>, impls: &mut Vec<ImplTemplate>) {
    let t = parser.peek_token();
    // An `impl` block lowers to several top-level function declarations, so
    // it is expanded directly into `output` rather than yielding one Expr.
    // A block on a generic type is kept as a template instead.
    if t == Token::Impl {
        parse_impl_block(parser, output, impls);
        return;
    }
    if t == Token::Identifier("macro") && macro_decl_ahead(parser) {
        let (_, start) = parser.next_token();
        let def = declared_macros::parse_macro_decl(parser);
        if parser.inactive == 0 {
            let span = (start.start, parser.last_token_end as u32).into();
            parser.declared_macros.push(def.name.clone());
            bind_macro(parser, def.name.clone(), Rc::new(def), span);
        }
        return;
    }
    if t == Token::Identifier("const") {
        if parser.inactive == 0 {
            parser.consts.push(output.len());
        }
        output.push(parse_const(parser));
        return;
    }
    // `export import`: `export` is a word only in front of `import`, so a
    // program that names something `export` keeps compiling.
    if t == Token::Identifier("export") {
        let (_, span) = parser.next_token();
        if parser.peek_token_opt() != Some(Token::Import) {
            cold_path();
            let (next, at) = parser.next_token();
            parser.error(
                at,
                ParserErr::UnexpectedToken(
                    Token::Import,
                    next,
                    "export goes in front of an import: export import \"./shapes.cdl\" { Circle };",
                ),
            );
        }
        output.push(parse_file_import(parser, Some(span)));
        return;
    }
    output.push(match t {
        Token::Function => parse_function(parser),
        Token::Import => parse_file_import(parser, None),
        Token::Struct => parse_struct_declare(parser),
        Token::Enum => parse_enum_declare(parser),
        Token::Dylib => parse_dylib_import(parser),
        Token::Host => parse_host_block(parser),
        unexpected => {
            cold_path();
            let span = parser.peek_token_span();
            parser.error(span, ParserErr::UnexpectedTokenStr("'fn' (function declaration), 'import', 'struct' (struct declaration), 'enum' (enum declaration), 'impl' (method block), 'dylib' (dynamic library import), or 'host' (host function block)", unexpected, "Invalid file statement."));
        }
    });
}

/// Puts `def` in the file's macro scope under `key`, the name a use writes.
/// A key the scope already holds for another macro is an error at `span`.
fn bind_macro(parser: &Parser<'_>, key: SmolStr, def: Rc<MacroDef>, span: Span) {
    let mut scope = parser.macros.borrow_mut();
    if let Some(existing) = scope.get(&key) {
        if Rc::ptr_eq(existing, &def) {
            return;
        }
        drop(scope);
        cold_path();
        parser.error(span, ParserErr::MacroDeclaredTwice(key.to_string()));
    }
    scope.insert(key, def);
}

/// Reads the run of attributes in front of an item or a statement. Answers
/// whether the code they apply to is compiled, which is true when every `@cfg`
/// among them holds, and the other attributes in the run, which the compiler
/// checks against the `host` block declaring each one.
fn parse_attributes(parser: &mut Parser<'_>) -> (bool, Vec<AttributeUse>) {
    let mut active = true;
    let mut uses = Vec::new();
    while parser.peek_token_opt() == Some(Token::At) {
        let (_, at) = parser.next_token();
        let (t, span) = parser.next_token();
        let Token::Identifier(first) = t else {
            cold_path();
            parser.error(
                span,
                ParserErr::UnexpectedToken(
                    Token::Identifier("cfg"),
                    t,
                    "An attribute is '@' followed by its name, as in @cfg(web).",
                ),
            );
        };
        if first == "cfg" && parser.peek_token_opt() != Some(Token::DoubleColon) {
            let open = parser.next_token_expect(
                Token::LParen,
                "A cfg attribute holds its condition in parentheses, as in @cfg(web).",
            );
            let holds = parse_cfg_predicate(parser);
            parser.next_token_expect_closer(Token::LParen, open, Token::RParen);
            active &= holds;
            continue;
        }
        let mut path = vec![SmolStr::new(first)];
        while parser.peek_token_opt() == Some(Token::DoubleColon) {
            parser.next_token();
            let (t, span) = parser.next_token();
            let Token::Identifier(segment) = t else {
                cold_path();
                parser.error(
                    span,
                    ParserErr::UnexpectedToken(
                        Token::Identifier(""),
                        t,
                        "An attribute is named behind the module that declares it, as in @ecs::system.",
                    ),
                );
            };
            path.push(SmolStr::new(segment));
        }
        let mut args = Vec::new();
        if parser.peek_token_opt() == Some(Token::LParen) {
            let (_, open) = parser.next_token();
            parser.enter(open);
            while parser.peek_token() != Token::RParen {
                // An argument without its parameter's name is read as well, so
                // the compiler reports an unknown attribute before it reports
                // how the arguments of a known one are written.
                let name_span = parser.peek_token_span();
                let name = if let Some(name) = named_attr_arg(parser) {
                    parser.next_token();
                    parser.next_token();
                    SmolStr::new(name)
                } else {
                    SmolStr::default()
                };
                let value = parse_attr_value(parser);
                let arg_span = (name_span.start, value.span().end).into();
                args.push((name, value, arg_span));
                if parser.peek_token() == Token::Comma {
                    parser.next_token();
                } else {
                    break;
                }
            }
            parser.leave();
            parser.next_token_expect_closer(Token::LParen, open, Token::RParen);
        }
        uses.push(AttributeUse {
            path: path.into_boxed_slice(),
            args: args.into_boxed_slice(),
            span: (at.start, parser.last_token_end as u32).into(),
        });
    }
    (active, uses)
}

/// The parameter name an attribute argument opens with, when the parser stands
/// on `name:`.
fn named_attr_arg<'a>(parser: &Parser<'a>) -> Option<&'a str> {
    let mut tokens = parser.input.clone().map(|(t, _)| t.ok());
    let Some(Some(Token::Identifier(name))) = tokens.next() else {
        return None;
    };
    (tokens.next() == Some(Some(Token::Colon))).then_some(name)
}

/// Reads one attribute argument: a literal, a list in brackets, or a name or
/// path, which the compiler reads as a type, a function or an enum variant by
/// the parameter it is passed for.
fn parse_attr_value(parser: &mut Parser<'_>) -> AttrValueExpr {
    let span = parser.peek_token_span();
    match parser.peek_token() {
        Token::LBracket => {
            parser.next_token();
            parser.enter(span);
            let mut items = Vec::new();
            while parser.peek_token() != Token::RBracket {
                items.push(parse_attr_value(parser));
                if parser.peek_token() == Token::Comma {
                    parser.next_token();
                } else {
                    break;
                }
            }
            parser.leave();
            parser.next_token_expect_closer(Token::LBracket, span, Token::RBracket);
            AttrValueExpr::List(
                items.into_boxed_slice(),
                (span.start, parser.last_token_end as u32).into(),
            )
        }
        Token::Int(i) => {
            parser.next_token();
            AttrValueExpr::Int(i, span)
        }
        Token::Float(f) => {
            parser.next_token();
            AttrValueExpr::Float(f, span)
        }
        Token::OpSub => {
            parser.next_token();
            let (t, number) = parser.next_token();
            let span = (span.start, number.end).into();
            match t {
                Token::Int(i) => AttrValueExpr::Int(i.wrapping_neg(), span),
                Token::Float(f) => AttrValueExpr::Float(-f, span),
                other => {
                    cold_path();
                    parser.error(
                        number,
                        ParserErr::UnexpectedTokenStr(
                            "a number",
                            other,
                            "A '-' in an attribute argument stands in front of a number.",
                        ),
                    );
                }
            }
        }
        Token::String(text) => {
            parser.next_token();
            AttrValueExpr::String(SmolStr::new(parse_string(text)), span)
        }
        Token::True => {
            parser.next_token();
            AttrValueExpr::Bool(true, span)
        }
        Token::False => {
            parser.next_token();
            AttrValueExpr::Bool(false, span)
        }
        _ => {
            let texpr = parse_type(parser);
            AttrValueExpr::Path(texpr, (span.start, parser.last_token_end as u32).into())
        }
    }
}

/// Reads `attribute name(param: type = default, ...) on fn;` in a `host`
/// block, after the `attribute` that opens it.
fn parse_attribute_decl(parser: &mut Parser<'_>, start: u32) -> AttributeDecl {
    let (t, name_span) = parser.next_token();
    let Token::Identifier(name) = t else {
        cold_path();
        parser.error(
            name_span,
            ParserErr::UnexpectedToken(
                Token::Identifier(""),
                t,
                "Attribute names must be identifiers.",
            ),
        );
    };
    let mut params = Vec::new();
    if parser.peek_token() == Token::LParen {
        let (_, open) = parser.next_token();
        while parser.peek_token() != Token::RParen {
            let (t, param_span) = parser.next_token();
            let Token::Identifier(param) = t else {
                cold_path();
                parser.error(
                    param_span,
                    ParserErr::UnexpectedToken(
                        Token::Identifier(""),
                        t,
                        "An attribute parameter is a name, a ':' and its type, as in writes: type[].",
                    ),
                );
            };
            parser.next_token_expect(
                Token::Colon,
                "An attribute parameter is a name, a ':' and its type, as in writes: type[].",
            );
            // `T?` is how an attribute parameter says it may be left out,
            // the way it says an `Option<T>` anywhere else.
            let (ty, mut optional) = match parse_attr_param_type(parser) {
                AttrParamTypeExpr::Value(TypeExpr::Generic(g))
                    if g.name == "Option" && g.namespace.is_empty() && g.args.len() == 1 =>
                {
                    let inner = g.args.into_vec().pop().unwrap();
                    (AttrParamTypeExpr::Value(inner), true)
                }
                ty => (ty, false),
            };
            if parser.peek_token() == Token::Question {
                parser.next_token();
                optional = true;
            }
            let default = if parser.peek_token() == Token::Equals {
                parser.next_token();
                Some(parse_attr_value(parser))
            } else {
                None
            };
            params.push(AttributeParamDecl {
                name: SmolStr::new(param),
                ty,
                default,
                optional,
                span: (param_span.start, parser.last_token_end as u32).into(),
            });
            if parser.peek_token() == Token::Comma {
                parser.next_token();
            } else {
                break;
            }
        }
        parser.next_token_expect_closer(Token::LParen, open, Token::RParen);
    }
    let (t, on_span) = parser.next_token();
    if t != Token::Identifier("on") {
        cold_path();
        parser.error(
            on_span,
            ParserErr::UnexpectedToken(
                Token::Identifier("on"),
                t,
                "An attribute declaration ends with what it goes on, as in on fn; or on struct;.",
            ),
        );
    }
    // `on fn, method;`: every kind of declaration it may be written on.
    let mut targets: Vec<AttributeTargetKind> = Vec::with_capacity(1);
    loop {
        let (t, target_span) = parser.next_token();
        let word = match t {
            Token::Function => "fn",
            Token::Struct => "struct",
            Token::Enum => "enum",
            Token::Impl => "impl",
            Token::Identifier(word) => word,
            _ => "",
        };
        let Some(target) = AttributeTargetKind::ALL
            .into_iter()
            .find(|k| k.keyword() == word)
        else {
            cold_path();
            parser.error(
                target_span,
                ParserErr::UnexpectedTokenStr(
                    "'fn', 'method', 'param', 'const', 'struct', 'field', 'enum', 'variant' or 'impl'",
                    t,
                    "An attribute goes on the kinds of declaration its on clause lists, as in on fn, method;.",
                ),
            );
        };
        if !targets.contains(&target) {
            targets.push(target);
        }
        if parser.peek_token() == Token::Comma {
            parser.next_token();
        } else {
            break;
        }
    }
    parser.next_token_expect(
        Token::SemiColon,
        "An attribute declaration ends with a semicolon.",
    );
    AttributeDecl {
        name: SmolStr::new(name),
        params: params.into_boxed_slice(),
        targets: targets.into_boxed_slice(),
        span: (start, name_span.end).into(),
    }
}

/// Whether the `attribute` the parser stands on opens an attribute
/// declaration rather than a host function returning a type of that name: a
/// name followed by `on`, by `()` and `on`, or by a parameter list whose first
/// entry is `name:`.
fn opens_attribute_decl(parser: &Parser<'_>) -> bool {
    let mut tokens = parser.input.clone().map(|(t, _)| t.ok());
    let mut next = || tokens.next().flatten();
    if next() != Some(Token::Identifier("attribute")) {
        return false;
    }
    if !matches!(next(), Some(Token::Identifier(_))) {
        return false;
    }
    match next() {
        Some(Token::Identifier("on")) => true,
        Some(Token::LParen) => match next() {
            Some(Token::RParen) => next() == Some(Token::Identifier("on")),
            Some(Token::Identifier(_)) => next() == Some(Token::Colon),
            _ => false,
        },
        _ => false,
    }
}

/// Reads the type of an attribute parameter: `type` or `fn`, either of them
/// as a list (`type[]`), or any other type.
fn parse_attr_param_type(parser: &mut Parser<'_>) -> AttrParamTypeExpr {
    let mut ty = match parser.peek_token() {
        Token::Function => {
            parser.next_token();
            AttrParamTypeExpr::Fn
        }
        Token::Identifier("type") => {
            parser.next_token();
            AttrParamTypeExpr::Type
        }
        Token::Enum => {
            parser.next_token();
            AttrParamTypeExpr::AnyEnum
        }
        _ => return AttrParamTypeExpr::Value(parse_type(parser)),
    };
    while parser.peek_token_opt() == Some(Token::LBracket) {
        parser.next_token();
        parser.next_token_expect(Token::RBracket, "A list type is written with '[]'.");
        ty = AttrParamTypeExpr::List(Box::new(ty));
    }
    ty
}

/// Reads one `@cfg` condition and evaluates it against the active
/// configuration: a flag, `key = "value"`, or `not(...)`, `any(...)` and
/// `all(...)` around further conditions.
fn parse_cfg_predicate(parser: &mut Parser<'_>) -> bool {
    const EXPECTED: &str = "a flag, key = \"value\", not(...), any(...), or all(...)";
    let (t, span) = parser.next_token();
    let Token::Identifier(name) = t else {
        cold_path();
        parser.error(
            span,
            ParserErr::UnexpectedTokenStr(EXPECTED, t, "This is the condition of a cfg attribute."),
        );
    };
    match parser.peek_token() {
        Token::LParen if matches!(name, "not" | "any" | "all") => {
            let (_, open) = parser.next_token();
            parser.enter(open);
            let mut results = Vec::new();
            while parser.peek_token() != Token::RParen {
                results.push(parse_cfg_predicate(parser));
                if parser.peek_token() == Token::Comma {
                    parser.next_token();
                } else {
                    break;
                }
            }
            parser.leave();
            parser.next_token_expect_closer(Token::LParen, open, Token::RParen);
            match name {
                "not" => {
                    if results.len() != 1 {
                        cold_path();
                        parser.error(
                            (span.start, parser.last_token_end as u32).into(),
                            ParserErr::UnexpectedTokenStr(
                                "exactly one condition",
                                Token::RParen,
                                "not(...) inverts one condition.",
                            ),
                        );
                    }
                    !results[0]
                }
                "any" => results.contains(&true),
                _ => !results.contains(&false),
            }
        }
        Token::Equals => {
            parser.next_token();
            let (value, value_span) = parser.next_token();
            let Token::String(value) = value else {
                cold_path();
                parser.error(
                    value_span,
                    ParserErr::UnexpectedToken(
                        Token::String(""),
                        value,
                        "The value a cfg key is compared with is a quoted string.",
                    ),
                );
            };
            parser.ctx.cfg.has_value(name, &parse_string(value))
        }
        _ => parser.ctx.cfg.is_enabled(name),
    }
}

/// A parsed file: its top-level statements and its generic `impl` blocks.
///
/// A block written against a generic type carries no type of its own to attach
/// to, so it travels beside the statements and is lowered per instantiation.
pub struct ParsedFile {
    pub code: Vec<Expr>,
    pub impls: Vec<ImplTemplate>,
    /// The attributes other than `@cfg` written on an item or on one of its
    /// parts, by the item's index in `code`, in order.
    pub attributes: Vec<(usize, AttrOn, Box<[AttributeUse]>)>,
    /// The indices in `code` of the functions that are `const` declarations.
    pub consts: Vec<usize>,
    /// The names of the macros the file declares.
    pub macros: Vec<SmolStr>,
}

#[must_use]
pub fn parse(input: &str, src: &Source) -> ParsedFile {
    let mut impls: Vec<ImplTemplate> = Vec::new();
    let mut attributes = Vec::new();
    let cfg = cfg::active();
    let mut parser = Parser {
        input: Token::lexer(input).spanned().peekable(),
        ctx: ParserCtx { src, cfg: &cfg },
        last_token_end: 0,
        span_override: None,
        nesting: 0,
        pending_gt: None,
        inactive: 0,
        loops: 0,
        param_lets: Vec::new(),
        part_uses: Vec::new(),
        impl_on: None,
        impl_uses: Vec::new(),
        consts: Vec::new(),
        macros: Rc::default(),
        declared_macros: Vec::new(),
        macro_statement: std::cell::Cell::new(false),
    };
    let code = parse_file(&mut parser, &mut impls, &mut attributes);
    ParsedFile {
        code: code.0,
        impls,
        attributes,
        consts: code.1,
        macros: parser.declared_macros,
    }
}

/// The macros a module offers the files that import it: the ones it declares
/// and the ones its `export import`s name.
///
/// Only the module's top level is read, and only for those two forms; the
/// rest of it is parsed when the module itself is.
#[must_use]
pub fn module_macros(src: &Source) -> Vec<Rc<MacroDef>> {
    let cfg = cfg::active();
    let mut parser = Parser {
        input: Token::lexer(&src.contents).spanned().peekable(),
        ctx: ParserCtx { src, cfg: &cfg },
        last_token_end: 0,
        span_override: None,
        nesting: 0,
        pending_gt: None,
        inactive: 0,
        loops: 0,
        param_lets: Vec::new(),
        part_uses: Vec::new(),
        impl_on: None,
        impl_uses: Vec::new(),
        consts: Vec::new(),
        macros: Rc::default(),
        declared_macros: Vec::new(),
        macro_statement: std::cell::Cell::new(false),
    };
    let mut offered: Vec<Rc<MacroDef>> = Vec::new();
    let mut depth = 0u32;
    while let Some(t) = parser.peek_token_opt() {
        if depth == 0 && t == Token::Identifier("macro") && macro_decl_ahead(&parser) {
            parser.next_token();
            offered.push(Rc::new(declared_macros::parse_macro_decl(&mut parser)));
            continue;
        }
        if depth == 0 && t == Token::Identifier("export") && second_token_is(&parser, Token::Import)
        {
            let (_, span) = parser.next_token();
            let before: FxHashSet<SmolStr> = parser.macros.borrow().keys().cloned().collect();
            parse_file_import(&mut parser, Some(span));
            let scope = parser.macros.borrow();
            offered.extend(
                scope
                    .iter()
                    .filter(|(name, _)| !before.contains(*name) && !name.contains("::"))
                    .map(|(_, def)| Rc::clone(def)),
            );
            continue;
        }
        let (t, _) = parser.next_token();
        if matches!(t, Token::LBrace | Token::LParen | Token::LBracket) {
            depth += 1;
        } else if matches!(t, Token::RBrace | Token::RParen | Token::RBracket) {
            depth = depth.saturating_sub(1);
        }
    }
    offered
}

/// Whether the `macro` the parser stands on opens a declaration,
/// `macro name(`.
fn macro_decl_ahead(parser: &Parser<'_>) -> bool {
    let at = |n: usize| parser.input.clone().nth(n).and_then(|(t, _)| t.ok());
    match at(1) {
        Some(Token::Identifier(_)) => at(2) == Some(Token::LParen),
        Some(Token::Macro(_)) => true,
        _ => false,
    }
}

/// What one line of source is, as far as the grammar can tell from its opening
/// tokens.
///
/// The REPL builds a file out of the lines typed at it, and where a line goes
/// depends on which of these it is. Only the grammar knows which tokens open a
/// declaration, so the answer is read here rather than guessed from the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// A top-level declaration: one of the forms [`parse`] accepts at file
    /// scope, which a block does not.
    Declaration,
    /// A statement: it belongs in a block and yields no value.
    Statement,
    /// Anything else, which may be an expression with a value to show. The
    /// reading is a guess: the opening tokens rule out the other two, and only
    /// a compile settles the rest.
    Expression,
}

/// Reads `line` as far as its first tokens, and says which of [`LineKind`] it
/// opens.
///
/// A line whose first token is unknown to the lexer reads as a statement, so
/// the error it raises is the one its own text earns rather than one about
/// text wrapped around it.
#[must_use]
pub fn classify_line(line: &str) -> LineKind {
    let mut tokens = Token::lexer(line);
    let Some(Ok(mut first)) = tokens.next() else {
        return LineKind::Statement;
    };
    // Attributes in front of a line say nothing about what it is: the line
    // is what follows them.
    while first == Token::At {
        // The name, a path of names joined by `::`.
        let mut after = tokens.next();
        while let Some(Ok(Token::Identifier(_))) = after {
            after = tokens.next();
            if after != Some(Ok(Token::DoubleColon)) {
                break;
            }
            after = tokens.next();
        }
        // The arguments, if any, run to the parenthesis balancing the first.
        if after == Some(Ok(Token::LParen)) {
            let mut depth = 1_u32;
            after = None;
            for token in tokens.by_ref() {
                let Ok(token) = token else {
                    return LineKind::Statement;
                };
                match token {
                    Token::LParen => depth += 1,
                    Token::RParen => {
                        depth -= 1;
                        if depth == 0 {
                            after = tokens.next();
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
        let Some(Ok(next)) = after else {
            return LineKind::Statement;
        };
        first = next;
    }
    match first {
        Token::Function
        | Token::Import
        | Token::Struct
        | Token::Enum
        | Token::Impl
        | Token::Dylib
        | Token::Host => LineKind::Declaration,
        // Every form `parse_statement` reads on its own, plus `{`, which opens
        // an evaluation block there and not a map literal.
        Token::Let
        | Token::If
        | Token::Else
        | Token::While
        | Token::For
        | Token::Match
        | Token::Loop
        | Token::Try
        | Token::Catch
        | Token::Return
        | Token::Throw
        | Token::Break
        | Token::Continue
        | Token::LBrace => LineKind::Statement,
        // An assignment is a statement wherever its target ends, and `=` never
        // stands anywhere else in an expression: a struct literal and a map
        // both separate with ':', and a call's arguments with ','. A string
        // holding an '=' is one token, so its contents cannot be mistaken for
        // one.
        //
        // The scan stops at the first '(' or '{'. An assignment target is a
        // name, a field or an index, so its '=' comes before either of those;
        // everything past one belongs to a call's arguments or a literal's
        // body, where the '=' of a `let` inside a closure passed as an
        // argument says nothing about the line holding it.
        _ => {
            let assigns = tokens
                .take_while(|t| !matches!(t, Ok(Token::LParen | Token::LBrace)))
                .any(|t| {
                    matches!(
                        t,
                        Ok(Token::Equals
                            | Token::AssignOpAdd
                            | Token::AssignOpSub
                            | Token::AssignOpMul
                            | Token::AssignOpDiv
                            | Token::AssignOpMod
                            | Token::AssignOpPow
                            | Token::AssignOpBitAnd
                            | Token::AssignOpBitOr
                            | Token::AssignOpBitXor
                            | Token::AssignOpShl
                            | Token::AssignOpShr)
                    )
                });
            if assigns {
                LineKind::Statement
            } else {
                LineKind::Expression
            }
        }
    }
}

/// How a line at the prompt writes the way out of the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitLine {
    /// The name on its own. It is not a call, so there is nothing to compile
    /// and nothing to work a status out of.
    Bare,
    /// A call, with an argument or without one. The status is whatever the
    /// call names, which the session it is typed into is what works out.
    Call,
}

/// Whether the only statement `line` holds is a call to `exit`, and in which
/// of its two forms.
///
/// The prompt answers `exit` itself: the built-in of that name ends the
/// process compiling the session, so a session holding the line would print
/// nothing ever again. Reading the line from its tokens is what lets
/// `exit(code)` leave with the value of `code` rather than only the forms
/// whose status is written out.
#[must_use]
pub fn exit_line(line: &str) -> Option<ExitLine> {
    let mut tokens = Token::lexer(line);
    if !matches!(tokens.next(), Some(Ok(Token::Identifier("exit")))) {
        return None;
    }
    let form = match tokens.next() {
        None => return Some(ExitLine::Bare),
        Some(Ok(Token::SemiColon)) => ExitLine::Bare,
        Some(Ok(Token::LParen)) => {
            // The argument can be any expression, parentheses of its own
            // included, so the list ends where the depth comes back to zero.
            let mut depth = 1u32;
            loop {
                match tokens.next() {
                    Some(Ok(Token::LParen)) => depth += 1,
                    Some(Ok(Token::RParen)) => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    Some(Ok(_)) => {}
                    // Unbalanced, or a token the lexer refuses: the line is
                    // one to compile, and it reports what its own text earns.
                    _ => return None,
                }
            }
            match tokens.next() {
                None => return Some(ExitLine::Call),
                Some(Ok(Token::SemiColon)) => ExitLine::Call,
                _ => return None,
            }
        }
        _ => return None,
    };
    // Anything after the statement makes the line more than the way out.
    tokens.next().is_none().then_some(form)
}
