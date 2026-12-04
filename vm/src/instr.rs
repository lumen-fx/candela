// This file is derived from keel (https://github.com/horacehoff/keel),
// Copyright 2026 Horace Hoff, licensed under the Apache License, Version 2.0.
// It has been modified by the candela authors. See the NOTICE file.
use serde::Deserialize;
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Copy, Serialize, Deserialize)]
#[repr(u8)]
pub enum Instr {
    Print(u16),

    // LOGIC
    /// Jumps x instructions forwards
    Jmp(u16),
    /// Jumps x instructions backwards
    JmpBack(u16),
    IsFalseJmp(u16, u16),
    IsTrueJmp(u16, u16),
    SupEqFloatJmp(u16, u16, u16),
    SupEqIntJmp(u16, u16, u16),
    SupFloatJmp(u16, u16, u16),
    SupIntJmp(u16, u16, u16),
    InfEqFloatJmp(u16, u16, u16),
    InfEqIntJmp(u16, u16, u16),
    InfFloatJmp(u16, u16, u16),
    InfIntJmp(u16, u16, u16),
    InfIntJmpBack(u16, u16, u16),
    /// StepIntJmpBack(counter_reg, end_reg, size)\
    /// Adds 1 to the `int` in counter_reg, then jumps size instructions
    /// backwards while it is below the `int` in end_reg. The step at the
    /// bottom of every counted loop and every loop over a collection, which
    /// would otherwise be an `IncInt` and an `InfIntJmpBack`.
    StepIntJmpBack(u16, u16, u16),
    NotEqJmp(u16, u16, u16),
    EqJmp(u16, u16, u16),
    ObjNotEqJmp(u16, u16, u16),
    ObjEqJmp(u16, u16, u16),
    StrNotEqJmp(u16, u16, u16),
    StrEqJmp(u16, u16, u16),

    Mov(u16, u16),
    /// MovChain(dest, mid, src)\
    /// dest = mid, then mid = src: two moves where the second refills the
    /// register the first read, the way `a = b; b = c;` rotates values.
    MovChain(u16, u16, u16),
    /// SetInt(dest_reg_id, val)\
    /// Writes val directly into dest_reg_id. The operand is narrower than an
    /// `int`, so a wider constant is moved out of its register instead, which
    /// keeps every instruction one word.
    SetInt(u16, i32),
    /// SetBool(dest_reg_id, val)\
    /// Writes val directly into dest_reg_id
    SetBool(bool, u16),

    // OPS
    AddFloat(u16, u16, u16),
    AddInt(u16, u16, u16),
    /// AddIntImm(src_reg, imm, dest_reg)\
    /// dest = src + imm, for an `int` src. What adding or subtracting a
    /// constant that fits the operand compiles to.
    AddIntImm(u16, i16, u16),
    AddArray(u16, u16, u16),
    AddStr(u16, u16, u16),
    MulFloat(u16, u16, u16),
    MulInt(u16, u16, u16),
    SubFloat(u16, u16, u16),
    SubInt(u16, u16, u16),
    DivFloat(u16, u16, u16),
    DivInt(u16, u16, u16),
    ModFloat(u16, u16, u16),
    ModInt(u16, u16, u16),
    PowFloat(u16, u16, u16),
    PowInt(u16, u16, u16),
    BitAndInt(u16, u16, u16),
    BitOrInt(u16, u16, u16),
    BitXorInt(u16, u16, u16),
    /// BitNotInt(operand, dest)\
    /// dest = every bit of operand flipped
    BitNotInt(u16, u16),
    /// ShlInt(value, count, dest)\
    /// Raises `shift_count_out_of_range` for a count outside 0..64.
    ShlInt(u16, u16, u16),
    /// ShrInt(value, count, dest)\
    /// Arithmetic: `int` is signed, so the sign bit is what the vacated places
    /// are filled with. Raises `shift_count_out_of_range` for a count outside
    /// 0..64.
    ShrInt(u16, u16, u16),
    /// Increments the integer in-place by 1
    IncInt(u16),
    /// Decrements the integer in-place by 1
    DecInt(u16),
    /// IncIntTo(src, dst)\
    /// dst = src + 1
    IncIntTo(u16, u16),
    /// DecIntTo(src, dst)\
    /// dst = src - 1
    DecIntTo(u16, u16),
    Eq(u16, u16, u16),
    NotEq(u16, u16, u16),
    ObjEq(u16, u16, u16),
    ObjNotEq(u16, u16, u16),
    StrEq(u16, u16, u16),
    StrNotEq(u16, u16, u16),
    SupFloat(u16, u16, u16),
    SupInt(u16, u16, u16),
    SupEqFloat(u16, u16, u16),
    SupEqInt(u16, u16, u16),
    InfFloat(u16, u16, u16),
    InfInt(u16, u16, u16),
    InfEqFloat(u16, u16, u16),
    InfEqInt(u16, u16, u16),
    /// SupStr(l_reg_id, r_reg_id, dest_reg_id)\
    /// Orders two strings by their bytes, the order `sort` puts a list of
    /// strings in. The four string comparisons are their own instructions
    /// rather than one carrying an ordering operand, because a fourth operand
    /// would take an instruction past a single word.
    SupStr(u16, u16, u16),
    /// SupEqStr(l_reg_id, r_reg_id, dest_reg_id)
    SupEqStr(u16, u16, u16),
    /// InfStr(l_reg_id, r_reg_id, dest_reg_id)
    InfStr(u16, u16, u16),
    /// InfEqStr(l_reg_id, r_reg_id, dest_reg_id)
    InfEqStr(u16, u16, u16),
    BoolAnd(u16, u16, u16),
    BoolOr(u16, u16, u16),
    NegBool(u16, u16),
    NegFloat(u16, u16),
    NegInt(u16, u16),

