// This file is derived from keel (https://github.com/horacehoff/keel),
// Copyright 2026 Horace Hoff, licensed under the Apache License, Version 2.0.
// It has been modified by the candela authors. See the NOTICE file.
use super::DataType;
use super::Expr;
use super::Function;
use super::Namespace;
use super::Source;
use super::Span;
use super::State;
use super::SymbolKind;
use super::Variable;
use super::compiler_data::TypeNames;
use super::std_index;
use crate::compiler::expr::operator_method;
use crate::errors::BLUE;
use crate::errors::GREEN;
use crate::errors::RESET;
use crate::errors::blue;
use crate::errors::bold;
use crate::errors::green;
use crate::errors::red;
use crate::errors::report_compiler_error;
use crate::errors::throw_compiler_error;
use crate::errors::throw_compiler_error_related;
use ariadne::Label;
use candela_vm::errors::build_report;
use smol_strc::SmolStr;
use smol_strc::ToSmolStr;
use std::fmt::Write as _;
use std::path::PathBuf;

/// A function that moved into a standard library module or was renamed in
/// one: the module and the name it has there. The std ones lost the module
/// name they started with once an import bound the module under it
/// (`assert_eq` became `assert::eq`).
fn removed_builtin(name: &str) -> Option<(&'static str, &'static str)> {
    match name {
        "json_parse" => Some(("json", "parse")),
        "json_stringify" => Some(("json", "stringify")),
        "assert" => Some(("assert", "that")),
        "assert_msg" => Some(("assert", "msg")),
        "assert_true" => Some(("assert", "is_true")),
        "assert_false" => Some(("assert", "is_false")),
        "assert_eq" => Some(("assert", "eq")),
        "assert_ne" => Some(("assert", "ne")),
        "random_int" => Some(("random", "int")),
        "random_int_range" => Some(("random", "int_range")),
        "random" => Some(("random", "float")),
        "random_range" => Some(("random", "float_range")),
        _ => None,
    }
}

/// A built-in function that a spelling of the language replaced: the
/// replacement, written the way a program writes it.
fn replaced_builtin(name: &str) -> Option<&'static str> {
    Some(match name {
        "is_int" => "v is int",
        "is_float" => "v is float",
        "is_str" => "v is string",
        "is_bool" => "v is bool",
        "is_list" => "v is any[]",
        "is_map" => "v is {any: any}",
        "is_null" => "v == null",
        "as_int" => "v as int",
        "as_float" => "v as float",
        "as_str" => "v as string",
        "as_bool" => "v as bool",
        "as_list" => "v as any[]",
        "as_map" => "v as {any: any}",
        "str" => "string(x)",
        "range" => "the range a..b: range(n) is 0..n, range(a, b) is a..b",
        _ => return None,
    })
}

/// A method that a spelling of the language replaced: the replacement.
fn replaced_method(receiver: Option<&str>, method: &str) -> Option<&'static str> {
    Some(match (receiver, method) {
        (Some("string"), "is_int") => "s.parse<int>(), which returns an Option<int>",
        (Some("string"), "is_float") => "s.parse<float>(), which returns an Option<float>",
        (_, "to_int") => "int(x)",
        (_, "to_float") => "float(x)",
        (_, "to_bool") => "bool(x)",
        (_, "to_string") => "string(x)",
        (Some("string"), "find") => "s.index_of(needle), which returns an Option<int>",
        (Some("list"), "partition") => "xs.split(separator)",
        (Some("string"), "trim_left") => "s.trim_start()",
        (Some("string"), "trim_right") => "s.trim_end()",
        (Some("string"), "trim_sequence") => "s.trim_chars(chars)",
        (Some("string"), "trim_sequence_left") => "s.trim_start_chars(chars)",
        (Some("string"), "trim_sequence_right") => "s.trim_end_chars(chars)",
        _ => return None,
    })
}

/// A method call on a string, list, map or number that names no method of its
/// type. The help names the spelling that replaced a removed method, or the
/// module whose `impl` block declares it.
#[inline(never)]
#[cold]
pub fn error_unknown_builtin_method(
    method: &str,
    receiver: Option<&str>,
    span: Span,
    file_idx: u16,
    sources: &[Source],
) -> ! {
    let help = |paint: fn(&str) -> String| match (receiver, method) {
        (Some("map"), "insert") => Some(format!(
            "A map entry is written with {}",
            paint("m[key] = value")
        )),
        (Some("map"), "get_or") => Some(format!(
            "A lookup with a fallback is {}",
            paint("m.get(key) else fallback")
        )),
        _ if let Some(replacement) = replaced_method(receiver, method) => {
            Some(format!("{method} is replaced by {}", paint(replacement)))
        }
        (Some(receiver), _) => std_index::module_with_method(receiver, method).map(|module| {
            format!(
                "{method} is a {receiver} method in std/{module}. Import it with {}",
                paint(&format!("import \"std/{module}\";")),
            )
        }),
        (None, _) => None,
    };
    let plain_help = help(|t| t.to_owned());
    let help = help(|t| blue(t));
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let mut report = build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Unknown method")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(match receiver {
                        Some(receiver) => {
                            format!("No method {} on type {}", red(method), blue(receiver))
                        }
                        None => format!("Cannot find method {}", red(method)),
                    })
                    .with_color(ariadne::Color::Red),
            );
            if let Some(help) = &help {
                report = report.with_help(help);
            }
            report.finish()
        },
        sources,
        file_idx,
        span,
        &format!(
            "{}{}",
            receiver.map_or_else(
                || format!("Cannot find method {method}"),
                |receiver| format!("No method {method} on type {receiver}"),
            ),
            plain_help.map_or_else(String::new, |help| format!(". {help}")),
        ),
        "no_such_method",
    )
}

/// `xs.find(x)` with an argument that is not a function: the index search by
/// value that `index_of` replaced. `find` takes a predicate.
#[inline(never)]
#[cold]
pub fn error_find_takes_a_function(span: Span, file_idx: u16, sources: &[Source]) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("find takes a function")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "{} searches with a predicate, and this argument is not a function",
                        red("find")
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .with_help(format_args!(
                "The position of a value is {}, which returns an Option<int>",
                blue("xs.index_of(x)")
            ))
            .finish()
        },
        sources,
        file_idx,
        span,
        "find takes a predicate function. The position of a value is xs.index_of(x), which returns an Option<int>",
        "find_takes_a_function",
    )
}

/// A `?` written after a value that is neither an `Option` nor a `Result`.
#[inline(never)]
#[cold]
pub fn error_propagate_operand(
    found: &DataType,
    span: Span,
    file_idx: u16,
    sources: &[Source],
    types: TypeNames<'_>,
) -> ! {
    let found = types.of(found);
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("? on a value that is not an Option or a Result")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!("This expression is of type {}", red(&found)))
                    .with_color(ariadne::Color::Red),
            )
            .with_note(
                "? reads the value out of a Some or an Ok, and hands a None or an Err back to the caller",
            )
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!("? on a value of type {found}, which is not an Option or a Result"),
        "propagate_operand",
    )
}

/// A `?` whose `None` or `Err` has nowhere to go: it is written in `main`, or
/// in a function that does not return the same kind of enum.
#[inline(never)]
#[cold]
pub fn error_propagate_return(
    function: Option<(&str, &DataType)>,
    operand: &DataType,
    span: Span,
    file_idx: u16,
    sources: &[Source],
    types: TypeNames<'_>,
) -> ! {
    let operand = types.of(operand).to_string();
    let kind = if operand.starts_with("Result") {
        "Result"
    } else {
        "Option"
    };
    let (failure, article) = if kind == "Result" {
        ("Err", "a")
    } else {
        ("None", "an")
    };
    let message = match function {
        Some((name, returns)) if types.of(returns).to_string().starts_with(kind) => format!(
            "? hands the {failure} of this {operand} back to the caller of {name}, and {name} returns {}, whose {failure} holds another type",
            types.of(returns)
        ),
        Some((name, returns)) => format!(
            "? hands the {failure} back to the caller of {name}, so {name} has to return {article} {kind}; it returns {}",
            types.of(returns)
        ),
        None => {
            format!("? hands the {failure} back to the caller, and main has no caller to take it")
        }
    };
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("? outside a function that returns its kind")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(&message)
                    .with_color(ariadne::Color::Red),
            )
            .with_help(format_args!(
                "Read the value with {} or {} here instead",
                blue("match"),
                blue("else"),
            ))
            .finish()
        },
        sources,
        file_idx,
        span,
        &message,
        "propagate_return_type",
    )
}

#[inline(never)]
#[cold]
pub fn error_array_diff_types(
    file_idx: u16,
    sources: &[Source],
    array_span: Span,
    array_elem_type: &DataType,
    failing_elem_span: Span,
    failing_elem_type: &DataType,
    types: TypeNames<'_>,
) -> ! {
    let holds = types.of(array_elem_type);
    let found = types.of(failing_elem_type);
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), array_span.into()),
            )
            .with_message("Invalid array types")
            .with_label(
                Label::new((src.filename.as_str(), array_span.into()))
                    .with_message(format_args!("This expression is of type {}", blue(&holds)))
                    .with_color(ariadne::Color::Blue),
            )
            .with_label(
                Label::new((src.filename.as_str(), failing_elem_span.into()))
                    .with_message(format_args!("This expression is of type {}", red(&found)))
                    .with_color(ariadne::Color::Red),
            )
            .with_note("Arrays are homogeneous and can only hold elements of a single type")
            .finish()
        },
        sources,
        file_idx,
        array_span,
        &format!(
            "Invalid array types: this array holds elements of type {holds} but an element of type {found} was found"
        ),
        "array_element_type_mismatch",
    );
}

#[inline(never)]
#[cold]
pub fn error_invalid_type(
    expected_type: &DataType,
    perceived_type: &DataType,
    span: Span,
    help: Option<std::fmt::Arguments>,
    note: Option<std::fmt::Arguments>,
    file_idx: u16,
    sources: &[Source],
    types: TypeNames<'_>,
) -> ! {
    let expected = types.of(expected_type);
    let perceived = types.of(perceived_type);
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let mut report = build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Invalid type")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "Expected {}, but this expression's type is {}",
                        blue(&expected),
                        red(&perceived)
                    ))
                    .with_color(ariadne::Color::Red),
            );

            if let Some(note_msg) = note {
                report = report.with_note(note_msg);
            }
            if let Some(help_msg) = help {
                report = report.with_help(help_msg);
            }

            report.finish()
        },
        sources,
        file_idx,
        span,
        &format!("Invalid type: expected {expected}, but this expression's type is {perceived}"),
        "invalid_type",
    );
}

#[inline(never)]
#[cold]
pub fn error_invalid_index_type(
    t: &DataType,
    span: Span,
    file_idx: u16,
    sources: &[Source],
    types: TypeNames<'_>,
) {
    error_invalid_type(
        &DataType::Int,
        t,
        span,
        Some(format_args!("Try using the {} function", blue("int()"))),
        Some(format_args!(
            "The {} type is the only valid index type",
            blue(DataType::Int)
        )),
        file_idx,
        sources,
        types,
    );
}

/// A shift whose count is written as a literal that `int` has no room for.
#[inline(never)]
#[cold]
pub fn error_shift_count_out_of_range(
    count: i64,
    span: Span,
    file_idx: u16,
    sources: &[Source],
) -> ! {
    let message = format!(
        "An int is 64 bits wide, so it cannot be shifted by {count}. The count must be between 0 and 63"
    );
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Shift count out of range")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "This shifts by {}, and the count must be between 0 and 63",
                        red(count)
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .finish()
        },
        sources,
        file_idx,
        span,
        &message,
        "shift_count_out_of_range",
    );
}

