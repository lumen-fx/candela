//! Bytecode artifact format (`.cdlb`) and the VM-only load/run API.
//!
//! This mirrors an AOT model: the full `candela` toolchain (compiler + VM)
//! compiles a `.cdl` source to a compact, self-contained bytecode artifact
//! ([`ProgramImage`] serialized via [`serialize_image`]), and the VM-only
//! `candela-vm` binary loads it ([`load_program`]) and runs it
//! ([`RuntimeProgram::run`]) WITHOUT the parser, compiler, or REPL.
//!
//! An embedding host gets the same two halves the `Engine`/`Program` pair
//! gives it, minus the compiler: it supplies a [`HostRegistry`] at load so the
//! artifact's `host` functions bind to Rust closures, and it invokes script
//! functions by name through [`RuntimeProgram::call`], which runs a trampoline
//! the compiler emitted at build time.
//!
//! The on-disk format is: a 4-byte magic (`CDLB`), a 1-byte format version, then
//! a `postcard`-encoded [`ProgramImage`]. `postcard` was chosen over `bincode`
//! because it is `no_std`/`alloc`-friendly and its varint encoding keeps the
//! artifact small; it also pulls in the least code, which matters for the
//! `candela-vm` binary-size budget.
//!
//! [`ProgramImage`] carries `pub` fields so the `candela` crate's `build`
//! subcommand can populate it from a fresh compile; everything needed to LOAD
//! and RUN it lives here.

use crate::attributes::Attribute;
use crate::attributes::AttributeTable;
use crate::data::Data;
use crate::embed::HostBindError;
use crate::embed::HostDispatch;
use crate::embed::HostRegistry;
use crate::embed::Value;
use crate::embed::describe_value;
use crate::embed::marshal_args;
use crate::embed::unmarshal_into;
use crate::embed::unmarshal_value;
use crate::embed::value_matches_type;
use crate::errors::Diagnostic;
use crate::errors::ErrorCtx;
use crate::errors::RuntimeError;
use crate::instr::Instr;
use crate::rt::DataType;
use crate::rt::DynamicLibFn;
use crate::rt::EnumType;
use crate::rt::EnumVariant;
use crate::rt::GcStats;
use crate::rt::HostFnSig;
use crate::rt::InstrSrc;
use crate::rt::LibraryOrigin;
use crate::rt::Pools;
use crate::rt::Source;
use crate::rt::Span;
use crate::rt::Struct;
#[cfg(not(target_arch = "wasm32"))]
use crate::rt::TargetOs;
#[cfg(not(target_arch = "wasm32"))]
use crate::rt::resolve_library_filename;
use crate::vm;
use crate::vm::CandelaMap;
use crate::vm::MapPool;
use crate::vm::ObjectPool;
use crate::vm::Pool;
use crate::vm::RegisterFile;
use crate::vm::StringPool;
use serde::Deserialize;
use serde::Serialize;
use smol_strc::SmolStr;
use std::collections::HashMap;

/// The pair of words a value is recorded as. See [`Data::into_words`].
pub type DataWords = (u64, i64);

/// 4-byte artifact magic, so a non-`.cdlb` file fails cleanly.
const MAGIC: [u8; 4] = *b"CDLB";
/// Bumped whenever the serialized shape changes, so a mismatched artifact is
/// rejected instead of mis-decoded. Version 2 added the dynamic-library and
/// host-function recipe tables (`dyn_lib_fns`/`host_fns`). Version 3 added the
/// native-enum type table (`enums`) and the `CloneEnum` instruction. Version 4
/// added the map/json/any library functions (`Keys`/`Values`/`JsonParse`/
/// `JsonStringify` and the `is_*`/`as_*` value ops). Version 5 added the export
/// table (`exports`), the call trampolines that back
/// [`RuntimeProgram::call`]. Version 6 added the `MapRemove` instruction and
/// the origin of each dynamic-library recipe, which says whether its spec is
/// the program's own or a path into the standard library's `libs` directory.
/// Version 7 widened `int` to 64 bits, so every recorded value carries a
/// second word. Version 8 added the cell instructions a captured variable is
/// read and written through. Version 9 added the indirect call, which dispatches
/// on the function a value carries. Version 10 added the instruction that
/// builds a function value, which tells a function from the list it is built
/// as wherever one becomes text. Version 11 added the string comparison and
/// bitwise instructions, which sit among the existing ones and so renumber the
/// instructions after them, and gave the order of each map's recorded pairs a
/// meaning: a map is walked in the order its keys went in, so the pair list is
/// the program's order and an artifact from before the change cannot supply it.
/// Version 12 added the loop step and the add-a-constant instructions, which
/// sit among the existing ones and so renumber the instructions after them.
/// Version 13 added the move chain and the add-to-a-float-field instructions,
/// which renumber the instructions after them the same way. Version 14 added
/// the machine code sections ([`ProgramImage::native`]) and the function table
/// that follows the image ([`FunctionTable`]). Version 15 added the type test
/// `is` compiles to for a struct, an enum, a function, a union or a collection,
/// and the nested type codes that check what a list or a map holds. Version 16
/// added the event entry ([`ProgramImage::event_entry`]) and the instructions
/// `std/event` and the new `std/fs` functions compile to. Version 17 added the
/// attribute table ([`ProgramImage::attributes`]). Version 20 added the
/// instruction `fs::set_mode` compiles to.
const FORMAT_VERSION: u8 = 20;

