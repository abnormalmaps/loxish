use std::collections::BTreeMap;
use std::error::Error;
use std::ops::{Bound, Range};

use ghostcollector::{Collect, Collector, GCArena, GCPtr, GCRef, Mutation, Rootable};
use hashbrown::hash_table::Entry;

use crate::bytecode::chunk::decode_jump_target;
use crate::bytecode::datatypes::{Object, Value};

use super::chunk::{Chunk, Opcode};
use super::datatypes::StringRef;
use super::hashtable::{StringHashSet, StringHashTable};
use super::loaded_chunk::LoadedChunk;
use super::native_functions::BUILTINS;

// TODO:? Maybe this should be changed?
#[derive(Clone)]
pub enum Upvalue<'gc> {
    Stack(usize),
    Heap(GCPtr<'gc, Value<'gc>>),
}

unsafe impl<'gc> Collect<'gc> for Upvalue<'gc> {
    const NEEDS_TRACE: bool = true;

    fn trace(&self, cc: &Collector<'gc>) {
        match self {
            Upvalue::Stack(_) => {}
            Upvalue::Heap(gcptr) => gcptr.trace(cc),
        }
    }
}

struct CallFrame<'gc> {
    chunk: GCPtr<'gc, LoadedChunk<'gc>>,
    upvalues: GCRef<'gc, Box<[GCPtr<'gc, Upvalue<'gc>>]>>,
    sp: usize,
    fp: usize,
    ip: u32,
}

unsafe impl<'gc> Collect<'gc> for CallFrame<'gc> {
    const NEEDS_TRACE: bool = true;

    fn trace(&self, cc: &Collector<'gc>) {
        let Self {
            chunk,
            upvalues,
            sp: _,
            fp: _,
            ip: _,
        } = self;
        chunk.trace(cc);
        upvalues.trace(cc);
    }
}

struct VMInnerRootable {}
impl Rootable for VMInnerRootable {
    type Root<'gc> = VMInner<'gc>;
}

pub struct VM {
    gc: GCArena<VMInnerRootable>,
}