    /// CallFunc(n,y)\
    /// Jumps to the nth instruction, and adds y as a slot to be set by the Return instruction\
    /// VoidReturn/Return will jump back to this location
    CallFunc(u16, u16),
    /// CallFuncRecursive(n, register_id)\
    /// Jumps to the nth instruction, register_id is only used during parsing.
    CallFuncRecursive(u16, u16),
    /// Jumps to the instruction right after the last CallFunc encountered by the interpreter
    VoidReturn,
    /// Return(n)\
    /// Returns the data located in register n
    Return(u16),
    /// RecursiveReturn(n,function_id)\
    /// Returns the data located in register n, and restores the function's register state
    RecursiveReturn(u16),
    /// SaveFrame(function_location, return_register, function_id)
    SaveFrame(u16, u16, u16),

    /// CallIndirect(callee_register_id)\
    /// Jumps to the instruction the function value in callee_register_id names
    /// in its first slot. The frame is pushed by the `SaveFrame` that precedes
    /// this instruction, which also carries the register the return lands in,
    /// so a call whose callee is only known at run time keeps the caller's
    /// registers across it.
    CallIndirect(u16),

    /// CallDynamicLibFunc(fn_id, dest_register_id)
    CallDynamicLibFunc(u16, u16),

    /// CallHostFunc(host_fn_id, dest_register_id)
    /// Dispatches to a Rust closure registered on the embedding `Engine`,
    /// marshalling `StoreFuncArg` operands into the closure and its result back
    /// into `dest_register_id`.
    CallHostFunc(u16, u16),

    StoreFuncArg(u16),
    /// CallLibFunc(function, src_register_id, dest_register_id)
    CallLibFunc(LibFunc, u16, u16),
    /// CallLibFuncVoid(function, src_register_1, src_register_2)
    /// For single-source ops, src register 2 is unused
    CallLibFuncVoid(LibFuncVoid, u16, u16),

    /// StartErrorCatch(jump_size, error_register_id)
    StartErrorCatch(u16, u16),
    StopErrorCatch,

    /// ThrowError(error_register_id)
    /// Throws the error (a string) located in error_register_id
    ThrowError(u16),

    /// ArrayMov(new_elem_reg_id, array_id, idx)\
    /// Replaces the idx-th element in the array (with the id array_id) with the element located in new_elem_reg_id
    ObjElemMov(u16, u16, u16),

    /// EmptyArray(array_reg_id)
    /// Allocates a fresh empty array and stores its address in array_reg_id
    EmptyArray(u16),

