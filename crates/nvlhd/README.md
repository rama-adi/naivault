# nvlhd

One file holding objects with named byte streams, tags, collections and an
embedded SQLite index, encrypted as a whole in 4 KiB AES-256-GCM pages. It
runs in user space, with no driver or mount, on macOS, Linux and Windows,
and bundles SQLite.

```toml
[dependencies]
nvlhd = { path = "path/to/naivault/crates/nvlhd" }
```

The documentation, including the task guide, is in rustdoc:

```text
cargo doc -p nvlhd --no-deps --open
```

Start at the crate root and `nvlhd::guide`. Contributors can add
`--document-private-items` for the internals and the on-disk format.