impl VM {
    pub fn new(chunk: Chunk) -> Self {
        let gc = GCArena::new(|mc| VMInner::new(mc, chunk));
        Self { gc }
    }
    pub fn new_chunk(&mut self, chunk: Chunk) {
        self.gc.mutate(|mc, inner| inner.new_chunk(mc, chunk))
    }
    pub fn interpret(&mut self) -> Result<(), RuntimeError> {
        #[inline]
        fn two_op<'cg, F>(
            vm: &mut VMInner<'cg>,
            mc: &mut Mutation<'cg>,
            f: F,
        ) -> Result<(), RuntimeError>
        where
            F: for<'gc> FnOnce(
                &mut VMInner<'gc>,
                &mut Mutation<'gc>,
                Value<'gc>,
                Value<'gc>,
            ) -> Result<Value<'gc>, RuntimeError>,
        {
            let right = vm.pop_value()?;
            let left = *vm.peek_value()?;
            let value = f(vm, mc, left, right)?;
            *vm.peek_value_mut()? = value;

            /*
            let right = vm.pop_value()?;
            let left = vm.pop_value()?;
            let value = f(vm, mc, left, right)?;
            vm.push_value(value);
            */
            Ok(())
        }

        #[inline(always)]
        fn two_num_op<'cg, F>(
            vm: &mut VMInner<'cg>,
            mc: &mut Mutation<'cg>,
            f: F,
        ) -> Result<(), RuntimeError>
        where
            F: for<'gc> FnOnce(
                &mut VMInner<'gc>,
                &mut Mutation<'gc>,
                f64,
                f64,
            ) -> Result<Value<'gc>, RuntimeError>,
        {
            two_op(vm, mc, |vm: &mut VMInner<'_>, mc, l, r| {
                let (Value::Num(l), Value::Num(r)) = (l, r) else {
                    return Err(RuntimeError::NonNumArg { ip: vm.ip });
                };
                f(vm, mc, l, r)
            })
        }

        #[inline]
        fn read_const_short<'gc>(
            vm: &mut VMInner<'gc>,
            mc: &mut Mutation<'gc>,
        ) -> Result<Value<'gc>, RuntimeError> {
            let index = vm.read_byte(mc)?;
            let Some(value) = vm.curr_chunk.get(mc).read_const_value(index as usize) else {
                return Err(RuntimeError::ConstOutOfBounds {
                    ip: vm.ip,
                    index: index as usize,
                });
            };
            Ok(value)
            // unsafe { Ok(vm.curr_chunk.get(mc).read_const_value_unchecked(index as usize))}
        }

        #[inline]
        fn read_const_long<'gc>(
            vm: &mut VMInner<'gc>,
            mc: &mut Mutation<'gc>,
        ) -> Result<Value<'gc>, RuntimeError> {
            let index =
                u32::from_le_bytes([vm.read_byte(mc)?, vm.read_byte(mc)?, vm.read_byte(mc)?, 0]);
            let Some(value) = vm.curr_chunk.get_mut(mc).read_const_value(index as usize) else {
                return Err(RuntimeError::ConstOutOfBounds {
                    ip: vm.ip,
                    index: index as usize,
                });
            };
            Ok(value)
        }

        #[inline]
        /// Returns the jump target
        fn decode_jump<'gc>(
            vm: &mut VMInner<'gc>,
            mc: &mut Mutation<'gc>,
        ) -> Result<u32, RuntimeError> {
            let (byte0, byte1, byte2) = (vm.read_byte(mc)?, vm.read_byte(mc)?, vm.read_byte(mc)?);
            let next_ip = decode_jump_target(vm.ip, byte0, byte1, byte2).map_err(|offset| {
                RuntimeError::BadJumpOffset {
                    curr_ip: vm.ip,
                    jump: offset,
                }
            })?;
            if vm.curr_chunk.get(mc).ops.len() <= next_ip.try_into().unwrap() {
                return Err(RuntimeError::BadJumpOffset {
                    curr_ip: vm.ip,
                    jump: next_ip.overflowing_sub(vm.ip).0 as i32,
                });
            }
            Ok(next_ip)
        }

        let mut _last_line: Option<u32> = None;
        loop {
            if self.gc.mutate(|mc, vm| {
                #[cfg(feature = "disassemble-log")]
                vm.disassemble_current_instr(mc, &mut _last_line);

                let next_byte = vm.read_byte(mc)?;
                let Ok(op) = next_byte.try_into() else {
                    return Err(RuntimeError::DecodeErr { ip: vm.ip });
                };
                match op {
                    Opcode::Return => match vm.call_stack.pop() {
                        Some(CallFrame {
                            chunk,
                            upvalues,
                            sp,
                            fp,
                            ip,
                        }) => {
                            let rval = vm.pop_value()?;
                            vm.curr_chunk = chunk;
                            vm.frame_upvalues = upvalues;
                            vm.ip = ip;
                            vm.fp = fp;
                            vm.close_upvalues(mc, sp)?;
                            vm.value_stack.truncate(sp);
                            vm.push_value(rval);
                        }
                        None => return Ok(true),
                    },
                    Opcode::Const => {
                        let value = read_const_short(vm, mc)?;
                        vm.push_value(value);
                    }
                    Opcode::ConstLong => {
                        let value = read_const_long(vm, mc)?;
                        vm.push_value(value);
                    }
                    Opcode::Add => two_op(vm, mc, |vm: &mut VMInner<'_>, mc, l, r| match (l, r) {
                        (Value::Num(l), Value::Num(r)) => Ok(Value::Num(l + r)),
                        (Value::String(l), Value::String(r)) => {
                            Ok(Value::String(vm.get_string(mc, l.to_string() + r.as_str())))
                        }
                        (Value::Object(l), Value::Object(r)) => match (l.get(mc), r.get(mc)) {
                            (Object::Array { values: l }, Object::Array { values: r }) => {
                                let mut combined = l.clone();
                                combined.extend_from_slice(r);
                                let obj = GCPtr::new(mc, Object::Array { values: combined });
                                Ok(Value::Object(obj))
                            }
                            _ => Err(RuntimeError::NonAddArg { ip: vm.ip }),
                        },
                        _ => Err(RuntimeError::NonAddArg { ip: vm.ip }),
                    })?,
                    Opcode::Sub => two_num_op(vm, mc, |_, _, l, r| Ok(Value::Num(l - r)))?,
                    Opcode::Mul => two_num_op(vm, mc, |_, _, l, r| Ok(Value::Num(l * r)))?,
                    Opcode::Div => two_num_op(vm, mc, |vm, _, l, r| {
                        if r == 0.0 {
                            Err(RuntimeError::DivByZero { ip: vm.ip })
                        } else {
                            Ok(Value::Num(l + r))
                        }
                    })?,
                    Opcode::Neg => {
                        let l = vm.pop_value()?;
                        let Value::Num(l) = l else {
                            return Err(RuntimeError::NonNumArg { ip: vm.ip });
                        };
                        vm.push_value(Value::Num(-l));
                    }
                    Opcode::Nil => vm.push_value(Value::Nil),
                    Opcode::False => vm.push_value(Value::Bool(false)),
                    Opcode::True => vm.push_value(Value::Bool(true)),
                    Opcode::Swap => {
                        let len = vm.value_stack.len();
                        vm.value_stack.swap(len - 2, len - 1);
                    }
                    Opcode::Pop => {
                        vm.pop_value()?;
                    }
                    Opcode::Not => {
                        let top = vm.pop_value()?.is_truthy();
                        vm.push_value(Value::Bool(!top));
                    }
                    Opcode::Eq => two_op(vm, mc, |_, _, l, r| Ok(Value::Bool(l == r)))?,
                    Opcode::Greater => two_num_op(vm, mc, |_, _, l, r| Ok(Value::Bool(l > r)))?,
                    Opcode::GreaterEq => two_num_op(vm, mc, |_, _, l, r| Ok(Value::Bool(l >= r)))?,
                    Opcode::Print => {
                        vm.pop_value()?.format(&mut std::io::stdout(), mc).unwrap();
                        println!();
                    }
                    Opcode::DefineGlobal => {
                        let value = read_const_short(vm, mc)?;
                        let Value::String(name) = value else {
                            return Err(RuntimeError::NonStringGlobalName { ip: vm.ip });
                        };
                        let value = vm.pop_value()?;
                        vm.globals.insert(name, value);
                    }
                    Opcode::DefineGlobalLong => {
                        let value = read_const_long(vm, mc)?;
                        let Value::String(name) = value else {
                            return Err(RuntimeError::NonStringGlobalName { ip: vm.ip });
                        };
                        let value = vm.pop_value()?;
                        vm.globals.insert(name, value);
                    }
                    Opcode::GetGlobal => {
                        let value = read_const_short(vm, mc)?;
                        let Value::String(name) = value else {
                            return Err(RuntimeError::NonStringGlobalName { ip: vm.ip });
                        };
                        let Some(value) = vm.globals.get(name) else {
                            return Err(RuntimeError::CouldNotFindGlobal {
                                ip: vm.ip,
                                name: name.as_ref().to_string(),
                            });
                        };
                        vm.push_value(*value);
                    }
                    Opcode::GetGlobalLong => {
                        let value = read_const_long(vm, mc)?;
                        let Value::String(name) = value else {
                            return Err(RuntimeError::NonStringGlobalName { ip: vm.ip });
                        };
                        let Some(value) = vm.globals.get(name) else {
                            return Err(RuntimeError::CouldNotFindGlobal {
                                ip: vm.ip,
                                name: name.as_ref().to_string(),
                            });
                        };
                        vm.push_value(*value);
                    }
                    Opcode::SetGlobal => {
                        let top = *vm.peek_value()?;
                        let value = read_const_short(vm, mc)?;
                        let Value::String(name) = value else {
                            return Err(RuntimeError::NonStringGlobalName { ip: vm.ip });
                        };
                        let Some(value) = vm.globals.get_mut(name) else {
                            return Err(RuntimeError::CouldNotFindGlobal {
                                ip: vm.ip,
                                name: name.as_ref().to_string(),
                            });
                        };
                        *value = top;
                    }
                    Opcode::SetGlobalLong => {
                        let top = *vm.peek_value()?;
                        let value = read_const_long(vm, mc)?;
                        let Value::String(name) = value else {
                            // TODO: flatten name lifetime so it can be returned, or capture error
                            // inside mutate
                            return Err(RuntimeError::NonStringGlobalName { ip: vm.ip });
                        };
                        let Some(value) = vm.globals.get_mut(name) else {
                            return Err(RuntimeError::CouldNotFindGlobal {
                                ip: vm.ip,
                                name: name.as_ref().to_string(),
                            });
                        };
                        *value = top;
                    }
                    Opcode::GetLocal => {
                        let index = vm.read_byte(mc)?;
                        let value = *vm.get_local_mut(index as u32)?;
                        vm.push_value(value);
                    }
                    Opcode::GetLocalLong => {
                        let index = u32::from_le_bytes([
                            vm.read_byte(mc)?,
                            vm.read_byte(mc)?,
                            vm.read_byte(mc)?,
                            0,
                        ]);
                        let value = *vm.get_local_mut(index)?;
                        vm.push_value(value);
                    }
                    Opcode::SetLocal => {
                        let top = *vm.peek_value()?;
                        let index = vm.read_byte(mc)?;
                        let value = vm.get_local_mut(index as u32)?;
                        *value = top;
                    }
                    Opcode::SetLocalLong => {
                        let top = *vm.peek_value()?;
                        let index = u32::from_le_bytes([
                            vm.read_byte(mc)?,
                            vm.read_byte(mc)?,
                            vm.read_byte(mc)?,
                            0,
                        ]);
                        let value = vm.get_local_mut(index)?;
                        *value = top;
                    }
                    Opcode::Jump => {
                        let target = decode_jump(vm, mc)?;
                        vm.ip = target;
                    }
                    Opcode::JumpIfFalse => {
                        let should_jump = vm.peek_value()?;
                        if !should_jump.is_truthy() {
                            let target = decode_jump(vm, mc)?;
                            vm.ip = target;
                        } else {
                            vm.read_byte(mc)?;
                            vm.read_byte(mc)?;
                            vm.read_byte(mc)?;
                        }
                    }
                    Opcode::Nop => {}
                    Opcode::Call => {
                        let call_arity = vm.read_byte(mc)?;
                        let fun = vm.pop_value()?;
                        let Value::Object(gcptr) = fun else {
                            return Err(RuntimeError::NonCallableCall { ip: vm.ip });
                        };
                        let obj = gcptr.get(mc);
                        match obj {
                            Object::Function {
                                arity,
                                chunk,
                                span,
                                captures,
                                ..
                            } => {
                                assert!(*captures == 0);
                                if call_arity as u32 != *arity {
                                    return Err(RuntimeError::BadArity {
                                        ip: vm.ip,
                                        call_arity: call_arity as u32,
                                        arity: *arity,
                                    });
                                }
                                vm.make_call(*chunk, *arity, span.clone(), vm.no_upvalues_ptr)?;
                            }
                            Object::NativeFunction { fun, .. } => {
                                let mut values = Vec::new();
                                for _ in 0..call_arity {
                                    values.push(vm.pop_value()?);
                                }
                                values.reverse();
                                let val = fun(mc, vm, values)?;
                                vm.push_value(val);
                            }
                            Object::Closure { fun, upvalues } => {
                                let Object::Function {
                                    arity,
                                    chunk,
                                    span,
                                    captures,
                                    ..
                                } = fun.get(mc)
                                else {
                                    unreachable!()
                                };

                                if call_arity as u32 != *arity {
                                    return Err(RuntimeError::BadArity {
                                        ip: vm.ip,
                                        call_arity: call_arity as u32,
                                        arity: *arity,
                                    });
                                }
                                assert!(upvalues.len() == (*captures).try_into().unwrap());
                                vm.make_call(*chunk, *arity, span.clone(), *upvalues)?;
                            }
                            Object::Class { methods, .. } => {
                                // TODO: add init function
                                if let Some(init_method) = methods.get(vm.init_str) {
                                    // Call initializer:
                                    let init_method = *init_method;
                                    let instance = GCPtr::new(
                                        mc,
                                        Object::Instance {
                                            class: gcptr,
                                            ivars: StringHashTable::new(),
                                        },
                                    );

                                    vm.push_value(Value::Object(instance));
                                    let (fun_ptr, upvalues) = match init_method.get(mc) {
                                        Object::Function { .. } => {
                                            (init_method, vm.no_upvalues_ptr)
                                        }
                                        Object::Closure { fun, upvalues } => (*fun, *upvalues),
                                        _ => unreachable!(),
                                    };
                                    let Object::Function {
                                        arity,
                                        chunk,
                                        span,
                                        captures,
                                        ..
                                    } = fun_ptr.get(mc)
                                    else {
                                        unreachable!()
                                    };
                                    if call_arity as u32 != *arity {
                                        return Err(RuntimeError::BadArity {
                                            ip: vm.ip,
                                            call_arity: call_arity as u32,
                                            arity: *arity,
                                        });
                                    }
                                    assert!(upvalues.len() == (*captures).try_into().unwrap());
                                    // Add extra arg for implicit this
                                    vm.make_call(*chunk, *arity + 1, span.clone(), upvalues)?;
                                    // Call will return instance pointer
                                } else {
                                    let instance = GCPtr::new(
                                        mc,
                                        Object::Instance {
                                            class: gcptr,
                                            ivars: StringHashTable::new(),
                                        },
                                    );
                                    vm.value_stack.push(Value::Object(instance));
                                };
                            }
                            Object::Method { this, fun } => {
                                vm.push_value(Value::Object(*this));
                                let (fun_ptr, upvalues) = match fun.get(mc) {
                                    Object::Function { .. } => (*fun, vm.no_upvalues_ptr),
                                    Object::Closure { fun, upvalues } => (*fun, *upvalues),
                                    _ => unreachable!(),
                                };
                                let Object::Function {
                                    arity,
                                    chunk,
                                    span,
                                    captures,
                                    ..
                                } = fun_ptr.get(mc)
                                else {
                                    unreachable!()
                                };
                                if call_arity as u32 != *arity {
                                    return Err(RuntimeError::BadArity {
                                        ip: vm.ip,
                                        call_arity: call_arity as u32,
                                        arity: *arity,
                                    });
                                }
                                assert!(upvalues.len() == (*captures).try_into().unwrap());
                                // Add extra arg for implicit this
                                vm.make_call(*chunk, *arity + 1, span.clone(), upvalues)?;
                            }
                            _ => {
                                return Err(RuntimeError::NonCallableCall { ip: vm.ip });
                            }
                        }
                    }
                    Opcode::GetUpvalue => {
                        let index: usize = vm.read_byte(mc)?.into();
                        let Some(upvalue) = vm.frame_upvalues.get(index) else {
                            return Err(RuntimeError::UpvalueOutOfBounds { ip: vm.ip });
                        };
                        match upvalue.get(mc) {
                            Upvalue::Stack(index) => {
                                let Some(value) = vm.value_stack.get(*index) else {
                                    // Make error? maybe
                                    todo!()
                                };
                                vm.push_value(*value);
                            }
                            Upvalue::Heap(value_ptr) => {
                                let value = *value_ptr.get(mc);
                                vm.value_stack.push(value);
                            }
                        }
                    }
                    Opcode::GetUpvalueLong => {
                        let index: usize = u32::from_le_bytes([
                            vm.read_byte(mc)?,
                            vm.read_byte(mc)?,
                            vm.read_byte(mc)?,
                            0,
                        ])
                        .try_into()
                        .unwrap();
                        let Some(upvalue) = vm.frame_upvalues.get(index) else {
                            return Err(RuntimeError::UpvalueOutOfBounds { ip: vm.ip });
                        };
                        match upvalue.get(mc) {
                            Upvalue::Stack(index) => {
                                let Some(value) = vm.value_stack.get(*index) else {
                                    // Make error? maybe
                                    todo!()
                                };
                                vm.push_value(*value);
                            }
                            Upvalue::Heap(value_ptr) => {
                                let value = *value_ptr.get(mc);
                                vm.value_stack.push(value);
                            }
                        }
                    }
                    Opcode::SetUpvalue => {
                        let set_value = *vm.peek_value()?;
                        let index: usize = vm.read_byte(mc)?.into();
                        let Some(upvalue) = vm.frame_upvalues.get(index) else {
                            return Err(RuntimeError::UpvalueOutOfBounds { ip: vm.ip });
                        };
                        match upvalue.get(mc) {
                            Upvalue::Stack(index) => {
                                let Some(value) = vm.value_stack.get_mut(*index) else {
                                    // Make error? maybe
                                    todo!()
                                };
                                *value = set_value;
                            }
                            Upvalue::Heap(value_ptr) => {
                                let value = value_ptr.get_mut(mc);
                                *value = set_value;
                            }
                        }
                    }
                    Opcode::SetUpvalueLong => {
                        let set_value = *vm.peek_value()?;
                        let index: usize = u32::from_le_bytes([
                            vm.read_byte(mc)?,
                            vm.read_byte(mc)?,
                            vm.read_byte(mc)?,
                            0,
                        ])
                        .try_into()
                        .unwrap();
                        let Some(upvalue) = vm.frame_upvalues.get(index) else {
                            return Err(RuntimeError::UpvalueOutOfBounds { ip: vm.ip });
                        };
                        match upvalue.get(mc) {
                            Upvalue::Stack(index) => {
                                let Some(value) = vm.value_stack.get_mut(*index) else {
                                    // Make error? maybe
                                    todo!()
                                };
                                *value = set_value;
                            }
                            Upvalue::Heap(value_ptr) => {
                                let value = value_ptr.get_mut(mc);
                                *value = set_value;
                            }
                        }
                    }
                    Opcode::Closure => {
                        let Value::Object(fun) = read_const_short(vm, mc)? else {
                            // make error
                            todo!()
                        };
                        let Object::Function { captures, .. } = fun.get(mc) else {
                            // make error
                            todo!()
                        };
                        let captures = usize::try_from(*captures).unwrap();
                        let upvalues = vm.read_upvalues_list(mc)?;
                        if upvalues.len() != captures {
                            // make error
                            todo!()
                        }
                        let upvalues = GCRef::new(mc, upvalues.into());
                        let closure_obj = GCPtr::new(mc, Object::Closure { fun, upvalues });
                        vm.value_stack.push(Value::Object(closure_obj));
                    }
                    Opcode::ClosureLong => {
                        let Value::Object(fun) = read_const_long(vm, mc)? else {
                            // make error
                            todo!()
                        };
                        let Object::Function { captures, .. } = fun.get(mc) else {
                            // make error
                            todo!()
                        };
                        let captures = usize::try_from(*captures).unwrap();
                        let upvalues = vm.read_upvalues_list(mc)?;
                        if upvalues.len() != captures {
                            // make error
                            todo!()
                        }
                        let upvalues = GCRef::new(mc, upvalues.into());
                        let closure_obj = GCPtr::new(mc, Object::Closure { fun, upvalues });
                        vm.value_stack.push(Value::Object(closure_obj));
                    }
                    Opcode::EndofList
                    | Opcode::UpvalueListLocalShort
                    | Opcode::UpvalueListLocalLong
                    | Opcode::UpvalueListUpvalueShort
                    | Opcode::UpvalueListUpvalueLong => {
                        return Err(RuntimeError::DecodeErr { ip: vm.ip });
                    }
                    Opcode::GetProperty => {
                        let field = read_const_short(vm, mc)?;
                        let obj_val = vm.pop_value()?;
                        let val = vm.get_ivar(mc, obj_val, field)?;
                        vm.push_value(val);
                    }
                    Opcode::GetPropertyLong => {
                        let field = read_const_long(vm, mc)?;
                        let obj_val = vm.pop_value()?;
                        let val = vm.get_ivar(mc, obj_val, field)?;
                        vm.push_value(val);
                    }
                    Opcode::SetProperty => {
                        let value = vm.pop_value()?;
                        let field = read_const_short(vm, mc)?;
                        let obj = vm.pop_value()?;
                        let Value::String(field) = field else {
                            return Err(RuntimeError::NonStringGlobalName { ip: vm.ip });
                        };
                        let Value::Object(obj) = obj else {
                            // TODO: Make error
                            todo!()
                        };
                        let Object::Instance { ivars, .. } = obj.get_mut(mc) else {
                            // TODO: Make error
                            todo!()
                        };
                        match ivars.entry(field) {
                            Entry::Occupied(mut occupied_entry) => {
                                occupied_entry.get_mut().1 = value;
                            }
                            Entry::Vacant(vacant_entry) => {
                                vacant_entry.insert((field, value));
                            }
                        }
                        vm.push_value(value);
                    }
                    Opcode::SetPropertyLong => {
                        let value = vm.pop_value()?;
                        let field = read_const_long(vm, mc)?;
                        let obj = vm.pop_value()?;
                        let Value::String(field) = field else {
                            return Err(RuntimeError::NonStringGlobalName { ip: vm.ip });
                        };
                        let Value::Object(obj) = obj else {
                            // TODO: Make error
                            todo!()
                        };
                        let Object::Instance { ivars, .. } = obj.get_mut(mc) else {
                            // TODO: Make error
                            todo!()
                        };
                        match ivars.entry(field) {
                            Entry::Occupied(mut occupied_entry) => {
                                occupied_entry.get_mut().1 = value;
                            }
                            Entry::Vacant(vacant_entry) => {
                                vacant_entry.insert((field, value));
                            }
                        }
                        vm.push_value(value);
                    }
                    Opcode::ConstInt => {
                        let value = Value::Num(vm.read_byte(mc)? as f64);
                        vm.push_value(value);
                    }
                    Opcode::ConstIntLong => {
                        let num = u32::from_le_bytes([
                            vm.read_byte(mc)?,
                            vm.read_byte(mc)?,
                            vm.read_byte(mc)?,
                            0,
                        ]);
                        let value = Value::Num(num as f64);
                        vm.push_value(value);
                    }
                    Opcode::AddMethod => {
                        let func = vm.pop_value()?;
                        let Value::Object(obj) = func else {
                            // TODO: make error
                            todo!()
                        };
                        let Object::Closure { fun, .. } = obj.get(mc) else {
                            // TODO: make error
                            todo!()
                        };
                        let Object::Function { name, .. } = fun.get(mc) else {
                            // TODO: make error
                            todo!()
                        };
                        let name = *name;
                        let class = *vm.peek_value()?;

                        let Value::Object(class_obj) = class else {
                            // TODO: make error
                            todo!()
                        };
                        let Object::Class { methods, .. } = class_obj.get_mut(mc) else {
                            // TODO: make error
                            todo!()
                        };
                        methods.insert(name, obj);
                    }
                    Opcode::Inherit => {
                        let subclass_value = *vm.peek_value()?;
                        let superclass_value = *vm.peek_nth_value(1)?;
                        let Value::Object(superclass_obj) = superclass_value else {
                            // TODO: make error
                            todo!()
                        };
                        let Object::Class {
                            name: super_name, ..
                        } = superclass_obj.get(mc)
                        else {
                            // TODO: make error
                            todo!()
                        };
                        let _super_name = *super_name;

                        let Value::Object(subclass_obj) = subclass_value else {
                            // TODO: make error
                            todo!()
                        };
                        let Object::Class {
                            name: _sub_name,
                            superclass,
                            ..
                        } = subclass_obj.get_mut(mc)
                        else {
                            // TODO: make error
                            todo!()
                        };
                        *superclass = Some(superclass_obj);
                    }
                    Opcode::CloseUpvalues => {
                        let sub_value = vm.read_byte(mc)?.into();
                        let sp = match vm.value_stack.len().checked_sub(sub_value) {
                            None => {
                                return Err(RuntimeError::EmptyStack { ip: vm.ip });
                            }
                            Some(sp) if sp < vm.fp => {
                                return Err(RuntimeError::EmptyStack { ip: vm.ip });
                            }
                            Some(sp) => sp,
                        };
                        vm.close_upvalues(mc, sp)?;
                        vm.value_stack.truncate(sp);
                    }
                    Opcode::CloseUpvaluesLong => {
                        let sub_value = u32::from_le_bytes([
                            vm.read_byte(mc)?,
                            vm.read_byte(mc)?,
                            vm.read_byte(mc)?,
                            0,
                        ])
                        .try_into()
                        .unwrap();
                        let sp = match vm.value_stack.len().checked_sub(sub_value) {
                            None => {
                                return Err(RuntimeError::EmptyStack { ip: vm.ip });
                            }
                            Some(sp) if sp < vm.fp => {
                                return Err(RuntimeError::EmptyStack { ip: vm.ip });
                            }
                            Some(sp) => sp,
                        };
                        vm.close_upvalues(mc, sp)?;
                        vm.value_stack.truncate(sp);
                    }
                    Opcode::GetMethod => {
                        let class_value = vm.pop_value()?;
                        let method = read_const_short(vm, mc)?;
                        let Value::String(method_string) = method else {
                            // TODO: make error
                            todo!()
                        };

                        let Value::Object(class_obj) = class_value else {
                            // TODO: make error
                            todo!()
                        };
                        let Object::Class {
                            name: _class_name,
                            methods,
                            ..
                        } = class_obj.get(mc)
                        else {
                            // TODO: make error
                            todo!()
                        };
                        let method = *methods.get(method_string).unwrap();
                        vm.push_value(Value::Object(method));
                    }
                    Opcode::GetMethodLong => {
                        let class_value = vm.pop_value()?;
                        let method = read_const_long(vm, mc)?;
                        let Value::String(method_string) = method else {
                            // TODO: make error
                            todo!()
                        };

                        let Value::Object(class_obj) = class_value else {
                            // TODO: make error
                            todo!()
                        };
                        let Object::Class {
                            name: _class_name,
                            methods,
                            ..
                        } = class_obj.get(mc)
                        else {
                            // TODO: make error
                            todo!()
                        };
                        let method = *methods.get(method_string).unwrap();
                        vm.push_value(Value::Object(method));
                    }
                    Opcode::ArrayObj => {
                        let size = vm.read_byte(mc)?;
                        let mut values = Vec::new();
                        for _ in 0..size {
                            values.push(vm.pop_value()?);
                        }
                        let value = Value::Object(GCPtr::new(mc, Object::Array { values }));
                        vm.push_value(value);
                    }
                    Opcode::ArrayObjLong => {
                        let size: usize = u32::from_le_bytes([
                            vm.read_byte(mc)?,
                            vm.read_byte(mc)?,
                            vm.read_byte(mc)?,
                            0,
                        ])
                        .try_into()
                        .unwrap();
                        let mut values = Vec::new();
                        for _ in 0..size {
                            values.push(vm.pop_value()?);
                        }
                        let value = Value::Object(GCPtr::new(mc, Object::Array { values }));
                        vm.push_value(value);
                    }
                    Opcode::ArrayGet => {
                        let Value::Num(index) = vm.pop_value()? else {
                            return Err(RuntimeError::ArrayIndexNonInteger { ip: vm.ip });
                        };
                        // This _probably_ shouldn't run into rounding issues at indexes that
                        // matter? Hopefully???
                        if index < 0.0 || index.trunc() != index {
                            return Err(RuntimeError::ArrayIndexNonInteger { ip: vm.ip });
                        }
                        let index = index as usize;
                        let Value::Object(array_obj) = vm.pop_value()? else {
                            return Err(RuntimeError::NonArrayindex { ip: vm.ip });
                        };
                        let Object::Array { values } = array_obj.get(mc) else {
                            return Err(RuntimeError::NonArrayindex { ip: vm.ip });
                        };

                        match values.get(index) {
                            Some(value) => vm.push_value(*value),
                            None => return Err(RuntimeError::ArrayIndexOOB { ip: vm.ip }),
                        };
                    }
                    Opcode::ArraySet => {
                        let new_value = vm.pop_value()?;
                        let Value::Num(index) = vm.pop_value()? else {
                            return Err(RuntimeError::ArrayIndexNonInteger { ip: vm.ip });
                        };
                        // This _probably_ shouldn't run into rounding issues at indexes that
                        // matter? Hopefully???
                        if index < 0.0 || index.trunc() != index {
                            return Err(RuntimeError::ArrayIndexNonInteger { ip: vm.ip });
                        }
                        let index = index as usize;
                        let Value::Object(array_obj) = vm.pop_value()? else {
                            return Err(RuntimeError::NonArrayindex { ip: vm.ip });
                        };
                        let Object::Array { values } = array_obj.get_mut(mc) else {
                            return Err(RuntimeError::NonArrayindex { ip: vm.ip });
                        };

                        match values.get_mut(index) {
                            Some(value) => *value = new_value,
                            None => return Err(RuntimeError::ArrayIndexOOB { ip: vm.ip }),
                        };
                        vm.push_value(new_value);
                    }
                    Opcode::EndOfOpcodes => unreachable!(),
                }
                Ok(false)
            })? {
                return Ok(());
            };
            // self.gc.force_collect();
        }
    }
}