/// Serializable mirror of a compiled program's runtime state.
///
/// A dedicated DTO keeps `serde` off the hot runtime types: `Data` becomes its
/// pair of raw words, `SmolStr` becomes `String`, maps become key/value pairs.
/// Only [`Instr`], [`Span`], and [`DataType`] carry `serde` derives directly.
/// Fields are `pub` so the compiler front-end can build an image from a fresh
/// compile.
#[derive(Serialize, Deserialize)]
pub struct ProgramImage {
    pub instructions: Vec<Instr>,
    pub registers: Vec<DataWords>,
    pub objs: Vec<Vec<DataWords>>,
    pub maps: Vec<Vec<(DataWords, DataWords)>>,
    pub strings: Vec<String>,
    pub instr_src: Vec<InstrSrcImage>,
    /// The registers each recursive call site saves across its call, indexed by
    /// the call-site id its `SaveFrame` carries.
    pub callsite_registers: Vec<Vec<u16>>,
    pub structs: Vec<StructImage>,
    pub enums: Vec<EnumImage>,
    pub sources: Vec<SourceImage>,
    pub allocated_arg_count: u64,
    pub allocated_call_depth: u64,
    /// Recipe for each dynamic-library binding, in `DynamicLibFn` id order. The
    /// artifact stores only the logical library name, symbol, and marshalling
    /// signature, never the shared object's bytes, so the VM re-opens the
    /// library and re-binds the symbol by name at load time (see
    /// [`resolve_library_filename`]).
    pub dyn_lib_fns: Vec<DynLibFnImage>,
    /// Recipe for each `host` function declared by the program, in host-fn id
    /// order. The [`HostRegistry`] handed to [`load_program`] supplies the
    /// closure behind each one; an unregistered name is a load error.
    pub host_fns: Vec<HostFnImage>,
    /// One entry per host-callable function, each with the call trampoline the
    /// compiler emitted for it at build time. This is what lets the VM invoke a
    /// script function by name with no compiler present.
    pub exports: Vec<ExportImage>,
    /// The trampoline the runtime runs event handlers through: `std/event`'s
    /// `dispatch`, taking a budget and whether to wait. Present when the
    /// program imports `std/event`.
    pub event_entry: Option<ExportImage>,
    /// Machine code for some of the program's functions, one section per
    /// machine it was built for. The VM runs the first section this machine
    /// can run and the bytecode for everything else; a program whose sections
    /// all name another machine runs on bytecode alone. The bytecode stays
    /// complete either way.
    pub native: Vec<NativeImage>,
    /// Every attribute a `host` block declares that the program's scripts
    /// wrote on a function or a struct, as the compiler checked it.
    pub attributes: Vec<Attribute>,
}

/// Machine code `candela build` generated for one kind of machine, and what
/// the VM needs to know to run it.
///
/// The code has no relocations left: calls between its functions were
/// resolved when it was laid out, and it reaches the VM only through the
/// context the VM passes in. Loading it is a copy into memory the VM then
/// makes executable, and a rewrite of the calls it covers.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct NativeImage {
    /// The version of the contract between the code and the VM: the context
    /// layout, the helper functions, and the layout of a value. A VM that
    /// speaks another version runs bytecode.
    pub abi: u32,
    pub arch: NativeArch,
    /// The operating system the calling convention is that of.
    pub os: NativeOs,
    /// Instruction set extensions the code uses beyond the architecture's
    /// baseline, by the names Rust's feature detection uses. The VM checks
    /// each one on the machine it runs on.
    pub cpu_features: Vec<String>,
    /// Where the object pool's per-object vector keeps its size, buffer
    /// pointer and length, as the build measured it. The code reads objects
    /// through that layout, so the VM checks it against its own.
    pub object_layout: [u8; 3],
    /// The most stack one of the functions takes per call, in bytes. The VM
    /// sizes how deep native recursion may go from it before a call carries
    /// on in the interpreter.
    pub frame_bytes: u32,
    /// The functions the section holds.
    pub functions: Vec<NativeFunctionImage>,
    /// The function that stands in for `main`, when `main` itself was
    /// compiled.
    pub main: Option<u32>,
    /// The call instructions the VM rewrites to call into the section.
    pub sites: Vec<NativeSiteImage>,
    pub code: Vec<u8>,
}

/// An architecture machine code is built for.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeArch {
    X86_64,
    Aarch64,
}

/// An operating system whose calling convention machine code follows.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeOs {
    Linux,
    MacOs,
    Windows,
}

/// One function in a [`NativeImage`].
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct NativeFunctionImage {
    /// The instruction its bytecode starts at.
    pub loc: u32,
    /// Where its entry point starts in the section's code.
    pub offset: u32,
    /// Whether it returns a value.
    pub returns: bool,
}

/// A call instruction the VM points at a native function once it loads.
#[derive(Serialize, Deserialize, Clone, Copy, Debug)]
pub struct NativeSiteImage {
    /// The instruction, a `CallFunc` or a `CallFuncRecursive`.
    pub at: u32,
    /// Its callee, by index into [`NativeImage::functions`].
    pub function: u32,
}

/// What the compiler knows about each function of a program, written after
/// the [`ProgramImage`] in a `.cdlb`.
///
/// It is what code generation reads instead of working types out of the
/// bytecode: where each function starts, which registers its parameters
/// arrive in, and the type of every value each instruction writes. The VM
/// never reads it.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct FunctionTable {
    pub functions: Vec<FunctionImage>,
}

