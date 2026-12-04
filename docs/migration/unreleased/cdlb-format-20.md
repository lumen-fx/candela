# Rebuild your .cdlb artifacts: the artifact format is now version 20

The `.cdlb` format moved from version 19 to version 20 for the instruction
`fs::set_mode` compiles to.

The new `candela-vm`, and `load_program` in an embedding host, refuse a
version 19 artifact:

```text
candela-vm: unsupported .cdlb format version 19 (this runtime understands version 20)
```

Rebuild each artifact from its source with the new toolchain:

```sh
candela build game.cdl
```