    /// EmptyFnValue(value_reg_id)\
    /// Allocates a fresh entry like `EmptyArray` and stores a function value
    /// naming it in value_reg_id. The pushes that follow fill it with where
    /// the body starts and the cells the function captured; the value is a
    /// function rather than the list it is built as, which is what makes it
    /// read as one wherever it becomes text.
    EmptyFnValue(u16),

    /// CloneArray(src_reg, dest_reg, len)
    /// Allocates a fresh array with exact capacity len and clones the array in src_reg to dest_reg
    CloneArray(u16, u16, u16),

    CloneStruct(u16, u16),

    /// CloneEnum(template_reg, dest_reg)
    /// Clones the enum value in `template_reg` into a fresh object-pool entry,
    /// preserving the enum type tag. Mirrors `CloneStruct` for enum values.
    CloneEnum(u16, u16),

    /// SetElementArray(array_reg_id, new_elem_reg_id, idx)\
    /// Replaces the idx-th element in the array located in array_reg_id with the element located in new_elem_reg_id
    SetElementObj(u16, u16, u16),

    /// SetElementString(string_reg_id, new_str_reg_id, idx)\
    /// Replaces the idx-th char in the string located in string_reg_id with the string located in new_str_reg_id
    SetElementString(u16, u16, u16),

    /// SetFieldStruct(struct_reg_id, new_elem_reg_id, idx)
    SetFieldStruct(u16, u16, u16),
    /// AddFieldFloat(struct_reg_id, value_reg_id, field_idx)\
    /// Adds the float in value_reg_id to the float field field_idx of the
    /// struct, the whole of `s.f += x`.
    AddFieldFloat(u16, u16, u16),

    /// GetIndexArray(array_reg_id, index_reg_id, output_reg_id)
    GetIndexArray(u16, u16, u16),

    /// GetIndexString(str_reg_id, index_reg_id, output_reg_id)
    GetIndexString(u16, u16, u16),

    /// GetFieldStruct(struct_reg_id, index, output_reg_id)
    GetFieldStruct(u16, u16, u16),

    /// GetSliceArray(array_reg_id, idx_start_reg_id, output_reg_id)\
    /// idx_end_reg_id is pulled from a StoreFuncArg
    GetSliceArray(u16, u16, u16),
    /// GetSliceString(str_reg_id, idx_start_reg_id, output_reg_id)\
    /// idx_end_reg_id is pulled from a StoreFuncArg
    GetSliceString(u16, u16, u16),

    /// Push(array_reg_id, elem_reg_id)
    Push(u16, u16),

    /// Remove(array_reg_id, elem_index_reg_id)
    Remove(u16, u16),

    /// MapGet(map_pool_id, key_reg_id, dest_reg_id)
    MapGet(u16, u16, u16),
    /// MapSet(map_pool_id, key_reg_id, val_reg_id)
    MapInsert(u16, u16, u16),
    /// MapSet(map_reg_id, key_reg_id, val_reg_id)
    MapInsertReg(u16, u16, u16),
    /// MapRemove(map_reg_id, key_reg_id)
    MapRemove(u16, u16),
    CloneMap(u16, u16),

    /// NewCell(src_reg_id, dest_reg_id)\
    /// Allocates a one-slot cell holding what src_reg_id holds and puts the
    /// cell in dest_reg_id. A variable a closure captures lives in a cell, so
    /// the function that declared it and every closure that took it read and
    /// write one slot.
    NewCell(u16, u16),

    /// LoadCell(cell_reg_id, dest_reg_id)\
    /// Reads the value out of the cell in cell_reg_id.
    LoadCell(u16, u16),

    /// StoreCell(cell_reg_id, src_reg_id)\
    /// Writes what src_reg_id holds into the cell in cell_reg_id.
    StoreCell(u16, u16),

    /// Exits the program with the i32 code if it's != 0
    Halt(u16),

