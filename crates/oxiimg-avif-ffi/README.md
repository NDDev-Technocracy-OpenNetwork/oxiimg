# oxiimg-avif-ffi

Safe, isolated FFI wrapper around `libavif-sys` and `libaom-sys` for [`oxiimg`](https://github.com/NDDev-Technocracy-OpenNetwork/oxiimg), built by [NDDev](https://nddev.ai).

This crate isolates all `unsafe` calls needed for `libavif` and `libaom` still-image encoding and decoding behind RAII guards, bounds checks, and unit tests.

## Windows MSVC note

Upstream `libaom-sys 0.18.1` compiles with `/MT` (`LIBCMT`) on Windows MSVC and `libavif-sys 0.18.0` defaults to `/MDd` (`MSVCRTD`) in debug profiles, while Rust links `/MD` (`MSVCRT`). Every native allocation is freed strictly by its owning library (`avifImageDestroy`, `avifEncoderDestroy`, `avifDecoderDestroy`, `avifRWDataFree`), so no allocation crosses CRT heaps, but MSVC emits `LNK4098` under `-D warnings` or `CARGO_BUILD_WARNINGS=deny`. Downstream Windows MSVC builds that deny warnings can add:

```toml
[target.'cfg(target_env = "msvc")']
rustflags = [
  "-C", "link-arg=/NODEFAULTLIB:LIBCMT",
  "-C", "link-arg=/NODEFAULTLIB:MSVCRTD",
]
```

## License

Licensed under the Apache License, Version 2.0.
