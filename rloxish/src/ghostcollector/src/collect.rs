//! Collect impls, almost entirely taken from gc-arena (in src/collect_impl.rs)
use crate::{Collect, Collector};
/// If a type is static, we know that it can never hold `Gc` pointers, so it is safe to provide a
/// simple empty `Collect` implementation.
#[macro_export]
macro_rules! static_collect {
    ($type:ty) => {
        unsafe impl<'gc> Collect<'gc> for $type
        where
            $type: 'static,
        {
            const NEEDS_TRACE: bool = false;
        }
    };
}

static_collect!(());
static_collect!(bool);
static_collect!(u8);
static_collect!(u16);
static_collect!(u32);
static_collect!(u64);
static_collect!(u128);
static_collect!(usize);
static_collect!(i8);
static_collect!(i16);
static_collect!(i32);
static_collect!(i64);
static_collect!(i128);
static_collect!(isize);
static_collect!(f32);
static_collect!(f64);
static_collect!(String);
static_collect!(str);
static_collect!(std::ffi::CString);
static_collect!(core::ffi::CStr);
static_collect!(core::any::TypeId);
static_collect!(std::path::Path);
static_collect!(std::path::PathBuf);
static_collect!(std::ffi::OsStr);
static_collect!(std::ffi::OsString);

/// DO NOT REMOVE THIS EXTRA `T: 'static` BOUND
unsafe impl<'gc, T: ?Sized + 'static> Collect<'gc> for &'static T {
    const NEEDS_TRACE: bool = false;
}

unsafe impl<'gc, T: 'gc + Collect<'gc>> Collect<'gc> for [T] {
    const NEEDS_TRACE: bool = true;

    fn trace(&self, cc: &Collector<'gc>) {
        for obj in self {
            obj.trace(cc);
        }
    }
}

unsafe impl<'gc, T: Collect<'gc>> Collect<'gc> for Option<T> {
    const NEEDS_TRACE: bool = T::NEEDS_TRACE;
    fn trace(&self, cc: &Collector<'gc>) {
        if let Some(inner) = self {
            inner.trace(cc);
        }
    }
}

unsafe impl<'gc, T: Collect<'gc>> Collect<'gc> for Vec<T> {
    const NEEDS_TRACE: bool = T::NEEDS_TRACE;
    fn trace(&self, cc: &Collector<'gc>) {
        for obj in self {
            obj.trace(cc);
        }
    }
}

unsafe impl<'gc, T: ?Sized + Collect<'gc> + 'gc> Collect<'gc> for Box<T> {
    const NEEDS_TRACE: bool = T::NEEDS_TRACE;

    #[inline]
    fn trace(&self, cc: &Collector<'gc>) {
        self.as_ref().trace(cc);
    }
}

unsafe impl<'gc, K: Collect<'gc> + 'gc, V: Collect<'gc>, S: 'gc> Collect<'gc> for std::collections::HashMap<K, V, S> {
    const NEEDS_TRACE: bool = K::NEEDS_TRACE || V::NEEDS_TRACE;
    fn trace(&self, cc: &Collector<'gc>) {
        for (k, v) in self {
            k.trace(cc);
            v.trace(cc);
        }
    }
}

unsafe impl<'gc, K: Collect<'gc>, S: 'gc> Collect<'gc> for std::collections::HashSet<K, S> {
    const NEEDS_TRACE: bool = K::NEEDS_TRACE;
    fn trace(&self, cc: &Collector<'gc>) {
        for k in self {
            k.trace(cc);
        }
    }
}