    // The instructions below exist only in a loaded program, never in an
    // artifact: loading ahead-of-time machine code rewrites the calls it
    // covers into them. They sit last so the ones an artifact carries keep
    // their numbers.
    /// CallNative(function, dest_register_id)\
    /// A `CallFunc` whose callee runs as machine code: calls native function
    /// `function` of the loaded program and writes what it returns into
    /// dest_register_id.
    #[serde(skip)]
    CallNative(u16, u16),
    /// CallNativeRec(function, dest_register_id)\
    /// A `CallFuncRecursive` whose callee runs as machine code. The
    /// `SaveFrame` before it has pushed the frame the call returns through.
    #[serde(skip)]
    CallNativeRec(u16, u16),
    /// Where a call machine code makes into the interpreter returns to: the
    /// run that call started ends here.
    #[serde(skip)]
    NativeExit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LibFunc {
    Uppercase = 0,
    Lowercase = 1,
    Contains = 2,
    Trim = 3,
    TrimSequence = 4,
    Find = 5,
    IsFloat = 6,
    IsInt = 7,
    TrimLeft = 8,
    TrimRight = 9,
    TrimSequenceLeft = 10,
    TrimSequenceRight = 11,
    Repeat = 12,
    Round = 13,
    Abs = 14,
    Argv = 15,
    SqrtFloat = 16,
    Float = 17,
    Int = 18,
    Str = 19,
    Bool = 20,
    Input = 21,
    Floor = 22,
    TheAnswer = 23,
    Len = 24,
    StartsWith = 25,
    EndsWith = 26,
    Replace = 27,
    Split = 28,
    Range = 29,
    JoinStringArray = 30,
    Reverse = 31,
    FsRead = 32,
    FsExists = 33,
    /// Map key array. Reads the map in the source register and emits a fresh
    /// array of its keys.
    Keys = 34,
    /// Map value array. Reads the map in the source register and emits a fresh
    /// array of its values.
    Values = 35,
    /// json::parse. Parses the source string into a value graph (maps, arrays,
    /// scalars); a malformed string raises a catchable error.
    JsonParse = 36,
    /// json::stringify. Serializes the source value to a json string.
    JsonStringify = 37,
    // Runtime type tests on an `any` value: read the source register's tag and
    // emit a bool. The `Val` suffix separates these from the string-parsing
    // `IsInt`/`IsFloat` above.
    IsIntVal = 38,
    IsFloatVal = 39,
    IsStrVal = 40,
    IsBoolVal = 41,
    IsListVal = 42,
    IsMapVal = 43,
    IsNullVal = 44,
    // Checked downcasts of an `any` value to a concrete type: pass the value
    // through when the tag matches, otherwise raise a catchable error. The
    // compiler types the result as the target type so it can be used directly.
    AsIntVal = 45,
    AsFloatVal = 46,
    AsStrVal = 47,
    AsBoolVal = 48,
    AsListVal = 49,
    AsMapVal = 50,
    /// The checked downcast for a type the ones above do not name: a struct,
    /// an enum, a function, a union, or a list or map whose contents are
    /// checked. The argument register holds a list of [`type_code`]s, and the
    /// value passes when it has any of those types.
    AsTypeVal = 51,
    /// The type test `is` compiles to for the types [`Self::AsTypeVal`]
    /// checks: the same list of [`type_code`]s, answered as a bool.
    IsTypeVal = 52,
    /// fs::is_dir. Whether the source path names a directory.
    FsIsDir = 53,
    /// fs::list. The names inside the source directory, sorted.
    FsList = 54,
    /// fs::read_bytes. The bytes of the source file as a list of ints.
    FsReadBytes = 55,
    /// hash::file. The digest of the source file under the algorithm named
    /// by the stored argument, as lowercase hex.
    HashFile = 56,
    /// A fresh event source. Reads no register.
    EventSource = 57,
    /// The next event for a handler of this program, as the list
    /// `[source, handler, payload]`, or an empty list when there is none. The
    /// source register holds whether to wait for one while a source is held.
    EventNext = 58,
    /// hash::md5, sha1 and sha256. The digest of the source string's UTF-8
    /// bytes under the algorithm named by the stored argument, as lowercase
    /// hex.
    HashText = 59,
    /// x.ceil(). The smallest whole number not less than the source float.
    Ceil = 60,
    /// x.trunc(). The source float with its fractional part dropped, toward
    /// zero.
    Trunc = 61,
    /// event::wait. The next event for a handler of this program, as
    /// [`Self::EventNext`] answers it with `wait`, or an empty list once the
    /// source in the register has no work left.
    EventWait = 62,
    /// os::platform, arch, cwd, home_dir and temp_dir: the fact the int in
    /// the source register names (0 to 4), as a string.
    OsQuery = 63,
    /// os::env. The variable the source string names, as a list holding its
    /// value, or an empty list when it is not set.
    OsEnv = 64,
    /// os::env_vars. Every variable, as a flat list of names and values.
    OsEnvVars = 65,
    /// fs::size, fs::modified and fs::mode: the file's size in bytes, its
    /// last change in unix seconds, or its permission bits, as the stored int
    /// (0, 1 or 2) asks.
    FsStat = 66,
    /// fs::absolute. The source path made absolute, without touching links.
    FsAbsolute = 67,
    /// encoding::utf8. The source string's UTF-8 bytes.
    Utf8Bytes = 68,
    /// encoding::from_utf8. The string the source list of bytes spells.
    FromUtf8 = 69,
    /// time::now_ms and clock_ns, as the int in the source register asks.
    TimeQuery = 70,
    /// term::is_tty. Whether stdin (0), stdout (1) or stderr (2), as the int
    /// in the source register names, is a terminal.
    TermIsTty = 71,
}

/// What a value is checked for by [`LibFunc::AsTypeVal`] and
/// [`LibFunc::IsTypeVal`]: a kind, and for a struct or an enum the type's id
/// above it.
///
/// An entry of the list is one of these ints, or a list for a collection
/// whose contents are checked too: `[LIST, elements]` for a list, and
/// `[MAP, keys, values]` for a map, where each of `elements`, `keys` and
/// `values` is a list of entries in the same form. An empty list there checks
/// nothing, which is what `any` in that position means.
pub mod type_code {
    pub const INT: i64 = 1;
    pub const FLOAT: i64 = 2;
    pub const STRING: i64 = 3;
    pub const BOOL: i64 = 4;
    pub const NULL: i64 = 5;
    pub const LIST: i64 = 6;
    pub const MAP: i64 = 7;
    pub const FUNCTION: i64 = 8;
    pub const STRUCT: i64 = 9;
    pub const ENUM: i64 = 10;
    /// The bits below a type id.
    pub const KIND_BITS: u32 = 8;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LibFuncVoid {
    Reverse = 0,
    FsWrite = 1,
    FsAppend = 2,
    FsDelete = 3,
    FsDeleteDir = 4,
    Sort = 5,
    /// fs::mkdir(path): the directory and every missing one above it.
    FsMkdir = 6,
    /// fs::copy(from, to): one file.
    FsCopy = 7,
    /// fs::write_bytes(path, bytes).
    FsWriteBytes = 8,
    /// event::on(source, handler): the closure that receives the source's
    /// events.
    EventOn = 9,
    /// eprint(text): one line to stderr, after what stdout holds so far.
    Eprint = 10,
    /// os::set_env(name, value).
    OsSetEnv = 11,
    /// os::set_cwd(path).
    OsSetCwd = 12,
    /// fs::rename(from, to).
    FsRename = 13,
    /// fs::delete_all(path): a file, or a directory and all it holds.
    FsDeleteAll = 14,
    /// fs::set_mode(path, mode): the permission bits the int in the second
    /// register holds; on Windows only the read-only flag.
    FsSetMode = 15,
}

impl Instr {
    /// Returns the ID of the register that will be modified by the given instruction
    #[must_use]
    pub fn get_tgt_id(mut self) -> Option<u16> {
        self.tgt_id_mut().map(|reg| *reg)
    }

