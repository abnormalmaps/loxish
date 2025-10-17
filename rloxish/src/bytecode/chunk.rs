use std::error::Error;
use std::fmt::Display;
use std::ops::Range;

use ordered_float::OrderedFloat;

use crate::parser::Lit;

use super::disassembler::disassemble_instruction;

/// A complete "translation unit" of code. Generated from [super::chunk_writer::ChunkWriter]
#[derive(Default, Debug)]
pub struct Chunk {
    pub(crate) ops: Box<[u8]>,
    pub(crate) constants: Box<[ConstValue]>,

    // Out of line string table, interned at load time.
    pub(crate) strtab: Box<[String]>,
    // Out of line objects.
    pub(crate) objtab: Box<[ConstObject]>,

    // Span of the global code that is executed upon load.
    pub(crate) root_span: Range<u32>,

    // Debug info.
    // TODO: Make this refer to more than line numbers (optionally).
    pub(crate) line_info: Box<[(u32, u32)]>,
}

#[allow(unused)]
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum ConstValue {
    // Refers to an offset in the local strtab
    Str(u32),
    Num(OrderedFloat<f64>),
    // Refers to an offset in the local objtab
    Object(u32),
    Bool(bool),
    Nil,
}

#[derive(Debug)]
pub enum ConstObject {
    Function {
        arity: u32,
        // Refers to an offset in the local strtab
        name: u32,
        // Code range of the compiled function
        span: Range<u32>,
        // Number of variables it captures from the outer scope
        captures: u32,
    },
    Class {
        // Refers to an offset in the local strtab
        name: u32,
        // List of methods as (preceding!) offsets to the objtab (the name is stored in the
        // function itself)
        // Note that this can only be used for functions, not closures, since we don't know the
        // captures until the class is instatiated.
        methods: Vec<u32>,
    },
}

#[derive(Debug)]
pub enum ConstUpvalueRef {
    // Refers to the variable local to the function creating the closure
    Local(u32),
    // Refers to an upvalue in the function creating the closure
    Upvalue(u32),
}

#[derive(Debug)]
pub enum InputOpcode {
    Return,
    Const(Lit),
    ConstObj(u32),
    Closure((u32, Vec<ConstUpvalueRef>)),
    DefineGlobal(String),
    GetGlobal(String),
    SetGlobal(String),
    // TODO: make u32
    GetLocal(usize),
    SetLocal(usize),
    GetUpvalue(usize),
    SetUpvalue(usize),
    GetProperty(String),
    SetProperty(String),
    Add,
    Sub,
    Mul,
    Div,
    Neg,
    Swap,
    Pop,
    Not,
    Eq,
    Greater,
    GreaterEq,
    Print,
    Jump,
    JumpIfFalse,
    Call(u32),
    AddMethod,
    Inherit,
    CloseUpvalues(usize),
    GetMethod(String),
    #[allow(unused)]
    Nop,
    // Array Extension
    Array(usize),
    ArrayGet,
    ArraySet,
}

/// The opcode value that seen from the output/backing store.
/// Multibyte integers are always stored as little-endian.
#[repr(u8)]
#[derive(Debug)]
pub enum Opcode {
    Const = 0,
    Add = 1,
    Sub = 2,
    Mul = 3,
    Div = 4,
    Neg = 5,
    Nil = 6,
    False = 7,
    True = 8,
    Swap = 9,
    Pop = 10,
    Not = 11,
    Eq = 12,
    Greater = 13,
    GreaterEq = 14,
    Print = 15,
    ConstLong = 16,
    DefineGlobal = 17,
    DefineGlobalLong = 18,
    GetGlobal = 19,
    GetGlobalLong = 20,
    SetGlobal = 21,
    SetGlobalLong = 22,
    GetLocal = 23,
    GetLocalLong = 24,
    SetLocal = 25,
    SetLocalLong = 26,
    Jump = 27,
    JumpIfFalse = 28,
    Nop = 29,
    /// Args should be pushed as args l-r, followed by the function
    /// i.e a call `foo(bar, baz) is pushed as bar, baz, foo, where foo is the top of the stack
    Call = 30,
    GetUpvalue = 31,
    GetUpvalueLong = 32,
    SetUpvalue = 33,
    SetUpvalueLong = 34,
    // Variable length encoding, encoded as:
    // Opcode, closure object index, upvalues, endoflist
    // Upvalues are encoded a a (type, index) pair, where the types are other "opcodes".
    Closure = 35,
    ClosureLong = 36,
    // 0: end of list (no more upvalues to capture)
    EndofList = 37,
    // 1: LocalShort (2 bytes), where the index is a local in the current scope
    UpvalueListLocalShort = 38,
    // 2: LocalLong (4 bytes)
    UpvalueListLocalLong = 39,
    // 3: UpvalueShort (2 bytes), where the index is an upvalue in the current scope
    UpvalueListUpvalueShort = 40,
    // 4: UpvalueLong (4 bytes)
    UpvalueListUpvalueLong = 41,
    GetProperty = 42,
    GetPropertyLong = 43,
    SetProperty = 44,
    SetPropertyLong = 45,
    ConstInt = 46,
    ConstIntLong = 47,
    // Add a method (at the top of the stack) to a given class (below the method). This is used for
    // closures where the capture set is not known at runtime.
    AddMethod = 48,
    // Have a given class (highest in stack) inherit from another class (second highest on stack).
    Inherit = 49,
    CloseUpvalues = 50,
    CloseUpvaluesLong = 51,
    GetMethod = 52,
    GetMethodLong = 53,
    Return = 54,
    // Pseudo opcode that signals the end of the current list of opcodes
    // EndOfOpcodes = 55,

