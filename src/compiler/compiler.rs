// This file is derived from keel (https://github.com/horacehoff/keel),
// Copyright 2026 Horace Hoff, licensed under the Apache License, Version 2.0.
// It has been modified by the candela authors. See the NOTICE file.
use crate::cold_path;
use crate::compiler::compiler_data::InstrSrc;
use crate::compiler::compiler_data::Source;
use crate::compiler::compiler_data::TypeNames;
use crate::compiler::compiler_errors::error_cannot_find_dynlib_symbol;
use crate::compiler::compiler_errors::error_cannot_load_dynlib;
use crate::compiler::compiler_errors::error_cannot_push_type_to_array;
use crate::compiler::compiler_errors::error_cannot_read_file;
use crate::compiler::compiler_errors::error_division_by_zero;
use crate::compiler::compiler_errors::error_duplicate_map_key;
use crate::compiler::compiler_errors::error_invalid_index_type;
use crate::compiler::compiler_errors::error_invalid_type;
use crate::compiler::compiler_errors::error_map_diff_types;
use crate::compiler::compiler_errors::error_non_bool_condition;
use crate::compiler::compiler_errors::error_not_literal_map_key;
use crate::compiler::compiler_errors::error_range_invalid_type;
use crate::compiler::compiler_errors::error_shift_count_out_of_range;
use crate::compiler::compiler_errors::error_type_arg_count;
use crate::compiler::compiler_errors::error_type_has_no_c_representation;
use crate::compiler::compiler_errors::error_type_not_indexable;
use crate::compiler::compiler_errors::error_unknown_namespace;
use crate::compiler::imports::ImportResolver;
use crate::data::NULL;
use crate::instr::LibFunc;
use crate::macros;
use crate::parser;
use crate::parser::declared_macros::MacroDef;
use crate::rt::FnValue;
use crate::rt::LibraryOrigin;
use crate::rt::TargetOs;
use crate::rt::resolve_library_filename;
use crate::vm::CandelaMap;
use crate::vm::Pool;
use crate::vm::StringPool;
use crate::vm::map_insert;
use crate::vm::shift_count_in_range;
use crate::{data::Data, instr::Instr};
use attributes::AttrOn;
use attributes::AttributeCtx;
use attributes::AttributeTargetKind;
use attributes::AttributeUse;
use attributes::PendingAttributes;
use attributes::UseTarget;
use attributes::resolve_attributes;
use candela_vm::artifact::ExportImage;
use candela_vm::attributes::Attribute;
use compiler_data::ChainValue;
use compiler_data::Ctx;
use compiler_data::DynamicLibFn;
use compiler_data::Dynamiclib;
use compiler_data::EnumType;
use compiler_data::EnumVariant;
use compiler_data::FnGenerics;
use compiler_data::FnSignature;
use compiler_data::Function;
use compiler_data::HostFnSig;
use compiler_data::IndirectRegisters;
use compiler_data::Pools;
use compiler_data::ReturnCheck;
use compiler_data::State;
use compiler_data::StringSlots;
use compiler_data::Struct;
use compiler_data::Variable;
use expr::Expr;
use expr::ForeignFn;
use expr::ImportBinding;
use expr::LetAnnotation;
use expr::METHOD_SEP;
use expr::MatchArm;
use expr::Operand;
use expr::PatternLet;
use expr::Span;
use expr::StructRest;
use expr::TRAILING_ARG;
use expr::UNARY_MINUS_METHOD;
use expr::VariantFields;
use expr::VariantShape;
use expr::code_captures_variable;
use expr::code_modifies_variable;
use expr::const_read;
use expr::is_named_arg;
use expr::mangle_method;
use functions::handle_functions;
use functions::handle_value_call;
use functions::user_functions::body_being_compiled;
use functions::user_functions::check_declared_fn;
use functions::user_functions::declared_holds_fn_signature;
use functions::user_functions::ensure_indirect_impl;
use functions::user_functions::handle_user_function;
use methods::compile_operator_method;
use methods::handle_method_calls;
use registers::int_immediate;
use registers::move_reg_to_reg;
use registers::move_to_id;
pub(crate) use registers::use_immediates;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;
use smol_strc::SmolStr;
use smol_strc::ToSmolStr;
use std::cell::RefCell;
use std::hash::BuildHasherDefault;
use std::hint::unreachable_unchecked;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use type_system::DataType;
use type_system::FnTypeExpr;
use type_system::Generics;
use type_system::ReturnAnnotation;
use type_system::STRUCT_DEFAULT_METHOD;
use type_system::TypeCtx;
use type_system::TypeExpr;
use type_system::TypeParams;
use type_system::bare_fn_value_type;
use type_system::check_if_returns_void;
use type_system::check_operator_method;
use type_system::check_struct_default_fn;
use type_system::collect_direct_fn_calls;
use type_system::find_template;
use type_system::infer_user_fn_return_type;
use type_system::let_type_fits;
use type_system::literal_struct_id;
use type_system::param_type_matches;
use type_system::pin_inserted_entry;
use type_system::qualify_duplicate_type_names;
use type_system::resolve_generic_variant;
use type_system::return_type_fits;
use type_system::struct_field_type_matches;
use type_system::struct_of_default_fn;
use type_system::variant_constructor_at;

#[cfg(not(target_arch = "wasm32"))]
use libloading::Library;

#[cfg(target_arch = "wasm32")]
use crate::errors::wasm_error;

/// What keeps a bound library open. Where no library loads, a binding is one
/// of the runtime's intrinsics and there is nothing to hold. A check-only
/// compile opens no library, so it holds `None`.
#[cfg(not(target_arch = "wasm32"))]
type LibHandle = Option<Rc<Library>>;
#[cfg(target_arch = "wasm32")]
type LibHandle = ();

thread_local! {
    /// Set while a check-only compile runs; see [`check_only_scope`].
    static CHECK_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Cleared by [`statement_recovery_scope`].
    static STATEMENT_RECOVERY: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// Runs `f` with a check going on past a statement that does not compile,
/// or not. On by default.
///
/// A check-only compile that reports into a sink drops a statement whose
/// compile raised an error, keeps the error, and compiles the next one, so
/// each statement's error is reported rather than only a body's first. A
/// `let` that failed leaves its name declared as `any`, so what follows does
/// not report it as unknown. A caller that wants a body's first error only,
/// the way a build reports it, turns it off.
pub fn statement_recovery_scope<R>(enabled: bool, f: impl FnOnce() -> R) -> R {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            STATEMENT_RECOVERY.set(self.0);
        }
    }
    let _restore = Restore(STATEMENT_RECOVERY.replace(enabled));
    f()
}

/// Whether the compile running now goes on past a statement that does not
/// compile; see [`statement_recovery_scope`].
pub(crate) fn recovers_statements() -> bool {
    STATEMENT_RECOVERY.get()
        && is_check_only()
        && crate::errors::diagnostics_enabled()
        && cfg!(panic = "unwind")
}

/// Puts the previous check-only setting back when dropped, so a compile that
/// unwinds out of an error leaves it as it found it.
struct CheckOnlyGuard(bool);

impl Drop for CheckOnlyGuard {
    fn drop(&mut self) {
        CHECK_ONLY.set(self.0);
    }
}

/// Runs `f` with every compile inside it checking only.
///
/// A `dylib` block binds the signatures it declares and opens no library,
/// looks up no symbol and builds no calling interface. The program that comes
/// out type-checks the same as a full compile but cannot call into a library,
/// so it is for checking, never for running.
pub fn check_only_scope<R>(f: impl FnOnce() -> R) -> R {
    let _guard = CheckOnlyGuard(CHECK_ONLY.replace(true));
    f()
}

/// Whether the compile running now is a check-only one.
pub(crate) fn is_check_only() -> bool {
    CHECK_ONLY.get()
}

/// A `dylib` block waiting for the types it names to resolve: the file it is
/// in, its slot in the library table, its signatures, the open library, the
/// spec an artifact records for it with the search that resolves that spec,
/// and where it was written.
type PendingDylib = (
    u16,
    u16,
    Box<[ForeignFn]>,
    LibHandle,
    (SmolStr, LibraryOrigin),
    Span,
);
pub mod attributes;
mod coerce;
pub mod compiler_data;
mod compiler_errors;
pub mod imports;
mod std_index;
pub mod type_system;

pub mod expr;

#[path = "functions/functions.rs"]
mod functions;
#[path = "functions/methods.rs"]
mod methods;

pub(crate) mod call_args;
mod copies;
pub(crate) mod flow;
mod fold;
pub(crate) mod function_table;
pub(crate) mod patterns;
mod registers;
mod scalar;
pub(crate) mod type_test;

pub trait UnwrapId {
    fn unwrap_id(self) -> u16;
}

impl UnwrapId for Option<u16> {
    #[inline(always)]
    fn unwrap_id(self) -> u16 {
        debug_assert!(self.is_some());
        unsafe { self.unwrap_unchecked() }
    }
}

/// Fuses the last comparison instruction into a jump instruction (jumps when condition is false)
///
/// Only an instruction the condition itself emitted, at `start` or after, is
/// fused. A condition that is a variable emits nothing, and the comparison
/// before it is the one that stored the variable, which has to stay.
fn add_cmp_false(
    condition_id: u16,
    start: usize,
    len: &mut u16,
    output: &mut Vec<Instr>,
    jmp_backwards: bool,
) {
    if output.len() <= start {
        return output.push(Instr::IsFalseJmp(condition_id, *len));
    }
    *output.last_mut().unwrap() = match *output.last().unwrap() {
        Instr::InfFloat(o1, o2, o3) if o3 == condition_id => Instr::SupEqFloatJmp(o1, o2, *len),
        Instr::InfInt(o1, o2, o3) if o3 == condition_id => Instr::SupEqIntJmp(o1, o2, *len),
        Instr::InfEqFloat(o1, o2, o3) if o3 == condition_id => Instr::SupFloatJmp(o1, o2, *len),
        Instr::InfEqInt(o1, o2, o3) if o3 == condition_id => Instr::SupIntJmp(o1, o2, *len),
        Instr::SupFloat(o1, o2, o3) if o3 == condition_id => Instr::InfEqFloatJmp(o1, o2, *len),
        Instr::SupInt(o1, o2, o3) if o3 == condition_id => Instr::InfEqIntJmp(o1, o2, *len),
        Instr::SupEqFloat(o1, o2, o3) if o3 == condition_id => Instr::InfFloatJmp(o1, o2, *len),
        Instr::SupEqInt(o1, o2, o3) if o3 == condition_id => Instr::InfIntJmp(o1, o2, *len),
        Instr::Eq(o1, o2, o3) if o3 == condition_id => Instr::NotEqJmp(o1, o2, *len),
        Instr::ObjEq(o1, o2, o3) if o3 == condition_id => Instr::ObjNotEqJmp(o1, o2, *len),
        Instr::StrEq(o1, o2, o3) if o3 == condition_id => Instr::StrNotEqJmp(o1, o2, *len),
        Instr::NotEq(o1, o2, o3) if o3 == condition_id => Instr::EqJmp(o1, o2, *len),
        Instr::ObjNotEq(o1, o2, o3) if o3 == condition_id => Instr::ObjEqJmp(o1, o2, *len),
        Instr::StrNotEq(o1, o2, o3) if o3 == condition_id => Instr::StrEqJmp(o1, o2, *len),
        _ => {
            output.push(Instr::IsFalseJmp(condition_id, *len));
            return;
        }
    };
    if jmp_backwards {
        *len -= 1;
    }
}

/// Fuses the last comparison instruction into a jump instruction (jumps when condition is true)
#[inline(always)]
///
/// Fuses only an instruction the condition emitted, as [`add_cmp_false`] does.
fn add_cmp_true(condition_id: u16, start: usize, output: &mut Vec<Instr>) {
    if output.len() <= start {
        return output.push(Instr::IsTrueJmp(condition_id, 0));
    }
    let new_instr = match *output.last().unwrap() {
        Instr::InfFloat(o1, o2, o3) if o3 == condition_id => Instr::InfFloatJmp(o1, o2, 0),
        Instr::InfInt(o1, o2, o3) if o3 == condition_id => Instr::InfIntJmp(o1, o2, 0),
        Instr::InfEqFloat(o1, o2, o3) if o3 == condition_id => Instr::InfEqFloatJmp(o1, o2, 0),
        Instr::InfEqInt(o1, o2, o3) if o3 == condition_id => Instr::InfEqIntJmp(o1, o2, 0),
        Instr::SupFloat(o1, o2, o3) if o3 == condition_id => Instr::SupFloatJmp(o1, o2, 0),
        Instr::SupInt(o1, o2, o3) if o3 == condition_id => Instr::SupIntJmp(o1, o2, 0),
        Instr::SupEqFloat(o1, o2, o3) if o3 == condition_id => Instr::SupEqFloatJmp(o1, o2, 0),
        Instr::SupEqInt(o1, o2, o3) if o3 == condition_id => Instr::SupEqIntJmp(o1, o2, 0),
        Instr::Eq(o1, o2, o3) if o3 == condition_id => Instr::EqJmp(o1, o2, 0),
        Instr::ObjEq(o1, o2, o3) if o3 == condition_id => Instr::ObjEqJmp(o1, o2, 0),
        Instr::StrEq(o1, o2, o3) if o3 == condition_id => Instr::StrEqJmp(o1, o2, 0),
        Instr::NotEq(o1, o2, o3) if o3 == condition_id => Instr::NotEqJmp(o1, o2, 0),
        Instr::ObjNotEq(o1, o2, o3) if o3 == condition_id => Instr::ObjNotEqJmp(o1, o2, 0),
        Instr::StrNotEq(o1, o2, o3) if o3 == condition_id => Instr::StrNotEqJmp(o1, o2, 0),
        _ => {
            output.push(Instr::IsTrueJmp(condition_id, 0));
            return;
        }
    };
    *output.last_mut().unwrap() = new_instr;
}

/// Sets the jump size field of a jump instruction
#[inline(always)]
const fn set_jmp_size(instr: &mut Instr, size: u16) {
    match instr {
        Instr::IsFalseJmp(_, jump_size)
        | Instr::IsTrueJmp(_, jump_size)
        | Instr::Jmp(jump_size)
        | Instr::SupEqFloatJmp(_, _, jump_size)
        | Instr::SupEqIntJmp(_, _, jump_size)
        | Instr::SupFloatJmp(_, _, jump_size)
        | Instr::SupIntJmp(_, _, jump_size)
        | Instr::InfEqFloatJmp(_, _, jump_size)
        | Instr::InfEqIntJmp(_, _, jump_size)
        | Instr::InfFloatJmp(_, _, jump_size)
        | Instr::InfIntJmp(_, _, jump_size)
        | Instr::InfIntJmpBack(_, _, jump_size)
        | Instr::StepIntJmpBack(_, _, jump_size)
        | Instr::NotEqJmp(_, _, jump_size)
        | Instr::EqJmp(_, _, jump_size)
        | Instr::ObjNotEqJmp(_, _, jump_size)
        | Instr::ObjEqJmp(_, _, jump_size)
        | Instr::StrNotEqJmp(_, _, jump_size)
        | Instr::StrEqJmp(_, _, jump_size) => *jump_size = size,
        _ => unsafe { unreachable_unchecked() },
    }
}

/// Compiles one condition operand and checks that it is a `bool`.
///
/// candela has no truthiness, so a condition whose type the compiler knows and
/// which is not `bool` is reported where it is written. A condition typed `any`
/// carries no type to check against, so it goes through `AsBoolVal`, which
/// hands a bool straight back and raises `bad_downcast` on anything else; only
/// that path pays for the check.
fn compile_condition_operand(
    expr: &Expr,
    condition_span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    let condition_type = expr.infer_type(v, ctx, state);
    match condition_type {
        DataType::Bool => expr
            .compile(v, ctx, state, output, None, false, true)
            .unwrap_id(),
        DataType::Unknown => {
            let cond_id = expr
                .compile(v, ctx, state, output, None, false, true)
                .unwrap_id();
            state.free_reg(cond_id, v);
            let checked_id = state.alloc_reg();
            output.push(Instr::CallLibFunc(LibFunc::AsBoolVal, cond_id, checked_id));
            checked_id
        }
        other => error_non_bool_condition(
            condition_span,
            &other,
            ctx.file_idx,
            state.sources,
            state.type_names(),
        ),
    }
}

/// Compiles short-circuit && and || conditions
/// bool_or_mode true indicates left side of ||, emits true jumps
/// bool_or_mode false emits false jumps
/// Returns (true_jump_idxs, false_jump_idxs)
#[allow(clippy::too_many_arguments)]
fn compile_short_circuit_condition(
    expr: &Expr,
    condition_span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
    bool_or_mode: bool,
) -> (Vec<usize>, Vec<usize>) {
    // What an `is` proves holds only where the code it guards runs. Under an
    // `||` that is nowhere past its own operand, so the names it brought into
    // scope leave with it; under a chain of `&&` it is the rest of the chain
    // and the body, and the caller takes them out of scope after the body.
    let v_len = v.len();
    // A run of `&&`, or of `||`, nests down its left side as deep as it is
    // long, so it is compiled with a loop over its operands. The jumps come
    // out as the recursion below would make them.
    if !bool_or_mode
        && let Expr::BoolAnd(left, ..) = expr
        && matches!(**left, Expr::BoolAnd(..))
    {
        let mut rights = Vec::new();
        let mut e = expr;
        let mut leaf_span = condition_span;
        while let Expr::BoolAnd(left, right, left_span, right_span) = e {
            rights.push((&**right, *right_span));
            leaf_span = *left_span;
            e = left;
        }
        let (mut true_jumps, mut false_jumps) =
            compile_short_circuit_condition(e, leaf_span, v, ctx, state, output, false);
        for (right, right_span) in rights.into_iter().rev() {
            let right_start = output.len();
            for j in true_jumps {
                set_jmp_size(&mut output[j], (right_start - j) as u16);
            }
            let (right_true, right_false) =
                compile_short_circuit_condition(right, right_span, v, ctx, state, output, false);
            false_jumps.extend(right_false);
            true_jumps = right_true;
        }
        return (true_jumps, false_jumps);
    }
    if let Expr::BoolOr(left, ..) = expr
        && matches!(**left, Expr::BoolOr(..))
    {
        let mut rights = Vec::new();
        let mut e = expr;
        let mut leaf_span = condition_span;
        while let Expr::BoolOr(left, right, left_span, right_span) = e {
            rights.push((&**right, *right_span));
            leaf_span = *left_span;
            e = left;
        }
        let (mut true_jumps, mut left_false) =
            compile_short_circuit_condition(e, leaf_span, v, ctx, state, output, true);
        v.truncate(v_len);
        for (i, (right, right_span)) in rights.into_iter().enumerate().rev() {
            let right_start = output.len();
            for j in left_false {
                set_jmp_size(&mut output[j], (right_start - j) as u16);
            }
            // Every `||` but the outermost is the left of another, which
            // wants the jumps taken when it is true.
            let mode = if i == 0 { bool_or_mode } else { true };
            let (right_true, right_false) =
                compile_short_circuit_condition(right, right_span, v, ctx, state, output, mode);
            true_jumps.extend(right_true);
            v.truncate(v_len);
            left_false = right_false;
        }
        return (true_jumps, left_false);
    }
    match expr {
        Expr::BoolOr(left, right, left_span, right_span) => {
            // left side of || always uses true jump mode
            let (mut true_jumps, left_false) =
                compile_short_circuit_condition(left, *left_span, v, ctx, state, output, true);
            v.truncate(v_len);
            // A false left operand does not settle `||`, so it continues into
            // the right operand rather than out of the whole expression.
            let right_start = output.len();
            for j in left_false {
                set_jmp_size(&mut output[j], (right_start - j) as u16);
            }
            let (right_true, right_false) = compile_short_circuit_condition(
                right,
                *right_span,
                v,
                ctx,
                state,
                output,
                bool_or_mode,
            );
            true_jumps.extend(right_true);
            v.truncate(v_len);
            (true_jumps, right_false)
        }
        Expr::BoolAnd(left, right, left_span, right_span) => {
            if bool_or_mode {
                // `&&` on the left of `||`, where the caller wants jumps taken
                // when this conjunction is true. A false left operand settles
                // the conjunction, so its false jumps skip the right operand
                // and land on whatever is emitted next, which is exactly where
                // the enclosing `||` continues.
                let (_, left_false) =
                    compile_short_circuit_condition(left, *left_span, v, ctx, state, output, false);
                let (right_true, _) = compile_short_circuit_condition(
                    right,
                    *right_span,
                    v,
                    ctx,
                    state,
                    output,
                    true,
                );
                let fallthrough = output.len();
                for j in left_false {
                    set_jmp_size(&mut output[j], (fallthrough - j) as u16);
                }
                v.truncate(v_len);
                (right_true, Vec::new())
            } else {
                // normal && -> if either side is false, jump past the body
                let (left_true, mut false_jumps) =
                    compile_short_circuit_condition(left, *left_span, v, ctx, state, output, false);
                // A true left operand does not settle `&&`, so it continues
                // into the right operand. Only the right operand's true jumps
                // settle the conjunction, and the caller aims those at the body.
                let right_start = output.len();
                for j in left_true {
                    set_jmp_size(&mut output[j], (right_start - j) as u16);
                }
                let (right_true, right_false) = compile_short_circuit_condition(
                    right,
                    *right_span,
                    v,
                    ctx,
                    state,
                    output,
                    false,
                );
                false_jumps.extend(right_false);
                (right_true, false_jumps)
            }
        }
        // An `is` whose false jump leaves the code it guards: what it proves
        // holds past the jump, so a variant's payload is read there.
        Expr::Is(operand, target, operand_span, target_span) if !bool_or_mode => {
            if let Some((fails, facts)) = type_test::compile_is_jumps(
                operand,
                target,
                *operand_span,
                *target_span,
                v,
                ctx,
                state,
                output,
            ) {
                facts.apply(v, state, output);
                return (Vec::new(), fails);
            }
            let start = output.len();
            let (cond_id, facts) = type_test::compile_is(
                operand,
                target,
                *operand_span,
                *target_span,
                None,
                true,
                v,
                ctx,
                state,
                output,
            );
            add_cmp_false(cond_id, start, &mut 0, output, false);
            state.free_reg(cond_id, v);
            let false_jump = output.len() - 1;
            facts.apply(v, state, output);
            (Vec::new(), vec![false_jump])
        }
        expr => {
            let start = output.len();
            let cond_id = compile_condition_operand(expr, condition_span, v, ctx, state, output);
            if bool_or_mode {
                add_cmp_true(cond_id, start, output);
                state.free_reg(cond_id, v);
                (vec![output.len() - 1], Vec::new())
            } else {
                add_cmp_false(cond_id, start, &mut 0, output, false);
                state.free_reg(cond_id, v);
                (Vec::new(), vec![output.len() - 1])
            }
        }
    }
}

fn parse_loop_flow_control(
    loop_code: &mut [Instr],
    loop_id: u16,
    code_length: u16,
    for_loop: bool,
    indefinite: bool,
) {
    loop_code.iter_mut().enumerate().for_each(|(i, x)| {
        if let Instr::NotEqJmp(break_id, 0, 0) = x
            && *break_id == loop_id
        {
            if for_loop && !indefinite {
                *x = Instr::Jmp(code_length - i as u16 - 1);
            } else {
                *x = Instr::Jmp(code_length - i as u16);
            }
        } else if let Instr::EqJmp(continue_id, 0, 0) = x
            && *continue_id == loop_id
        {
            // A `continue` lands on the instruction that ends the turn: a
            // `for` loop's step, or a `loop` block's or `while` loop's jump
            // back, each the last instruction of its loop.
            if for_loop {
                *x = Instr::Jmp(code_length - i as u16 - 2);
            } else {
                *x = Instr::Jmp(code_length - i as u16 - 1);
            }
        }
    });
}

/// Compiles `expr` as a function value: a list whose first slot says where the
/// function's body starts, followed by the cells it captured.
///
/// A closure that captures already compiles to exactly that, and so does a
/// value read out of a position that holds one, so a value is built here only
/// for a function that captures nothing.
pub(crate) fn compile_fn_value(
    expr: &Expr,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
    tgt_id: Option<u16>,
) -> u16 {
    if let DataType::Fn(fn_id) = expr.infer_type(v, ctx, state)
        && state.fns[fn_id as usize].captures.is_empty()
    {
        return compile_fn_entry_value(fn_id as usize, v, ctx, state, output, tgt_id);
    }
    expr.compile(v, ctx, state, output, tgt_id, false, true)
        .unwrap_id()
}

/// Builds the value of a function that captures nothing: one slot saying where
/// the body starts, which is what a call through the value jumps to.
///
/// A function that annotates every parameter is compiled at those types here,
/// unless a call through a value already gave it a body. The value can go where
/// the compiler stops following it, into an `any`, and come back out as a
/// `fn(...)` type, so no call site would compile it; the annotations say what
/// such a call passes.
pub(crate) fn compile_fn_entry_value(
    fn_id: usize,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
    tgt_id: Option<u16>,
) -> u16 {
    if let Some(params) = state.fns[fn_id].declared_params()
        && !state.fns[fn_id]
            .impls
            .iter()
            .any(|fn_impl| fn_impl.indirect)
    {
        let span = state.fns[fn_id].name_span;
        ensure_indirect_impl(fn_id, &params, span, output, v, ctx, state);
    }
    let entry_id = state.fn_entry_register(fn_id);
    let value_id = state.alloc_reg_tgt(tgt_id);
    output.push(Instr::EmptyFnValue(value_id));
    output.push(Instr::Push(value_id, entry_id));
    value_id
}

/// Whether a collection literal builds its elements as function values: it
/// holds a function at all. A single one is enough, since a function only ever
/// called by its name leaves nothing in a register for the collection to carry,
/// and what the collection holds is what a program reads back out of it.
fn holds_functions(types: &[DataType]) -> bool {
    types
        .iter()
        .any(|t| matches!(t, DataType::Fn(_) | DataType::FnValue(_)))
}

/// Compiles one element of a collection literal, as a function value where the
/// collection holds functions and as itself everywhere else.
///
/// `target` is the type the slot declares, with the span the element is
/// written at: a number of the other type converts, and a list or map literal
/// builds its own elements at the declared type.
fn compile_element(
    elem: &Expr,
    as_fn_value: bool,
    target: Option<(&DataType, Span)>,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    if let Some((target, span)) = target {
        if matches!(elem, Expr::Array(..) | Expr::Map(..)) {
            let found = elem.infer_type(v, ctx, state);
            if !param_type_matches(target, &found, state.generics)
                && coerce::literal_fits(target, elem, v, ctx, state)
            {
                state.mark_literal_target(elem, target);
            }
        } else if let Some(id) =
            coerce::compile_converted(elem, target, span, None, v, ctx, state, output)
        {
            return id;
        }
    }
    if as_fn_value {
        compile_fn_value(elem, v, ctx, state, output, None)
    } else {
        elem.compile(v, ctx, state, output, None, false, true)
            .unwrap_id()
    }
}

#[inline(always)]
fn compile_array_literal(
    array_items: &[Expr],
    spans: &[Span],
    mixed: bool,
    // The type the elements are built at: the declared one, or `float` for a
    // literal whose elements are numbers of both types.
    element_target: Option<&DataType>,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    // A literal written into an `any[]` may hold elements of several types;
    // any other holds one, up to numbers converted to the element type.
    if !mixed && let Some(first) = array_items.first() {
        let first_type = first.infer_type(v, ctx, state);
        if let Some(failing_elem_idx) = array_items.iter().skip(1).position(|x| {
            let x_type = x.infer_type(v, ctx, state);
            x_type != first_type
                && !element_target.is_some_and(|target| {
                    param_type_matches(target, &x_type, state.generics)
                        || coerce::literal_fits(target, x, v, ctx, state)
                })
        }) {
            let failing_elem_type = array_items[failing_elem_idx + 1].infer_type(v, ctx, state);
            let failing_elem_span = spans[failing_elem_idx + 2];
            compiler_errors::error_array_diff_types(
                ctx.file_idx,
                state.sources,
                spans[1],
                &first_type,
                failing_elem_span,
                &failing_elem_type,
                state.type_names(),
            )
        }
    }
    // A list that holds functions holds function values: no element is the
    // function the list holds, so each one carries its own identity for a call
    // through the list to dispatch on and for a print to read it by.
    let elem_types = array_items
        .iter()
        .map(|elem| elem.infer_type(v, ctx, state))
        .collect::<Vec<DataType>>();
    let as_fn_values = holds_functions(&elem_types);
    let array_id = {
        state.pools.objs.push(Vec::with_capacity(array_items.len()));
        state.pools.objs.len() - 1
    };
    if array_items.is_empty() && !ctx.single_run {
        let array_reg = {
            state.push_reg(Data::array(array_id as u32));
            state.registers.len() - 1
        } as u16;
        output.push(Instr::EmptyArray(array_reg));
        return array_reg;
    }
    if ctx.single_run {
        for (i, elem) in array_items.iter().enumerate() {
            let elem_span = spans.get(i + 1).copied().unwrap_or(spans[0]);
            let id = compile_element(
                elem,
                as_fn_values,
                element_target.map(|target| (target, elem_span)),
                v,
                ctx,
                state,
                output,
            );
            if elem.is_constant_literal() {
                state
                    .pools
                    .objs
                    .get_mut(array_id)
                    .push(state.registers[id as usize]);
            } else {
                output.push(Instr::ObjElemMov(
                    id,
                    array_id as u16,
                    state.pools.objs[array_id].len() as u16,
                ));
                state.pools.objs.get_mut(array_id).push(NULL);
            }
        }
        state.push_reg(Data::array(array_id as u32));
        (state.registers.len() - 1) as u16
    } else {
        // Check if all elements are constant (no instructions emitted)
        let mut constant_array = true;
        let mut elem_ids: Vec<u16> = Vec::with_capacity(array_items.len());
        for (i, elem) in array_items.iter().enumerate() {
            let elem_span = spans.get(i + 1).copied().unwrap_or(spans[0]);
            let id = compile_element(
                elem,
                as_fn_values,
                element_target.map(|target| (target, elem_span)),
                v,
                ctx,
                state,
                output,
            );
            if elem.is_constant_literal() {
                state
                    .pools
                    .objs
                    .get_mut(array_id)
                    .push(state.registers[id as usize]);
            } else {
                constant_array = false;
                state.pools.objs.get_mut(array_id).push(NULL);
            }
            elem_ids.push(id);
        }

        if constant_array {
            // The template array is held by a register to prevent it from being freed by the GC
            let template_reg = state.template_register(Data::array(array_id as u32));
            // `CloneArray` gives the destination its own pool entry and
            // overwrites the register, so what sits there until then is only a
            // placeholder. It names this literal's own template entry rather
            // than pool slot 0, which belongs to whatever object the program
            // built first: a placeholder aimed at slot 0 makes anything that
            // reads the register file before execution, the debug register
            // dump included, show that object's contents in a register about
            // to hold this array, and keeps slot 0 reachable from the register
            // file for as long as the register is unwritten.
            let dest_reg = {
                state.push_reg(Data::array(array_id as u32));
                (state.registers.len() - 1) as u16
            };
            output.push(Instr::CloneArray(
                template_reg,
                dest_reg,
                state.pools.objs[array_id].len() as u16,
            ));
            dest_reg
        } else {
            // `EmptyArray` allocates the destination's entry, so the same
            // placeholder rule applies. This branch emits no template
            // instruction, but the literal still owns the pool entry reserved
            // for it above, which holds its constant elements and a null per
            // dynamic one: the closest value of the right shape it has, and no
            // root the literal was not already holding.
            let dest_reg = {
                state.push_reg(Data::array(array_id as u32));
                (state.registers.len() - 1) as u16
            };
            output.push(Instr::EmptyArray(dest_reg));
            for elem_reg in elem_ids {
                output.push(Instr::Push(dest_reg, elem_reg));
            }
            dest_reg
        }
    }
}

/// Checks a struct field's value against the type the field declares, and
/// answers whether the value is built as a function value. A field declared
/// `fn(...)` holds a function value, so the function written into it is
/// compiled at the types the field declares, and the value carries which
/// function it is.
#[allow(clippy::too_many_arguments)]
fn compile_struct_field_type(
    name: &SmolStr,
    struct_idx: usize,
    field_idx: usize,
    field_expr: &Expr,
    field_value_span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> bool {
    let field_type = field_expr.infer_type(v, ctx, state);
    let declared = state.structs[struct_idx].fields[field_idx].1.clone();
    let as_fn_value = declared_holds_fn_signature(&declared);
    if as_fn_value {
        check_declared_fn(
            field_expr,
            &declared,
            field_value_span,
            output,
            v,
            ctx,
            state,
        );
    }
    let as_fn_value = as_fn_value && matches!(declared, DataType::FnValue(_));
    // A function was just checked against the declared signature, so it
    // stands for that; anything else is checked as the type it is.
    let field_type = if as_fn_value && matches!(field_type, DataType::Fn(_) | DataType::FnValue(_))
    {
        declared
    } else {
        field_type
    };
    let declared = state.structs[struct_idx].fields[field_idx].1.clone();
    let converts = !struct_field_type_matches(&declared, &field_type, state.generics)
        && coerce::literal_fits(&declared, field_expr, v, ctx, state);
    let field = &state.structs[struct_idx].fields[field_idx];
    if !converts && !struct_field_type_matches(&field.1, &field_type, state.generics) {
        compiler_errors::error_struct_field_invalid_type(
            ctx.file_idx,
            name,
            field.2,
            &field.0,
            &field.1,
            field_value_span,
            &field_type,
            state.sources,
            state.type_names(),
        );
    }
    as_fn_value
}

/// Where a struct literal takes the fields it does not write from.
#[derive(Clone, Copy)]
enum StructFill {
    /// Nowhere: every field has to be written.
    Nothing,
    /// The struct value in this register, a `..base`.
    Base(u16),
    /// The values the fields were declared with, or the empty value of each
    /// field's type: `S::default()` and a bare `..`.
    Defaults,
}

#[allow(clippy::too_many_arguments)]
fn compile_struct_literal(
    namespace: &[SmolStr],
    fields: &[(SmolStr, Expr, Span, Span)],
    type_args: &[TypeExpr],
    base: Option<&(StructRest, Span)>,
    span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    let expected_struct_idx = literal_struct_id(
        namespace,
        fields,
        type_args,
        base.and_then(|(b, _)| b.base()),
        span,
        v,
        ctx,
        state,
    ) as usize;
    compile_struct_literal_at(
        expected_struct_idx,
        fields,
        base,
        span,
        v,
        ctx,
        state,
        output,
    )
}

/// [`compile_struct_literal`] for a literal already resolved to the struct
/// `expected_struct_idx`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_struct_literal_at(
    expected_struct_idx: usize,
    fields: &[(SmolStr, Expr, Span, Span)],
    base: Option<&(StructRest, Span)>,
    span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    let name = state.structs[expected_struct_idx].name.clone();
    let expected_fields_len = state.structs[expected_struct_idx].fields.len();
    if base.is_some() {
        // A literal with a base need not write every field, so a count cannot
        // catch a field the struct does not declare; each is looked up.
        if let Some(unexpected_field) = fields.iter().find(|(f, _, _, _)| {
            !state.structs[expected_struct_idx]
                .fields
                .iter()
                .any(|(declared, _, _)| declared == f)
        }) {
            compiler_errors::error_struct_no_such_field(
                ctx.file_idx,
                &name,
                state.structs[expected_struct_idx].name_span,
                unexpected_field.2,
                &unexpected_field.0,
                state.sources,
            )
        }
    } else if expected_fields_len < fields.len() {
        let unexpected_field = &fields[expected_fields_len];
        compiler_errors::error_struct_no_such_field(
            ctx.file_idx,
            &name,
            state.structs[expected_struct_idx].name_span,
            unexpected_field.2,
            &unexpected_field.0,
            state.sources,
        )
    }
    let fill = match base {
        None => StructFill::Nothing,
        Some((StructRest::Default, _)) => {
            match user_struct_default(expected_struct_idx as u16, state) {
                Some(fn_id) => StructFill::Base(call_user_struct_default(
                    fn_id,
                    expected_struct_idx as u16,
                    span,
                    v,
                    ctx,
                    state,
                    output,
                )),
                None => StructFill::Defaults,
            }
        }
        Some((StructRest::Base(base), base_span)) => {
            let base_type = base.infer_type(v, ctx, state);
            if base_type != DataType::Struct(state.structs[expected_struct_idx].id) {
                compiler_errors::error_struct_base_type(
                    ctx.file_idx,
                    &name,
                    *base_span,
                    &base_type,
                    state.sources,
                    state.type_names(),
                );
            }
            StructFill::Base(
                base.compile(v, ctx, state, output, None, false, true)
                    .unwrap_id(),
            )
        }
    };
    let dest = build_struct(
        expected_struct_idx,
        fields,
        fill,
        span,
        v,
        ctx,
        state,
        output,
    );
    if let StructFill::Base(base_reg) = fill {
        state.free_reg(base_reg, v);
    }
    dest
}

/// The `default` function the `impl` block of struct `struct_idx` declares,
/// which replaces the default the field declarations give. Inside that
/// function's own body the struct's default is the one the fields give, so the
/// function can start from a bare `..` or `S::default()` without calling
/// itself.
fn user_struct_default(struct_idx: u16, state: &State<'_>) -> Option<usize> {
    let name = mangle_method(
        &state.structs[struct_idx as usize].name,
        STRUCT_DEFAULT_METHOD,
    );
    let fn_id = state.fns.iter().position(|f| f.name == name)?;
    (body_being_compiled() != Some(fn_id)).then_some(fn_id)
}

