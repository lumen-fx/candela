# `http::download` takes `resume` before `on_event`

`http::download` gained a `resume` argument, a `bool` that defaults to
`false`, between `max_bytes` and `on_event`. A call that writes `on_event` as a
trailing closure after the call, or names its options, is unchanged. A call that passes all
six arguments by position now hands its function to `resume`, and no longer
compiles.

This affects you if a program writes every argument of `http::download` by
position.

Before:

```rust
http::download(url, "pack.zip", "", 0, 0, report);
```

After:

```rust
http::download(url, "pack.zip", "", 0, 0, false, report);
```