pub(crate) struct VMInner<'gc> {
    pub(crate) curr_chunk: GCPtr<'gc, LoadedChunk<'gc>>,
    pub(crate) ip: u32,
    value_stack: Vec<Value<'gc>>,
    call_stack: Vec<CallFrame<'gc>>,
    frame_upvalues: GCRef<'gc, Box<[GCPtr<'gc, Upvalue<'gc>>]>>,
    // TODO:!!!! The (current) lack of a bytecode verifier really hurts performance (or safety) as a
    // result of having stack upvalues.
    // Another (better?) option would be using closure conversion/lambda lifting (or both).
    open_upvalues: BTreeMap<usize, GCPtr<'gc, Upvalue<'gc>>>,
    fp: usize,
    strings: StringHashSet<'gc>,
    globals: StringHashTable<'gc, Value<'gc>>,
    // Helper pointer that represents no upvalues.
    no_upvalues_ptr: GCRef<'gc, Box<[GCPtr<'gc, Upvalue<'gc>>]>>,
    init_str: StringRef<'gc>,
}

impl<'gc> VMInner<'gc> {
    pub fn new(mc: &mut Mutation<'gc>, chunk: Chunk) -> VMInner<'gc> {
        let mut strings = StringHashSet::default();
        let curr_chunk = LoadedChunk::from_chunk(mc, chunk, &mut strings);
        let ip = curr_chunk.get(mc).root_span.start;

        // Alloc and insert native functions
        let mut globals = StringHashTable::new();
        for (name, fun) in BUILTINS {
            let obj = GCPtr::new(mc, Object::NativeFunction { fun: *fun, name });
            let name = strings.insert_str(mc, name);
            globals.insert(name, Value::Object(obj));
        }

        let upvalues: &[GCPtr<'gc, Upvalue<'gc>>] = &[];
        let upvalues = GCRef::new(mc, upvalues.into());
        let init_str = strings.insert_str(mc, "init");
        Self {
            curr_chunk,
            ip,
            value_stack: Vec::with_capacity(1 << 13),
            call_stack: Vec::new(),
            frame_upvalues: upvalues,
            open_upvalues: BTreeMap::new(),
            fp: 0,
            strings,
            globals,
            no_upvalues_ptr: upvalues,
            init_str,
        }
    }

    pub fn new_chunk(&mut self, mc: &mut Mutation<'gc>, chunk: Chunk) {
        self.curr_chunk = LoadedChunk::from_chunk(mc, chunk, &mut self.strings);
        self.ip = self.curr_chunk.get(mc).root_span.start;
    }

    #[allow(unused)]
    fn disassemble_current_instr(&self, mc: &Mutation<'gc>, last_line: &mut Option<u32>) {
        use std::io::Write;
        let curr_line = self.curr_chunk.get(mc).get_line_num(self.ip);
        let line_inp = match last_line {
            Some(line) if *line == curr_line => None,
            _ => Some(curr_line),
        };
        *last_line = Some(curr_line);
        self.curr_chunk
            .get(mc)
            .disassemble_instruction(mc, &mut std::io::stdout(), self.ip, line_inp)
            .unwrap();
        std::io::stdout().flush().unwrap();
    }

    fn read_upvalues_list(
        &mut self,
        mc: &mut Mutation<'gc>,
    ) -> Result<Vec<GCPtr<'gc, Upvalue<'gc>>>, RuntimeError> {
        use std::collections::btree_map::Entry;
        let mut upvalues = Vec::new();
        loop {
            let next_byte = self.read_byte(mc)?;
            let Ok(op) = next_byte.try_into() else {
                return Err(RuntimeError::DecodeErr { ip: self.ip });
            };
            match op {
                Opcode::EndofList => {
                    return Ok(upvalues);
                }
                Opcode::UpvalueListLocalShort => {
                    let index = self.read_byte(mc)?;
                    // The index is relative to the current frame
                    let absolute_index = self.fp + usize::from(index);
                    let upvalue = match self.open_upvalues.entry(absolute_index) {
                        Entry::Vacant(vacant_entry) => {
                            let upvalue = GCPtr::new(mc, Upvalue::Stack(absolute_index));
                            vacant_entry.insert(upvalue);
                            upvalue
                        }
                        Entry::Occupied(entry) => *entry.get(),
                    };
                    upvalues.push(upvalue);
                }
                Opcode::UpvalueListLocalLong => {
                    let index = u32::from_le_bytes([
                        self.read_byte(mc)?,
                        self.read_byte(mc)?,
                        self.read_byte(mc)?,
                        0,
                    ]);
                    // The index is relative to the current frame
                    let absolute_index = self.fp + usize::try_from(index).unwrap();
                    let upvalue = match self.open_upvalues.entry(absolute_index) {
                        Entry::Vacant(vacant_entry) => {
                            let upvalue = GCPtr::new(mc, Upvalue::Stack(absolute_index));
                            vacant_entry.insert(upvalue);
                            upvalue
                        }
                        Entry::Occupied(entry) => *entry.get(),
                    };
                    upvalues.push(upvalue);
                }
                Opcode::UpvalueListUpvalueShort => {
                    let index: usize = self.read_byte(mc)?.into();
                    // The index is relative to the current upvalues.
                    let Some(upvalue) = self.frame_upvalues.get(index) else {
                        return Err(RuntimeError::UpvalueOutOfBounds { ip: self.ip });
                    };
                    upvalues.push(*upvalue);
                }
                Opcode::UpvalueListUpvalueLong => {
                    let index: usize = u32::from_le_bytes([
                        self.read_byte(mc)?,
                        self.read_byte(mc)?,
                        self.read_byte(mc)?,
                        0,
                    ])
                    .try_into()
                    .unwrap();

                    let Some(upvalue) = self.frame_upvalues.get(index) else {
                        return Err(RuntimeError::UpvalueOutOfBounds { ip: self.ip });
                    };
                    upvalues.push(*upvalue);
                }
                _ => return Err(RuntimeError::DecodeErr { ip: self.ip }),
            }
        }
    }

    fn make_call(
        &mut self,
        chunk: GCPtr<'gc, LoadedChunk<'gc>>,
        arity: u32,
        span: Range<u32>,
        upvalues: GCRef<'gc, Box<[GCPtr<'gc, Upvalue<'gc>>]>>,
    ) -> Result<(), RuntimeError> {
        // We get args by "consuming" the part of the stack that
        // contains the args, handing it over to the callee.
        let Some(consumed_sp) = self
            .value_stack
            .len()
            .checked_sub(usize::try_from(arity).unwrap())
        else {
            return Err(RuntimeError::EmptyStack { ip: self.ip });
        };

        if consumed_sp < self.fp {
            return Err(RuntimeError::EmptyStack { ip: self.ip });
        }
        // Setup call:
        self.call_stack.push(CallFrame {
            chunk: self.curr_chunk,
            sp: consumed_sp,
            upvalues: self.frame_upvalues,
            fp: self.fp,
            ip: self.ip,
        });
        self.fp = consumed_sp;
        self.ip = span.start;
        self.curr_chunk = chunk;
        self.frame_upvalues = upvalues;
        Ok(())
    }

    fn close_upvalues(&mut self, mc: &mut Mutation<'gc>, sp: usize) -> Result<(), RuntimeError> {
        for (_, upvalue) in self
            .open_upvalues
            .range((Bound::Included(sp), Bound::Unbounded))
        {
            let Upvalue::Stack(pointer) = upvalue.get(mc) else {
                unreachable!()
            };
            let pointer = *pointer;
            let heap_value = GCPtr::new(mc, self.value_stack[pointer]);
            *upvalue.get_mut(mc) = Upvalue::Heap(heap_value);
        }
        self.open_upvalues.split_off(&sp);
        Ok(())
    }

    fn get_ivar(
        &self,
        mc: &mut Mutation<'gc>,
        obj: Value<'gc>,
        field: Value<'gc>,
    ) -> Result<Value<'gc>, RuntimeError> {
        let Value::String(field) = field else {
            return Err(RuntimeError::NonStringGlobalName { ip: self.ip });
        };
        let Value::Object(obj) = obj else {
            // TODO: Make error
            todo!()
        };
        let Object::Instance { class, ivars, .. } = obj.get(mc) else {
            // TODO: Make error
            todo!()
        };
        let Some(val) = ivars.get(field) else {
            // No ivar exists, check methods of class and all of it's superclasses
            let mut curr_class = *class;
            let fun = loop {
                let Object::Class {
                    superclass,
                    methods,
                    ..
                } = curr_class.get(mc)
                else {
                    unreachable!()
                };
                if let Some(method) = methods.get(field) {
                    break *method;
                } else if let Some(superclass) = superclass {
                    curr_class = *superclass;
                } else {
                    // TODO: Make error
                    todo!()
                };
            };
            match fun.get(mc) {
                Object::Function { .. } | Object::Closure { .. } => {
                    return Ok(Value::Object(GCPtr::new(
                        mc,
                        Object::Method { this: obj, fun },
                    )));
                }
                _ => {
                    unreachable!()
                }
            }
        };
        Ok(*val)
    }

