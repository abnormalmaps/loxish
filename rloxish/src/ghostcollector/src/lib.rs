//! Not "production ready" garbage collector.
//! uses generativity tricks to allow for mutation xor aliasing of GcPtrs.
//! Doesn't support CoerceUnsized (DST pointers, like Box<str>) because i'm lazy, and it's nightly
//! only (but that's not the main blocker). (TODO)
//! mostly based on gc-arena tbh.
// Unlike gc-arena, a type being Drop does not need to preclude it from being Collect, since GCPtrs
// are always accessed through the mutation lock, which is not sent during drops.
// TODO: HACK: This isn't true for GCRefs, i'll probably change the design up a bit at some point,
//             but it's since collect is unsafe to implement anyways.
use std::alloc::Layout;
use std::cell::UnsafeCell;
use std::hash::Hash;
use std::marker::PhantomData;
use std::{fmt, mem};
use std::ops::Deref;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU8, Ordering};

mod collect;
#[macro_use]
mod log;

// Empty, just used for safety reasons (so collect can't be called outside of the garbage
// collector). The lifetime is so that it can collect inner types that have the same brand.
pub struct Collector<'gc> {
    _dont_make_this: InvariantLifetime<'gc>,
}

pub unsafe trait Collect<'gc> {
    const NEEDS_TRACE: bool;
    fn trace(&self, _cc: &Collector<'gc>) {}
}

pub trait Rootable {
    type Root<'gc>: Collect<'gc> + 'gc;
}

struct InvariantLifetime<'id>(PhantomData<*mut &'id ()>);
impl<'id> Clone for InvariantLifetime<'id> {
    fn clone(&self) -> Self {
        Self(PhantomData)
    }
}
impl Copy for InvariantLifetime<'_> {}

struct GCArenaAllocator {}

impl GCArenaAllocator {
    pub fn new() -> Self {
        Self {}
    }
    pub unsafe fn alloc<'gc, T: Collect<'gc>>(&mut self, obj: T) -> NonNull<GCPtrInner<T>> {
        let layout = std::alloc::Layout::new::<GCPtrInner<T>>();
        let ptr = unsafe { std::alloc::alloc(layout) as *mut GCPtrInner<T> };
        let ptr = NonNull::new(ptr).unwrap();
        unsafe {
            ptr.write(GCPtrInner {
                header: GCPtrInnerHeader {
                    layout,
                    drop_impl: |erased| {
                        log!("dropping {} @ {:?}", std::any::type_name::<T>(), erased);
                        let unerased = erased.as_ptr() as *mut GCPtrInner<T>;
                        // Don't create a reference, to keep the full provenance.
                        // Also, this gives us interior mutability "for free".
                        let inner = std::ptr::addr_of_mut!((*unerased).item) as *mut UnsafeCell<T>;
                        std::ptr::drop_in_place(inner);
                    },
                    marker: AtomicU8::new(GCColour::White as u8),
                    needs_trace: T::NEEDS_TRACE,
                },
                item: mem::ManuallyDrop::new(UnsafeCell::new(obj)),
            });
        };

        ptr
    }

    pub unsafe fn dealloc(&mut self, ptr: NonNull<GCPtrInnerHeader>) {
        unsafe {
            let layout = ptr.read().layout;
            std::alloc::dealloc(ptr.as_ptr() as *mut u8, layout);
        }
    }
}

#[repr(C)]
struct GCPtrInner<T> {
    header: GCPtrInnerHeader,
    item: mem::ManuallyDrop<UnsafeCell<T>>,
}

// TODO: Is this actually safe?
// It probably is????
#[repr(C)]
struct GCPtrInnerHeader {
    layout: Layout,
    drop_impl: unsafe fn(NonNull<GCPtrInnerHeader>),
    marker: AtomicU8,
    needs_trace: bool,
}

#[repr(u8)]
enum GCColour {
    White,
    Gray,
    Black,
}