/// One compiled function in a [`FunctionTable`]: `main`, or one
/// specialisation of a declared function or closure.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct FunctionImage {
    /// The name the function was declared with; `main` for the program's
    /// entry.
    pub name: String,
    /// The instruction the body starts at.
    pub entry: u32,
    /// The register each parameter arrives in, in declaration order.
    pub params: Vec<u16>,
    /// The type of each parameter.
    pub param_types: Vec<DataType>,
    /// What the function returns: `Null` for nothing.
    pub returns: DataType,
    /// The register a closure reads its captured environment from.
    pub env: Option<u16>,
    /// Whether a call through a function value can reach it.
    pub indirect: bool,
    /// The type of the value each instruction of the body writes into each
    /// register it writes, in instruction order.
    pub defs: Vec<DefImage>,
}

/// The type of one value an instruction writes.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct DefImage {
    /// The instruction.
    pub at: u32,
    /// The register it writes.
    pub reg: u16,
    /// The type of what it writes there. `Unknown` where the compiler cannot
    /// tell, such as an element of a list built from a literal.
    pub ty: DataType,
}

/// Serializable recipe for one dynamic-library binding: enough to re-open the
/// library and re-resolve the symbol by name at load, with no embedded bytes.
#[derive(Serialize, Deserialize)]
pub struct DynLibFnImage {
    /// Logical library name (`z`, `sqlite3`) or path. A program's own binding
    /// records it exactly as the source `dylib "..."` block wrote it; a
    /// standard-library one records it relative to the `libs` directory.
    pub library: String,
    /// The C symbol resolved within `library`.
    pub symbol: String,
    /// `[ return_type, arg_types... ]`, driving the rebuilt libffi CIF.
    pub types: Vec<DataType>,
    /// Which search `library` is resolved through at load.
    pub origin: LibraryOrigin,
}

/// Serializable recipe for one `host` function: its fully-qualified name and
/// marshalling signature, so an embedding runtime can re-bind it by name.
#[derive(Serialize, Deserialize)]
pub struct HostFnImage {
    pub namespace: String,
    pub name: String,
    /// `[ return_type, arg_types... ]`.
    pub types: Vec<DataType>,
    pub variadic: bool,
}

impl From<&HostFnImage> for HostFnSig {
    fn from(image: &HostFnImage) -> Self {
        Self {
            types: image.types.clone().into_boxed_slice(),
            namespace: SmolStr::from(image.namespace.as_str()),
            name: SmolStr::from(image.name.as_str()),
            variadic: image.variadic,
        }
    }
}

/// One host-callable function, with the call trampoline `candela build`
/// compiled for it.
///
/// The compiler specialises the function for its declared parameter types and
/// lays down a short instruction run that moves the parameter registers into
/// place, calls the specialisation, and halts. Invoking it is then a matter of
/// writing marshalled arguments into `arg_registers` and executing from
/// `entry`; the result is left in `ret_register`.
#[derive(Serialize, Deserialize)]
pub struct ExportImage {
    /// The name the function is called by, as written in the source.
    pub name: String,
    /// Instruction index the trampoline starts at.
    pub entry: u64,
    /// The register holding each parameter, in declaration order.
    pub arg_registers: Vec<u16>,
    /// The declared type of each parameter, checked against the host's
    /// arguments before the call runs.
    pub arg_types: Vec<DataType>,
    /// The register the trampoline leaves the result in. Register 0 is the null
    /// sink, which is what a function returning nothing lands on.
    pub ret_register: u16,
}

#[derive(Serialize, Deserialize)]
pub struct InstrSrcImage {
    pub instr: Instr,
    pub span: Span,
    pub file_id: u16,
}

#[derive(Serialize, Deserialize)]
pub struct StructImage {
    pub name: String,
    pub fields: Vec<(String, DataType, Span)>,
    pub id: u16,
    pub name_span: Span,
}

#[derive(Serialize, Deserialize)]
pub struct EnumImage {
    pub name: String,
    pub variants: Vec<EnumVariantImage>,
    pub id: u16,
    pub name_span: Span,
}

#[derive(Serialize, Deserialize)]
pub struct EnumVariantImage {
    pub name: String,
    pub payload: Vec<DataType>,
    pub name_span: Span,
}

#[derive(Serialize, Deserialize)]
pub struct SourceImage {
    pub filename: String,
    pub contents: String,
}

/// The registers a call read its arguments from and left its result in.
struct ExportRegisters {
    arg_registers: Box<[u16]>,
    ret_register: u16,
}

/// Whether a host value reaches a script function by reference, so a call
/// can hand back what the function did to it.
#[must_use]
pub fn passed_by_reference(value: &Value) -> bool {
    matches!(
        value,
        Value::Array(_) | Value::Map(_) | Value::Struct { .. }
    )
}

/// One host-callable function in a loaded program: where its trampoline starts,
/// which registers its parameters live in, and what it leaves the result in.
struct Export {
    entry: usize,
    arg_registers: Box<[u16]>,
    arg_types: Box<[DataType]>,
    ret_register: u16,
}

impl From<ExportImage> for Export {
    fn from(e: ExportImage) -> Self {
        Self {
            entry: e.entry as usize,
            arg_registers: e.arg_registers.into_boxed_slice(),
            arg_types: e.arg_types.into_boxed_slice(),
            ret_register: e.ret_register,
        }
    }
}

