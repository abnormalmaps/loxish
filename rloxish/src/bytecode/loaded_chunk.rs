use std::ops::Range;

use ghostcollector::{Collect, Collector, GCPtr, GCRef, Mutation};

use super::chunk::{Chunk, ConstObject, ConstValue};
use super::datatypes::{ObjPtr, Object, StringObject, StringRef, Value};
use super::disassembler::disassemble_instruction;
use super::hashtable::{StringHashSet, StringHashTable};

pub struct LoadedChunk<'gc> {
    pub(crate) ops: Box<[u8]>,
    // TODO: I want better debug info!
    line_info: Box<[(u32, u32)]>,
    constants: Box<[Value<'gc>]>,
    pub(crate) root_span: Range<u32>,
}

impl<'gc> LoadedChunk<'gc> {
    pub fn from_chunk(
        mc: &mut Mutation<'gc>,
        chunk: Chunk,
        strings: &mut StringHashSet<'gc>,
    ) -> GCPtr<'gc, Self> {
        let loaded_chunk = GCPtr::new(
            mc,
            Self {
                ops: chunk.ops,
                line_info: chunk.line_info,
                constants: Box::new([]),
                root_span: chunk.root_span,
            },
        );
        let strs: Vec<GCRef<'gc, StringObject>> = chunk
            .strtab
            .into_iter()
            .map(|string| strings.insert_string(mc, string.into()))
            .collect();

        let mut classes_to_resolve = Vec::new();
        let objs: Vec<GCPtr<'gc, Object<'gc>>> = chunk
            .objtab
            .into_iter()
            .enumerate()
            .map(|(idx, const_obj)| match const_obj {
                ConstObject::Function {
                    arity,
                    name,
                    span,
                    captures,
                } => GCPtr::new(
                    mc,
                    Object::Function {
                        arity,
                        name: strs[usize::try_from(name).unwrap()],
                        chunk: loaded_chunk,
                        span,
                        captures,
                    },
                ),
                ConstObject::Class { name, methods } => {
                    classes_to_resolve.push((idx, methods));
                    GCPtr::new(
                        mc,
                        Object::Class {
                            superclass: None,
                            name: strs[usize::try_from(name).unwrap()],
                            methods: StringHashTable::new(),
                        },
                    )
                }
            })
            .collect();
        for (idx, const_methods) in classes_to_resolve {
            let method_ptrs: Vec<(StringRef<'gc>, ObjPtr<'gc>)> =  const_methods
                .into_iter()
                .map(|method| {
                    let fn_ptr = objs[usize::try_from(method).unwrap()];
                    let Object::Function { name, .. } = fn_ptr.get(mc) else {
                        // TODO: Make error
                        todo!()
                    };
                    (*name, fn_ptr)
                })
                .collect();
            let Object::Class { methods, .. } = objs[idx].get_mut(mc) else {
                unreachable!();
            };
            for (name, method) in method_ptrs {
                methods.insert(name, method);
            }
        }

        let constants: Vec<Value<'gc>> = chunk
            .constants
            .into_iter()
            .map(|value| match value {
                ConstValue::Str(index) => {
                    let str = strs[usize::try_from(index).unwrap()];
                    Value::String(str)
                }
                ConstValue::Num(n) => Value::Num(n.into()),
                ConstValue::Bool(b) => Value::Bool(b),
                ConstValue::Nil => Value::Nil,
                ConstValue::Object(index) => {
                    Value::Object(objs[usize::try_from(index).unwrap()])
                }
            })
            .collect();
        let lc = loaded_chunk.get_mut(mc);
        lc.constants = constants.into();
        loaded_chunk
    }

    #[allow(unused)]
    pub fn disassemble<F: std::io::Write>(&self, mc: &Mutation<'gc>, f: &mut F) {
        let mut ip: u32 = 0;
        let mut last_line = None;
        while let Some(op) = self.ops.get(usize::try_from(ip).unwrap()) {
            let line = match last_line {
                Some(n) if n != self.get_line_num(ip) => Some(n),
                _ => None,
            };
            let instr_len = self.disassemble_instruction(mc, f, ip, last_line).unwrap();
            ip += instr_len;
        }
    }

    pub fn disassemble_instruction<Output: std::io::Write>(
        &self,
        mc: &Mutation<'gc>,
        f: &mut Output,
        ip: u32,
        line: Option<u32>,
    ) -> Result<u32, std::io::Error> {
        disassemble_instruction(f, &self.ops, ip, line, &mut |f, offset| {
            let Some(value) = self.constants.get(offset) else {
                panic!("Offset {offset} is out of bounds while reading OP_CONST!")
            };
            value.format(f, mc)
        })
    }

    pub fn read_const_value(&self, index: usize) -> Option<Value<'gc>> {
        self.constants.get(index).cloned()
    }

    #[allow(unused)]
    pub unsafe fn read_const_value_unchecked(&self, index: usize) -> Value<'gc> {
        unsafe { *self.constants.get_unchecked(index) }
    }

    pub fn read_op_byte(&self, ip: usize) -> Option<u8> {
        self.ops.get(ip).cloned()
    }

    #[allow(unused)]
    pub unsafe fn read_op_byte_unchecked(&self, ip: usize) -> u8 {
        unsafe { *self.ops.get_unchecked(ip) }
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

unsafe impl<'gc> Collect<'gc> for LoadedChunk<'gc> {
    const NEEDS_TRACE: bool = true;

    fn trace(&self, cc: &Collector<'gc>) {
        for c in self.constants.iter() {
            c.trace(cc);
        }
    }
}