    /// The operand naming the register this instruction writes, to look at or
    /// to rewrite. See [`Self::get_tgt_id`].
    ///
    /// `MovChain` writes a second register, the one it refills, which this
    /// does not name; [`Self::for_each_write_reg`] names both. The compiler
    /// joins moves into it after every pass that rewrites registers.
    pub fn tgt_id_mut(&mut self) -> Option<&mut u16> {
        match self {
            // Instructions that modify no register.
            Self::Print(_)
            | Self::Jmp(_)
            | Self::JmpBack(_)
            | Self::IsFalseJmp(_, _)
            | Self::IsTrueJmp(_, _)
            | Self::NotEqJmp(_, _, _)
            | Self::ObjNotEqJmp(_, _, _)
            | Self::StrNotEqJmp(_, _, _)
            | Self::EqJmp(_, _, _)
            | Self::ObjEqJmp(_, _, _)
            | Self::StrEqJmp(_, _, _)
            | Self::SupFloatJmp(_, _, _)
            | Self::SupIntJmp(_, _, _)
            | Self::SupEqFloatJmp(_, _, _)
            | Self::SupEqIntJmp(_, _, _)
            | Self::InfEqFloatJmp(_, _, _)
            | Self::InfEqIntJmp(_, _, _)
            | Self::InfFloatJmp(_, _, _)
            | Self::InfIntJmp(_, _, _)
            | Self::InfIntJmpBack(_, _, _)
            | Self::StoreFuncArg(_)
            | Self::SetElementObj(_, _, _)
            | Self::SetFieldStruct(_, _, _)
            | Self::AddFieldFloat(_, _, _)
            | Self::MapInsert(_, _, _)
            | Self::MapInsertReg(_, _, _)
            | Self::MapRemove(_, _)
            | Self::ObjElemMov(_, _, _)
            | Self::Push(_, _)
            | Self::Return(_) // Modifies a register, but this function doesn't know which one
            | Self::RecursiveReturn(_) // Modifies a register, but this function doesn't know which one
            | Self::VoidReturn
            | Self::Remove(_, _)
            | Self::CallLibFuncVoid(_, _, _)
            | Self::Halt(_)
            | Self::StopErrorCatch
            | Self::ThrowError(_)
            | Self::StoreCell(_, _)
            | Self::CallIndirect(_) // The preceding SaveFrame carries the return register
            | Self::NativeExit
            => None,

            Self::StartErrorCatch(_, y) if *y == u16::MAX => None,

            Self::Mov(_, y)
            | Self::MovChain(y, _, _)
            | Self::SetInt(y, _)
            | Self::SetBool(_, y)
            | Self::CallFunc(_, y)
            | Self::CallFuncRecursive(_, y)
            | Self::CallNative(_, y)
            | Self::CallNativeRec(_, y)
            | Self::SaveFrame(_, y, _)
            | Self::AddFloat(_, _, y)
            | Self::AddInt(_, _, y)
            | Self::AddIntImm(_, _, y)
            | Self::StepIntJmpBack(y, _, _)
            | Self::AddArray(_, _, y)
            | Self::AddStr(_, _, y)
            | Self::MulFloat(_, _, y)
            | Self::MulInt(_, _, y)
            | Self::SubFloat(_, _, y)
            | Self::SubInt(_, _, y)
            | Self::DivFloat(_, _, y)
            | Self::DivInt(_, _, y)
            | Self::ModFloat(_, _, y)
            | Self::ModInt(_, _, y)
            | Self::PowFloat(_, _, y)
            | Self::PowInt(_, _, y)
            | Self::BitAndInt(_, _, y)
            | Self::BitOrInt(_, _, y)
            | Self::BitXorInt(_, _, y)
            | Self::BitNotInt(_, y)
            | Self::ShlInt(_, _, y)
            | Self::ShrInt(_, _, y)
            | Self::Eq(_, _, y)
            | Self::ObjEq(_, _, y)
            | Self::StrEq(_, _, y)
            | Self::NotEq(_, _, y)
            | Self::ObjNotEq(_, _, y)
            | Self::StrNotEq(_, _, y)
            | Self::SupFloat(_, _, y)
            | Self::SupInt(_, _, y)
            | Self::SupEqFloat(_, _, y)
            | Self::SupEqInt(_, _, y)
            | Self::InfFloat(_, _, y)
            | Self::InfInt(_, _, y)
            | Self::InfEqFloat(_, _, y)
            | Self::InfEqInt(_, _, y)
            | Self::SupStr(_, _, y)
            | Self::SupEqStr(_, _, y)
            | Self::InfStr(_, _, y)
            | Self::InfEqStr(_, _, y)
            | Self::BoolAnd(_, _, y)
            | Self::BoolOr(_, _, y)
            | Self::NegBool(_, y)
            | Self::EmptyArray(y)
            | Self::EmptyFnValue(y)
            | Self::NegFloat(_, y)
            | Self::NegInt(_, y)
            | Self::CallLibFunc(_, _, y)
            | Self::GetIndexArray(_, _, y)
            | Self::GetFieldStruct(_, _, y)
            | Self::MapGet(_, _, y)
            | Self::GetSliceArray(_, _, y)
            | Self::GetIndexString(_, _, y)
            | Self::GetSliceString(_, _, y)
            | Self::SetElementString(y, _, _)
            | Self::CallDynamicLibFunc(_, y)
            | Self::CallHostFunc(_, y)
            | Self::IncInt(y)
            | Self::DecInt(y)
            | Self::IncIntTo(_, y)
            | Self::DecIntTo(_, y)
            | Self::StartErrorCatch(_,y)
            | Self::CloneStruct(_, y)
            | Self::CloneEnum(_, y)
            | Self::CloneMap(_, y)
            | Self::NewCell(_, y)
            | Self::LoadCell(_, y)
            | Self::CloneArray(_, y, _) => Some(y),
        }
    }

