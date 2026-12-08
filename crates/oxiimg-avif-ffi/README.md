# oxiimg-avif-ffi

Safe, isolated FFI wrapper around `libavif-sys` and `libaom-sys` for [`oxiimg`](https://github.com/NDDev-Technocracy-OpenNetwork/oxiimg), built by [NDDev](https://nddev.ai).

This crate isolates all `unsafe` calls needed for `libavif` and `libaom` still-image encoding and decoding behind RAII guards, bounds checks, and unit tests.

## License

Licensed under the Apache License, Version 2.0.