    pub(crate) fn get_string(&mut self, mc: &mut Mutation<'gc>, string: String) -> StringRef<'gc> {
        self.strings.insert_string(mc, string.into())
    }

    #[inline]
    fn push_value(&mut self, value: Value<'gc>) {
        self.value_stack.push(value)
    }

    #[inline]
    pub(crate) fn pop_value(&mut self) -> Result<Value<'gc>, RuntimeError> {
        if self.value_stack.len() <= self.fp {
            Err(RuntimeError::EmptyStack { ip: self.ip })
        } else {
            Ok(self.value_stack.pop().unwrap())
        }
    }

    #[inline]
    fn peek_value(&mut self) -> Result<&Value<'gc>, RuntimeError> {
        if self.value_stack.len() <= self.fp {
            Err(RuntimeError::EmptyStack { ip: self.ip })
        } else {
            Ok(self.value_stack.last().unwrap())
        }
    }

    #[inline]
    fn peek_value_mut(&mut self) -> Result<&mut Value<'gc>, RuntimeError> {
        if self.value_stack.len() <= self.fp {
            Err(RuntimeError::EmptyStack { ip: self.ip })
        } else {
            Ok(self.value_stack.last_mut().unwrap())
        }
    }

    fn peek_nth_value(&self, n: usize) -> Result<&Value<'gc>, RuntimeError> {
        if self.value_stack.len().checked_sub(n).unwrap() <= self.fp {
            Err(RuntimeError::EmptyStack { ip: self.ip })
        } else {
            Ok(&self.value_stack[self.value_stack.len() - n - 1])
        }
    }

    fn get_local_mut(&mut self, idx: u32) -> Result<&mut Value<'gc>, RuntimeError> {
        let Some(value) = self
            .value_stack
            .get_mut(usize::try_from(idx).unwrap() + self.fp)
        else {
            return Err(RuntimeError::BadStackIndex {
                ip: self.ip,
                index: idx,
            });
        };
        Ok(value)
    }

    #[inline]
    fn read_byte(&mut self, mc: &mut Mutation<'gc>) -> Result<u8, RuntimeError> {
        match self.curr_chunk.get_mut(mc).read_op_byte(self.ip as usize) {
            Some(out) => {
                self.ip = self.ip.wrapping_add(1);
                Ok(out)
            }
            None => Err(RuntimeError::IPOutOfBounds { ip: self.ip }),
        }
        // unsafe { self.read_byte_unchecked(mc) }
    }

    #[inline]
    #[allow(unused)]
    unsafe fn read_byte_unchecked(&mut self, mc: &mut Mutation<'gc>) -> Result<u8, RuntimeError> {
        let b = unsafe {
            Ok(self
                .curr_chunk
                .get_mut(mc)
                .read_op_byte_unchecked(self.ip as usize))
        };
        self.ip = self.ip.wrapping_add(1);
        b
    }

    #[allow(unused)]
    fn format_stack<Output: std::io::Write>(
        &self,
        f: &mut Output,
        mc: &mut Mutation<'gc>,
    ) -> Result<(), std::io::Error> {
        write!(f, "[")?;
        for value in self.value_stack.iter() {
            value.format(f, mc)?;
            write!(f, ", ")?;
        }
        write!(f, "]")?;
        Ok(())
    }
}