/// Calls the `default` function of struct `struct_idx`, checking first that
/// it builds that struct: a function declared without `-> Type` is checked
/// against what its body returns.
fn call_user_struct_default(
    fn_id: usize,
    struct_idx: u16,
    span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    let name = state.fns[fn_id].name.clone();
    check_struct_default_fn(
        &state.fns[fn_id],
        struct_idx,
        None,
        state.sources,
        state.type_names(),
    );
    let (returned, returned_span) = match state.fns[fn_id].return_type.clone() {
        Some(declared) => declared,
        None => (
            infer_user_fn_return_type(fn_id, &[], &[], &name, v, ctx, state),
            state.fns[fn_id].name_span,
        ),
    };
    check_struct_default_fn(
        &state.fns[fn_id],
        struct_idx,
        Some((&returned, returned_span)),
        state.sources,
        state.type_names(),
    );
    handle_user_function(
        &name,
        fn_id,
        output,
        v,
        ctx,
        state,
        None,
        &[],
        span,
        &[],
        &[],
        None,
    )
    .unwrap_id()
}

/// Lowers the default value of struct `struct_idx`: `S::default()`, and a
/// field of a struct type a default leaves unwritten. A `default` function in
/// the struct's `impl` block builds it when there is one.
pub(crate) fn compile_struct_default(
    struct_idx: u16,
    span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    thread_local! {
        /// The structs whose defaults are being built, innermost last: a
        /// struct reached again through its own fields has no finite default.
        static DEFAULTING: RefCell<Vec<u16>> = const { RefCell::new(Vec::new()) };
    }
    /// Pops the struct it pushed, on the way out of a compile error too.
    struct Leave;
    impl Drop for Leave {
        fn drop(&mut self) {
            DEFAULTING.with(|d| d.borrow_mut().pop());
        }
    }
    if let Some(fn_id) = user_struct_default(struct_idx, state) {
        return call_user_struct_default(fn_id, struct_idx, span, v, ctx, state, output);
    }
    if DEFAULTING.with(|d| d.borrow().contains(&struct_idx)) {
        let s = &state.structs[struct_idx as usize];
        let (field_name, field_type, _) = s
            .fields
            .iter()
            .find(|(_, t, _)| matches!(t, DataType::Struct(_)))
            .cloned()
            .unwrap_or_else(|| (s.name.clone(), DataType::Struct(struct_idx), span));
        compiler_errors::error_struct_field_no_default(
            ctx.file_idx,
            span,
            &s.name,
            &field_name,
            &field_type,
            state.sources,
            state.type_names(),
        );
    }
    DEFAULTING.with(|d| d.borrow_mut().push(struct_idx));
    let _leave = Leave;
    build_struct(
        struct_idx as usize,
        &[],
        StructFill::Defaults,
        span,
        v,
        ctx,
        state,
        output,
    )
}

/// The value an unwritten field of a defaulted struct starts with when its
/// declaration gives none: the empty value of its type. `None` for a type that
/// has no empty value, an enum or a function.
fn zero_value(field_type: &DataType, span: Span) -> Option<Expr> {
    Some(match field_type {
        DataType::Int => Expr::Int(0),
        DataType::Float => Expr::Float(0.0),
        DataType::Bool => Expr::Bool(false),
        DataType::String => Expr::String(SmolStr::default()),
        DataType::Null | DataType::Unknown => Expr::Null,
        DataType::Union(members) if members.contains(&DataType::Null) => Expr::Null,
        DataType::Array(_) => Expr::Array(Box::from([]), Box::from([span])),
        DataType::Map(_) => Expr::Map(Box::from([]), span),
        DataType::Struct(id) => Expr::StructDefault(*id, span),
        DataType::Union(_) | DataType::Enum(_) | DataType::Fn(_) | DataType::FnValue(_) => {
            return None;
        }
    })
}

/// Builds a value of struct `struct_idx` from the fields a literal writes and,
/// for the rest, from `fill`.
#[allow(clippy::too_many_arguments)]
fn build_struct(
    struct_idx: usize,
    fields: &[(SmolStr, Expr, Span, Span)],
    fill: StructFill,
    span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    let name = state.structs[struct_idx].name.clone();
    let type_id = state.structs[struct_idx].id;
    let expected_fields_len = state.structs[struct_idx].fields.len();
    let pool_idx = {
        state
            .pools
            .objs
            .push(Vec::with_capacity(expected_fields_len));
        state.pools.objs.len() - 1
    };
    // Fields whose value is only known when the program runs, as
    // `(register, field index)`, and the registers this literal took for
    // itself and hands back once the values are stored.
    let mut dynamic: Vec<(u16, u16)> = Vec::with_capacity(expected_fields_len);
    let mut scratch: Vec<u16> = Vec::new();
    for field_idx in 0..expected_fields_len {
        let field_name = state.structs[struct_idx].fields[field_idx].0.clone();
        let written = fields.iter().find(|(f, _, _, _)| *f == field_name);
        let (id, constant) = match (written, fill) {
            (Some((_, field_expr, _, field_value_span)), _) => {
                let as_fn_value = compile_struct_field_type(
                    &name,
                    struct_idx,
                    field_idx,
                    field_expr,
                    *field_value_span,
                    v,
                    ctx,
                    state,
                    output,
                );
                let declared = state.structs[struct_idx].fields[field_idx].1.clone();
                let id = compile_element(
                    field_expr,
                    as_fn_value,
                    Some((&declared, *field_value_span)),
                    v,
                    ctx,
                    state,
                    output,
                );
                (id, field_expr.is_constant_literal())
            }
            (None, StructFill::Base(base_reg)) => {
                let id = state.alloc_reg();
                output.push(Instr::GetFieldStruct(base_reg, field_idx as u16, id));
                scratch.push(id);
                (id, false)
            }
            (None, StructFill::Defaults) => {
                let field_type = state.structs[struct_idx].fields[field_idx].1.clone();
                // A declared value compiles in the file that declared it, where
                // no variable of the literal's scope is visible; the empty value
                // of the type stands in where none was declared.
                let (file_idx, value, value_span) = match state
                    .generics
                    .struct_default(type_id, field_idx)
                {
                    Some((file_idx, value, value_span)) => (file_idx, value.clone(), value_span),
                    None => (
                        ctx.file_idx,
                        zero_value(&field_type, span).unwrap_or_else(|| {
                            compiler_errors::error_struct_field_no_default(
                                ctx.file_idx,
                                span,
                                &name,
                                &field_name,
                                &field_type,
                                state.sources,
                                state.type_names(),
                            )
                        }),
                        span,
                    ),
                };
                let default_ctx = Ctx { file_idx, ..ctx };
                let mut scope: Vec<Variable> = Vec::new();
                let as_fn_value = compile_struct_field_type(
                    &name,
                    struct_idx,
                    field_idx,
                    &value,
                    value_span,
                    &mut scope,
                    default_ctx,
                    state,
                    output,
                );
                let id = compile_element(
                    &value,
                    as_fn_value,
                    Some((&field_type, value_span)),
                    &mut scope,
                    default_ctx,
                    state,
                    output,
                );
                (id, value.is_constant_literal())
            }
            (None, StructFill::Nothing) => {
                let missing_elems = state.structs[struct_idx]
                    .fields
                    .iter()
                    .map(|(f, _, _)| f)
                    .filter(|f| !fields.iter().any(|(written, _, _, _)| written == *f))
                    .collect::<Vec<&SmolStr>>();
                compiler_errors::error_struct_missing_fields(
                    ctx.file_idx,
                    state.structs[struct_idx].name_span,
                    span,
                    state.sources,
                    &missing_elems,
                )
            }
        };
        if constant {
            let value = state.registers[id as usize];
            state.pools.objs.get_mut(pool_idx).push(value);
        } else if ctx.single_run {
            output.push(Instr::ObjElemMov(
                id,
                pool_idx as u16,
                state.pools.objs[pool_idx].len() as u16,
            ));
            state.pools.objs.get_mut(pool_idx).push(NULL);
        } else {
            state.pools.objs.get_mut(pool_idx).push(NULL);
            dynamic.push((id, field_idx as u16));
        }
    }

    let dest_reg = if ctx.single_run {
        state.push_reg(Data::struct_instance(type_id, pool_idx as u32));
        (state.registers.len() - 1) as u16
    } else {
        let template_reg = state.template_register(Data::struct_instance(type_id, pool_idx as u32));
        // `CloneStruct` writes the destination register, so until it runs the
        // register holds a placeholder. It names this literal's own template
        // entry, not pool slot 0, so a read of the register file before
        // execution sees this struct's fields instead of the first object the
        // program built dressed up as one.
        let dest_reg = {
            state.push_reg(Data::struct_instance(type_id, pool_idx as u32));
            (state.registers.len() - 1) as u16
        };
        output.push(Instr::CloneStruct(template_reg, dest_reg));
        for (val_reg, slot) in dynamic {
            output.push(Instr::SetFieldStruct(dest_reg, val_reg, slot));
        }
        dest_reg
    };
    for id in scratch {
        state.free_reg(id, v);
    }
    dest_reg
}

/// Whether a bare variant name written in file `file_idx` reaches enum `id`:
/// the file declares the enum or imports it by name, or the enum is an
/// instantiation of a generic enum the file reaches that way or the prelude
/// declares. An enum another module declares is reached through its path.
pub(crate) fn enum_in_scope(id: u16, file_idx: u16, state: &State<'_>) -> bool {
    let scope = state.scope(file_idx);
    if let Some((template, _)) = state.generics.instantiation_of(&DataType::Enum(id)) {
        return state.generics.template_in_scope(template, scope);
    }
    scope
        .symbols
        .iter()
        .any(|(_, kind)| matches!(kind, SymbolKind::Enum(e) if *e == id))
}

/// Resolves a call/reference path to an enum variant `(enum_id, variant_idx)`,
/// if it names one. A qualified path (`Color::Red`, `mod::Color::Red`) resolves
/// the enum by its leading segments and the variant by the last segment; a bare
/// name (`Some`, `None`) resolves among the enums the file reaches (see
/// [`enum_in_scope`]), first match winning. Never raises a compile error, so
/// callers use it to intercept otherwise-unknown call/reference paths.
pub(crate) fn resolve_enum_variant(
    path: &[SmolStr],
    file_idx: u16,
    state: &State<'_>,
) -> Option<(u16, u16)> {
    if path.len() >= 2 {
        let variant = &path[path.len() - 1];
        let enum_name = &path[path.len() - 2];
        let module = &path[..path.len() - 2];
        let eid = state.scope(file_idx).find_enum(module, enum_name)?;
        let vidx = state.enums[eid]
            .variants
            .iter()
            .position(|vt| &vt.name == variant)?;
        Some((eid as u16, vidx as u16))
    } else if let Some(name) = path.first() {
        for e in state.enums.iter() {
            if let Some(vidx) = e.variants.iter().position(|vt| &vt.name == name)
                && enum_in_scope(e.id, file_idx, state)
            {
                return Some((e.id, vidx as u16));
            }
        }
        None
    } else {
        None
    }
}

/// The enum and variant a constructor names, for the lowering.
///
/// A generic enum has no registered type until something names one, so the
/// arguments are typed first and the enum is instantiated at what its payload
/// binds; see [`variant_constructor_at`]. A plain enum resolves by name.
pub(crate) fn variant_constructor(
    path: &[SmolStr],
    args: &[Expr],
    span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
) -> Option<(u16, u16)> {
    // A variant takes its payload in order; a call passing an argument by name
    // is a function's.
    if args.iter().any(is_named_arg) {
        return None;
    }
    let arg_types: Vec<DataType> = args.iter().map(|a| a.infer_type(v, ctx, state)).collect();
    variant_constructor_at(path, &arg_types, span, ctx, state)
}

/// A struct-shaped literal that builds a variant declared with named fields,
/// `Event::Click { x: 1, y: 2 }`: the enum and variant it builds and the
/// payload in declared order with the span of each value. `None` for a struct
/// literal.
#[allow(clippy::too_many_arguments)]
pub(crate) fn named_variant_literal(
    path: &[SmolStr],
    fields: &[(SmolStr, Expr, Span, Span)],
    type_args: &[TypeExpr],
    rest: Option<&(StructRest, Span)>,
    span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
) -> Option<(u16, u16, Vec<Expr>, Vec<Span>)> {
    let names = named_variant_fields(path, span, ctx, state)?;
    let variant = &path[path.len() - 1];
    let (args, spans) = order_named_fields(&names, fields, rest, variant, span, false, ctx, state);
    let (enum_id, variant_idx) = if type_args.is_empty() {
        variant_constructor(path, &args, span, v, ctx, state)?
    } else {
        resolve_generic_variant(path, type_args, span, ctx, state)
    };
    Some((enum_id, variant_idx, args, spans))
}