/// An arena, within which objects are traced from the RootType and guaranteed to be live when
/// reachable.
pub struct GCArena<RootType: Rootable> {
    context: Box<Context>,
    root: RootType::Root<'static>,
}

#[repr(transparent)]
pub struct GCPtr<'gc, T: 'gc> {
    value: NonNull<GCPtrInner<T>>,
    _lifetime: InvariantLifetime<'gc>,
}

struct Context {
    allocator: GCArenaAllocator,
    all_ptrs: Vec<NonNull<GCPtrInnerHeader>>,
}

impl Context {
    #[inline]
    pub(crate) unsafe fn mutation_context<'gc>(&mut self) -> &mut Mutation<'gc> {
        unsafe { std::mem::transmute::<&mut Self, &mut Mutation>(self) }
    }
}

#[repr(transparent)]
pub struct Mutation<'gc> {
    context: Context,
    _invariant: InvariantLifetime<'gc>,
}

impl<'gc> Mutation<'gc> {
    fn allocate<T: Collect<'gc>>(&mut self, t: T) -> NonNull<GCPtrInner<T>> {
        unsafe {
            let ptr = self.context.allocator.alloc(t);
            self.context.all_ptrs.push(std::mem::transmute(ptr));
            ptr
        }
    }
}

impl<RootType: Rootable> GCArena<RootType> {
    // Create a new GCArena which has its root stored in the provided root object.
    pub fn new<F>(f: F) -> GCArena<RootType>
    where
        F: for<'gc> FnOnce(&'gc mut Mutation<'gc>) -> RootType::Root<'gc>,
    {
        let mut context = Box::new(Context {
            allocator: GCArenaAllocator::new(),
            all_ptrs: Vec::new(),
        });
        let mutation = unsafe { context.mutation_context() };

        let root = unsafe { std::mem::transmute::<_, RootType::Root<'static>>(f(mutation)) };
        Self { context, root }
    }

    pub fn mutate<F, T>(&mut self, f: F) -> T
    where
        F: for<'gc> FnOnce(&'gc mut Mutation<'gc>, &'gc mut RootType::Root<'gc>) -> T,
    {
        unsafe {
            let mc: &'static mut Mutation<'_> = &mut *(self.context.mutation_context() as *mut _);
            let root: &'static mut RootType::Root<'_> = &mut *(&mut self.root as *mut _);
            f(mc, root)
        }
    }

    pub fn force_collect(&mut self) {
        for ptr in self.context.all_ptrs.iter_mut() {
            unsafe {
                ptr.as_mut()
                    .marker
                    .store(GCColour::White as u8, Ordering::Relaxed);
            }
        }
        let cc = Collector {
            _dont_make_this: InvariantLifetime(PhantomData),
        };
        self.root.trace(&cc);
        let mut i = 0;
        while let Some(ptr) = self.context.all_ptrs.get_mut(i) {
            unsafe {
                let inner = ptr.as_mut();
                log!(
                    "Might dealloc {:?} 0x{:x}",
                    ptr,
                    inner.marker.load(Ordering::Relaxed)
                );
                if inner.marker.load(Ordering::Relaxed) == GCColour::White as u8 {
                    (inner.drop_impl)(*ptr);
                    self.context.allocator.dealloc(*ptr);
                    self.context.all_ptrs.swap_remove(i);
                } else {
                    i += 1;
                }
            }
        }
    }
}

impl<RootType: Rootable> Drop for GCArena<RootType> {
    fn drop(&mut self) {
        for ptr in self.context.all_ptrs.iter_mut() {
            unsafe {
                let inner = ptr.as_mut();
                (inner.drop_impl)(*ptr);
                self.context.allocator.dealloc(*ptr);
            }
        }
    }
}

impl<'gc, T: Collect<'gc> + 'gc> GCPtr<'gc, T> {
    pub fn get<'borrow>(self, _mutation: &'borrow Mutation<'gc>) -> &'borrow T {
        unsafe { &*self.value.as_ref().item.get() }
    }