#[inline(never)]
#[cold]
pub fn error_division_by_zero(modulo: bool, span: Span, file_idx: u16, sources: &[Source]) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message(format_args!(
                "{} by zero",
                if modulo { "Modulo" } else { "Division" }
            ))
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "This performs {} by zero!",
                        if modulo { "modulo" } else { "division" }
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!("{} by zero", if modulo { "Modulo" } else { "Division" }),
        if modulo {
            "modulo_by_zero"
        } else {
            "division_by_zero"
        },
    );
}

#[inline(never)]
#[cold]
pub fn error_cannot_push_type_to_array(
    array_type: &DataType,
    elem_type: &DataType,
    array_span: Span,
    span: Span,
    file_idx: u16,
    sources: &[Source],
    types: TypeNames<'_>,
) -> ! {
    let array = types.of(array_type);
    let element = types.of(elem_type);
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message(format_args!(
                "Cannot insert {} in {}",
                red(&element),
                red(&array)
            ))
            .with_label(
                Label::new((src.filename.as_str(), array_span.into()))
                    .with_message(format_args!("This array's type is {}", blue(&array)))
                    .with_color(ariadne::Color::Blue),
            )
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "But this expression's type is {}",
                        red(&element)
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!("Cannot insert {element} in {array}"),
        "cannot_push_type_to_array",
    );
}

/// Raised where a call names a variable rather than a function. A variable
/// that held a function would have been called through, so this one holds a
/// value of another type and the report names it; any other name is unknown.
#[inline(never)]
#[cold]
pub fn error_unknown_or_uncallable(
    fn_name: &str,
    span: Span,
    v: &[Variable],
    scope: &Namespace,
    file_idx: u16,
    sources: &[Source],
    types: TypeNames<'_>,
) -> ! {
    if let Some(var) = v.iter().rev().find(|var| var.name == fn_name) {
        error_type_not_callable(&var.var_type, span, file_idx, sources, types);
    }
    // A variant of an enum another module declares is reached through the
    // module and the enum, not by its bare name.
    if let Some((alias, enum_name)) = scope.children.iter().find_map(|(alias, ns)| {
        ns.symbols.iter().find_map(|(name, kind)| match kind {
            SymbolKind::Enum(id)
                if types.enums[*id as usize]
                    .variants
                    .iter()
                    .any(|variant| variant.name == fn_name) =>
            {
                Some((alias.clone(), name.clone()))
            }
            _ => None,
        })
    }) {
        error_type_test(
            "Unknown function",
            &format!(
                "{fn_name} is a variant of {enum_name}, which the module bound as {alias} declares"
            ),
            Some(&format!(
                "A bare variant name reaches the enums this file declares or imports by name. Write {alias}::{enum_name}::{fn_name}, or import {enum_name} by name"
            )),
            "unknown_function",
            span,
            file_idx,
            sources,
        );
    }
    error_unknown_function(fn_name, span, scope, file_idx, sources);
}

/// Raised where a call is written on an expression that holds no function.
///
/// A closure's type names the function it is, so a callee whose type is
/// anything else has nothing to call.
#[inline(never)]
#[cold]
pub fn error_type_not_callable(
    t: &DataType,
    span: Span,
    file_idx: u16,
    sources: &[Source],
    types: TypeNames<'_>,
) -> ! {
    let named = types.of(t);
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Invalid type")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "This expression's type is {}. Only a function can be called.",
                        red(&named),
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!("This expression's type is {named}, which cannot be called"),
        "type_not_callable",
    );
}

#[inline(never)]
#[cold]
pub fn error_type_not_indexable(
    t: &DataType,
    span: Span,
    iterator_error: bool,
    file_idx: u16,
    sources: &[Source],
    types: TypeNames<'_>,
) -> ! {
    let named = types.of(t);
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let msg = if iterator_error {
                "iterated on"
            } else {
                "indexed"
            };
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Invalid type")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "This expression's type is {}. This type cannot be {msg}.",
                        red(&named),
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .with_note(format_args!(
                "The following types can be {msg}:\n- {}\n- {}",
                blue(DataType::Array(None)),
                blue(DataType::String)
            ))
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!(
            "This expression's type is {named}, which cannot be {}",
            if iterator_error {
                "iterated on"
            } else {
                "indexed"
            }
        ),
        if iterator_error {
            "type_not_iterable"
        } else {
            "type_not_indexable"
        },
    );
}

/// Reports an import that reaches no file, listing the paths that were tried.
///
/// An import resolves against the standard library, a package root, or the
/// importing file's own directory, so the name alone does not say where the
/// compiler looked. `tried` is those places, in the order they were tried.
#[inline(never)]
#[cold]
pub fn error_cannot_read_file(
    span: Span,
    file_idx: u16,
    sources: &[Source],
    tried: &[PathBuf],
) -> ! {
    let mut note = String::from("Tried:");
    for path in tried {
        let _ = write!(note, "\n  {}", path.display());
    }
    if tried.is_empty() {
        note.push_str("\n  nowhere: no library directory and no package root is set");
    }
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Cannot read file")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!("This file cannot be found."))
                    .with_color(ariadne::Color::Red),
            )
            .with_note(&note)
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!("Cannot read file: this file cannot be found. {note}"),
        "cannot_read_file",
    );
}

#[inline(never)]
#[cold]
pub fn error_cannot_load_dynlib(span: Span, file_idx: u16, sources: &[Source]) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Cannot load dynamic library")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!("This dynamic library cannot be found/loaded."))
                    .with_color(ariadne::Color::Red),
            )
            .finish()
        },
        sources,
        file_idx,
        span,
        "Cannot load dynamic library: this dynamic library cannot be found/loaded",
        "cannot_load_dynlib",
    );
}

/// A `dylib` signature names a type C has no representation for: a `bool`, an
/// enum, a map, a union, `any` or a function, or a struct holding one.
#[inline(never)]
#[cold]
pub fn error_type_has_no_c_representation(
    symbol: &str,
    ty: &DataType,
    symbol_span: Span,
    file_idx: u16,
    sources: &[Source],
    types: TypeNames<'_>,
) -> ! {
    let type_name = types.of(ty).to_string();
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), symbol_span.into()),
            )
            .with_message("Type has no C representation")
            .with_label(
                Label::new((src.filename.as_str(), symbol_span.into()))
                    .with_message(format_args!(
                        "{} takes or returns {}, which has no C representation",
                        blue(symbol),
                        red(&type_name)
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .with_note(
                "A dylib signature takes int, float, string, arrays and structs of those, and returns any of them but an array",
            )
            .finish()
        },
        sources,
        file_idx,
        symbol_span,
        &format!("{symbol} takes or returns {type_name}, which has no C representation"),
        "no_c_representation",
    );
}

/// A `host` signature takes or returns a function, which no host binding
/// carries: the values that cross into the embedding program are data.
#[inline(never)]
#[cold]
pub fn error_host_fn_takes_function(
    symbol: &str,
    ty: &DataType,
    symbol_span: Span,
    file_idx: u16,
    sources: &[Source],
    types: TypeNames<'_>,
) -> ! {
    let type_name = types.of(ty).to_string();
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), symbol_span.into()),
            )
            .with_message("A host function cannot take a function")
            .with_label(
                Label::new((src.filename.as_str(), symbol_span.into()))
                    .with_message(format_args!(
                        "{} takes or returns {}, and a function cannot cross into the host",
                        blue(symbol),
                        red(&type_name)
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .with_note(
                "A host function takes and returns values, never a function. Call the function in the script and pass the host its result",
            )
            .finish()
        },
        sources,
        file_idx,
        symbol_span,
        &format!(
            "{symbol} takes or returns {type_name}, and a function cannot cross into the host"
        ),
        "host_fn_takes_function",
    );
}

#[inline(never)]
#[cold]
pub fn error_cannot_find_dynlib_symbol(
    symbol: &str,
    symbol_span: Span,
    dynlib_span: Span,
    file_idx: u16,
    sources: &[Source],
) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), dynlib_span.into()),
            )
            .with_message("Cannot find symbol in dynamic library")
            .with_label(
                Label::new((src.filename.as_str(), dynlib_span.into()))
                    .with_message(format_args!("This dynamic library is loaded here."))
                    .with_color(ariadne::Color::Blue),
            )
            .with_label(
                Label::new((src.filename.as_str(), symbol_span.into()))
                    .with_message(format_args!(
                        "Cannot find symbol {} in this dynamic library",
                        red(symbol)
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .finish()
        },
        sources,
        file_idx,
        symbol_span,
        &format!("Cannot find symbol {symbol} in this dynamic library"),
        "dynlib_symbol_not_found",
    );
}

#[inline(never)]
#[cold]
pub fn error_map_diff_types(
    file_idx: u16,
    sources: &[Source],
    map_span: Span,
    map_elem_type: &DataType,
    failing_elem_span: Span,
    failing_elem_type: &DataType,
    types: TypeNames<'_>,
) -> ! {
    let holds = types.of(map_elem_type);
    let found = types.of(failing_elem_type);
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), map_span.into()),
            )
            .with_message("Invalid map types")
            .with_label(
                Label::new((src.filename.as_str(), map_span.into()))
                    .with_message(format_args!("This expression is of type {}", blue(&holds)))
                    .with_color(ariadne::Color::Blue),
            )
            .with_label(
                Label::new((src.filename.as_str(), failing_elem_span.into()))
                    .with_message(format_args!("This expression is of type {}", red(&found)))
                    .with_color(ariadne::Color::Red),
            )
            .with_note("Maps are homogeneous and can only hold one key-value type")
            .finish()
        },
        sources,
        file_idx,
        map_span,
        &format!(
            "Invalid map types: this map holds entries of type {holds} but an expression of type {found} was found"
        ),
        "map_entry_type_mismatch",
    );
}

#[inline(never)]
#[cold]
pub fn error_non_bool_condition(
    span: Span,
    condition_type: &DataType,
    file_idx: u16,
    sources: &[Source],
    types: TypeNames<'_>,
) -> ! {
    let found = types.of(condition_type);
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Invalid condition type")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!("This condition is of type {}", red(&found)))
                    .with_color(ariadne::Color::Red),
            )
            .with_note(
                "A condition is a bool: candela has no truthiness, so write the comparison out",
            )
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!("Invalid condition type: a condition is a bool, but this one is of type {found}"),
        "non_bool_condition",
    );
}

#[inline(never)]
#[cold]
pub fn error_missing_return(
    fn_name: Option<&str>,
    span: Span,
    file_idx: u16,
    sources: &[Source],
) -> ! {
    let subject = fn_name.map_or_else(
        || String::from("This function"),
        |name| format!("Function {name}"),
    );
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Missing return")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "{} returns a value on some paths and nothing on others",
                        red(&subject)
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .with_note(
                "A path that reaches the end of the body, or leaves through a bare `return;`, returns nothing",
            )
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!("Missing return: {subject} returns a value on some paths and nothing on others"),
        "missing_return",
    );
}

#[inline(never)]
#[cold]
pub fn error_unknown_struct(
    struct_name: &SmolStr,
    struct_span: Span,
    scope: &Namespace,
    sources: &[Source],
    file_idx: u16,
) -> ! {
    let help = bound_type_help(scope, struct_name, |t| blue(t));
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let report = build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), struct_span.into()),
            )
            .with_message("Unknown struct")
            .with_label(
                Label::new((src.filename.as_str(), struct_span.into()))
                    .with_message(format_args!("Unknown struct {}", red(struct_name)))
                    .with_color(ariadne::Color::Red),
            );
            match &help {
                Some(help) => report.with_help(help),
                None => report,
            }
            .finish()
        },
        sources,
        file_idx,
        struct_span,
        &format!("Unknown struct {struct_name}"),
        "unknown_struct",
    );
}

