<!--
This file is derived from keel (https://github.com/horacehoff/keel),
Copyright 2026 Horace Hoff, licensed under the Apache License, Version 2.0.
It has been modified by the candela authors. See the NOTICE file.
-->
# candela

[![coverage](https://codecov.io/gh/lumen-fx/candela/branch/main/graph/badge.svg)](https://codecov.io/gh/lumen-fx/candela)

A small statically typed scripting language with Rust-like syntax.

## Why candela

candela is the scripting language of the Lumen UI framework, and it works on
its own as well. Programs are type-checked before they run, so a mistake shows
up as a compile error instead of surfacing halfway through a run, and the
syntax stays close enough to Rust to read without a tour.

Reach for it when you want to script an application without embedding a large
runtime, or when you want a small language for programs that start quickly and
behave the same every time.

candela began as a fork of [keel](https://github.com/horacehoff/keel), a
language written by Horace Hoff, and its compiler, virtual machine and type
system are built on that work. What changed since the fork is recorded in
[NOTICE](NOTICE) and in the repository's history, which carries keel's commits.

## Quick start

Install on Linux or macOS:

```sh
curl -fsSL https://candela.lumenfx.dev/install.sh | sh
```

On Windows, run the per-user installer from
<https://github.com/lumen-fx/candela/releases/latest/download/candela-windows-x86_64.msi>.

Write `hello.cdl`:

```rust
fn main() {
    print("Hello, world!");
}
```

Run it:

```sh
candela hello.cdl
```

Run `candela` with no arguments for a REPL.

## What you get

- **Types without ceremony.** Annotations are optional on locals and function
  parameters; the compiler infers the rest and reports mismatches before the
  program starts.
- **Structs, tuples, enums and match.** Struct fields can declare defaults,
  and `Opts { cwd: "a", .. }` writes only what differs. A tuple `(1, "a")`
  groups values by position. Enum variants carry payloads, and `match` binds
  them and a tuple's elements by pattern.
- **Methods.** An `impl` block attaches methods to a struct, an enum, or a
  built-in type, called as `value.method()`.
- **Functions as values.** Pass a named function or an anonymous `fn(x) => x * 2`
  to another function.
- **Collections.** List and map literals, a set built on maps, and JSON parsing
  and serialisation in the standard library.
- **One import form.** `import "std/json";` binds the module's name, so you
  call `json::parse(s)`; `import "std/assert" { eq };` brings named items into
  scope. The methods of the built-in types, `Option` and `Result` need no
  import at all.
- **Code per target.** `@cfg(web)` compiles a declaration or a statement only
  where the host turns the flag on, so one program can carry a browser and a
  desktop version of the same function.
- **A standard library written in candela.** The `.cdl` sources ship beside the
  toolchain, so you can read any of it.
- **Projects and packages.** `candela new` starts a project, `candela add`
  pulls a package in from the registry, and `candela run` compiles and runs it
  against what the manifest lists. A package is another place an import
  resolves from, so nothing about importing changes.
- **Work that finishes later.** The standard library runs other programs,
  downloads files, unpacks archives and holds WebSocket connections on threads
  of its own. What they report arrives in the function you passed, and the
  program keeps running until it has.
- **Compiled artifacts.** `candela build` turns a source file into a `.cdlb`
  artifact, and `candela-vm` runs it. The artifact carries machine code for the
  functions the code generator handles, beside the bytecode for everything. The
  runtime binary links no parser, compiler, code generator or REPL.
- **Editor support.** A language server and five clients live in this
  repository: extensions for VS Code, the IntelliJ-based IDEs and Zed, and the
  grammar and configuration Neovim and Helix install. The VS Code extension
  installs from the Marketplace or Open VSX; the rest build from source.
- **Embedding.** A Rust host registers functions of its own, calls a script's
  functions by name, and exchanges values with it, either compiling the source
  in-process or loading a `.cdlb` with the compiler left out.
- **Macros, when you want them.** `macro name($x: expr) => template;` declares
  a macro in candela, and `name!( ... )` uses it; a host can also register
  macros in its own language behind the same `!`. Nothing in the language or
  the standard library needs one.
- **Attributes the host defines.** A `host` block declares attributes such as
  `attribute system(writes: type[] = []) on fn;`, and a script writes them on
  the declarations each one names: functions, methods, fields, parameters and
  the rest. The compiler checks every use, and the host reads them back from
  the program or the `.cdlb` without running it, so an engine can schedule
  script functions as systems of its own.

## Performance

Median wall-clock time in milliseconds for a program compiled with
`candela build` and run on candela-vm, where its functions run as machine code,
against Python 3 and LuaJIT with its JIT on, on an Intel Core i9-12900K. Lower
is faster.

| Program | candela | Python 3 | LuaJIT |
| --- | --- | --- | --- |
| Recursive fib | 14.8 | 273 | 20.4 |
| Iterative fib | 3.2 | 532 | 3.6 |
| N-body | 44.4 | 2151 | 47.1 |
| Binary trees | 215 | 759 | 604 |
| Sqrt loop | 13.1 | 582 | 37.5 |
| FizzBuzz | 15.6 | 97.6 | 37.9 |

`candela file.cdl` runs the same programs on the interpreter.
[BENCHMARKS.md](BENCHMARKS.md) has the full set, with source runs and LuaJIT
with its JIT off, the programs, and how to run them yourself.

## Limitations

candela is in beta: the language is not stable yet, and a release can break
programs; its migration notes say what changed. The REPL re-runs the whole session on every line, which
repeats any side effects earlier lines had.

## Documentation

Full documentation is at <https://candela.lumenfx.dev>, and mirrored under
<https://docs.lumenfx.dev/candela>. To work on candela itself, read
[CONTRIBUTING.md](CONTRIBUTING.md).

## Licence

Apache-2.0. See [LICENSE](LICENSE). candela is a fork of
[keel](https://github.com/horacehoff/keel) by Horace Hoff; see
[NOTICE](NOTICE).
