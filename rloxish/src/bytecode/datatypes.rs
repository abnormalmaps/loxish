use std::hash::{Hash, Hasher};
use std::ops::Range;

use ghostcollector::{Collect, Collector, GCPtr, GCRef, Mutation};

use super::hashtable::StringHashTable;
use super::interpreter::Upvalue;
use super::loaded_chunk::LoadedChunk;
use super::native_functions::NativeFn;

#[derive(Clone, Copy)]
pub enum Value<'gc> {
    Num(f64),
    Bool(bool),
    // It's kind of awkward to have this GCRef to a Box, but it significantly improves performance
    // over using an rc since it makes clones just a memcpy, whereas using an Rc would require a
    // check and clone..
    String(StringRef<'gc>),
    Object(ObjPtr<'gc>),
    Nil,
}

impl<'gc> Value<'gc> {
    pub fn is_truthy(&self) -> bool {
        match self {
            Value::Bool(b) => *b,
            Value::Nil => false,
            _ => true,
        }
    }
    pub fn format<Output: std::io::Write>(
        &self,
        f: &mut Output,
        mc: &Mutation<'gc>,
    ) -> Result<(), std::io::Error> {
        match self {
            Value::Num(n) => write!(f, "{n}"),
            Value::Bool(b) => write!(f, "{b}"),
            Value::String(s) => write!(f, "{}", s.as_str()),
            Value::Object(gcptr) => gcptr.get(mc).format(f, mc),
            Value::Nil => write!(f, "(nil)"),
        }
    }
}

impl PartialEq for Value<'_> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::Num(l), Value::Num(r)) => l == r,
            (Value::Bool(l), Value::Bool(r)) => l == r,
            (Value::Nil, Value::Nil) => true,
            (Value::String(l), Value::String(r)) => GCRef::ptr_eq(l, r),
            _ => false,
        }
    }
}

impl std::fmt::Debug for Value<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Value::Num(n) => n.fmt(f),
            Value::Bool(b) => b.fmt(f),
            Value::String(strref) => strref.fmt(f),
            Value::Object(_) => "(object)".fmt(f),
            Value::Nil => "nil".fmt(f),
        }
    }
}

unsafe impl<'gc> Collect<'gc> for Value<'gc> {
    const NEEDS_TRACE: bool = true;

    fn trace(&self, cc: &Collector<'gc>) {
        match self {
            Value::String(strptr) => strptr.trace(cc),
            Value::Object(gcptr) => gcptr.trace(cc),
            Value::Num(_) => {}
            Value::Bool(_) => {}
            Value::Nil => {}
        }
    }
}

pub type StringRef<'gc> = GCRef<'gc, StringObject>;

pub struct StringObject {
    string: Box<str>,
    hash: u64,
}

impl StringObject {
    pub fn new(string: Box<str>) -> Self {
        let mut hasher = ahash::AHasher::default();
        string.hash(&mut hasher);
        let hash = hasher.finish();
        Self { string, hash }
    }

    pub fn hash(&self) -> u64 {
        self.hash
    }

    pub fn as_str(&self) -> &str {
        &self.string
    }
}

impl std::fmt::Debug for StringObject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.string.fmt(f)
    }
}

impl std::fmt::Display for StringObject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.string.fmt(f)
    }
}

unsafe impl<'gc> Collect<'gc> for StringObject {
    const NEEDS_TRACE: bool = false;
}

pub type ObjPtr<'gc> = GCPtr<'gc, Object<'gc>>;

pub enum Object<'gc> {
    Function {
        arity: u32,
        name: StringRef<'gc>,
        chunk: GCPtr<'gc, LoadedChunk<'gc>>,
        span: Range<u32>,
        captures: u32,
    },
    NativeFunction {
        name: &'static str,
        fun: NativeFn,
    },
    Closure {
        fun: ObjPtr<'gc>,
        upvalues: GCRef<'gc, Box<[GCPtr<'gc, Upvalue<'gc>>]>>,
    },
    Class {
        superclass: Option<ObjPtr<'gc>>,
        name: StringRef<'gc>,
        methods: StringHashTable<'gc, ObjPtr<'gc>>,
    },
    Instance {
        class: ObjPtr<'gc>,
        ivars: StringHashTable<'gc, Value<'gc>>,
    },
    Method {
        this: ObjPtr<'gc>,
        fun: ObjPtr<'gc>,
    },
    // Array extension
    Array {
        values: Vec<Value<'gc>>,
    },
}

impl<'gc> Object<'gc> {
    pub fn format<Output: std::io::Write>(
        &self,
        f: &mut Output,
        mc: &Mutation<'gc>,
    ) -> Result<(), std::io::Error> {
        match self {
            Object::Function { name, .. } => write!(f, "(function {})", name.as_str()),
            Object::NativeFunction { name, .. } => write!(f, "(nativefn {name})"),
            Object::Closure { fun, .. } => fun.get(mc).format(f, mc),
            Object::Class { name, .. } => write!(f, "({} class)", name.as_str()),
            Object::Instance { class, .. } => {
                let Object::Class { name, .. } = class.get(mc) else {
                    unreachable!();
                };
                write!(f, "(instance {})", name.as_str())
            }
            Object::Method { .. } => write!(f, "(method)"),
            // Array extension
            Object::Array { values } => {
                write!(f, "[ ")?;
                for value in values {
                    value.format(f, mc)?;
                    write!(f, " ")?;
                }
                write!(f, "]")
            },
        }
    }
}

unsafe impl<'gc> Collect<'gc> for Object<'gc> {
    const NEEDS_TRACE: bool = true;

    fn trace(&self, cc: &Collector<'gc>) {
        match self {
            Object::Function {
                chunk,
                name,
                arity: _,
                span: _,
                captures: _,
            } => {
                name.trace(cc);
                chunk.trace(cc);
            }
            Object::NativeFunction { name: _, fun: _ } => {}
            Object::Closure { fun, upvalues } => {
                fun.trace(cc);
                upvalues.trace(cc);
            }
            Object::Class {
                superclass,
                name,
                methods,
            } => {
                superclass.trace(cc);
                name.trace(cc);
                methods.trace(cc);
            }
            Object::Instance { class, ivars } => {
                class.trace(cc);
                ivars.trace(cc);
            }
            Object::Method { this, fun } => {
                this.trace(cc);
                fun.trace(cc);
            }
            // Array extension
            Object::Array { values } => {
                values.trace(cc);
            }
        }
    }
}