pub fn error_struct_no_such_field(
    file_idx: u16,
    struct_name: &SmolStr,
    struct_span: Span,
    struct_field_span: Span,
    struct_field_name: &SmolStr,
    sources: &[Source],
) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let report = build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), struct_field_span.into()),
            )
            .with_message("Unknown struct field")
            .with_label(
                Label::new((src.filename.as_str(), struct_span.into()))
                    .with_message(format_args!("Struct defined here"))
                    .with_color(ariadne::Color::Blue),
            )
            .with_label(
                Label::new((src.filename.as_str(), struct_field_span.into()))
                    .with_message(format_args!(
                        "There is no field {} in {}",
                        red(struct_field_name),
                        blue(struct_name)
                    ))
                    .with_color(ariadne::Color::Red),
            );

            report.finish()
        },
        sources,
        file_idx,
        struct_field_span,
        &format!("There is no field {struct_field_name} in {struct_name}"),
        "struct_no_such_field",
    );
}

/// The `..base` of a struct literal is not a value of the literal's type.
pub fn error_struct_base_type(
    file_idx: u16,
    struct_name: &SmolStr,
    base_span: Span,
    base_type: &DataType,
    sources: &[Source],
    types: TypeNames<'_>,
) -> ! {
    let given = types.of(base_type);
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), base_span.into()),
            )
            .with_message("Struct base of the wrong type")
            .with_label(
                Label::new((src.filename.as_str(), base_span.into()))
                    .with_message(format_args!(
                        "This is a {}, but the fields of {} can only come from another {}",
                        red(&given),
                        blue(struct_name),
                        blue(struct_name)
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .finish()
        },
        sources,
        file_idx,
        base_span,
        &format!(
            "The base of a {struct_name} literal is of type {given}; it must be a {struct_name}"
        ),
        "struct_base_type",
    );
}

/// `Default::default()`, which a bare `..` in a struct literal and
/// `S::default()` replaced.
#[cold]
#[inline(never)]
pub fn error_default_removed(file_idx: u16, span: Span, sources: &[Source]) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Unknown function")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "Cannot find function {}",
                        red("Default::default")
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .with_help(format_args!(
                "Default::default() is replaced by {} in a struct literal, or {}",
                blue("S { .. }"),
                blue("S::default()")
            ))
            .finish()
        },
        sources,
        file_idx,
        span,
        "Cannot find function Default::default. Default::default() is replaced by S { .. } in a struct literal, or S::default()",
        "unknown_function",
    );
}

/// A `default` function in an `impl` block on a struct that cannot stand in
/// for the struct's default: it takes parameters, or returns another type.
#[cold]
#[inline(never)]
pub fn error_struct_default_signature(
    title: &'static str,
    message: &str,
    help: &str,
    span: Span,
    file_idx: u16,
    sources: &[Source],
) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message(title)
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(message)
                    .with_color(ariadne::Color::Red),
            )
            .with_help(help)
            .finish()
        },
        sources,
        file_idx,
        span,
        message,
        "struct_default_signature",
    )
}

/// A struct is defaulted, and one of its fields has neither a declared value
/// nor a type with an empty value to fall back on.
pub fn error_struct_field_no_default(
    file_idx: u16,
    span: Span,
    struct_name: &SmolStr,
    field_name: &SmolStr,
    field_type: &DataType,
    sources: &[Source],
    types: TypeNames<'_>,
) -> ! {
    let declared = types.of(field_type);
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Struct field has no default")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "Field {} of {} is of type {}, which has no default value",
                        blue(field_name),
                        blue(struct_name),
                        red(&declared)
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .with_help(format_args!(
                "Declare one: {}",
                blue(format_args!("{field_name}: {declared} = ..."))
            ))
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!(
            "Field {field_name} of {struct_name} is of type {declared}, which has no default value; declare one with {field_name}: {declared} = ..."
        ),
        "struct_field_no_default",
    );
}

pub fn error_struct_missing_fields(
    file_idx: u16,
    struct_span: Span,
    struct_literal_span: Span,
    sources: &[Source],
    missing_fields: &[&SmolStr],
) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let report = build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), struct_literal_span.into()),
            )
            .with_message("Missing struct fields")
            .with_label(
                Label::new((src.filename.as_str(), struct_span.into()))
                    .with_message(format_args!("Struct defined here"))
                    .with_color(ariadne::Color::Blue),
            )
            .with_label(
                Label::new((src.filename.as_str(), struct_literal_span.into()))
                    .with_message(format_args!(
                        "This is missing field{} {}",
                        if missing_fields.len() > 1 { "s" } else { "" },
                        missing_fields
                            .iter()
                            .map(|f| blue(f).to_smolstr())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ))
                    .with_color(ariadne::Color::Red),
            );

            report.finish()
        },
        sources,
        file_idx,
        struct_literal_span,
        &format!(
            "Missing struct field{}: {}",
            if missing_fields.len() > 1 { "s" } else { "" },
            missing_fields
                .iter()
                .map(|f| f.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        "struct_missing_fields",
    );
}

pub fn check_args(
    args: &[Expr],
    expected_args_len: usize,
    fn_name: &str,
    span: Span,
    sources: &[Source],
    file_idx: u16,
) {
    if args.len() != expected_args_len {
        throw_compiler_error(
            &|| {
                let src = &sources[file_idx as usize];
                let report = build_report(
                    ariadne::ReportKind::Error,
                    (src.filename.as_str(), span.into()),
                )
                .with_message("Invalid argument count")
                .with_label(
                    Label::new((src.filename.as_str(), span.into()))
                        .with_message(format_args!(
                            "Function {} expects {} arguments but {} arguments were supplied",
                            blue(fn_name),
                            bold(expected_args_len),
                            bold(args.len())
                        ))
                        .with_color(ariadne::Color::Red),
                );

                report.finish()
            },
            sources,
            file_idx,
            span,
            &format!(
                "Function {fn_name} expects {expected_args_len} arguments but {} arguments were supplied",
                args.len()
            ),
            "arity_mismatch",
        );
    }
}

/// The types a call accepts, joined for a coloured report label.
///
/// The colour closes before each separator and reopens after it so the " or "
/// between two types is not painted with them. The escape codes have to be
/// part of the separator string itself: `format_args!` substitutes `{}`
/// placeholders in its format string only, so a `{RESET}` written inside one
/// of its arguments reaches the terminal as literal text.
fn joined_types(accepted: &[DataType], names: TypeNames<'_>, color: &str) -> String {
    accepted
        .iter()
        .map(|t| names.of(t).to_smolstr())
        .collect::<Vec<SmolStr>>()
        .join(&format!("{RESET} or {color}"))
}

/// The same list for the plain-text message a `Diagnostic` carries, where there
/// is no colour to reopen.
fn joined_type_names(accepted: &[DataType], names: TypeNames<'_>) -> String {
    accepted
        .iter()
        .map(|t| names.of(t).to_smolstr())
        .collect::<Vec<SmolStr>>()
        .join(" or ")
}

#[cold]
#[inline(never)]
pub fn error_invalid_obj_type(
    expected_type: &[DataType],
    perceived_type: &DataType,
    fn_name: &str,
    span: Span,
    sources: &[Source],
    file_idx: u16,
    types: TypeNames<'_>,
) -> ! {
    let perceived = types.of(perceived_type);
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let report = build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Invalid type")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "Function {} expects this expression's type to be {BLUE}{}{RESET} but here its type is {}",
                        blue(fn_name),
                        joined_types(expected_type, types, BLUE),
                        red(&perceived)
                    ))
                    .with_color(ariadne::Color::Red),
            );

            report.finish()
        },
        sources,
        file_idx,
        span,
        &format!(
            "Function {fn_name} expects this expression's type to be {} but here its type is {perceived}",
            joined_type_names(expected_type, types)
        ),
        "invalid_object_type",
    );
}

/// Reports a call to a user function whose argument count is outside
/// `min_args_len..=expected_args_len`. The two differ when trailing parameters
/// declare defaults, and the message names the range they allow.
#[allow(clippy::too_many_arguments)]
pub fn check_args_user_fn(
    args: &[Expr],
    min_args_len: usize,
    expected_args_len: usize,
    fn_name: &str,
    file_idx: u16,
    span: Span,
    fn_decl_span: (Span, u16),
    state: &State,
    args_indexes: &[Span],
) {
    let args_len = args.len();
    if args_len < min_args_len || args_len > expected_args_len {
        let expected = if min_args_len == expected_args_len {
            expected_args_len.to_string()
        } else {
            format!("{min_args_len} to {expected_args_len}")
        };
        throw_compiler_error(
            &|| {
                let src = &state.sources[file_idx as usize];
                let fn_src = &state.sources[fn_decl_span.1 as usize];
                let mut report = build_report(
                    ariadne::ReportKind::Error,
                    (src.filename.as_str(), span.into()),
                )
                .with_message("Invalid argument count")
                .with_label(
                    Label::new((fn_src.filename.as_str(), fn_decl_span.0.into()))
                        .with_message(format_args!(
                            "The function {} is defined here",
                            blue(fn_name)
                        ))
                        .with_color(ariadne::Color::Blue),
                )
                .with_label(
                    Label::new((src.filename.as_str(), span.into()))
                        .with_message(format_args!(
                            "Function {} expects {} arguments but {} arguments were supplied",
                            blue(fn_name),
                            bold(&expected),
                            bold(args.len())
                        ))
                        .with_color(ariadne::Color::Red),
                );

                if args_len > expected_args_len {
                    let span: Span = (
                        args_indexes[expected_args_len].start,
                        args_indexes[args_indexes.len() - 1].end,
                    )
                        .into();
                    report = report.with_label(
                        Label::new((src.filename.as_str(), span.into()))
                            .with_message(format_args!(
                                "{}: Remove {}",
                                blue("Help"),
                                if args_len - expected_args_len == 1 {
                                    "this argument"
                                } else {
                                    "those arguments"
                                }
                            ))
                            .with_color(ariadne::Color::Blue)
                            .with_priority(-1),
                    );
                }

                report.finish()
            },
            state.sources,
            file_idx,
            span,
            &format!(
                "Function {fn_name} expects {expected} arguments but {args_len} arguments were supplied"
            ),
            "arity_mismatch",
        );
    }
}

pub fn check_args_range(
    args: &[Expr],
    min_args_len: usize,
    max_args_len: usize,
    fn_name: &str,
    args_indexes: &[Span],
    file_idx: u16,
    sources: &[Source],
    span: Span,
) {
    if args.len() < min_args_len || args.len() > max_args_len {
        throw_compiler_error(
            &|| {
                let src = &sources[file_idx as usize];
                let mut report = build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()))
            .with_message("Invalid argument count")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "Function {} expects at least {} and at most {} arguments but {} were supplied",
                        blue(fn_name),
                        blue(min_args_len),
                        blue(max_args_len),
                        red(args.len())
                    ))
                    .with_color(ariadne::Color::Red),
            );

                if args.len() > max_args_len {
                    let span: Span = (
                        args_indexes[max_args_len].start,
                        args_indexes[args_indexes.len() - 1].end,
                    )
                        .into();
                    report = report.with_label(
                        Label::new((src.filename.as_str(), span.into()))
                            .with_message(format_args!(
                                "{}: Remove {}",
                                blue("Help"),
                                if args.len() - max_args_len == 1 {
                                    "this argument"
                                } else {
                                    "those arguments"
                                }
                            ))
                            .with_color(ariadne::Color::Blue)
                            .with_priority(-1),
                    );
                }

                report.finish()
            },
            sources,
            file_idx,
            span,
            &format!(
                "Function {fn_name} expects at least {min_args_len} and at most {max_args_len} arguments but {} were supplied",
                args.len()
            ),
            "arity_mismatch_range",
        );
    }
}

