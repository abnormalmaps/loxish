use super::chunk::{Opcode, decode_jump_target};

pub fn disassemble_instruction<Output, FRL>(
    f: &mut Output,
    ops: &[u8],
    ip_u32: u32,
    line: Option<u32>,
    format_const: &mut FRL,
) -> Result<u32, std::io::Error>
where
    Output: std::io::Write,
    FRL: Fn(&mut Output, usize) -> Result<(), std::io::Error>,
{
    let ip: usize = ip_u32.try_into().unwrap();
    let read_const_short = |f, ip| {
        let offset = read_u8(ops, ip + 1);
        format_const(f, offset.into())
    };
    let read_const_long = |f, ip| {
        let offset = read_u32(ops, ip + 1);
        format_const(f, offset.try_into().unwrap())
    };
    let op = ops[ip];
    write!(f, "{ip:06x}")?;
    if let Some(line) = line {
        write!(f, " {line:>6}  ")?;
    } else {
        write!(f, "      |  ")?;
    }
    let Ok(op) = op.try_into() else {
        panic!("Read bad opcode {op}")
    };
    match op {
        Opcode::Return => writeln!(f, "OP_RETURN")?,
        Opcode::Const => {
            write!(f, "OP_CONST               ")?;
            read_const_short(f, ip)?;
            writeln!(f)?;
        }
        Opcode::Add => writeln!(f, "OP_ADD")?,
        Opcode::Sub => writeln!(f, "OP_SUB")?,
        Opcode::Mul => writeln!(f, "OP_MUL")?,
        Opcode::Div => writeln!(f, "OP_DIV")?,
        Opcode::Neg => writeln!(f, "OP_NEG")?,
        Opcode::Nil => writeln!(f, "OP_NIL")?,
        Opcode::False => writeln!(f, "OP_FALSE")?,
        Opcode::True => writeln!(f, "OP_TRUE")?,
        Opcode::Swap => writeln!(f, "OP_SWAP")?,
        Opcode::Pop => writeln!(f, "OP_POP")?,
        Opcode::Not => writeln!(f, "OP_NOT")?,
        Opcode::Eq => writeln!(f, "OP_EQ")?,
        Opcode::Greater => writeln!(f, "OP_GREATER")?,
        Opcode::GreaterEq => writeln!(f, "OP_GREATEREQ")?,
        Opcode::Print => writeln!(f, "OP_PRINT")?,
        Opcode::ConstLong => {
            write!(f, "OP_CONST_LONG          ")?;
            read_const_long(f, ip)?;
            writeln!(f)?;
        }
        Opcode::DefineGlobal => {
            write!(f, "OP_DEFINE_GLOBAL       ")?;
            read_const_short(f, ip)?;
            writeln!(f)?;
        }
        Opcode::DefineGlobalLong => {
            write!(f, "OP_DEFINE_GLOBAL_LONG  ")?;
            read_const_long(f, ip)?;
            writeln!(f)?;
        }
        Opcode::GetGlobal => {
            write!(f, "OP_GET_GLOBAL          ")?;
            read_const_short(f, ip)?;
            writeln!(f)?;
        }
        Opcode::GetGlobalLong => {
            write!(f, "OP_GET_GLOBAL_LONG     ")?;
            read_const_long(f, ip)?;
            writeln!(f)?;
        }
        Opcode::SetGlobal => {
            write!(f, "OP_SET_GLOBAL          ")?;
            read_const_short(f, ip)?;
            writeln!(f)?;
        }
        Opcode::SetGlobalLong => {
            write!(f, "OP_SET_GLOBAL_LONG     ")?;
            read_const_long(f, ip)?;
            writeln!(f)?;
        }
        Opcode::GetLocal => writeln!(f, "OP_GET_LOCAL           {:x}", read_u8(ops, ip + 1))?,
        Opcode::GetLocalLong => {
            writeln!(f, "OP_GET_LOCAL_LONG        {:x}", read_u32(ops, ip + 1))?
        }
        Opcode::SetLocal => writeln!(f, "OP_SET_LOCAL             {:x}", read_u8(ops, ip + 1))?,
        Opcode::SetLocalLong => writeln!(f, "OP_SET_OCAL_LONG        {:x}", read_u32(ops, ip + 1))?,
        Opcode::Jump => {
            let (Some(byte0), Some(byte1), Some(byte2)) =
                (ops.get(ip + 1), ops.get(ip + 2), ops.get(ip + 3))
            else {
                panic!("Reached EOF while reading jump offset!");
            };

            let target = match decode_jump_target(ip_u32 + 4, *byte0, *byte1, *byte2) {
                Ok(target) => target,
                Err(offset) => panic!("Read bad jump offset {offset:x}!"),
            };
            writeln!(f, "OP_JUMP                0x{target:06x}")?;
        }
        Opcode::JumpIfFalse => {
            let (Some(byte0), Some(byte1), Some(byte2)) =
                (ops.get(ip + 1), ops.get(ip + 2), ops.get(ip + 3))
            else {
                panic!("Reached EOF while reading jump offset!");
            };

            let target = match decode_jump_target(ip_u32 + 4, *byte0, *byte1, *byte2) {
                Ok(target) => target,
                Err(offset) => panic!("Read bad jump offset {offset:x}!"),
            };
            writeln!(f, "OP_JUMP_IF_FALSE       0x{target:06x}")?;
        }
        Opcode::Nop => writeln!(f, "OP_NOP")?,
        Opcode::Call => writeln!(f, "OP_CALL")?,
        Opcode::GetUpvalue => writeln!(f, "OP_GET_UPVALUE         {:x}", read_u8(ops, ip + 1))?,
        Opcode::GetUpvalueLong => {
            writeln!(f, "OP_GET_UPVALUE_LONG    {:x}", read_u32(ops, ip + 1))?
        }
        Opcode::SetUpvalue => writeln!(f, "OP_SET_UPVALUE       {:x}", read_u8(ops, ip + 1))?,
        Opcode::SetUpvalueLong => writeln!(f, "OP_SET_UPVALUE_LONG  {:x}", read_u32(ops, ip + 1))?,
        Opcode::Closure => {
            write!(f, "OP_CLOSURE           | ")?;
            read_const_short(f, ip)?;
            writeln!(f)?;
            return read_closure_upvalues(f, ops, ip + 2).map(|ilen| ilen + 2);
        }
        Opcode::ClosureLong => {
            write!(f, "OP_CLOSURE_LONG      | ")?;
            read_const_long(f, ip)?;
            writeln!(f)?;
            return read_closure_upvalues(f, ops, ip + 4).map(|ilen| ilen + 4);
        }
        Opcode::GetProperty => {
            write!(f, "OP_GET_PROPERTY        ")?;
            read_const_short(f, ip)?;
            writeln!(f)?;
        }
        Opcode::GetPropertyLong => {
            write!(f, "OP_GET_PROPERTY_LONG   ")?;
            read_const_long(f, ip)?;
            writeln!(f)?;
        }
        Opcode::SetProperty => {
            write!(f, "OP_SET_PROPERTY        ")?;
            read_const_short(f, ip)?;
            writeln!(f)?;
        }
        Opcode::SetPropertyLong => {
            write!(f, "OP_SET_PROPERTY_LONG   ")?;
            read_const_long(f, ip)?;
            writeln!(f)?;
        }
        Opcode::ConstInt => {
            let num = ops.get(ip + 1).unwrap();
            writeln!(f, "OP_INT                 {num}")?;
        }
        Opcode::ConstIntLong => {
            let (Some(byte0), Some(byte1), Some(byte2)) =
                (ops.get(ip + 1), ops.get(ip + 2), ops.get(ip + 3))
            else {
                panic!("Reached EOF while reading long const int!");
            };
            let num = u32::from_le_bytes([*byte0, *byte1, *byte2, 0]);
            writeln!(f, "OP_INT_LONG            {num}")?;
        }
        Opcode::AddMethod => {
            writeln!(f, "OP_ADD_METHOD")?;
        }
        Opcode::CloseUpvalues => {
            let num = ops.get(ip + 1).unwrap();
            writeln!(f, "OP_CLOSE_UPVALUES      {num}")?;
        }
        Opcode::CloseUpvaluesLong => {
            let (Some(byte0), Some(byte1), Some(byte2)) =
                (ops.get(ip + 1), ops.get(ip + 2), ops.get(ip + 3))
            else {
                panic!("Reached EOF while reading long const int!");
            };
            let num = u32::from_le_bytes([*byte0, *byte1, *byte2, 0]);
            writeln!(f, "OP_CLOSE_UPVALUES_LONG {num}")?;
        }
        Opcode::Inherit => writeln!(f, "OP_INHEIRIT")?,
        Opcode::GetMethod => {
            write!(f, "OP_GET_METHOD          ")?;
            read_const_short(f, ip)?;
            writeln!(f)?;
        }
        Opcode::GetMethodLong => {
            write!(f, "OP_GET_METHOD_LONG     ")?;
            read_const_long(f, ip)?;
            writeln!(f)?;
        }
        Opcode::EndofList => unreachable!(),
        Opcode::UpvalueListLocalShort => unreachable!(),
        Opcode::UpvalueListLocalLong => unreachable!(),
        Opcode::UpvalueListUpvalueShort => unreachable!(),
        Opcode::UpvalueListUpvalueLong => unreachable!(),
        Opcode::ArrayObj => {
            let size = ops.get(ip + 1).unwrap();
            writeln!(f, "OP_ARRAY               {size}")?;
        }
        Opcode::ArrayObjLong => {
            let (Some(byte0), Some(byte1), Some(byte2)) =
                (ops.get(ip + 1), ops.get(ip + 2), ops.get(ip + 3))
            else {
                panic!("Reached EOF while reading long const int!");
            };
            let size = u32::from_le_bytes([*byte0, *byte1, *byte2, 0]);
            writeln!(f, "OP_ARRAY_LONG          {size}")?;
        }
        Opcode::ArrayGet => {
            writeln!(f, "OP_ARRAY_GET")?;
        }
        Opcode::ArraySet => {
            writeln!(f, "OP_ARRAY_SET")?;
        }
        Opcode::EndOfOpcodes => todo!(),
    }
    Ok(op.len())
}
fn read_u8(ops: &[u8], ip: usize) -> u8 {
    let Some(offset): Option<&u8> = ops.get(ip) else {
        panic!("Reached EOF while reading short upvalue offset!");
    };
    *offset
}
fn read_u32(ops: &[u8], ip: usize) -> u32 {
    let mut offset = 0;
    for i in 0..3 {
        let Some(offset_part) = ops.get(ip + i) else {
            panic!("Reached EOF while reading long upvalue offset!");
        };

        offset = (offset << 8) + u32::from(*offset_part);
    }
    offset
}

