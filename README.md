loxish
=========
loxish is an extended implementation of the Lox programming language from the book *Crafting Interpreters*, written in Rust. 

Currently Implemented/:
---------
- Language Features
    - [x] All base Lox features in *Crafting Interpreters* 
    - [x] Lists
    - [ ] Exceptions
    - [ ] Module System (multi file support)
    - [ ] Gradual typing
    - [ ] Dylib based FFI
    - [ ] More fleshed out I/O stdlib
- Language Utilities
    - [x] Tree-sitter parser
    - [ ] Formatter
    - [ ] Language Server
    - [ ] More useful error messages (it can always be nicer, of course!)
- Backends
    - [ ] JIT compilation
        - [ ] Non optimizing single(ish) pass JIT (similar to crankshaft)
    - [ ] LLVM-based static compilation