#[inline(never)]
#[cold]
pub fn error_struct_unknown_field(
    file_idx: u16,
    field_span: Span,
    field: &SmolStr,
    struct_name: &SmolStr,
    fields: &[(SmolStr, DataType, Span)],
    sources: &[Source],
) -> ! {
    if struct_name.starts_with('(') {
        error_tuple_index(
            file_idx,
            field_span,
            field,
            struct_name,
            fields.len(),
            sources,
        );
    }
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let mut report = build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), field_span.into()),
            )
            .with_message("Unknown field")
            .with_label(
                Label::new((src.filename.as_str(), field_span.into()))
                    .with_message(format_args!(
                        "The field {} isn't defined in struct {}",
                        red(field),
                        blue(struct_name)
                    ))
                    .with_color(ariadne::Color::Red),
            );

            let similar_field = find_closest_str(field, fields.iter().map(|(f, _, _)| f.as_str()));
            if let Some(similar_field) = similar_field {
                report = report.with_help(format_args!(
                    "A field with a similar name exists: {}",
                    blue(similar_field)
                ));
            } else {
                report = report.with_help(format_args!(
                    "The available fields are: {}",
                    fields
                        .iter()
                        .map(|(field, _, _)| blue(field))
                        .collect::<Vec<_>>()
                        .join(", "),
                ));
            }
            report.finish()
        },
        sources,
        file_idx,
        field_span,
        &format!("The field {field} isn't defined in struct {struct_name}"),
        "struct_field_not_defined",
    );
}

/// Reports `t.2` on a tuple of two elements, or a name after the `.` of a
/// tuple, which has no named fields.
#[cold]
#[inline(never)]
fn error_tuple_index(
    file_idx: u16,
    span: Span,
    field: &SmolStr,
    tuple: &SmolStr,
    arity: usize,
    sources: &[Source],
) -> ! {
    let message = if field.bytes().all(|b| b.is_ascii_digit()) {
        format!(
            "{tuple} has {arity} elements, numbered 0 to {}, so it has no element {field}",
            arity - 1
        )
    } else {
        format!("A tuple's elements are read by position, {tuple} has no field {field}")
    };
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("No such tuple element")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "{} has {arity} elements, so this reads none of them",
                        blue(tuple)
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .with_help(format_args!(
                "Read an element by its position, from {} to {}",
                blue(".0"),
                blue(format!(".{}", arity - 1))
            ))
            .finish()
        },
        sources,
        file_idx,
        span,
        &message,
        "tuple_index_out_of_range",
    );
}

/// Reports `t.0 = x`. A tuple is built whole and read by position; its
/// elements are not assigned one at a time.
#[cold]
#[inline(never)]
pub fn error_tuple_element_assign(
    file_idx: u16,
    span: Span,
    tuple: &SmolStr,
    sources: &[Source],
) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Tuple elements are not assigned")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "This assigns one element of a {}",
                        blue(tuple)
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .with_help(format_args!(
                "Build a new tuple instead, as in {}, or use a struct for a value whose fields change",
                blue("t = (x, t.1);")
            ))
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!("An element of a {tuple} is not assigned on its own; build a new tuple"),
        "tuple_element_assign",
    );
}

/// Reports a tuple pattern, in a `let` or a `match` arm, whose number of
/// places does not fit the value it is matched against: a value that is not
/// a tuple, or a tuple of another size.
#[cold]
#[inline(never)]
pub fn error_tuple_pattern_mismatch(
    file_idx: u16,
    span: Span,
    places: usize,
    found: &DataType,
    sources: &[Source],
    names: TypeNames<'_>,
) -> ! {
    let found = names.of(found).to_string();
    let message = format!("This pattern has {places} places, but the value is {found}");
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Tuple pattern does not fit the value")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "This pattern has {places} places, but the value is {}",
                        red(&found)
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .with_help("A tuple pattern takes a tuple with one element for each of its places")
            .finish()
        },
        sources,
        file_idx,
        span,
        &message,
        "tuple_pattern_mismatch",
    );
}

#[cold]
#[inline(never)]
pub fn error_struct_field_invalid_type(
    file_idx: u16,
    struct_name: &SmolStr,
    struct_field_span: Span,
    struct_field_name: &SmolStr,
    struct_field_type: &DataType,
    value_span: Span,
    value_type: &DataType,
    sources: &[Source],
    types: TypeNames<'_>,
) -> ! {
    let declared = types.of(struct_field_type);
    let given = types.of(value_type);
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let mut report = build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), struct_field_span.into()),
            )
            .with_message("Incompatible types")
            .with_label(
                Label::new((src.filename.as_str(), struct_field_span.into()))
                    .with_message(format_args!(
                        "Field {} in struct {} expects type {}",
                        blue(struct_field_name),
                        blue(struct_name),
                        blue(&declared)
                    ))
                    .with_color(ariadne::Color::Blue),
            )
            .with_label(
                Label::new((src.filename.as_str(), value_span.into()))
                    .with_message(format_args!("This expression is of type {}", red(&given)))
                    .with_color(ariadne::Color::Red),
            );

            if struct_field_type == &DataType::Int
                && (value_type == &DataType::Float || value_type == &DataType::String)
            {
                report = report.with_help(format_args!("Try using the {} function", blue("int()")));
            } else if struct_field_type == &DataType::Float
                && (value_type == &DataType::Int || value_type == &DataType::String)
            {
                report =
                    report.with_help(format_args!("Try using the {} function", blue("float()")));
            } else if struct_field_type == &DataType::Bool && value_type == &DataType::String {
                report =
                    report.with_help(format_args!("Try using the {} function", blue("bool()")));
            } else if struct_field_type == &DataType::String {
                report =
                    report.with_help(format_args!("Try using the {} function", blue("string()")));
            }

            report.finish()
        },
        sources,
        file_idx,
        value_span,
        &format!(
            "Field {struct_field_name} in struct {struct_name} expects type {declared}, but this expression is of type {given}"
        ),
        "struct_field_type_mismatch",
    );
}

/// A value written into a variable whose `let` declares a type the value does
/// not have: the declaration's initialiser, or a later assignment.
#[cold]
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub fn error_variable_type_mismatch(
    file_idx: u16,
    name: &str,
    declared_span: Span,
    declared_type: &DataType,
    value_span: Span,
    value_type: &DataType,
    sources: &[Source],
    types: TypeNames<'_>,
) -> ! {
    let declared = types.of(declared_type);
    let given = types.of(value_type);
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let mut report = build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), value_span.into()),
            )
            .with_message("Incompatible types")
            .with_label(
                Label::new((src.filename.as_str(), declared_span.into()))
                    .with_message(format_args!(
                        "{} is declared as {}",
                        blue(name),
                        blue(&declared)
                    ))
                    .with_color(ariadne::Color::Blue),
            )
            .with_label(
                Label::new((src.filename.as_str(), value_span.into()))
                    .with_message(format_args!("This expression is of type {}", red(&given)))
                    .with_color(ariadne::Color::Red),
            );
            report = match (declared_type, value_type) {
                (_, DataType::Unknown) => report.with_help(format_args!(
                    "The value is dynamic; name its type with {}",
                    blue(format_args!("as {declared}"))
                )),
                (DataType::Int, DataType::Float | DataType::String) => {
                    report.with_help(format_args!("Try using the {} function", blue("int()")))
                }
                (DataType::Float, DataType::Int | DataType::String) => {
                    report.with_help(format_args!("Try using the {} function", blue("float()")))
                }
                (DataType::String, _) => {
                    report.with_help(format_args!("Try using the {} function", blue("string()")))
                }
                _ => report.with_help(
                    "A variable declared with a type only holds values of that type; drop the annotation to let it change type",
                ),
            };
            report.finish()
        },
        sources,
        file_idx,
        value_span,
        &format!("{name} is declared as {declared}, but this expression is of type {given}"),
        "variable_type_mismatch",
    );
}

fn find_closest_str<'a>(name: &'a str, list: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let mut best: Option<(&str, usize)> = None;
    for candidate in list {
        let dist = levenshtein(name, candidate);
        if dist <= (name.len().max(candidate.len()) / 3).max(1)
            && best.is_none_or(|(_, d)| dist < d)
        {
            best = Some((candidate, dist));
        }
    }
    best.map(|(s, _)| s)
}

fn levenshtein(a: &str, b: &str) -> usize {
    let m = a.len();
    let n = b.len();

    let mut v0: Vec<usize> = (0..=n).collect();
    let mut v1: Vec<usize> = vec![0; n + 1];

    for i in 0..m {
        v1[0] = i + 1;

        for j in 0..n {
            let deletion_cost = v0[j + 1] + 1;
            let insertion_cost = v1[j] + 1;
            let substitution_cost = if a.as_bytes()[i] == b.as_bytes()[j] {
                v0[j]
            } else {
                v0[j] + 1
            };
            v1[j + 1] = std::cmp::min(
                deletion_cost,
                std::cmp::min(insertion_cost, substitution_cost),
            );
        }

        std::mem::swap(&mut v0, &mut v1);
    }

    v0[n]
}

#[cold]
#[inline(never)]
pub fn error_unknown_variable(
    var_name: &SmolStr,
    span: Span,
    v: &[Variable],
    file_idx: u16,
    sources: &[Source],
) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let mut report = build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Unknown variable")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "Cannot find variable {} in this scope",
                        red(var_name),
                    ))
                    .with_color(ariadne::Color::Red),
            );

            let similar_var = find_closest_str(var_name, v.iter().map(|v| v.name.as_str()));
            if let Some(similar_var) = similar_var {
                report = report.with_help(format_args!(
                    "A variable with a similar name exists: {}",
                    blue(similar_var)
                ));
            }

            report.finish()
        },
        sources,
        file_idx,
        span,
        &format!("Cannot find variable {var_name} in this scope"),
        "unknown_variable",
    )
}

#[cold]
#[inline(never)]
pub fn error_unknown_function(
    fn_name: &str,
    span: Span,
    namespace: &Namespace,
    file_idx: u16,
    sources: &[Source],
) -> ! {
    let similar_fn = find_closest_str(fn_name, namespace.fns().map(|f| f.0.as_str()));
    // A name a module declares, or a removed built-in that module now holds,
    // is a missing import rather than a typo.
    let import_help = |paint: fn(&str) -> String| {
        if let Some(replacement) = replaced_builtin(fn_name) {
            return Some(format!("{fn_name} is replaced by {}", paint(replacement)));
        }
        // A name a module this file bound under a namespace declares is
        // reached through that name, or named in the import.
        if let Some((alias, module)) = namespace
            .children
            .iter()
            .find(|(_, ns)| !ns.import_path.is_empty() && ns.find_function(&[], fn_name).is_some())
        {
            return Some(format!(
                "{fn_name} is in the module bound as {alias}. Call {}, or name it in the import: {}",
                paint(&format!("{alias}::{fn_name}")),
                paint(&format!(
                    "import \"{}\" {{ {fn_name} }};",
                    module.import_path
                )),
            ));
        }
        removed_builtin(fn_name)
            .map(|(module, name)| {
                // The module may already be bound, under its name or another.
                let bound = namespace
                    .children
                    .iter()
                    .find(|(_, ns)| ns.import_path.strip_prefix("std/") == Some(module));
                match bound {
                    Some((alias, _)) => format!(
                        "{fn_name} is now {} in std/{module}",
                        paint(&format!("{alias}::{name}")),
                    ),
                    None => format!(
                        "{fn_name} is now {} in std/{module}. Import it with {}",
                        paint(&format!("{module}::{name}")),
                        paint(&format!("import \"std/{module}\";")),
                    ),
                }
            })
            .or_else(|| {
                std_index::module_declaring(fn_name).map(|module| {
                    format!(
                        "{fn_name} is in std/{module}. Import it with {} and call {}",
                        paint(&format!("import \"std/{module}\";")),
                        paint(&format!("{module}::{fn_name}")),
                    )
                })
            })
    };
    let plain_help = import_help(|t| t.to_owned());
    let import_help = import_help(|t| blue(t));
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let mut report = build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Unknown function")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "Cannot find function {} in this scope",
                        red(fn_name),
                    ))
                    .with_color(ariadne::Color::Red),
            );

            if let Some(help) = &import_help {
                report = report.with_help(help);
            } else if let Some(similar_fn) = similar_fn {
                report = report.with_help(format_args!(
                    "A function with a similar name exists: {}",
                    blue(similar_fn)
                ));
            }

            report.finish()
        },
        sources,
        file_idx,
        span,
        &plain_help.map_or_else(
            || format!("Cannot find function {fn_name} in this scope"),
            |help| format!("Cannot find function {fn_name} in this scope. {help}"),
        ),
        "unknown_function",
    )
}