/// A loaded, ready-to-run program image with owned runtime state.
///
/// Produced by [`load_program`] from `.cdlb` bytes. [`Self::run`] executes it
/// exactly as the full `candela` binary runs a freshly compiled program, and
/// [`Self::call`] invokes an exported function by name. Registers and heap
/// pools stay resident between calls, so state one call establishes is visible
/// to the next.
pub struct RuntimeProgram {
    instructions: Vec<Instr>,
    registers: Vec<Data>,
    pools: Pools,
    instr_src: Vec<InstrSrc>,
    callsite_registers: Vec<Vec<u16>>,
    dyn_lib_fns: Vec<DynamicLibFn>,
    host_sigs: Vec<HostFnSig>,
    host_dispatch: Vec<HostDispatch>,
    exports: HashMap<String, Export>,
    /// Where the event dispatcher's trampoline starts, when there is one.
    event_entry: Option<Export>,
    structs: Vec<Struct>,
    enums: Vec<EnumType>,
    sources: Vec<Source>,
    allocated_arg_count: usize,
    allocated_call_depth: usize,
    /// The program's machine code, when its artifact carries some this
    /// machine runs.
    native: Option<crate::native::NativeCode>,
    /// The attributes its scripts wrote.
    attributes: Vec<Attribute>,
}

