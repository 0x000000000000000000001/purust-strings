# purescript-strings

[![Latest release](http://img.shields.io/github/release/purescript/purescript-strings.svg)](https://github.com/purescript/purescript-strings/releases)
[![Build status](https://github.com/purescript/purescript-strings/workflows/CI/badge.svg?branch=master)](https://github.com/purescript/purescript-strings/actions?query=workflow%3ACI+branch%3Amaster)
[![Pursuit](https://pursuit.purescript.org/packages/purescript-strings/badge)](https://pursuit.purescript.org/packages/purescript-strings)

String and char utility functions, regular expressions.

## Installation

```
spago install strings
```

## Documentation

Module documentation is [published on Pursuit](http://pursuit.purescript.org/packages/purescript-strings).

## Rust tests

Run the PureScript and Rust FFI test suite with `purust` and Cargo:

```sh
./bin/test
```

Pass `-c` (`./bin/test -c`) to clear this package's `.spago` and `.cache` first,
or set `PURUST_BIN=/path/to/purust` to select another compiler binary. Every run
compiles the native test binary and checks its exit status, empty stderr, and
the output of all eight test modules (with a 60-second timeout).

The unchanged suite contains 481 assertion calls across `Data.String`,
`CodePoints`, `CodeUnits`, `Unsafe`, `Regex`, `CaseInsensitive`, `NonEmpty`
and `NonEmpty.CodeUnits`. It covers Unicode code points and UTF-16 positions,
searches and boundaries, string transformations, regex captures and callbacks,
and the nonempty string operations. The JavaScript test command remains
available as `npm run test:js`, including its `codePointAt` fallback check.

The Rust regex implementation uses `fancy-regex`; passing this suite does not
imply complete ECMAScript regex compatibility. In Unicode (`u`) mode, isolated
UTF-16 surrogates are rejected explicitly instead of being replaced silently.