/// Whether `method` is one of the removed fallback readers, called on an
/// option or a result.
fn removed_fallback(method: &str, type_name: &str) -> bool {
    matches!(method, "unwrap_or" | "unwrap_or_else" | "unwrap_or_default")
        && (type_name.starts_with("Option")
            || type_name.starts_with("Result")
            || type_name.ends_with('?')
            || type_name.contains('!'))
}

/// A `recv.method(...)` call where `recv`'s static type is the struct `type_name`
/// but no `impl type_name { fn method ... }` exists (and `method` is not a field,
/// which the parser already distinguished by the call parentheses).
#[cold]
#[inline(never)]
pub fn error_no_such_method(
    method: &str,
    type_name: &str,
    span: Span,
    file_idx: u16,
    sources: &[Source],
) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Unknown method")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "No method {} on type {}",
                        red(method),
                        blue(type_name),
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .with_help(if removed_fallback(method, type_name) {
                // The one spelling of a fallback is `else`.
                format!(
                    "{method} was removed. A fallback is written with {}, as in {}",
                    blue("else"),
                    blue("x else fallback"),
                )
            } else if type_name.starts_with('(') {
                // A tuple takes no methods; a value that needs one is a struct.
                format!(
                    "A tuple has no methods. Pass it to a function, or make it a {} with an {} block",
                    blue("struct"),
                    blue("impl")
                )
            } else {
                format!(
                    "Define it with {}",
                    blue(format_args!(
                        "impl {type_name} {{ fn {method}(self, ...) {{ ... }} }}"
                    )),
                )
            })
            .finish()
        },
        sources,
        file_idx,
        span,
        &if removed_fallback(method, type_name) {
            format!("No method {method} on type {type_name}: write x else fallback")
        } else {
            format!("No method {method} on type {type_name}")
        },
        "no_such_method",
    )
}

/// A dot call that reaches an `impl` function declared with no parameters,
/// which has no receiver to take the value in front of the dot.
#[cold]
#[inline(never)]
pub fn error_method_without_receiver(
    method: &str,
    type_name: &str,
    span: Span,
    decl: (Span, u16),
    file_idx: u16,
    sources: &[Source],
) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let decl_src = &sources[decl.1 as usize];
            let report = build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Function takes no receiver")
            .with_label(
                Label::new((decl_src.filename.as_str(), decl.0.into()))
                    .with_message(format_args!(
                        "{} has no {} parameter first",
                        blue(method),
                        blue("self")
                    ))
                    .with_color(ariadne::Color::Blue),
            )
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "{} in impl {} takes no receiver, so it cannot be called on a value",
                        red(method),
                        blue(type_name),
                    ))
                    .with_color(ariadne::Color::Red),
            );
            report
                .with_help(format_args!(
                    "Call it by its path, {}, or make it a method by naming its first parameter {}: {}",
                    blue(format_args!("{type_name}::{method}(...)")),
                    blue("self"),
                    blue(format_args!("fn {method}(self, ...)"))
                ))
                .finish()
        },
        sources,
        file_idx,
        span,
        &format!(
            "{method} in impl {type_name} takes no receiver, so it cannot be called on a value"
        ),
        "method_without_receiver",
    )
}

/// A path call, `Type::method()`, that reaches an `impl` function declaring a
/// receiver: it is a method, called on a value with a dot.
#[cold]
#[inline(never)]
pub fn error_path_call_with_receiver(
    method: &str,
    type_name: &str,
    span: Span,
    decl: (Span, u16),
    file_idx: u16,
    sources: &[Source],
) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let decl_src = &sources[decl.1 as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Method called by its path")
            .with_label(
                Label::new((decl_src.filename.as_str(), decl.0.into()))
                    .with_message(format_args!(
                        "{} takes a receiver as its first parameter",
                        blue(method)
                    ))
                    .with_color(ariadne::Color::Blue),
            )
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "{} in impl {} is a method, so it is called on a value",
                        red(method),
                        blue(type_name),
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .with_help(format_args!(
                "Call it with a dot: {}",
                blue(format_args!("value.{method}(...)"))
            ))
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!(
            "{method} in impl {type_name} is a method, so it is called on a value: value.{method}(...)"
        ),
        "path_call_with_receiver",
    )
}

/// Reports a `match` used as a value that has no `_` arm while its
/// scrutinee is not an enum, so no list of arms can be seen to cover it.
#[cold]
#[inline(never)]
pub fn error_match_value_without_wildcard(span: Span, file_idx: u16, sources: &[Source]) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Match used as a value does not cover every case")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message("This match has no value when no arm matches")
                    .with_color(ariadne::Color::Red),
            )
            .with_help(format_args!(
                "Add a last arm {} that gives the value for every other case",
                blue("_ => ...")
            ))
            .finish()
        },
        sources,
        file_idx,
        span,
        "A match used as a value needs a `_` arm unless it matches an enum and lists every variant",
        "match_without_wildcard",
    )
}

/// Reports a `|` alternative of a match arm that binds other names, or the
/// same names at other types, than the first alternative of that arm. The
/// arm body reads its bindings whichever alternative matched.
#[cold]
#[inline(never)]
pub fn error_pattern_bindings_differ(
    expected: &[(SmolStr, DataType)],
    found: &[(SmolStr, DataType)],
    span: Span,
    file_idx: u16,
    sources: &[Source],
    types: TypeNames<'_>,
) -> ! {
    let list = |bound: &[(SmolStr, DataType)]| {
        if bound.is_empty() {
            return String::from("nothing");
        }
        bound
            .iter()
            .map(|(name, ty)| format!("{name}: {}", types.of(ty)))
            .collect::<Vec<String>>()
            .join(", ")
    };
    let expected = list(expected);
    let found = list(found);
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Pattern alternatives bind different names")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "This alternative binds {}, the first one binds {}",
                        red(&found),
                        blue(&expected)
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .with_note(
                "The arm body runs whichever alternative matched, so every alternative binds the same names at the same types",
            )
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!(
            "This alternative binds {found}, but the first alternative of the arm binds {expected}"
        ),
        "pattern_bindings_differ",
    )
}

/// Reports a dot call whose receiver names a `host` or `dylib` block rather
/// than a value. A block is a namespace, and a namespace is reached with `::`.
#[cold]
#[inline(never)]
pub fn error_block_dot_call(
    block: &str,
    function: &str,
    span: Span,
    file_idx: u16,
    sources: &[Source],
) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Block function called with a dot")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "{} names a block, not a value, so it has no methods",
                        red(block)
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .with_help(format_args!(
                "Reach a block's functions with ::, as in {}",
                blue(format_args!("{block}::{function}(...)"))
            ))
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!("{block} names a block, not a value: call {block}::{function} instead"),
        "block_dot_call",
    )
}

/// Generic diagnostic for enum-specific compile errors (unknown variant, wrong
/// payload arity, non-identifier pattern binder, non-exhaustive match).
#[cold]
#[inline(never)]
pub fn error_enum(
    title: &'static str,
    message: &str,
    span: Span,
    file_idx: u16,
    sources: &[Source],
) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message(title)
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(message)
                    .with_color(ariadne::Color::Red),
            )
            .finish()
        },
        sources,
        file_idx,
        span,
        message,
        "enum_error",
    )
}

/// The errors an operator method earns, all reported at one span with one
/// help line.
///
/// `code` is what a `catch` and an editor read, so each mistake keeps its own:
/// `operator_method_arity` for the wrong parameter count,
/// `operator_method_on_builtin` for an operator on a built-in type,
/// `operator_method_receiver` for a first parameter annotated as another type,
/// and `operator_method_return_type` for a method whose result the operator
/// cannot use.
#[cold]
#[inline(never)]
pub fn error_operator_method(
    title: &'static str,
    message: &str,
    help: &str,
    code: &'static str,
    span: Span,
    file_idx: u16,
    sources: &[Source],
) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message(title)
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(message)
                    .with_color(ariadne::Color::Red),
            )
            .with_help(help)
            .finish()
        },
        sources,
        file_idx,
        span,
        message,
        code,
    )
}

/// A mistake reported at one span with an optional help line: an `is` or an
/// `as`, a variant written with the wrong shape, a header naming no type.
/// `code` is what a `catch` and an editor read.
#[cold]
#[inline(never)]
pub fn error_type_test(
    title: &'static str,
    message: &str,
    help: Option<&str>,
    code: &'static str,
    span: Span,
    file_idx: u16,
    sources: &[Source],
) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let mut report = build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message(title)
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(message)
                    .with_color(ariadne::Color::Red),
            );
            if let Some(help) = help {
                report = report.with_help(help);
            }
            report.finish()
        },
        sources,
        file_idx,
        span,
        &help.map_or_else(|| message.to_owned(), |help| format!("{message}. {help}")),
        code,
    )
}

/// A `match` whose arms name variants of `enum_name`, on a scrutinee of type
/// `scrut_type` instead. Only an enum value carries the variant tag the arms
/// dispatch on. A bare parameter reaches here when its call site passes a value
/// the compiler has no type for, an element of an empty array literal included.
#[cold]
#[inline(never)]
pub fn error_match_not_enum(
    enum_name: &str,
    scrut_type: &DataType,
    span: Span,
    file_idx: u16,
    sources: &[Source],
    types: TypeNames<'_>,
) -> ! {
    let matched = types.of(scrut_type);
    let message = format!(
        "These arms match variants of enum {enum_name}, but the matched value is {matched}"
    );
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Match on a non-enum value")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "These arms match variants of enum {}, but the matched value is {}",
                        blue(enum_name),
                        red(&matched),
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .with_help(format_args!(
                "Match variants only against a value of type {}",
                blue(enum_name),
            ))
            .with_note(
                "A parameter takes the type its call site passes, and an element of an empty array literal is null",
            )
            .finish()
        },
        sources,
        file_idx,
        span,
        &message,
        "match_not_enum",
    )
}

/// A `match` arm whose pattern is qualified with an enum that is not the one
/// the matched value has. Only the scrutinee's own variants carry tags the
/// match dispatches on, so a pattern qualified with another enum names a
/// variant this match can never reach, however the two spellings line up.
#[cold]
#[inline(never)]
pub fn error_pattern_enum_mismatch(
    pattern: &str,
    pattern_enum: &str,
    scrut_enum: &str,
    span: Span,
    file_idx: u16,
    sources: &[Source],
) -> ! {
    let message =
        format!("{pattern} is a variant of enum {pattern_enum}, but this match is on {scrut_enum}");
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Variant pattern from another enum")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "{} is a variant of enum {}, but this match is on {}",
                        red(pattern),
                        red(pattern_enum),
                        blue(scrut_enum),
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .with_help(format_args!(
                "Qualify the pattern with {} instead, or leave the variant name bare",
                blue(scrut_enum),
            ))
            .finish()
        },
        sources,
        file_idx,
        span,
        &message,
        "pattern_enum_mismatch",
    )
}

/// The help for a type written bare that a module this file bound under a
/// namespace declares: write it behind the module's name, or name it in the
/// import.
fn bound_type_help(scope: &Namespace, name: &str, paint: fn(&str) -> String) -> Option<String> {
    let (alias, module) = scope.children.iter().find(|(_, ns)| {
        !ns.import_path.is_empty()
            && ns.symbols.iter().any(|(n, kind)| {
                n == name
                    && matches!(
                        kind,
                        SymbolKind::Struct(_) | SymbolKind::Enum(_) | SymbolKind::Template(_)
                    )
            })
    })?;
    Some(format!(
        "{name} is in the module bound as {alias}. Write {}, or name it in the import: {}",
        paint(&format!("{alias}::{name}")),
        paint(&format!("import \"{}\" {{ {name} }};", module.import_path)),
    ))
}