impl RuntimeProgram {
    /// Loads the first of `sections` this machine can run, and points the
    /// calls it covers at it. Without one the program runs on bytecode.
    fn load_native(&mut self, sections: &[NativeImage]) {
        if sections.is_empty() {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        let dylibs = self
            .dyn_lib_fns
            .iter()
            .map(|f| f.ptr.as_ptr().cast::<u8>())
            .collect();
        #[cfg(target_arch = "wasm32")]
        let dylibs = Vec::new();
        self.native = crate::native::load(sections, &mut self.instructions, dylibs);
    }

    /// How many of the program's functions run as machine code on this
    /// machine: zero when its artifact carries none this machine runs.
    #[must_use]
    pub fn native_functions(&self) -> usize {
        self.native.as_ref().map_or(0, |n| n.functions.len())
    }

    /// Runs the program's `main` to completion.
    ///
    /// A runtime error prints its report and ends the process, matching the
    /// full `candela <file.cdl>` path exactly. A
    /// host that wants the error as a value instead runs this inside
    /// [`collect_diagnostic`](crate::collect_diagnostic).
    pub fn run(&mut self) {
        let err_ctx = ErrorCtx {
            instr_src: &self.instr_src,
            sources: &self.sources,
        };
        let mut register_file = RegisterFile(std::mem::take(&mut self.registers));
        let result = vm::execute(
            &self.instructions,
            &mut register_file,
            &mut self.pools,
            &err_ctx,
            &self.callsite_registers,
            &self.dyn_lib_fns,
            &self.structs,
            &self.enums,
            self.allocated_arg_count,
            self.allocated_call_depth,
            &self.host_sigs,
            &self.host_dispatch,
            0,
            self.native.as_ref(),
        );
        self.registers = std::mem::take(&mut register_file.0);
        if let Err(error) = result {
            error.report(&err_ctx);
        }
        // Work `main` started may still be running: keep running its handlers
        // until nothing is held and nothing is queued.
        if self.event_entry.is_some()
            && let Err(error) = self.run_events(-1, true)
        {
            let err_ctx = ErrorCtx {
                instr_src: &self.instr_src,
                sources: &self.sources,
            };
            error.report(&err_ctx);
        }
    }

    /// Runs the handlers of events that have arrived for this program, at
    /// most `budget` of them, and answers how many ran. Never waits.
    ///
    /// A host that runs its own loop calls this from it, on the thread the
    /// program runs on, after the waker it set with
    /// [`set_event_waker`](crate::set_event_waker) said something arrived. A
    /// program that does not import `std/event` has no handlers, and the
    /// answer is always 0.
    ///
    /// # Errors
    ///
    /// Returns [`CallError::Runtime`] when a handler raised an error no `try`
    /// caught. The events behind it stay queued for the next call.
    pub fn dispatch_events(&mut self, budget: u32) -> Result<usize, CallError> {
        if self.event_entry.is_none() {
            return Ok(0);
        }
        self.run_events(i64::from(budget), false).map_err(|error| {
            CallError::Runtime(error.diagnostic(&ErrorCtx {
                instr_src: &self.instr_src,
                sources: &self.sources,
            }))
        })
    }

    /// Runs the event entry with `budget` and `wait`, answering how many
    /// handlers ran.
    fn run_events(&mut self, budget: i64, wait: bool) -> Result<usize, RuntimeError> {
        let Some(entry) = &self.event_entry else {
            return Ok(0);
        };
        let (start, ret) = (entry.entry, entry.ret_register as usize);
        self.registers[entry.arg_registers[0] as usize] = Data::int(budget);
        self.registers[entry.arg_registers[1] as usize] = Data::from(wait);
        self.execute_raw(start)?;
        Ok(self.registers[ret].as_int().max(0) as usize)
    }

    /// Invokes the exported function `name` with `args`, returning its value
    /// (or [`Value::Null`] for a function that returns nothing).
    ///
    /// The call runs the trampoline the compiler emitted for the function at
    /// build time, against the resident register and heap state, so globals a
    /// previous call or `main` established remain visible. Arguments are
    /// checked against the declared parameter types before anything runs.
    ///
    /// # Errors
    ///
    /// Returns a [`CallError`] if the artifact exports no such function, if the
    /// arguments disagree with the declared signature, or if the call raises a
    /// runtime error.
    pub fn call(&mut self, name: &str, args: &[Value]) -> Result<Value, CallError> {
        let export = self.run_export(name, args)?;
        Ok(self.read_register(export.ret_register))
    }

    /// [`Self::call`], handing back what the function left in each argument it
    /// was passed by reference.
    ///
    /// A list, a map and a struct reach a script function by reference, so
    /// what the function writes into one is written into the value the call
    /// passed. Once the call returns, every argument that is one of those is
    /// replaced with its final value; every other argument is left as it was.
    /// This is how a host passes data in, lets the script change it, and reads
    /// the result back in one call.
    ///
    /// # Errors
    ///
    /// As [`Self::call`]. An argument is only replaced once the call has run
    /// without an error.
    pub fn call_in_out(&mut self, name: &str, args: &mut [Value]) -> Result<Value, CallError> {
        let export = self.run_export(name, args)?;
        for (arg, &register) in args.iter_mut().zip(export.arg_registers.iter()) {
            if passed_by_reference(arg) {
                self.read_register_into(register, arg);
            }
        }
        Ok(self.read_register(export.ret_register))
    }

    /// Checks `args` against the export `name`, marshals them into its
    /// argument registers and runs its trampoline, answering the registers it
    /// read its arguments from and left its result in.
    fn run_export(&mut self, name: &str, args: &[Value]) -> Result<ExportRegisters, CallError> {
        let export = self
            .exports
            .get(name)
            .ok_or_else(|| CallError::UnknownFunction(name.to_owned()))?;

        if export.arg_registers.len() != args.len() {
            return Err(CallError::ArgCount {
                function: name.to_owned(),
                expected: export.arg_registers.len(),
                found: args.len(),
            });
        }
        for (idx, (arg, declared)) in args.iter().zip(export.arg_types.iter()).enumerate() {
            if !value_matches_type(arg, declared, &self.structs, &self.enums) {
                return Err(CallError::ArgType {
                    function: name.to_owned(),
                    index: idx + 1,
                    expected: AttributeTable::new(Vec::new(), &self.structs, &self.enums)
                        .type_name(declared),
                    found: describe_value(arg),
                });
            }
        }

        let entry = export.entry;
        let registers = ExportRegisters {
            arg_registers: export.arg_registers.clone(),
            ret_register: export.ret_register,
        };
        marshal_args(
            args,
            &export.arg_types,
            &registers.arg_registers,
            &mut self.registers,
            &mut self.pools,
            &self.structs,
            &self.enums,
        );

        self.execute_from(entry)?;
        Ok(registers)
    }

    /// The value register `register` holds, read back into a host [`Value`].
    fn read_register(&self, register: u16) -> Value {
        unmarshal_value(
            self.registers[register as usize],
            &self.pools.objs,
            &self.pools.maps,
            &self.pools.strings,
            &self.structs,
            &self.enums,
        )
    }

    /// [`Self::read_register`], written over `out`, which keeps what of it
    /// has the same shape.
    fn read_register_into(&self, register: u16, out: &mut Value) {
        unmarshal_into(
            out,
            self.registers[register as usize],
            &self.pools.objs,
            &self.pools.maps,
            &self.pools.strings,
            &self.structs,
            &self.enums,
        );
    }

    /// Every attribute the program's scripts wrote, with the struct and enum
    /// tables the types in it refer to.
    #[must_use]
    pub fn attributes(&self) -> AttributeTable {
        AttributeTable::new(self.attributes.clone(), &self.structs, &self.enums)
    }

    /// Does up to about `budget` units of garbage collection while the
    /// program is idle, and answers whether no collection work is left.
    ///
    /// Call it between calls into the program, where the host would otherwise
    /// wait, such as between frames. It carries on a collection already under
    /// way, or begins one when the heap has grown enough since the last; on a
    /// heap that has not, it does nothing and answers `true`. A unit is about
    /// one object traced or one freed slot, never a length of time, so the
    /// same calls do the same work on every machine. `collect(u32::MAX)` runs
    /// a whole collection. Beginning a collection reads every root at once
    /// whatever the budget.
    ///
    /// Once a host has called this, allocations leave more of the work to it
    /// and begin a collection themselves only when the heap has grown further.
    pub fn collect(&mut self, budget: u32) -> bool {
        self.pools.collect(&self.registers, budget)
    }

    /// What the collector has done over this program's heap, and how large
    /// the heap is. See [`GcStats`].
    #[must_use]
    pub fn gc_stats(&self) -> GcStats {
        self.pools.gc_stats()
    }

    /// The names of every function this artifact exports, in no particular
    /// order.
    pub fn exports(&self) -> impl Iterator<Item = &str> {
        self.exports.keys().map(String::as_str)
    }

    /// Runs the VM against the resident state starting at instruction `start`,
    /// capturing any runtime error as a [`Diagnostic`].
    fn execute_from(&mut self, start: usize) -> Result<(), Diagnostic> {
        self.execute_raw(start).map_err(|error| {
            error.diagnostic(&ErrorCtx {
                instr_src: &self.instr_src,
                sources: &self.sources,
            })
        })
    }

    /// Runs the VM against the resident state starting at instruction `start`.
    fn execute_raw(&mut self, start: usize) -> Result<(), RuntimeError> {
        let err_ctx = ErrorCtx {
            instr_src: &self.instr_src,
            sources: &self.sources,
        };

        // Move the register file out so the VM can borrow it mutably, then
        // reclaim it (register state must persist across calls).
        let mut register_file = RegisterFile(std::mem::take(&mut self.registers));

        // An error comes back as a value, so a call sets up no unwind and
        // leaves the process panic hook alone.
        let result = vm::execute(
            &self.instructions,
            &mut register_file,
            &mut self.pools,
            &err_ctx,
            &self.callsite_registers,
            &self.dyn_lib_fns,
            &self.structs,
            &self.enums,
            self.allocated_arg_count,
            self.allocated_call_depth,
            &self.host_sigs,
            &self.host_dispatch,
            start,
            self.native.as_ref(),
        );

        self.registers = std::mem::take(&mut register_file.0);
        result
    }
}

/// Why a [`RuntimeProgram::call`] did not produce a value.
#[derive(Debug)]
pub enum CallError {
    /// The artifact exports no function under this name.
    UnknownFunction(String),
    /// The call passed a different number of arguments than the function
    /// declares.
    ArgCount {
        function: String,
        expected: usize,
        found: usize,
    },
    /// An argument does not match the parameter type it was passed for.
    /// `index` is 1-based.
    ArgType {
        function: String,
        index: usize,
        expected: String,
        found: String,
    },
    /// The call ran and raised a runtime error.
    Runtime(Diagnostic),
}

impl From<Diagnostic> for CallError {
    fn from(diagnostic: Diagnostic) -> Self {
        Self::Runtime(diagnostic)
    }
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownFunction(name) => write!(
                f,
                "this artifact exports no function named '{name}'; only functions defined in the file it was built from, with every parameter annotated, are callable by name"
            ),
            Self::ArgCount {
                function,
                expected,
                found,
            } => write!(
                f,
                "'{function}' takes {expected} argument(s) but the call passed {found}"
            ),
            Self::ArgType {
                function,
                index,
                expected,
                found,
            } => write!(
                f,
                "argument {index} of '{function}' is declared '{expected}' but the call passed a {found}"
            ),
            Self::Runtime(diagnostic) => f.write_str(&diagnostic.message),
        }
    }
}