    /// Calls `f` with each register this instruction writes: the one
    /// [`Self::get_tgt_id`] names, and for `MovChain` the register it refills
    /// as well.
    pub fn for_each_write_reg(self, mut f: impl FnMut(u16)) {
        if let Self::MovChain(_, mid, _) = self {
            f(mid);
        }
        if let Some(reg) = self.get_tgt_id() {
            f(reg);
        }
    }

    /// Calls `f` with each register this instruction reads.
    pub fn for_each_read_reg(mut self, mut f: impl FnMut(u16)) {
        self.read_regs_mut(|reg| f(*reg));
    }

    /// Hands `f` each operand of this instruction that names a register it
    /// reads, to look at or to rewrite.
    pub fn read_regs_mut(&mut self, mut f: impl FnMut(&mut u16)) {
        match self {
            Self::AddFloat(a, b, _)
            | Self::AddInt(a, b, _)
            | Self::AddArray(a, b, _)
            | Self::AddStr(a, b, _)
            | Self::MulFloat(a, b, _)
            | Self::MulInt(a, b, _)
            | Self::SubFloat(a, b, _)
            | Self::SubInt(a, b, _)
            | Self::DivFloat(a, b, _)
            | Self::DivInt(a, b, _)
            | Self::ModFloat(a, b, _)
            | Self::ModInt(a, b, _)
            | Self::PowFloat(a, b, _)
            | Self::PowInt(a, b, _)
            | Self::BitAndInt(a, b, _)
            | Self::BitOrInt(a, b, _)
            | Self::BitXorInt(a, b, _)
            | Self::ShlInt(a, b, _)
            | Self::ShrInt(a, b, _)
            | Self::Eq(a, b, _)
            | Self::NotEq(a, b, _)
            | Self::ObjEq(a, b, _)
            | Self::ObjNotEq(a, b, _)
            | Self::StrEq(a, b, _)
            | Self::StrNotEq(a, b, _)
            | Self::SupFloat(a, b, _)
            | Self::SupInt(a, b, _)
            | Self::SupEqFloat(a, b, _)
            | Self::SupEqInt(a, b, _)
            | Self::InfFloat(a, b, _)
            | Self::InfInt(a, b, _)
            | Self::InfEqFloat(a, b, _)
            | Self::InfEqInt(a, b, _)
            | Self::SupStr(a, b, _)
            | Self::SupEqStr(a, b, _)
            | Self::InfStr(a, b, _)
            | Self::InfEqStr(a, b, _)
            | Self::BoolAnd(a, b, _)
            | Self::BoolOr(a, b, _)
            | Self::GetIndexArray(a, b, _)
            | Self::GetSliceArray(a, b, _)
            | Self::GetIndexString(a, b, _)
            | Self::GetSliceString(a, b, _)
            | Self::NotEqJmp(a, b, _)
            | Self::EqJmp(a, b, _)
            | Self::ObjNotEqJmp(a, b, _)
            | Self::ObjEqJmp(a, b, _)
            | Self::StrNotEqJmp(a, b, _)
            | Self::StrEqJmp(a, b, _)
            | Self::SupFloatJmp(a, b, _)
            | Self::SupIntJmp(a, b, _)
            | Self::SupEqFloatJmp(a, b, _)
            | Self::SupEqIntJmp(a, b, _)
            | Self::InfFloatJmp(a, b, _)
            | Self::InfIntJmp(a, b, _)
            | Self::InfEqFloatJmp(a, b, _)
            | Self::InfEqIntJmp(a, b, _)
            | Self::InfIntJmpBack(a, b, _)
            | Self::StepIntJmpBack(a, b, _)
            | Self::Push(a, b)
            | Self::SetFieldStruct(a, b, _)
            | Self::AddFieldFloat(a, b, _)
            | Self::MovChain(_, a, b)
            | Self::MapGet(a, b, _)
            | Self::MapInsert(_, a, b)
            | Self::MapRemove(a, b)
            | Self::StoreCell(a, b)
            | Self::Remove(a, b) => {
                f(a);
                f(b);
            }

            Self::SetElementObj(a, b, c)
            | Self::SetElementString(a, b, c)
            | Self::MapInsertReg(a, b, c) => {
                f(a);
                f(b);
                f(c);
            }

            Self::Mov(a, _)
            | Self::AddIntImm(a, _, _)
            | Self::IncInt(a)
            | Self::DecInt(a)
            | Self::IncIntTo(a, _)
            | Self::DecIntTo(a, _)
            | Self::NegFloat(a, _)
            | Self::NegInt(a, _)
            | Self::BitNotInt(a, _)
            | Self::CallLibFunc(_, a, _)
            | Self::Print(a)
            | Self::StoreFuncArg(a)
            | Self::Return(a)
            | Self::RecursiveReturn(a)
            | Self::IsFalseJmp(a, _)
            | Self::IsTrueJmp(a, _)
            | Self::ThrowError(a)
            | Self::GetFieldStruct(a, _, _)
            | Self::NegBool(a, _)
            | Self::NewCell(a, _)
            | Self::LoadCell(a, _)
            | Self::CallIndirect(a)
            | Self::ObjElemMov(a, _, _) => f(a),

            Self::CallLibFuncVoid(func, a, b) => {
                f(a);
                if matches!(
                    *func,
                    LibFuncVoid::FsWrite
                        | LibFuncVoid::FsAppend
                        | LibFuncVoid::FsCopy
                        | LibFuncVoid::FsWriteBytes
                        | LibFuncVoid::EventOn
                ) {
                    f(b);
                }
            }
            Self::Halt(x) if *x != 0 => f(x),

            Self::CloneArray(src, _, _)
            | Self::CloneStruct(src, _)
            | Self::CloneEnum(src, _)
            | Self::CloneMap(src, _) => {
                f(src);
            }

            Self::Halt(_)
            | Self::Jmp(_)
            | Self::JmpBack(_)
            | Self::VoidReturn
            | Self::CallFunc(_, _)
            | Self::CallFuncRecursive(_, _)
            | Self::CallNative(_, _)
            | Self::CallNativeRec(_, _)
            | Self::NativeExit
            | Self::SaveFrame(_, _, _)
            | Self::CallDynamicLibFunc(_, _)
            | Self::CallHostFunc(_, _)
            | Self::EmptyArray(_)
            | Self::EmptyFnValue(_)
            | Self::SetInt(_, _)
            | Self::StartErrorCatch(_, _)
            | Self::StopErrorCatch
            | Self::SetBool(_, _) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Instr;

    /// One instruction is one word. A fourth operand would make it two, which
    /// doubles the bytecode a program carries and the bytes each dispatch
    /// reads.
    #[test]
    fn instruction_is_one_word() {
        assert_eq!(size_of::<Instr>(), 8);
    }

    /// A value is two words: the NaN box and the word an `int` needs. A third
    /// would widen every register and every list slot in a program.
    #[test]
    fn a_value_is_two_words() {
        assert_eq!(size_of::<crate::data::Data>(), 16);
    }
}
