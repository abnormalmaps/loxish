use ahash::HashMap;
use std::ops::Range;

use crate::bytecode::chunk::ConstUpvalueRef;
use crate::parser::Lit;

use super::chunk::{Chunk, ConstObject, ConstValue, InputOpcode, Opcode};
use super::disassembler::disassemble_instruction;

#[derive(Default)]
pub struct ChunkWriter {
    final_ops: Vec<u8>,
    current_ops: Vec<u8>,
    function_stack: Vec<UncommitedFunction>,
    constants: Vec<ConstValue>,

    // Out of line string table, interned at load time.
    strtab: Vec<String>,
    // Out of line objects.
    objtab: Vec<ConstObject>,

    // Debug info.
    // TODO: Make this refer to more than line numbers (optionally).
    final_line_info: Vec<(u32, u32)>,
    current_line_info: Vec<(u32, u32)>,

    // Map of values to indices (for deduplication, not serialized)
    value_map: HashMap<ConstValue, usize>,
    strs_map: HashMap<String, u32>,
}

#[derive(Default)]
struct UncommitedFunction {
    ops: Vec<u8>,
    line_info: Vec<(u32, u32)>,
}

impl ChunkWriter {
    #[inline]
    fn write_instr_short(&mut self, opcode: Opcode, index: u8) -> Result<(), ChunkWriteError> {
        self.current_ops.push(opcode as u8);
        self.current_ops.push(index);
        Ok(())
    }

    fn write_instr_long(&mut self, opcode: Opcode, index: u32) -> Result<(), ChunkWriteError> {
        let idx_bytes = &index.to_le_bytes()[..3];
        self.current_ops.push(opcode as u8);
        for byte in idx_bytes {
            self.current_ops.push(*byte);
        }
        Ok(())
    }

    fn write_instr_with_constant(
        &mut self,
        constant: ConstValue,
        short: Opcode,
        long: Opcode,
    ) -> Result<(), ChunkWriteError> {
        let index: usize = if let Some(index) = self.value_map.get(&constant) {
            *index
        } else {
            let index = self.constants.len();
            if index >= (1 << 24) {
                return Err(ChunkWriteError::TempError(
                    "Too many constants inside chunk",
                ));
            }
            self.constants.push(constant.clone());
            self.value_map.insert(constant, index);
            index
        };

        if index > u8::MAX.into() {
            let idx: u32 = (index).try_into().unwrap();
            self.write_instr_long(long, idx)?;
        } else {
            let idx = (index).try_into().unwrap();
            self.write_instr_short(short, idx)?;
        }
        Ok(())
    }

    /// Writes an instruction with an integer value afterwards. Errors if the value is >= 1 << 24,
    /// although the callee should provide the actual error.
    fn write_instr_with_value(
        &mut self,
        value: u32,
        short: Opcode,
        long: Opcode,
    ) -> Result<(), ()> {
        if value >= (1 << 24) {
            return Err(());
        } else if value > u8::MAX.into() {
            let value_bytes = &value.to_le_bytes()[..3];
            self.current_ops.push(long as u8);
            for byte in value_bytes {
                self.current_ops.push(*byte);
            }
        } else {
            let value = value.try_into().unwrap();
            self.current_ops.push(short as u8);
            self.current_ops.push(value);
        }
        Ok(())
    }

    fn write_instr_with_usize_value(
        &mut self,
        value: usize,
        short: Opcode,
        long: Opcode,
    ) -> Result<(), ()> {
        let value = value.try_into().map_err(|_| ())?;
        self.write_instr_with_value(value, short, long)
    }

    pub fn write_str(&mut self, string: String) -> Result<u32, ChunkWriteError> {
        match self.strs_map.get(&string) {
            Some(idx) => Ok(*idx),
            None => {
                let str_idx: u32 = self.strtab.len().try_into().map_err(|_| {
                    ChunkWriteError::TempError("Chunk cannot have more than 2^32 strings!")
                })?;
                self.strtab.push(string.clone());
                self.strs_map.insert(string, str_idx);
                Ok(str_idx)
            }
        }
    }