impl std::error::Error for CallError {}

impl RuntimeProgram {
    /// Reconstructs a runnable program from a decoded [`ProgramImage`].
    ///
    /// This is where a `.cdlb`'s dynamic-library and host recipes are turned
    /// back into live bindings: each `dylib` symbol is re-resolved through the
    /// OS loader by logical name (never from embedded bytes), and each `host`
    /// function is bound to the closure `hosts` registered under the same name,
    /// with its signature checked against the recorded declaration.
    ///
    /// # Errors
    ///
    /// Returns [`LoadError`] if a referenced library cannot be opened, a symbol
    /// cannot be resolved, or a declared `host` function is unregistered or
    /// bound to a closure of a different shape.
    fn from_image(img: ProgramImage, hosts: &HostRegistry) -> Result<Self, LoadError> {
        let objs: ObjectPool = Pool(
            img.objs
                .into_iter()
                .map(|v| {
                    v.into_iter()
                        .map(|(boxed, int)| Data::from_words(boxed, int))
                        .collect()
                })
                .collect(),
        );
        let maps: MapPool = Pool(
            img.maps
                .into_iter()
                .map(|pairs| {
                    let mut m = CandelaMap::default();
                    for ((k_boxed, k_int), (v_boxed, v_int)) in pairs {
                        m.insert(
                            Data::from_words(k_boxed, k_int),
                            Data::from_words(v_boxed, v_int),
                        );
                    }
                    m
                })
                .collect(),
        );
        let strings = StringPool::from_strings(img.strings);

        let structs = structs_from_images(img.structs);
        let enums = enums_from_images(img.enums);

        // `host` functions need a host-supplied closure to dispatch to. Bind
        // them all before anything runs, so an unbound call is impossible once
        // the program is loaded.
        let host_sigs: Vec<HostFnSig> = img.host_fns.iter().map(HostFnSig::from).collect();
        let host_dispatch = hosts.bind(&host_sigs, &structs)?;

        let dyn_lib_fns = resolve_dyn_lib_fns(&img.dyn_lib_fns, &structs)?;

        let exports = img
            .exports
            .into_iter()
            .map(|e| (e.name.clone(), Export::from(e)))
            .collect();
        let event_entry = img.event_entry.map(Export::from);

        Ok(Self {
            instructions: img.instructions,
            registers: img
                .registers
                .into_iter()
                .map(|(boxed, int)| Data::from_words(boxed, int))
                .collect(),
            pools: Pools::new(objs, maps, strings),
            instr_src: img
                .instr_src
                .into_iter()
                .map(|s| InstrSrc {
                    instr: s.instr,
                    span: s.span,
                    file_id: s.file_id,
                })
                .collect(),
            callsite_registers: img.callsite_registers,
            dyn_lib_fns,
            host_sigs,
            host_dispatch,
            exports,
            event_entry,
            structs,
            enums,
            sources: img
                .sources
                .into_iter()
                .map(|s| Source {
                    filename: SmolStr::from(s.filename),
                    contents: s.contents,
                })
                .collect(),
            allocated_arg_count: img.allocated_arg_count as usize,
            allocated_call_depth: img.allocated_call_depth as usize,
            native: None,
            attributes: img.attributes,
        })
    }
}

/// The runtime struct table a `.cdlb` recorded.
fn structs_from_images(images: Vec<StructImage>) -> Vec<Struct> {
    images
        .into_iter()
        .map(|s| Struct {
            name: SmolStr::from(s.name),
            fields: s
                .fields
                .into_iter()
                .map(|(n, t, sp)| (SmolStr::from(n), t, sp))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
            id: s.id,
            name_span: s.name_span,
        })
        .collect()
}

/// The runtime enum table a `.cdlb` recorded.
fn enums_from_images(images: Vec<EnumImage>) -> Vec<EnumType> {
    images
        .into_iter()
        .map(|e| EnumType {
            name: SmolStr::from(e.name),
            variants: e
                .variants
                .into_iter()
                .map(|v| EnumVariant {
                    name: SmolStr::from(v.name),
                    payload: v.payload.into_boxed_slice(),
                    name_span: v.name_span,
                })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
            id: e.id,
            name_span: e.name_span,
        })
        .collect()
}

