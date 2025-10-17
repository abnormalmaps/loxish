use chunk::Chunk;
use chunk_writer::ChunkWriteError;
use interpreter::VM;

use crate::parser::{ExprArena, ExprNodeRef, StmtArena, StmtNodeRef};
use crate::tokenizer::TokenArena;

pub use interpreter::RuntimeError;

mod chunk;
mod chunk_writer;
mod compiler;
mod datatypes;
mod disassembler;
mod hashtable;
mod interpreter;
mod loaded_chunk;
mod native_functions;

pub struct Environment {
    vm: VM,
}

impl Environment {
    pub fn new(chunk: Chunk) -> Self {
        Self { vm: VM::new(chunk) }
    }

    pub fn new_chunk(&mut self, chunk: Chunk) {
        self.vm.new_chunk(chunk);
    }

    pub fn interpret(&mut self) -> Result<(), RuntimeError> {
        self.vm.interpret()
    }
}

pub fn compile(
    src: &[u8],
    tokens: &TokenArena,
    exprs: &ExprArena,
    stmts: &StmtArena,
    root_stmts: &[StmtNodeRef],
) -> Result<Chunk, CompilerError> {
    compiler::compile(src, tokens, exprs, stmts, root_stmts)
}

pub fn compile_expr(
    src: &[u8],
    tokens: &TokenArena,
    exprs: &ExprArena,
    root_expr: ExprNodeRef,
) -> Result<Chunk, CompilerError> {
    compiler::compile_expr(src, tokens, exprs, root_expr)
}

#[allow(unused)]
#[derive(Debug)]
pub enum CompilerError {
    TempErr(&'static str),
    ChunkWriteError(ChunkWriteError),
}