    pub fn write_object(&mut self, object: ConstObject) -> Result<u32, ChunkWriteError> {
        let idx = self
            .objtab
            .len()
            .try_into()
            .map_err(|_| ChunkWriteError::TempError("Too many objects inside chunk"))?;
        self.objtab.push(object);
        Ok(idx)
    }

    pub fn get_object_mut(&mut self, idx: u32) -> Result<&mut ConstObject, ChunkWriteError> {
        match self.objtab.get_mut(usize::try_from(idx).unwrap()) {
            Some(obj) => Ok(obj),
            None => Err(ChunkWriteError::TempError("bad index for get_object_mut")),
        }
    }

    /// Writes an op into the current function. Returns the local address of the instruction
    /// written.
    ///
    /// Note that pushing a jump instruction does not set it's address: you need to call patch_jump
    /// with the returned index to patch the jump to a specific location
    pub fn write_op(&mut self, op: InputOpcode, line_number: u32) -> Result<u32, ChunkWriteError> {
        let ip = self
            .current_ops
            .len()
            .try_into()
            .map_err(|_| ChunkWriteError::TempError("Chunk cannot grow past 2^32 ops!"))?;
        match op {
            InputOpcode::Return => self.current_ops.push(Opcode::Return as u8),
            InputOpcode::Const(value) => match value {
                Lit::Num(n) => {
                    let n_int = n as i64;
                    // Check to see if the integer literal operator can be used instead.
                    if (0..(1 << 24)).contains(&n_int) && n == n_int as f64 {
                        if n_int > u8::MAX.into() {
                            let n_bytes = &n_int.to_le_bytes()[..3];
                            self.current_ops.push(Opcode::ConstIntLong as u8);
                            for byte in n_bytes {
                                self.current_ops.push(*byte);
                            }
                        } else {
                            let n_byte = n_int.to_le_bytes()[0];
                            self.current_ops.push(Opcode::ConstInt as u8);
                            self.current_ops.push(n_byte);
                        }
                    } else {
                        self.write_instr_with_constant(
                            ConstValue::Num(n.into()),
                            Opcode::Const,
                            Opcode::ConstLong,
                        )?;
                    }
                }
                Lit::Bool(b) => {
                    if b {
                        self.current_ops.push(Opcode::True as u8);
                    } else {
                        self.current_ops.push(Opcode::False as u8);
                    }
                }
                Lit::Nil => self.current_ops.push(Opcode::Nil as u8),
                Lit::String(s) => {
                    let str_idx = self.write_str(s)?;
                    self.write_instr_with_constant(
                        ConstValue::Str(str_idx),
                        Opcode::Const,
                        Opcode::ConstLong,
                    )?;
                }
            },
            InputOpcode::Add => self.current_ops.push(Opcode::Add as u8),
            InputOpcode::Sub => self.current_ops.push(Opcode::Sub as u8),
            InputOpcode::Mul => self.current_ops.push(Opcode::Mul as u8),
            InputOpcode::Div => self.current_ops.push(Opcode::Div as u8),
            InputOpcode::Neg => self.current_ops.push(Opcode::Neg as u8),
            InputOpcode::Swap => self.current_ops.push(Opcode::Swap as u8),
            InputOpcode::Pop => self.current_ops.push(Opcode::Pop as u8),
            InputOpcode::Not => self.current_ops.push(Opcode::Not as u8),
            InputOpcode::Eq => self.current_ops.push(Opcode::Eq as u8),
            InputOpcode::Greater => self.current_ops.push(Opcode::Greater as u8),
            InputOpcode::GreaterEq => self.current_ops.push(Opcode::GreaterEq as u8),
            InputOpcode::Print => self.current_ops.push(Opcode::Print as u8),
            InputOpcode::DefineGlobal(s) => {
                let str_idx = self.write_str(s)?;
                self.write_instr_with_constant(
                    ConstValue::Str(str_idx),
                    Opcode::DefineGlobal,
                    Opcode::DefineGlobalLong,
                )?;
            }
            InputOpcode::GetGlobal(s) => {
                let str_idx = self.write_str(s)?;
                self.write_instr_with_constant(
                    ConstValue::Str(str_idx),
                    Opcode::GetGlobal,
                    Opcode::GetGlobalLong,
                )?;
            }
            InputOpcode::SetGlobal(s) => {
                let str_idx = self.write_str(s)?;
                self.write_instr_with_constant(
                    ConstValue::Str(str_idx),
                    Opcode::SetGlobal,
                    Opcode::SetGlobalLong,
                )?;
            }
            InputOpcode::GetLocal(slot) => self
                .write_instr_with_usize_value(slot, Opcode::GetLocal, Opcode::GetLocalLong)
                .map_err(|_| ChunkWriteError::TempError("slot is too large for getlocal"))?,
            InputOpcode::SetLocal(slot) => self
                .write_instr_with_usize_value(slot, Opcode::SetLocal, Opcode::SetLocalLong)
                .map_err(|_| ChunkWriteError::TempError("slot is too large for setlocal"))?,
            InputOpcode::JumpIfFalse => {
                self.current_ops.push(Opcode::JumpIfFalse as u8);
                self.current_ops.push(0xff);
                self.current_ops.push(0xff);
                self.current_ops.push(0xff);
            }
            InputOpcode::Jump => {
                self.current_ops.push(Opcode::Jump as u8);
                self.current_ops.push(0xff);
                self.current_ops.push(0xff);
                self.current_ops.push(0xff);
            }
            InputOpcode::Nop => self.current_ops.push(Opcode::Nop as u8),
            InputOpcode::ConstObj(const_object) => {
                self.write_instr_with_constant(
                    ConstValue::Object(const_object),
                    Opcode::Const,
                    Opcode::ConstLong,
                )?;
            }
            InputOpcode::Call(arity) => {
                self.current_ops.push(Opcode::Call as u8);
                // TODO: fix this, add long version
                self.current_ops.push(arity.try_into().unwrap());
            }
            InputOpcode::GetUpvalue(slot) => self
                .write_instr_with_usize_value(slot, Opcode::GetUpvalue, Opcode::GetUpvalueLong)
                .map_err(|_| ChunkWriteError::TempError("upvalue slot is too large"))?,

            InputOpcode::SetUpvalue(slot) => self
                .write_instr_with_usize_value(slot, Opcode::SetUpvalue, Opcode::SetUpvalueLong)
                .map_err(|_| ChunkWriteError::TempError("upvalue slot is too large"))?,
            InputOpcode::Closure((const_object, upvalues)) => {
                self.write_instr_with_constant(
                    ConstValue::Object(const_object),
                    Opcode::Closure,
                    Opcode::ClosureLong,
                )?;
                for upvalue in upvalues {
                    let (slot, is_upvalue) = match upvalue {
                        ConstUpvalueRef::Local(slot) => (slot, false),
                        ConstUpvalueRef::Upvalue(slot) => (slot, true),
                    };
                    if slot >= (1 << 24) {
                        return Err(ChunkWriteError::TempError(
                            "Cannot reference upvalue slot past 2^23!",
                        ));
                    } else if slot > u8::MAX.into() {
                        if is_upvalue {
                            self.current_ops.push(Opcode::UpvalueListUpvalueLong as u8);
                        } else {
                            self.current_ops.push(Opcode::UpvalueListLocalLong as u8);
                        }
                        let slot_bytes = &slot.to_le_bytes()[..3];
                        for byte in slot_bytes {
                            self.current_ops.push(*byte);
                        }
                    } else {
                        if is_upvalue {
                            self.current_ops.push(Opcode::UpvalueListUpvalueShort as u8);
                        } else {
                            self.current_ops.push(Opcode::UpvalueListLocalShort as u8);
                        }
                        let slot = slot.try_into().unwrap();
                        self.current_ops.push(slot);
                    }
                }
                self.current_ops.push(Opcode::EndofList as u8);
            }
            InputOpcode::GetProperty(string) => {
                let str_idx = self.write_str(string)?;
                self.write_instr_with_constant(
                    ConstValue::Str(str_idx),
                    Opcode::GetProperty,
                    Opcode::GetPropertyLong,
                )?;
            }
            InputOpcode::SetProperty(string) => {
                let str_idx = self.write_str(string)?;
                self.write_instr_with_constant(
                    ConstValue::Str(str_idx),
                    Opcode::SetProperty,
                    Opcode::SetPropertyLong,
                )?;
            }
            InputOpcode::AddMethod => {
                self.current_ops.push(Opcode::AddMethod as u8);
            }
            InputOpcode::Inherit => {
                self.current_ops.push(Opcode::Inherit as u8);
            }
            InputOpcode::CloseUpvalues(size) => {
                if size >= (1 << 24) {
                    return Err(ChunkWriteError::TempError("closeupvalue size is too large"));
                } else if size > u8::MAX.into() {
                    let size_bytes = &size.to_le_bytes()[..3];
                    self.current_ops.push(Opcode::CloseUpvaluesLong as u8);
                    for byte in size_bytes {
                        self.current_ops.push(*byte);
                    }
                } else {
                    let size = size.try_into().unwrap();
                    self.current_ops.push(Opcode::CloseUpvalues as u8);
                    self.current_ops.push(size);
                }
            }
            InputOpcode::GetMethod(string) => {
                let str_idx = self.write_str(string)?;
                self.write_instr_with_constant(
                    ConstValue::Str(str_idx),
                    Opcode::GetMethod,
                    Opcode::GetMethodLong,
                )?;
            }
            InputOpcode::Array(size) => {
                self.write_instr_with_usize_value(size, Opcode::ArrayObj, Opcode::ArrayObjLong)
                    .map_err(|_| ChunkWriteError::TempError("array size is too large"))?;
            }
            InputOpcode::ArrayGet => {
                self.current_ops.push(Opcode::ArrayGet as u8);
            }
            InputOpcode::ArraySet => {
                self.current_ops.push(Opcode::ArraySet as u8);
            }
        }
        if self.current_ops.len() > u32::MAX.try_into().unwrap() {
            return Err(ChunkWriteError::TempError(
                "Chunk cannot grow past 2^32 ops!",
            ));
        }
        match self.current_line_info.last() {
            Some((_, last_line)) if *last_line == line_number => {}
            _ => {
                self.current_line_info.push((ip, line_number));
            }
        }
        Ok(ip)
    }