/// Re-opens each referenced dynamic library through the OS loader and rebuilds a
/// live [`DynamicLibFn`] (libffi CIF + code pointer) for every recorded symbol.
///
/// Libraries are opened once and shared across their symbols. The logical name
/// is mapped to this platform's filename convention via
/// [`resolve_library_filename`], so an artifact built on one OS resolves the
/// right file on another. The directories a host named with
/// [`set_dylib_dirs`](crate::rt::set_dylib_dirs) are searched before the
/// loader's own paths, which is how an application ships its libraries in a
/// directory of its own. A recipe the standard library owns is searched for
/// under the toolchain's `libs` directory as well, so an artifact that imports
/// `std/math` runs from any working directory.
#[cfg(not(target_arch = "wasm32"))]
fn resolve_dyn_lib_fns(
    recipes: &[DynLibFnImage],
    structs: &[Struct],
) -> Result<Vec<DynamicLibFn>, LoadError> {
    use crate::rt::open_library;
    use libloading::Library;
    use std::rc::Rc;

    // Keyed by origin as well as filename: the same relative path means one
    // file under the toolchain's `libs` and another beside the program.
    let mut libs: HashMap<(LibraryOrigin, String), Rc<Library>> = HashMap::default();
    let mut out: Vec<DynamicLibFn> = Vec::with_capacity(recipes.len());

    for recipe in recipes {
        let filename = resolve_library_filename(&recipe.library, TargetOs::CURRENT);
        let key = (recipe.origin, filename.clone());
        let lib = if let Some(lib) = libs.get(&key) {
            Rc::clone(lib)
        } else {
            let lib = Rc::new(open_library(&filename, recipe.origin).map_err(|e| {
                LoadError::LibraryOpen {
                    spec: recipe.library.clone(),
                    filename: filename.clone(),
                    message: e,
                }
            })?);
            // A library that posts events gets the runtime's table before
            // the program can call into it.
            crate::events::init_library(&lib);
            libs.insert(key, Rc::clone(&lib));
            lib
        };

        let ptr = unsafe {
            let sym = lib
                .get::<*const ()>(recipe.symbol.as_bytes())
                .map_err(|_| LoadError::SymbolNotFound {
                    library: recipe.library.clone(),
                    symbol: recipe.symbol.clone(),
                })?;
            libffi::middle::CodePtr(sym.try_as_raw_ptr().ok_or_else(|| {
                LoadError::SymbolNotFound {
                    library: recipe.library.clone(),
                    symbol: recipe.symbol.clone(),
                }
            })?)
        };

        // types[0] is the return type; types[1..] are the argument types.
        let (return_type, arg_types) = recipe.types.split_first().unwrap_or((&DataType::Null, &[]));
        let cif = libffi::middle::Cif::new(
            arg_types.iter().map(|t| t.to_c_type(structs)),
            return_type.to_c_type(structs),
        );

        out.push(DynamicLibFn {
            types: recipe.types.clone().into_boxed_slice(),
            library: SmolStr::from(recipe.library.as_str()),
            origin: recipe.origin,
            symbol: SmolStr::from(recipe.symbol.as_str()),
            _lib: lib,
            ptr,
            cif,
        });
    }

    Ok(out)
}

/// On targets without the FFI backend (wasm) no library loads. A binding the
/// standard library owns resolves to the runtime's own function for it; any
/// other refuses the load rather than silently dropping the binding.
#[cfg(target_arch = "wasm32")]
fn resolve_dyn_lib_fns(
    recipes: &[DynLibFnImage],
    _structs: &[Struct],
) -> Result<Vec<DynamicLibFn>, LoadError> {
    recipes
        .iter()
        .map(|recipe| {
            let intrinsic = match recipe.origin {
                LibraryOrigin::StandardLibrary => {
                    crate::intrinsics::lookup(&recipe.library, &recipe.symbol)
                }
                LibraryOrigin::Program => None,
            };
            let Some(intrinsic) = intrinsic else {
                return Err(LoadError::LibraryOpen {
                    spec: recipe.library.clone(),
                    filename: recipe.library.clone(),
                    message: String::from("dynamic libraries are not supported on this target"),
                });
            };
            Ok(DynamicLibFn {
                types: recipe.types.clone().into_boxed_slice(),
                library: SmolStr::from(recipe.library.as_str()),
                origin: recipe.origin,
                symbol: SmolStr::from(recipe.symbol.as_str()),
                intrinsic,
            })
        })
        .collect()
}

/// Why a `.cdlb` artifact could not be loaded.
#[derive(Debug)]
pub enum LoadError {
    /// The magic header is missing (not a `.cdlb` file).
    BadMagic,
    /// The file is shorter than the fixed header.
    Truncated,
    /// The artifact's format version is not understood by this runtime.
    UnsupportedVersion(u8),
    /// The `postcard` body failed to decode.
    Decode(postcard::Error),
    /// A referenced dynamic library could not be opened by the OS loader.
    LibraryOpen {
        /// Logical name/path as written in the source.
        spec: String,
        /// The platform filename it mapped to at load.
        filename: String,
        /// The loader's error text.
        message: String,
    },
    /// A symbol declared by a `dylib` block was not found in its library.
    SymbolNotFound { library: String, symbol: String },
    /// The artifact's `host` functions could not be bound to the registry the
    /// load was given.
    HostBinding(HostBindError),
}