#[cold]
#[inline(never)]
pub fn error_unknown_namespace(
    namespace: &[SmolStr],
    span: Span,
    scope: &Namespace,
    file_idx: u16,
    sources: &[Source],
) -> ! {
    // A type a module bound under a namespace declares, written bare in front
    // of `::` (`Set<int>::new()` after `import "std/set";`), is reached
    // through the module's name.
    if let [name] = namespace
        && let Some(help) = bound_type_help(scope, name, |t| blue(t))
    {
        let plain = format!(
            "{name} is not a valid namespace. {}",
            bound_type_help(scope, name, str::to_owned).unwrap_or_default()
        );
        throw_compiler_error(
            &|| {
                let src = &sources[file_idx as usize];
                build_report(
                    ariadne::ReportKind::Error,
                    (src.filename.as_str(), span.into()),
                )
                .with_message("Unknown namespace")
                .with_label(
                    Label::new((src.filename.as_str(), span.into()))
                        .with_message(format_args!("{} is not a valid namespace", red(name)))
                        .with_color(ariadne::Color::Red),
                )
                .with_help(&help)
                .finish()
            },
            sources,
            file_idx,
            span,
            &plain,
            "unknown_namespace",
        );
    }
    // A namespace a standard library module would bind is a missing import.
    let module = match namespace {
        [name] if std_index::module_exists(name) => Some(name),
        _ => None,
    };
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let mut report = build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Unknown namespace")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "{} is not a valid namespace",
                        red(namespace.join("::")),
                    ))
                    .with_color(ariadne::Color::Red),
            );
            if let Some(module) = module {
                report = report.with_help(format_args!(
                    "{module} is the std/{module} module. Import it with {}",
                    blue(format_args!("import \"std/{module}\";")),
                ));
            }

            report.finish()
        },
        sources,
        file_idx,
        span,
        &module.map_or_else(
            || format!("{} is not a valid namespace", namespace.join("::")),
            |module| {
                format!(
                    "{module} is not a valid namespace. It is the std/{module} module: import it with import \"std/{module}\";"
                )
            },
        ),
        "unknown_namespace",
    )
}

#[cold]
#[inline(never)]
pub fn error_unknown_function_in_namespace(
    fn_name: &str,
    path: &[SmolStr],
    span: Span,
    file_idx: u16,
    state: &State,
) -> ! {
    let namespace_str = path.join("::");
    let sources = &*state.sources;
    // A namespace is declared either by the source being compiled, where it is
    // a node of the namespace tree, or by a `host`/`dylib` block, where it is a
    // dynamic-library entry with no node of its own. Both kinds declare the
    // functions this call could have meant, and a path that neither kind
    // declares is not a namespace at all.
    let declared = state.scope(file_idx).resolve(path);
    let library = match path {
        [name] => state.dyn_libs.iter().find(|lib| lib.name == *name),
        _ => None,
    };
    if declared.is_none() && library.is_none() {
        error_unknown_namespace(path, span, state.scope(file_idx), file_idx, sources);
    }
    // A function a type in the namespace declares in its `impl` block is
    // called behind the type's name: `set::Set<T>::new()`, not `set::new()`.
    let type_fn = declared.and_then(|namespace| {
        namespace
            .symbols
            .iter()
            .find_map(|(name, kind)| match kind {
                SymbolKind::Struct(_) | SymbolKind::Enum(_) => {
                    let mangled = crate::compiler::expr::mangle_method(name, fn_name);
                    state
                        .fns
                        .iter()
                        .find(|f| {
                            f.name == mangled
                                && !crate::compiler::expr::takes_receiver(
                                    f.args.iter().map(|a| a.0.as_str()),
                                )
                        })
                        .map(|f| {
                            format!(
                                "{name}::{fn_name}({})",
                                if f.args.is_empty() { "" } else { "..." }
                            )
                        })
                }
                SymbolKind::Template(template) => state
                    .generics
                    .path_fn_of_template(*template as usize, fn_name),
                SymbolKind::Fn(_) | SymbolKind::Attribute(_) => None,
            })
    });
    // A std function the module renamed when its name took over the prefix
    // (`assert::assert_eq` is `assert::eq`) is named outright.
    let type_fn = type_fn
        .map(|f| format!("{namespace_str}::{f}"))
        .or_else(|| {
            removed_builtin(fn_name)
                .filter(|(module, _)| {
                    declared.is_some_and(|ns| ns.import_path.strip_prefix("std/") == Some(*module))
                })
                .map(|(_, name)| format!("{namespace_str}::{name}"))
        });
    let similar_fn = find_closest_str(
        fn_name,
        declared
            .into_iter()
            .flat_map(|namespace| namespace.fns().map(|s| s.0.as_str()))
            .chain(
                library
                    .into_iter()
                    .flat_map(|lib| lib.fns.iter().map(|f| f.name.as_str())),
            ),
    );
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let mut report = build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Unknown function in namespace")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "Cannot find function {} in namespace {}",
                        red(fn_name),
                        blue(&namespace_str)
                    ))
                    .with_color(ariadne::Color::Red),
            );

            if let Some(type_fn) = &type_fn {
                report = report.with_help(format_args!("Call it as {}", blue(type_fn)));
            } else if let Some(similar_fn) = similar_fn {
                report = report.with_help(format_args!(
                    "A function with a similar name exists: {}",
                    blue(format_args!("{namespace_str}::{similar_fn}"))
                ));
            }

            report.finish()
        },
        sources,
        file_idx,
        span,
        &type_fn.as_ref().map_or_else(
            || format!("Cannot find function {fn_name} in namespace {namespace_str}"),
            |type_fn| {
                format!(
                    "Cannot find function {fn_name} in namespace {namespace_str}. Call it as {type_fn}"
                )
            },
        ),
        "unknown_function_in_namespace",
    )
}

#[cold]
#[inline(never)]
pub fn error_function_already_defined(
    func: &Function,
    redeclaration_span: Span,
    file_idx: u16,
    sources: &[Source],
) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let fn_src = &sources[func.src_file as usize];
            let report = build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), redeclaration_span.into()),
            )
            .with_message(format_args!("Function already exists"))
            .with_label(
                Label::new((fn_src.filename.as_str(), func.name_span.into()))
                    .with_message(format_args!("Already defined here"))
                    .with_color(ariadne::Color::Blue),
            )
            .with_label(
                Label::new((src.filename.as_str(), redeclaration_span.into()))
                    .with_message(format_args!(
                        "Function {} is already defined",
                        blue(&func.name)
                    ))
                    .with_color(ariadne::Color::Red),
            );

            report.finish()
        },
        sources,
        file_idx,
        redeclaration_span,
        &format!("Function {} is already defined", func.name),
        "function_already_defined",
    )
}

#[cold]
#[inline(never)]
pub fn error_op(
    l: &DataType,
    r: &DataType,
    op: &str,
    span_l: Span,
    span_r: Span,
    file_idx: u16,
    sources: &[Source],
    types: TypeNames<'_>,
) -> ! {
    let left = types.of(l);
    let right = types.of(r);
    let unary_shape = ((op == "-" || op == "~") && l == &DataType::Null) || op == "!";
    // A struct or an enum reaches an operator through a method it defines, so
    // the report names the method that would make this expression work. The
    // derived operators have none of their own: `>` names `<`, because that is
    // what a type writes to get both.
    let receiver = if unary_shape { r } else { l };
    // An `Option` or a `Result` in arithmetic is almost always a lookup whose
    // value was meant, so the report says how to take the value out rather
    // than how to give the wrapper an operator.
    let wrapper = [l, r].into_iter().find_map(|side| match side {
        DataType::Enum(id) => {
            let variants: Vec<&str> = types.enums[*id as usize]
                .variants
                .iter()
                .map(|v| v.name.as_str())
                .collect();
            match variants.as_slice() {
                ["Some", "None"] | ["None", "Some"] => Some(("Option", side)),
                ["Ok", "Err"] | ["Err", "Ok"] => Some(("Result", side)),
                _ => None,
            }
        }
        _ => None,
    });
    let define_it = operator_method(op).and_then(|(method, _)| {
        if let Some((kind, side)) = wrapper {
            return Some(format!(
                "{} is an {kind} around the value. Take the value out first with {}, {}, {} or a {}",
                blue(types.of(side)),
                blue("?"),
                blue(".unwrap()"),
                blue("else default"),
                blue("match"),
            ));
        }
        if !matches!(receiver, DataType::Struct(_) | DataType::Enum(_)) {
            return None;
        }
        // A tuple takes no methods, so no `impl` gives it an operator.
        if let DataType::Struct(id) = receiver
            && types
                .structs
                .get(*id as usize)
                .is_some_and(|s| s.is_tuple())
        {
            return None;
        }
        let name = types.of(receiver);
        Some(format!(
            "Define it with {}",
            blue(if unary_shape {
                format!("impl {name} {{ fn {method}(self) -> ... }}")
            } else {
                format!("impl {name} {{ fn {method}(self, other: {name}) -> ... }}")
            })
        ))
    });
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let mut report = build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span_l.extend(span_r).into()),
            );

            if unary_shape {
                report = report
                    .with_message(format_args!(
                        "Cannot perform operation {} {}",
                        red(op),
                        blue(&right)
                    ))
                    .with_label(
                        Label::new((src.filename.as_str(), span_r.into()))
                            .with_message(format_args!(
                                "This expression is of type {}",
                                blue(&right)
                            ))
                            .with_color(ariadne::Color::Red),
                    );
            } else {
                report = report
                    .with_message(format_args!(
                        "Cannot perform operation {} {} {}",
                        blue(&left),
                        red(op),
                        green(&right)
                    ))
                    .with_label(
                        Label::new((src.filename.as_str(), span_l.into()))
                            .with_message(format_args!(
                                "This expression is of type {}",
                                blue(&left)
                            ))
                            .with_color(ariadne::Color::Red),
                    )
                    .with_label(
                        Label::new((src.filename.as_str(), span_r.into()))
                            .with_message(format_args!(
                                "This expression is of type {}",
                                green(&right)
                            ))
                            .with_color(ariadne::Color::Red),
                    );
            }

            if op == "+" {
                report = report.with_note(format_args!(
                    "The supported types are:\n- {} {} {}\n- {} {} {}\n- {} {} {}\n- {} {} {}",
                    blue(DataType::Int),
                    red(op),
                    green(DataType::Int),
                    blue(DataType::Float),
                    red(op),
                    green(DataType::Float),
                    blue(DataType::String),
                    red(op),
                    green(DataType::String),
                    blue("T[]"),
                    red(op),
                    green("T[]")
                ));
            } else if op == "-" && l == &DataType::Null {
                report = report.with_note(format_args!(
                    "The supported types are:\n- {} {}\n- {} {}",
                    red(op),
                    blue(DataType::Int),
                    red(op),
                    green(DataType::Float),
                ));
            } else if op == ">" || op == ">=" || op == "<" || op == "<=" {
                report = report.with_note(format_args!(
                    "The supported types are:\n- {} {} {}\n- {} {} {}\n- {} {} {}",
                    blue(DataType::Int),
                    red(op),
                    green(DataType::Int),
                    blue(DataType::Float),
                    red(op),
                    green(DataType::Float),
                    blue(DataType::String),
                    red(op),
                    green(DataType::String),
                ));
            } else if op == "*" || op == "/" || op == "-" || op == "%" || op == "^" {
                report = report.with_note(format_args!(
                    "The supported types are:\n- {} {} {}\n- {} {} {}",
                    blue(DataType::Int),
                    red(op),
                    green(DataType::Int),
                    blue(DataType::Float),
                    red(op),
                    green(DataType::Float),
                ));
            } else if op == "&" || op == "|" || op == "^^" || op == "<<" || op == ">>" {
                report = report.with_note(format_args!(
                    "The supported types are:\n- {} {} {}",
                    blue(DataType::Int),
                    red(op),
                    green(DataType::Int),
                ));
            } else if op == "~" {
                report = report.with_note(format_args!(
                    "The supported types are:\n- {} {}",
                    red(op),
                    blue(DataType::Int),
                ));
            } else if op == "&&" || op == "||" {
                report = report.with_note(format_args!(
                    "The supported types are:\n- {} {} {}",
                    blue(DataType::Bool),
                    red(op),
                    green(DataType::Bool),
                ));
            } else if op == "!" {
                report = report.with_note(format_args!(
                    "The supported types are:\n- {} {}",
                    red(op),
                    blue(DataType::Bool),
                ));
            }

            if let Some(help) = &define_it {
                report = report.with_help(help);
            }

            report.finish()
        },
        sources,
        file_idx,
        span_l.extend(span_r),
        &if unary_shape {
            format!("Cannot perform operation {op} {right}")
        } else {
            format!("Cannot perform operation {left} {op} {right}")
        },
        "invalid_operation",
    );
}