/// Lowers an enum-variant construction (`Color::Red`, `Some(x)`) to a fresh
/// enum value. The object-pool template holds the variant tag at element 0 and
/// the payload at elements `1..`; constant payloads are baked into the template
/// and dynamic ones are written after a `CloneEnum` with `SetFieldStruct`,
/// mirroring how a struct literal is built.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_enum_construction(
    enum_id: u16,
    variant_idx: u16,
    args: &[Expr],
    span: Span,
    args_indexes: &[Span],
    by_name: bool,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    let variant = &state.enums[enum_id as usize].variants[variant_idx as usize];
    let variant_name = variant.name.clone();
    let payload_types = variant.payload.clone();
    let arity = payload_types.len();
    // A variant declared with named fields is built by name, and one declared
    // with a positional payload in order: one spelling per variant.
    if !by_name
        && let Some(names) = state.generics.variant_fields(enum_id, variant_idx)
        && !names.is_empty()
    {
        compiler_errors::error_type_test(
            "Variant built in order",
            &format!("{variant_name} names its fields"),
            Some(&format!(
                "Build it with braces: {variant_name} {{ {} }}",
                names
                    .iter()
                    .map(|n| format!("{n}: ..."))
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
            "variant_payload_shape",
            span,
            ctx.file_idx,
            state.sources,
        );
    }

    compiler_errors::check_args(
        args,
        arity,
        &variant_name,
        span,
        state.sources,
        ctx.file_idx,
    );
    // A payload is checked the way a function parameter is: an instantiation
    // whose type arguments are `any` lines up with a named one, so a bare
    // payload-less variant (`Leaf`, which pins nothing and is a `Tree<any>`)
    // reaches a slot declared `Tree<int>`.
    for (i, expected) in payload_types.iter().enumerate() {
        let received = args[i].infer_type(v, ctx, state);
        // A number of the other type converts to the payload type.
        if !param_type_matches(expected, &received, state.generics)
            && !coerce::literal_fits(expected, &args[i], v, ctx, state)
        {
            compiler_errors::error_function_arg_invalid_type(
                &compiler_errors::ArgMismatch {
                    perceived_type: &received,
                    expected_type: expected,
                    arg_span: args_indexes[i],
                    fn_name: &variant_name,
                    fn_decl_span: None,
                    param: None,
                },
                ctx.file_idx,
                state.sources,
                state.type_names(),
            );
        }
    }

    let pool_idx = {
        state.pools.objs.push(Vec::with_capacity(arity + 1));
        state.pools.objs.len() - 1
    };
    state
        .pools
        .objs
        .get_mut(pool_idx)
        .push(Data::int(i64::from(variant_idx)));

    let mut dynamic: Vec<(u16, u16)> = Vec::with_capacity(arity);
    for (i, arg) in args.iter().enumerate() {
        let id = compile_element(
            arg,
            false,
            Some((&payload_types[i], args_indexes[i])),
            v,
            ctx,
            state,
            output,
        );
        if arg.is_constant_literal() {
            let d = state.registers[id as usize];
            state.pools.objs.get_mut(pool_idx).push(d);
        } else {
            state.pools.objs.get_mut(pool_idx).push(NULL);
            dynamic.push((id, (i + 1) as u16));
        }
    }

    let template_reg = state.template_register(Data::enum_instance(enum_id, pool_idx as u32));
    // `CloneEnum` allocates the destination's own pool entry and overwrites the
    // register, so what sits there until then is only a placeholder. It aims at
    // the template's entry rather than at pool slot 0, which belongs to
    // whatever object the program built first: a placeholder aimed at slot 0
    // reads that object's first word as this enum's variant tag, which is how
    // the debug register dump came to format an array element as a tag. Aiming
    // at the template makes the placeholder a valid value of the right enum, so
    // anything that reads the register file before execution sees the variant
    // the register is about to hold.
    let dest_reg = {
        state.push_reg(Data::enum_instance(enum_id, pool_idx as u32));
        (state.registers.len() - 1) as u16
    };
    output.push(Instr::CloneEnum(template_reg, dest_reg));
    for (val_reg, slot) in dynamic {
        output.push(Instr::SetFieldStruct(dest_reg, val_reg, slot));
    }
    dest_reg
}

/// Registers a nested `enum` declaration (one inside a function body). Top-level
/// enums are pre-registered by `parse_toplevel`; this mirrors
/// `compile_struct_definition` for the nested case.
fn compile_enum_definition(
    name: &SmolStr,
    variants: &[(SmolStr, Box<[TypeExpr]>, Span)],
    span: Span,
    type_params: &TypeParams,
    fields: &VariantFields,
    ctx: Ctx,
    state: &mut State<'_>,
) {
    if !type_params.is_empty() {
        let template = state.generics.add_enum_template(
            name.clone(),
            type_params.clone(),
            ctx.file_idx,
            Box::from(variants),
            fields.clone(),
        );
        state
            .scope_mut(ctx.file_idx)
            .symbols
            .push((name.clone(), SymbolKind::Template(template)));
        return;
    }
    let enum_id = state.enums.len() as u16;
    state.enums.push(EnumType {
        name: name.clone(),
        variants: Box::from([]),
        id: enum_id,
        name_span: span,
    });
    state.generics.set_variant_fields(enum_id, fields.clone());
    state
        .scope_mut(ctx.file_idx)
        .symbols
        .push((name.clone(), SymbolKind::Enum(enum_id)));
    let resolved = variants
        .iter()
        .map(|(vn, payload, vspan)| EnumVariant {
            name: vn.clone(),
            payload: payload
                .iter()
                .map(|t| t.to_datatype(&mut state.type_ctx(ctx.file_idx)))
                .collect(),
            name_span: *vspan,
        })
        .collect();
    state.enums[enum_id as usize].variants = resolved;
}

/// The field names of the variant a struct-shaped literal or pattern names,
/// `Event::Click { x: 1, y: 2 }`, in declaration order.
///
/// `None` when the path names a struct, which the literal builds, or nothing a
/// variant could be. A variant whose payload is positional is reported here:
/// it is written with parentheses.
pub(crate) fn named_variant_fields(
    path: &[SmolStr],
    span: Span,
    ctx: Ctx,
    state: &State<'_>,
) -> Option<Box<[SmolStr]>> {
    match variant_shape(path, ctx, state)? {
        VariantShape::Named(names) => Some(names),
        VariantShape::Positional => compiler_errors::error_type_test(
            "Variant written with braces",
            &format!(
                "{} takes its payload in order, not by field name",
                path[path.len() - 1]
            ),
            Some(&format!(
                "Write it with parentheses: {}(...)",
                path[path.len() - 1]
            )),
            "variant_payload_shape",
            span,
            ctx.file_idx,
            state.sources,
        ),
    }
}

/// How the variant `path` names takes its payload, `None` for a path that
/// names a struct or no variant.
pub(crate) fn variant_shape(path: &[SmolStr], ctx: Ctx, state: &State<'_>) -> Option<VariantShape> {
    let (name, module) = path.split_last()?;
    let scope = state.scope(ctx.file_idx);
    let names_struct = scope.resolve(module).is_some_and(|ns| {
        ns.symbols
            .iter()
            .any(|(n, kind)| n == name && matches!(kind, SymbolKind::Struct(_)))
    }) || find_template(module, name, scope, state.generics)
        .is_some_and(|t| state.generics.is_struct_template(t));
    if names_struct {
        return None;
    }
    if let Some((enum_id, variant_idx)) = resolve_enum_variant(path, ctx.file_idx, state) {
        return Some(
            state
                .generics
                .variant_fields(enum_id, variant_idx)
                .map_or(VariantShape::Positional, |names| {
                    VariantShape::Named(Box::from(names))
                }),
        );
    }
    let template = if let [enum_module @ .., enum_name, _] = path {
        find_template(enum_module, enum_name, scope, state.generics)
    } else {
        state.generics.enum_template_with_variant_in(name, scope)
    };
    template.and_then(|t| state.generics.template_variant_shape(t, name))
}

/// The values a named-field variant literal or pattern gives, put in the
/// variant's declared order, each with the span it was written at.
///
/// A literal writes every field once. A pattern may end in `..`, which leaves
/// the fields it does not name unbound, and each value is the name the field
/// binds (`x` alone binds `x`, `x: px` binds `px`).
pub(crate) fn order_named_fields(
    names: &[SmolStr],
    fields: &[(SmolStr, Expr, Span, Span)],
    rest: Option<&(StructRest, Span)>,
    variant: &str,
    span: Span,
    pattern: bool,
    ctx: Ctx,
    state: &State<'_>,
) -> (Vec<Expr>, Vec<Span>) {
    if let Some((written, rest_span)) = rest
        && (!pattern || written.base().is_some())
    {
        compiler_errors::error_type_test(
            "Variant literal with ..",
            &format!("{variant} has no default to fill fields from"),
            Some("Give every field a value"),
            "variant_field_missing",
            *rest_span,
            ctx.file_idx,
            state.sources,
        );
    }
    for (i, (field, _, field_span, _)) in fields.iter().enumerate() {
        if !names.contains(field) {
            compiler_errors::error_type_test(
                "Unknown variant field",
                &format!("{variant} has no field {field}"),
                Some(&format!("Its fields are {}", names.join(", "))),
                "variant_field_unknown",
                *field_span,
                ctx.file_idx,
                state.sources,
            );
        }
        if fields[..i].iter().any(|(earlier, ..)| earlier == field) {
            compiler_errors::error_type_test(
                "Variant field written twice",
                &format!("{field} is already given"),
                None,
                "variant_field_twice",
                *field_span,
                ctx.file_idx,
                state.sources,
            );
        }
    }
    let mut values = Vec::with_capacity(names.len());
    let mut spans = Vec::with_capacity(names.len());
    for name in names {
        if let Some((_, value, _, value_span)) = fields.iter().find(|(f, ..)| f == name) {
            values.push(value.clone());
            spans.push(*value_span);
        } else if pattern && rest.is_some() {
            values.push(Expr::Var(SmolStr::new_static("_"), span));
            spans.push(span);
        } else {
            compiler_errors::error_type_test(
                "Missing variant field",
                &format!("{variant} needs a value for {name}"),
                Some(if pattern {
                    "Name every field, or end the pattern with .. to skip the rest"
                } else {
                    "Give every field a value"
                }),
                "variant_field_missing",
                span,
                ctx.file_idx,
                state.sources,
            );
        }
    }
    (values, spans)
}

/// A function a path written as a value names.
pub(crate) enum PathValue {
    /// A function candela compiled, by id: `m::f`, `Point::new`, `Rect::area`.
    Fn(usize),
    /// A constant, read by calling it: `m::LIMIT`.
    Const,
    /// A host or library function, which is no candela function of its own:
    /// the anonymous function that calls it.
    Wrapped(Expr),
}

/// What `path`, written where a value goes, names when it names a function:
/// a module's function, a function an `impl` block declares (a method takes
/// its receiver as the first argument), or a function of a `host` or `dylib`
/// block. `None` for anything else.
pub(crate) fn path_fn_value(
    path: &[SmolStr],
    type_args: &[TypeExpr],
    span: Span,
    ctx: Ctx,
    state: &mut State<'_>,
) -> Option<PathValue> {
    let (name, namespace) = path.split_last()?;
    if type_args.is_empty()
        && let Some(fn_id) = state.scope(ctx.file_idx).find_function(namespace, name)
    {
        return Some(if state.fns[fn_id].is_const {
            PathValue::Const
        } else {
            PathValue::Fn(fn_id)
        });
    }
    if let Some(fn_id) = type_system::type_path_fn(path, type_args, span, ctx, state) {
        return Some(PathValue::Fn(fn_id));
    }
    let [block, fn_name] = path else {
        return None;
    };
    let (arity, returns_null) = state
        .dyn_libs
        .iter()
        .filter(|lib| lib.name == *block)
        .find_map(|lib| {
            lib.fns
                .iter()
                .find(|sig| sig.name == *fn_name && !sig.variadic)
        })
        .map(|sig| (sig.args.len(), sig.return_type == DataType::Null))?;
    let params: Box<[SmolStr]> = (0..arity)
        .map(|i| format_args!("[{i}]").to_smolstr())
        .collect();
    let call = Expr::FunctionCall(
        params.iter().map(|p| Expr::Var(p.clone(), span)).collect(),
        Box::from(path),
        span,
        vec![span; arity].into_boxed_slice(),
        Box::from([]),
    );
    let body = if returns_null {
        call
    } else {
        Expr::ReturnVal(Box::new(Some(call)))
    };
    Some(PathValue::Wrapped(Expr::AnonymousFunction(
        params,
        Box::from([body]),
        span,
    )))
}

/// The enum and variant a qualified pattern with no type arguments names.
///
/// The segments in front of the variant are the enum name and, before it, the
/// module path it is reached through, so a qualifier that leads nowhere is an
/// unknown enum rather than a pattern silently taken apart by its last segment.
fn resolve_qualified_pattern_enum(
    path: &[SmolStr],
    scrut_enum: u16,
    span: Span,
    ctx: Ctx,
    state: &State<'_>,
) -> (u16, u16) {
    let variant = &path[path.len() - 1];
    let enum_name = &path[path.len() - 2];
    let module = &path[..path.len() - 2];
    let Some(pattern_enum) = state.scope(ctx.file_idx).find_enum(module, enum_name) else {
        compiler_errors::error_enum(
            "Unknown enum",
            &format!(
                "{} does not name an enum in scope, and this match is on enum {}",
                path[..path.len() - 1].join("::"),
                state.enums[scrut_enum as usize].name
            ),
            span,
            ctx.file_idx,
            state.sources,
        );
    };
    let e = &state.enums[pattern_enum];
    let Some(variant_idx) = e.variants.iter().position(|vt| &vt.name == variant) else {
        compiler_errors::error_enum(
            "Unknown enum variant",
            &format!("{} is not a variant of enum {}", variant, e.name),
            span,
            ctx.file_idx,
            state.sources,
        );
    };
    (pattern_enum as u16, variant_idx as u16)
}

/// Compiles a `match`: the first arm whose pattern fits the scrutinee and
/// whose guard holds runs, and the wildcard when none does. `result` is where
/// a match used as a value leaves its value, with whether that value is a
/// function value; `None` for a statement.
#[allow(clippy::too_many_arguments)]
fn compile_match(
    scrutinee: &Expr,
    arms: &[MatchArm],
    wildcard: Option<&[Expr]>,
    span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
    result: Option<(u16, bool)>,
) {
    let scrut_type = scrutinee.infer_type(v, ctx, state);
    check_shadowing_arms(arms, wildcard.is_some(), v, ctx, state);
    let resolved = patterns::resolve_arms(arms, &scrut_type, ctx, state);
    if !patterns::arms_cover(&scrut_type, arms, &resolved, wildcard.is_some(), state)
        && (result.is_some() || matches!(scrut_type, DataType::Enum(_)))
    {
        error_match_not_covered(&scrut_type, arms, &resolved, span, ctx, state);
    }
    let scrut_reg = scrutinee
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();
    // The scrutinee stays rooted for the whole match, so its register is not
    // reused across the arms.
    let v_base = v.len();
    v.push(Variable {
        declared: None,
        name: SmolStr::new_static("[MATCH SCRUT]"),
        register_id: scrut_reg,
        cell: false,
        var_type: scrut_type.clone(),
    });
    let mut end_jumps: Vec<usize> = Vec::with_capacity(arms.len());
    for (arm, resolved) in arms.iter().zip(&resolved) {
        let guard_code: &[Expr] = arm.guard.as_slice();
        let captured = patterns::captured_in(&arm.pattern, &[&arm.body, guard_code]);
        let mut compiled = patterns::Compiled::default();
        patterns::compile(
            resolved,
            scrut_reg,
            &scrut_type,
            false,
            &captured,
            &[],
            &mut compiled,
            v,
            ctx,
            state,
            output,
        );
        let v_arm = v.len();
        v.extend(compiled.binds.iter().cloned());
        let mut fails = compiled.fails;
        if let Some(guard) = &arm.guard {
            fails.extend(compile_guard(
                guard,
                arm.pattern.span(),
                &arm.body,
                v,
                ctx,
                state,
                output,
            ));
        }
        compile_arm_body(&arm.body, result, v, ctx, state, output);
        v.truncate(v_arm);
        for bound in &compiled.binds {
            state.free_reg(bound.register_id, v);
        }
        end_jumps.push(output.len());
        output.push(Instr::Jmp(0));
        let next = output.len();
        for j in fails {
            set_jmp_size(&mut output[j], (next - j) as u16);
        }
    }
    if let Some(w) = wildcard {
        compile_arm_body(w, result, v, ctx, state, output);
    }
    let end = output.len();
    for j in end_jumps {
        set_jmp_size(&mut output[j], (end - j) as u16);
    }
    v.truncate(v_base);
    state.free_reg(scrut_reg, v);
}

/// Compiles a match arm's body. A statement match runs it; a match used as a
/// value runs it into `result`, its last expression being the arm's value.
fn compile_arm_body(
    body: &[Expr],
    result: Option<(u16, bool)>,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) {
    if let Some((result, as_fn_value)) = result {
        compile_inline_condition_branch(body, v, ctx, state, output, result, as_fn_value);
    } else {
        let code = compile_expr(body, v, ctx.advance_offset(output.len()), state);
        output.extend(code);
    }
}

/// Rejects an arm whose pattern is a lone name that a variable in scope
/// already has, when arms follow it. The name binds whatever is matched, so
/// the arms after it never run; the program most likely meant to compare
/// with the variable, which a guard does.
fn check_shadowing_arms(
    arms: &[MatchArm],
    has_wildcard: bool,
    v: &[Variable],
    ctx: Ctx,
    state: &State<'_>,
) {
    for (i, arm) in arms.iter().enumerate() {
        let last = i + 1 == arms.len() && !has_wildcard;
        if let (patterns::Pattern::Bind(name, span), None, false) = (&arm.pattern, &arm.guard, last)
            && v.iter().any(|var| &var.name == name)
        {
            compiler_errors::error_type_test(
                "Pattern binds a name in use",
                &format!(
                    "{name} here binds a new name and matches every value, so the arms after it never run"
                ),
                Some(&format!(
                    "To compare with the variable {name}, write a guard: x if x == {name} => ..."
                )),
                "pattern_binds_name",
                *span,
                ctx.file_idx,
                state.sources,
            );
        }
    }
}

/// Reports a `match` that has no arm for some value: one on an enum that
/// leaves variants out, or one used as a value with no arm that always fits.
#[cold]
fn error_match_not_covered(
    scrut_type: &DataType,
    arms: &[MatchArm],
    resolved: &[patterns::Resolved],
    span: Span,
    ctx: Ctx,
    state: &State<'_>,
) -> ! {
    if let DataType::Enum(enum_id) = scrut_type {
        let e = &state.enums[*enum_id as usize];
        let missing: Vec<&str> = patterns::missing_variants(*enum_id, arms, resolved, state)
            .into_iter()
            .map(|variant| e.variants[variant as usize].name.as_str())
            .collect();
        compiler_errors::error_enum(
            "Non-exhaustive match",
            &format!(
                "match on enum {} does not cover: {}. Add the missing arm(s) or a `_` wildcard",
                e.name,
                missing.join(", ")
            ),
            span,
            ctx.file_idx,
            state.sources,
        );
    }
    compiler_errors::error_match_value_without_wildcard(span, ctx.file_idx, state.sources);
}

fn compile_map_literal(
    kv_pairs: &[(Expr, Span, Expr, Span)],
    map_span: Span,
    (mixed_keys, mixed_values): (bool, bool),
    // The type the values are built at: the declared one, or `float` for a
    // literal whose values are numbers of both types.
    value_target: Option<&DataType>,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    let mut global_key_type: DataType = DataType::Unknown;
    let mut global_val_type: DataType = DataType::Unknown;
    // A map whose values are functions holds function values, the same as a
    // list does: no value is the function the map holds, so a call through a
    // key dispatches on what came out of it.
    let value_types = kv_pairs
        .iter()
        .map(|(_, _, val, _)| val.infer_type(v, ctx, state))
        .collect::<Vec<DataType>>();
    let as_fn_values = holds_functions(&value_types);
    let map_id = state.pools.maps.len();
    // Entries are inserted in source order and the map keeps that order, so a
    // literal prints the way it was written.
    state.pools.maps.push(CandelaMap::with_capacity_and_hasher(
        kv_pairs.len(),
        BuildHasherDefault::default(),
    ));
    if ctx.single_run {
        for (i, (key, key_span, val, val_span)) in kv_pairs.iter().enumerate() {
            if let Some((_, repeat_key_span, _, _)) =
                kv_pairs.iter().skip(i + 1).find(|(k, _, _, _)| k == key)
            {
                error_duplicate_map_key(
                    *key_span,
                    *repeat_key_span,
                    map_span,
                    ctx.file_idx,
                    state.sources,
                );
            }
            let key_t = key.infer_type(v, ctx, state);
            let val_t = val.infer_type(v, ctx, state);
            if i == 0 {
                global_key_type = key_t;
                global_val_type = val_t;
            } else {
                // A map literal written into a map declared `any` on a side
                // may hold several types there.
                if key_t != global_key_type && !mixed_keys {
                    error_map_diff_types(
                        ctx.file_idx,
                        state.sources,
                        map_span,
                        &global_key_type,
                        *key_span,
                        &key_t,
                        state.type_names(),
                    )
                }
                if val_t != global_val_type
                    && !mixed_values
                    && !value_target.is_some_and(|target| {
                        param_type_matches(target, &val_t, state.generics)
                            || coerce::literal_fits(target, val, v, ctx, state)
                    })
                {
                    error_map_diff_types(
                        ctx.file_idx,
                        state.sources,
                        map_span,
                        &global_val_type,
                        *val_span,
                        &val_t,
                        state.type_names(),
                    )
                }
            }
            let output_len = output.len();
            let key_val_id = key
                .compile(v, ctx, state, output, None, false, true)
                .unwrap_id();
            if !(key.is_constant_literal()
                || matches!(key, Expr::Array(_, _)) && output_len == output.len())
            {
                error_not_literal_map_key(*key_span, map_span, ctx.file_idx, state.sources);
            }
            let key_val = state.registers[key_val_id as usize];
            let id = compile_element(
                val,
                as_fn_values,
                value_target.map(|target| (target, *val_span)),
                v,
                ctx,
                state,
                output,
            );
            if val.is_constant_literal() {
                map_insert(
                    &mut state.pools.maps[map_id],
                    key_val,
                    state.registers[id as usize],
                    &state.pools.strings,
                );
            } else {
                map_insert(
                    &mut state.pools.maps[map_id],
                    key_val,
                    NULL,
                    &state.pools.strings,
                );
                output.push(Instr::MapInsert(
                    map_id as u16,
                    state.registers.len() as u16,
                    id,
                ));
                state.push_reg(key_val);
            }
        }
        let dest_id = state.registers.len();
        state.push_reg(Data::map(map_id as u32));
        dest_id as u16
    } else {
        let mut dynamic: Vec<(Data, u16)> = Vec::with_capacity(kv_pairs.len());
        for (i, (key, key_span, val, val_span)) in kv_pairs.iter().enumerate() {
            if let Some((_, repeat_key_span, _, _)) =
                kv_pairs.iter().skip(i + 1).find(|(k, _, _, _)| k == key)
            {
                error_duplicate_map_key(
                    *key_span,
                    *repeat_key_span,
                    map_span,
                    ctx.file_idx,
                    state.sources,
                );
            }
            let key_t = key.infer_type(v, ctx, state);
            let val_t = val.infer_type(v, ctx, state);
            if i == 0 {
                global_key_type = key_t;
                global_val_type = val_t;
            } else {
                if key_t != global_key_type && !mixed_keys {
                    error_map_diff_types(
                        ctx.file_idx,
                        state.sources,
                        map_span,
                        &global_key_type,
                        *key_span,
                        &key_t,
                        state.type_names(),
                    )
                }
                if val_t != global_val_type
                    && !mixed_values
                    && !value_target.is_some_and(|target| {
                        param_type_matches(target, &val_t, state.generics)
                            || coerce::literal_fits(target, val, v, ctx, state)
                    })
                {
                    error_map_diff_types(
                        ctx.file_idx,
                        state.sources,
                        map_span,
                        &global_val_type,
                        *val_span,
                        &val_t,
                        state.type_names(),
                    )
                }
            }
            let output_len = output.len();
            let key_val_id = key
                .compile(v, ctx, state, output, None, false, true)
                .unwrap_id();
            if !(key.is_constant_literal()
                || matches!(key, Expr::Array(_, _)) && output_len == output.len())
            {
                error_not_literal_map_key(*key_span, map_span, ctx.file_idx, state.sources);
            }
            let key_val = state.registers[key_val_id as usize];
            let val_id = compile_element(
                val,
                as_fn_values,
                value_target.map(|target| (target, *val_span)),
                v,
                ctx,
                state,
                output,
            );
            if val.is_constant_literal() {
                map_insert(
                    &mut state.pools.maps[map_id],
                    key_val,
                    state.registers[val_id as usize],
                    &state.pools.strings,
                );
            } else {
                map_insert(
                    &mut state.pools.maps[map_id],
                    key_val,
                    NULL,
                    &state.pools.strings,
                );
                dynamic.push((key_val, val_id));
            }
        }

        let template_reg = state.template_register(Data::map(map_id as u32));
        // `CloneMap` writes the destination register, so until it runs the
        // register holds a placeholder. It names this literal's own template
        // entry, not map-pool slot 0, which belongs to the first map the
        // program built.
        let dest_reg = {
            state.push_reg(Data::map(map_id as u32));
            (state.registers.len() - 1) as u16
        };
        output.push(Instr::CloneMap(template_reg, dest_reg));
        for (key_val, val_id) in dynamic {
            let key_reg = if let Some(&id) = state.const_registers.get(&key_val) {
                id
            } else {
                let id = state.registers.len() as u16;
                state.const_registers.insert(key_val, id);
                state.push_reg(key_val);
                id
            };
            output.push(Instr::MapInsertReg(dest_reg, key_reg, val_id));
        }
        dest_reg
    }
}

fn compile_struct_field_access(
    struct_expr: &Expr,
    field: &SmolStr,
    struct_span: Span,
    field_span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    let t = struct_expr.infer_type(v, ctx, state);
    if let DataType::Struct(s_id) = t {
        let s = &state.structs[s_id as usize];
        let idx = s
            .fields
            .iter()
            .position(|f| &f.0 == field)
            .unwrap_or_else(|| {
                compiler_errors::error_struct_unknown_field(
                    ctx.file_idx,
                    field_span,
                    field,
                    &s.name,
                    &s.fields,
                    state.sources,
                );
            });
        let id = struct_expr
            .compile(v, ctx, state, output, None, false, true)
            .unwrap_id();
        let dest_reg_id = state.alloc_reg();
        output.push(Instr::GetFieldStruct(id, idx as u16, dest_reg_id));
        dest_reg_id
    } else {
        error_invalid_type(
            &DataType::Struct(0),
            &t,
            struct_span,
            None,
            None,
            ctx.file_idx,
            state.sources,
            state.type_names(),
        );
    }
}

/// `operand?`: the value inside a `Some` or an `Ok`, or a return of the `None`
/// or the `Err` from the function being compiled. The function has to return
/// the same declaration the operand is an instantiation of, so the value it
/// hands back is one its caller reads; the operand's success side does not
/// have to match, since a `None` or an `Err` carries none of it.
fn compile_propagate(
    operand: &Expr,
    span: Span,
    tgt_id: Option<u16>,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    let operand_type = operand.infer_type(v, ctx, state);
    let Some((_, failure_idx)) = type_system::propagation_sides(&operand_type, state) else {
        compiler_errors::error_propagate_operand(
            &operand_type,
            span,
            ctx.file_idx,
            state.sources,
            state.type_names(),
        );
    };
    let function = state.fn_returns.last().cloned();
    let fits = ctx.in_function
        && function
            .as_ref()
            .is_some_and(|(_, returns)| propagation_fits(&operand_type, returns, state));
    // In `main` there is no caller to hand the failure to, so a `None` or an
    // `Err` ends the program, the error its message.
    let aborts = !ctx.in_function;
    if !fits && !aborts {
        compiler_errors::error_propagate_return(
            function
                .as_ref()
                .filter(|_| ctx.in_function)
                .map(|(name, returns)| (name.as_str(), returns)),
            &operand_type,
            span,
            ctx.file_idx,
            state.sources,
            state.type_names(),
        );
    }

    let operand_reg = operand
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();
    // The operand stays rooted while either path reads it.
    let v_base = v.len();
    v.push(Variable {
        declared: None,
        name: SmolStr::new_static("[PROPAGATE]"),
        register_id: operand_reg,
        cell: false,
        var_type: operand_type,
    });
    let tag_reg = state.alloc_reg();
    output.push(Instr::GetFieldStruct(operand_reg, 0, tag_reg));
    let failure_reg = state.alloc_reg();
    output.push(Instr::SetInt(failure_reg, i32::from(failure_idx)));
    let to_success = output.len();
    output.push(Instr::NotEqJmp(tag_reg, failure_reg, 0));
    state.free_reg(failure_reg, v);
    state.free_reg(tag_reg, v);

    if aborts {
        let DataType::Enum(enum_id) = v[v_base].var_type else {
            unreachable!()
        };
        let failure = &state.enums[enum_id as usize].variants[failure_idx as usize];
        let message = if let Some(error_type) = failure.payload.first().cloned() {
            let error_reg = state.alloc_reg();
            output.push(Instr::GetFieldStruct(operand_reg, 1, error_reg));
            v.push(Variable {
                declared: None,
                name: SmolStr::new_static("[PROPAGATED ERROR]"),
                register_id: error_reg,
                cell: false,
                var_type: error_type,
            });
            Expr::FunctionCall(
                Box::from([Expr::Var(SmolStr::new_static("[PROPAGATED ERROR]"), span)]),
                Box::from([SmolStr::new_static("string")]),
                span,
                Box::from([span]),
                Box::from([]),
            )
        } else {
            Expr::String(SmolStr::new_static("none"))
        };
        Expr::FunctionCall(
            Box::from([message]),
            Box::from([SmolStr::new_static("throw")]),
            span,
            Box::from([span]),
            Box::from([]),
        )
        .compile(v, ctx, state, output, None, false, false);
        v.truncate(v_base + 1);
    } else {
        compile_return(
            Some(&Expr::Var(SmolStr::new_static("[PROPAGATE]"), span)),
            v,
            ctx,
            state,
            output,
        );
    }

    let success = output.len();
    set_jmp_size(&mut output[to_success], (success - to_success) as u16);
    let dest = state.alloc_reg_tgt(tgt_id);
    output.push(Instr::GetFieldStruct(operand_reg, 1, dest));
    v.truncate(v_base);
    state.free_reg(operand_reg, v);
    dest
}

/// What `value else fallback` reads as once the value's type is known: a
/// `match` used as a value on the `Option` or the `Result`, whose `Some` or
/// `Ok` arm gives what the value holds and whose other arm gives the fallback,
/// with the `Err`'s error bound under the binder of `else |e|`.
pub(crate) fn else_match(
    value: &Expr,
    binder: Option<&(SmolStr, Span)>,
    fallback: &Expr,
    span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
) -> Expr {
    let value_type = value.infer_type(v, ctx, state);
    let Some((_, failure_idx)) = type_system::propagation_sides(&value_type, state) else {
        compiler_errors::error_type_test(
            "else after a value that cannot fail",
            &format!(
                "else gives a fallback for an Option or a Result, and this value is {}",
                state.type_names().of(&value_type)
            ),
            None,
            "else_operand",
            span,
            ctx.file_idx,
            state.sources,
        );
    };
    let DataType::Enum(enum_id) = value_type else {
        unreachable!()
    };
    let variants = &state.enums[enum_id as usize].variants;
    let success = variants[1 - failure_idx as usize].name.clone();
    let failure = variants[failure_idx as usize].name.clone();
    let is_result = failure == "Err";
    if let (Some((_, binder_span)), false) = (binder, is_result) {
        compiler_errors::error_type_test(
            "None binds nothing",
            "A None carries no error for the else to bind",
            Some("Drop the |e|: value else { ... }"),
            "else_binder_on_option",
            *binder_span,
            ctx.file_idx,
            state.sources,
        );
    }
    let held = SmolStr::new_static("[else value]");
    let named = |name: SmolStr, payload: patterns::Payload| patterns::Pattern::Named {
        path: Box::from([name]),
        type_args: Box::from([]),
        payload,
        span,
    };
    let failure_payload = if is_result {
        patterns::Payload::Positional(Box::from([binder
            .map_or(patterns::Pattern::Wildcard(span), |(name, at)| {
                patterns::Pattern::Bind(name.clone(), *at)
            })]))
    } else {
        patterns::Payload::None
    };
    let fallback_body: Box<[Expr]> = match fallback {
        Expr::EvalBlock(code) => code.clone(),
        other => Box::from([other.clone()]),
    };
    Expr::Match(
        Box::new(value.clone()),
        Box::from([
            MatchArm {
                pattern: named(
                    success,
                    patterns::Payload::Positional(Box::from([patterns::Pattern::Bind(
                        held.clone(),
                        span,
                    )])),
                ),
                guard: None,
                body: Box::from([Expr::Var(held, span)]),
            },
            MatchArm {
                pattern: named(failure, failure_payload),
                guard: None,
                body: fallback_body,
            },
        ]),
        None,
        span,
        true,
    )
}

/// Whether a function returning `returns` can hand back the `None` or the
/// `Err` of an `operand`: both are instantiations of one declaration, and for
/// a `Result` the error sides line up.
fn propagation_fits(operand: &DataType, returns: &DataType, state: &State<'_>) -> bool {
    let (Some((template, operand_args)), Some((returns_template, returns_args))) = (
        state.generics.instantiation_of(operand),
        state.generics.instantiation_of(returns),
    ) else {
        return false;
    };
    template == returns_template
        && operand_args
            .iter()
            .zip(returns_args)
            .skip(1)
            .all(|(a, b)| param_type_matches(b, a, state.generics))
}

/// Checks the key of `m[k]` against the key type map `map_type` holds, when it
/// names one.
fn check_map_key(
    map_type: &DataType,
    key: &Expr,
    span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
) {
    let DataType::Map(entry) = map_type else {
        return;
    };
    let Some(expected) = &entry.0 else {
        return;
    };
    let found = key.infer_type(v, ctx, state);
    if !param_type_matches(expected, &found, state.generics) {
        error_invalid_index_type(
            &found,
            span,
            ctx.file_idx,
            state.sources,
            state.type_names(),
        );
    }
}

/// `m[k]`: the value stored under `k`, raising `unknown_map_key` when the map
/// holds no such key.
fn compile_map_indexing(
    map: &Expr,
    map_type: &DataType,
    key: &Expr,
    span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    check_map_key(map_type, key, span, v, ctx, state);
    let map_id = map
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();
    let key_id = key
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();
    state.free_reg(key_id, v);
    let dest_reg_id = state.alloc_reg();
    output.push(Instr::MapGet(map_id, key_id, dest_reg_id));
    state.add_to_src(ctx, output, span);
    dest_reg_id
}

fn compile_array_indexing(
    array: &Expr,
    index: &Expr,
    span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    let inferred = array.infer_type(v, ctx, state);
    if matches!(inferred, DataType::Map(_)) {
        return compile_map_indexing(array, &inferred, index, span, v, ctx, state, output);
    }
    if !inferred.is_indexable() {
        error_type_not_indexable(
            &inferred,
            span,
            false,
            ctx.file_idx,
            state.sources,
            state.type_names(),
        );
    }

    let id = array
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();

    let index_inferred = index.infer_type(v, ctx, state);
    if index_inferred != DataType::Int {
        error_invalid_index_type(
            &index_inferred,
            span,
            ctx.file_idx,
            state.sources,
            state.type_names(),
        );
    }
    let index_id = index
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();
    state.free_reg(index_id, v);
    let dest_reg_id = state.alloc_reg();

    let to_push = if inferred == DataType::String {
        Instr::GetIndexString(id, index_id, dest_reg_id)
    } else {
        Instr::GetIndexArray(id, index_id, dest_reg_id)
    };
    output.push(to_push);
    state.add_to_src(ctx, output, span);
    dest_reg_id
}

fn compile_array_slice(
    array: &Expr,
    idx_start: &Expr,
    idx_end: Option<&Expr>,
    span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    let inferred = array.infer_type(v, ctx, state);
    if !inferred.is_indexable() {
        error_type_not_indexable(
            &inferred,
            span,
            false,
            ctx.file_idx,
            state.sources,
            state.type_names(),
        );
    }
    let id = array
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();
    let idx_start_inferred = idx_start.infer_type(v, ctx, state);
    if idx_start_inferred != DataType::Int {
        error_invalid_index_type(
            &idx_start_inferred,
            span,
            ctx.file_idx,
            state.sources,
            state.type_names(),
        );
    }
    let idx_start_id = idx_start
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();
    let idx_end_id = if let Some(idx_end) = idx_end {
        let idx_end_inferred = idx_end.infer_type(v, ctx, state);
        if idx_end_inferred != DataType::Int {
            error_invalid_index_type(
                &idx_end_inferred,
                span,
                ctx.file_idx,
                state.sources,
                state.type_names(),
            );
        }
        idx_end
            .compile(v, ctx, state, output, None, false, true)
            .unwrap_id()
    } else {
        // `a[i..]` runs to the end, which is the length read when the slice
        // is taken.
        let len_id = state.alloc_reg();
        output.push(Instr::CallLibFunc(LibFunc::Len, id, len_id));
        len_id
    };
    output.push(Instr::StoreFuncArg(idx_end_id));
    state.free_reg(idx_start_id, v);
    state.free_reg(idx_end_id, v);
    let dest_reg_id = state.alloc_reg();
    let to_push = if inferred == DataType::String {
        Instr::GetSliceString(id, idx_start_id, dest_reg_id)
    } else {
        Instr::GetSliceArray(id, idx_start_id, dest_reg_id)
    };
    output.push(to_push);
    state.add_to_src(ctx, output, span);
    dest_reg_id
}

#[inline]
fn uniform_op2(
    instr: fn(u16, u16, u16) -> Instr,
    t_1: &'static DataType,
    instr2: fn(u16, u16, u16) -> Instr,
    t_2: &'static DataType,
    symbol: &'static str,
    l: &Expr,
    r: &Expr,
    span_l: Span,
    span_r: Span,
    tgt_id: Option<u16>,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    let (t_l, t_r) = (l.infer_type(v, ctx, state), r.infer_type(v, ctx, state));
    // One `int` and one `float` work in floats, which every caller passes
    // as `t_1`.
    let mixed = coerce::mixed_numbers(&t_l, &t_r);
    if !(mixed || (&t_l == t_1 && &t_r == t_1) || (&t_l == t_2 && &t_r == t_2)) {
        if let Some(id) = compile_operator_method(
            symbol,
            l,
            Some(r),
            &t_l,
            &t_r,
            span_l,
            span_r,
            tgt_id,
            v,
            ctx,
            state,
            output,
        ) {
            return id;
        }
        compiler_errors::error_op(
            &t_l,
            &t_r,
            symbol,
            span_l,
            span_r,
            ctx.file_idx,
            state.sources,
            state.type_names(),
        );
    }
    let (id_l, id_r) =
        coerce::compile_number_operands(l, r, &t_l, &t_r, span_l, span_r, v, ctx, state, output);
    state.free_reg(id_l, v);
    state.free_reg(id_r, v);
    let id = state.alloc_reg_tgt(tgt_id);
    output.push(if mixed || &t_l == t_1 {
        instr(id_l, id_r, id)
    } else {
        instr2(id_l, id_r, id)
    });
    id
}

/// Compiles one of `<`, `<=`, `>`, `>=`.
///
/// Both operands have to be the same type, and that type has to be one the
/// comparison orders: `int`, `float`, or `string`. Strings order by their
/// bytes, which is the order `sort` puts a list of strings in.
fn compile_cmp_op(
    float_instr: fn(u16, u16, u16) -> Instr,
    int_instr: fn(u16, u16, u16) -> Instr,
    str_instr: fn(u16, u16, u16) -> Instr,
    symbol: &'static str,
    l: &Expr,
    r: &Expr,
    span_l: Span,
    span_r: Span,
    tgt_id: Option<u16>,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    let (t_l, t_r) = (l.infer_type(v, ctx, state), r.infer_type(v, ctx, state));
    // One `int` and one `float` compare as floats.
    let mixed = coerce::mixed_numbers(&t_l, &t_r);
    if !mixed && (t_l != t_r || !matches!(t_l, DataType::Float | DataType::Int | DataType::String))
    {
        if let Some(id) = compile_operator_method(
            symbol,
            l,
            Some(r),
            &t_l,
            &t_r,
            span_l,
            span_r,
            tgt_id,
            v,
            ctx,
            state,
            output,
        ) {
            return id;
        }
        compiler_errors::error_op(
            &t_l,
            &t_r,
            symbol,
            span_l,
            span_r,
            ctx.file_idx,
            state.sources,
            state.type_names(),
        );
    }
    let (id_l, id_r) =
        coerce::compile_number_operands(l, r, &t_l, &t_r, span_l, span_r, v, ctx, state, output);
    state.free_reg(id_l, v);
    state.free_reg(id_r, v);
    let id = state.alloc_reg_tgt(tgt_id);
    output.push(if t_l == DataType::String {
        str_instr(id_l, id_r, id)
    } else if mixed || t_l == DataType::Float {
        float_instr(id_l, id_r, id)
    } else {
        int_instr(id_l, id_r, id)
    });
    id
}

fn compile_div_op(
    l: &Expr,
    r: &Expr,
    span_l: Span,
    span_r: Span,
    tgt_id: Option<u16>,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    // A float left operand next to an `int` zero divides as floats, which
    // gives an infinity the way `2.0 / 0.0` does. Every other left operand
    // makes this integer division, which does not divide by zero.
    if let Expr::Int(n) = r
        && *n == 0
        && let t_l = l.infer_type(v, ctx, state)
        && t_l != DataType::Float
        && !matches!(t_l, DataType::Struct(_) | DataType::Enum(_))
    {
        error_division_by_zero(false, span_l.extend(span_r), ctx.file_idx, state.sources);
    }
    let id = uniform_op2(
        Instr::DivFloat,
        &DataType::Float,
        Instr::DivInt,
        &DataType::Int,
        "/",
        l,
        r,
        span_l,
        span_r,
        tgt_id,
        v,
        ctx,
        state,
        output,
    );
    if matches!(output.last(), Some(Instr::DivInt(..))) {
        state.add_to_src(ctx, output, span_l.extend(span_r));
    }
    id
}

fn compile_add_op(
    l: &Expr,
    r: &Expr,
    span_l: Span,
    span_r: Span,
    tgt_id: Option<u16>,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    let t_l = l.infer_type(v, ctx, state);
    let t_r = r.infer_type(v, ctx, state);
    // One `int` and one `float` add as floats.
    let mixed = coerce::mixed_numbers(&t_l, &t_r);
    if !mixed
        && (t_l != t_r
            || !matches!(
                t_l,
                DataType::String | DataType::Array(_) | DataType::Float | DataType::Int
            ))
    {
        if let Some(id) = compile_operator_method(
            "+",
            l,
            Some(r),
            &t_l,
            &t_r,
            span_l,
            span_r,
            tgt_id,
            v,
            ctx,
            state,
            output,
        ) {
            return id;
        }
        compiler_errors::error_op(
            &t_l,
            &t_r,
            "+",
            span_l,
            span_r,
            ctx.file_idx,
            state.sources,
            state.type_names(),
        );
    }
    // var+1 or 1+var use the dedicated IncInt/IncIntTo instructions
    if t_l == DataType::Int
        && let Some(Expr::Var(src_name, _)) = {
            if matches!(r, Expr::Int(1)) {
                Some(l)
            } else if matches!(l, Expr::Int(1)) {
                Some(r)
            } else {
                None
            }
        }
        && let Some(src_var) = v.iter().rfind(|x| x.name == *src_name)
        && !src_var.cell
    {
        let src_id = src_var.register_id;
        let id = tgt_id.unwrap_or_else(|| state.alloc_reg());
        output.push(if src_id == id {
            Instr::IncInt(id)
        } else {
            Instr::IncIntTo(src_id, id)
        });
        return id;
    }
    let (id_l, id_r) =
        coerce::compile_number_operands(l, r, &t_l, &t_r, span_l, span_r, v, ctx, state, output);
    state.free_reg(id_l, v);
    state.free_reg(id_r, v);
    let id = state.alloc_reg_tgt(tgt_id);
    if matches!(t_l, DataType::Array(_)) {
        output.push(Instr::AddArray(id_l, id_r, id));
    } else if t_l == DataType::String {
        output.push(Instr::AddStr(id_l, id_r, id));
    } else if mixed || t_l == DataType::Float {
        output.push(Instr::AddFloat(id_l, id_r, id));
    } else {
        output.push(Instr::AddInt(id_l, id_r, id));
    }
    id
}

fn compile_sub_op(
    l: &Expr,
    r: &Expr,
    span_l: Span,
    span_r: Span,
    tgt_id: Option<u16>,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    let t_l = l.infer_type(v, ctx, state);
    let t_r = r.infer_type(v, ctx, state);
    // One `int` and one `float` subtract as floats.
    let mixed = coerce::mixed_numbers(&t_l, &t_r);
    if !(mixed
        || (t_l == DataType::Float && t_r == DataType::Float)
        || (t_l == DataType::Int && t_r == DataType::Int))
    {
        if let Some(id) = compile_operator_method(
            "-",
            l,
            Some(r),
            &t_l,
            &t_r,
            span_l,
            span_r,
            tgt_id,
            v,
            ctx,
            state,
            output,
        ) {
            return id;
        }
        compiler_errors::error_op(
            &t_l,
            &t_r,
            "-",
            span_l,
            span_r,
            ctx.file_idx,
            state.sources,
            state.type_names(),
        );
    }
    // var-1 uses the dedicated DecInt/DecIntTo instructions
    if t_l == DataType::Int
        && matches!(r, Expr::Int(1))
        && let Expr::Var(src_name, _) = l
        && let Some(src_var) = v.iter().rfind(|x| x.name == *src_name)
        && !src_var.cell
    {
        let src_id = src_var.register_id;
        let id = tgt_id.unwrap_or_else(|| state.alloc_reg());
        output.push(if src_id == id {
            Instr::DecInt(id)
        } else {
            Instr::DecIntTo(src_id, id)
        });
        return id;
    }
    let (id_l, id_r) =
        coerce::compile_number_operands(l, r, &t_l, &t_r, span_l, span_r, v, ctx, state, output);
    state.free_reg(id_l, v);
    state.free_reg(id_r, v);
    let id = state.alloc_reg_tgt(tgt_id);
    output.push(if mixed || t_l == DataType::Float {
        Instr::SubFloat(id_l, id_r, id)
    } else {
        Instr::SubInt(id_l, id_r, id)
    });
    id
}

fn compile_mod_op(
    l: &Expr,
    r: &Expr,
    span_l: Span,
    span_r: Span,
    tgt_id: Option<u16>,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    // As in `compile_div_op`: a float left operand makes this a float
    // remainder rather than an integer one by zero.
    if let Expr::Int(n) = r
        && *n == 0
        && let t_l = l.infer_type(v, ctx, state)
        && t_l != DataType::Float
        && !matches!(t_l, DataType::Struct(_) | DataType::Enum(_))
    {
        error_division_by_zero(true, span_l.extend(span_r), ctx.file_idx, state.sources);
    }
    let id = uniform_op2(
        Instr::ModFloat,
        &DataType::Float,
        Instr::ModInt,
        &DataType::Int,
        "%",
        l,
        r,
        span_l,
        span_r,
        tgt_id,
        v,
        ctx,
        state,
        output,
    );
    if matches!(output.last(), Some(Instr::ModInt(..))) {
        state.add_to_src(ctx, output, span_l.extend(span_r));
    }
    id
}

/// Compiles `&&` or `||` where a value is wanted rather than a branch.
///
/// The left operand is evaluated into the result register and, when it already
/// settles the answer, the jump skips the right operand entirely, so an
/// expression short-circuits wherever it appears and not only as the condition
/// of an `if` or a `while`.
///
/// The right operand is evaluated into its own register and moved, which keeps
/// the last instruction a `Mov`. An enclosing condition fuses the instruction it
/// finds at the end of a compiled condition into a jump, and fusing the right
/// operand's comparison would strand the short-circuit jump past it.
fn compile_short_circuit_value(
    l: &Expr,
    r: &Expr,
    span_l: Span,
    span_r: Span,
    symbol: &'static str,
    tgt_id: Option<u16>,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
    keep_facts: bool,
) -> u16 {
    let and = symbol == "&&";
    let v_len = v.len();
    let t_l = l.infer_type(v, ctx, state);
    // An operand the chain loop compiled ahead holds no `is`; see
    // `Expr::compile_chain`.
    if and && state.chain_value(l).is_none() {
        type_test::declare_condition_facts(l, v, ctx, state);
    }
    let t_r = r.infer_type(v, ctx, state);
    v.truncate(v_len);
    if t_l != DataType::Bool || t_r != DataType::Bool {
        cold_path();
        compiler_errors::error_op(
            &t_l,
            &t_r,
            symbol,
            span_l,
            span_r,
            ctx.file_idx,
            state.sources,
            state.type_names(),
        );
    }

    let id = state.alloc_reg_tgt(tgt_id);
    // The right of an `&&` runs only where the left held, so what an `is` on
    // the left proved is in scope for it, and its payload is read once the
    // jump has let it through.
    let (left_id, facts) = match l {
        Expr::Is(operand, target, operand_span, target_span) if and => {
            let outer = std::mem::replace(
                &mut state.captured_binders,
                type_test::captured_binders(l, std::slice::from_ref(r)),
            );
            let compiled = type_test::compile_is(
                operand,
                target,
                *operand_span,
                *target_span,
                Some(id),
                true,
                v,
                ctx,
                state,
                output,
            );
            state.captured_binders = outer;
            (compiled.0, Some(compiled.1))
        }
        // A chain of `&&` keeps what its operands proved for the operand
        // after it. One the chain loop compiled already is read from its
        // register.
        Expr::BoolAnd(ll, lr, span_ll, span_lr) if and && state.chain_value(l).is_none() => (
            compile_short_circuit_value(
                ll,
                lr,
                *span_ll,
                *span_lr,
                "&&",
                Some(id),
                v,
                ctx,
                state,
                output,
                true,
            ),
            None,
        ),
        _ => (
            l.compile(v, ctx, state, output, Some(id), false, true)
                .unwrap_id(),
            None,
        ),
    };
    if left_id != id {
        output.push(Instr::Mov(left_id, id));
    }

    let skip_idx = output.len();
    // `&&` is settled by a false left operand, `||` by a true one. Either way
    // the left operand's value is already in the result register.
    output.push(if and {
        Instr::IsFalseJmp(id, 0)
    } else {
        Instr::IsTrueJmp(id, 0)
    });
    if let Some(facts) = facts {
        facts.apply(v, state, output);
    }

    let right_id = r
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();
    if !keep_facts {
        v.truncate(v_len);
    }
    state.free_reg(right_id, v);
    output.push(Instr::Mov(right_id, id));
    let skip_size = (output.len() - skip_idx) as u16;
    set_jmp_size(&mut output[skip_idx], skip_size);
    id
}

/// Whether the two sides of an equality compare by contents.
///
/// A list, a map, a struct and an enum are handles into a pool, so comparing
/// the registers answers whether the two sides are the same object rather than
/// whether they hold the same thing. `ObjEq` walks the contents instead.
const fn compares_by_contents(l_type: &DataType, r_type: &DataType) -> bool {
    const fn is_object(t: &DataType) -> bool {
        matches!(
            t,
            DataType::Array(_) | DataType::Map(_) | DataType::Struct(_) | DataType::Enum(_)
        )
    }
    is_object(l_type) && is_object(r_type)
}

fn compile_eq_op(
    l: &Expr,
    r: &Expr,
    span_l: Span,
    span_r: Span,
    tgt_id: Option<u16>,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    let l_type = l.infer_type(v, ctx, state);
    let r_type = r.infer_type(v, ctx, state);
    // A type that defines `==` answers for its own values; without one, two
    // structs still compare field by field, which is what they always did.
    if let Some(id) = compile_operator_method(
        "==",
        l,
        Some(r),
        &l_type,
        &r_type,
        span_l,
        span_r,
        tgt_id,
        v,
        ctx,
        state,
        output,
    ) {
        return id;
    }
    let by_contents = compares_by_contents(&l_type, &r_type);
    let is_string = l_type == DataType::String || r_type == DataType::String;
    // One `int` and one `float` compare as floats, so `1 == 1.0` holds.
    let (id_l, id_r) = coerce::compile_number_operands(
        l, r, &l_type, &r_type, span_l, span_r, v, ctx, state, output,
    );
    state.free_reg(id_l, v);
    state.free_reg(id_r, v);
    let id = state.alloc_reg_tgt(tgt_id);
    output.push(if by_contents {
        Instr::ObjEq(id_l, id_r, id)
    } else if is_string {
        Instr::StrEq(id_l, id_r, id)
    } else {
        Instr::Eq(id_l, id_r, id)
    });
    id
}

fn compile_neq_op(
    l: &Expr,
    r: &Expr,
    span_l: Span,
    span_r: Span,
    tgt_id: Option<u16>,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    let l_type = l.infer_type(v, ctx, state);
    let r_type = r.infer_type(v, ctx, state);
    // `!=` has no method of its own: it is the type's `==` with the answer
    // flipped.
    if let Some(id) = compile_operator_method(
        "!=",
        l,
        Some(r),
        &l_type,
        &r_type,
        span_l,
        span_r,
        tgt_id,
        v,
        ctx,
        state,
        output,
    ) {
        return id;
    }
    let by_contents = compares_by_contents(&l_type, &r_type);
    let is_string = l_type == DataType::String || r_type == DataType::String;
    // One `int` and one `float` compare as floats, so `1 == 1.0` holds.
    let (id_l, id_r) = coerce::compile_number_operands(
        l, r, &l_type, &r_type, span_l, span_r, v, ctx, state, output,
    );
    state.free_reg(id_l, v);
    state.free_reg(id_r, v);
    let id = state.alloc_reg_tgt(tgt_id);
    if by_contents {
        output.push(Instr::ObjNotEq(id_l, id_r, id));
    } else if is_string {
        output.push(Instr::StrNotEq(id_l, id_r, id));
    } else {
        output.push(Instr::NotEq(id_l, id_r, id));
    }
    id
}

fn compile_neg_op(
    l: &Expr,
    span_l: Span,
    span_r: Span,
    tgt_id: Option<u16>,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    let operand_type = l.infer_type(v, ctx, state);
    if let Some(id) = compile_operator_method(
        UNARY_MINUS_METHOD,
        l,
        None,
        &operand_type,
        &operand_type,
        span_l,
        span_r,
        tgt_id,
        v,
        ctx,
        state,
        output,
    ) {
        return id;
    }
    let id_l = l
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();
    state.free_reg(id_l, v);
    let id = state.alloc_reg_tgt(tgt_id);
    if operand_type == DataType::Float {
        output.push(Instr::NegFloat(id_l, id));
    } else if operand_type == DataType::Int {
        output.push(Instr::NegInt(id_l, id));
    } else {
        compiler_errors::error_op(
            &DataType::Null,
            &operand_type,
            "-",
            span_l,
            span_r,
            ctx.file_idx,
            state.sources,
            state.type_names(),
        );
    }
    id
}

/// Compiles an operator whose operands are both `int` and nothing else: the
/// bitwise operators and the shifts.
///
/// [`uniform_op2`] covers the operators that take a pair of `int` or a pair of
/// `float`; this one has a single accepted pair, so a `float` operand reaches
/// the same report a `string` one does.
#[allow(clippy::too_many_arguments)]
fn int_op2(
    instr: fn(u16, u16, u16) -> Instr,
    symbol: &'static str,
    l: &Expr,
    r: &Expr,
    span_l: Span,
    span_r: Span,
    tgt_id: Option<u16>,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    let (t_l, t_r) = (l.infer_type(v, ctx, state), r.infer_type(v, ctx, state));
    if t_l != DataType::Int || t_r != DataType::Int {
        if let Some(id) = compile_operator_method(
            symbol,
            l,
            Some(r),
            &t_l,
            &t_r,
            span_l,
            span_r,
            tgt_id,
            v,
            ctx,
            state,
            output,
        ) {
            return id;
        }
        compiler_errors::error_op(
            &t_l,
            &t_r,
            symbol,
            span_l,
            span_r,
            ctx.file_idx,
            state.sources,
            state.type_names(),
        );
    }
    let id_l = l
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();
    let id_r = r
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();
    state.free_reg(id_l, v);
    state.free_reg(id_r, v);
    let id = state.alloc_reg_tgt(tgt_id);
    output.push(instr(id_l, id_r, id));
    id
}

/// Compiles `<<` or `>>`, refusing a count written as a literal that `int` has
/// no room for. A count only known while the program runs is checked by the
/// instruction instead, which raises `shift_count_out_of_range`.
#[allow(clippy::too_many_arguments)]
fn compile_shift_op(
    instr: fn(u16, u16, u16) -> Instr,
    symbol: &'static str,
    l: &Expr,
    r: &Expr,
    span_l: Span,
    span_r: Span,
    tgt_id: Option<u16>,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    if let Expr::Int(count) = r
        && !shift_count_in_range(*count)
        && !matches!(
            l.infer_type(v, ctx, state),
            DataType::Struct(_) | DataType::Enum(_)
        )
    {
        error_shift_count_out_of_range(*count, span_l.extend(span_r), ctx.file_idx, state.sources);
    }
    int_op2(
        instr, symbol, l, r, span_l, span_r, tgt_id, v, ctx, state, output,
    )
}

/// Compiles `~`, which flips the bits of an `int`.
fn compile_bit_not_op(
    l: &Expr,
    span_l: Span,
    span_r: Span,
    tgt_id: Option<u16>,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    let operand_type = l.infer_type(v, ctx, state);
    if let Some(id) = compile_operator_method(
        "~",
        l,
        None,
        &operand_type,
        &operand_type,
        span_l,
        span_r,
        tgt_id,
        v,
        ctx,
        state,
        output,
    ) {
        return id;
    }
    let id_l = l
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();
    state.free_reg(id_l, v);
    let id = state.alloc_reg_tgt(tgt_id);
    if operand_type != DataType::Int {
        compiler_errors::error_op(
            &DataType::Null,
            &operand_type,
            "~",
            span_l,
            span_r,
            ctx.file_idx,
            state.sources,
            state.type_names(),
        );
    }
    output.push(Instr::BitNotInt(id_l, id));
    id
}

fn compile_bool_neg_op(
    l: &Expr,
    span_l: Span,
    span_r: Span,
    tgt_id: Option<u16>,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    let operand_type = l.infer_type(v, ctx, state);
    let id_l = l
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();
    state.free_reg(id_l, v);
    let id = state.alloc_reg_tgt(tgt_id);
    if operand_type != DataType::Bool {
        compiler_errors::error_op(
            &DataType::Null,
            &operand_type,
            "!",
            span_l,
            span_r,
            ctx.file_idx,
            state.sources,
            state.type_names(),
        );
    }
    output.push(Instr::NegBool(id_l, id));
    id
}

/// Compiles one branch of a construct used as a value, an `if` or a `match`,
/// into `tgt_id`: its statements, then its last expression as the value.
///
/// `as_fn_value` says the construct's branches give different functions, so
/// the value is a function value that a call dispatches on rather than one
/// function the compiler names; see [`merge_fn_types`].
fn compile_inline_condition_branch(
    branch: &[Expr],
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
    tgt_id: u16,
    as_fn_value: bool,
) {
    let regs_before = state.registers.len() as u16;
    let output_len = output.len();
    // The statements and the value share one scope, so a name a statement
    // declares is in scope for the value: a `match` arm with a tuple pattern
    // declares what the pattern binds ahead of the arm's value. Everything
    // compiles onto the end of `output` itself, whose start `ctx` already
    // places.
    let v_len = v.len();
    let symbols_len = state.scope(ctx.file_idx).symbols.len();
    let (last, statements) = branch.split_last().unwrap();
    // A branch that ends in `return`, `throw`, `break` or `continue` gives no
    // value: control leaves before it would.
    let statements = if last.diverges() { branch } else { statements };
    for (idx, statement) in statements.iter().enumerate() {
        if let Some(id) = statement.compile_with_code_context(
            v,
            ctx,
            state,
            output,
            None,
            false,
            &branch[idx + 1..],
            statement.is_value_only(),
        ) {
            state.free_reg(id, v);
        }
    }
    let val_id = if statements.len() == branch.len() {
        tgt_id
    } else if as_fn_value {
        compile_fn_value(last, v, ctx, state, output, Some(tgt_id))
    } else {
        last.compile(v, ctx, state, output, Some(tgt_id), false, true)
            .unwrap_id()
    };
    v.truncate(v_len);
    state.scope_mut(ctx.file_idx).symbols.truncate(symbols_len);
    state.free_scope_registers(regs_before, &output[output_len..], v);
    if val_id != tgt_id {
        output.push(Instr::Mov(val_id, tgt_id));
    }
}

fn compile_inline_condition(
    main_condition: &Expr,
    code: &[Expr],
    condition_span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
    tgt_id: Option<u16>,
    as_fn_value: bool,
) -> u16 {
    let return_id = state.alloc_reg_tgt(tgt_id);

    // get first code limit (after which there are only else(if) blocks)
    let main_code_limit = code
        .iter()
        .position(|x| matches!(x, Expr::ElseIfBlock(_, _, _) | Expr::ElseBlock(_)))
        .unwrap_or(code.len());

    let condition_blocks_count = code.len() - main_code_limit;
    // One entry per branch with a condition: the jumps it takes when false.
    let mut false_jumps: Vec<Vec<usize>> = Vec::with_capacity(condition_blocks_count + 1);
    let mut jmp_markers: Vec<usize> = Vec::with_capacity(condition_blocks_count);
    let mut condition_markers: Vec<usize> = Vec::with_capacity(condition_blocks_count);

    // parse the main condition; the branch sees what it proved
    let v_len = v.len();
    false_jumps.push(compile_guard(
        main_condition,
        condition_span,
        &code[..main_code_limit],
        v,
        ctx,
        state,
        output,
    ));

    compile_inline_condition_branch(
        &code[..main_code_limit],
        v,
        ctx,
        state,
        output,
        return_id,
        as_fn_value,
    );
    v.truncate(v_len);
    if main_code_limit != code.len() {
        output.push(Instr::Jmp(0));
        jmp_markers.push(output.len() - 1);
    }

    // The parser refuses an inline condition without an `else`, and every one
    // the compiler builds itself ends in one, so the last branch is the `else`.
    for elem in &code[main_code_limit..] {
        if let Expr::ElseIfBlock(condition, code, condition_span) = elem {
            condition_markers.push(output.len());
            false_jumps.push(compile_guard(
                condition,
                *condition_span,
                code,
                v,
                ctx,
                state,
                output,
            ));
            compile_inline_condition_branch(code, v, ctx, state, output, return_id, as_fn_value);
            v.truncate(v_len);
            output.push(Instr::Jmp(0));
            jmp_markers.push(output.len() - 1);
        } else if let Expr::ElseBlock(code) = elem {
            condition_markers.push(output.len());
            compile_inline_condition_branch(code, v, ctx, state, output, return_id, as_fn_value);
        }
    }

    for y in jmp_markers {
        let diff = output.len() - y;
        output[y] = Instr::Jmp(diff as u16);
    }
    // A false condition goes on to the next branch, which is always there:
    // the `else` closes the chain.
    for (i, jumps) in false_jumps.iter().enumerate() {
        let target = condition_markers[i];
        for &y in jumps {
            set_jmp_size(&mut output[y], (target - y) as u16);
        }
    }
    return_id
}

fn compile_array_index_assignment(
    array: &Expr,
    index: &Expr,
    value: &Expr,
    index_span: Span,
    elem_span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) {
    let array_type = array.infer_type(v, ctx, state);
    if matches!(array_type, DataType::Map(_)) {
        compile_map_entry_assignment(
            array,
            &array_type,
            index,
            value,
            index_span,
            elem_span,
            v,
            ctx,
            state,
            output,
        );
        return;
    }
    if !array_type.is_indexable() {
        error_type_not_indexable(
            &array_type,
            index_span,
            false,
            ctx.file_idx,
            state.sources,
            state.type_names(),
        );
    }
    // Get the id of the source array/string (may be a nested GetIndex)
    let id = array
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();

    let final_id = index
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();

    let elem_type = value.infer_type(v, ctx, state);
    // A number of the other type converts to the element type.
    let held = match &array_type {
        DataType::Array(Some(held)) => Some((**held).clone()),
        _ => None,
    };
    let converts = held
        .as_ref()
        .is_some_and(|held| coerce::literal_fits(held, value, v, ctx, state));
    let elem_id = match &held {
        Some(held) if converts => {
            compile_element(value, false, Some((held, elem_span)), v, ctx, state, output)
        }
        _ => value
            .compile(v, ctx, state, output, None, false, true)
            .unwrap_id(),
    };
    state.free_reg(elem_id, v);
    // An element takes the same rule a map entry and a `push` argument do: an
    // `any` slot, such as the elements of an `as_list` list, holds any value.
    if !converts
        && matches!(&array_type, DataType::Array(Some(held))
            if !param_type_matches(held, &elem_type, state.generics))
        || (array_type == DataType::String && elem_type != DataType::String)
    {
        error_cannot_push_type_to_array(
            &array_type,
            &elem_type,
            index_span,
            elem_span,
            ctx.file_idx,
            state.sources,
            state.type_names(),
        );
    }

    let to_push = if array_type == DataType::String {
        Instr::SetElementString(id, elem_id, final_id)
    } else {
        Instr::SetElementObj(id, elem_id, final_id)
    };
    output.push(to_push);
    state.add_to_src(ctx, output, index_span);
    state.free_reg(id, v);
}

/// `m[k] = v`: stores `v` under `k`, adding the entry or replacing the value
/// already there. An empty map literal takes its key and value types from the
/// first entry written, the way an empty list takes its element type from the
/// first `push`.
fn compile_map_entry_assignment(
    map: &Expr,
    map_type: &DataType,
    key: &Expr,
    value: &Expr,
    key_span: Span,
    value_span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) {
    check_map_key(map_type, key, key_span, v, ctx, state);
    let value_type = value.infer_type(v, ctx, state);
    // A number of the other type converts to the value type.
    let converted = match map_type {
        DataType::Map(entry) => entry.1.clone().filter(|expected| {
            !param_type_matches(expected, &value_type, state.generics)
                && coerce::literal_fits(expected, value, v, ctx, state)
        }),
        _ => None,
    };
    if converted.is_none()
        && let DataType::Map(entry) = map_type
        && let Some(expected) = &entry.1
        && !param_type_matches(expected, &value_type, state.generics)
    {
        error_invalid_type(
            expected,
            &value_type,
            value_span,
            None,
            Some(format_args!(
                "The map holds {} values",
                state.type_names().of(expected)
            )),
            ctx.file_idx,
            state.sources,
            state.type_names(),
        );
    }
    if matches!(map_type, DataType::Map(m) if m.0.is_none() && m.1.is_none()) {
        let key_type = key.infer_type(v, ctx, state);
        pin_inserted_entry(map, &key_type, &value_type, v);
    }
    let map_id = map
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();
    let key_id = key
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();
    let value_id = compile_element(
        value,
        false,
        converted.as_ref().map(|expected| (expected, value_span)),
        v,
        ctx,
        state,
        output,
    );
    state.free_reg(key_id, v);
    state.free_reg(value_id, v);
    output.push(Instr::MapInsertReg(map_id, key_id, value_id));
    state.free_reg(map_id, v);
}

fn compile_struct_field_assignment(
    struct_expr: &Expr,
    field: &SmolStr,
    new_val: &Expr,
    struct_span: Span,
    field_span: Span,
    value_span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) {
    let t = struct_expr.infer_type(v, ctx, state);
    let new_val_type = new_val.infer_type(v, ctx, state);
    let DataType::Struct(struct_id) = t else {
        error_invalid_type(
            &DataType::Struct(0),
            &t,
            struct_span,
            None,
            None,
            ctx.file_idx,
            state.sources,
            state.type_names(),
        );
    };
    let field_struct = &state.structs[struct_id as usize];
    if field_struct.is_tuple() {
        compiler_errors::error_tuple_element_assign(
            ctx.file_idx,
            struct_span.extend(field_span),
            &field_struct.name,
            state.sources,
        );
    }
    let Some(field_index) = field_struct
        .fields
        .iter()
        .position(|(expected_field_name, _, _)| expected_field_name == field)
    else {
        compiler_errors::error_struct_unknown_field(
            ctx.file_idx,
            field_span,
            field,
            &field_struct.name,
            &field_struct.fields,
            state.sources,
        );
    };
    let struct_name = field_struct.name.clone();
    // The value is checked against the field the way a struct literal checks
    // it, so a field that holds a function takes what the literal would.
    let as_fn_value = compile_struct_field_type(
        &struct_name,
        struct_id as usize,
        field_index,
        new_val,
        value_span,
        v,
        ctx,
        state,
        output,
    );
    let field_index = field_index as u16;
    let id = struct_expr
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();
    // `s.f += x` on a float field reads, adds and writes the field in one
    // instruction. The field is read after `x` is worked out rather than
    // before, which only a call inside `x` could tell apart, so `x` may hold
    // none.
    if let Expr::Add(read, added, _, _) = new_val
        && let (Expr::GetStructField(read_struct, read_field, _, _), Expr::Var(name, _)) =
            (read.as_ref(), struct_expr)
        && read_field == field
        && matches!(read_struct.as_ref(), Expr::Var(read_name, _) if read_name == name)
        && state.structs[struct_id as usize].fields[field_index as usize].1 == DataType::Float
        && new_val_type == DataType::Float
        && calls_nothing(added, v, ctx, state)
    {
        // `s.f += 1` on a float field adds the int as a float.
        let added_id = coerce::compile_converted(
            added,
            &DataType::Float,
            value_span,
            None,
            v,
            ctx,
            state,
            output,
        )
        .unwrap_or_else(|| {
            added
                .compile(v, ctx, state, output, None, false, true)
                .unwrap_id()
        });
        state.free_reg(added_id, v);
        output.push(Instr::AddFieldFloat(id, added_id, field_index));
        return;
    }
    let declared = state.structs[struct_id as usize].fields[field_index as usize]
        .1
        .clone();
    let new_elem_reg_id = compile_element(
        new_val,
        as_fn_value,
        Some((&declared, value_span)),
        v,
        ctx,
        state,
        output,
    );
    output.push(Instr::SetFieldStruct(id, new_elem_reg_id, field_index));
}

/// Whether `expr` is arithmetic on numbers, names, literals and field reads
/// alone, so working it out runs no candela code and writes nothing.
fn calls_nothing(expr: &Expr, v: &mut Vec<Variable>, ctx: Ctx, state: &mut State<'_>) -> bool {
    match expr {
        Expr::Var(..) | Expr::Float(_) | Expr::Int(_) => true,
        Expr::GetStructField(inner, _, _, _) => calls_nothing(inner, v, ctx, state),
        Expr::Add(..) | Expr::Sub(..) | Expr::Mul(..) | Expr::Div(..) => {
            // An operator on anything but numbers can be a method written in
            // candela. The chain's left side is walked with a loop, since it
            // nests as deep as it is long; an operator on numbers answers a
            // number, so only the operands need a look.
            let mut operands = Vec::new();
            let mut e = expr;
            while let Expr::Add(l, r, _, _)
            | Expr::Sub(l, r, _, _)
            | Expr::Mul(l, r, _, _)
            | Expr::Div(l, r, _, _) = e
            {
                operands.push(&**r);
                e = l;
            }
            operands.push(e);
            operands.into_iter().rev().all(|side| {
                matches!(
                    side.infer_type(v, ctx, state),
                    DataType::Float | DataType::Int
                ) && calls_nothing(side, v, ctx, state)
            })
        }
        _ => false,
    }
}

/// Compiles the condition of an `if`, an `else if` or a `while`, leaving what
/// it proved in scope for `body`, the code it guards: the variables an `is`
/// narrowed and the names a variant test bound. Answers the jumps taken when
/// the condition is false, for the caller to aim past the body; the caller
/// also takes the condition's names out of scope once the body is compiled.
#[allow(clippy::too_many_arguments)]
fn compile_guard(
    condition: &Expr,
    condition_span: Span,
    body: &[Expr],
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> Vec<usize> {
    let captured = type_test::captured_binders(condition, body);
    let outer = std::mem::replace(&mut state.captured_binders, captured);
    let (true_jump_idxs, false_jump_idxs) =
        compile_short_circuit_condition(condition, condition_span, v, ctx, state, output, false);
    state.captured_binders = outer;
    let body_start = output.len();
    for j in true_jump_idxs {
        set_jmp_size(&mut output[j], (body_start - j) as u16);
    }
    false_jump_idxs
}

fn compile_condition(
    main_condition: &Expr,
    code: &[Expr],
    condition_span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) {
    // get first code limit (after which there are only else(if) blocks)
    let main_code_limit = code
        .iter()
        .position(|x| matches!(x, Expr::ElseIfBlock(_, _, _) | Expr::ElseBlock(_)))
        .unwrap_or(code.len());

    let condition_blocks_count = code.len() - main_code_limit;
    // Each entry is the list of false-jump instruction indices for one condition block.
    let mut conditional_false_jmp_idxs: Vec<Vec<usize>> =
        Vec::with_capacity(condition_blocks_count + 1);
    let mut jmp_instr_idx: Vec<usize> = Vec::with_capacity(condition_blocks_count);
    let mut condition_markers: Vec<usize> = Vec::with_capacity(condition_blocks_count);

    // Compile the main condition, then the body with what the condition
    // proved in scope.
    let v_len = v.len();
    let false_jump_idxs = compile_guard(
        main_condition,
        condition_span,
        &code[0..main_code_limit],
        v,
        ctx,
        state,
        output,
    );
    conditional_false_jmp_idxs.push(false_jump_idxs);

    // parse the main code block
    let cond_code = compile_expr(
        &code[0..main_code_limit],
        v,
        ctx.advance_offset(output.len()),
        state,
    );
    output.extend(cond_code);
    v.truncate(v_len);
    if main_code_limit != code.len() {
        output.push(Instr::Jmp(0));
        jmp_instr_idx.push(output.len() - 1);
    }

    for elem in &code[main_code_limit..] {
        if let Expr::ElseIfBlock(condition, code, condition_span) = elem {
            condition_markers.push(output.len());
            let false_jump_idxs =
                compile_guard(condition, *condition_span, code, v, ctx, state, output);
            conditional_false_jmp_idxs.push(false_jump_idxs);
            let cond_code = compile_expr(code, v, ctx.advance_offset(output.len()), state);
            output.extend(cond_code);
            v.truncate(v_len);
            output.push(Instr::Jmp(0));
            jmp_instr_idx.push(output.len() - 1);
        } else if let Expr::ElseBlock(code) = elem {
            condition_markers.push(output.len());
            let cond_code = compile_expr(code, v, ctx.advance_offset(output.len()), state);
            output.extend(cond_code);
        }
    }

    for y in jmp_instr_idx {
        let diff = output.len() - y;
        output[y] = Instr::Jmp(diff as u16);
    }
    // Fix all false-jump instructions for each condition block
    for (cm_idx, false_idxs) in conditional_false_jmp_idxs.iter().enumerate() {
        let target = if cm_idx < condition_markers.len() {
            condition_markers[cm_idx]
        } else {
            output.len()
        };
        for &y in false_idxs {
            set_jmp_size(&mut output[y], (target - y) as u16);
        }
    }
}

fn compile_while_loop(
    condition: &Expr,
    code: &[Expr],
    condition_span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) {
    let output_len_before = output.len();

    let v_len = v.len();
    let false_jump_idxs = compile_guard(condition, condition_span, code, v, ctx, state, output);

    // parse the code block, clone the vars to avoid overriding anything
    let loop_id = ctx.block_id + 1;

    let mut cond_code = compile_expr(code, v, ctx.loop_body().advance_offset(output.len()), state);
    v.truncate(v_len);

    let exit = output.len() + cond_code.len() + 1;
    for j in false_jump_idxs {
        set_jmp_size(&mut output[j], (exit - j) as u16);
    }

    let cond_len = (output.len() - output_len_before) as u16;
    let body_len = cond_code.len() as u16;
    // A loop past the instruction limit wraps here and is reported by the
    // check that follows its statement; it never runs.
    let len = cond_len.wrapping_add(body_len); // full span used by JmpBack
    // Break/Continue offsets are relative to cond_code, so pass body_len+1 (body remaining + JmpBack)
    parse_loop_flow_control(
        &mut cond_code,
        loop_id,
        body_len.wrapping_add(1),
        false,
        false,
    );
    output.extend(cond_code);
    output.push(Instr::JmpBack(len));
}

fn compile_for_loop(
    var_name: &SmolStr,
    array: &Expr,
    code: &[Expr],
    span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) {
    if state.optimize && compile_slice_for_loop(var_name, array, code, span, v, ctx, state, output)
    {
        return;
    }

    // parse the array, get its id (the target array is the first Expr in array_code)
    let array_type = array.infer_type(v, ctx, state);
    if is_range(&array_type, state) {
        range_loop(var_name, array, code, span).compile(v, ctx, state, output, None, false, false);
        return;
    }
    if matches!(array_type, DataType::Map(_)) && var_name != "_" {
        map_loop(var_name, array, code, span, ctx, state)
            .compile(v, ctx, state, output, None, false, false);
        return;
    }
    let mut array = array
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();

    // `for _ in m` runs once per entry and binds nothing: walk the keys with
    // the ordinary array machinery.
    if matches!(array_type, DataType::Map(_)) {
        let keys_reg = state.alloc_reg();
        output.push(Instr::CallLibFunc(LibFunc::Keys, array, keys_reg));
        array = keys_reg;
    }

    let array_len_id = state.alloc_reg();

    output.push(Instr::CallLibFunc(LibFunc::Len, array, array_len_id));

    // set up the id of the index variable (0..len)
    let index_id = if ctx.single_run {
        state.push_reg(0.into());
        (state.registers.len() - 1) as u16
    } else {
        let id = state.alloc_reg();
        output.push(Instr::SetInt(id, 0));
        id
    };
    compile_walk(
        var_name,
        &array_type,
        array,
        index_id,
        array_len_id,
        code,
        span,
        v,
        ctx,
        state,
        output,
    );
}

/// Whether `t` is the prelude's `Range`, the type of `a..b`.
pub(crate) fn is_range(t: &DataType, state: &State<'_>) -> bool {
    matches!(t, DataType::Struct(id) if state.generics.prelude_struct("Range") == Some(*id))
}

/// The loop `for var in range` runs over a `Range` value: the numbers it
/// holds, read out of its fields once, counting by its step either way. A
/// range written in place, `for i in 0..n`, never gets here: it is an
/// [`Expr::IntForLoop`].
pub(crate) fn range_loop(var_name: &SmolStr, range: &Expr, code: &[Expr], span: Span) -> Expr {
    let tag = format!("{} {}]", span.start, span.end);
    let name = |what: &str| SmolStr::from(format!("[range {what} {tag}"));
    let (r, i, end, step) = (name("value"), name("at"), name("end"), name("step"));
    let var = |n: &SmolStr| Expr::Var(n.clone(), span);
    let field = |f: &'static str| {
        Expr::GetStructField(Box::new(var(&r)), SmolStr::new_static(f), span, span)
    };
    let op = Operand::new;
    let up = Expr::BoolAnd(
        op(Expr::Sup(op(var(&step)), op(Expr::Int(0)), span, span)),
        op(Expr::Inf(op(var(&i)), op(var(&end)), span, span)),
        span,
        span,
    );
    let down = Expr::BoolAnd(
        op(Expr::Inf(op(var(&step)), op(Expr::Int(0)), span, span)),
        op(Expr::Sup(op(var(&i)), op(var(&end)), span, span)),
        span,
        span,
    );
    let mut body = Vec::with_capacity(code.len() + 2);
    if var_name != "_" {
        body.push(Expr::VarDeclare(var_name.clone(), Box::new(var(&i)), None));
    }
    // The step comes before the body, so a `continue` takes it too.
    body.push(Expr::VarAssign(
        i.clone(),
        Box::new(Expr::Add(op(var(&i)), op(var(&step)), span, span)),
        span,
        span,
    ));
    body.extend_from_slice(code);
    Expr::EvalBlock(Box::from([
        Expr::VarDeclare(r.clone(), Box::new(range.clone()), None),
        Expr::VarDeclare(i, Box::new(field("start")), None),
        Expr::VarDeclare(end, Box::new(field("end")), None),
        Expr::VarDeclare(step, Box::new(field("step")), None),
        Expr::WhileBlock(
            Box::new(Expr::BoolOr(op(up), op(down), span, span)),
            Box::from(body),
            span,
        ),
    ]))
}

/// The loop a `for` runs over a map: its entries, the keys and the values
/// walked side by side. The binding is a pattern, which the body opens by
/// taking the element apart (the parser's `parse_for_pattern`); one of two places,
/// `(k, v)`, binds the key and the value straight from the two lists, with no
/// entry built, and any other pattern takes the entry as a tuple.
///
/// A lone name over a map is an error that names the pattern to write, or
/// `m.keys()` for the keys alone.
pub(crate) fn map_loop(
    element: &SmolStr,
    map: &Expr,
    code: &[Expr],
    span: Span,
    ctx: Ctx,
    state: &State<'_>,
) -> Expr {
    let Some((Expr::LetPattern(pattern_let), rest)) = code
        .split_first()
        .filter(|(first, _)| matches!(first, Expr::LetPattern(p) if matches!(&p.value, Expr::Var(n, _) if n == element)))
    else {
        compiler_errors::error_type_test(
            "Map walked by a name",
            &format!("A map gives its entries, a key and a value, so {element} cannot hold one"),
            Some("Write for (k, v) in m, or for k in m.keys() for the keys alone"),
            "map_iteration_takes_a_pattern",
            span,
            ctx.file_idx,
            state.sources,
        );
    };
    let tag = format!("{} {}]", span.start, span.end);
    let name = |what: &str| SmolStr::from(format!("[map {what} {tag}"));
    let (m, keys, values, i) = (name("value"), name("keys"), name("values"), name("at"));
    let var = |n: &SmolStr| Expr::Var(n.clone(), span);
    let method = |on: &SmolStr, method: &'static str| {
        Expr::ObjFunctionCall(
            Box::new(var(on)),
            Box::from([]),
            Box::from([SmolStr::new_static(method)]),
            span,
            span,
            Box::from([]),
            Box::from([]),
        )
    };
    let at = |list: &SmolStr| Expr::ArrayGetIndex(Box::new(var(list)), Box::new(var(&i)), span);
    let bind = |pattern: &patterns::Pattern, value: Expr, out: &mut Vec<Expr>| match pattern {
        patterns::Pattern::Wildcard(_) => {}
        patterns::Pattern::Bind(n, _) => {
            out.push(Expr::VarDeclare(n.clone(), Box::new(value), None));
        }
        other => out.push(Expr::LetPattern(Box::new(PatternLet {
            pattern: other.clone(),
            value,
            annotation: None,
            otherwise: None,
            span: other.span(),
        }))),
    };
    let mut body = Vec::with_capacity(rest.len() + 2);
    match &pattern_let.pattern {
        patterns::Pattern::Tuple(items, _) if items.len() == 2 => {
            bind(&items[0], at(&keys), &mut body);
            bind(&items[1], at(&values), &mut body);
        }
        other => bind(
            other,
            expr::tuple_literal(vec![(at(&keys), span), (at(&values), span)], span),
            &mut body,
        ),
    }
    body.extend_from_slice(rest);
    Expr::EvalBlock(Box::from([
        Expr::VarDeclare(m.clone(), Box::new(map.clone()), None),
        Expr::VarDeclare(keys.clone(), Box::new(method(&m, "keys")), None),
        Expr::VarDeclare(values, Box::new(method(&m, "values")), None),
        Expr::IntForLoop(
            i,
            Box::new(Expr::Int(0)),
            Box::new(method(&keys, "len")),
            Box::from(body),
            span,
            span,
        ),
    ]))
}