impl From<HostBindError> for LoadError {
    fn from(error: HostBindError) -> Self {
        Self::HostBinding(error)
    }
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadMagic => write!(f, "not a candela bytecode artifact (bad magic header)"),
            Self::Truncated => write!(f, "truncated candela bytecode artifact"),
            Self::UnsupportedVersion(v) => write!(
                f,
                "unsupported .cdlb format version {v} (this runtime understands version {FORMAT_VERSION})"
            ),
            Self::Decode(e) => write!(f, "failed to decode .cdlb body: {e}"),
            Self::LibraryOpen {
                spec,
                filename,
                message,
            } => write!(
                f,
                "cannot open dynamic library '{spec}' (resolved to '{filename}') referenced by this artifact: {message}"
            ),
            Self::SymbolNotFound { library, symbol } => write!(
                f,
                "dynamic library '{library}' does not export the symbol '{symbol}' this artifact needs"
            ),
            Self::HostBinding(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for LoadError {}

/// Loads a `.cdlb` bytecode artifact into a runnable [`RuntimeProgram`].
///
/// `hosts` supplies the Rust closures the artifact's `host` blocks bind to.
/// Pass an empty [`HostRegistry`] for a program that declares none; a program
/// that declares one it does not cover fails to load, naming what is missing.
///
/// # Errors
///
/// Returns a [`LoadError`] if the magic/version header is wrong, the body fails
/// to decode, a dynamic library cannot be re-bound, or a `host` function cannot
/// be bound to the registry.
pub fn load_program(bytes: &[u8], hosts: &HostRegistry) -> Result<RuntimeProgram, LoadError> {
    if bytes.len() < 5 {
        return Err(LoadError::Truncated);
    }
    if bytes[0..4] != MAGIC {
        return Err(LoadError::BadMagic);
    }
    let version = bytes[4];
    if version != FORMAT_VERSION {
        return Err(LoadError::UnsupportedVersion(version));
    }
    // The function table follows the image, and the VM has no use for it.
    let (mut img, _table): (ProgramImage, &[u8]) =
        postcard::take_from_bytes(&bytes[5..]).map_err(LoadError::Decode)?;
    let sections = std::mem::take(&mut img.native);
    #[allow(unused_mut)]
    let mut program = RuntimeProgram::from_image(img, hosts)?;
    program.load_native(&sections);
    Ok(program)
}

/// Serializes a [`ProgramImage`] to `.cdlb` bytes (magic + version + body),
/// followed by the function table when there is one.
///
/// # Errors
///
/// Returns the serialization error as a string if the `postcard` body cannot be
/// encoded.
pub fn serialize_image(
    image: &ProgramImage,
    functions: Option<&FunctionTable>,
) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&MAGIC);
    bytes.push(FORMAT_VERSION);
    let body = postcard::to_allocvec(image).map_err(|e| e.to_string())?;
    bytes.extend_from_slice(&body);
    if let Some(functions) = functions {
        let table = postcard::to_allocvec(functions).map_err(|e| e.to_string())?;
        bytes.extend_from_slice(&table);
    }
    Ok(bytes)
}

/// Reads a `.cdlb` back into its image and the function table that follows
/// it, for a tool that works on the program rather than runs it. The table
/// is `None` for an artifact written without one.
///
/// # Errors
///
/// Returns a [`LoadError`] if the header is wrong or either part fails to
/// decode.
pub fn read_artifact(bytes: &[u8]) -> Result<(ProgramImage, Option<FunctionTable>), LoadError> {
    if bytes.len() < 5 {
        return Err(LoadError::Truncated);
    }
    if bytes[0..4] != MAGIC {
        return Err(LoadError::BadMagic);
    }
    if bytes[4] != FORMAT_VERSION {
        return Err(LoadError::UnsupportedVersion(bytes[4]));
    }
    let (image, rest): (ProgramImage, &[u8]) =
        postcard::take_from_bytes(&bytes[5..]).map_err(LoadError::Decode)?;
    if rest.is_empty() {
        return Ok((image, None));
    }
    let table: FunctionTable = postcard::from_bytes(rest).map_err(LoadError::Decode)?;
    Ok((image, Some(table)))
}

/// The standard library native libraries an artifact binds, as the paths its
/// recipes record relative to the toolchain's `libs` directory, without the
/// platform's suffix (`std_src/net/net`), sorted and each once. Nothing is
/// opened. A tool that ships an app copies exactly these beside
/// `candela-vm`; [`resolve_library_filename`](crate::rt::resolve_library_filename)
/// gives each one's file name on a platform. A program's own `dylib` blocks
/// are not listed: they name their libraries themselves.
///
/// # Errors
///
/// Returns a [`LoadError`] if the header is wrong or the image fails to
/// decode.
pub fn native_libraries(bytes: &[u8]) -> Result<Vec<String>, LoadError> {
    let (image, _) = read_artifact(bytes)?;
    let mut libraries: Vec<String> = image
        .dyn_lib_fns
        .into_iter()
        .filter(|f| f.origin == LibraryOrigin::StandardLibrary)
        .map(|f| f.library)
        .collect();
    libraries.sort();
    libraries.dedup();
    Ok(libraries)
}

/// Reads the attribute table out of a `.cdlb` without loading the program:
/// no library is opened and no `host` function is bound, so a build tool or
/// an editor lists what a program declares with nothing registered.
///
/// # Errors
///
/// Returns a [`LoadError`] if the header is wrong or the image fails to
/// decode.
pub fn read_attributes(bytes: &[u8]) -> Result<AttributeTable, LoadError> {
    let (image, _) = read_artifact(bytes)?;
    let structs = structs_from_images(image.structs);
    let enums = enums_from_images(image.enums);
    Ok(AttributeTable::new(image.attributes, &structs, &enums))
}
