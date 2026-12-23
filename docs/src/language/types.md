# Types

Candela is statically typed with inference. Most types go unwritten, but every
expression has one, and the compiler rejects a program whose types do not line
up before it runs.

## The built-in types

| Type | Written as | Example values |
| --- | --- | --- |
| Integer | `int` | `0`, `42`, `-7` |
| Floating point | `float` | `1.5`, `0.0`, `-2.75` |
| String | `string` | `"hello"`, `""` |
| Boolean | `bool` | `true`, `false` |
| No value | `()` | `()` |
| List | `T[]` | `[1, 2, 3]` |
| Map | `{K: V}` | `{"a": 1}` |
| Tuple | `(A, B)` | `(1, "a")` |
| Function | `fn(A) -> R` | `fn(x) => x` |

`int` is a signed 64-bit integer and `float` is double precision. A numeric
literal with a decimal point is a `float`; without one it is an `int`. An
exponent makes a `float` too, with a point or without: `1e3`, `2.5e-1`,
`6.02e23`. An `int` literal outside -9223372036854775808 to 9223372036854775807
is a compile error at the literal; give it a decimal point or an exponent to
write it as a `float` instead. A `float` literal past what double precision
holds, roughly 1.8e308, is a compile error at the literal too, rather than an
infinity the program then runs on.

Arithmetic that leaves the range wraps around it rather than raising, so a sum
past the top comes back at the bottom.

A string literal is written in double quotes and may run over several lines.
Inside it, `\n`, `\t`, `\r` and `\0` stand for a newline, a tab, a carriage
return and a null character, and `\"` and `\\` for a quote and a backslash.
`\x41` is the ASCII character with that hex code, from `\x00` to `\x7F`, and
`\u{1F600}` is the Unicode character with that code, one to six hex digits in
braces. A backslash before any other character is a compile error at the
escape, so a regular expression's `\d` is written `"\\d"`. Any other
character, accented letters and emoji included, is written as itself.