fn read_closure_upvalues<Output: std::io::Write>(
    f: &mut Output,
    ops: &[u8],
    ip: usize,
) -> Result<u32, std::io::Error> {
    let mut next_ip = ip;
    loop {
        let op = ops[next_ip];
        let Ok(op): Result<Opcode, _> = op.try_into() else {
            panic!("Read bad opcode {op}")
        };
        match op {
            Opcode::EndofList => {
                next_ip += 1;
                break;
            }
            Opcode::UpvalueListLocalShort => {
                writeln!(
                    f,
                    "                                    | Local {:x}",
                    read_u8(ops, next_ip + 1)
                )?;
                next_ip += 2;
            }
            Opcode::UpvalueListLocalLong => {
                writeln!(
                    f,
                    "                                    | Local {:x}",
                    read_u32(ops, next_ip + 1)
                )?;
                next_ip += 4;
            }
            Opcode::UpvalueListUpvalueShort => {
                writeln!(
                    f,
                    "                                    | Upvalue {:x}",
                    read_u8(ops, next_ip + 1)
                )?;
                next_ip += 2;
            }
            Opcode::UpvalueListUpvalueLong => {
                writeln!(
                    f,
                    "                                    | Upvalue {:x}",
                    read_u32(ops, next_ip + 1)
                )?;
                next_ip += 4;
            }
            _ => panic!("Read bad opcode inside upvalue list!"),
        }
    }
    Ok((next_ip - ip).try_into().unwrap())
}