    pub fn get_mut<'borrow>(self, _mutation: &'borrow mut Mutation<'gc>) -> &'borrow mut T {
        unsafe { &mut *self.value.as_ref().item.get() }
    }

    pub fn new(mc: &mut Mutation<'gc>, t: T) -> GCPtr<'gc, T> {
        let value = mc.allocate(t);
        log!("alloc: {:?}", value);
        GCPtr {
            value,
            _lifetime: InvariantLifetime(PhantomData),
        }
    }

    pub fn ptr_eq(left: &GCPtr<'gc, T>, right: &GCPtr<'gc, T>) -> bool {
        left.value == right.value
    }

    pub fn addr(&self) -> usize {
        self.value.as_ptr().addr()
    }
}

impl<'gc, T: Collect<'gc> + 'gc> Clone for GCPtr<'gc, T> {
    fn clone(&self) -> Self {
        Self {
            value: self.value,
            _lifetime: InvariantLifetime(PhantomData),
        }
    }
}

impl<'gc, T: Collect<'gc> + 'gc> Copy for GCPtr<'gc, T> {}

unsafe impl<'gc, T: Collect<'gc> + 'gc> Collect<'gc> for GCPtr<'gc, T> {
    const NEEDS_TRACE: bool = true;
    fn trace(&self, cc: &Collector<'gc>) {
        unsafe {
            // TODO: not going to bother to do a proper CAS here since it's the same either way on
            // singlethread. But if we did need to bother...
            //
            // We only want to trace the inside if the colour is white - if it isn't, it's either
            // being traced or was already traced.
            if self.value.as_ref().header.marker.load(Ordering::Relaxed) == GCColour::White as u8 {
                if self.value.as_ref().header.needs_trace {
                    self.value
                        .as_ref()
                        .header
                        .marker
                        .store(GCColour::Gray as u8, Ordering::Relaxed);
                    log!("Gray {:?}", self.value);
                    self.value
                        .as_ref()
                        .item
                        .get()
                        .as_ref()
                        .unwrap_unchecked()
                        .trace(cc);
                    self.value
                        .as_ref()
                        .header
                        .marker
                        .store(GCColour::Black as u8, Ordering::Relaxed);
                    log!("Black {:?}", self.value);
                } else {
                    self.value
                        .as_ref()
                        .header
                        .marker
                        .store(GCColour::Black as u8, Ordering::Relaxed);
                    log!("Black {:?}", self.value);
                }
            }
        }
    }
}


/// Immutable pointer type with AsRef and Deref.
#[repr(transparent)]
pub struct GCRef<'gc, T: 'gc> {
    value: NonNull<GCPtrInner<T>>,
    _lifetime: InvariantLifetime<'gc>,
}

impl<'gc, T: Collect<'gc> + 'gc> GCRef<'gc, T> {
    pub fn new(mc: &mut Mutation<'gc>, t: T) -> Self {
        let value = mc.allocate(t);
        log!("alloc: {:?}", value);
        GCRef {
            value,
            _lifetime: InvariantLifetime(PhantomData),
        }
    }

    pub fn ptr_eq(left: &GCRef<'gc, T>, right: &GCRef<'gc, T>) -> bool {
        left.value == right.value
    }

    pub fn addr(&self) -> usize {
        self.value.as_ptr().addr()
    }
}

impl<'gc, T: Collect<'gc> + 'gc> AsRef<T> for GCRef<'gc, T> {
    fn as_ref(&self) -> &T {
        unsafe { &*self.value.as_ref().item.get() }
    }
}

impl<'gc, T: Collect<'gc> + 'gc> Deref for GCRef<'gc, T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        self.as_ref()
    }
}

impl<'gc, T: Collect<'gc> + 'gc> Clone for GCRef<'gc, T> {
    fn clone(&self) -> Self {
        Self {
            value: self.value,
            _lifetime: InvariantLifetime(PhantomData),
        }
    }

    fn clone_from(&mut self, source: &Self) {
        self.value = source.value;
        self._lifetime = source._lifetime;
    }
}