    /// Patch a jump instruction to a new target. The target argument refers to the address of the
    /// target (relative to the current function head), not an offset.
    pub fn patch_jump(&mut self, jump_instr_idx: u32, target: u32) -> Result<(), ChunkWriteError> {
        // Index of where the jump is relative to (which is the byte after the instruction)
        let Some(base_instr_idx) = jump_instr_idx.checked_add(4) else {
            return Err(ChunkWriteError::TempError("patch_jump EOF"));
        };
        // Index of the actual jump instruction
        let jump_instr_idx: usize = jump_instr_idx.try_into().unwrap();
        let Some(jump_instr) = self.current_ops.get(jump_instr_idx) else {
            return Err(ChunkWriteError::TempError("patch_jump jump instr oob"));
        };
        let Ok(jump_op) = (*jump_instr).try_into() else {
            return Err(ChunkWriteError::TempError("patch_jump not instruction"));
        };
        match jump_op {
            Opcode::Jump | Opcode::JumpIfFalse => {
                if base_instr_idx.abs_diff(target) > (2 << 23) - 1 {
                    Err(ChunkWriteError::TempError("patch_jump target too long"))
                } else {
                    let target: i32 = (target.overflowing_sub(base_instr_idx)).0 as i32;
                    let target_bytes = &target.to_le_bytes();
                    for (i, byte) in target_bytes[..3].iter().enumerate() {
                        self.current_ops[jump_instr_idx + i + 1] = *byte;
                    }
                    // Patch in sign
                    self.current_ops[jump_instr_idx + 3] |= target_bytes[3] & 0x80;
                    Ok(())
                }
            }
            _ => Err(ChunkWriteError::TempError("patch_jump wrong instr")),
        }
    }