#[cold]
#[inline(never)]
pub fn error_unknown_type(
    span: Span,
    file_idx: u16,
    t: &str,
    sources: &[Source],
    namespace: &Namespace,
) -> ! {
    let closest_struct = find_closest_str(t, namespace.structs().map(|s| s.0.as_str()));
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let mut report = build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message(format_args!("Unknown type {}", red(t)))
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!("This isn't a valid type"))
                    .with_color(ariadne::Color::Red),
            );

            if let Some(s) = closest_struct {
                report = report.with_help(format_args!(
                    "A struct with a similar name exists: {}",
                    blue(s)
                ));
            }

            report.finish()
        },
        sources,
        file_idx,
        span,
        &format!("Unknown type {t}"),
        "unknown_type",
    )
}

#[cold]
#[inline(never)]
pub fn error_unknown_type_with_namespace(
    span: Span,
    file_idx: u16,
    t: &str,
    sources: &[Source],
    namespace: &Namespace,
    path: &[SmolStr],
) -> ! {
    let namespace_str = path.join("::");
    let namespace = namespace.walk_to_namespace(path, span, file_idx, sources);
    let closest_struct = find_closest_str(t, namespace.structs().map(|s| s.0.as_str()));
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let mut report = build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message(format_args!("Unknown type {}", red(t)))
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!("This isn't a valid type"))
                    .with_color(ariadne::Color::Red),
            );

            if let Some(s) = closest_struct {
                report = report.with_help(format_args!(
                    "A struct with a similar name exists: {}::{}",
                    blue(&namespace_str),
                    blue(s)
                ));
            }

            report.finish()
        },
        sources,
        file_idx,
        span,
        &format!("Unknown type {t}"),
        "unknown_type_in_namespace",
    )
}

#[cold]
#[inline(never)]
pub fn error_duplicate_map_key(
    key_first_span: Span,
    key_repeat_span: Span,
    span: Span,
    file_idx: u16,
    sources: &[Source],
) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message(format_args!("Key is defined more than once in map"))
            .with_label(
                Label::new((src.filename.as_str(), key_first_span.into()))
                    .with_message(format_args!("This key is first defined here"))
                    .with_color(ariadne::Color::Blue),
            )
            .with_label(
                Label::new((src.filename.as_str(), key_repeat_span.into()))
                    .with_message(format_args!("It's then redefined here"))
                    .with_color(ariadne::Color::Red),
            )
            .finish()
        },
        sources,
        file_idx,
        key_repeat_span,
        "Key is defined more than once in map",
        "duplicate_map_key",
    );
}

#[cold]
#[inline(never)]
pub fn error_not_literal_map_key(
    key_span: Span,
    map_span: Span,
    file_idx: u16,
    sources: &[Source],
) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), map_span.into()),
            )
            .with_message(format_args!("Non-literal map key"))
            .with_label(
                Label::new((src.filename.as_str(), key_span.into()))
                    .with_message(format_args!("This map key is not a literal."))
                    .with_color(ariadne::Color::Blue),
            )
            .with_note("Map keys must be literals. However, fret not, this requirement will soon be removed!")
            .finish()
        },
        sources,
        file_idx,
        key_span,
        "Map keys must be literals",
        "map_key_not_literal",
    );
}

/// An argument a call passes that does not fit the parameter it lands on.
///
/// `param` is that parameter's index, when the function's declaration is
/// known: the message names the parameter and the error points at where it is
/// declared.
pub struct ArgMismatch<'a> {
    pub perceived_type: &'a DataType,
    pub expected_type: &'a DataType,
    pub arg_span: Span,
    pub fn_name: &'a str,
    pub fn_decl_span: Option<(Span, u16)>,
    pub param: Option<(&'a str, usize)>,
}

#[cold]
#[inline(never)]
pub fn error_function_arg_invalid_type(
    mismatch: &ArgMismatch<'_>,
    file_idx: u16,
    sources: &[Source],
    types: TypeNames<'_>,
) -> ! {
    function_arg_invalid_type(mismatch, file_idx, sources, types, true);
    unreachable!("a fatal argument error unwinds")
}

/// [`error_function_arg_invalid_type`] for an argument of a call that has more
/// than one: every one but the last is reported this way and the compile goes
/// on to the next, so each shows.
#[cold]
#[inline(never)]
pub fn report_function_arg_invalid_type(
    mismatch: &ArgMismatch<'_>,
    file_idx: u16,
    sources: &[Source],
    types: TypeNames<'_>,
) {
    function_arg_invalid_type(mismatch, file_idx, sources, types, false);
}

fn function_arg_invalid_type(
    mismatch: &ArgMismatch<'_>,
    file_idx: u16,
    sources: &[Source],
    types: TypeNames<'_>,
    fatal: bool,
) {
    let ArgMismatch {
        perceived_type,
        expected_type,
        arg_span,
        fn_name,
        fn_decl_span,
        param,
    } = *mismatch;
    let expected = types.of(expected_type);
    let perceived = types.of(perceived_type);
    // Where the parameter is declared, found in the declaration's text.
    let param_decl = param.and_then(|(name, index)| {
        let (fn_span, fn_file) = fn_decl_span?;
        let span = param_spans(&sources[fn_file as usize].contents, fn_span)
            .get(index)
            .copied()?;
        Some((name, span, fn_file))
    });
    let message = match param {
        Some((name, _)) => format!(
            "Parameter {name} of {fn_name} takes {expected}, but this argument is {perceived}"
        ),
        None => format!(
            "Function {fn_name} expects this argument's type to be {expected}, but this expression's type is {perceived}"
        ),
    };
    let related: Vec<crate::errors::RelatedSpan> = match (param_decl, fn_decl_span) {
        (Some((name, span, file)), _) => {
            vec![(file, span, format!("{name}: {expected} is declared here"))]
        }
        (None, Some((span, file))) => vec![(file, span, format!("{fn_name} is declared here"))],
        (None, None) => Vec::new(),
    };
    let report = || {
        let src = &sources[file_idx as usize];
        let mut report = build_report(
            ariadne::ReportKind::Error,
            (src.filename.as_str(), arg_span.into()),
        )
        .with_message(format_args!("Invalid argument type"));

        if let Some((name, span, file)) = param_decl {
            let fn_src = &sources[file as usize];
            report = report.with_label(
                Label::new((fn_src.filename.as_str(), span.into()))
                    .with_message(format_args!("Parameter {} is declared here", blue(name)))
                    .with_color(ariadne::Color::Blue),
            );
        } else if let Some((fn_span, fn_file_idx)) = fn_decl_span {
            let fn_src = &sources[fn_file_idx as usize];
            report = report.with_label(
                Label::new((fn_src.filename.as_str(), fn_span.into()))
                    .with_message("Function is defined here")
                    .with_color(ariadne::Color::Blue),
            );
        }

        report = report.with_label(
            Label::new((src.filename.as_str(), arg_span.into()))
                .with_message(match param {
                    Some((name, _)) => format!(
                        "Parameter {} of {} takes {}, but this argument is {}",
                        blue(name),
                        blue(fn_name),
                        green(&expected),
                        red(&perceived)
                    ),
                    None => format!(
                        "Function {} expects this argument's type to be {}, but this expression's type is {}",
                        blue(fn_name),
                        green(&expected),
                        red(&perceived)
                    ),
                })
                .with_color(ariadne::Color::Red),
        );

        report.finish()
    };
    if fatal {
        throw_compiler_error_related(
            &report,
            sources,
            file_idx,
            arg_span,
            &message,
            "argument_type_mismatch",
            &related,
        );
    }
    report_compiler_error(
        &report,
        sources,
        file_idx,
        arg_span,
        &message,
        "argument_type_mismatch",
        &related,
    );
}

/// The span of each parameter in the declaration whose name is at `name_span`
/// in `text`: `a: int` in `fn f(a: int, b)`. Read from the text because the
/// function table keeps no span per parameter; only an error reads it.
#[must_use]
pub fn param_spans(text: &str, name_span: Span) -> Vec<Span> {
    let bytes = text.as_bytes();
    let mut i = name_span.end as usize;
    // Past the type parameters, `fn first<T>(...)`, to the opening paren.
    let mut angle = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'<' => angle += 1,
            b'>' => angle = angle.saturating_sub(1),
            b'(' if angle == 0 => break,
            b'{' | b';' => return Vec::new(),
            _ => {}
        }
        i += 1;
    }
    let mut spans = Vec::new();
    let mut depth = 0usize;
    let mut start = i + 1;
    let push = |spans: &mut Vec<Span>, from: usize, to: usize| {
        let segment = &text[from..to];
        let lead = segment.len() - segment.trim_start().len();
        let trimmed = segment.trim();
        if !trimmed.is_empty() {
            let at = (from + lead) as u32;
            spans.push((at, at + trimmed.len() as u32).into());
        }
    };
    i += 1;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'{' | b'<' => depth += 1,
            b')' if depth == 0 => {
                push(&mut spans, start, i);
                return spans;
            }
            b')' | b']' | b'}' | b'>' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                push(&mut spans, start, i);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    spans
}

#[cold]
#[inline(never)]
pub fn error_function_arg_invalid_type_multiple(
    perceived_type: &DataType,
    expected_type: &[DataType],
    arg_span: Span,
    fn_name: &str,
    fn_decl_span: Option<(Span, u16)>,
    file_idx: u16,
    sources: &[Source],
    types: TypeNames<'_>,
) -> ! {
    let perceived = types.of(perceived_type);
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let mut report = build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), arg_span.into()),
            )
            .with_message(format_args!("Invalid argument type"));

            if let Some((fn_span, fn_file_idx)) = fn_decl_span {
                let fn_src = &sources[fn_file_idx as usize];
                report = report.with_label(
                    Label::new((fn_src.filename.as_str(), fn_span.into()))
                        .with_message("Function is defined here")
                        .with_color(ariadne::Color::Blue),
                );
            }

            report = report.with_label(
                Label::new((src.filename.as_str(), arg_span.into()))
                    .with_message(format_args!(
                        "Function {} expects this argument to be of type {GREEN}{}{RESET}, but this expression's type is {}",
                        blue(fn_name),
                        joined_types(expected_type, types, GREEN),
                        red(&perceived)
                    ))
                    .with_color(ariadne::Color::Red),
            );

            report.finish()
        },
        sources,
        file_idx,
        arg_span,
        &format!(
            "Function {fn_name} expects this argument to be of type {}, but this expression's type is {perceived}",
            joined_type_names(expected_type, types)
        ),
        "argument_type_mismatch",
    );
}

pub fn error_range_invalid_type(
    span: Span,
    perceived_type: &DataType,
    file_idx: u16,
    sources: &[Source],
    types: TypeNames<'_>,
) -> ! {
    let perceived = types.of(perceived_type);
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let report = build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message(format_args!("Invalid type in range"))
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "Expected {}, but this expression's type is {}",
                        blue(DataType::Int),
                        red(&perceived)
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .with_note(format_args!(
                "A range has the following syntax: {}..{},\nwhere both {} and {} are of type {}",
                blue("start"),
                blue("end"),
                blue("start"),
                blue("end"),
                blue(DataType::Int)
            ))
            .with_help(format_args!("Try using the {} function.", blue("int()")));

            report.finish()
        },
        sources,
        file_idx,
        span,
        &format!("Invalid type in range: expected int, but this expression's type is {perceived}"),
        "range_element_type_mismatch",
    );
}

