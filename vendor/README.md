# Vendored crates

`xattr` 0.2.3 is a transitive dependency of GPUI 0.2.2 (through
`zed-async-tar`). It refers to `libc::ENOATTR`, which current `libc` releases
no longer define on Linux, so the unmodified crate does not compile next to
up-to-date database drivers. The copy here differs from upstream by one
constant (`ENOATTR` = `ENODATA` on Linux, which is what it always was) and is
wired in through `[patch.crates-io]` in the workspace `Cargo.toml`. It can be
dropped once GPUI moves to a newer `xattr`.