    /// Starts a new function. This:
    /// 1. Pushes the current function onto a stack.
    /// 2. Resets the current opcodes.
    /// 3. Makes a ConstObject::Function, and returns its index.
    pub fn start_new_function(&mut self) -> Result<(), ChunkWriteError> {
        let uncommited = UncommitedFunction {
            ops: std::mem::take(&mut self.current_ops),
            line_info: std::mem::take(&mut self.current_line_info),
        };
        self.function_stack.push(uncommited);
        Ok(())
    }

    /// Commits the current function. This causes it to:
    /// 1. Have its compiled code commited to the final binary
    /// 2. Have its span inside the current binary added to the function object at the index
    ///    provided.
    /// 3. Have the function highest on the stack be popped off and set as the current function
    ///    again. (If this is called from the root "function", this errors.)
    pub fn commit_current_function(&mut self, line: u32) -> Result<Range<u32>, ChunkWriteError> {
        // We need to write a return op so the function can return, but only if it does not already
        // end with a return op.
        if self
            .current_ops
            .last()
            .is_none_or(|op| *op != Opcode::Return as u8)
        {
            self.write_op(InputOpcode::Const(Lit::Nil), line)?;
            self.write_op(InputOpcode::Return, line)?;
        }

        #[cfg(feature = "disassemble-log")]
        {
            // println!("Function commit to {:06x}", self.final_ops.len());
            self.disassemble_current(&mut std::io::stdout());
            // println!("done");
        }

        if self.final_ops.len() + self.current_ops.len() > u32::MAX.try_into().unwrap() {
            return Err(ChunkWriteError::TempError(
                "Final chunk cannot be greater than 2^32 bytes!",
            ));
        }
        let Some(UncommitedFunction {
            mut ops,
            mut line_info,
        }) = self.function_stack.pop()
        else {
            return Err(ChunkWriteError::TempError(
                "Popped function stack while on root function",
            ));
        };
        std::mem::swap(&mut self.current_ops, &mut ops);
        std::mem::swap(&mut self.current_line_info, &mut line_info);
        let start = self.final_ops.len().try_into().unwrap();
        self.final_ops.extend_from_slice(&ops);
        // We also need to patch the line info indices so that they refer to the actual instruction
        // locations rather than the local instruction locations.
        self.final_line_info
            .extend(line_info.iter().map(|(ip, line)| (ip + start, *line)));
        let end = self.final_ops.len().try_into().unwrap();
        Ok(Range { start, end })
    }