#[inline(never)]
#[cold]
pub fn error_attribute_already_declared(
    name: &str,
    span: Span,
    file_idx: u16,
    sources: &[Source],
) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Attribute already declared")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "This file already declares an attribute named {}",
                        blue(name),
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!(
            "Attribute already declared: this file already declares an attribute named {name}"
        ),
        "attribute_already_declared",
    );
}

pub fn error_import_symbol_collision(
    symbol: &str,
    existing_origin: &str,
    module: &str,
    span: Span,
    file_idx: u16,
    sources: &[Source],
) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Import symbol collision")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "Importing \"{}\" brings in {}, which is already {}",
                        blue(module),
                        blue(symbol),
                        existing_origin,
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .with_note(format_args!(
                "Naming an item in an import brings it into this file's scope. Leave {} out of the list and reach it through the module instead: {}",
                blue(symbol),
                green(format_args!("import \"{module}\";")),
            ))
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!(
            "Import symbol collision: importing \"{module}\" brings in {symbol}, which is already {existing_origin}"
        ),
        "import_symbol_collision",
    );
}

/// Two imports that bind one name to two different modules.
#[inline(never)]
#[cold]
pub fn error_import_name_collision(
    name: &str,
    existing_module: &str,
    module: &str,
    span: Span,
    file_idx: u16,
    sources: &[Source],
) -> ! {
    let existing = if existing_module.is_empty() {
        String::from("a host block")
    } else {
        format!("\"{existing_module}\"")
    };
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Import name collision")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "Importing \"{}\" binds {}, which already names {}",
                        blue(module),
                        blue(name),
                        existing,
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .with_help(format_args!(
                "Bind one of them under another name with {}",
                green(format_args!("import \"{module}\" as other;")),
            ))
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!(
            "Import name collision: importing \"{module}\" binds {name}, which already names {existing}"
        ),
        "import_name_collision",
    );
}

/// An item named in an import's `{ ... }` list that the module does not
/// declare.
#[inline(never)]
#[cold]
pub fn error_import_item_not_exported(
    item: &str,
    module: &str,
    exported: &[SmolStr],
    span: Span,
    file_idx: u16,
    sources: &[Source],
) -> ! {
    let list = exported
        .iter()
        .map(SmolStr::as_str)
        .collect::<Vec<&str>>()
        .join(", ");
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            let report = build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Unknown import item")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "\"{}\" declares no {}",
                        blue(module),
                        red(item),
                    ))
                    .with_color(ariadne::Color::Red),
            );
            if exported.is_empty() {
                report.with_help(format_args!("\"{module}\" declares nothing to import"))
            } else {
                report.with_help(format_args!("\"{module}\" declares {}", blue(&list)))
            }
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!("Unknown import item: \"{module}\" declares no {item}"),
        "import_item_not_exported",
    );
}

#[inline(never)]
#[cold]
pub fn error_type_arg_count(
    span: Span,
    file_idx: u16,
    name: &str,
    expected: usize,
    received: usize,
    sources: &[Source],
) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Wrong number of type arguments")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "{} takes {} type {}, but {} {} given",
                        blue(name),
                        blue(expected),
                        if expected == 1 {
                            "argument"
                        } else {
                            "arguments"
                        },
                        red(received),
                        if received == 1 { "was" } else { "were" },
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!("{name} takes {expected} type arguments, but {received} were given"),
        "type_argument_count",
    );
}

#[inline(never)]
#[cold]
pub fn error_type_args_on_plain_type(
    span: Span,
    file_idx: u16,
    name: &str,
    sources: &[Source],
) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Type arguments on a type that takes none")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!("{} has no type parameters", blue(name)))
                    .with_color(ariadne::Color::Red),
            )
            .with_help(format_args!(
                "Declare them to make it generic: {}",
                green(format_args!("struct {name}<T> {{ ... }}"))
            ))
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!("{name} has no type parameters"),
        "type_args_on_plain_type",
    );
}

#[inline(never)]
#[cold]
pub fn error_type_args_on_plain_function(
    span: Span,
    file_idx: u16,
    name: &str,
    sources: &[Source],
) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Type arguments on a function that takes none")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!("{} has no type parameters", blue(name)))
                    .with_color(ariadne::Color::Red),
            )
            .with_help(format_args!(
                "Declare them to make it generic: {}",
                green(format_args!("fn {name}<T>(...) {{ ... }}"))
            ))
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!("{name} has no type parameters"),
        "type_args_on_plain_function",
    );
}

#[inline(never)]
#[cold]
pub fn error_type_args_on_builtin_method(
    span: Span,
    file_idx: u16,
    name: &str,
    sources: &[Source],
) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Type arguments on a built-in method")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!("{} is built in", blue(name)))
                    .with_color(ariadne::Color::Red),
            )
            .with_help(format_args!(
                "Built-in methods take no type arguments: {}",
                green(format_args!("value.{name}(...)"))
            ))
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!("{name} is built in"),
        "type_args_on_builtin_method",
    );
}

#[inline(never)]
#[cold]
pub fn error_unknown_type_param(
    span: Span,
    file_idx: u16,
    name: &str,
    declared: &[SmolStr],
    sources: &[Source],
) -> ! {
    let declared_list = declared
        .iter()
        .map(SmolStr::as_str)
        .collect::<Vec<&str>>()
        .join(", ");
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message(format_args!("Unknown type {}", red(name)))
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message("This names neither a type nor a type parameter in scope")
                    .with_color(ariadne::Color::Red),
            )
            .with_note(format_args!(
                "The type parameters in scope here are {}",
                blue(&declared_list)
            ))
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!("Unknown type {name}: the type parameters in scope here are {declared_list}"),
        "unknown_type_parameter",
    );
}

#[inline(never)]
#[cold]
pub fn error_instantiation_depth(span: Span, file_idx: u16, name: &str, sources: &[Source]) -> ! {
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Generic type nested too deeply")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!(
                        "Instantiating {} needs another instantiation of it, without end",
                        blue(name)
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .with_note(
                "Every instantiation is compiled as its own type, so a type whose fields name a deeper instantiation of itself has no end",
            )
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!("Generic type {name} is nested too deeply"),
        "generic_instantiation_depth",
    );
}

/// Reports that the program has no entry point.
///
/// Raised where a program is run, built or embedded, not by the compile itself:
/// a file with no `main` still compiles, which is how `candela check` passes on
/// a library whose entry has nothing to run. `sources` is the compile's source
/// table, so its first entry is the entry file this error is about.
#[inline(never)]
#[cold]
pub fn error_no_main(sources: &[Source]) -> ! {
    let span = Span { start: 0, end: 0 };
    throw_compiler_error(
        &|| {
            let src = &sources[0];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("No main function")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format_args!("This file declares no {}", red("main")))
                    .with_color(ariadne::Color::Red),
            )
            .with_note(format_args!(
                "A program is entered through {}, so a run, a build and an embedded compile all need one; {} does not",
                blue("main"),
                green("candela check")
            ))
            .finish()
        },
        sources,
        0,
        span,
        "No main function: a program is entered through main",
        "no_main_function",
    );
}

/// What a program ran out of when it is too large to compile: each is
/// numbered by a 16-bit id in the bytecode.
#[derive(Clone, Copy, Debug)]
pub enum ProgramLimit {
    /// Every variable, temporary value and constant of the whole program.
    Registers,
    /// The one instruction stream every function compiles into.
    Instructions,
    /// The functions the program declares or the compiler makes.
    Functions,
    /// The structs the program declares or a generic instantiates.
    Structs,
    /// The enums the program declares or a generic instantiates.
    Enums,
}

impl ProgramLimit {
    const fn noun(self) -> &'static str {
        match self {
            Self::Registers => "registers",
            Self::Instructions => "instructions",
            Self::Functions => "functions",
            Self::Structs => "structs",
            Self::Enums => "enums",
        }
    }
}

/// The most of each [`ProgramLimit`] one program can hold. An id is 16 bits
/// wide, and one value is kept back so a count always fits one too.
pub const PROGRAM_LIMIT: usize = u16::MAX as usize;

/// Reports a program past one of the bytecode's limits, at `span`: the
/// function whose compile crossed it, or the declaration that did.
#[cold]
#[inline(never)]
pub fn error_program_too_large(
    limit: ProgramLimit,
    span: Span,
    file_idx: u16,
    sources: &[Source],
) -> ! {
    let noun = limit.noun();
    let detail = match limit {
        ProgramLimit::Registers => {
            "Every variable, temporary value and constant in the program takes a register, and all functions share them"
        }
        ProgramLimit::Instructions => {
            "Every function compiles into one instruction stream, so the limit is for the whole program"
        }
        ProgramLimit::Functions | ProgramLimit::Structs | ProgramLimit::Enums => {
            "The limit counts every one the program declares, used or not"
        }
    };
    let help = match limit {
        ProgramLimit::Registers => {
            "Keep a large table of data in a file the program reads, rather than written out in the source"
        }
        ProgramLimit::Instructions | ProgramLimit::Functions => {
            "Generate data rather than code: one loop over a table instead of a statement or a function per entry"
        }
        ProgramLimit::Structs | ProgramLimit::Enums => {
            "Describe the cases with data, one struct and a field naming the kind, instead of a type per case"
        }
    };
    let message = format!(
        "This program needs more than {} {noun}, the most one program can have",
        group_digits(PROGRAM_LIMIT)
    );
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("Program too large")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format!(
                        "Compiling this takes the program past {} {noun}",
                        group_digits(PROGRAM_LIMIT)
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .with_note(detail)
            .with_help(help)
            .finish()
        },
        sources,
        file_idx,
        span,
        &message,
        "program_too_large",
    )
}

/// `n` with a comma between each group of three digits, as the docs write
/// numbers.
fn group_digits(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Reports `sort` on a list whose element type has no order to sort by: a
/// struct or an enum that defines no `<`, a tuple, or a bool, a list, a map or
/// a function.
#[cold]
#[inline(never)]
pub fn error_sort_without_order(
    element: &DataType,
    span: Span,
    file_idx: u16,
    sources: &[Source],
    types: TypeNames<'_>,
) -> ! {
    let element_name = types.of(element).to_string();
    // A tuple is a struct the compiler declares, and it takes no methods.
    let user_type = matches!(element, DataType::Struct(_) | DataType::Enum(_))
        && !element_name.starts_with('(');
    let help = |paint: fn(&str) -> String| {
        if user_type {
            format!(
                "Define the order with {} or sort with {}",
                paint(&format!(
                    "impl {element_name} {{ fn <(self, other: {element_name}) -> bool {{ ... }} }}"
                )),
                paint("xs.sort_by(fn(a, b) => ...)")
            )
        } else {
            format!("Sort with {}", paint("xs.sort_by(fn(a, b) => ...)"))
        }
    };
    let plain_help = help(|t| t.to_owned());
    let help = help(|t| blue(t));
    throw_compiler_error(
        &|| {
            let src = &sources[file_idx as usize];
            build_report(
                ariadne::ReportKind::Error,
                (src.filename.as_str(), span.into()),
            )
            .with_message("List cannot be sorted")
            .with_label(
                Label::new((src.filename.as_str(), span.into()))
                    .with_message(format!(
                        "A {} has no order: sort needs ints, floats, strings, or a type that defines <",
                        red(&element_name)
                    ))
                    .with_color(ariadne::Color::Red),
            )
            .with_help(&help)
            .finish()
        },
        sources,
        file_idx,
        span,
        &format!("A {element_name} has no order to sort by. {plain_help}"),
        "sort_without_order",
    )
}
