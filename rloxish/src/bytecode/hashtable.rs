use std::hash::{Hash, Hasher};

use ghostcollector::{Collect, GCRef, Mutation};
use hashbrown::{HashTable, hash_table::Entry};

use super::datatypes::{StringObject, StringRef};

#[derive(Debug)]
pub struct StringHashTable<'gc, T> {
    table: HashTable<(StringRef<'gc>, T)>,
}

impl<'gc, T> Default for StringHashTable<'gc, T> {
    fn default() -> Self {
        Self {
            table: HashTable::default(),
        }
    }
}

#[allow(unused)]
impl<'gc, T> StringHashTable<'gc, T> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, gc_str: StringRef<'gc>, mut obj: T) -> Option<T> {
        let hash = gc_str.hash();
        match self.table.entry(
            hash,
            |(ptr, _)| GCRef::ptr_eq(&gc_str, ptr),
            |(ptr, _)| ptr.hash(),
        ) {
            Entry::Occupied(mut occupied_entry) => {
                std::mem::swap(&mut occupied_entry.get_mut().1, &mut obj);
                Some(obj)
            }
            Entry::Vacant(vacant_entry) => {
                vacant_entry.insert((gc_str, obj));
                None
            }
        }
    }

    pub fn get(&self, gc_str: StringRef<'gc>) -> Option<&T> {
        let hash = gc_str.hash();
        self.table
            .find(hash, |(ptr, _)| GCRef::ptr_eq(&gc_str, ptr))
            .map(|(_, entry)| entry)
    }

    pub fn get_mut(&mut self, gc_str: StringRef<'gc>) -> Option<&mut T> {
        let hash = gc_str.hash();
        self.table
            .find_mut(hash, |(ptr, _)| GCRef::ptr_eq(&gc_str, ptr))
            .map(|(_, entry)| entry)
    }

    pub fn get_str(&self, ngc_str: &str) -> Option<&(StringRef<'gc>, T)> {
        let mut hasher = ahash::AHasher::default();
        ngc_str.hash(&mut hasher);
        let hash = hasher.finish();
        self.table.find(hash, |(ptr, _)| ptr.as_str() == ngc_str)
    }

    pub fn entry(&mut self, gc_str: StringRef<'gc>) -> Entry<'_, (StringRef<'gc>, T)> {
        let hash = gc_str.hash();
        self.table.entry(
            hash,
            |(ptr, _)| GCRef::ptr_eq(&gc_str, ptr),
            |(ptr, _)| ptr.hash(),
        )
    }

    pub fn entry_str(&mut self, ngc_str: &str) -> Entry<'_, (StringRef<'gc>, T)> {
        let mut hasher = ahash::AHasher::default();
        ngc_str.hash(&mut hasher);
        let hash = hasher.finish();
        self.table.entry(
            hash,
            |(ptr, _)| ptr.as_str() == ngc_str,
            |(ptr, _)| ptr.hash(),
        )
    }
}

unsafe impl<'gc, T: Collect<'gc> + 'gc> Collect<'gc> for StringHashTable<'gc, T> {
    const NEEDS_TRACE: bool = true;

    fn trace(&self, cc: &ghostcollector::Collector<'gc>) {
        for (ptr, obj) in self.table.iter() {
            ptr.trace(cc);
            obj.trace(cc);
        }
    }
}

#[derive(Default)]
pub struct StringHashSet<'gc> {
    table: StringHashTable<'gc, ()>,
}

#[allow(unused)]
impl<'gc> StringHashSet<'gc> {
    pub fn insert(&mut self, gc_str: StringRef<'gc>) {
        self.table.insert(gc_str, ());
    }

    pub fn insert_string(&mut self, mc: &mut Mutation<'gc>, ngc_str: Box<str>) -> StringRef<'gc> {
        match self.table.entry_str(&ngc_str) {
            Entry::Occupied(occupied_entry) => {
                occupied_entry.get().0
            }
            Entry::Vacant(vacant_entry) => {
                let gc_str = GCRef::new(mc, StringObject::new(ngc_str));
                vacant_entry.insert((gc_str, ()));
                gc_str
            }
        }
    }

    pub fn insert_str(&mut self, mc: &mut Mutation<'gc>, ngc_str: &str) -> StringRef<'gc> {
        match self.table.entry_str(ngc_str) {
            Entry::Occupied(occupied_entry) => {
                occupied_entry.get().0
            }
            Entry::Vacant(vacant_entry) => {
                let gc_str = GCRef::new(mc, StringObject::new(ngc_str.to_string().into()));
                vacant_entry.insert((gc_str, ()));
                gc_str
            }
        }
    }

    pub fn get_str(&self, ngc_str: &str) -> Option<StringRef<'gc>> {
        self.table.get_str(ngc_str).map(|(ptr, _)| *ptr)
    }
}

unsafe impl<'gc> Collect<'gc> for StringHashSet<'gc> {
    const NEEDS_TRACE: bool = true;

    fn trace(&self, cc: &ghostcollector::Collector<'gc>) {
        self.table.trace(cc);
    }
}