    // Array extension
    ArrayObj = 55,
    ArrayObjLong = 56,
    ArrayGet = 57,
    ArraySet = 59,
    EndOfOpcodes = 61,
}

impl Opcode {
    pub fn len(&self) -> u32 {
        match self {
            Opcode::Return => 1,
            Opcode::Const => 2,
            Opcode::Add => 1,
            Opcode::Sub => 1,
            Opcode::Mul => 1,
            Opcode::Div => 1,
            Opcode::Neg => 1,
            Opcode::Nil => 1,
            Opcode::False => 1,
            Opcode::True => 1,
            Opcode::Swap => 1,
            Opcode::Pop => 1,
            Opcode::Not => 1,
            Opcode::Eq => 1,
            Opcode::Greater => 1,
            Opcode::GreaterEq => 1,
            Opcode::ConstLong => 4,
            Opcode::Print => 1,
            Opcode::DefineGlobal => 2,
            Opcode::DefineGlobalLong => 4,
            Opcode::GetGlobal => 2,
            Opcode::GetGlobalLong => 4,
            Opcode::SetGlobal => 2,
            Opcode::SetGlobalLong => 4,
            Opcode::GetLocal => 2,
            Opcode::GetLocalLong => 4,
            Opcode::SetLocal => 2,
            Opcode::SetLocalLong => 4,
            Opcode::Jump => 4,
            Opcode::JumpIfFalse => 4,
            Opcode::Nop => 1,
            Opcode::Call => 2,
            Opcode::GetUpvalue => 2,
            Opcode::GetUpvalueLong => 4,
            Opcode::SetUpvalue => 2,
            Opcode::SetUpvalueLong => 4,
            Opcode::GetProperty => 2,
            Opcode::GetPropertyLong => 4,
            Opcode::SetProperty => 2,
            Opcode::SetPropertyLong => 4,
            Opcode::ConstInt => 2,
            Opcode::ConstIntLong => 4,
            Opcode::AddMethod => 1,
            Opcode::Inherit => 1,
            Opcode::CloseUpvalues => 2,
            Opcode::CloseUpvaluesLong => 4,
            Opcode::GetMethod => 2,
            Opcode::GetMethodLong => 4,
            Opcode::Closure => unreachable!(),
            Opcode::ClosureLong => unreachable!(),
            Opcode::EndofList => unreachable!(),
            Opcode::UpvalueListLocalShort => unreachable!(),
            Opcode::UpvalueListLocalLong => unreachable!(),
            Opcode::UpvalueListUpvalueShort => unreachable!(),
            Opcode::UpvalueListUpvalueLong => unreachable!(),
            Opcode::EndOfOpcodes => unreachable!(),
            // Array extension
            Opcode::ArrayGet => 2,
            Opcode::ArraySet => 2,
            Opcode::ArrayObj => 2,
            Opcode::ArrayObjLong => 4,
        }
    }
}

impl TryFrom<u8> for Opcode {
    type Error = OpcodeDecodeErr;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        if value >= Opcode::EndOfOpcodes as u8 {
            Err(OpcodeDecodeErr { op: value })
        } else {
            Ok(unsafe { std::mem::transmute::<u8, Self>(value) })
        }
    }
}

#[derive(Debug)]
pub struct OpcodeDecodeErr {
    op: u8,
}

impl Display for OpcodeDecodeErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Opcode {} is an invalid opcode!", self.op)?;
        Ok(())
    }
}
impl Error for OpcodeDecodeErr {}

impl Chunk {
    #[allow(unused)]
    pub fn disassemble<F: std::io::Write>(&self, f: &mut F) {
        let mut ip: u32 = 0;
        let mut last_line = None;
        while let Some(op) = self.ops.get(usize::try_from(ip).unwrap()) {
            let curr_line = self.get_line_num(ip);
            let line = match last_line {
                Some(n) if n != curr_line => Some(curr_line),
                None => Some(curr_line),
                _ => None,
            };
            last_line = Some(curr_line);
            let instr_len = self.disassemble_instruction(f, ip, line).unwrap();
            ip += instr_len;
        }
        writeln!(f, "Strings: {:?}", self.strtab);
        writeln!(f, "Objects: {:?}", self.objtab);
    }

    pub fn disassemble_instruction<Output: std::io::Write>(
        &self,
        f: &mut Output,
        ip: u32,
        line: Option<u32>,
    ) -> Result<u32, std::io::Error> {
        disassemble_instruction(f, &self.ops, ip, line, &mut |f, offset| {
            let Some(value) = self.constants.get(offset) else {
                panic!("Offset {offset} is out of bounds while reading OP_CONST!")
            };
            write!(f, "{value:?}")
        })
    }

    pub fn get_line_num(&self, ip: u32) -> u32 {
        let idx = match self
            .line_info
            .binary_search_by_key(&ip, |(key_ip, _)| *key_ip)
        {
            Ok(n) => n,
            Err(n) => n.checked_sub(1).unwrap(),
        };
        self.line_info[idx].1
    }
}

pub fn decode_jump_target(ip: u32, byte0: u8, byte1: u8, byte2: u8) -> Result<u32, i32> {
    let mut target = i32::from_le_bytes([byte0, byte1, 0, 0]);
    let last_byte = byte2 as i32;
    target |= last_byte << 16;
    if (last_byte & 0x80) == 0x80 {
        target |= 0xFF000000u32 as i32
    }
    let Some(next_ip) = ip.checked_add_signed(target) else {
        return Err(target);
    };
    Ok(next_ip)
}
