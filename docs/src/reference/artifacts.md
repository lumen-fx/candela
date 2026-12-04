# Artifacts

A `.cdlb` file is a compiled candela program. You build one with the `candela`
toolchain and run it with `candela-vm`, the small runtime that carries no
parser, compiler or REPL.

## Building one

```sh
candela build game.cdl
```

This writes `game.cdlb` beside the source. Pass `-o` to choose the path. See
[the command line](cli.md).

The whole program goes into the one file. Every workspace `.cdl` module the
program imports, and every standard-library module it uses, is linked into the
artifact, so it runs with no source tree present.

## Running one

```sh
candela-vm game.cdlb
```

The artifact produces the same output as running the source through `candela`.
`candela-vm` loads it, binds anything it refers to by name, and runs `main`.

## What the artifact records

- The bytecode instructions and the register file they run against.
- The constant pools: strings, objects and maps built at compile time.
- The struct and enum type tables, with field and variant names.
- The registers each recursive call site saves across its call, and the
  allocation sizes the VM needs up front.
- The source text of every file that went into the program, along with the span
  each instruction came from. This is what lets a runtime error from an artifact
  print the same underlined source report you get when running from source.
- A recipe for each dynamic-library binding: the library name, the C symbol, and
  the marshalling signature. A library your program names is recorded exactly as
  the `dylib` block wrote it; one a standard-library module names is recorded
  relative to the `libs` directory, and marked as the library's own.
- A recipe for each `host` function: its namespace, name, signature, and whether
  it is variadic.
- An export table: one entry per host-callable function, with the call
  trampoline the compiler emitted for it.
- For a program that imports [std/event](../standard-library/event.md), the
  trampoline the runtime runs event handlers through, after `main` and from
  `dispatch_events`.