Lists and maps are covered in [Collections](collections.md), functions in
[Functions](functions.md), tuples in [Tuples](#tuples) below, and your own types
in [Enums](enums.md) and in [Structs](#structs) below. A function's type is inferred wherever the value
says it; write `fn(A) -> R` where a declaration has to say what it accepts,
such as a struct field or a parameter.

## Inspecting a type

`type(value)` returns the type as a string, which is the quickest way to check
what the compiler inferred.

```rust
fn main() {
    print(type("hi"), type(1), type(1.5), type(true), type(null));
    print(type([1, 2]), type({"a": 1}));
}
```

Every answer is written the way the same type is written in a program: a struct
or an enum by its declared name, a dynamic value as `any`, and a function as
`fn(A) -> R`. It is the type the compiler inferred, so a value it could not pin
reads `any` however the program later fills it.

### Testing a type with `is`

`value is T` answers whether the value is a `T`, as a `bool`. `T` is any type
an annotation can name: `int`, a struct, an enum, `int[]`, `{string: any}`, a
union, or a generic type with its arguments, such as `Option<int>` or its
shorthand `int?`. A list or a
map is checked down to what it holds, so a list of `any` passes `is int[]` only
when every element is an `int`.

```rust
import "std/json";

fn main() {
    let v = json::parse("[1, 2, 3]")?;
    print(v is int[], v is string[], v is any[]);
}
```

Where the static type already answers the test, it costs nothing to run. A
test for a type the value can never have answers `false`: a function compiles
once for each type its callers pass, and the test is how one body serves them
all. `()` has one value, so test for it with `value == ()`.

Inside the body of an `if` or a `while` whose condition is `v is T`, the
variable `v` has the type `T`, and so does every use of it to the right of an
`&&` after the test. An `else if` with a test of its own does the same for its
branch. An `else` branch is not narrowed; write `else if v is U` to name the
other type.

```rust
fn describe(v) -> string {
    if v is int {
        return "the number " + string(v + 1);
    } else if v is string {
        return "the word " + v.uppercase();
    }
    return "something else";
}

fn main() {
    print(describe(41), describe("hi"), describe(true));
}
```

On an enum, `is` tests the variant with the pattern a `match` arm would write,
and the names in the pattern hold the payload in the same places a narrowed
variable has its type.

```rust
fn main() {
    let found = {"port": 80}.get("port");
    if found is Some(p) && p > 0 {
        print("port " + string(p));
    }
    print(found is None);
}
```

`is` binds as tightly as `<` and `>`: looser than arithmetic, tighter than
`==` and `&&`. See [operators](../reference/operators.md).

### Downcasting with `as`

`value as T` hands the value on typed as `T`, checking it while the program
runs. A value of another type raises `bad_downcast`, which a `catch` can take;
see [Error handling](error-handling.md). `T` is any type `is` accepts, so `as`
also turns the `{any: any}` a JSON document gives into the `{string: any}` a
function declares, checking every key.

```rust
import "std/json";

fn port(cfg: {string: any}) -> int {
    if cfg.get("port") is Some(p) && p is int {
        return p;
    }
    return 8080;
}

fn main() {
    let cfg = json::parse("{\"port\": 80}")? as {string: any};
    print(port(cfg));
}
```

Where the static type already is a `T`, `as` does nothing. Where it can never
be one, such as `3 as string`, the downcast is a compile error: that is a
conversion, `string(3)`. A parameter declared `any` is the exception: it holds
whatever each call passes, so a downcast of it is always checked when it runs,
and a branch written for another type compiles even where a call never takes
it.

```rust
fn show(tag: string, value: any) {
    if tag == "name" {
        print("name: " + (value as string));
    } else {
        print("count: " + string(value as int));
    }
}
```

## Numbers convert between int and float

An `int` goes wherever a `float` is expected and becomes that float: a
parameter, a variable declared `float`, a struct field, a return value, an
element of a list or a map, an enum payload. One `int` and one `float` in the
same arithmetic or comparison work in floats, and the result is a `float`.

```rust
fn area(r: float) -> float {
    return 3.14159 * r * r;
}

fn main() {
    let count = 3;
    let speed: float = 10;
    print(count * 1.5, area(2), speed);
    print([1, 2.5], 1 == 1.0);
}
```

A `float` goes where an `int` is expected too, truncated toward zero the way
`int(x)` truncates it: `2.9` becomes `2` and `-2.9` becomes `-2`. That drops
the fraction, so the compiler warns at each place it happens, with the code
`implicit_float_to_int`. Write `int(x)` there to say the truncation is meant.

The conversion is settled when the program compiles, from the types the
compiler sees, and costs nothing for code that does not mix the two. A few
rules decide the corners:

- A literal's type is the one it is written with: `5` is an `int` and `5.0` a
  `float`. Where a `float` is expected, `5` is compiled as `5.0`.
- `/` and `%` on two ints stay integer division and remainder: `7 / 2` is `3`.
  Write one side as a float, `7 / 2.0`, to divide as floats. A float divided by
  an int zero divides as floats too: `2.0 / 0` is an infinity.
- The bitwise operators `&`, `|`, `^^`, `~`, `<<` and `>>` take ints only. A
  float operand is a compile error, not a conversion.
- `==`, `!=`, `<`, `<=`, `>` and `>=` compare the numbers, so `1 == 1.0` is
  true. Values typed `any` are compared as they are, so an `int` and a `float`
  that only meet at run time are not equal.
- A list or map literal that mixes the two holds floats: `[1, 2.5]` is a
  `float[]`. A literal written where a `float[]` or a `{string: float}` is
  declared builds its elements as floats. A list or map held in a variable keeps
  its type: an `int[]` is not a `float[]`, since converting it would mean
  copying it.
- A variable declared without a type keeps the number type of its first value.
  `let total = 0;` is an `int`, and a float written into it later is truncated,
  with the warning; start it as `0.0` to hold floats. An assignment still
  changes the type of such a variable to anything other than the other number
  type. See [Variables](variables.md#assigning).
- A struct field default converts like any other value: `x: float = 5` starts
  at `5.0`.
- A generic value converts where its instantiation is declared:
  `Cell { value: 3 }` where a `Cell<float>` is expected is built as a
  `Cell<float>`, and `Some(1)` where an `Option<float>` is expected is
  `Some(1.0)`. A type parameter one position binds to `int` and another to
  `float` is `float`, so `Pair { a: 1, b: 2.5 }` is a `Pair<float>`.
- The value in front of a method call is not converted: a method is found by
  the type its receiver has, so `3.sqrt()` is a compile error.
- List indexes, slice bounds, range bounds and map keys are not converted:
  `xs[1.5]` is a compile error, since a fractional index names no element.

## Other conversions

Every other conversion is written out, by calling the type you want: `int`,
`float`, `string`, or `bool`. Adding a number to a string is a compile error.

```rust
fn main() {
    let count = 3;
    print("count: " + string(count));
}
```

`int` accepts a `string` or a `float`, `float` accepts a `string` or an `int`,
`string` accepts any value, and `bool` accepts the strings `"true"` and
`"false"`. A conversion that cannot succeed raises at runtime; see
[Error handling](error-handling.md).

Text that may not hold a number is read with `s.parse<T>()`, which answers an
`Option`: `Some` with the value, or `None` where the text is not one. `T` is
`int`, `float` or `bool`.

```rust
fn main() {
    print("42".parse<int>(), "4.5".parse<float>(), "nope".parse<int>());
    if "7".parse<int>() is Some(n) {
        print(n + 1);
    }
}
```

## Truthiness

There is none, and none is added for you. `0`, `""` and `null` are not tests,
and a condition of any type but `bool` is a compile error at the condition. Write
the comparison out.

```rust
fn main() {
    let items = [];
    if items.len() == 0 {
        print("empty");
    }
}
```

## No value: ()

`()` is the type of no value, and `()` is its one value. A function that
returns without a value returns `()`, and a call that succeeds with nothing to
hand back answers `Ok(())`, a `()!string`: `fs::write` does, so a caller can
pass its failure on with `?` and has no value to ignore when it works.

```rust
fn save(name: string) -> ()!string {
    if name == "" {
        return Err("no name");
    }
    return Ok(());
}

fn main() {
    match save("notes") {
        Ok(()) => print("saved"),
        Err(e) => print(e),
    }
    print(save("") else ());
}
```

`()` is no tuple: a tuple holds two values or more, and `()` holds none. No
other type accepts it, so a variable is never implicitly empty. A function that
returns nothing may write `-> ()` or leave its return annotation off.

At run time `()` is the value a host knows as `null`, which candela code may
write too, and `print(())` prints `null`. It stands for "no value was
returned", and for the empty value a host passes in an `any`, and nothing
else: a value that may be absent is an
[`Option`](../standard-library/option.md), written `T?`, which the lookups
that may find nothing (`m.get(k)`, `xs.first()`) answer, and which needs no
import.

## Where you write a type

Type annotations appear on struct fields, enum variant payloads, the signature
blocks that declare foreign functions, and, where you want them, function
parameters, return types and `let` declarations. The type grammar is the same in
all of them.

- `int`, `float`, `bool`, `string`: the built-in types.
- `()`: the type of no value; see [No value](#no-value).
- `T[]`: a list of `T`, for example `string[]` or `int[][]`.
- `T?`: a `T` that may be absent, the same type as `Option<T>`. `int?[]` is a
  list of options, `int[]?` an optional list.
- `{K: V}`: a map from `K` to `V`, for example `{string: int}`.
- A struct or enum name: that type.
- `A|B`: a union, a value that is either an `A` or a `B`.
- `fn(A, B) -> R`: a function taking an `A` and a `B` and returning an `R`.
  Leave the arrow off for one that returns nothing.
- `(A, B)`: a tuple of an `A` and a `B`, with two or more element types, for
  example `(int, string)` or `(float, float)[]`.
- `(T)`: parentheses around one type, which group it the way they group an
  expression.
- `any`: a slot whose type is decided by the value, written on a struct
  field, a parameter, a return type, a `let`, or an enum payload.

`[]` after a function type belongs to its return type, so `fn(int) -> int[]` is
a function returning a list of ints. Parenthesise to put the function itself in
a list: `(fn(int) -> int)[]`. The same rule reads a map value type,
`{string: fn(int) -> int}`, as a map of functions.

An annotation is not only checked against the value. Where a collection carries
no element type of its own the annotation supplies one: an empty list has no
element type and an empty map has neither a key nor a value type, so a parameter
declared `Value[]` decides that the body sees `Value` elements, a parameter
declared `{string: Value}` decides that it sees `string` keys and `Value`
values, a `-> Value[]` or `-> {string: Value}` return type decides what the
caller gets back from `return []` or `return {}`, and `let xs: Value[] = [];`
decides what the local holds. An annotation never overrides a type the value
does have, so passing `[1, 2]` to a `Value[]` parameter is still an error. An
empty collection in a `let` without an annotation takes its element types from
the first value put into it instead.

## Tuples

A tuple holds a fixed number of values side by side, each of its own type, read
by position. It suits a value that is only a pair or a triple, such as two
results handed back from one function, where naming a struct would add nothing.

Write the values in parentheses, separated by commas, and read an element with a
dot and its position, counted from zero.

```rust
fn min_max(xs: int[]) -> (int, int) {
    let lo = xs[0];
    let hi = xs[0];
    for x in xs {
        if x < lo { lo = x; }
        if x > hi { hi = x; }
    }
    return (lo, hi);
}

fn main() {
    let range = min_max([4, 1, 7]);
    print(range.0, range.1);
    print(range, type(range));
}
```

A tuple has two or more elements. One value in parentheses is that value,
grouped, and `(a,)` is a parse error. A tuple's type is its element types in
parentheses, `(int, string)`, and it goes anywhere a type goes: a parameter, a
return type, a struct field, a list `(int, int)[]`, a map value, a generic
argument `Cell<(int, int)>`, and after `is` and `as`. Reading an element past the
last one is a compile error, and so is a name after the dot: a tuple has no named
fields and no methods. Give a value that needs either a struct.

Two tuples are equal when they are of the same type and every element is equal;
tuples are not ordered. See [operators](../reference/operators.md#equality).
`print` and `string` write a tuple the way it is built, `(1,"a")`.

An element is read, never assigned: `t.0 = x` is a compile error. Build a new
tuple instead, `t = (x, t.1);`. A list or a map inside a tuple is still the
list or the map itself, and changing it through the tuple changes it everywhere
it is held.

`let (lo, hi) = pair;` takes a tuple apart into one variable per element; see
[Variables](variables.md#taking-a-value-apart). A tuple pattern works wherever
a pattern does; see [Control flow](control-flow.md#patterns).

## Structs

A struct groups named fields into one type. Declare it at the top level, with a
type for every field.

```rust
struct Point {
    x: int,
    y: int,
}

fn main() {
    let p = Point { x: 3, y: 4 };
    print(p.x, p.y);
}
```

Build a value with `Name { field: value, ... }`, giving every field. Read and
write a field with a dot. A struct may have no fields, `struct Marker {}`,
built as `Marker {}`; such a struct marks something by its type alone.

```rust
struct Point {
    x: int,
    y: int,
}

fn main() {
    let p = Point { x: 0, y: 0 };
    p.x = 10;
    print(p.x + p.y);
}
```

A field written alone takes the variable of the same name, so
`Point { x, y }` is `Point { x: x, y: y }`. The two forms mix in one literal:

```rust
struct Point {
    x: int,
    y: int,
}

impl Point {
    fn new(x: int, y: int) -> Point => Point { x, y };
}

fn main() {
    let y = 7;
    let p = Point { x: 1, y };
    print(p.y, Point::new(2, 3).x);
}
```

A field can hold any type, including a list, a map, or a union.

```rust
struct Item {
    name: string,
    tags: string[],
    counts: {string: int},
    id: int|string,
}

fn main() {
    let it = Item { name: "widget", tags: ["new"], counts: {"sold": 2}, id: "w-1" };
    print(it.name, it.tags, it.counts, it.id);
}
```

A field declared `any` takes a value of any type, and reading it gives an `any`
back; name the type again with `as`, or test it with `is`.

```rust
struct Slot {
    v: any,
}

fn main() {
    let s = Slot { v: 5 };
    print(s.v as int + 1);
}
```

### Building from another value

End a literal with `..base` to take every field it does not write from `base`,
another value of the same struct. The literal is a new value; `base` is left as
it was.

```rust
struct Style {
    color: string,
    size: int,
    bold: bool,
}

fn main() {
    let body = Style { color: "black", size: 12, bold: false };
    let heading = Style { size: 18, bold: true, ..body };
    print(heading.color, heading.size, body.size);
}
```

The base comes last and is any expression of the literal's type; a base of
another type is a compile error, and so is a written field the struct does not
declare. A field taken from the base holds the same value the base holds, so a
list or a map in it is shared between the two, as it is when one variable is
assigned to another.

### Default values

A field may declare the value it starts with, after its type:

```rust
struct Options {
    cwd: string = ".",
    retries: int = 3,
    verbose: bool,
    env: {string: string},
}
```

`Options::default()` builds a value from those declarations, each converted
to its field's type the way any value written into the field is, so
`speed: float = 5` starts at `5.0`. A field that
declares none starts empty: `0`, `0.0`, `false`, `""`, `[]`, `{}`, `null` for an
`any`, and the default of its own type for a
struct field. An enum or a function has no empty value, so a field of one needs
a declared value before its struct has a default; asking for the default of such
a struct is a compile error that names the field.

End a literal with a bare `..` to take every field it does not write from that
default. It gives a value that states only what differs:

```rust
struct Options {
    cwd: string = ".",
    retries: int = 3,
    verbose: bool,
}

fn run(name: string, opts: Options) {
    print(name, opts.cwd, opts.retries, opts.verbose);
}

fn main() {
    run("build", Options { verbose: true, .. });
    run("test", Options { .. });
    run("lint", Options::default());
}
```

`Options { .. }` and `Options::default()` are the same value.

A declared value is an expression, evaluated each time a default is built, in
the file that declares the struct and with none of the caller's variables in
scope. Each default therefore gets lists and maps of its own.

To build the default in code instead, declare a `default` function in the
struct's `impl` block. It takes no parameters and returns the struct, and it
replaces the default the fields give everywhere one is built:
`Window::default()`, a literal ending in `..`, and a field whose type is the
struct.

```rust
struct Window {
    width: int = 800,
    height: int = 600,
    area: int,
}

impl Window {
    fn default() -> Window {
        let w = Window { .. };
        w.area = w.width * w.height;
        return w;
    }
}

fn main() {
    print(Window::default().area);
}
```

Inside that function the struct's default is still the one its fields give, so
`Window { .. }` and `Window::default()` there start from the declared values
instead of calling the function again. A `default` that takes parameters
or returns another type is a compile error.

To give a struct behaviour, write an `impl` block; see [Methods](methods.md).
To let one struct hold a field of whatever type you name at the point of use,
give it a type parameter; see [Generics](generics.md).
