# moq Blood package

[Blood](https://github.com/anomalyco/blood) bindings for [rs/moq-ffi](https://github.com/moq-dev/moq/tree/main/rs/moq-ffi): the sources [`rs/uniffi-bindgen/src/blood`](https://github.com/moq-dev/moq/tree/main/rs/uniffi-bindgen/src/blood) renders, plus the runtime they share and a few configuration helpers. Nothing here re-implements a method; a shape problem is fixed in moq-ffi, where every binding benefits. User docs: [doc/lib/blood](https://doc.moq.dev/lib/blood/).

## Layout

- `gen/` holds the rendered bindings: one file each for `moq`, `moq.media`, `moq.json`, `moq.audio`, and `moq.video`, the foreign calls behind `moq.Native`, and the value codecs. It is not committed. `checksum_tests.blood` checks each function against the library's UniFFI checksum.
- `internal.blood` is the runtime the rendered code calls: UniFFI's buffers, its call status, and waiting on its futures. `shim.c` holds what Blood can't write, such as handing Rust a callback.
- `config.blood` adds `server_defaults`, `default_origins`, `with_origins`, and `IMPLEMENTATION`. `shutdown.blood` adds `shutdown`.
- `package.blood` links the library in `lib/`, which `just blood check` stages and which isn't committed either. A release's copy of the manifest lists an archive URL and SHA-256 per target instead, for Blood to fetch.
- The repository's `workspace.blood` joins this package with the doc samples (`blood/samples`) and the interop client, and pins the Blood version. `nix/blood.nix` pins the same one for the dev shell.

## Checking

`just blood check` builds moq-ffi, renders the bindings, compiles and lints the workspace with the samples in `doc/lib/blood`, and runs the tests. `just blood fix` applies Blood's lint fixes once the bindings exist. `just blood package` writes a release, and `just blood check --archive FILE` tests it as a package that depends on it. Releases are described in [`.github/ffi.md`](https://github.com/moq-dev/moq/blob/main/.github/ffi.md).

Outside Nix, install the Blood version `workspace.blood` names, and Clang 16 or newer for it to link with.

Only Linux x86_64 is tested. Linux arm64, macOS arm64, and Windows x64 have link settings and release archives, but nothing runs them.

## Shape

- Names drop moq-ffi's `Moq` prefix, and each layer is a namespace: `MoqJsonSnapshotProducer` is `moq.json.SnapshotProducer`.
- An object is a linear handle. `release` lets go of one, `share` makes another, and a call borrows its receiver and any object argument. `from_raw` and `to_raw` are for the rendered code.
- A record or enum is a plain value. One that holds an object must be consumed like the object: it moves into the call that takes it, or its own `release` lets go of everything inside.
- An object whose only constructors are named constants, such as `moq.video.Codec`, is a plain `Copy` value.
- An async call blocks its task. It fails with `moq.Error.Cancelled` when the scope around it is cancelled, which cancels the Rust call and leaves the handle usable.
- A call that can fail fails with `moq.Error`. A Rust panic inside one is `moq.Error.Internal`, and inside a call that can't fail it stops the program with its message.