- The attribute table: every [attribute](../language/attributes.md) a script
  wrote, with the namespace and name of its declaration, the function or struct
  it is on, and the value of each argument. A host reads it from a loaded
  program or straight from the file; see
  [embedding](../integration/embedding.md#reading-attributes).
- Machine code for the functions the code generator handles, for the machine
  the build ran on or the one `--target` named. See [machine code](#machine-code).
- The function table: every compiled function with its name, where it starts,
  the registers and types of its parameters, what it returns, and the type of
  each value its instructions write. Code generation reads it, and a tool that
  works on the program can too; `candela-vm` skips it.

The two recipe tables are references, not contents. A dynamic library's bytes
are never embedded; the runtime re-opens the library by name and re-resolves the
symbol when it loads the artifact, then rebuilds the calling interface from the
recorded signature. This keeps artifacts small and lets a system library be
upgraded underneath one, and it means the library has to be present wherever the
artifact runs. `candela-vm` looks beside the artifact first, then through the
loader's own paths, and never in the working directory. A Rust host that ships
its libraries in a directory of its own names it, and the load looks there
before the loader's own paths. See [C
libraries](../integration/c-libraries.md#finding-the-library).

The same applies to the standard library. A program that imports only
pure-candela modules is self-contained. The modules that bind a native library
(`math`, `random`, `time`, `process`, `http`, `websocket`, `archive`, `regex`,
`toml`) make an artifact using them need that library at run time, and `candela-vm` looks for it where the toolchain keeps it: the directory
`CANDELA_LIB_PATH` names, or `libs/` beside the binary, which is where an
install puts it. Such an artifact therefore runs from any working directory. See
[the standard library overview](../standard-library/overview.md).
`candela_vm::artifact::native_libraries(bytes)` lists the standard library
native libraries an artifact binds, as their paths under `libs` without a
platform suffix (`std_src/net/net`), with nothing opened; `candela build
--stage` copies exactly those beside `candela-vm`.

The WebAssembly runtime loads no library. It binds a recipe the standard
library owns to its own built-in version of that function, so an artifact that
uses `math`, `random` or `time` runs in a browser too; a recipe for any
other library refuses the load there.

## The export table

A host calls into a script by name, and working out how to make that call is the
compiler's job: it specialises the function for its parameter types and lays
down a short run of instructions that moves the arguments into place, calls it,
and stops. The runtime carries no compiler, so `candela build` does that work
ahead of time and records the result. Each entry names the function, where its
trampoline starts, which registers its parameters live in, and their declared
types.

A function gets an entry when all of the following hold:

- It is defined in the file you are building, not in a module it imports.
- It is reachable by its bare name, and it is not `main`.
- Every parameter has a type a host value can be: `int`, `float`, `bool`,
  `string`, `null`, `any`, a struct or a tuple whose fields are all such types,
  a union of those, an array of those, or a string-keyed map of those.

The parameter types are what a host's arguments are checked against. A
function with a parameter typed as an enum or a function is left out, since a
host has no way to build one, and so is one taking a struct that holds itself. See [embedding](../integration/embedding.md) for how a host makes the
call.

Compiling an entry point is also what type-checks the function's body, so the
build compiles one for every function whose parameters are all annotated, not
only for the ones that end up in the table. A body that does not compile at its
declared parameter types fails the build, naming the error.

A function with a bare parameter that the program calls is compiled by that
call, at the types it passes, and gets no entry. One that nothing in the program
calls is there for a host to call, so the build warns about each bare parameter
(`unannotated_host_parameter`) and compiles the entry point with the bare
parameters typed `any`. When the body does not compile that way, the build warns
again (`no_host_entry_point`, carrying the error the body raised) and goes on
without the entry. Annotate the parameters with the types the host passes to
silence the warning and have the body checked at those types. A generic function
gets no entry either way.

## Machine code

A release build compiles the functions it can to machine code and puts the code
in the artifact beside the bytecode. `candela-vm` loads it and runs those
functions as machine code; everything else runs on the interpreter, and a call
goes between the two either way. The bytecode stays complete, so the same
artifact runs anywhere `candela-vm` does, with or without the code.

A function runs as machine code when every instruction in it is one the code
generator handles: arithmetic, comparisons, branches and loops, calls, list
indexing and struct fields, `print`, and `dylib` calls with `int` and `float`
arguments. Functions that work with strings, maps, closures, `try` or host
functions stay on the interpreter for now.

The program behaves the same either way: the same output, the same errors with
the same messages and spans, the same `try` and `catch`, and the same call depth
limit. Deep recursion goes on in the interpreter once the machine code has used
the stack it keeps for itself, so a recursion that would overflow the thread
still stops at the limit with the usual error.

A section records the architecture and operating system it was built for, the
processor features it needs, and the layout of the runtime it expects.
`candela-vm` runs the bytecode instead when any of these does not match the
machine it runs on, and when the operating system refuses to let memory hold
code, as iOS does and macOS does for a program built with the hardened runtime.
The artifact loads either way.

Code is generated for x86-64 and aarch64 on Linux, macOS and Windows, for the
baseline processor of each. `candela build --no-native` leaves it out, and
`candela build --target <triple>` builds it for another machine; see [the
command line](cli.md). A debug build carries none. The WebAssembly runtime runs
the bytecode.

## Version compatibility

The file starts with a four-byte marker and a one-byte format version. The
runtime accepts exactly the version it was built for and rejects anything else
rather than risk decoding it wrongly.

The version is raised whenever the shape of what is recorded changes. It has
been raised for:

- the dynamic-library and host-function tables
- the enum type table
- the map, JSON and `any` operations
- the export table
- the map `remove` instruction, together with the mark on the dynamic libraries
  the standard library owns
- `int` widening to 64 bits, which gave every recorded value a second word
- the cell instructions a captured variable is read and written through
- the indirect call, which dispatches on the function a value holds
- the instruction that builds a function value, which tells a function from the
  list it is built as
- the string comparison and bitwise instructions, which sit among the existing
  instructions and so renumber the ones after them
- maps keeping insertion order, which made the order of each map's recorded
  pairs the order the program built them in
- the loop step and the add-a-constant instructions, which sit among the
  existing instructions and so renumber the ones after them
- the move chain and the add-to-a-float-field instructions, which renumber the
  instructions after them the same way
- machine code sections, and the function table after the image
- the type test `is` compiles to, and the type codes that check what a list or
  a map holds
- the event entry, and the instructions `std/event` and the directory, byte and
  digest functions of `std/fs` compile to
- the attribute table
- the signature a function named in an attribute argument carries, and
  attributes on enums
- attributes on methods, parameters, constants, fields, variants and `impl`
  blocks
- the instruction `fs::set_mode` compiles to

There is no forward or backward compatibility across a change, and there is no
conversion tool.

In practice this means: build the artifact with the toolchain whose `candela-vm`
will run it, and rebuild after a toolchain upgrade. The failure is loud, not
silent, so a stale artifact is reported rather than mis-run.

## What candela-vm refuses

- A file that does not carry the `.cdlb` marker, or is too short to hold a
  header.
- An artifact built for a different format version.
- An artifact whose body does not decode.
- An artifact whose dynamic library cannot be opened. The message names the
  library as written, the filename it resolved to, and what the loader said.
- An artifact whose library opened but does not export a symbol it needs.
- An artifact that declares a `host` block. Host functions come from the program
  that embeds candela, and the standalone runtime registers none, so it names
  the functions and refuses rather than fail at the call. Run such a program
  from a host instead; see [embedding](../integration/embedding.md).

All of these are reported before the program starts, so an artifact either runs
or tells you why it cannot.

An embedding host loads the same artifact by handing over the closures it
registered. Binding happens at load, and it checks arity and types the way
compiling a script does, so an unregistered name or a closure of the wrong shape
is reported before the program starts rather than at the call.