    /// Commit the whole chunk. This errors if not called from the root "function".
    pub fn commit_chunk(mut self) -> Result<Chunk, ChunkWriteError> {
        if !self.function_stack.is_empty() {
            return Err(ChunkWriteError::TempError(
                "Chunk attempted commit without being on root!",
            ));
        }

        #[cfg(feature = "disassemble-log")]
        {
            println!("Final commit:");
            self.disassemble_current(&mut std::io::stdout());
            println!("done");
        }

        let start = self.final_ops.len().try_into().unwrap();
        self.final_ops.extend_from_slice(&self.current_ops);
        // We also need to patch the line info indices so that they refer to the actual .
        self.final_line_info.extend(
            self.current_line_info
                .iter()
                .map(|(ip, line)| (ip + start, *line)),
        );

        #[cfg(feature = "disassemble-log")]
        {
            println!("final chunk:");
            self.disassemble(&mut std::io::stdout());
            println!("done");
        }
        let end = self.final_ops.len().try_into().unwrap();
        Ok(Chunk {
            ops: self.final_ops.into(),
            constants: self.constants.into(),
            strtab: self.strtab.into(),
            objtab: self.objtab.into(),
            root_span: Range { start, end },
            line_info: self.final_line_info.into(),
        })
    }

    #[allow(unused)]
    pub fn disassemble<F: std::io::Write>(&self, f: &mut F) {
        let mut ip: u32 = 0;
        let mut last_line = None;
        while let Some(op) = self.final_ops.get(usize::try_from(ip).unwrap()) {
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
    }

    pub fn disassemble_instruction<Output: std::io::Write>(
        &self,
        f: &mut Output,
        ip: u32,
        line: Option<u32>,
    ) -> Result<u32, std::io::Error> {
        disassemble_instruction(f, &self.final_ops, ip, line, &mut |f, offset| {
            let Some(value) = self.constants.get(offset) else {
                panic!("Offset {offset} is out of bounds while reading OP_CONST!")
            };
            write!(f, "{value:?}")
        })
    }

    #[allow(unused)]
    pub fn disassemble_current<F: std::io::Write>(&self, f: &mut F) {
        let mut ip: u32 = 0;
        let mut last_line = None;
        while let Some(op) = self.current_ops.get(usize::try_from(ip).unwrap()) {
            let curr_line = self.get_line_num_current(ip);
            let line = match last_line {
                Some(n) if n != curr_line => Some(curr_line),
                None => Some(curr_line),
                _ => None,
            };
            last_line = Some(curr_line);
            let instr_len = self.disassemble_instruction_current(f, ip, line).unwrap();
            ip += instr_len;
        }
    }

    pub fn disassemble_instruction_current<Output: std::io::Write>(
        &self,
        f: &mut Output,
        ip: u32,
        line: Option<u32>,
    ) -> Result<u32, std::io::Error> {
        disassemble_instruction(f, &self.current_ops, ip, line, &mut |f, offset| {
            let Some(value) = self.constants.get(offset) else {
                panic!("Offset {offset} is out of bounds while reading OP_CONST!")
            };
            write!(f, "{value:?}")
        })
    }

    fn get_line_num(&self, ip: u32) -> u32 {
        let idx = match self
            .final_line_info
            .binary_search_by_key(&ip, |(key_ip, _)| *key_ip)
        {
            Ok(n) => n,
            Err(n) => n.checked_sub(1).unwrap(),
        };
        self.final_line_info[idx].1
    }

    fn get_line_num_current(&self, ip: u32) -> u32 {
        let idx = match self
            .current_line_info
            .binary_search_by_key(&ip, |(key_ip, _)| *key_ip)
        {
            Ok(n) => n,
            Err(n) => n.checked_sub(1).unwrap(),
        };
        self.current_line_info[idx].1
    }

    pub fn get_current_local_ip(&self) -> u32 {
        self.current_ops.len().try_into().unwrap()
    }
}

#[allow(unused)]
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

#[derive(Debug)]
#[allow(unused)]
pub enum ChunkWriteError {
    TempError(&'static str),
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn test_jump_offsets_normal() {
        let c = |op: Opcode| op as u8;
        let mut chunk = ChunkWriter::default();
        let target1 = chunk.write_op(InputOpcode::Nop, 0).unwrap();
        let jump1 = chunk.write_op(InputOpcode::Jump, 0).unwrap();
        let jump2 = chunk.write_op(InputOpcode::JumpIfFalse, 0).unwrap();
        chunk.write_op(InputOpcode::Nop, 0).unwrap();
        let target2 = chunk.write_op(InputOpcode::Nop, 0).unwrap();
        chunk.patch_jump(jump1, target1).unwrap();
        chunk.patch_jump(jump2, target2).unwrap();
        let chunk = chunk.commit_chunk().unwrap();
        let instrs = &[
            c(Opcode::Nop),
            c(Opcode::Jump),
            0xFB,
            0xFF,
            0xFF,
            c(Opcode::JumpIfFalse),
            0x01,
            0x00,
            0x00,
            c(Opcode::Nop),
            c(Opcode::Nop),
        ];
        assert!(instrs == &*chunk.ops, "{:?} != {:?}", instrs, chunk.ops);
    }

    #[test]
    fn test_decode_jump_target() {
        assert!(decode_jump_target(0x00000009, 0x09, 0x12, 0x34) == Ok(0x00341212));
        assert!(decode_jump_target(0x00123456, 0xDE, 0xC0, 0xFE) == Ok(0x0010F534));
        assert!(decode_jump_target(0x00123456, 0x00, 0x00, 0x00) == Ok(0x00123456));
    }
}
