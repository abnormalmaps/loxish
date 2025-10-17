use std::marker::PhantomData;
use std::ops::{Index, IndexMut};

/// Non-deleting arena, indexable with custom (but typically u32 shim) keys.
pub struct IndexArena<K: Into<usize> + TryFrom<usize>, V> {
    store: Vec<V>,
    _key: PhantomData<K>,
}

impl<K: Into<usize> + TryFrom<usize>, V> Default for IndexArena<K, V> {
    fn default() -> Self {
        Self {
            store: Vec::new(),
            _key: PhantomData,
        }
    }
}

impl<K: Into<usize> + TryFrom<usize>, V> IndexArena<K, V> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, value: V) -> Result<K, <K as TryFrom<usize>>::Error> {
        let index = self.store.len().try_into()?;
        self.store.push(value);
        Ok(index)
    }

    pub fn len(&self) -> usize {
        self.store.len()
    }

    pub fn last(&self) -> Option<&V> {
        self.store.last()
    }
}

impl<K: Into<usize> + TryFrom<usize>, V> Index<K> for IndexArena<K, V> {
    type Output = V;

    fn index(&self, index: K) -> &Self::Output {
        &self.store[index.into()]
    }
}

impl<K: Into<usize> + TryFrom<usize>, V> IndexMut<K> for IndexArena<K, V> {
    fn index_mut(&mut self, index: K) -> &mut Self::Output {
        &mut self.store[index.into()]
    }
}

impl<K: Into<usize> + TryFrom<usize> + std::fmt::Debug, V: std::fmt::Debug> std::fmt::Debug
    for IndexArena<K, V>
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.store.fmt(f)
    }
}

#[macro_export]
macro_rules! make_u32_index_type {
    ($name:tt) => {
        #[repr(transparent)]
        #[derive(Debug, Clone, Copy)]
        pub struct $name(u32);

        impl TryFrom<usize> for $name {
            type Error = std::num::TryFromIntError;

            fn try_from(value: usize) -> Result<Self, Self::Error> {
                Ok(Self(value.try_into()?))
            }
        }

        impl From<$name> for usize {
            fn from(value: $name) -> Self {
                value.0.try_into().unwrap()
            }
        }
        impl std::ops::Add<u32> for $name {
            type Output = Self;

            fn add(self, rhs: u32) -> Self::Output {
                Self(
                    self.0
                        .checked_add(rhs)
                        .expect("Index wrapped on addition ({self.0} + {rhs})!"),
                )
            }
        }

        impl std::ops::Sub<u32> for $name {
            type Output = Self;

            fn sub(self, rhs: u32) -> Self::Output {
                Self(
                    self.0
                        .checked_sub(rhs)
                        .expect("Index wrapped on subtraction ({self.0} + {rhs})!"),
                )
            }
        }

        impl From<u32> for $name {
            fn from(value: u32) -> Self {
                Self(value)
            }
        }

        impl From<$name> for u32 {
            fn from(value: $name) -> Self {
                value.0
            }
        }
    };
}