/// Compiles `for x in list[start..end]` to walk `list` itself from `start` to
/// `end`, without building the slice, and answers whether it did. A release
/// profile pass.
///
/// A slice is a copy, so the loop sees the elements as they were when it
/// began. Walking the list itself sees the same elements as long as nothing
/// rewrites one of them, removes one or reorders them during the loop, so this
/// is done only for a body that can do none of that to any list: it runs no
/// candela code (no call, no method but `push`, and no operator a program
/// could have written as a method) and writes no element of a list. A `push`
/// adds past the end of a list and moves nothing, so the elements the walk
/// reads stay put even when it pushes onto the list being walked. It pushes
/// only onto variables declared outside the loop, whose type says they hold a
/// list and not a struct with a `push` method of its own.
///
/// A range the list cannot supply sends the loop down the path that builds
/// the slice, which raises the out-of-range error the slice always raised,
/// from the same place.
fn compile_slice_for_loop(
    var_name: &SmolStr,
    array: &Expr,
    code: &[Expr],
    span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> bool {
    let Expr::ArrayGetSlice(list, start, end, slice_span) = array else {
        return false;
    };
    // An operator on a struct or an enum can be a method written in candela,
    // which the body could not be seen not to call without typing it.
    if state.generics.defines_operator_methods() {
        return false;
    }
    let mut receivers: Vec<SmolStr> = Vec::new();
    let mut declared: Vec<SmolStr> = vec![var_name.clone()];
    if !block_changes_only_pushed_lists(code, &mut receivers, &mut declared) {
        return false;
    }
    for name in &receivers {
        // A name the body declares is not the variable found out here.
        if declared.contains(name)
            || !v
                .iter()
                .rfind(|var| var.name == *name)
                .is_some_and(|var| matches!(var.var_type, DataType::Array(_)))
        {
            return false;
        }
    }
    let array_type = list.infer_type(v, ctx, state);
    if !matches!(array_type, DataType::Array(_))
        || start.infer_type(v, ctx, state) != DataType::Int
        || end
            .as_ref()
            .is_some_and(|end| end.infer_type(v, ctx, state) != DataType::Int)
    {
        return false;
    }

    let list_id = list
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();
    let start_id = start
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();
    let end_id = if let Some(end) = end {
        end.compile(v, ctx, state, output, None, false, true)
            .unwrap_id()
    } else {
        // `a[i..]` runs to the end of the list.
        let len_id = state.alloc_reg();
        output.push(Instr::CallLibFunc(LibFunc::Len, list_id, len_id));
        len_id
    };

    // The walk reads the list, the index and the end out of registers of its
    // own, so a body that reassigns a variable they came from changes nothing.
    let walked = state.alloc_reg();
    let index_id = state.alloc_reg();
    let end_at = state.alloc_reg();
    let zero = state.const_int_register(0);

    // In range means 0 <= start <= end <= len. Each test jumps to the path
    // that builds the slice, patched once its place is known.
    let mut to_copy: Vec<usize> = Vec::new();
    output.push(Instr::CallLibFunc(LibFunc::Len, list_id, end_at));
    to_copy.push(output.len());
    output.push(Instr::InfIntJmp(start_id, zero, 0));
    to_copy.push(output.len());
    output.push(Instr::SupIntJmp(end_id, end_at, 0));
    to_copy.push(output.len());
    output.push(Instr::SupIntJmp(start_id, end_id, 0));
    output.push(Instr::Mov(list_id, walked));
    output.push(Instr::Mov(start_id, index_id));
    output.push(Instr::Mov(end_id, end_at));
    let skip_copy = output.len();
    output.push(Instr::Jmp(0));

    let copy_at = output.len();
    for at in to_copy {
        set_jmp_size(&mut output[at], (copy_at - at) as u16);
    }
    output.push(Instr::StoreFuncArg(end_id));
    output.push(Instr::GetSliceArray(list_id, start_id, walked));
    state.add_to_src(ctx, output, *slice_span);
    output.push(Instr::SetInt(index_id, 0));
    output.push(Instr::CallLibFunc(LibFunc::Len, walked, end_at));
    let copy_len = (output.len() - skip_copy) as u16;
    set_jmp_size(&mut output[skip_copy], copy_len);

    state.free_reg(start_id, v);
    state.free_reg(end_id, v);
    compile_walk(
        var_name,
        &array_type,
        walked,
        index_id,
        end_at,
        code,
        span,
        v,
        ctx,
        state,
        output,
    );
    true
}

/// Whether running `code` can change no list but by `push` onto a variable,
/// collecting those variables in `receivers` and every name the code declares
/// in `declared`. See [`compile_slice_for_loop`].
fn block_changes_only_pushed_lists(
    code: &[Expr],
    receivers: &mut Vec<SmolStr>,
    declared: &mut Vec<SmolStr>,
) -> bool {
    code.iter()
        .all(|expr| changes_only_pushed_lists(expr, receivers, declared))
}

/// [`block_changes_only_pushed_lists`] for one expression or statement.
fn changes_only_pushed_lists(
    expr: &Expr,
    receivers: &mut Vec<SmolStr>,
    declared: &mut Vec<SmolStr>,
) -> bool {
    match expr {
        Expr::Var(..)
        | Expr::Int(_)
        | Expr::Float(_)
        | Expr::Bool(_)
        | Expr::String(_)
        | Expr::Null
        | Expr::Break
        | Expr::Continue => true,
        Expr::GetStructField(inner, _, _, _)
        | Expr::BoolNeg(inner, _, _)
        | Expr::Neg(inner, _, _)
        | Expr::BitNot(inner, _, _) => changes_only_pushed_lists(inner, receivers, declared),
        Expr::ArrayGetIndex(l, r, _) => {
            changes_only_pushed_lists(l, receivers, declared)
                && changes_only_pushed_lists(r, receivers, declared)
        }
        // A chain's operands in order, without recursing down it.
        _ if expr.binary_operands().is_some() => expr
            .chain_operands()
            .into_iter()
            .all(|operand| changes_only_pushed_lists(operand, receivers, declared)),
        Expr::VarDeclare(name, value, _) => {
            declared.push(name.clone());
            changes_only_pushed_lists(value, receivers, declared)
        }
        Expr::VarAssign(_, value, _, _) => changes_only_pushed_lists(value, receivers, declared),
        Expr::ReturnVal(value) => value
            .as_ref()
            .as_ref()
            .is_none_or(|value| changes_only_pushed_lists(value, receivers, declared)),
        Expr::ObjFunctionCall(obj, args, namespace, _, _, _, type_args) => {
            let Expr::Var(name, _) = obj.as_ref() else {
                return false;
            };
            if !matches!(&**namespace, [method] if method == "push")
                || !type_args.is_empty()
                || !args
                    .iter()
                    .all(|arg| changes_only_pushed_lists(arg, receivers, declared))
            {
                return false;
            }
            if !receivers.contains(name) {
                receivers.push(name.clone());
            }
            true
        }
        Expr::Condition(condition, body, _, _)
        | Expr::ElseIfBlock(condition, body, _)
        | Expr::WhileBlock(condition, body, _) => {
            changes_only_pushed_lists(condition, receivers, declared)
                && block_changes_only_pushed_lists(body, receivers, declared)
        }
        Expr::ElseBlock(body) | Expr::EvalBlock(body) | Expr::LoopBlock(body) => {
            block_changes_only_pushed_lists(body, receivers, declared)
        }
        _ => false,
    }
}

/// Compiles the turns of a `for` loop over a list, a string or a map's keys:
/// the loop variable takes `array[index]` for each `index` from where
/// `index_id` starts up to the `int` in `end_id`, and `code` runs for each.
fn compile_walk(
    var_name: &SmolStr,
    array_type: &DataType,
    array: u16,
    index_id: u16,
    array_len_id: u16,
    code: &[Expr],
    span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) {
    let real_var = var_name.as_str() != "_";

    // set up the variable for the current element (for current_element_id in ... {}) => current_element_id = array[index]
    let current_element_id = if real_var { state.alloc_reg() } else { 0 };

    // A closure written in the body takes the element of the turn it was
    // written on, so the cell is allocated inside the loop and the body reads
    // the variable through it.
    let captured = real_var && code_captures_variable(var_name, code);
    let element_cell_id = if captured { state.alloc_reg() } else { 0 };

    let v_len = v.len();

    let is_str = *array_type == DataType::String;

    if real_var {
        v.push(Variable {
            declared: None,
            name: var_name.clone(),
            register_id: if captured {
                element_cell_id
            } else {
                current_element_id
            },
            cell: captured,
            var_type: match array_type {
                DataType::String => DataType::String,
                DataType::Array(a_type) => a_type.clone().map_or(DataType::Null, |t| *t),
                // A map iterates its keys; the loop variable is a key.
                DataType::Map(m) => m.0.clone().unwrap_or(DataType::Unknown),
                t => {
                    error_type_not_indexable(
                        t,
                        span,
                        true,
                        ctx.file_idx,
                        state.sources,
                        state.type_names(),
                    );
                }
            },
        });
    }
    let loop_id = ctx.block_id + 1;

    // accounts for the GetIndexArray/GetIndexString instruction and, where the
    // body captures the element, the cell it goes into
    let pending = u16::from(real_var) + u16::from(captured);

    // The loop is laid out like a counted range:
    // ----
    // (1) if i >= len jump out
    // (2) element = array[i], then the body
    // (3) i += 1, and if i < len jump back to (2)
    // ----
    // so a turn runs one test rather than a test at the top and a jump back
    // to it. The length is read once, before the first turn, either way.
    let jmp_idx = output.len();
    output.push(Instr::SupEqIntJmp(index_id, array_len_id, 0));

    let regs_before = state.registers.len() as u16;
    let body = compile_expr(
        code,
        v,
        ctx.loop_body()
            .advance_offset(output.len() + usize::from(pending)),
        state,
    );
    // Clean up variables
    v.truncate(v_len);
    state.free_scope_registers(regs_before, &body, v);
    let body_len = body.len() as u16;

    // load the element's value into the current_element_id register
    if real_var {
        if is_str {
            output.push(Instr::GetIndexString(array, index_id, current_element_id));
            // A body that assigns a shorter string to what is being walked
            // leaves the index past its end, so this is the one loop whose
            // element read can raise: the span points the report at it.
            state.add_to_src(ctx, output, span);
        } else {
            output.push(Instr::GetIndexArray(array, index_id, current_element_id));
        }
        if captured {
            output.push(Instr::NewCell(current_element_id, element_cell_id));
        }
    }
    output.extend(body);
    // step the index and jump back to the element read while elements remain
    output.push(Instr::StepIntJmpBack(
        index_id,
        array_len_id,
        body_len.wrapping_add(pending),
    ));

    let exit_size = (output.len() - jmp_idx) as u16;
    output[jmp_idx] = Instr::SupEqIntJmp(index_id, array_len_id, exit_size);
    parse_loop_flow_control(&mut output[jmp_idx + 1..], loop_id, exit_size, true, false);

    if ctx.single_run {
        state.free_reg(array_len_id, v);
        state.free_reg(index_id, v);
        if real_var {
            state.free_reg(current_element_id, v);
        }
    }
}

fn compile_int_for_loop(
    var_name: &SmolStr,
    start_elem: &Expr,
    end_elem: &Expr,
    code: &[Expr],
    span1: Span,
    span2: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) {
    // IntForLoop is compiled to:
    // ----
    // (1) if i >= end_elem jump out
    // (2) loop_body
    // (3) i += 1, and if i < end_elem jump back to body
    // ----
    //
    //
    // Check start and elem type
    let t1 = start_elem.infer_type(v, ctx, state);
    let t2 = end_elem.infer_type(v, ctx, state);
    if t1 != DataType::Int {
        error_range_invalid_type(span1, &t1, ctx.file_idx, state.sources, state.type_names());
    }
    if t2 != DataType::Int {
        error_range_invalid_type(span2, &t2, ctx.file_idx, state.sources, state.type_names());
    }
    // The counter is always its own register, filled from the start
    // expression. Counting in the start's register was fine for a loop that
    // ran once, until the register was shared: a literal start is the
    // constant every earlier-compiled function reads for that literal, and a
    // variable start is the variable itself, so the loop would advance both.
    let output_len = output.len();
    let start_elem_id = start_elem
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();
    let start_val = state.registers[start_elem_id as usize];
    let elem_id = state.alloc_reg();
    // An `int` wider than the immediate operand comes out of its register.
    if let Some(n) = int_immediate(start_val)
        && state.const_registers.values().any(|&v| v == start_elem_id)
    {
        output.push(Instr::SetInt(elem_id, n));
    } else if !write_scratch_into(output, output_len, start_elem_id, elem_id, v, state) {
        output.push(Instr::Mov(start_elem_id, elem_id));
    }
    let end_elem_id = end_elem
        .compile(v, ctx, state, output, None, false, true)
        .unwrap_id();

    // A closure written in the body takes the counter of the turn it was
    // written on, so the cell is filled at the top of each turn.
    let captured = code_captures_variable(var_name, code);
    let elem_cell_id = if captured { state.alloc_reg() } else { 0 };

    let v_len = v.len();
    v.push(Variable {
        declared: None,
        name: var_name.clone(),
        register_id: if captured { elem_cell_id } else { elem_id },
        cell: captured,
        var_type: DataType::Int,
    });
    let loop_id = ctx.block_id + 1;

    // (1) if i >= end_elem jump out -> push placeholder first so that compile_expr sees the correct offset
    let jmp_idx = output.len();
    output.push(Instr::SupEqIntJmp(elem_id, end_elem_id, 0));
    if captured {
        output.push(Instr::NewCell(elem_id, elem_cell_id));
    }

    let regs_before = state.registers.len() as u16;
    let compiled_loop_code =
        compile_expr(code, v, ctx.loop_body().advance_offset(output.len()), state);
    state.free_scope_registers(regs_before, &compiled_loop_code, v);
    let compiled_loop_code_len = compiled_loop_code.len() as u16;

    // (2) loop_body
    output.extend(compiled_loop_code);

    // (3) i += 1, and if i < end_elem jump back to the top of the turn,
    // which is the cell where a body that captures the counter reads it from
    output.push(Instr::StepIntJmpBack(
        elem_id,
        end_elem_id,
        compiled_loop_code_len.wrapping_add(u16::from(captured)),
    ));

    let exit_size = (output.len() - jmp_idx) as u16;
    output[jmp_idx] = Instr::SupEqIntJmp(elem_id, end_elem_id, exit_size);

    parse_loop_flow_control(&mut output[jmp_idx + 1..], loop_id, exit_size, true, false);
    v.truncate(v_len);

    if ctx.single_run {
        state.free_reg(end_elem_id, v);
        state.free_reg(elem_id, v);
    }
}

fn compile_loop_block(
    code: &[Expr],
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) {
    let loop_id = ctx.block_id + 1;
    let regs_before = state.registers.len() as u16;
    let mut compiled = compile_expr(code, v, ctx.loop_body().advance_offset(output.len()), state);
    state.free_scope_registers(regs_before, &compiled, v);
    let code_length = compiled.len() as u16;
    parse_loop_flow_control(&mut compiled, loop_id, code_length + 1, false, true);
    output.extend(compiled);
    output.push(Instr::JmpBack(code_length));
}

#[allow(clippy::too_many_arguments)]
fn compile_try_catch_block(
    e: &[Expr],
    err_var: &SmolStr,
    catch_code: &[Expr],
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) {
    output.push(Instr::StartErrorCatch(0, 0)); // patched later on
    let err_catch_instr = output.len() - 1;
    // A function body is compiled inline at its first call site and records its
    // absolute entry address as `ctx.offset + output.len()`, so both blocks are
    // compiled at the offset they occupy. Compiling them at the
    // enclosing offset makes every call inside a `try` jump short by the length
    // of the code already emitted before it.
    let main_code = compile_expr(e, v, ctx.in_try().advance_offset(output.len()), state);
    output.extend(main_code);
    output.push(Instr::StopErrorCatch);
    output.push(Instr::Jmp(0)); // jumps over the catch handler if no error arises
    let jmp_catch_instr = output.len() - 1;

    let v_len = v.len();
    let err_reg_id = state.alloc_reg();
    // The handler starts where the catch jumps to, so a cell for a caught
    // error a closure reads is filled there, once per error caught.
    let captured = code_captures_variable(err_var, catch_code);
    let err_cell_id = if captured { state.alloc_reg() } else { 0 };
    v.push(Variable {
        declared: None,
        name: err_var.clone(),
        register_id: if captured { err_cell_id } else { err_reg_id },
        cell: captured,
        var_type: DataType::String,
    });
    output[err_catch_instr] =
        Instr::StartErrorCatch((output.len() - err_catch_instr) as u16, err_reg_id);
    if captured {
        output.push(Instr::NewCell(err_reg_id, err_cell_id));
    }
    let catch_code = compile_expr(catch_code, v, ctx.advance_offset(output.len()), state);
    v.truncate(v_len);
    output.extend(catch_code);
    output[jmp_catch_instr] = Instr::Jmp((output.len() - jmp_catch_instr) as u16);
    state.free_reg(err_reg_id, v);
}

/// The register holding the cell of a variable a closure captures.
///
/// Every binding a closure can reach puts a captured variable in a cell where
/// it is bound, so that each turn around a loop and each call of the declaring
/// function gets its own. A binding the analysis did not reach is moved into a
/// cell here instead, where the closure is written.
fn capture_cell(
    name: &SmolStr,
    span: Span,
    v: &mut [Variable],
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) -> u16 {
    let Some(pos) = v.iter().rposition(|var| var.name == *name) else {
        compiler_errors::error_unknown_variable(name, span, v, ctx.file_idx, state.sources);
    };
    if v[pos].cell {
        return v[pos].register_id;
    }
    let cell_id = state.alloc_reg();
    output.push(Instr::NewCell(v[pos].register_id, cell_id));
    v[pos].register_id = cell_id;
    v[pos].cell = true;
    cell_id
}

/// Checks a value written into a variable its `let` declared as `declared`,
/// the initialiser or a later assignment, and reports one that does not fit.
///
/// A function written into a `fn(...)` declaration is checked against the
/// signature and stands for it from then on, the way a struct field declared
/// with one takes it.
#[allow(clippy::too_many_arguments)]
fn check_declared_value(
    name: &str,
    declared: &DataType,
    declared_span: Span,
    value: &Expr,
    value_span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) {
    let value_type = value.infer_type(v, ctx, state);
    let fn_value = declared_holds_fn_signature(declared);
    if fn_value {
        check_declared_fn(value, declared, value_span, output, v, ctx, state);
    }
    if fn_value
        && matches!(declared, DataType::FnValue(_))
        && matches!(value_type, DataType::Fn(_) | DataType::FnValue(_))
    {
        return;
    }
    let fresh = matches!(value, Expr::Array(..) | Expr::Map(..));
    state.mark_literal_target(value, declared);
    if !let_type_fits(declared, &value_type, fresh, state.generics)
        && !coerce::literal_fits(declared, value, v, ctx, state)
    {
        compiler_errors::error_variable_type_mismatch(
            ctx.file_idx,
            name,
            declared_span,
            declared,
            value_span,
            &value_type,
            state.sources,
            state.type_names(),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn compile_var_declaration(
    name: &SmolStr,
    value: &Expr,
    annotation: Option<&LetAnnotation>,
    remaining_code: &[Expr],
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) {
    if let Some(annotation) = annotation {
        let declared = annotation.ty.to_datatype(&mut state.type_ctx(ctx.file_idx));
        check_declared_value(
            name,
            &declared,
            annotation.span,
            value,
            annotation.value_span,
            v,
            ctx,
            state,
            output,
        );
        bind_variable(
            name,
            value,
            declared.clone(),
            Some((declared, annotation.value_span)),
            remaining_code,
            v,
            ctx,
            state,
            output,
        );
        return;
    }
    let var_type = value.infer_type(v, ctx, state);
    // A variable a later assignment writes a function into holds a function
    // value: the name no longer says which function, so a call through it
    // dispatches on what the variable holds by then. The assignment is looked
    // for in the code, not in the types, because a closure written further down
    // reads the scope where it is written, not the scope here.
    let var_type = match &var_type {
        DataType::Fn(fn_id) if code_modifies_variable(name, remaining_code) => {
            DataType::FnValue(Box::new(FnValue::from_set(state.new_fn_value_set(*fn_id))))
        }
        _ => var_type,
    };
    // A `let` has no annotation to read a function against, so the binding
    // takes the function's own signature: the name stops naming one call target
    // and holds a value the call dispatches on.
    let var_type = if matches!(var_type, DataType::Fn(_)) {
        bare_fn_value_type(value, v, ctx, state).unwrap_or(var_type)
    } else {
        var_type
    };
    bind_variable(
        name,
        value,
        var_type,
        None,
        remaining_code,
        v,
        ctx,
        state,
        output,
    );
}

/// Compiles `let pattern = value;` and `let pattern = value else { ... };`.
/// What the pattern binds stays in scope for the rest of the block. Without an
/// `else` the pattern fits every value of the value's type; with one, the
/// `else` block runs where it does not, and leaves.
fn compile_pattern_let(
    pattern_let: &PatternLet,
    remaining_code: &[Expr],
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) {
    let PatternLet {
        pattern,
        value,
        annotation,
        otherwise,
        span,
    } = pattern_let;
    let declared = annotation
        .as_ref()
        .map(|a| a.ty.to_datatype(&mut state.type_ctx(ctx.file_idx)));
    let value_type = match &declared {
        Some(declared) => declared.clone(),
        None => value.infer_type(v, ctx, state),
    };
    let resolved = patterns::resolve(pattern, &value_type, ctx, state);
    let always = patterns::always_fits(&resolved, &value_type, state);
    if otherwise.is_none() && !always {
        compiler_errors::error_type_test(
            "Pattern that can fail",
            &format!(
                "This pattern does not fit every {}, and nothing says what happens when it does not",
                state.type_names().of(&value_type)
            ),
            Some("Give the let an else block that leaves: let Some(v) = value else { return; };"),
            "let_pattern_can_fail",
            *span,
            ctx.file_idx,
            state.sources,
        );
    }
    if otherwise.is_some() && always {
        compiler_errors::error_type_test(
            "else that never runs",
            &format!(
                "This pattern fits every {}, so the else block never runs",
                state.type_names().of(&value_type)
            ),
            Some("Drop the else block"),
            "let_else_never_runs",
            *span,
            ctx.file_idx,
            state.sources,
        );
    }
    let converted = match (&declared, annotation) {
        (Some(declared), Some(a)) => {
            check_declared_value(
                "",
                declared,
                a.span,
                value,
                a.value_span,
                v,
                ctx,
                state,
                output,
            );
            coerce::compile_converted(value, declared, a.value_span, None, v, ctx, state, output)
        }
        _ => None,
    };
    let reg = converted.unwrap_or_else(|| {
        value
            .compile(v, ctx, state, output, None, false, true)
            .unwrap_id()
    });
    let v_base = v.len();
    v.push(Variable {
        declared: None,
        name: SmolStr::new_static("[LET VALUE]"),
        register_id: reg,
        cell: false,
        var_type: value_type.clone(),
    });
    let captured = patterns::captured_in(pattern, &[remaining_code]);
    let mut compiled = patterns::Compiled::default();
    patterns::compile(
        &resolved,
        reg,
        &value_type,
        false,
        &captured,
        &[],
        &mut compiled,
        v,
        ctx,
        state,
        output,
    );
    v.truncate(v_base);
    if let Some(otherwise) = otherwise
        && !compiled.fails.is_empty()
    {
        let past_else = output.len();
        output.push(Instr::Jmp(0));
        let else_start = output.len();
        for j in compiled.fails {
            set_jmp_size(&mut output[j], (else_start - j) as u16);
        }
        let code = compile_expr(otherwise, v, ctx.advance_offset(output.len()), state);
        output.extend(code);
        let end = output.len();
        set_jmp_size(&mut output[past_else], (end - past_else) as u16);
    }
    v.extend(compiled.binds);
    state.free_reg(reg, v);
}

/// Compiles the value a `let` starts its variable with and brings the variable
/// into scope, typed `var_type`.
#[allow(clippy::too_many_arguments)]
fn bind_variable(
    name: &SmolStr,
    value: &Expr,
    var_type: DataType,
    // The type the `let` declares and where its value is written.
    declared: Option<(DataType, Span)>,
    remaining_code: &[Expr],
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) {
    let as_fn_value = matches!(var_type, DataType::FnValue(_));
    // A variable a closure reads lives in a cell instead of a register, so the
    // scope that declared it and the closures that took it share one slot. The
    // cell is allocated where the declaration runs, which gives each turn
    // around a loop and each call of the declaring function its own.
    let captured = code_captures_variable(name, remaining_code);

    let output_len = output.len();
    let converted = match &declared {
        Some((declared, value_span)) => {
            coerce::compile_converted(value, declared, *value_span, None, v, ctx, state, output)
        }
        None => None,
    };
    let src_id = if let Some(converted) = converted {
        converted
    } else if as_fn_value {
        compile_fn_value(value, v, ctx, state, output, None)
    } else {
        value
            .compile(v, ctx, state, output, None, ctx.single_run, true)
            .unwrap_id()
    };
    // The value can come back in a register something else owns: another
    // variable's, or a constant's. The two names may share it only while
    // neither is written, or writing one would change the other.
    let owned_elsewhere = v.iter().any(|var| var.register_id == src_id)
        || state.const_registers.values().any(|&reg| reg == src_id);
    let owner_written = v
        .iter()
        .filter(|var| var.register_id == src_id)
        .any(|var| code_modifies_variable(&var.name, remaining_code));
    let written = code_modifies_variable(name, remaining_code);
    // Code that runs once gives a literal a register of its own, so only a
    // shared register needs a copy there.
    let needs_own =
        !captured && (owner_written || (written && (owned_elsewhere || !ctx.single_run)));
    let var_id = if needs_own {
        let mutable_id = state.alloc_reg();
        if !write_scratch_into(output, output_len, src_id, mutable_id, v, state) {
            // Only a constant register still holds the value it was filled
            // with. Another variable's register holds what was last written
            // to it, which in a loop is not the value it started from, so
            // that one is copied as it is.
            if state.const_registers.values().any(|&reg| reg == src_id) {
                move_reg_to_reg(output, src_id, mutable_id, state.registers[src_id as usize]);
            } else {
                output.push(Instr::Mov(src_id, mutable_id));
            }
        }
        mutable_id
    } else {
        src_id
    };
    let var_id = if captured {
        let cell_id = state.alloc_reg();
        output.push(Instr::NewCell(var_id, cell_id));
        state.free_reg(var_id, v);
        cell_id
    } else {
        var_id
    };

    if let DataType::Fn(fn_id) = &var_type {
        let fn_id = *fn_id as usize;
        // A closure has no name of its own, so the one it is bound to is the
        // one its body calls itself by. The binding is what makes that call
        // reach the closure being built rather than whatever else the name
        // resolved to, and what makes it a recursive call, which is what saves
        // the registers the closure still reads once it returns.
        if state.fns[fn_id].direct_calls.contains(name) {
            state.fns[fn_id].is_recursive = Some(true);
        }
        let fn_symbol = SymbolKind::Fn(fn_id as u16);
        state
            .scope_mut(ctx.file_idx)
            .symbols
            .push((name.clone(), fn_symbol));
    }
    v.push(Variable {
        declared: declared.map(|(declared, _)| declared),
        name: name.clone(),
        register_id: var_id,
        cell: captured,
        var_type,
    });
}

/// Adds `fn_id` to the set a variable of type `held` dispatches over, and
/// compiles it for every call already made through that set.
fn join_fn_value_set(
    held: &FnValue,
    fn_id: u16,
    span: Span,
    output: &mut Vec<Instr>,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
) {
    let Some(set_idx) = held.set else {
        return;
    };
    let Some(set) = state
        .indirect_registers
        .value_sets
        .get_mut(set_idx as usize)
    else {
        return;
    };
    if set.candidates.contains(&fn_id) {
        return;
    }
    set.candidates.push(fn_id);
    let used_at = set.used_at.clone();
    for arg_types in used_at {
        ensure_indirect_impl(fn_id as usize, &arg_types, span, output, v, ctx, state);
    }
}

/// Makes the instructions from `from` on write their value into `dest` instead
/// of `scratch`, so it does not take a move to get there, and answers whether
/// it did.
///
/// It does when `scratch` holds nothing but that value: the last of those
/// instructions writes it, and it is not a variable's register, a constant or
/// a register the compiler keeps for itself. A variable written more than once
/// needs a register of its own, and this is how its first value lands there
/// directly. `scratch` is free again afterwards.
fn write_scratch_into(
    output: &mut [Instr],
    from: usize,
    scratch: u16,
    dest: u16,
    v: &[Variable],
    state: &mut State<'_>,
) -> bool {
    let fresh = output.len() > from
        && output[from..]
            .iter()
            .rev()
            .find_map(|instr| instr.get_tgt_id())
            == Some(scratch)
        && !v.iter().any(|var| var.register_id == scratch)
        && !state.const_registers.values().any(|&reg| reg == scratch)
        && !state.reserved_registers.contains(&scratch);
    if !fresh || !move_to_id(&mut output[from..], dest, state.instr_src) {
        return false;
    }
    state.free_reg(scratch, v);
    true
}

#[allow(clippy::too_many_arguments)]
fn compile_var_assignment(
    name: &SmolStr,
    value: &Expr,
    span: Span,
    value_span: Span,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) {
    let var_pos = v.iter().rposition(|x| x.name == *name).unwrap_or_else(|| {
        compiler_errors::error_unknown_variable(name, span, v, ctx.file_idx, state.sources);
    });
    // A variable its `let` declared a type for keeps that type: the value has
    // to fit it, and reads after the assignment see the declared type.
    let declared = v[var_pos].declared.clone();
    // A number of the other type converts to the type the variable holds.
    // Without an annotation that is the type it holds now: an assignment never
    // turns an `int` variable into a `float` one or back, since code compiled
    // earlier in a loop, or past a branch the assignment may skip, reads it at
    // the type it had.
    let conversion;
    let var_type = if let Some(declared) = declared {
        check_declared_value(
            name, &declared, span, value, value_span, v, ctx, state, output,
        );
        conversion = coerce::numeric(&declared, &value.infer_type(v, ctx, state));
        declared
    } else {
        let value_type = value.infer_type(v, ctx, state);
        conversion = coerce::numeric(&v[var_pos].var_type, &value_type)
            .filter(|_| !matches!(v[var_pos].var_type, DataType::Union(_)));
        conversion.map_or(value_type, coerce::Numeric::target)
    };
    let id = v[var_pos].register_id;

    let var_type = match (&v[var_pos].var_type, &var_type) {
        (DataType::FnValue(held), DataType::Fn(fn_id)) if held.sig.is_none() => {
            let held = held.clone();
            join_fn_value_set(&held, *fn_id, span, output, v, ctx, state);
            DataType::FnValue(held)
        }
        _ => var_type,
    };
    let as_fn_value = matches!(var_type, DataType::FnValue(_));

    // A captured variable is written through its cell, which is the slot the
    // closures that took it read.
    if v[var_pos].cell {
        let value_id = if let Some(conversion) = conversion {
            coerce::compile_conversion(value, conversion, value_span, None, v, ctx, state, output)
        } else if as_fn_value {
            compile_fn_value(value, v, ctx, state, output, None)
        } else {
            value
                .compile(v, ctx, state, output, None, false, true)
                .unwrap_id()
        };
        output.push(Instr::StoreCell(id, value_id));
        state.free_reg(value_id, v);
        v[var_pos].var_type = var_type;
        return;
    }

    if var_type == DataType::Int {
        // (is_inc, src_var_name)
        let inc_dec: Option<(bool, &str)> = match value {
            // var+1/1+var use the dedicated IncInt/IncIntTo instructions
            Expr::Add(l, r, _, _) => {
                let src = if matches!(r.as_ref(), Expr::Int(1)) {
                    Some(l.as_ref())
                } else if matches!(l.as_ref(), Expr::Int(1)) {
                    Some(r.as_ref())
                } else {
                    None
                };
                src.and_then(|e| {
                    if let Expr::Var(src_name, _) = e {
                        v.iter()
                            .rfind(|x| x.name == *src_name)
                            .filter(|x| x.var_type == DataType::Int && !x.cell)
                            .map(|_| (true, src_name.as_str()))
                    } else {
                        None
                    }
                })
            }
            // var-1 uses the dedicated DecInt/DecIntTo instructions
            Expr::Sub(l, r, _, _) => {
                if matches!(r.as_ref(), Expr::Int(1)) {
                    if let Expr::Var(src_name, _) = l.as_ref() {
                        v.iter()
                            .rfind(|x| x.name == *src_name)
                            .filter(|x| x.var_type == DataType::Int && !x.cell)
                            .map(|_| (false, src_name.as_str()))
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some((is_inc, src_name)) = inc_dec {
            let src_id = v.iter().rfind(|x| x.name == src_name).unwrap().register_id;
            output.push(if src_id == id {
                if is_inc {
                    Instr::IncInt(id)
                } else {
                    Instr::DecInt(id)
                }
            } else {
                if is_inc {
                    Instr::IncIntTo(src_id, id)
                } else {
                    Instr::DecIntTo(src_id, id)
                }
            });
            return;
        }
    }

    let output_len = output.len();
    let obj_id = if let Some(conversion) = conversion {
        coerce::compile_conversion(
            value,
            conversion,
            value_span,
            Some(id),
            v,
            ctx,
            state,
            output,
        )
    } else {
        value
            .compile(v, ctx, state, output, Some(id), false, true)
            .unwrap_id()
    };
    if output.len() != output_len {
        if !move_to_id(output, id, state.instr_src) && obj_id != id {
            output.push(Instr::Mov(obj_id, id));
        }
    } else if state.const_registers.values().any(|&v| v == obj_id) {
        move_reg_to_reg(output, obj_id, id, state.registers[obj_id as usize]);
    } else if obj_id != id {
        output.push(Instr::Mov(obj_id, id));
    }
    if !v
        .iter()
        .any(|var| &var.name != name && var.register_id == obj_id)
    {
        state.free_reg(obj_id, v);
    }
    v[var_pos].var_type = var_type;
}

#[allow(clippy::too_many_arguments)]
fn compile_struct_definition(
    name: &SmolStr,
    fields: &[(SmolStr, TypeExpr, Span)],
    span: Span,
    type_params: &TypeParams,
    defaults: &[Option<(Expr, Span)>],
    ctx: Ctx,
    state: &mut State<'_>,
    _output: &mut Vec<Instr>,
) {
    if !type_params.is_empty() {
        let template = state.generics.add_struct_template(
            name.clone(),
            type_params.clone(),
            ctx.file_idx,
            Box::from(fields),
            Box::from(defaults),
        );
        state
            .scope_mut(ctx.file_idx)
            .symbols
            .push((name.clone(), SymbolKind::Template(template)));
        return;
    }
    let struct_id = state.structs.len() as u16;
    state.structs.push(Struct {
        // pushing it first allows structs to be recursive
        name: name.clone(),
        fields: Box::from([]),
        id: struct_id,
        name_span: span,
    });
    state
        .generics
        .set_struct_defaults(struct_id, ctx.file_idx, Box::from(defaults));
    let struct_symbol = SymbolKind::Struct((state.structs.len() - 1) as u16);
    state
        .scope_mut(ctx.file_idx)
        .symbols
        .push((name.clone(), struct_symbol));
    let parsed_fields = fields
        .iter()
        .map(|(f, f_t, f_span)| {
            (
                f.clone(),
                f_t.to_datatype(&mut state.type_ctx(ctx.file_idx)),
                *f_span,
            )
        })
        .collect();
    state.structs[struct_id as usize].fields = parsed_fields;
}

fn compile_function_definition(
    fn_name: &SmolStr,
    fn_args: &[(SmolStr, Option<TypeExpr>)],
    fn_code: &Rc<[Expr]>,
    span: Span,
    declared_return_type: Option<&(TypeExpr, Span)>,
    type_params: &TypeParams,
    defaults: &[Option<(Expr, Span)>],
    _v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    _output: &mut Vec<Instr>,
) {
    if let Some(func) = state.fns.iter().find(|func| &func.name == fn_name) {
        compiler_errors::error_function_already_defined(func, span, ctx.file_idx, state.sources);
    }
    let mut callees = Vec::new();
    collect_direct_fn_calls(fn_code, self_type_of(fn_name), &mut callees);
    let fn_symbol = SymbolKind::Fn(state.fns.len() as u16);
    state
        .scope_mut(ctx.file_idx)
        .symbols
        .push((fn_name.clone(), fn_symbol));
    // An annotation naming one of this function's own type parameters resolves
    // per call site, so it is left un-pinned here.
    let args: Box<[(SmolStr, Option<DataType>)]> = fn_args
        .iter()
        .map(|(a, t)| {
            (
                a.clone(),
                t.clone()
                    .filter(|t_e| !t_e.mentions_any(type_params))
                    .map(|t_e| t_e.to_datatype(&mut state.type_ctx(ctx.file_idx))),
            )
        })
        .collect();
    let return_type = declared_return_type
        .filter(|(t_e, _)| !t_e.mentions_any(type_params))
        .map(|(t_e, t_span)| (t_e.to_datatype(&mut state.type_ctx(ctx.file_idx)), *t_span));
    let generics = (!type_params.is_empty()).then(|| {
        Box::new(FnGenerics {
            params: type_params.clone(),
            arg_types: fn_args.iter().map(|(_, t)| t.clone()).collect(),
            return_type: declared_return_type.map(|t| Box::new(t.clone())),
            bindings: Box::from([]),
            file_idx: ctx.file_idx,
        })
    });
    state.fns.push(Function {
        is_const: false,
        name: fn_name.clone(),
        args,
        code: fn_code.clone(),
        impls: Vec::new(),
        is_recursive: None,
        returns_null: check_if_returns_void(fn_code),
        src_file: ctx.file_idx,
        return_type_cache: Vec::new(),
        direct_calls: callees.into_boxed_slice(),
        name_span: span,
        return_type,
        generics,
        captures: Box::from([]),
        entry_register: None,
    });
    let fn_id = (state.fns.len() - 1) as u16;
    let ids = state.generics.add_param_defaults(ctx.file_idx, defaults);
    state.generics.set_fn_defaults(fn_id, ids);
}

fn compile_return(
    return_value: Option<&Expr>,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) {
    compile_return_value(return_value, v, ctx, state, output);
    // A `return` inside `try` blocks takes their catches down on its way out,
    // after its value is worked out under them.
    if ctx.in_function && ctx.tries > 0 {
        let at = output.len() - 1;
        for _ in 0..ctx.tries {
            output.insert(at, Instr::StopErrorCatch);
        }
    }
}

/// Takes down the catches of the `try` blocks a jump out of `tries` of them
/// leaves.
fn leave_tries(tries: u8, output: &mut Vec<Instr>) {
    for _ in 0..tries {
        output.push(Instr::StopErrorCatch);
    }
}

fn compile_return_value(
    return_value: Option<&Expr>,
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) {
    // `main` is compiled inline at the program's top level, so a `return` there
    // has no call frame to pop. It ends the program, and its value, like the
    // value of `main` itself, has nowhere to go.
    if !ctx.in_function {
        if let Some(x) = return_value {
            let id = x
                .compile(v, ctx, state, output, None, false, true)
                .unwrap_id();
            state.free_reg(id, v);
        }
        output.push(Instr::Halt(0));
        return;
    }
    let Some(x) = return_value else {
        // `return;` leaves the function with no value. A body always ends in a
        // `VoidReturn`, but an early return needs one of its own, or control
        // falls through into the statements that follow it.
        output.push(Instr::VoidReturn);
        return;
    };
    // A function handed out through a declared `fn(...)` return is checked
    // against that signature and compiled at it, the way a `let` declared with
    // one takes it: the caller calls through the value at the declared types.
    let declared_fn = state
        .fn_returns
        .last()
        .map(|(_, returned)| returned.clone())
        .filter(declared_holds_fn_signature);
    if let Some(declared) = &declared_fn
        && let DataType::Fn(fn_id) = x.infer_type(v, ctx, state)
    {
        let span = state.fns[fn_id as usize].name_span;
        check_declared_fn(x, declared, span, output, v, ctx, state);
    }
    // A list or map literal returned from a function declared to return
    // `any[]` (or a map of `any`) may mix types, as one written into a `let`
    // declared that way may.
    let declared_return = state.declared_returns.last().cloned().flatten();
    if matches!(x, Expr::Array(..) | Expr::Map(..))
        && let Some((declared, _)) = &declared_return
    {
        state.mark_literal_target(x, declared);
    }
    // A number of the other type converts to the declared one. The check of
    // the whole body lets through a value that differs from the declaration
    // only in numbers inside it; one that cannot be converted, a list held
    // elsewhere, is reported here.
    if let Some((declared, declared_span)) = &declared_return {
        let value_type = x.infer_type(v, ctx, state);
        let conversion = coerce::numeric(declared, &value_type);
        if conversion.is_none()
            && coerce::differs_only_in_numbers(declared, &value_type)
            && !return_type_fits(declared, &value_type, state.generics)
            && !coerce::literal_fits(declared, x, v, ctx, state)
        {
            let types = state.type_names();
            error_invalid_type(
                declared,
                &value_type,
                coerce::span_of(x).unwrap_or(*declared_span),
                None,
                Some(format_args!(
                    "The function is declared to return {}",
                    types.of(declared)
                )),
                ctx.file_idx,
                state.sources,
                types,
            );
        }
        if let Some(conversion) = conversion {
            let span = coerce::span_of(x).unwrap_or(*declared_span);
            let converted =
                coerce::compile_conversion(x, conversion, span, None, v, ctx, state, output);
            if ctx.is_compiling_recursive {
                output.push(Instr::RecursiveReturn(converted));
            } else {
                output.push(Instr::Return(converted));
            }
            return;
        }
    }
    let mut id = if matches!(declared_fn, Some(DataType::FnValue(_))) {
        compile_fn_value(x, v, ctx, state, output, None)
    } else {
        x.compile(v, ctx, state, output, None, false, true)
            .unwrap_id()
    };
    // A value typed `any` leaving a function declared to return a concrete type
    // is checked here, the one place it can be: the call site reads the
    // declared type and compiles against it. The wrong value raises the
    // catchable `bad_downcast`.
    if let Some(check) = ctx.return_downcast
        && matches!(x.infer_type(v, ctx, state), DataType::Unknown)
    {
        state.free_reg(id, v);
        let checked_id = state.alloc_reg();
        match check {
            ReturnCheck::Builtin(downcast) => {
                output.push(Instr::CallLibFunc(downcast, id, checked_id));
            }
            ReturnCheck::Types(codes) => {
                let codes = state.type_codes_register(codes.as_slice());
                output.push(Instr::StoreFuncArg(codes));
                output.push(Instr::CallLibFunc(LibFunc::AsTypeVal, id, checked_id));
            }
            ReturnCheck::TypesIn(codes) => {
                output.push(Instr::StoreFuncArg(codes));
                output.push(Instr::CallLibFunc(LibFunc::AsTypeVal, id, checked_id));
            }
        }
        id = checked_id;
    }
    if ctx.is_compiling_recursive {
        output.push(Instr::RecursiveReturn(id));
    } else {
        output.push(Instr::Return(id));
    }
}

#[inline]
fn compile_loop_break(ctx: Ctx, output: &mut Vec<Instr>) {
    leave_tries(ctx.loop_tries, output);
    output.push(Instr::NotEqJmp(ctx.block_id + 1, 0, 0));
}

#[inline]
fn compile_loop_continue(ctx: Ctx, output: &mut Vec<Instr>) {
    leave_tries(ctx.loop_tries, output);
    output.push(Instr::EqJmp(ctx.block_id + 1, 0, 0));
}

#[inline]
fn compile_eval_block(
    code: &[Expr],
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
    output: &mut Vec<Instr>,
) {
    output.extend(compile_expr(
        code,
        v,
        ctx.set_offset(u16::try_from(output.len()).unwrap_or(u16::MAX)),
        state,
    ));
}

/// The type a function's body compiles against, read from its own name: a
/// method is registered under the mangled `Type#method`, and an ordinary
/// function's name holds no separator.
fn self_type_of(fn_name: &str) -> Option<&str> {
    fn_name
        .split_once(METHOD_SEP)
        .map(|(type_name, _)| type_name)
}

pub fn compile_expr(
    input: &[Expr],
    v: &mut Vec<Variable>,
    ctx: Ctx,
    state: &mut State<'_>,
) -> Vec<Instr> {
    let v_len = v.len();
    let symbols_len = state.scope(ctx.file_idx).symbols.len();
    let mut output: Vec<Instr> = Vec::with_capacity(input.len());
    let recover = recovers_statements();
    for (idx, x) in input.iter().enumerate() {
        // Nothing reads the value of a statement, except where the form has no
        // statement arm to compile through: `x;` and `1 + 2;` are compiled as
        // values, and the register is freed again on the next line.
        let statement = |v: &mut Vec<Variable>, state: &mut State<'_>, output: &mut Vec<Instr>| {
            if let Some(id) = x.compile_with_code_context(
                v,
                ctx,
                state,
                output,
                None,
                false,
                &input[idx + 1..],
                x.is_value_only(),
            ) {
                state.free_reg(id, v);
            }
            state.check_instructions(usize::from(ctx.offset) + output.len());
        };
        if !recover {
            statement(v, state, &mut output);
            continue;
        }
        // See `statement_recovery_scope`.
        let checkpoint = state.checkpoint();
        let (output_len, vars_len) = (output.len(), v.len());
        let symbols = state.scope(ctx.file_idx).symbols.len();
        let (done, errors) =
            crate::errors::collect_diagnostics(|| statement(v, state, &mut output));
        errors
            .into_iter()
            .for_each(crate::errors::record_diagnostic);
        if done.is_none() {
            state.rollback_to(&checkpoint);
            output.truncate(output_len);
            v.truncate(vars_len);
            state.scope_mut(ctx.file_idx).symbols.truncate(symbols);
            // What a pattern `let` would have bound is in scope too, its type
            // unknown.
            if let Expr::LetPattern(pattern_let) = x {
                for (name, _) in pattern_let.pattern.binders() {
                    v.push(Variable {
                        declared: None,
                        name,
                        register_id: state.alloc_reg(),
                        cell: false,
                        var_type: DataType::Unknown,
                    });
                }
            }
            if let Expr::VarDeclare(name, value, _) = x {
                // The type the value would have had, when that much can be
                // worked out without the error, so what reads the name
                // later is checked against it.
                let checkpoint = state.checkpoint();
                let (var_type, _) =
                    crate::errors::collect_diagnostics(|| value.infer_type(v, ctx, state));
                state.rollback_to(&checkpoint);
                v.push(Variable {
                    declared: None,
                    name: name.clone(),
                    register_id: state.alloc_reg(),
                    cell: false,
                    var_type: var_type.unwrap_or(DataType::Unknown),
                });
            }
        }
    }
    v.truncate(v_len);
    // The block's variables and the names it declared go out of scope with it.
    // The function table does not: an entry in it is named by index, by the
    // bytecode that calls it and by the `DataType::Fn` a closure's type is, and
    // an index nothing can hand back out is an index nothing else can be given.
    // A closure is registered under its own source span, so the same body
    // compiled again for a second specialisation finds the entry it made the
    // first time instead of making a second one.
    state.scope_mut(ctx.file_idx).symbols.truncate(symbols_len);
    output
}

/// How deep a chain of binary operators may nest down its left side before
/// the compiler stops recursing into it and compiles it with a loop; see
/// [`ChainValue`]. Code a person writes stays under it and compiles the way it
/// always has.
const CHAIN_LOOP_DEPTH: usize = 32;

/// Whether `expr` nests binary operators down its left side more than `depth`
/// levels.
fn left_chain_deeper_than(expr: &Expr, depth: usize) -> bool {
    let mut e = expr;
    for _ in 0..=depth {
        match e.binary_operands() {
            Some((left, _)) => e = left,
            None => return false,
        }
    }
    true
}

impl Expr {
    /// Compiles a long chain of binary operators bottom up, one operator at a
    /// time, each reading the one below it from the register the previous
    /// turn left it in. The operators compile through their usual arms, so
    /// the code is what recursion would give.
    #[allow(clippy::too_many_arguments)]
    fn compile_chain(
        &self,
        v: &mut Vec<Variable>,
        ctx: Ctx,
        state: &mut State<'_>,
        output: &mut Vec<Instr>,
        tgt_id: Option<u16>,
        var_assignment: bool,
        remaining_code: &[Self],
        uses_id: bool,
    ) -> Option<u16> {
        let mut spine: Vec<&Self> = Vec::new();
        let mut e = self;
        while let Some((left, _)) = e.binary_operands() {
            spine.push(e);
            e = left;
        }
        // An `is` in a chain of `&&` binds names the operands after it read,
        // which only the recursive form carries from one operand to the next.
        if spine
            .iter()
            .any(|node| matches!(node, Self::BoolAnd(_, r, _, _) if matches!(**r, Self::Is(..))))
            || (matches!(e, Self::Is(..))
                && spine.iter().any(|node| matches!(node, Self::BoolAnd(..))))
        {
            return self.compile_form(
                v,
                ctx,
                state,
                output,
                tgt_id,
                var_assignment,
                remaining_code,
                uses_id,
            );
        }
        // An `&&` or `||` compiles its left operand straight into the
        // register it answers in, so a run of them shares one register. Those
        // are handed out top down, as recursion would hand them out, before
        // the loop compiles bottom up.
        let short_circuit = |node: &Self| matches!(node, Self::BoolAnd(..) | Self::BoolOr(..));
        let mut targets: Vec<Option<u16>> = Vec::with_capacity(spine.len());
        let mut answers_in: Option<u16> = None;
        for (i, node) in spine.iter().enumerate() {
            let target = if i == 0 { tgt_id } else { answers_in };
            answers_in = short_circuit(node).then(|| state.alloc_reg_tgt(target));
            targets.push(answers_in.or(target));
        }
        let base = state.chain_values.len();
        let v_len = v.len();
        let mut result = None;
        for (i, node) in spine.iter().enumerate().rev() {
            if i == 0 {
                result = node.compile_with_code_context(
                    v,
                    ctx,
                    state,
                    output,
                    targets[0],
                    var_assignment,
                    remaining_code,
                    uses_id,
                );
            } else {
                let register = node
                    .compile(v, ctx, state, output, targets[i], false, true)
                    .unwrap_id();
                let ty = node.infer_type(v, ctx, state);
                // The operand below this one has been read; this one is the
                // next operator's left. A name an operator method bound to
                // the operand goes out of scope with it.
                v.truncate(v_len);
                state.chain_values.truncate(base);
                state.chain_values.push(ChainValue {
                    expr: std::ptr::from_ref(*node),
                    register,
                    ty,
                });
            }
        }
        v.truncate(v_len);
        state.chain_values.truncate(base);
        result
    }

    #[must_use]
    pub const fn is_constant_literal(&self) -> bool {
        matches!(
            self,
            Self::Int(_) | Self::Float(_) | Self::String(_) | Self::Bool(_) | Self::Null
        )
    }
    #[inline(always)]
    pub fn compile(
        &self,
        v: &mut Vec<Variable>,
        ctx: Ctx,
        state: &mut State<'_>,
        output: &mut Vec<Instr>,
        tgt_id: Option<u16>,
        var_assignment: bool,
        uses_id: bool,
    ) -> Option<u16> {
        self.compile_with_code_context(v, ctx, state, output, tgt_id, var_assignment, &[], uses_id)
    }
    pub fn compile_with_code_context(
        &self,
        v: &mut Vec<Variable>,
        ctx: Ctx,
        state: &mut State<'_>,
        output: &mut Vec<Instr>,
        tgt_id: Option<u16>,
        var_assignment: bool,
        remaining_code: &[Self],
        uses_id: bool,
    ) -> Option<u16> {
        if let Some((register, _)) = state.chain_value(self) {
            return Some(match tgt_id {
                Some(tgt) if tgt != register => {
                    output.push(Instr::Mov(register, tgt));
                    tgt
                }
                _ => register,
            });
        }
        if let Some((left, _)) = self.binary_operands()
            && state.chain_value(left).is_none()
            && left_chain_deeper_than(self, CHAIN_LOOP_DEPTH)
        {
            return self.compile_chain(
                v,
                ctx,
                state,
                output,
                tgt_id,
                var_assignment,
                remaining_code,
                uses_id,
            );
        }
        self.compile_form(
            v,
            ctx,
            state,
            output,
            tgt_id,
            var_assignment,
            remaining_code,
            uses_id,
        )
    }

    /// [`Self::compile_with_code_context`] for this node itself, with no
    /// look at whether it heads a long operator chain.
    #[allow(clippy::too_many_arguments)]
    fn compile_form(
        &self,
        v: &mut Vec<Variable>,
        ctx: Ctx,
        state: &mut State<'_>,
        output: &mut Vec<Instr>,
        tgt_id: Option<u16>,
        var_assignment: bool,
        remaining_code: &[Self],
        uses_id: bool,
    ) -> Option<u16> {
        match self {
            Self::Int(num) => {
                debug_assert!(uses_id);
                if var_assignment {
                    state.push_reg((*num).into());
                    return Some((state.registers.len() - 1) as u16);
                }
                let data = (*num).into();
                if let Some(&id) = state.const_registers.get(&data) {
                    Some(id)
                } else {
                    let id = state.registers.len() as u16;
                    state.const_registers.insert(data, id);
                    state.push_reg(data);
                    Some(id)
                }
            }
            Self::Float(num) => {
                debug_assert!(uses_id);
                if var_assignment {
                    state.push_reg((*num).into());
                    return Some((state.registers.len() - 1) as u16);
                }
                let data = (*num).into();
                if let Some(&id) = state.const_registers.get(&data) {
                    Some(id)
                } else {
                    state.push_reg(data);
                    let id = (state.registers.len() - 1) as u16;
                    state.const_registers.insert(data, id);
                    Some(id)
                }
            }
            Self::String(str) => {
                debug_assert!(uses_id);
                if var_assignment {
                    let data = state.intern_str(str);
                    state.push_reg(data);
                    return Some((state.registers.len() - 1) as u16);
                }
                let data = state.intern_str(str);
                if let Some(&id) = state.const_registers.get(&data) {
                    Some(id)
                } else {
                    let id = state.registers.len() as u16;
                    state.const_registers.insert(data, id);
                    state.push_reg(data);
                    Some(id)
                }
            }
            Self::Null => {
                debug_assert!(uses_id);
                if var_assignment {
                    state.push_reg(NULL);
                    return Some((state.registers.len() - 1) as u16);
                }
                if let Some(&id) = state.const_registers.get(&NULL) {
                    Some(id)
                } else {
                    let id = state.registers.len() as u16;
                    state.const_registers.insert(NULL, id);
                    state.push_reg(NULL);
                    Some(id)
                }
            }
            Self::Bool(bool) => {
                debug_assert!(uses_id);
                if var_assignment {
                    state.push_reg((*bool).into());
                    return Some((state.registers.len() - 1) as u16);
                }
                let data: Data = (*bool).into();
                if let Some(&id) = state.const_registers.get(&data) {
                    Some(id)
                } else {
                    let id = state.registers.len() as u16;
                    state.const_registers.insert(data, id);
                    state.push_reg(data);
                    Some(id)
                }
            }
            Self::Var(name, span) => {
                debug_assert!(uses_id);
                if let Some(var) = v.iter().rfind(|v_temp| *name == v_temp.name) {
                    if var.cell {
                        // A captured variable holds a cell; its value is what
                        // the cell holds now, which a closure may have written.
                        let cell = var.register_id;
                        let dest = state.alloc_reg_tgt(tgt_id);
                        output.push(Instr::LoadCell(cell, dest));
                        Some(dest)
                    } else if let DataType::Fn(fn_id) = var.var_type
                        && state.fns[fn_id as usize].captures.is_empty()
                    {
                        // A parameter the call settled on one function that
                        // captures nothing is passed nothing, so reading it as
                        // a value builds that function's value.
                        Some(compile_fn_entry_value(
                            fn_id as usize,
                            v,
                            ctx,
                            state,
                            output,
                            tgt_id,
                        ))
                    } else {
                        Some(var.register_id)
                    }
                } else if let Some(fn_id) = state.scope(ctx.file_idx).find_function(&[], name)
                    && state.fns[fn_id].is_const
                {
                    // A constant is read by calling it.
                    const_read(name, *span).compile_form(
                        v,
                        ctx,
                        state,
                        output,
                        tgt_id,
                        var_assignment,
                        remaining_code,
                        uses_id,
                    )
                } else if let Some(fn_id) = state.scope(ctx.file_idx).find_function(&[], name) {
                    // A bare name that names a function is the function itself
                    // wherever it is read rather than called, so a `let`, a
                    // return, a collection element and an argument all hand on
                    // a value a later call can dispatch on.
                    Some(compile_fn_entry_value(fn_id, v, ctx, state, output, tgt_id))
                } else if let Some((enum_id, variant_idx)) =
                    variant_constructor(std::slice::from_ref(name), &[], *span, v, ctx, state)
                {
                    Some(compile_enum_construction(
                        enum_id,
                        variant_idx,
                        &[],
                        *span,
                        &[],
                        false,
                        v,
                        ctx,
                        state,
                        output,
                    ))
                } else {
                    compiler_errors::error_unknown_variable(
                        name,
                        *span,
                        v,
                        ctx.file_idx,
                        state.sources,
                    );
                }
            }
            Self::Array(array_items, spans) => {
                debug_assert!(uses_id);
                let target = state.take_literal_target(self);
                let mixed = matches!(
                    &target,
                    Some(DataType::Array(Some(element))) if **element == DataType::Unknown
                );
                let element_target = match target {
                    Some(DataType::Array(Some(element))) if !mixed => Some(*element),
                    _ => {
                        let types: Vec<DataType> = array_items
                            .iter()
                            .map(|item| item.infer_type(v, ctx, state))
                            .collect();
                        coerce::merged_number_type(&types)
                    }
                };
                Some(compile_array_literal(
                    array_items,
                    spans,
                    mixed,
                    element_target.as_ref(),
                    v,
                    ctx,
                    state,
                    output,
                ))
            }
            Self::Struct(namespace, fields, span, type_args, base) => {
                debug_assert!(uses_id);
                if let Some((enum_id, variant_idx, args, spans)) = named_variant_literal(
                    namespace,
                    fields,
                    type_args,
                    base.as_deref(),
                    *span,
                    v,
                    ctx,
                    state,
                ) {
                    return Some(compile_enum_construction(
                        enum_id,
                        variant_idx,
                        &args,
                        *span,
                        &spans,
                        true,
                        v,
                        ctx,
                        state,
                        output,
                    ));
                }
                Some(compile_struct_literal(
                    namespace,
                    fields,
                    type_args,
                    base.as_deref(),
                    *span,
                    v,
                    ctx,
                    state,
                    output,
                ))
            }
            Self::StructDefault(struct_id, span) => {
                debug_assert!(uses_id);
                Some(compile_struct_default(
                    *struct_id, *span, v, ctx, state, output,
                ))
            }
            Self::Map(kv_pairs, span) => {
                debug_assert!(uses_id);
                let target = state.take_literal_target(self);
                let (mixed_keys, mixed_values) = match &target {
                    Some(DataType::Map(slots)) => (
                        slots.0 == Some(DataType::Unknown),
                        slots.1 == Some(DataType::Unknown),
                    ),
                    _ => (false, false),
                };
                let value_target = match target {
                    Some(DataType::Map(slots)) if !mixed_values => slots.1,
                    _ => {
                        let types: Vec<DataType> = kv_pairs
                            .iter()
                            .map(|(_, _, value, _)| value.infer_type(v, ctx, state))
                            .collect();
                        coerce::merged_number_type(&types)
                    }
                };
                Some(compile_map_literal(
                    kv_pairs,
                    *span,
                    (mixed_keys, mixed_values),
                    value_target.as_ref(),
                    v,
                    ctx,
                    state,
                    output,
                ))
            }
            Self::GetStructField(struct_expr, field, struct_span, field_span) => {
                debug_assert!(uses_id);
                Some(compile_struct_field_access(
                    struct_expr,
                    field,
                    *struct_span,
                    *field_span,
                    v,
                    ctx,
                    state,
                    output,
                ))
            }
            Self::Propagate(operand, span) => {
                debug_assert!(uses_id);
                Some(compile_propagate(
                    operand, *span, tgt_id, v, ctx, state, output,
                ))
            }
            Self::Is(operand, target, operand_span, target_span) => {
                debug_assert!(uses_id);
                Some(
                    type_test::compile_is(
                        operand,
                        target,
                        *operand_span,
                        *target_span,
                        tgt_id,
                        false,
                        v,
                        ctx,
                        state,
                        output,
                    )
                    .0,
                )
            }
            Self::Cast(operand, target, operand_span, target_span) => {
                debug_assert!(uses_id);
                Some(type_test::compile_cast(
                    operand,
                    target,
                    *operand_span,
                    *target_span,
                    tgt_id,
                    v,
                    ctx,
                    state,
                    output,
                ))
            }
            // array[index]
            Self::ArrayGetIndex(array, index, span) => {
                debug_assert!(uses_id);
                Some(compile_array_indexing(
                    array, index, *span, v, ctx, state, output,
                ))
            }
            // array[start..end]
            Self::ArrayGetSlice(array, idx_start, idx_end, span) => {
                debug_assert!(uses_id);
                Some(compile_array_slice(
                    array,
                    idx_start,
                    idx_end.as_deref(),
                    *span,
                    v,
                    ctx,
                    state,
                    output,
                ))
            }
            Self::Mul(l, r, span1, span2) => {
                debug_assert!(uses_id);
                Some(uniform_op2(
                    Instr::MulFloat,
                    &DataType::Float,
                    Instr::MulInt,
                    &DataType::Int,
                    "*",
                    l,
                    r,
                    *span1,
                    *span2,
                    tgt_id,
                    v,
                    ctx,
                    state,
                    output,
                ))
            }
            Self::Div(l, r, span1, span2) => {
                debug_assert!(uses_id);
                Some(compile_div_op(
                    l, r, *span1, *span2, tgt_id, v, ctx, state, output,
                ))
            }
            Self::Add(l, r, span1, span2) => {
                debug_assert!(uses_id);
                Some(compile_add_op(
                    l, r, *span1, *span2, tgt_id, v, ctx, state, output,
                ))
            }
            Self::Sub(l, r, span1, span2) => {
                debug_assert!(uses_id);
                Some(compile_sub_op(
                    l, r, *span1, *span2, tgt_id, v, ctx, state, output,
                ))
            }
            Self::Mod(l, r, span1, span2) => {
                debug_assert!(uses_id);
                Some(compile_mod_op(
                    l, r, *span1, *span2, tgt_id, v, ctx, state, output,
                ))
            }
            Self::Pow(l, r, span1, span2) => {
                debug_assert!(uses_id);
                Some(uniform_op2(
                    Instr::PowFloat,
                    &DataType::Float,
                    Instr::PowInt,
                    &DataType::Int,
                    "^",
                    l,
                    r,
                    *span1,
                    *span2,
                    tgt_id,
                    v,
                    ctx,
                    state,
                    output,
                ))
            }
            Self::BitAnd(l, r, span1, span2) => {
                debug_assert!(uses_id);
                Some(int_op2(
                    Instr::BitAndInt,
                    "&",
                    l,
                    r,
                    *span1,
                    *span2,
                    tgt_id,
                    v,
                    ctx,
                    state,
                    output,
                ))
            }
            Self::BitOr(l, r, span1, span2) => {
                debug_assert!(uses_id);
                Some(int_op2(
                    Instr::BitOrInt,
                    "|",
                    l,
                    r,
                    *span1,
                    *span2,
                    tgt_id,
                    v,
                    ctx,
                    state,
                    output,
                ))
            }
            Self::BitXor(l, r, span1, span2) => {
                debug_assert!(uses_id);
                Some(int_op2(
                    Instr::BitXorInt,
                    "^^",
                    l,
                    r,
                    *span1,
                    *span2,
                    tgt_id,
                    v,
                    ctx,
                    state,
                    output,
                ))
            }
            Self::Shl(l, r, span1, span2) => {
                debug_assert!(uses_id);
                Some(compile_shift_op(
                    Instr::ShlInt,
                    "<<",
                    l,
                    r,
                    *span1,
                    *span2,
                    tgt_id,
                    v,
                    ctx,
                    state,
                    output,
                ))
            }
            Self::Shr(l, r, span1, span2) => {
                debug_assert!(uses_id);
                Some(compile_shift_op(
                    Instr::ShrInt,
                    ">>",
                    l,
                    r,
                    *span1,
                    *span2,
                    tgt_id,
                    v,
                    ctx,
                    state,
                    output,
                ))
            }
            Self::BitNot(l, span1, span2) => {
                debug_assert!(uses_id);
                Some(compile_bit_not_op(
                    l, *span1, *span2, tgt_id, v, ctx, state, output,
                ))
            }
            Self::Eq(l, r, span1, span2) => {
                debug_assert!(uses_id);
                Some(compile_eq_op(
                    l, r, *span1, *span2, tgt_id, v, ctx, state, output,
                ))
            }
            Self::NotEq(l, r, span1, span2) => {
                debug_assert!(uses_id);
                Some(compile_neq_op(
                    l, r, *span1, *span2, tgt_id, v, ctx, state, output,
                ))
            }
            Self::Sup(l, r, span1, span2) => {
                debug_assert!(uses_id);
                Some(compile_cmp_op(
                    Instr::SupFloat,
                    Instr::SupInt,
                    Instr::SupStr,
                    ">",
                    l,
                    r,
                    *span1,
                    *span2,
                    tgt_id,
                    v,
                    ctx,
                    state,
                    output,
                ))
            }
            Self::SupEq(l, r, span1, span2) => {
                debug_assert!(uses_id);
                Some(compile_cmp_op(
                    Instr::SupEqFloat,
                    Instr::SupEqInt,
                    Instr::SupEqStr,
                    ">=",
                    l,
                    r,
                    *span1,
                    *span2,
                    tgt_id,
                    v,
                    ctx,
                    state,
                    output,
                ))
            }
            Self::Inf(l, r, span1, span2) => {
                debug_assert!(uses_id);
                Some(compile_cmp_op(
                    Instr::InfFloat,
                    Instr::InfInt,
                    Instr::InfStr,
                    "<",
                    l,
                    r,
                    *span1,
                    *span2,
                    tgt_id,
                    v,
                    ctx,
                    state,
                    output,
                ))
            }
            Self::InfEq(l, r, span1, span2) => {
                debug_assert!(uses_id);
                Some(compile_cmp_op(
                    Instr::InfEqFloat,
                    Instr::InfEqInt,
                    Instr::InfEqStr,
                    "<=",
                    l,
                    r,
                    *span1,
                    *span2,
                    tgt_id,
                    v,
                    ctx,
                    state,
                    output,
                ))
            }
            Self::BoolAnd(l, r, span1, span2) => {
                debug_assert!(uses_id);
                Some(compile_short_circuit_value(
                    l, r, *span1, *span2, "&&", tgt_id, v, ctx, state, output, false,
                ))
            }
            Self::BoolOr(l, r, span1, span2) => {
                debug_assert!(uses_id);
                Some(compile_short_circuit_value(
                    l, r, *span1, *span2, "||", tgt_id, v, ctx, state, output, false,
                ))
            }
            Self::Neg(l, span1, span2) => {
                debug_assert!(uses_id);
                Some(compile_neg_op(
                    l, *span1, *span2, tgt_id, v, ctx, state, output,
                ))
            }
            Self::BoolNeg(l, span1, span2) => {
                debug_assert!(uses_id);
                Some(compile_bool_neg_op(
                    l, *span1, *span2, tgt_id, v, ctx, state, output,
                ))
            }
            Self::InlineCondition(main_condition, code, _, condition_span) => {
                debug_assert!(uses_id);
                let as_fn_value = matches!(self.infer_type(v, ctx, state), DataType::FnValue(_));
                Some(compile_inline_condition(
                    main_condition,
                    code,
                    *condition_span,
                    v,
                    ctx,
                    state,
                    output,
                    tgt_id,
                    as_fn_value,
                ))
            }
            Self::FunctionCall(args, namespace, markers, args_indexes, type_args) if uses_id => {
                Some(
                    handle_functions(
                        output,
                        v,
                        ctx,
                        state,
                        tgt_id,
                        args,
                        namespace,
                        *markers,
                        args_indexes,
                        type_args,
                    )
                    .unwrap_or_else(|| {
                        if let Some(&id) = state.const_registers.get(&NULL) {
                            id
                        } else {
                            let id = state.registers.len() as u16;
                            state.const_registers.insert(NULL, id);
                            state.push_reg(NULL);
                            id
                        }
                    }),
                )
            }
            Self::CallValue(callee, args, span, args_indexes) if uses_id => Some(
                handle_value_call(
                    output,
                    v,
                    ctx,
                    state,
                    tgt_id,
                    callee,
                    args,
                    *span,
                    args_indexes,
                )
                .unwrap_or_else(|| {
                    if let Some(&id) = state.const_registers.get(&NULL) {
                        id
                    } else {
                        let id = state.registers.len() as u16;
                        state.const_registers.insert(NULL, id);
                        state.push_reg(NULL);
                        id
                    }
                }),
            ),
            Self::AnonymousFunction(_, _, span) => {
                debug_assert!(uses_id);
                let DataType::Fn(fn_id) = self.infer_type(v, ctx, state) else {
                    unsafe { unreachable_unchecked() }
                };
                let fn_id = fn_id as usize;
                let captures = state.fns[fn_id].captures.clone();
                if captures.is_empty() {
                    // A closure that reads nothing around it carries no
                    // environment, so its value is where its body starts and
                    // nothing else. A call that names it never reads the value,
                    // but a position the compiler does not follow, such as an
                    // `any`, holds it.
                    Some(compile_fn_entry_value(fn_id, v, ctx, state, output, tgt_id))
                } else {
                    // The value of a closure that captures is where its body
                    // starts followed by its environment: the cells of the
                    // variables its body reads, in the order the body expects
                    // them. Two closures written in one scope take the same
                    // cells, so what one writes the other reads.
                    let entry_id = state.fn_entry_register(fn_id);
                    let env_id = state.alloc_reg_tgt(tgt_id);
                    output.push(Instr::EmptyFnValue(env_id));
                    output.push(Instr::Push(env_id, entry_id));
                    for (name, _, _) in &captures {
                        let cell_id = capture_cell(name, *span, v, ctx, state, output);
                        output.push(Instr::Push(env_id, cell_id));
                    }
                    Some(env_id)
                }
            }

            // ------------------
            // --- STATEMENTS ---
            // ------------------

            // x[y] = z;
            Self::ArrayModify(array, index, value, index_markers, elem_markers) => {
                debug_assert!(!uses_id);
                compile_array_index_assignment(
                    array,
                    index,
                    value,
                    *index_markers,
                    *elem_markers,
                    v,
                    ctx,
                    state,
                    output,
                );
                None
            }
            Self::SetStructField(
                struct_expr,
                field,
                new_val,
                struct_span,
                field_span,
                value_span,
            ) => {
                debug_assert!(!uses_id);
                compile_struct_field_assignment(
                    struct_expr,
                    field,
                    new_val,
                    *struct_span,
                    *field_span,
                    *value_span,
                    v,
                    ctx,
                    state,
                    output,
                );
                None
            }
            Self::Condition(main_condition, code, _, condition_span) => {
                debug_assert!(!uses_id);
                compile_condition(main_condition, code, *condition_span, v, ctx, state, output);
                None
            }
            Self::WhileBlock(condition, code, condition_span) => {
                debug_assert!(!uses_id);
                compile_while_loop(condition, code, *condition_span, v, ctx, state, output);
                None
            }
            Self::ForLoop(var_name, array, code, span) => {
                debug_assert!(!uses_id);
                compile_for_loop(var_name, array, code, *span, v, ctx, state, output);
                None
            }
            Self::IntForLoop(var_name, start_elem, end_elem, code, span1, span2) => {
                debug_assert!(!uses_id);
                compile_int_for_loop(
                    var_name, start_elem, end_elem, code, *span1, *span2, v, ctx, state, output,
                );
                None
            }
            Self::LoopBlock(code) => {
                debug_assert!(!uses_id);
                compile_loop_block(code, v, ctx, state, output);
                None
            }
            Self::TryCatchBlock(e, err_var, catch_code) => {
                debug_assert!(!uses_id);
                compile_try_catch_block(e, err_var, catch_code, v, ctx, state, output);
                None
            }
            Self::VarDeclare(name, value, annotation) => {
                debug_assert!(!uses_id);
                compile_var_declaration(
                    name,
                    value,
                    annotation.as_deref(),
                    remaining_code,
                    v,
                    ctx,
                    state,
                    output,
                );
                None
            }
            Self::VarAssign(name, value, span, value_span) => {
                debug_assert!(!uses_id);
                compile_var_assignment(name, value, *span, *value_span, v, ctx, state, output);
                None
            }
            Self::StructDeclare(name, fields, span, type_params, defaults) => {
                debug_assert!(!uses_id);
                compile_struct_definition(
                    name,
                    fields,
                    *span,
                    type_params,
                    defaults,
                    ctx,
                    state,
                    output,
                );
                None
            }
            Self::EnumDeclare(name, variants, span, type_params, fields) => {
                debug_assert!(!uses_id);
                compile_enum_definition(name, variants, *span, type_params, fields, ctx, state);
                None
            }
            Self::Match(scrutinee, arms, wildcard, span, true) => {
                debug_assert!(uses_id);
                let as_fn_value = matches!(self.infer_type(v, ctx, state), DataType::FnValue(_));
                let result = state.alloc_reg_tgt(tgt_id);
                compile_match(
                    scrutinee,
                    arms,
                    wildcard.as_deref(),
                    *span,
                    v,
                    ctx,
                    state,
                    output,
                    Some((result, as_fn_value)),
                );
                Some(result)
            }
            Self::Match(scrutinee, arms, wildcard, span, false) => {
                debug_assert!(!uses_id);
                compile_match(
                    scrutinee,
                    arms,
                    wildcard.as_deref(),
                    *span,
                    v,
                    ctx,
                    state,
                    output,
                    None,
                );
                None
            }
            Self::LetPattern(pattern_let) => {
                debug_assert!(!uses_id);
                compile_pattern_let(pattern_let, remaining_code, v, ctx, state, output);
                None
            }
            Self::Else(value, binder, fallback, span) => {
                debug_assert!(uses_id);
                else_match(value, binder.as_ref(), fallback, *span, v, ctx, state).compile_form(
                    v,
                    ctx,
                    state,
                    output,
                    tgt_id,
                    var_assignment,
                    remaining_code,
                    uses_id,
                )
            }
            Self::NamespacedRef(path, span, type_args) => {
                debug_assert!(uses_id);
                if let Some(value) = path_fn_value(path, type_args, *span, ctx, state) {
                    return match value {
                        PathValue::Fn(fn_id) => {
                            Some(compile_fn_entry_value(fn_id, v, ctx, state, output, tgt_id))
                        }
                        PathValue::Const => Self::FunctionCall(
                            Box::from([]),
                            path.clone(),
                            *span,
                            Box::from([]),
                            Box::from([]),
                        )
                        .compile_form(
                            v,
                            ctx,
                            state,
                            output,
                            tgt_id,
                            var_assignment,
                            remaining_code,
                            uses_id,
                        ),
                        PathValue::Wrapped(wrapper) => wrapper.compile_form(
                            v,
                            ctx,
                            state,
                            output,
                            tgt_id,
                            var_assignment,
                            remaining_code,
                            uses_id,
                        ),
                    };
                }
                if !type_args.is_empty() {
                    let (enum_id, variant_idx) =
                        resolve_generic_variant(path, type_args, *span, ctx, state);
                    return Some(compile_enum_construction(
                        enum_id,
                        variant_idx,
                        &[],
                        *span,
                        &[],
                        false,
                        v,
                        ctx,
                        state,
                        output,
                    ));
                }
                if let Some((enum_id, variant_idx)) =
                    variant_constructor(path, &[], *span, v, ctx, state)
                {
                    Some(compile_enum_construction(
                        enum_id,
                        variant_idx,
                        &[],
                        *span,
                        &[],
                        false,
                        v,
                        ctx,
                        state,
                        output,
                    ))
                } else {
                    crate::compiler::type_system::error_unknown_namespaced_ref(
                        path, *span, ctx, state,
                    );
                }
            }
            Self::CallValue(callee, args, span, args_indexes) if !uses_id => {
                let output_id = handle_value_call(
                    output,
                    v,
                    ctx,
                    state,
                    tgt_id,
                    callee,
                    args,
                    *span,
                    args_indexes,
                );
                if let Some(id) = output_id {
                    state.free_reg(id, v);
                }
                None
            }
            Self::FunctionCall(args, namespace, markers, args_indexes, type_args) if !uses_id => {
                let output_id = handle_functions(
                    output,
                    v,
                    ctx,
                    state,
                    tgt_id,
                    args,
                    namespace,
                    *markers,
                    args_indexes,
                    type_args,
                );
                if let Some(id) = output_id {
                    state.free_reg(id, v);
                }
                None
            }
            Self::ObjFunctionCall(
                obj,
                args,
                namespace,
                obj_span,
                fn_span,
                args_indexes,
                type_args,
            ) if !uses_id => {
                let output_id = handle_method_calls(
                    output,
                    v,
                    ctx,
                    state,
                    tgt_id,
                    obj,
                    args,
                    namespace,
                    *obj_span,
                    *fn_span,
                    args_indexes,
                    type_args,
                );
                if let Some(id) = output_id {
                    state.free_reg(id, v);
                }
                None
            }
            Self::ObjFunctionCall(
                obj,
                args,
                namespace,
                obj_span,
                fn_span,
                args_indexes,
                type_args,
            ) if uses_id => Some(
                handle_method_calls(
                    output,
                    v,
                    ctx,
                    state,
                    tgt_id,
                    obj,
                    args,
                    namespace,
                    *obj_span,
                    *fn_span,
                    args_indexes,
                    type_args,
                )
                .unwrap_or_else(|| {
                    if let Some(&id) = state.const_registers.get(&NULL) {
                        id
                    } else {
                        let id = state.registers.len() as u16;
                        state.const_registers.insert(NULL, id);
                        state.push_reg(NULL);
                        id
                    }
                }),
            ),
            Self::FunctionDecl(
                fn_name,
                fn_args,
                fn_code,
                span,
                return_type,
                type_params,
                defaults,
            ) => {
                debug_assert!(!uses_id);
                compile_function_definition(
                    fn_name,
                    fn_args,
                    fn_code,
                    *span,
                    return_type.as_deref(),
                    type_params,
                    defaults,
                    v,
                    ctx,
                    state,
                    output,
                );
                None
            }
            Self::ReturnVal(return_value) => {
                debug_assert!(!uses_id);
                compile_return(return_value.as_ref().as_ref(), v, ctx, state, output);
                None
            }
            Self::Break => {
                debug_assert!(!uses_id);
                compile_loop_break(ctx, output);
                None
            }
            Self::Continue => {
                debug_assert!(!uses_id);
                compile_loop_continue(ctx, output);
                None
            }
            // A block used as a value: its statements, then its last
            // expression into the result.
            Self::EvalBlock(code) if uses_id => {
                let as_fn_value = matches!(self.infer_type(v, ctx, state), DataType::FnValue(_));
                let result = state.alloc_reg_tgt(tgt_id);
                compile_inline_condition_branch(code, v, ctx, state, output, result, as_fn_value);
                Some(result)
            }
            Self::EvalBlock(code) => {
                compile_eval_block(code, v, ctx, state, output);
                None
            }
            // The closure after a call whose callee takes its arguments in
            // order is its last one.
            Self::NamedArg(name, value, _) if name == TRAILING_ARG => value.compile_form(
                v,
                ctx,
                state,
                output,
                tgt_id,
                var_assignment,
                remaining_code,
                uses_id,
            ),
            Self::NamedArg(name, _, span) => {
                call_args::error_named_argument_unexpected(name, *span, ctx.file_idx, state.sources)
            }
            Self::DefaultArg(id, _) => {
                // A default compiles in the file that declared it, where no
                // variable of the call's scope is visible.
                let (file_idx, value, _) = state.generics.arg_default(*id).clone();
                let mut scope: Vec<Variable> = Vec::new();
                value.compile_form(
                    &mut scope,
                    Ctx { file_idx, ..ctx },
                    state,
                    output,
                    tgt_id,
                    var_assignment,
                    &[],
                    uses_id,
                )
            }
            _ => unsafe { unreachable_unchecked() },
        }
    }
}

#[cfg(target_arch = "aarch64")]
const ARCH_SUFFIX: &str = "-aarch64";
#[cfg(target_arch = "x86_64")]
const ARCH_SUFFIX: &str = "-x86_64";
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const ARCH_SUFFIX: &str = "";

#[derive(Debug, Copy, Clone)]
pub enum SymbolKind {
    Fn(u16),
    Struct(u16),
    Enum(u16),
    /// A generic `struct` or `enum` declaration, by its index in
    /// `Generics::templates`. It names no type of its own: each set of type
    /// arguments it is applied to becomes an ordinary struct or enum. The
    /// symbol is what makes `g::Slot<int>` reach the `Slot` the module behind
    /// `g` declares rather than whichever module declared that name last.
    Template(u32),
    /// An attribute a `host` block declares, by its index in
    /// `PendingAttributes::decls`.
    Attribute(u16),
}

/// Whether two symbols are the same underlying definition (same kind, same
/// id in the global fn/struct/enum/template tables).
const fn symbol_ids_equal(a: SymbolKind, b: SymbolKind) -> bool {
    match (a, b) {
        (SymbolKind::Fn(x), SymbolKind::Fn(y))
        | (SymbolKind::Struct(x), SymbolKind::Struct(y))
        | (SymbolKind::Enum(x), SymbolKind::Enum(y))
        | (SymbolKind::Attribute(x), SymbolKind::Attribute(y)) => x == y,
        (SymbolKind::Template(x), SymbolKind::Template(y)) => x == y,
        _ => false,
    }
}

#[derive(Debug, Clone, Default)]
pub struct Namespace {
    pub symbols: Vec<(SmolStr, SymbolKind)>,
    pub children: Vec<(SmolStr, Self)>,
    /// For a module bound by an import, the file it was read from, which is
    /// what makes two bindings of one name the same module or two different
    /// ones. Empty for a file's own scope and a `host` block.
    pub file: SmolStr,
    /// For a module bound by an import, its path as the import wrote it
    /// (`std/json`, `./geometry.cdl`), for a message to name it by.
    pub import_path: SmolStr,
    /// The macros the module offers: the ones it declares and the ones its
    /// `export import`s name. The parser expands them; an import list may
    /// name one.
    pub macros: Vec<SmolStr>,
}

/// The scope of every file in the program, keyed by its index in `sources`.
///
/// A name written in a file resolves in that file's scope, whether it is
/// written in a signature or in a function body: the file's own declarations,
/// the symbols its bare imports merged in, and the modules it bound with `as`.
/// A module imported under an alias therefore still sees its own declarations
/// while its bodies compile, which the file that imported it does not.
///
/// File 0 is the entry file. Its scope is the program's outward surface: what
/// an embedding host can call and what the artifact exporter writes entry
/// points for.
#[derive(Debug, Clone, Default)]
pub struct FileNamespaces {
    files: FxHashMap<u16, Namespace>,
    /// Handed out for a file index no source was parsed for, so a lookup
    /// against one reports an unknown name instead of panicking.
    empty: Namespace,
    /// The files that are standard library modules, which are the only ones
    /// whose bodies reach the native primitives the library is written on.
    std_files: Vec<u16>,
    /// The files a library import reached: standard library modules,
    /// packages, and the files those import. The rest are the program's own.
    library_files: Vec<u16>,
}

impl FileNamespaces {
    /// Records that `file_idx` is a standard library module.
    pub fn mark_std(&mut self, file_idx: u16) {
        self.std_files.push(file_idx);
        self.mark_library(file_idx);
    }
    /// Records that `file_idx` was reached through a library import, or from
    /// a file that was.
    pub fn mark_library(&mut self, file_idx: u16) {
        if !self.library_files.contains(&file_idx) {
            self.library_files.push(file_idx);
        }
    }
    /// Whether `file_idx` belongs to a library rather than to the program:
    /// see [`FileNamespaces::mark_library`].
    #[must_use]
    pub fn is_library(&self, file_idx: u16) -> bool {
        self.library_files.contains(&file_idx)
    }
    /// Whether `file_idx` is a standard library module.
    #[must_use]
    pub fn is_std(&self, file_idx: u16) -> bool {
        self.std_files.contains(&file_idx)
    }
    pub fn insert(&mut self, file_idx: u16, namespace: Namespace) {
        self.files.insert(file_idx, namespace);
    }
    #[must_use]
    pub fn get(&self, file_idx: u16) -> &Namespace {
        self.files.get(&file_idx).unwrap_or(&self.empty)
    }
    pub fn get_mut(&mut self, file_idx: u16) -> &mut Namespace {
        self.files.entry(file_idx).or_default()
    }
    /// The entry file's scope.
    #[must_use]
    pub fn root(&self) -> &Namespace {
        self.get(0)
    }
    /// The symbol count of every file's scope, so a compile attempt that
    /// declares into one can be undone with [`FileNamespaces::rollback_to`].
    ///
    /// Every file is captured, not only the entry one: a compile writes into
    /// the scope of the file the body it is compiling was written in. A
    /// parameter inferred to be a function is declared in the scope the callee
    /// was written in, and a `let` bound to a function in the scope of the
    /// file the `let` sits in, so a call that reaches into an imported module
    /// grows that module's scope. Both declarations remove themselves once the
    /// body they belong to is compiled, which is why only an attempt that
    /// aborts partway leaves one behind.
    ///
    /// A namespace's children are not captured: one is pushed only where an
    /// import is parsed, and that happens before any of this state can be
    /// rolled back.
    #[must_use]
    pub fn checkpoint(&self) -> FileNamespacesCheckpoint {
        FileNamespacesCheckpoint {
            symbols: self
                .files
                .iter()
                .map(|(file_idx, namespace)| (*file_idx, namespace.symbols.len()))
                .collect(),
        }
    }
    /// Truncates every file's scope back to `checkpoint`.
    ///
    /// A file the checkpoint does not name had no symbols of its own to keep:
    /// a lookup against a file index nothing was parsed for creates its entry,
    /// empty, on demand.
    pub fn rollback_to(&mut self, checkpoint: &FileNamespacesCheckpoint) {
        for (file_idx, namespace) in &mut self.files {
            let len = checkpoint.symbols.get(file_idx).copied().unwrap_or(0);
            namespace.symbols.truncate(len);
        }
    }
}

/// A checkpoint of the per-file scopes, taken by [`FileNamespaces::checkpoint`]
/// and undone by [`FileNamespaces::rollback_to`].
#[derive(Debug, Clone, Default)]
pub struct FileNamespacesCheckpoint {
    symbols: FxHashMap<u16, usize>,
}

impl Namespace {
    pub fn fns(&self) -> impl Iterator<Item = &(SmolStr, SymbolKind)> {
        self.symbols
            .iter()
            .filter(|(_, kind)| matches!(kind, SymbolKind::Fn(_)))
    }
    pub fn structs(&self) -> impl Iterator<Item = &(SmolStr, SymbolKind)> {
        self.symbols
            .iter()
            .filter(|(_, kind)| matches!(kind, SymbolKind::Struct(_)))
    }
    /// Resolves a function id by name (with an optional module path). Returns
    /// `None` both when `path` names no namespace and when the namespace it
    /// names declares no such function; raising is left to the caller, which
    /// is the only place that knows whether another resolution can still
    /// match. A call into a `host` or `dylib` namespace is one that can: those
    /// functions are declared in `State::dyn_libs` and never appear in this
    /// tree.
    #[must_use]
    pub fn find_function(&self, path: &[SmolStr], function_name: &str) -> Option<usize> {
        self.resolve(path)?.symbols.iter().find_map(|(name, kind)| {
            if name.as_str() == function_name
                && let SymbolKind::Fn(fn_id) = kind
            {
                Some(*fn_id as usize)
            } else {
                None
            }
        })
    }
    #[must_use]
    pub fn find_struct(
        &self,
        path: &[SmolStr],
        struct_name: &str,
        span: Span,
        file_idx: u16,
        sources: &[Source],
    ) -> Option<usize> {
        self.walk_to_namespace(path, span, file_idx, sources)
            .symbols
            .iter()
            .find_map(|(name, kind)| {
                if name.as_str() == struct_name
                    && let SymbolKind::Struct(struct_id) = kind
                {
                    Some(*struct_id as usize)
                } else {
                    None
                }
            })
    }
    /// Resolves an enum type id by name (with an optional module path). Returns
    /// `None` when no enum by that name exists in the resolved namespace; never
    /// raises a compile error itself so it can be used for speculative
    /// enum-variant resolution against otherwise-unknown call/reference paths.
    #[must_use]
    pub fn find_enum(&self, path: &[SmolStr], enum_name: &str) -> Option<usize> {
        self.resolve(path)?.symbols.iter().find_map(|(name, kind)| {
            if name.as_str() == enum_name
                && let SymbolKind::Enum(enum_id) = kind
            {
                Some(*enum_id as usize)
            } else {
                None
            }
        })
    }
    /// Resolves a generic declaration by name (with an optional module path)
    /// to its index in `Generics::templates`. Returns `None` when the path
    /// names no namespace or the namespace it names declares no generic type
    /// by that name; the caller decides whether another resolution can still
    /// match.
    #[must_use]
    pub fn find_template(&self, path: &[SmolStr], type_name: &str) -> Option<usize> {
        self.resolve(path)?.symbols.iter().find_map(|(name, kind)| {
            if name.as_str() == type_name
                && let SymbolKind::Template(idx) = kind
            {
                Some(*idx as usize)
            } else {
                None
            }
        })
    }
    /// The attribute this namespace declares under `name`, by its declaration
    /// index.
    #[must_use]
    pub fn find_attribute(&self, name: &str) -> Option<usize> {
        self.symbols.iter().find_map(|(n, kind)| {
            if n.as_str() == name {
                kind.attribute()
            } else {
                None
            }
        })
    }
    /// The namespace `path` names, or `None` when any segment of it is not
    /// declared. Resolution alone is not an error: a path can also name a
    /// `host` or `dylib` namespace, which lives in `State::dyn_libs`.
    #[must_use]
    pub fn resolve(&self, path: &[SmolStr]) -> Option<&Self> {
        let mut current = self;
        for sub in path {
            current = &current.children.iter().find(|(name, _)| name == sub)?.1;
        }
        Some(current)
    }
    /// The namespace `path` names, for a caller that has nowhere else to look:
    /// an unresolvable path ends the compile with the unknown-namespace error.
    #[must_use]
    pub fn walk_to_namespace(
        &self,
        path: &[SmolStr],
        span: Span,
        file_idx: u16,
        sources: &[Source],
    ) -> &Self {
        match self.resolve(path) {
            Some(namespace) => namespace,
            None => error_unknown_namespace(path, span, self, file_idx, sources),
        }
    }
}

/// The key a loaded module is remembered under, so a module two files reach is
/// parsed once and its functions, structs and enums are registered once.
///
/// Two imports of one file can spell its path differently: a library or package
/// import resolves through the library directory (`import "strutil";`) while a
/// source-relative one resolves next to the importing file (`import
/// "../src/main.cdl";`), and either can arrive through a symbolic link or a
/// `..`. Resolving both to the same real path is what makes the two spellings
/// one module. A path with no real file behind it is kept as written, so the
/// error that follows names the place that was tried.
fn loaded_file_key(path: PathBuf) -> PathBuf {
    real_path(&path).unwrap_or(path)
}

/// The real path of the file at `path`, failing when there is none.
#[cfg(not(target_os = "emscripten"))]
fn real_path(path: &Path) -> std::io::Result<PathBuf> {
    path.canonicalize()
}

/// The real path of the file at `path`, failing when there is none.
///
/// Emscripten's in-memory file system holds no symbolic links a program's
/// files arrive through, and resolving a path the way `canonicalize` does
/// asks it about one component at a time, a call into JavaScript each. Making
/// the path absolute and dropping its `.` and `..` lands on the same file.
#[cfg(target_os = "emscripten")]
fn real_path(path: &Path) -> std::io::Result<PathBuf> {
    use std::path::Component;
    std::fs::metadata(path)?;
    let mut real = PathBuf::new();
    for component in std::path::absolute(path)?.components() {
        match component {
            Component::ParentDir => {
                real.pop();
            }
            Component::CurDir => {}
            other => real.push(other),
        }
    }
    Ok(real)
}

/// The standard library modules every program has without an import.
///
/// They hold the methods of the builtin types and the `Option` and `Result`
/// enums, each named by the path a library import resolves (`std/list.cdl`).
/// They load after the program's own files, so a program that declares its own
/// `Option`, a variant called `Some` or a method of the same name finds its own
/// first. A method nothing calls is never compiled, so a program pays for the
/// ones it uses.
pub const PRELUDE_MODULES: [&str; 6] = [
    "std/option.cdl",
    "std/result.cdl",
    "std/list.cdl",
    "std/string.cdl",
    "std/map.cdl",
    "std/range.cdl",
];

/// The source of a standard library module the compiler carries, by the path
/// a library import resolves to (`std/list.cdl`).
///
/// Every build carries the prelude, so a program compiles the same with or
/// without a library directory beside the toolchain. The browser build also
/// carries the modules whose native half the runtime provides itself; see
/// [`candela_vm::intrinsics`].
fn embedded_std_module(path: &str) -> Option<&'static str> {
    match path {
        "std/option.cdl" => Some(include_str!("../../libs/std/option.cdl")),
        "std/result.cdl" => Some(include_str!("../../libs/std/result.cdl")),
        "std/list.cdl" => Some(include_str!("../../libs/std/list.cdl")),
        "std/string.cdl" => Some(include_str!("../../libs/std/string.cdl")),
        "std/map.cdl" => Some(include_str!("../../libs/std/map.cdl")),
        "std/range.cdl" => Some(include_str!("../../libs/std/range.cdl")),
        #[cfg(target_arch = "wasm32")]
        "std/math.cdl" => Some(include_str!("../../libs/std/math.cdl")),
        #[cfg(target_arch = "wasm32")]
        "std/time.cdl" => Some(include_str!("../../libs/std/time.cdl")),
        #[cfg(target_arch = "wasm32")]
        "std/random.cdl" => Some(include_str!("../../libs/std/random.cdl")),
        #[cfg(target_arch = "wasm32")]
        "std/hash.cdl" => Some(include_str!("../../libs/std/hash.cdl")),
        #[cfg(target_arch = "wasm32")]
        "std/assert.cdl" => Some(include_str!("../../libs/std/assert.cdl")),
        #[cfg(target_arch = "wasm32")]
        "std/cli.cdl" => Some(include_str!("../../libs/std/cli.cdl")),
        #[cfg(target_arch = "wasm32")]
        "std/csv.cdl" => Some(include_str!("../../libs/std/csv.cdl")),
        #[cfg(target_arch = "wasm32")]
        "std/term.cdl" => Some(include_str!("../../libs/std/term.cdl")),
        #[cfg(target_arch = "wasm32")]
        "std/encoding.cdl" => Some(include_str!("../../libs/std/encoding.cdl")),
        #[cfg(target_arch = "wasm32")]
        "std/event.cdl" => Some(include_str!("../../libs/std/event.cdl")),
        #[cfg(target_arch = "wasm32")]
        "std/json.cdl" => Some(include_str!("../../libs/std/json.cdl")),
        #[cfg(target_arch = "wasm32")]
        "std/os.cdl" => Some(include_str!("../../libs/std/os.cdl")),
        #[cfg(target_arch = "wasm32")]
        "std/path.cdl" => Some(include_str!("../../libs/std/path.cdl")),
        #[cfg(target_arch = "wasm32")]
        "std/set.cdl" => Some(include_str!("../../libs/std/set.cdl")),
        _ => None,
    }
}

/// Where a library import reads from, and its text when the compiler carries
/// it rather than reading it from disk.
///
/// A module the compiler carries is always read from the compiler, keyed by its
/// library path, so the prelude and an explicit `import "std/option";` reach
/// one module, and the prelude a program gets is the one the compiler was
/// built with whatever library directory sits beside it. Anything else reads
/// from the library directory. `None` when neither has it.
fn library_module(
    path: &str,
    resolver: &ImportResolver,
) -> Option<(PathBuf, Option<&'static str>)> {
    if let Some(text) = embedded_std_module(path) {
        return Some((PathBuf::from(path), Some(text)));
    }
    // A browser has no files to read; an Emscripten build does.
    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    return resolver
        .library_path(path)
        .map(|on_disk| (loaded_file_key(on_disk), None));
    #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
    {
        let _ = resolver;
        None
    }
}

thread_local! {
    /// The file being parsed, which a relative import's macros are looked up
    /// beside.
    static PARSING: RefCell<PathBuf> = const { RefCell::new(PathBuf::new()) };
    /// The macros of each module read so far in this compile, by its path. A
    /// module being read is in here with none, so an import cycle ends.
    static MODULE_MACROS: RefCell<FxHashMap<PathBuf, Rc<[Rc<MacroDef>]>>> =
        RefCell::new(FxHashMap::default());
}

/// Parses `src`, the file at `path`, with relative imports' macros looked up
/// beside it.
fn parse_at(path: &Path, src: &Source) -> parser::ParsedFile {
    let previous = PARSING.with(|p| p.replace(path.to_path_buf()));
    let parsed = parser::parse(&src.contents, src);
    PARSING.with(|p| *p.borrow_mut() = previous);
    parsed
}

/// The file an import names and its text, found the way the import itself
/// resolves it, or `None` when it cannot be read; the import reports that.
fn import_text(
    path: &str,
    is_logical: bool,
    importer: &Path,
    resolver: &ImportResolver,
) -> Option<(PathBuf, SmolStr, String)> {
    let library = library_module(path, resolver);
    let carried_text = |file: &Path| {
        library
            .as_ref()
            .filter(|(at, _)| at == file)
            .and_then(|(_, text)| *text)
    };
    let file = if is_logical {
        library.as_ref()?.0.clone()
    } else {
        let beside = importer
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(path);
        real_path(&beside)
            .ok()
            .or_else(|| library.as_ref().map(|(at, _)| at.clone()))?
    };
    if let Some(text) = carried_text(&file) {
        return Some((
            file,
            carried_module_filename(path, resolver),
            String::from(text),
        ));
    }
    #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
    return None;
    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    {
        let text = match resolver.overlay(&file) {
            Some(text) => String::from(text),
            None => std::fs::read_to_string(&file).ok()?,
        };
        let name = SmolStr::from(file.to_string_lossy().as_ref());
        Some((file, name, text))
    }
}

/// Installs, for the compile about to run, how a file's imports reach the
/// macros their modules declare.
fn install_macro_loader(resolver: &ImportResolver) -> macros::LoaderGuard {
    MODULE_MACROS.with(|m| m.borrow_mut().clear());
    let resolver = resolver.clone();
    macros::install_loader(Rc::new(move |path: &str, is_logical: bool| {
        let importer = PARSING.with(|p| p.borrow().clone());
        let (file, filename, text) = import_text(path, is_logical, &importer, &resolver)?;
        if let Some(known) = MODULE_MACROS.with(|m| m.borrow().get(&file).cloned()) {
            return Some(known);
        }
        // A module that writes neither `macro` nor `export` declares no macro
        // and passes none on, so it is not read twice.
        if !text.contains("macro") && !text.contains("export") {
            return Some(Rc::from([]));
        }
        MODULE_MACROS.with(|m| m.borrow_mut().insert(file.clone(), Rc::from([])));
        let src = Source {
            filename,
            contents: text,
        };
        let previous = PARSING.with(|p| p.replace(file.clone()));
        let offered: Rc<[Rc<MacroDef>]> = parser::module_macros(&src).into();
        PARSING.with(|p| *p.borrow_mut() = previous);
        MODULE_MACROS.with(|m| m.borrow_mut().insert(file, Rc::clone(&offered)));
        Some(offered)
    }))
}

/// The name a module the compiler carries is reported under: the file of that
/// name in the library directory when there is one, so a report and an
/// editor's go-to-definition point at a file that exists, and its library path
/// otherwise.
fn carried_module_filename(path: &str, resolver: &ImportResolver) -> SmolStr {
    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    if let Some(on_disk) = resolver.library_path(path).filter(|p| p.is_file())
        && let Some(name) = loaded_file_key(on_disk).to_str()
    {
        return SmolStr::from(name);
    }
    #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
    let _ = resolver;
    SmolStr::from(path)
}

/// The places an import was looked for, for the error that says it was found in
/// none of them.
///
/// `chosen` is where resolution settled and `library` is the library or package
/// path, which is the same file when the import is a library one and a second
/// place to name when it is a file import that fell back.
fn tried_paths(chosen: &Path, library: Option<&Path>) -> Vec<PathBuf> {
    let mut tried = vec![chosen.to_path_buf()];
    if let Some(library) = library
        && library != chosen
    {
        tried.push(library.to_path_buf());
    }
    tried
}

/// Loads the [`PRELUDE_MODULES`], so their methods and enums need no import.
///
/// Each module is the compiler's own copy, registered under the key an import
/// of it resolves to, so a program that also imports one by name reaches the
/// same module. The modules declare impl blocks and generic enums, which every file
/// reaches by name, so nothing is merged into any file's scope.
fn load_prelude(
    attrs: &mut PendingAttributes,
    fns: &mut Vec<Function>,
    structs: &mut Vec<Struct>,
    enums: &mut Vec<EnumType>,
    dynamic_libs: &mut Vec<Dynamiclib>,
    sources: &mut Vec<Source>,
    files: &mut FxHashMap<PathBuf, Namespace>,
    file_namespaces: &mut FileNamespaces,
    pending_structs: &mut Vec<(u16, u16, Box<[(SmolStr, TypeExpr, Span)]>)>,
    pending_enums: &mut PendingEnums,
    pending_fns: &mut PendingFns,
    pending_dylibs: &mut Vec<PendingDylib>,
    pending_host: &mut Vec<(u16, u16, Box<[ForeignFn]>, SmolStr, Span)>,
    generics: &mut Generics,
    resolver: &ImportResolver,
) {
    for rel in PRELUDE_MODULES {
        let (Some((path, _)), Some(text)) =
            (library_module(rel, resolver), embedded_std_module(rel))
        else {
            continue;
        };
        if files.contains_key(&path) {
            continue;
        }
        let child_src_idx = sources.len() as u16;
        sources.push(Source {
            filename: carried_module_filename(rel, resolver),
            contents: String::from(text),
        });
        let parsed = parse_at(&path, sources.last().unwrap());
        generics.add_impls(parsed.impls, child_src_idx);

        let mut child_namespace = Namespace::default();
        parse_toplevel(
            parsed.code,
            parsed.attributes,
            &parsed.consts,
            &parsed.macros,
            attrs,
            &path,
            child_src_idx,
            fns,
            structs,
            enums,
            dynamic_libs,
            sources,
            &mut child_namespace,
            files,
            file_namespaces,
            pending_structs,
            pending_enums,
            pending_fns,
            pending_dylibs,
            pending_host,
            generics,
            resolver,
        );
        // A struct the prelude declares is reached by its bare name from
        // every file that declares none of its own.
        for (name, kind) in &child_namespace.symbols {
            if let SymbolKind::Struct(id) = kind {
                generics.add_prelude_struct(name.clone(), *id);
            }
        }
        file_namespaces.insert(child_src_idx, child_namespace);
        file_namespaces.mark_std(child_src_idx);
        generics.mark_prelude_file(child_src_idx);
    }
}

/// Opens the library a bare logical import (`dylib "z"`) names. `filename` is
/// that name in this platform's convention (`resolve_library_filename`'s
/// output), and `dirs` are the directories it is looked for in, in order.
///
/// A bare filename handed to the OS loader (`dlopen` on Linux/macOS) is
/// resolved only through the system search path (the run-path,
/// `LD_LIBRARY_PATH`, `ld.so.cache`, `/lib`, `/usr/lib`), never the current
/// directory or the importing file's directory. Windows' `LoadLibraryA`
/// differs: it also searches the application directory and the current
/// directory by default. A library built to sit next to the `.cdl` file
/// (rather than installed as a system library) therefore loads on Windows but
/// silently fails on Linux/macOS.
///
/// To match Windows' default search order, the name is tried, in order: under
/// each directory in `dirs`, then in the current directory, and only then
/// handed to the OS loader bare, so genuine system libraries (`z`, `m`,
/// `sqlite3`) still resolve exactly as before.
#[cfg(not(target_arch = "wasm32"))]
fn open_logical_dylib(dirs: &[&Path], filename: &str) -> Option<Library> {
    let mut candidates: Vec<PathBuf> = Vec::with_capacity(dirs.len() + 1);
    for dir in dirs {
        let candidate = dir.join(filename);
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    let cwd_candidate = Path::new(".").join(filename);
    if !candidates.contains(&cwd_candidate) {
        candidates.push(cwd_candidate);
    }
    for candidate in &candidates {
        if let Ok(lib) = unsafe { Library::new(candidate) } {
            return Some(lib);
        }
    }
    unsafe { Library::new(filename) }.ok()
}

/// Whether a value of type `ty` has a C shape a `dylib` call can pass or
/// return: an `int`, a `float`, a `string`, an array, `null` for a function
/// that returns nothing, or a struct whose fields all have one. `depth` stops a
/// struct that holds itself from recursing without end.
fn has_c_representation(ty: &DataType, structs: &[Struct], depth: usize) -> bool {
    match ty {
        DataType::Int
        | DataType::Float
        | DataType::String
        | DataType::Array(_)
        | DataType::Null => true,
        DataType::Struct(id) => {
            depth < structs.len()
                && structs.get(*id as usize).is_some_and(|s| {
                    s.fields
                        .iter()
                        .all(|(_, field, _)| has_c_representation(field, structs, depth + 1))
                })
        }
        _ => false,
    }
}

/// Whether a type is, or holds, a function, which no host binding carries.
fn holds_function_type(ty: &DataType, structs: &[Struct], depth: usize) -> bool {
    match ty {
        DataType::Fn(_) | DataType::FnValue(_) => true,
        DataType::Array(Some(element)) => holds_function_type(element, structs, depth),
        DataType::Map(entry) => [&entry.0, &entry.1]
            .into_iter()
            .flatten()
            .any(|t| holds_function_type(t, structs, depth)),
        DataType::Union(members) => members
            .iter()
            .any(|t| holds_function_type(t, structs, depth)),
        DataType::Struct(id) => {
            depth < structs.len()
                && structs.get(*id as usize).is_some_and(|s| {
                    s.fields
                        .iter()
                        .any(|(_, field, _)| holds_function_type(field, structs, depth + 1))
                })
        }
        _ => false,
    }
}

/// The namespace a `dylib` block's functions live under: a logical name as
/// written (`z`), and for a path the file's name without its directory or
/// extension (`../native/mylib` is `mylib`).
#[cfg(not(target_arch = "wasm32"))]
fn dylib_namespace(spec: &str, is_logical: bool) -> SmolStr {
    if is_logical {
        return SmolStr::from(spec);
    }
    Path::new(spec)
        .file_prefix()
        .and_then(|s| s.to_str())
        .unwrap_or(spec)
        .to_smolstr()
}

/// Opens the library a path import (`dylib "../native/mylib"`) names, and
/// returns the namespace name its functions live under.
///
/// A relative path is tried under each directory in `dirs`, in order; an
/// absolute one goes straight to the loader. The namespace comes from the last
/// component of the path either way, so where the file was found does not
/// change how the program calls into it.
#[cfg(not(target_arch = "wasm32"))]
fn open_path_dylib(dirs: &[&Path], spec: &str) -> (Option<Library>, SmolStr) {
    let name = dylib_namespace(spec, false);

    if Path::new(spec).is_absolute() {
        return (open_library_path(spec), name);
    }
    for dir in dirs {
        if let Some(lib) = open_library_path(dir.join(spec).to_string_lossy().as_ref()) {
            return (Some(lib), name);
        }
    }
    (None, name)
}

/// The spec to record for a library the standard library names, relative to the
/// `libs` directory, and `None` for every other `dylib` import.
///
/// A std module reaches its C library by a path from its own source file
/// (`../std_src/math/math`), and an artifact carries no source tree to resolve
/// that against. Recording the path from `libs` instead is what lets
/// `candela-vm` find the file through the toolchain. Both ends have to sit
/// under the library directory: the module doing the import, and the library it
/// names.
#[cfg(not(target_arch = "wasm32"))]
fn std_library_spec(lib_dir: Option<&Path>, file_path: &Path, spec: &str) -> Option<SmolStr> {
    let lib_dir = lib_dir?.canonicalize().ok()?;
    if !file_path.canonicalize().ok()?.starts_with(&lib_dir) {
        return None;
    }
    let target = file_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(spec);
    // The spec leaves the platform extension off, so the file is not there to
    // canonicalize; its directory is.
    let relative = target
        .parent()?
        .canonicalize()
        .ok()?
        .strip_prefix(&lib_dir)
        .ok()?
        .join(target.file_name()?);
    // Written with forward slashes, so an artifact built on Windows names the
    // same file on Linux.
    let mut recorded = String::new();
    for part in relative.components() {
        if !recorded.is_empty() {
            recorded.push('/');
        }
        recorded.push_str(part.as_os_str().to_str()?);
    }
    Some(SmolStr::from(recorded))
}

/// Opens the library file `base` stands for.
///
/// A path that already carries an extension is used as written. One without
/// picks up an architecture-specific build when it sits beside it
/// (`mylib-x86_64.so`), so a single directory can hold builds for several
/// architectures, and otherwise gets this platform's extension.
#[cfg(not(target_arch = "wasm32"))]
fn open_library_path(base: &str) -> Option<Library> {
    let resolved = if Path::new(base).extension().is_none() {
        let arch_path = format!(
            "{base}{ARCH_SUFFIX}.{}",
            TargetOs::CURRENT.dynamic_lib_extension()
        );
        if Path::new(&arch_path).exists() {
            arch_path
        } else {
            resolve_library_filename(base, TargetOs::CURRENT)
        }
    } else {
        base.to_owned()
    };
    unsafe { Library::new(&resolved) }.ok()
}

/// Recursively collects functions, dyn libs, and imported files
/// Deferred enum-payload resolution: `(enum_id, src_file_idx, variants)`, filled
/// in `resolve_types` after every type name is registered, so an enum payload
/// may reference a type declared later.
type PendingEnums = Vec<(u16, u16, Box<[(SmolStr, Box<[TypeExpr]>, Span)]>)>;
/// Deferred function-signature resolution: `(fn_id, src_file_idx, args,
/// return_type, type_params)`, resolved in `resolve_types` once every type name
/// is registered.
type PendingFns = Vec<(
    u16,
    u16,
    Box<[(SmolStr, Option<TypeExpr>)]>,
    ReturnAnnotation,
    TypeParams,
)>;

/// Declares everything `code` defines into `namespace`, parsing each file it
/// imports the same way.
///
/// Registering the finished scope in `file_namespaces` is the caller's: an
/// imported file's scope is bound into the importer as well, while the entry
/// file's is needed nowhere else and can be handed over whole.
/// Registers the structs a `host "ns" { ... }` block declares. Each is named
/// behind the block's namespace, `ns::Name`, the way the block's functions are
/// called, and its type is registered under that name.
fn declare_host_structs(
    host_namespace: &SmolStr,
    host_structs: Box<[Expr]>,
    src_file_idx: u16,
    structs: &mut Vec<Struct>,
    namespace: &mut Namespace,
    pending_structs: &mut Vec<(u16, u16, Box<[(SmolStr, TypeExpr, Span)]>)>,
    generics: &mut Generics,
) {
    if host_structs.is_empty() {
        return;
    }
    let local: Vec<SmolStr> = host_structs
        .iter()
        .filter_map(|decl| match decl {
            Expr::StructDeclare(name, ..) => Some(name.clone()),
            _ => None,
        })
        .collect();
    let child = if let Some(idx) = namespace
        .children
        .iter()
        .position(|(name, _)| name == host_namespace)
    {
        idx
    } else {
        namespace
            .children
            .push((host_namespace.clone(), Namespace::default()));
        namespace.children.len() - 1
    };
    for decl in host_structs {
        let Expr::StructDeclare(name, fields, span, _, defaults) = decl else {
            continue;
        };
        let struct_id = structs.len() as u16;
        structs.push(Struct {
            name: format_args!("{host_namespace}::{name}").to_smolstr(),
            fields: Box::from([]),
            id: struct_id,
            name_span: span,
        });
        generics.set_struct_defaults(struct_id, src_file_idx, defaults);
        namespace.children[child]
            .1
            .symbols
            .push((name, SymbolKind::Struct(struct_id)));
        let fields = fields
            .iter()
            .map(|(field, field_type, field_span)| {
                (
                    field.clone(),
                    qualify_host_type(field_type, host_namespace, &local),
                    *field_span,
                )
            })
            .collect();
        pending_structs.push((struct_id, src_file_idx, fields));
    }
}

/// `t` with every bare name of a struct the same `host` block declares written
/// behind the block's namespace, which is where the struct is registered. A
/// block names its own structs bare: `bool start(StartOptions);`.
fn qualify_host_type(t: &TypeExpr, host_namespace: &SmolStr, local: &[SmolStr]) -> TypeExpr {
    let qualify = |inner: &TypeExpr| qualify_host_type(inner, host_namespace, local);
    match t {
        TypeExpr::Identifier(name, span) if local.contains(name) => {
            TypeExpr::NamespacedIdentifier(Box::from([host_namespace.clone(), name.clone()]), *span)
        }
        TypeExpr::Array(inner) => TypeExpr::Array(Box::new(qualify(inner))),
        TypeExpr::Map(key, value) => {
            TypeExpr::Map(Box::new(qualify(key)), Box::new(qualify(value)))
        }
        TypeExpr::Union(members) => TypeExpr::Union(members.iter().map(qualify).collect()),
        TypeExpr::Fn(f) => TypeExpr::Fn(Box::new(FnTypeExpr {
            args: f.args.iter().map(qualify).collect(),
            return_type: f.return_type.as_ref().map(qualify),
            span: f.span,
        })),
        other => other.clone(),
    }
}

/// What a module shows the files that import it: its own declarations, with
/// the structs its `host` blocks declare among them.
///
/// Inside the module a host struct is named behind its block's namespace,
/// `ecs::Entity` for `host "ecs"`, the way the block's functions are called.
/// An importer reaches the module through a name of its own, so the struct
/// sits beside the module's other types: `import "ecs.cdl";` gives
/// `ecs::Entity`, and `import "ecs.cdl" { Entity };` brings it in by name. A
/// type of the module's own of the same name keeps the name.
fn module_exports(namespace: &Namespace) -> Namespace {
    let mut exports = namespace.clone();
    for (_, block) in std::mem::take(&mut exports.children) {
        for (name, kind) in block.symbols {
            if !exports.symbols.iter().any(|(own, _)| *own == name) {
                exports.symbols.push((name, kind));
            }
        }
    }
    exports
}

/// Adds what one import brings in to the scope of the file that writes it.
///
/// `exports` is what the module declares. A namespace binding puts it behind
/// its name; a list of items merges each named one into the file's own scope,
/// with the `impl` methods of a type it names. A name already bound to a
/// different module, an item the module does not declare, and an item that
/// clashes with one the file already has are compile errors.
fn bind_import(
    namespace: &mut Namespace,
    exports: Namespace,
    binding: ImportBinding,
    file_path: &Path,
    module_display: &SmolStr,
    merged_symbol_origins: &mut Vec<(SmolStr, SmolStr)>,
    span: Span,
    src_file_idx: u16,
    sources: &[Source],
) {
    let file: SmolStr = file_path.to_string_lossy().as_ref().into();
    match binding {
        ImportBinding::Namespace(name) => {
            if let Some((_, existing)) = namespace.children.iter().find(|(n, _)| *n == name) {
                // The same module bound twice under one name is one binding.
                if existing.file == file {
                    return;
                }
                compiler_errors::error_import_name_collision(
                    &name,
                    &existing.import_path,
                    module_display,
                    span,
                    src_file_idx,
                    sources,
                );
            }
            namespace.children.push((
                name,
                Namespace {
                    file,
                    import_path: module_display.clone(),
                    ..exports
                },
            ));
        }
        ImportBinding::Items(items) => {
            for (item, item_span) in items {
                let found: Vec<(SmolStr, SymbolKind)> = exports
                    .symbols
                    .iter()
                    .filter(|(name, kind)| {
                        *name == item && !(name == "main" && matches!(kind, SymbolKind::Fn(_)))
                    })
                    .cloned()
                    .collect();
                // A macro the import names was put in scope by the parser.
                if found.is_empty() && exports.macros.contains(&item) {
                    continue;
                }
                if found.is_empty() {
                    compiler_errors::error_import_item_not_exported(
                        &item,
                        module_display,
                        &exported_names(&exports),
                        item_span,
                        src_file_idx,
                        sources,
                    );
                }
                // A type brings the functions its `impl` blocks declare.
                let methods = exports.symbols.iter().filter(|(name, kind)| {
                    matches!(kind, SymbolKind::Fn(_))
                        && name
                            .split_once(METHOD_SEP)
                            .is_some_and(|(type_name, _)| type_name == item)
                });
                let methods: Vec<(SmolStr, SymbolKind)> = if found
                    .iter()
                    .any(|(_, kind)| !matches!(kind, SymbolKind::Fn(_)))
                {
                    methods.cloned().collect()
                } else {
                    Vec::new()
                };
                for (name, kind) in found.into_iter().chain(methods) {
                    if let Some((_, existing)) = namespace.symbols.iter().find(|(n, _)| *n == name)
                    {
                        // The same underlying symbol arriving through two
                        // routes is not a conflict.
                        if symbol_ids_equal(*existing, kind) {
                            continue;
                        }
                        let existing_origin = merged_symbol_origins
                            .iter()
                            .find(|(n, _)| *n == name)
                            .map_or_else(
                                || String::from("defined in this file"),
                                |(_, module)| format!("imported from \"{module}\""),
                            );
                        compiler_errors::error_import_symbol_collision(
                            &name,
                            &existing_origin,
                            module_display,
                            item_span,
                            src_file_idx,
                            sources,
                        );
                    }
                    merged_symbol_origins.push((name.clone(), module_display.clone()));
                    namespace.symbols.push((name, kind));
                }
            }
        }
    }
}

/// The items an `export import` with `binding` brings in from a module that
/// shows `exports`: the named items with the methods of each named type.
fn reexported(exports: &Namespace, binding: &ImportBinding) -> Vec<(SmolStr, SymbolKind)> {
    let shown = |name: &SmolStr, kind: &SymbolKind| {
        let own_main = name == "main" && matches!(kind, SymbolKind::Fn(_));
        !own_main && !name.starts_with(type_system::ANON_FN_PREFIX)
    };
    match binding {
        ImportBinding::Items(items) => exports
            .symbols
            .iter()
            .filter(|(name, kind)| {
                shown(name, kind)
                    && items.iter().any(|(item, _)| {
                        name == item
                            || name
                                .split_once(METHOD_SEP)
                                .is_some_and(|(type_name, _)| type_name == item)
                    })
            })
            .cloned()
            .collect(),
        ImportBinding::Namespace(_) => Vec::new(),
    }
}

/// The names a module declares that an import can name, in declaration
/// order: its functions, structs and enums, without the `impl` methods that
/// travel with a type and without a `main` of its own.
fn exported_names(exports: &Namespace) -> Vec<SmolStr> {
    let mut names: Vec<SmolStr> = Vec::new();
    for (name, kind) in &exports.symbols {
        if name.contains(METHOD_SEP)
            || name.starts_with(type_system::ANON_FN_PREFIX)
            || (name == "main" && matches!(kind, SymbolKind::Fn(_)))
            || names.contains(name)
        {
            continue;
        }
        names.push(name.clone());
    }
    names
}

fn parse_toplevel(
    code: Vec<Expr>,
    item_attributes: Vec<(usize, AttrOn, Box<[AttributeUse]>)>,
    consts: &[usize],
    declared_macros: &[SmolStr],
    attrs: &mut PendingAttributes,
    file_path: &Path,
    src_file_idx: u16,
    fns: &mut Vec<Function>,
    structs: &mut Vec<Struct>,
    enums: &mut Vec<EnumType>,
    dynamic_libs: &mut Vec<Dynamiclib>,
    sources: &mut Vec<Source>,
    namespace: &mut Namespace,
    files: &mut FxHashMap<PathBuf, Namespace>,
    file_namespaces: &mut FileNamespaces,
    pending_structs: &mut Vec<(u16, u16, Box<[(SmolStr, TypeExpr, Span)]>)>,
    pending_enums: &mut PendingEnums,
    pending_fns: &mut PendingFns,
    pending_dylibs: &mut Vec<PendingDylib>,
    pending_host: &mut Vec<(u16, u16, Box<[ForeignFn]>, SmolStr, Span)>,
    generics: &mut Generics,
    resolver: &ImportResolver,
) {
    let mut imports = Vec::new();
    // An `impl` block and the parts of a generic one name no item of their
    // own and are recorded where they stand; the rest are on an item, by its
    // index, or on one of its parts.
    let push_unattached = |attrs: &mut PendingAttributes, on: AttrOn, run| match on {
        AttrOn::Impl(ty) => attrs.uses.push((src_file_idx, UseTarget::Impl(ty), run)),
        AttrOn::Generic(kind) => attrs
            .uses
            .push((src_file_idx, UseTarget::Generic(kind), run)),
        _ => unreachable!("only an impl block's uses name no item"),
    };
    let item_count = code.len();
    let mut item_attributes = item_attributes.into_iter().peekable();
    for (index, expr) in code.into_iter().enumerate() {
        // The attributes written on this item and its parts, if any.
        let mut uses = Vec::new();
        while let Some((_, on, run)) = item_attributes.next_if(|(at, ..)| *at == index) {
            if matches!(on, AttrOn::Impl(_) | AttrOn::Generic(_)) {
                push_unattached(attrs, on, run);
            } else {
                uses.push((on, run));
            }
        }
        match expr {
            Expr::FunctionDecl(
                fn_name,
                fn_args,
                fn_code,
                span,
                fn_return_type,
                type_params,
                defaults,
            ) => {
                let fn_id = fns.len() as u16;
                let kind = if consts.contains(&index) {
                    AttributeTargetKind::Const
                } else if fn_name.contains(METHOD_SEP) {
                    AttributeTargetKind::Method
                } else {
                    AttributeTargetKind::Fn
                };
                for (on, run) in uses {
                    let target = match on {
                        _ if !type_params.is_empty() => UseTarget::Generic(match on {
                            AttrOn::Param(_) => AttributeTargetKind::Param,
                            _ => kind,
                        }),
                        AttrOn::Param(i) => UseTarget::Param(fn_id, i),
                        _ => match kind {
                            AttributeTargetKind::Const => UseTarget::Const(fn_id),
                            AttributeTargetKind::Method => UseTarget::Method(fn_id),
                            _ => UseTarget::Fn(fn_id),
                        },
                    };
                    attrs.uses.push((src_file_idx, target, run));
                }
                if let Some((_, SymbolKind::Fn(func_id))) =
                    namespace.symbols.iter().rfind(|(f, _)| f == &fn_name)
                {
                    let func = &fns[*func_id as usize];
                    compiler_errors::error_function_already_defined(
                        func,
                        span,
                        src_file_idx,
                        sources,
                    );
                }
                check_operator_method(&fn_name, &fn_args, span, src_file_idx, sources);
                let returns_void = check_if_returns_void(&fn_code);
                let mut callees = Vec::new();
                collect_direct_fn_calls(&fn_code, self_type_of(&fn_name), &mut callees);

                fns.push(Function {
                    is_const: consts.contains(&index),
                    name: fn_name.clone(),
                    args: Box::new([]),
                    code: fn_code,
                    impls: Vec::new(),
                    is_recursive: None,
                    returns_null: returns_void,
                    src_file: src_file_idx,
                    return_type_cache: Vec::new(),
                    direct_calls: callees.into_boxed_slice(),
                    name_span: span,
                    // Resolved with the argument types once every file's
                    // namespace is known; see the `pending_fns` drain.
                    return_type: None,
                    captures: Box::from([]),
                    generics: (!type_params.is_empty()).then(|| {
                        Box::new(FnGenerics {
                            params: type_params.clone(),
                            arg_types: fn_args.iter().map(|(_, t)| t.clone()).collect(),
                            return_type: fn_return_type.clone(),
                            bindings: Box::from([]),
                            file_idx: src_file_idx,
                        })
                    }),
                    entry_register: None,
                });
                let default_ids = generics.add_param_defaults(src_file_idx, &defaults);
                generics.set_fn_defaults(fn_id, default_ids);
                pending_fns.push((fn_id, src_file_idx, fn_args, fn_return_type, type_params));
                namespace.symbols.push((fn_name, SymbolKind::Fn(fn_id)));
            }
            Expr::StructDeclare(name, fields, span, type_params, defaults) => {
                for (on, run) in uses {
                    let id = structs.len() as u16;
                    let target = match on {
                        AttrOn::Field(_) if !type_params.is_empty() => {
                            UseTarget::Generic(AttributeTargetKind::Field)
                        }
                        _ if !type_params.is_empty() => {
                            UseTarget::Generic(AttributeTargetKind::Struct)
                        }
                        AttrOn::Field(i) => UseTarget::Field(id, i),
                        _ => UseTarget::Struct(id),
                    };
                    attrs.uses.push((src_file_idx, target, run));
                }
                // A generic declaration registers no type of its own: each
                // instantiation of it becomes an ordinary struct.
                if !type_params.is_empty() {
                    let template = generics.add_struct_template(
                        name.clone(),
                        type_params,
                        src_file_idx,
                        fields,
                        defaults,
                    );
                    namespace
                        .symbols
                        .push((name, SymbolKind::Template(template)));
                    continue;
                }
                let struct_id = structs.len() as u16;
                structs.push(Struct {
                    name: name.clone(),
                    fields: Box::from([]),
                    id: struct_id,
                    name_span: span,
                });
                generics.set_struct_defaults(struct_id, src_file_idx, defaults);
                namespace
                    .symbols
                    .push((name, SymbolKind::Struct(struct_id)));
                pending_structs.push((struct_id, src_file_idx, fields));
            }
            Expr::HostBlock(host_namespace, fn_signatures, span, host_structs, attribute_decls) => {
                for decl in attribute_decls {
                    if namespace.find_attribute(&decl.name).is_some() {
                        compiler_errors::error_attribute_already_declared(
                            &decl.name,
                            decl.span,
                            src_file_idx,
                            sources,
                        );
                    }
                    let id = attrs.decls.len() as u16;
                    namespace
                        .symbols
                        .push((decl.name.clone(), SymbolKind::Attribute(id)));
                    attrs
                        .decls
                        .push((host_namespace.clone(), src_file_idx, decl));
                }
                declare_host_structs(
                    &host_namespace,
                    host_structs,
                    src_file_idx,
                    structs,
                    namespace,
                    pending_structs,
                    generics,
                );
                let local: Vec<SmolStr> = namespace
                    .children
                    .iter()
                    .find(|(child, _)| *child == host_namespace)
                    .map(|(_, ns)| ns.structs().map(|(n, _)| n.clone()).collect())
                    .unwrap_or_default();
                let fn_signatures = if local.is_empty() {
                    fn_signatures
                } else {
                    fn_signatures
                        .iter()
                        .map(|(fn_name, args, ret, fn_span, params)| {
                            (
                                fn_name.clone(),
                                args.iter()
                                    .map(|t| qualify_host_type(t, &host_namespace, &local))
                                    .collect(),
                                qualify_host_type(ret, &host_namespace, &local),
                                *fn_span,
                                params.clone(),
                            )
                        })
                        .collect()
                };
                imports.push(Expr::HostBlock(
                    host_namespace,
                    fn_signatures,
                    span,
                    Box::from([]),
                    Box::from([]),
                ));
            }
            Expr::EnumDeclare(name, variants, span, type_params, fields) => {
                for (on, run) in uses {
                    let id = enums.len() as u16;
                    let target = match on {
                        AttrOn::Variant(_) if !type_params.is_empty() => {
                            UseTarget::Generic(AttributeTargetKind::Variant)
                        }
                        _ if !type_params.is_empty() => {
                            UseTarget::Generic(AttributeTargetKind::Enum)
                        }
                        AttrOn::Variant(i) => UseTarget::Variant(id, i),
                        _ => UseTarget::Enum(id),
                    };
                    attrs.uses.push((src_file_idx, target, run));
                }
                if !type_params.is_empty() {
                    let template = generics.add_enum_template(
                        name.clone(),
                        type_params,
                        src_file_idx,
                        variants,
                        fields,
                    );
                    namespace
                        .symbols
                        .push((name, SymbolKind::Template(template)));
                    continue;
                }
                let enum_id = enums.len() as u16;
                enums.push(EnumType {
                    name: name.clone(),
                    variants: Box::from([]),
                    id: enum_id,
                    name_span: span,
                });
                namespace.symbols.push((name, SymbolKind::Enum(enum_id)));
                generics.set_variant_fields(enum_id, fields);
                pending_enums.push((enum_id, src_file_idx, variants));
            }
            // A browser has no file system and no library loader. The std
            // modules the runtime carries import, and their own `dylib` blocks
            // bind to its intrinsics; nothing else does.
            #[cfg(target_arch = "wasm32")]
            Expr::ImportDylib(..) if file_path.to_str().and_then(embedded_std_module).is_none() => {
                wasm_error("WASM does not support loading dynamic libraries")
            }
            // An Emscripten build has a file system, so files import there.
            #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
            Expr::ImportFile(ref path, _, is_logical, ..)
                if !is_logical || embedded_std_module(path).is_none() =>
            {
                wasm_error(
                    "WASM does not support importing files. The standard library modules std/math, std/time, std/random and std/hash import",
                )
            }
            import @ (Expr::ImportFile(..) | Expr::ImportDylib(..)) => {
                imports.push(import);
            }
            _ => {}
        }
    }

    // An `impl` block after the file's last item.
    for (at, on, run) in item_attributes {
        debug_assert!(at >= item_count);
        push_unattached(attrs, on, run);
    }

    namespace.macros.extend(declared_macros.iter().cloned());
    files.insert(file_path.to_path_buf(), module_exports(namespace));

    // Names merged into this file's scope by bare imports, with the module
    // each came from; consulted to report both sources on a collision.
    let mut merged_symbol_origins: Vec<(SmolStr, SmolStr)> = Vec::new();
    // What each `export import` brought in, which joins what this file shows
    // its importers once every import is bound.
    let mut passed_on: Vec<(SmolStr, SymbolKind)> = Vec::new();
    // The macros an `export import` names, which the file offers too.
    let mut passed_on_macros: Vec<SmolStr> = Vec::new();

    for import in imports {
        match import {
            #[cfg(not(target_arch = "wasm32"))]
            Expr::ImportDylib(path, fn_signatures, span) => {
                // The spec exactly as written; recorded in the artifact recipe so
                // a `.cdlb` re-resolves the library by name (per-OS) at load.
                let spec = path;
                // A bare logical name (no path separator, not absolute, no
                // extension, e.g. `z`, `sqlite3`) names a system library the
                // OS loader searches for. Anything with a separator or extension
                // is an explicit path.
                let is_logical = !spec.contains('/')
                    && !spec.contains('\\')
                    && !Path::new(spec.as_str()).is_absolute()
                    && Path::new(spec.as_str()).extension().is_none();

                // Where a relative library reference is looked for, in order:
                // the directories the embedding host named, the root of every
                // package this program depends on, then the importing file's
                // own. A host whose libraries sit apart from its sources
                // (`lib/` beside `src/`) names that directory and both forms
                // find it; a package that ships a native library beside its
                // `.cdl` sources is found the same way.
                let host_dirs = crate::rt::dylib_dirs();
                let package_dirs = resolver.root_dirs();
                let file_dir = file_path.parent().unwrap_or_else(|| Path::new("."));
                let mut dirs: Vec<&Path> = Vec::with_capacity(host_dirs.len() + 2);
                dirs.extend(host_dirs.iter().map(PathBuf::as_path));
                dirs.extend(package_dirs.iter().map(PathBuf::as_path));
                dirs.push(file_dir);

                // A check-only compile binds the declared signatures and opens
                // nothing, so a library that is not there yet is no error.
                let (lib, dylib_name) = if is_check_only() {
                    (None, dylib_namespace(spec.as_str(), is_logical))
                } else {
                    let (lib, dylib_name) = if is_logical {
                        // e.g. `z` -> `libz.so` / `libz.dylib` / `z.dll`.
                        let filename = resolve_library_filename(spec.as_str(), TargetOs::CURRENT);
                        (open_logical_dylib(&dirs, &filename), spec.clone())
                    } else {
                        open_path_dylib(&dirs, spec.as_str())
                    };
                    let lib = lib
                        .unwrap_or_else(|| error_cannot_load_dynlib(span, src_file_idx, sources));
                    let lib = Rc::new(lib);
                    // A library that posts events gets the runtime's table now,
                    // before the program can call into it.
                    candela_vm::events::init_library(&lib);
                    (Some(lib), dylib_name)
                };
                // A standard-library module names its C library by a path
                // relative to its own source file, which an artifact never
                // carries. Record that one relative to the `libs` directory
                // instead, so `candela-vm` reaches it through the toolchain
                // from whatever directory the artifact runs in.
                let recorded = match std_library_spec(resolver.lib_dir(), file_path, spec.as_str())
                {
                    Some(relative) => (relative, LibraryOrigin::StandardLibrary),
                    None => (spec, LibraryOrigin::Program),
                };
                pending_dylibs.push((
                    src_file_idx,
                    dynamic_libs.len() as u16,
                    fn_signatures,
                    lib,
                    recorded,
                    span,
                ));
                dynamic_libs.push(Dynamiclib {
                    name: dylib_name,
                    fns: Box::new([]),
                    is_host: false,
                });
            }
            // Only a std module's block gets here (see the first pass), and it
            // names its library relative to its own file, as on every target.
            // The binding is recorded the way a desktop build records it, so
            // an intrinsic resolves it by the same name.
            #[cfg(target_arch = "wasm32")]
            Expr::ImportDylib(path, fn_signatures, span) => {
                let recorded = path.strip_prefix("../").unwrap_or(path.as_str());
                let dylib_name = Path::new(recorded)
                    .file_prefix()
                    .and_then(|s| s.to_str())
                    .unwrap_or(recorded)
                    .to_smolstr();
                pending_dylibs.push((
                    src_file_idx,
                    dynamic_libs.len() as u16,
                    fn_signatures,
                    (),
                    (SmolStr::from(recorded), LibraryOrigin::StandardLibrary),
                    span,
                ));
                dynamic_libs.push(Dynamiclib {
                    name: dylib_name,
                    fns: Box::new([]),
                    is_host: false,
                });
            }
            Expr::HostBlock(host_namespace, fn_signatures, span, _, _) => {
                pending_host.push((
                    src_file_idx,
                    dynamic_libs.len() as u16,
                    fn_signatures,
                    host_namespace.clone(),
                    span,
                ));
                dynamic_libs.push(Dynamiclib {
                    name: host_namespace,
                    fns: Box::new([]),
                    is_host: true,
                });
            }
            Expr::ImportFile(path, binding, is_logical, span, exported) => {
                // Where the import reads from, and, for the error when it reads
                // from nowhere, every place that was tried. A module the
                // compiler carries comes with its text.
                let library = library_module(path.as_str(), resolver);
                #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
                let library_path = library.as_ref().map(|(path, _)| path.clone());
                // In a browser the module is one the runtime carries; the first
                // pass let no other through.
                #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
                let file_path = library
                    .as_ref()
                    .map_or_else(|| PathBuf::from(path.as_str()), |(path, _)| path.clone());
                #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
                let file_path = if is_logical {
                    // A library import (`import "std/string";`, extensionless)
                    // resolves against a package root or the shipped library
                    // directory, never source-relative, so it works from any
                    // working directory with nothing set.
                    library_path.clone().unwrap_or_else(|| {
                        error_cannot_read_file(span, src_file_idx, sources, &[]);
                    })
                } else {
                    // A `.cdl` file import resolves next to the importing file first,
                    // then falls back to the shipped library directory.
                    let beside = file_path
                        .parent()
                        .unwrap_or_else(|| Path::new("."))
                        .join(path.as_str());
                    real_path(&beside).unwrap_or_else(|_| {
                        // The library copy is the fallback only when it is
                        // there; otherwise the error names the file beside
                        // the importer first, which is the one meant.
                        match library_path.clone() {
                            Some(found)
                                if found.is_file()
                                    || resolver.overlay(&found).is_some()
                                    || library.as_ref().is_some_and(|(_, text)| text.is_some()) =>
                            {
                                found
                            }
                            other => error_cannot_read_file(
                                span,
                                src_file_idx,
                                sources,
                                &tried_paths(&beside, other.as_deref()),
                            ),
                        }
                    })
                };

                let child_namespace = if let Some(cached) = files.get(&file_path) {
                    cached.clone()
                } else {
                    let carried = library
                        .as_ref()
                        .filter(|(path, _)| *path == file_path)
                        .and_then(|(_, text)| *text);
                    let file_contents = match carried {
                        Some(text) => String::from(text),
                        #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
                        None => String::new(),
                        #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
                        None if let Some(text) = resolver.overlay(&file_path) => String::from(text),
                        #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
                        None => std::fs::read_to_string(&file_path).unwrap_or_else(|_| {
                            error_cannot_read_file(
                                span,
                                src_file_idx,
                                sources,
                                &tried_paths(&file_path, library_path.as_deref()),
                            );
                        }),
                    };
                    let file_name: SmolStr = if carried.is_some() {
                        carried_module_filename(path.as_str(), resolver)
                    } else {
                        file_path.to_str().unwrap_or(path.as_str()).into()
                    };

                    let child_src_idx = sources.len() as u16;
                    // Marked before the file's own imports are read, which
                    // take the mark from it.
                    if is_logical || file_namespaces.is_library(src_file_idx) {
                        file_namespaces.mark_library(child_src_idx);
                    }

                    sources.push(Source {
                        filename: file_name,
                        contents: file_contents,
                    });

                    // Parse the imported file's contents
                    let parsed = parse_at(&file_path, sources.last().unwrap());
                    generics.add_impls(parsed.impls, child_src_idx);

                    let mut child_namespace = Namespace::default();

                    parse_toplevel(
                        parsed.code,
                        parsed.attributes,
                        &parsed.consts,
                        &parsed.macros,
                        attrs,
                        &file_path,
                        child_src_idx,
                        fns,
                        structs,
                        enums,
                        dynamic_libs,
                        sources,
                        &mut child_namespace,
                        files,
                        file_namespaces,
                        pending_structs,
                        pending_enums,
                        pending_fns,
                        pending_dylibs,
                        pending_host,
                        generics,
                        resolver,
                    );
                    file_namespaces.insert(child_src_idx, child_namespace.clone());
                    if is_logical && path.starts_with("std/") {
                        file_namespaces.mark_std(child_src_idx);
                    }
                    if is_logical && PRELUDE_MODULES.contains(&path.as_str()) {
                        generics.mark_prelude_file(child_src_idx);
                    }
                    // What an importer sees is what the module declares, the
                    // snapshot taken before its own imports were bound; its
                    // full scope, imports included, is its alone.
                    files.get(&file_path).cloned().unwrap_or_default()
                };
                // The module path as written, to name the source in a message.
                let module_display: SmolStr = if is_logical {
                    path.strip_suffix(".cdl").unwrap_or(path.as_str()).into()
                } else {
                    path.clone()
                };
                if exported {
                    passed_on.extend(reexported(&child_namespace, &binding));
                    if let ImportBinding::Items(items) = &binding {
                        passed_on_macros.extend(
                            items
                                .iter()
                                .filter(|(item, _)| child_namespace.macros.contains(item))
                                .map(|(item, _)| item.clone()),
                        );
                    }
                }
                bind_import(
                    namespace,
                    child_namespace,
                    binding,
                    &file_path,
                    &module_display,
                    &mut merged_symbol_origins,
                    span,
                    src_file_idx,
                    sources,
                );
            }
            _ => unsafe { unreachable_unchecked() },
        }
    }

    if !passed_on_macros.is_empty() {
        let shown = files.entry(file_path.to_path_buf()).or_default();
        shown.macros.extend(passed_on_macros.iter().cloned());
        namespace.macros.extend(passed_on_macros);
    }

    // An item an `export import` brought in joins what this file shows, when
    // the file's scope still holds it: a declaration of the file's own that
    // shadows it is what importers see.
    if !passed_on.is_empty() {
        let shown = files.entry(file_path.to_path_buf()).or_default();
        // Indexed by name, since every name passed on is looked up in both.
        // A name the scope holds more than once is checked against each.
        let mut in_scope: FxHashMap<&str, (SymbolKind, bool)> = FxHashMap::default();
        for (name, kind) in &namespace.symbols {
            in_scope
                .entry(name.as_str())
                .and_modify(|(_, more)| *more = true)
                .or_insert((*kind, false));
        }
        let mut shown_names: FxHashSet<SmolStr> =
            shown.symbols.iter().map(|(name, _)| name.clone()).collect();
        for (name, kind) in passed_on {
            let held = match in_scope.get(name.as_str()) {
                None => false,
                Some((first, false)) => symbol_ids_equal(*first, kind),
                Some((_, true)) => namespace
                    .symbols
                    .iter()
                    .any(|(n, k)| *n == name && symbol_ids_equal(*k, kind)),
            };
            if held && shown_names.insert(name.clone()) {
                shown.symbols.push((name, kind));
            }
        }
    }

    // The program's own declarations, and the modules it imports, are
    // registered first, so a program or a package that declares a method or a
    // variant the prelude also declares keeps its own; see
    // `Generics::prelude_templates`.
    if src_file_idx == 0 {
        let first_template = generics.template_count();
        load_prelude(
            attrs,
            fns,
            structs,
            enums,
            dynamic_libs,
            sources,
            files,
            file_namespaces,
            pending_structs,
            pending_enums,
            pending_fns,
            pending_dylibs,
            pending_host,
            generics,
            resolver,
        );
        generics.set_prelude_templates(first_template..generics.template_count());
    }
}

fn resolve_types(
    structs: &mut Vec<Struct>,
    enums: &mut Vec<EnumType>,
    fns: &mut Vec<Function>,
    generics: &mut Generics,
    pending_structs: Vec<(u16, u16, Box<[(SmolStr, TypeExpr, Span)]>)>,
    pending_enums: PendingEnums,
    pending_fns: PendingFns,
    pending_dylibs: Vec<PendingDylib>,
    pending_host: Vec<(u16, u16, Box<[ForeignFn]>, SmolStr, Span)>,
    file_namespaces: &FileNamespaces,
    dynamic_libs_fns: &mut Vec<DynamicLibFn>,
    host_fns: &mut Vec<HostFnSig>,
    dynamic_libs: &mut [Dynamiclib],
    sources: &[Source],
) {
    // An `impl` on a generic type has to name the type arguments it is written
    // against: `impl Cell` has no instantiation to attach its methods to.
    for func in fns.iter() {
        let Some((type_name, _)) = func.name.split_once(METHOD_SEP) else {
            continue;
        };
        if let Some(params) = generics.params_of(type_name) {
            error_type_arg_count(
                func.name_span,
                func.src_file,
                type_name,
                params.len(),
                0,
                sources,
            );
        }
    }
    for (struct_id, src_file_idx, fields) in pending_structs {
        let resolved_fields = fields
            .iter()
            .map(|(field_name, field_type, field_span)| {
                (
                    field_name.clone(),
                    field_type.to_datatype(&mut TypeCtx {
                        file_idx: src_file_idx,
                        namespaces: file_namespaces,
                        sources,
                        structs,
                        enums,
                        fns,
                        generics,
                    }),
                    *field_span,
                )
            })
            .collect();
        structs[struct_id as usize].fields = resolved_fields;
    }
    for (enum_id, src_file_idx, variants) in pending_enums {
        let resolved_variants = variants
            .iter()
            .map(|(variant_name, payload, name_span)| EnumVariant {
                name: variant_name.clone(),
                payload: payload
                    .iter()
                    .map(|t| {
                        t.to_datatype(&mut TypeCtx {
                            file_idx: src_file_idx,
                            namespaces: file_namespaces,
                            sources,
                            structs,
                            enums,
                            fns,
                            generics,
                        })
                    })
                    .collect(),
                name_span: *name_span,
            })
            .collect();
        enums[enum_id as usize].variants = resolved_variants;
    }
    for (fn_id, src_file_idx, args, return_type, type_params) in pending_fns {
        // An annotation naming one of the function's own type parameters is
        // left un-pinned: it resolves per call site, once the call names its
        // type arguments.
        let resolved_args = args
            .iter()
            .map(|(arg_name, arg_type)| {
                (
                    arg_name.clone(),
                    arg_type
                        .clone()
                        .filter(|t_e| !t_e.mentions_any(&type_params))
                        .map(|t_e| {
                            t_e.to_datatype(&mut TypeCtx {
                                file_idx: src_file_idx,
                                namespaces: file_namespaces,
                                sources,
                                structs,
                                enums,
                                fns,
                                generics,
                            })
                        }),
                )
            })
            .collect();
        fns[fn_id as usize].args = resolved_args;
        fns[fn_id as usize].return_type = return_type
            .map(|annotation| *annotation)
            .filter(|(t_e, _)| !t_e.mentions_any(&type_params))
            .map(|(t_e, t_span)| {
                (
                    t_e.to_datatype(&mut TypeCtx {
                        file_idx: src_file_idx,
                        namespaces: file_namespaces,
                        sources,
                        structs,
                        enums,
                        fns,
                        generics,
                    }),
                    t_span,
                )
            });
    }
    // A struct's own `default` replaces the one its field declarations give,
    // so it has to be callable the way that one is.
    for func in fns.iter() {
        if let Some(struct_id) = struct_of_default_fn(&func.name, structs) {
            check_struct_default_fn(
                func,
                struct_id,
                func.return_type.as_ref().map(|(t, span)| (t, *span)),
                sources,
                TypeNames { structs, enums },
            );
        }
    }
    // The signatures a check-only compile bound without a library, which take
    // ids past the end of the bound ones so each still names one function.
    #[cfg(not(target_arch = "wasm32"))]
    let mut unbound_dylib_fns = 0_usize;
    #[cfg(target_arch = "wasm32")]
    let unbound_dylib_fns = 0_usize;
    for (src_file_idx, dynlib_id, fn_signatures, lib, (library_spec, origin), span) in
        pending_dylibs
    {
        // An intrinsic binding holds no library open.
        #[cfg(target_arch = "wasm32")]
        let () = lib;
        let resolved: Vec<FnSignature> = fn_signatures
            .iter()
            .map(|(fn_name, fn_args, fn_return_type, fn_name_span, params)| {
                let fn_args = fn_args
                    .iter()
                    .map(|t| {
                        t.to_datatype(&mut TypeCtx {
                            file_idx: src_file_idx,
                            namespaces: file_namespaces,
                            sources,
                            structs,
                            enums,
                            fns,
                            generics,
                        })
                    })
                    .collect::<Vec<DataType>>()
                    .into_boxed_slice();
                let fn_return_type = fn_return_type.to_datatype(&mut TypeCtx {
                    file_idx: src_file_idx,
                    namespaces: file_namespaces,
                    sources,
                    structs,
                    enums,
                    fns,
                    generics,
                });
                // Every type a C function takes or returns needs a C shape;
                // one that has none is refused here, at the signature, rather
                // than when the calling interface is built from it.
                if let Some(ty) = fn_args
                    .iter()
                    .chain(std::iter::once(&fn_return_type))
                    .find(|ty| !has_c_representation(ty, structs, 0))
                {
                    error_type_has_no_c_representation(
                        fn_name,
                        ty,
                        *fn_name_span,
                        src_file_idx,
                        sources,
                        TypeNames { structs, enums },
                    );
                }
                let return_val = FnSignature {
                    name: fn_name.clone(),
                    args: fn_args.clone(),
                    params: params.names.clone(),
                    defaults: generics.add_param_defaults(src_file_idx, &params.defaults),
                    return_type: fn_return_type.clone(),
                    id: (dynamic_libs_fns.len() + unbound_dylib_fns) as u16,
                    variadic: false,
                };
                // A check-only compile opened no library. The declared
                // signature is all a call site reads, so the binding stops at
                // it: no symbol, no calling interface, nothing to run.
                #[cfg(not(target_arch = "wasm32"))]
                let Some(lib) = lib.as_ref() else {
                    unbound_dylib_fns += 1;
                    return return_val;
                };
                #[cfg(not(target_arch = "wasm32"))]
                let arg_types: Vec<_> = fn_args.iter().map(|t| t.to_c_type(structs)).collect();
                #[cfg(not(target_arch = "wasm32"))]
                let return_type = fn_return_type.to_c_type(structs);
                #[cfg(not(target_arch = "wasm32"))]
                let cif = libffi::middle::Cif::new(arg_types, return_type);
                #[cfg(not(target_arch = "wasm32"))]
                let ptr = unsafe {
                    libffi::middle::CodePtr(
                        lib.get::<*const ()>(fn_name.as_bytes())
                            .unwrap_or_else(|_| {
                                error_cannot_find_dynlib_symbol(
                                    fn_name,
                                    *fn_name_span,
                                    span,
                                    src_file_idx,
                                    sources,
                                );
                            })
                            .try_as_raw_ptr()
                            .unwrap_unchecked(),
                    )
                };

                let mut types = vec![fn_return_type];
                types.extend(fn_args);

                // Where nothing loads, the only bindings are the standard
                // library's, and each is one of the runtime's intrinsics.
                #[cfg(target_arch = "wasm32")]
                let intrinsic = candela_vm::intrinsics::lookup(&library_spec, fn_name)
                    .unwrap_or_else(|| {
                        error_cannot_find_dynlib_symbol(
                            fn_name,
                            *fn_name_span,
                            span,
                            src_file_idx,
                            sources,
                        );
                    });

                dynamic_libs_fns.push(DynamicLibFn {
                    types: Box::from(types),
                    library: library_spec.clone(),
                    origin,
                    symbol: fn_name.clone(),
                    #[cfg(not(target_arch = "wasm32"))]
                    _lib: Rc::clone(lib),
                    #[cfg(not(target_arch = "wasm32"))]
                    ptr,
                    #[cfg(not(target_arch = "wasm32"))]
                    cif,
                    #[cfg(target_arch = "wasm32")]
                    intrinsic,
                });
                return_val
            })
            .collect();
        dynamic_libs[dynlib_id as usize].fns = resolved.into_boxed_slice();
    }

    // Resolve `host "..." { ... }` blocks. Unlike dylibs there is no shared
    // object to load or FFI CIF to build: each signature is type-checked and
    // recorded as a `HostFnSig` whose `id` the VM later uses to dispatch to the
    // Rust closure the embedding `Engine` bound to `(namespace, name)`.
    for (src_file_idx, dynlib_id, fn_signatures, host_namespace, _span) in pending_host {
        let resolved: Vec<FnSignature> = fn_signatures
            .iter()
            .map(|(fn_name, fn_args, fn_return_type, fn_name_span, params)| {
                // A lone `...` sentinel argument marks a variadic host fn: it
                // takes no fixed argument types, and the call site forwards
                // every supplied argument to the registered closure.
                let variadic = fn_args.len() == 1
                    && matches!(&fn_args[0], TypeExpr::Identifier(s, _) if s.as_str() == "...");
                let fn_args = if variadic {
                    Box::from([])
                } else {
                    fn_args
                        .iter()
                        .map(|t| {
                            t.to_datatype(&mut TypeCtx {
                                file_idx: src_file_idx,
                                namespaces: file_namespaces,
                                sources,
                                structs,
                                enums,
                                fns,
                                generics,
                            })
                        })
                        .collect::<Vec<DataType>>()
                        .into_boxed_slice()
                };
                let fn_return_type = fn_return_type.to_datatype(&mut TypeCtx {
                    file_idx: src_file_idx,
                    namespaces: file_namespaces,
                    sources,
                    structs,
                    enums,
                    fns,
                    generics,
                });
                // A host value is data: no function crosses into the
                // embedding program or back, so a signature naming one is
                // refused here rather than at every call.
                if let Some(ty) = fn_args
                    .iter()
                    .chain(std::iter::once(&fn_return_type))
                    .find(|ty| holds_function_type(ty, structs, 0))
                {
                    compiler_errors::error_host_fn_takes_function(
                        fn_name,
                        ty,
                        *fn_name_span,
                        src_file_idx,
                        sources,
                        TypeNames { structs, enums },
                    );
                }
                let return_val = FnSignature {
                    name: fn_name.clone(),
                    args: fn_args.clone(),
                    params: params.names.clone(),
                    defaults: generics.add_param_defaults(src_file_idx, &params.defaults),
                    return_type: fn_return_type.clone(),
                    id: host_fns.len() as u16,
                    variadic,
                };

                let mut types = vec![fn_return_type];
                types.extend(fn_args);
                host_fns.push(HostFnSig {
                    types: types.into_boxed_slice(),
                    namespace: host_namespace.clone(),
                    name: fn_name.clone(),
                    variadic,
                });
                return_val
            })
            .collect();
        dynamic_libs[dynlib_id as usize].fns = resolved.into_boxed_slice();
    }
}

/// Ends the compile when the program declares more functions, structs or
/// enums than a 16-bit id can name, at the first function past the limit.
/// The ids were handed out as the declarations were read; nothing has used
/// one yet.
fn check_declaration_counts(
    functions: &[Function],
    structs: &[Struct],
    enums: &[EnumType],
    sources: &[Source],
) {
    if let Some(f) = functions.get(compiler_errors::PROGRAM_LIMIT) {
        compiler_errors::error_program_too_large(
            compiler_errors::ProgramLimit::Functions,
            f.name_span,
            f.src_file,
            sources,
        );
    }
    // A struct or an enum does not record its file, so the report points at
    // the top of the entry file.
    let top = Span { start: 0, end: 0 };
    if structs.len() > compiler_errors::PROGRAM_LIMIT {
        compiler_errors::error_program_too_large(
            compiler_errors::ProgramLimit::Structs,
            top,
            0,
            sources,
        );
    }
    if enums.len() > compiler_errors::PROGRAM_LIMIT {
        compiler_errors::error_program_too_large(
            compiler_errors::ProgramLimit::Enums,
            top,
            0,
            sources,
        );
    }
}

/// The complete result of compiling a candela program.
///
/// In addition to the fields the CLI/VM needs to run `main`, this carries the
/// compiler-side tables (`functions`, `dyn_libs`, `namespace`, register
/// bookkeeping) that the embedding `Program` keeps alive so it can compile
/// additional function specializations on demand for `Program::call`, plus the
/// resolved `host_fns` signature table used to dispatch `host` calls.
pub struct CompileOutput {
    pub instructions: Vec<Instr>,
    pub registers: Vec<Data>,
    pub pools: Pools,
    pub instr_src: Vec<InstrSrc>,
    pub callsite_registers: Vec<Vec<u16>>,
    pub dyn_lib_fns: Vec<DynamicLibFn>,
    pub host_fns: Vec<HostFnSig>,
    pub allocated_arg_count: usize,
    pub allocated_call_depth: usize,
    pub sources: Vec<Source>,
    pub structs: Vec<Struct>,
    pub enums: Vec<EnumType>,
    pub functions: Vec<Function>,
    pub dyn_libs: Vec<Dynamiclib>,
    /// Every file's scope, so a later compile against this program resolves a
    /// name the way the file it is written in does.
    pub namespaces: FileNamespaces,
    pub const_registers: FxHashMap<Data, u16>,
    pub free_registers: Vec<u16>,
    /// The registers an indirect call passes its arguments in, kept so a later
    /// compile against this program uses the same ones.
    pub indirect_registers: IndirectRegisters,
    /// The generic declarations and the instantiations made from them, kept so
    /// a later compile against this program (an embedding host calling in, a
    /// REPL line) resolves them the same way.
    pub generics: Generics,
    /// Whether the program was compiled in the release profile, so a later
    /// compile against it (an export entry point) uses the same one.
    pub optimize: bool,
    /// The entry point a runner and an embedder run event handlers through,
    /// when the program imports `std/event`.
    pub event_entry: Option<ExportImage>,
    /// Every attribute a `host` block declares that the program's scripts
    /// wrote on a function or a struct, checked against its declaration.
    pub attributes: Vec<Attribute>,
    /// Every attribute declaration the program's `host` blocks hold, with the
    /// host namespace and the file it was written in. A
    /// [`SymbolKind::Attribute`] is an index into this list. A tool reads it to
    /// offer the attributes a script can write and the parameters they take.
    pub attribute_decls: Vec<(SmolStr, u16, attributes::AttributeDecl)>,
}

impl CompileOutput {
    /// Reports that the program has no entry point, unless it has one.
    ///
    /// Only the entry file's `main` counts: an imported module's own `main` is
    /// ignored. Compiling a file without one is not an error, which is what
    /// lets `candela check` pass on a library whose entry has nothing to run;
    /// running, building or embedding the program calls this first.
    pub fn require_main(&self) {
        if !self
            .functions
            .iter()
            .any(|func| func.name == "main" && func.src_file == 0)
        {
            compiler_errors::error_no_main(&self.sources);
        }
    }
}

/// Compiles `contents` and everything it imports into one program.
///
/// `resolver` says where a library import reads from: the standard library, and
/// the root of every package the program depends on.
#[must_use]
pub fn compile(
    contents: String,
    filename: &str,
    debug: bool,
    resolver: &ImportResolver,
) -> CompileOutput {
    compile_profile(contents, filename, debug, resolver, false)
}

/// [`compile`] in the profile `optimize` names.
///
/// `false` is the debug profile every run from source uses, `true` the release
/// profile `candela build` uses. The two produce programs that behave alike,
/// with the same diagnostics, runtime errors and spans; the release one runs
/// faster.
#[must_use]
pub fn compile_profile(
    contents: String,
    filename: &str,
    debug: bool,
    resolver: &ImportResolver,
    optimize: bool,
) -> CompileOutput {
    #[cfg(not(target_arch = "wasm32"))]
    let now = std::time::Instant::now();

    // A previous compilation on this thread may have been aborted mid-inference
    // by an error unwind; make sure its bookkeeping doesn't leak into this one.
    type_system::reset_inference_state();
    coerce::reset();
    std_index::set_lib_dir(resolver.lib_dir().map(Path::to_path_buf));

    let main_src = Source {
        filename: SmolStr::from(filename),
        contents,
    };

    let _macro_loader = install_macro_loader(resolver);
    let parsed = parse_at(&loaded_file_key(PathBuf::from(filename)), &main_src);

    #[cfg(not(target_arch = "wasm32"))]
    if debug {
        println!("PARSING TIME: {:.2?}", now.elapsed());
    }

    let mut variables: Vec<Variable> = Vec::new();
    // Register 0 is where a call whose result nothing reads writes it: a
    // dylib or host function that returns nothing still stores NULL in its
    // destination. Nothing else is ever given it, so that write lands on no
    // value the program holds.
    let mut registers: Vec<Data> = vec![NULL];
    let mut pools: Pools = Pools::new(
        Pool::with_capacity(10),
        Pool::with_capacity(2),
        StringPool::with_capacity(10),
    );
    let mut instr_src: Vec<InstrSrc> = Vec::new();
    let mut callsite_registers: Vec<Vec<u16>> = Vec::new();
    let mut functions: Vec<Function> = Vec::new();
    let mut structs: Vec<Struct> = Vec::new();
    let mut enums: Vec<EnumType> = Vec::new();
    let mut dyn_libs: Vec<Dynamiclib> = Vec::new();
    let mut dyn_lib_fns: Vec<DynamicLibFn> = Vec::new();
    let mut host_fns: Vec<HostFnSig> = Vec::new();
    let mut allocated_arg_count = 0;
    let mut allocated_call_depth = 0;
    let mut const_registers: FxHashMap<Data, u16> = FxHashMap::default();
    let mut free_registers = Vec::new();

    let mut sources: Vec<Source> = vec![main_src];
    let main_path = loaded_file_key(PathBuf::from(filename));
    let mut namespace = Namespace::default();

    let mut files: FxHashMap<PathBuf, Namespace> = FxHashMap::default();
    let mut file_namespaces = FileNamespaces::default();
    let mut pending_structs: Vec<(u16, u16, Box<[(SmolStr, TypeExpr, Span)]>)> = Vec::new();
    let mut pending_enums: PendingEnums = Vec::new();
    let mut pending_fns: PendingFns = Vec::with_capacity(2);
    let mut generics = Generics::default();
    let mut pending_dylibs: Vec<PendingDylib> = Vec::new();
    let mut pending_host: Vec<(u16, u16, Box<[ForeignFn]>, SmolStr, Span)> = Vec::new();

    generics.add_impls(parsed.impls, 0);
    let mut pending_attributes = PendingAttributes::default();
    parse_toplevel(
        parsed.code,
        parsed.attributes,
        &parsed.consts,
        &parsed.macros,
        &mut pending_attributes,
        &main_path,
        0,
        &mut functions,
        &mut structs,
        &mut enums,
        &mut dyn_libs,
        &mut sources,
        &mut namespace,
        &mut files,
        &mut file_namespaces,
        &mut pending_structs,
        &mut pending_enums,
        &mut pending_fns,
        &mut pending_dylibs,
        &mut pending_host,
        &mut generics,
        resolver,
    );
    file_namespaces.insert(0, namespace);
    check_declaration_counts(&functions, &structs, &enums, &sources);
    // Before any type is resolved: a name two modules both declare is renamed
    // here, and everything downstream reads the name it ended up with.
    qualify_duplicate_type_names(
        &mut structs,
        &mut enums,
        &mut functions,
        &pending_structs
            .iter()
            .map(|(struct_id, file_idx, _)| (*struct_id, *file_idx))
            .collect::<Vec<(u16, u16)>>(),
        &pending_enums
            .iter()
            .map(|(enum_id, file_idx, _)| (*enum_id, *file_idx))
            .collect::<Vec<(u16, u16)>>(),
        &file_namespaces,
        &sources,
    );
    resolve_types(
        &mut structs,
        &mut enums,
        &mut functions,
        &mut generics,
        pending_structs,
        pending_enums,
        pending_fns,
        pending_dylibs,
        pending_host,
        &file_namespaces,
        &mut dyn_lib_fns,
        &mut host_fns,
        &mut dyn_libs,
        &sources,
    );
    let attributes = resolve_attributes(
        &pending_attributes,
        &mut AttributeCtx {
            namespaces: &file_namespaces,
            sources: &sources,
            structs: &mut structs,
            enums: &mut enums,
            fns: &mut functions,
            generics: &mut generics,
        },
    );

    let ctx = Ctx {
        block_id: 0,
        is_compiling_recursive: false,
        file_idx: 0,
        single_run: true,
        in_function: false,
        offset: 0,
        return_downcast: None,
        tries: 0,
        loop_tries: 0,
    };
    let mut indirect_registers = IndirectRegisters::default();
    let mut state = State {
        registers: &mut registers,
        fns: &mut functions,
        structs: &mut structs,
        enums: &mut enums,
        pools: &mut pools,
        instr_src: &mut instr_src,
        callsite_registers: &mut callsite_registers,
        dyn_libs: &mut dyn_libs,
        allocated_arg_count: &mut allocated_arg_count,
        allocated_call_depth: &mut allocated_call_depth,
        const_registers: &mut const_registers,
        free_registers: &mut free_registers,
        sources: &mut sources,
        reserved_registers: FxHashSet::default(),
        value_callsites: FxHashSet::default(),
        optimize,
        namespaces: &mut file_namespaces,
        generics: &mut generics,
        indirect_registers: &mut indirect_registers,
        propagations: Vec::new(),
        fn_returns: Vec::new(),
        declared_returns: Vec::new(),
        captured_binders: Vec::new(),
        string_slots: StringSlots::default(),
        chain_values: Vec::new(),
        literal_target: None,
    };
    // The entry file's `main` is the program's top level. A file that declares
    // none compiles to nothing but the halt: its declarations and signatures are
    // still resolved, which is what lets `candela check` pass on a library whose
    // entry has nothing to run. Starting a program without one is reported where
    // the program is run or packaged, not here.
    let main_body = state
        .fns
        .iter()
        .find(|func| func.name == "main" && func.src_file == 0)
        .map(|func| func.code.clone());
    let mut instructions = if let Some(code) = main_body {
        compile_expr(&code, &mut variables, ctx, &mut state)
    } else {
        Vec::new()
    };
    instructions.push(Instr::Halt(0));
    state.check_instructions(instructions.len());
    if optimize {
        let mut program = flow::Program {
            instructions: &mut instructions,
            registers: &mut registers,
            objs: &pools.objs,
            strings: &mut pools.strings,
            const_registers: &mut const_registers,
            instr_src: &mut instr_src,
            callsite_registers: &mut callsite_registers,
            functions: &mut functions,
            indirect: &indirect_registers,
        };
        // A struct kept in registers can free one it held in a field, so the
        // replacement runs again until it finds nothing more.
        while scalar::replace_scalars(&mut program) {}
        fold::fold_constants(&mut program);
        copies::forward_copies(&mut program);
    }
    use_immediates(&mut instructions, &[], &registers, &const_registers);
    copies::chain_moves(&mut flow::Program {
        instructions: &mut instructions,
        registers: &mut registers,
        objs: &pools.objs,
        strings: &mut pools.strings,
        const_registers: &mut const_registers,
        instr_src: &mut instr_src,
        callsite_registers: &mut callsite_registers,
        functions: &mut functions,
        indirect: &indirect_registers,
    });

    #[cfg(debug_assertions)]
    if debug {
        println!("---- DEBUG ----");
        if !pools.objs.is_empty() {
            println!("---  ARRAYS  ---");
            for (i, data) in pools.objs.iter().enumerate() {
                println!(" {i} {data:?}");
            }
        }
        println!("-- REGISTERS --");
        for (i, data) in registers.iter().enumerate() {
            println!(
                " [{i}] {}",
                data.format(
                    &pools.objs,
                    &pools.strings,
                    &pools.maps,
                    &structs,
                    &enums,
                    true
                )
            );
        }
        if !instructions.is_empty() {
            println!("-- INSTRUCTIONS --");
            for (i, instr) in instructions.iter().enumerate() {
                println!(" {i}: {instr:?}");
            }
        }
        println!("------------------");
    }

    let mut out = CompileOutput {
        instructions,
        registers,
        pools,
        instr_src,
        callsite_registers,
        dyn_lib_fns,
        host_fns,
        allocated_arg_count,
        allocated_call_depth,
        sources,
        structs,
        enums,
        functions,
        dyn_libs,
        namespaces: file_namespaces,
        const_registers,
        free_registers,
        indirect_registers,
        generics,
        optimize,
        event_entry: None,
        attributes,
        attribute_decls: pending_attributes.decls,
    };
    out.event_entry = crate::trampoline::compile_event_entry(&mut out);
    out
}