unsafe impl<'gc> Collect<'gc> for VMInner<'gc> {
    const NEEDS_TRACE: bool = true;

    fn trace(&self, cc: &Collector<'gc>) {
        let Self {
            curr_chunk,
            ip: _ip,
            value_stack,
            call_stack,
            frame_upvalues,
            open_upvalues,
            fp: _fp,
            strings,
            globals,
            no_upvalues_ptr,
            init_str,
        } = self;
        curr_chunk.trace(cc);
        // TODO: Implement GcWeak so these can be removed.
        value_stack.trace(cc);
        call_stack.trace(cc);
        strings.trace(cc);
        frame_upvalues.trace(cc);
        globals.trace(cc);
        no_upvalues_ptr.trace(cc);
        init_str.trace(cc);
        for upvalue in open_upvalues.values() {
            upvalue.trace(cc);
        }
    }
}

#[derive(Debug)]
#[allow(unused)]
pub enum RuntimeError {
    DecodeErr {
        ip: u32,
    },
    IPOutOfBounds {
        ip: u32,
    },
    ConstOutOfBounds {
        ip: u32,
        index: usize,
    },
    EmptyStack {
        ip: u32,
    },
    // TODO: should add type info here
    NonNumArg {
        ip: u32,
    },
    NonAddArg {
        ip: u32,
    },
    DivByZero {
        ip: u32,
    },
    NonStringGlobalName {
        ip: u32,
    },
    CouldNotFindGlobal {
        ip: u32,
        name: String,
    },
    BadStackIndex {
        ip: u32,
        index: u32,
    },
    BadJumpOffset {
        curr_ip: u32,
        jump: i32,
    },
    NonCallableCall {
        ip: u32,
    },
    BadArity {
        ip: u32,
        call_arity: u32,
        arity: u32,
    },
    NativeError {
        e: Box<dyn Error>,
    },
    UpvalueOutOfBounds {
        ip: u32,
    },
    //Array Extensions
    NonArrayindex {
        ip: u32,
    },
    ArrayIndexNonInteger {
        ip: u32,
    },
    ArrayIndexOOB {
        ip: u32,
    },
}

impl<E: Error + 'static> From<E> for RuntimeError {
    fn from(value: E) -> Self {
        Self::NativeError { e: Box::new(value) }
    }
}
