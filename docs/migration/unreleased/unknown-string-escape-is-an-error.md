# An unknown escape in a string literal is a compile error

A backslash in a string literal followed by a character that starts no escape
used to stay in the string as written, so `"\d"` was the two characters `\`
and `d`. It is now a compile error, `unknown_escape`, reported at the escape.
The escapes a string knows are `\n`, `\t`, `\r`, `\0`, `\\` and `\"`, plus the
new `\x41` (an ASCII character by hex code) and `\u{1F600}` (any Unicode
character by hex code).

This affects you if a program writes a backslash that is meant as text, most
often in a regular expression or a Windows path. It also affects a program
that already wrote `\x` or `\u` and relied on getting the backslash back:
those now decode.

Before:

```rust
let digits = regex::compile("\d+")?;
let path = "C:\Users\me\notes.txt";
```

After:

```rust
let digits = regex::compile("\\d+")?;
let path = "C:\\Users\\me\\notes.txt";
```

The second line before the change was wrong already: `\n` in it was a newline.
