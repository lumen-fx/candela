<!--
This file is derived from keel (https://github.com/horacehoff/keel),
Copyright 2026 Horace Hoff, licensed under the Apache License, Version 2.0.
It has been modified by the candela authors. See the NOTICE file.
-->
# Errors

candela reports errors in two places: while a program is compiled, and while it
runs. This page describes the classes of both, what triggers them, and the
identifiers a `catch` clause matches on.

## How a report is printed

Every error is printed with the offending source line, the span underlined, and
a message under the underline. The expected thing is coloured blue, the
offending expression red. A compile error also carries a second span when there
is a related location worth showing, such as the declaration of the function you
called.

A message names a type the way you declared it, so a mismatch on a list of your
own enum reads `Value[]` rather than the bare word `enum`.

Compilation stops at the first error. Fixing one and recompiling is how you find
the next. The language server and `Engine::check` go on
past an error in a function body to the next statement and the next function,
and a call whose arguments do not fit reports each of them, naming the
parameter and pointing at its declaration, so the editor lists every mistake at
once.

A [warning](#warnings) does not stop the compile; everything else it reports
does.

## Parse errors

Raised while the file is read, before any type is known.

| Class | Triggered by |
| --- | --- |
| Unexpected token | A token that cannot appear where it does, including a missing type name, a bad function or variable name, a struct field name that is not an identifier, and `null` after `is` or `as`, where the report points at `== null` |
| Unexpected end of file | The file ends inside a construct |
| Unknown token | Characters that do not lex, such as a stray symbol |
| String literal | A string the file ends inside, reported at its opening quote (`unterminated_string`), or a `'`, since strings are written in double quotes (`single_quote`) |
| String escape | A backslash followed by a character that starts no escape, such as `"\d"`, reported at the escape and naming it (`unknown_escape`), or a `\x` or `\u` escape whose digits name no character, such as `\x80` or `\u{D800}` (`malformed_escape`) |
| Number literal | An `int` or a `float` literal whose value is past what the type holds, or an exponent marker with no digits after it, as in `1e` |
| Unclosed delimiter | A `(`, `[` or `{` that is never closed; the report points at the opener |
| Missing semicolon | A statement not ended with `;`. Only the last expression of a block used as a value leaves it off; at the end of a function body, the report names the `return` that hands the value back |
| Block value | A block used as a value (an `if` or `match` branch, or `{ ... }` where a value goes) whose last statement is neither an expression without `;` nor `return`, `throw`, `break` or `continue` (`value_block_without_value`) |
| Missing separator | Array elements, arguments or parameters not separated by `,` |
| Argument order | An argument passed in order after one passed by name (`positional_after_named`) |
| `host` or `dylib` entry | An entry written the removed C way, `int f(int);`; the report shows it rewritten as `fn f(a: int) -> int;` (`old_host_signature`) |
| `host` signature | A `host` function that takes or returns a function, or a list, map or struct holding one. No function crosses into the embedding program; call it in the script and pass the host its result (`host_fn_takes_function`) |
| Inline `if` without `else` | An `if` used as an expression must produce a value on every path |
| `try` and `catch` | A `try` block with no `catch` clause (`try_block_no_catch`), or a `catch` followed by something other than a quoted kind or a name, such as `catch 5` or a bare `catch {` (`unexpected_token`) |
| `match` without arms | A `match` with no arms, or with only a `_` arm |
| `match` arm | An expression arm not followed by `,` before the next arm (`match_arm_missing_comma`), or `_` written as one of a pattern's alternatives (`match_wildcard_alternative`) |
| Tuple | A tuple of one element, `(a,)`, in a value, a type or a pattern (`tuple_of_one`) |
| Pattern | A token where a pattern goes that no pattern starts with (`pattern_expected`); `else` after a `let` whose pattern is a name alone, which always fits (`let_else_on_name`); a `let ... else` block that can reach its end instead of leaving (`let_else_must_leave`). See [patterns](../language/control-flow.md#patterns) |
| `throw` call | `throw("kind")`, the call spelling: `throw` is a statement, `throw "kind";` (`throw_call`) |
| Bad import path | An import path whose extension is neither absent nor `.cdl`, or the removed `import std::string;` form |
| Import binding | A path whose last segment is not a name, imported with no `as` (`import_name_not_identifier`); `as` and a list of items on one import (`import_alias_with_items`); an empty list of items (`import_items_empty`); an `export import` with no items (`export_import_without_items`); `{ * }` in place of a list (`glob_import`) |
| Constant arithmetic | Integer division or remainder by a literal zero, an integer raised to a negative literal exponent, or a shift by a literal count outside 0 to 63 |
| `break` or `continue` outside a loop | A `break` or `continue` with no `for`, `while` or `loop` around it in its own function (`outside_loop`); a loop in a calling function, or around an anonymous function, does not count |
| Nested declaration | A `fn` declaration written inside a block instead of at the top level |
| `impl` parameters | A type parameter `impl<T>` declares that is not one of the type's arguments in the header (`impl_param_unbound`) |
| Receiver | A parameter named `self` that is not the first parameter of an `impl` function, or a `self` parameter on a function outside an `impl` block (`misplaced_receiver`) |
| Operator method name | An operator symbol after `fn` in an `impl` block that a type cannot define, such as `>` or `&&`. The report lists the ones it can and says what derives `!=`, `>` and `>=` |
| Nesting too deep | Expressions, blocks or types nested more than 128 levels deep, counting every enclosing level. Move the inner part into a variable or a function. A flat chain of operators, `a + b + c + ...`, is not nesting and compiles at any length |
| Attribute | An attribute with nothing after it to apply to (`attribute_without_item`), an attribute other than `@cfg` in front of something that is not a declaration, such as a statement, a closure's parameter or a field of a struct declared inside a function (`attribute_wrong_target`), or a `@cfg` condition that is not a flag, `key = "value"`, `not(...)` with one condition, `any(...)` or `all(...)`. See [attributes](../language/attributes.md) and [conditional compilation](../language/conditional-compilation.md) |
| Macro | A macro that is not in scope and that no expander is registered for (`unknown_macro`), one the file declares further down (`macro_declared_below`), a region the file ends before closing, an expander that rejects the region it was given, an expansion that is not a single expression, or macros expanding into one another more than 32 levels deep. A `macro` declaration of the wrong shape (`macro_declaration`), a second macro of one name (`macro_declared_twice`), a use that does not match its macro's pattern (`macro_no_match`), and a name of the form `t$1` written outside an expansion (`expansion_name`). See [macros](../language/macros.md) |

## Compile errors

Raised by the type checker once the file parses.

**Unknown names.** A variable, function, method, type, struct, enum variant or
namespace that does not resolve. These reports suggest the closest name in scope
when there is one. A name or a namespace that a standard library module the
program does not import declares names the import instead, so `sqrt(x)` points
at `import "std/math";` and `fs::read(p)` at `import "std/fs";`. A function or
type the file reaches only through an imported module's name names both ways
to write it: `parse(s)` after `import "std/json";` points at `json::parse(s)`
and at `import "std/json" { parse };`. A std function that lost its module's
name from its own is reported with the new spelling: `assert_eq` points at
`assert::eq`, `random_int` at `random::int`. In an editor, the language
server offers each of these as a quick fix that writes the import and the
spelling.
A method a map no longer has is `no_such_method` with the spelling that
replaced it: `m[key] = value` for `insert`, `m.get(key) else fallback` for
`get_or`. `unwrap_or` on an option or a result names `x else fallback`, the
one spelling of a fallback. A renamed string or list method is reported the same way:
`index_of` for a string's `find`, `split` for a list's `partition`, and
`trim_start`, `trim_end`, `trim_chars`, `trim_start_chars` and `trim_end_chars`
for `trim_left`, `trim_right`, `trim_sequence`, `trim_sequence_left` and
`trim_sequence_right`. A list's `find` with an argument that is not a function
is `find_takes_a_function`, and the help names `index_of`. A namespace a `host` or `dylib` block declares resolves like
any other, so a call it has no function for is reported against the function,
naming the namespace it was looked for in. A function a type in the namespace declares
in its `impl` block is named with the type's path, so `set::new()` points at
`set::Set<T>::new()`. A dot call on a block's name, `app.rows(id)`,
is `block_dot_call`: a block is reached with `::`.

**Struct and field errors.** Reading a field a struct does not declare, building
a struct literal that supplies an unknown field or omits a required one, and
assigning a value of the wrong type to a field. A literal's `..base` of another
type is `struct_base_type`, and the default of a struct with a
field that has neither a declared value nor an empty one, such as an enum field,
`struct_field_no_default`. A `default` function in a struct's `impl` block that
takes parameters or returns another type is `struct_default_signature`.
`Default::default()` is `unknown_function`, and the help names a bare `..` in
the literal and `S::default()`. See [types](../language/types.md#default-values).

**Tuple errors.** Reading an element past a tuple's last, or a name after a
tuple's dot, is `tuple_index_out_of_range`, and the help gives the positions the
tuple has. Assigning one element, `t.0 = x`, is `tuple_element_assign`: build a
new tuple instead. A `let` pattern or a `match` arm's tuple pattern with a number
of places the value does not have, or held against a value that is not a tuple,
is `tuple_pattern_mismatch`. `|` alternatives of a tuple arm that bind
different names are `pattern_bindings_differ`, as they are for an enum arm. See
[types](../language/types.md#tuples).

**Pattern errors.** A `let` pattern that does not fit every value of the value's
type, with no `else`, is `let_pattern_can_fail`; the same holds for a pattern
after `for` and for a parameter written as a pattern. A `let ... else` whose
pattern always fits is `let_else_never_runs`. A struct or variant pattern of
another type than the value is `pattern_type_mismatch`; a struct pattern that
leaves out a field without ending in `..` is `pattern_field_missing`, one naming
a field the struct does not have `pattern_field_unknown`, and one naming a field
twice `pattern_field_twice`. A `for` over a map with a lone name rather than
a pattern is `map_iteration_takes_a_pattern`: a map gives its entries, so write
`for (k, v) in m`, or `for k in m.keys()` for the keys alone. A match arm whose pattern is a lone name that a
variable in scope already has, with arms after it, is `pattern_binds_name`: the
name binds and matches everything, so compare with the variable in a guard
instead. See [control flow](../language/control-flow.md#patterns).

**Arity and argument errors.** Calling a function with too few or too many
arguments, or with an argument whose type the parameter does not accept, whether
that type was declared with `name: type` or taken from another call. The report
labels the declaration as well as the call. A count error is `arity_mismatch`,
and for a function whose last parameters declare defaults it names the range of
counts a call may pass, as in "expects 1 to 2 arguments". A function that declares `-> Type`
and returns something else is reported against the annotation. A call has the
type its function declares, so an argument taken from a call is checked against
the declared return type, not against what the body returns. A dot call that
reaches an `impl` function whose first parameter is not `self` is
`method_without_receiver`: nothing would receive the value in front of the dot,
and the help names the path call, `Type::name(...)`, and the `self` parameter
that would make it a method. The reverse, a path call that reaches an `impl`
function taking `self`, is `path_call_with_receiver`, and the help names the dot
call.

**Named argument errors.** A call that passes an argument by a name the
function has no parameter for is `named_argument_unknown`, one that gives a
parameter twice, in order and by name or by name twice, is
`named_argument_twice`, and one that passes arguments by name and leaves out a
parameter with no default is `argument_missing`. An argument passed by name to
a built-in, a function value or an enum variant, which take theirs in order, is
`named_argument_unexpected`. See
[functions](../language/functions.md#default-values-and-named-arguments). A
closure written after a call whose last parameter already has an argument, or
after a call to a function that takes none, is `trailing_closure_extra`; see
[functions](../language/functions.md#a-closure-after-the-call).

**Operator errors.** An operator applied to operand types it does not accept,
including a `float` operand of a bitwise operator and a non-`bool` operand of `&&`,
`||` or `!`. The report names the operator it is complaining about, and where an
operand is a struct or an enum it also names the method that type would define
to accept the expression. `==` and `!=` take any pair of built-in values and are
never an error there; on a type that defines its own `==`, an operand that
method does not accept is. See [operators](operators.md).

**Operator method errors.** A method named by an operator symbol carries its own
rules, each with an identifier an editor and an embedder read:
`operator_method_unknown` for a symbol a type cannot define, raised while the
file is read; `operator_method_arity` for a parameter count the operator does not
have; `operator_method_on_builtin` for an operator inside `impl int`, `impl list`
or another built-in type; `operator_method_receiver` for a first parameter
that is not `self` or is annotated as a type other than the one the `impl`
block names; and
`operator_method_return_type` for a method the operator cannot take a value from,
which is one handing nothing back or an `==`, `<` or `<=` not answering a `bool`.
See [methods](../language/methods.md).

**Type errors.** The general mismatch: an index that is not an `int`, indexing
or iterating a type that supports neither, a field access on something that is
not a struct, and the condition of an `if`, an `else if`, a `while` or an `if`
expression whose type is not `bool`. See
[control flow](../language/control-flow.md). A value of another type written
into a variable declared with a type, `let n: int = "a";` or a later `n = 2.0;`,
is `variable_type_mismatch`; see [variables](../language/variables.md#declaring-a-type).

**Collection literal errors.** Arrays and maps are homogeneous, so an element or
value of a different type is rejected, as is a duplicate map key or a map key
that is not a literal.

**Control-flow errors.** An `if` used as an expression with no `else` branch,
and a function that returns a value on some paths and nothing on others, whether
through a bare `return;` or by reaching the end of its body. See
[functions](../language/functions.md).

**Enum and match errors.** An unknown variant, a variant pattern with the wrong
number of payload bindings, a pattern that is not a variant when the scrutinee
is an enum, variant patterns on a value that is not one, and a `match` that does
not cover every variant. The non-exhaustive report lists the variants you left
out. A qualified pattern is also reported when its qualifier names an enum other
than the matched value's, or names nothing at all; the report says which enum
the pattern reaches and which one the match is on. A `?` after a value that is
neither an `Option` nor a `Result` is `propagate_operand`, and one in a
function that does not return the same enum, with the same error type for a
`Result`, is `propagate_return_type`; in `main` a `?` ends the program with the
error instead. `else` after a value that is neither an `Option` nor a `Result` is
`else_operand`, and `else |e|` after an `Option`, whose `None` carries no
error, is `else_binder_on_option`; see
[error handling](../language/error-handling.md#passing-a-failure-on). A `|` alternative that binds
other names, or the same names at other types, than the first alternative of
its arm is `pattern_bindings_differ`. A `match` used as a value with no `_` arm,
on a value that is not an enum, is `match_without_wildcard`, unless an arm with
no guard has a pattern that always fits, such as a tuple of names. See
[control flow](../language/control-flow.md#match-as-an-expression).

**Type test and downcast errors.** A downcast the operand's static type rules
out, such as `3 as string`, is `impossible_downcast`; the help names the
conversion. A downcast of a parameter declared `any` is checked when it runs
instead, whatever the call passed. A generic type named after `is` or `as` without its type arguments
is `type_test_needs_arguments`, a variant test on a value that is not an enum
is `variant_test_not_enum`, and `s.parse<T>()` with a `T` other than `int`,
`float` or `bool` is `parse_type`. A removed spelling is reported with the one
that replaced it: `is_int(v)` and the other `is_*` functions with `v is int`,
`is_null(v)` with `v == null`, `as_int(v)` and the other `as_*` functions with
`v as int`, `str(x)` with `string(x)`, the `to_int`, `to_float`, `to_bool` and
`to_string` methods with `int(x)`, `float(x)`, `bool(x)` and `string(x)`, and
`s.is_int()` and `s.is_float()` with `s.parse<int>()` and `s.parse<float>()`.
See [types](../language/types.md#testing-a-type-with-is).

**Declaration errors.** Defining a function name twice. The report shows both
definitions. Two `impl` blocks that define one method for the same instantiated
generic type are reported the same way.

**Variant shape errors.** A variant declared with named fields is built and
matched by name, and one with a positional payload in parentheses; writing one
the other way is `variant_payload_shape`. A named-field literal or pattern that
leaves out a field is `variant_field_missing` (a pattern may end in `..` to skip
the rest; a literal may not), one naming a field the variant does not declare is
`variant_field_unknown`, and one naming a field twice is `variant_field_twice`.
See [enums](../language/enums.md).

**Generic type errors.** Type arguments whose count does not match the
declaration, type arguments on a name that declares none, type arguments on a
built-in method, a name in a declaration that is neither a type nor one of its
type parameters, and a generic type whose own fields name a deeper instantiation
of itself without end. A bare name in a generic `impl` header that is neither a
type nor a parameter the block declares is `impl_undeclared_type_parameter`,
and the help shows the header with `impl<T>`. See
[generics](../language/generics.md).

**Import and library errors.** An import path that cannot be read, an item
named in an import that the module does not declare
(`import_item_not_exported`, listing the ones it does), an item that collides
with a name already in scope (`import_symbol_collision`), two modules bound
under one name (`import_name_collision`), a `dylib` library that cannot be
opened, a symbol the library does not export, and a `dylib` signature naming
a type C has no representation for (`no_c_representation`). `candela check`
opens no library, so it reports neither a library it cannot open nor a missing
symbol. See
[modules](../language/modules.md) and [C libraries](../integration/c-libraries.md).

**Attribute errors.** An attribute no `host` block declares where it is named
is `unknown_attribute`. One on a kind of declaration its `on` clause does not
list, or on a generic declaration or a part of one, is `attribute_wrong_target`.
An argument for a parameter the attribute does not have, one given twice, more
arguments in order than it has parameters, one in order after a named one, a
parameter with no default left out, a value of the wrong
type, a function name that names no function, or an enum variant that does not
exist or carries a payload is `attribute_bad_argument`. A type name that does
not resolve is the unknown-type error any annotation gets. In a `host` block, a
parameter whose type no argument can be written for, or a parameter named
twice, is `attribute_parameter_type`, and a second attribute of one name is
`attribute_already_declared`. See [attributes](../language/attributes.md).

**No entry point.** A program is entered through `main`, so a run, a build and
an embedded compile all report a file that declares none. `candela check` does
not: compiling a file without a `main` is how a library entry checks. See
[functions](../language/functions.md).

**Sorting a list without an order.** `xs.sort()` on a list whose element type
has no order is `sort_without_order`: a struct or an enum that defines no `<`,
or a bool, a list, a map or a function. The help names the `<` method to define
and `sort_by`. See [builtins](../standard-library/builtins.md).

**Program too large.** Bytecode numbers registers, instructions, functions,
structs and enums with 16-bit ids, so one program holds at most 65,535 of each.
Every variable, temporary value and constant takes a register, and every
function compiles into one instruction stream, so both limits count the whole
program, not one function. A program past one is `program_too_large`, and the
message names which limit it crossed. Generated code meets these first: a table
of tens of thousands of literals, or thousands of functions. Keep such data in a
file the program reads instead.

## Warnings

A warning reports something worth a second look, without stopping the compile.
`candela check` and `candela build` print each one as a report and still
succeed; an embedding host reads them from `Program::warnings`, and the language
server shows them in the editor. Each carries a code like an error does.

| Code | Meaning |
| --- | --- |
| `unannotated_host_parameter` | A function in the file being built that nothing in the program calls leaves a parameter bare, and the file declares `main`. A file with no `main` is a library, whose importers call its functions, so it gets no such warning. A host calling it by name passes that parameter as `any`, so its body is checked that way. The warning points at the function's name; annotate the parameter with the type the host passes |
| `no_host_entry_point` | The body of such a function does not compile with its bare parameters typed `any`. The message carries the error the body raised and the span points at it. A packaged `.cdlb` has no entry point for the function, so a host call to it fails as an unknown function |
| `implicit_float_to_int` | A `float` goes where an `int` is expected (an argument, a declared variable, a field, a return value, an element) and is truncated toward zero there, dropping its fraction. The warning points at the value; write `int(x)` to make the truncation explicit, which the language server offers as a quick fix. Standard library code is not warned about. See [types](../language/types.md#numbers-convert-between-int-and-float) |
| `unraisable_catch_kind` | A `catch "kind"` in the program's own files names a kind that no built-in error carries and no string literal anywhere in the program, a `throw` or otherwise, spells. Such a clause never runs, which is what a misspelt kind looks like. The check reads literals only: a kind built at run time and caught by a name the program never writes as a literal is warned about |

## Runtime errors

Raised while the program runs. Each has a kind, which is the string a `catch`
clause matches and the string bound to the catch variable. See
[error handling](../language/error-handling.md).

### Collections

| Kind | Raised by |
| --- | --- |
| `index_out_of_bounds` | An array or string index outside the value |
| `slice_out_of_bounds` | A slice whose bounds fall outside the value, or whose start is past its end. A slice starting where the value ends is in range and produces an empty one |
| `unknown_map_key` | Reading a map key that is not present with `m[k]`. `m.get(k)` answers `None` instead |
| `range_step` | `r.step(n)` with an `n` less than 1. See [range](../standard-library/range.md) |

### Arithmetic

| Kind | Raised by |
| --- | --- |
| `division_by_zero` | Integer division by zero |
| `modulo_by_zero` | Integer remainder by zero |
| `negative_exponent` | An `int` raised to a negative `int` power, which has no `int` result |
| `shift_count_out_of_range` | An `int` shifted by a negative count, or by 64 or more. An `int` is 64 bits wide, so the count must be between 0 and 63 |

Float division and remainder do not raise; they produce an infinity or `NaN`,
and both print as such. A float raised to a negative power does not raise
either. The parser rejects the all-literal forms of these before the program
runs, and a shift is refused wherever its count is a literal out of range; the
kinds above cover the cases where a value is only known at run time.

### Calls

| Kind | Raised by |
| --- | --- |
| `call_depth_exceeded` | A call made with 1000000 calls already standing. The report names the call it stopped at. A recursion that never reaches its base case ends here |

### Conversion

| Kind | Raised by |
| --- | --- |
| `invalid_int` | `int()` on a string that is not an integer |
| `invalid_float` | `float()` on a string that is not a number |
| `invalid_bool` | `bool()` on a string that is neither `true` nor `false` |
| `bad_downcast` | `v as T` on a value that is not a `T`, including a list or a map holding an element, a key or a value of another type, a condition typed `any` holding anything but a bool, a `return` of an `any` value holding a type the function does not declare, and a `return` of an `any` value as a function type when the function it holds leaves a parameter unannotated |
| `not_a_string` | Joining a value onto a string, or comparing it with `<`, `<=`, `>` or `>=`, when the value is not a string. A variadic host function is the way this happens: it is not signature-checked, so its closure can return a type its `host` block does not declare |
| `json_parse_error` | `json::parse` on text that is not valid JSON; the message names the reason. Objects and arrays nest to a fixed depth, and text past it is rejected the same way |

### Files

Every function of the [fs module](../standard-library/fs.md) maps the operating
system's failure to one kind:
`fs_not_found`, `fs_permission_denied`, `fs_already_exists`,
`fs_is_a_directory`, `fs_not_a_directory`, `fs_directory_not_empty`,
`fs_invalid_filename`, `fs_invalid_data`, `fs_file_too_large`,
`fs_storage_full`, `fs_read_only_filesystem`, `fs_out_of_memory`,
`fs_timed_out`, `fs_interrupted`, `fs_deadlock`, and `fs_other` for a failure
none of those names.

Three kinds come from what the call was given rather than from the system:

| Kind | Raised by |
| --- | --- |
| `fs_not_a_byte` | `fs::write_bytes` with an element outside 0 to 255 |
| `fs_bad_mode` | `fs::set_mode` with a mode that is not one to four octal digits |
| `hash_unknown_algorithm` | `hash::file` with an algorithm other than md5, sha1 and sha256 |

### Standard library modules

| Kind | Raised by |
| --- | --- |
| `browser_only` | A function of [browser](../standard-library/browser.md) or [js](../standard-library/js.md) called anywhere but in a browser |
| `encoding_invalid_utf8` | Answered by [`encoding::from_utf8`](../standard-library/encoding.md) for bytes that are not UTF-8 or an element that is not a byte |
| `encoding_invalid_hex`, `encoding_invalid_base64`, `encoding_invalid_url` | Answered by `encoding::from_hex`, `from_base64` and `url_decode` for text that is not in their form |
| `csv_unterminated_quote` | Answered by [`csv::parse`](../standard-library/csv.md) for a quoted field that never closes |
| `http_desktop_only` | `http::download` called in a browser, which has no file to download to |
| `regex_invalid` | Answered by [`regex::compile`](../standard-library/regex.md) for a pattern the engine refuses |
| `toml_invalid`, `toml_unrepresentable` | Answered by [`toml::parse`](../standard-library/toml.md) for text that is not TOML, and by `toml::stringify` for a value with no TOML form |
| `regex_desktop_only`, `toml_desktop_only` | A call to `std/regex` or `std/toml` in a browser, which runs no native library |
| `cli_missing_value` | Answered by [`cli::parse`](../standard-library/cli.md) for an option at the end with no value |
| `websocket_bad_close` | Answered, as an `Err`, by [`socket.close`](../standard-library/websocket.md#close) given a code other than 1000 or 3000 to 4999, or a reason longer than 123 bytes |

The background calls of [process](../standard-library/process.md),
[http](../standard-library/http.md) and
[archive](../standard-library/archive.md) raise nothing: a failure arrives as
the `Failed(message)` event, whose message names the cause.

### Sorting

| Kind | Raised by |
| --- | --- |
| `sort_without_order` | `sort` on a list typed `any[]` whose elements are not all ints, all floats or all strings. A typed list is checked when it compiles instead |

### Random numbers

| Kind | Raised by |
| --- | --- |
| `random_min_above_max` | `random::int_range(min, max)` with `min` greater than `max`, a range with no int in it. See the [random module](../standard-library/random.md) |

### Dynamic libraries

| Kind | Raised by |
| --- | --- |
| `null_byte_in_string` | Passing a string containing an interior null byte to a C function |
| `c_array_return_type_not_supported` | A `dylib` signature that returns an array; C does not convey the length |
| `invalid_return_type` | A return type that has no C representation |

### Host functions

| Kind | Raised by |
| --- | --- |
| `host_fn_error` | A function a `host` block declares failed. The message names the function and repeats what the host reported |

An embedding program decides when this happens: its closure returns an error
instead of a value. It ends the run, and reaches the host, unless a `try`
catches it. See [embedding](../integration/embedding.md).

### Your own

`throw "message";` raises an error whose kind is the string you pass, so
`catch "message"` matches it. Use it for what should not happen; a
failure a caller is meant to handle goes back as a `Result`.

## Catching

A runtime error ends the program: it unwinds every call between where it was
raised and `main`. A `try` in any function catches it on the way; a function
that expects a failure hands it back as a [`Result`](../standard-library/result.md)
instead, see [error handling](../language/error-handling.md#which-one-to-use). When no `catch`
matches, the error is re-raised to the next enclosing `try`, and one that
reaches the top of the program is printed and ends it. A host that called the
program receives it as the call's error.

```rust
fn main() {
    let text = "8o";
    try {
        print(int(text) + 1);
    } catch "invalid_int" {
        print("not a number");
    } catch e {
        print("failed: " + e);
    }
}
```

The catch variable holds the kind as a string.

`exit()` with a non-zero status ends a program without being catchable.

## Artifact load errors

Reported by `candela-vm` before a `.cdlb` runs, and printed as a single line
rather than a source report.

| Class | Meaning |
| --- | --- |
| Bad magic | The file is not a `.cdlb` |
| Truncated | The file is too short to hold a header |
| Unsupported version | The artifact was built by a different format version |
| Decode failure | The body does not decode |
| Library open failure | A dynamic library the artifact needs cannot be opened; the message gives the name as written and the filename it resolved to |
| Symbol not found | The library opened but does not export a symbol the artifact needs |
| Missing host function | The artifact declares a `host` block, which only an embedding runtime can supply |

See [artifacts](artifacts.md).

## Exit behaviour

`candela` and `candela-vm` exit with a non-zero status after reporting any
error, and with zero when the program finishes. Inside a host process, a
candela built with the `embed` feature unwinds instead of exiting, so the host
survives and receives a structured diagnostic, and the `Program` it called into
stays usable for the next call. See [embedding](../integration/embedding.md).