impl<'gc, T: Collect<'gc> + 'gc> Copy for GCRef<'gc, T> {}

impl<'gc, T: PartialEq + Collect<'gc> + 'gc> PartialEq for GCRef<'gc, T> {
    fn eq(&self, other: &Self) -> bool {
        self.as_ref() == other.as_ref()
    }
}

impl<'gc, T: Eq + Collect<'gc> + 'gc> Eq for GCRef<'gc, T> {}

impl<'gc, T: Hash + Collect<'gc> + 'gc> Hash for GCRef<'gc, T> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.as_ref().hash(state);
    }
}

impl<'gc, T: fmt::Debug + Collect<'gc> + 'gc> fmt::Debug for GCRef<'gc, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_ref().fmt(f)
    }
}

unsafe impl<'gc, T: Collect<'gc> + 'gc> Collect<'gc> for GCRef<'gc, T> {
    const NEEDS_TRACE: bool = true;
    fn trace(&self, cc: &Collector<'gc>) {
        unsafe {
            // TODO: not going to bother to do a proper CAS here since it's the same either way on
            // singlethread. But if we did need to bother...
            //
            // We only want to trace the inside if the colour is white - if it isn't, it's either
            // being traced or was already traced.
            if self.value.as_ref().header.marker.load(Ordering::Relaxed) == GCColour::White as u8 {
                if self.value.as_ref().header.needs_trace {
                    self.value
                        .as_ref()
                        .header
                        .marker
                        .store(GCColour::Gray as u8, Ordering::Relaxed);
                    log!("Gray {:?}", self.value);
                    self.value
                        .as_ref()
                        .item
                        .get()
                        .as_ref()
                        .unwrap_unchecked()
                        .trace(cc);
                    self.value
                        .as_ref()
                        .header
                        .marker
                        .store(GCColour::Black as u8, Ordering::Relaxed);
                    log!("Black {:?}", self.value);
                } else {
                    self.value
                        .as_ref()
                        .header
                        .marker
                        .store(GCColour::Black as u8, Ordering::Relaxed);
                    log!("Black {:?}", self.value);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NodeRootable;

    impl Rootable for NodeRootable {
        type Root<'gc> = GCPtr<'gc, Node<'gc, u32>>;
    }

    struct Node<'gc, T: 'gc> {
        next: Option<GCPtr<'gc, Node<'gc, T>>>,
        value: T,
    }

    unsafe impl<'gc, T: Collect> Collect for Node<'gc, T> {
        const NEEDS_TRACE: bool = true;
        fn trace(&self, cc: &Collector) {
            // If we were to forget to trace a field here, for example the `next`
            // field, then the garbage collector might believe that `next` is
            // unreachable and drop it. This could lead to a UAF, so `Collect`
            // *must* be correctly implemented for every garbage collected type
            // for safety.
            self.next.trace(cc);
            self.value.trace(cc);
        }
    }

    impl<'gc, T> Drop for Node<'gc, T> {
        fn drop(&mut self) {
            log!("Dropping node");
        }
    }

    #[test]
    fn it_works() {
        let mut arena = GCArena::<NodeRootable>::new(|mc| {
            GCPtr::new(
                mc,
                Node {
                    next: None,
                    value: 1,
                },
            )
        });

        arena.mutate(|mc, root| {
            root.get_mut(mc).value = 4;
            // doesn't work (good)
            // root
        });

        arena.mutate(|mc, root| {
            let cl = GCPtr::new(
                mc,
                Node {
                    next: None,
                    value: 2u32,
                },
            );
            let r = root.get_mut(mc);
            r.next = Some(cl);
            cl.get_mut(mc).next = Some(root.clone());
            // Doesn't work (good)
            // r.value = 3;
            //root.get_mut(mc)
            // gets deleted
            GCPtr::new(
                mc,
                Node {
                    next: Some(cl),
                    value: 8u32,
                },
            );
        });
        arena.force_collect();
        arena.mutate(|mc, root| {
            root.get_mut(mc).next = None;
        });
        arena.force_collect();
    }
}
