//! Thread-locals on the recording threads' hot paths, for the
//! `x86_64-pc-windows-gnu` target (a cross-build from Linux).
//!
//! On that target Rust's `thread_local!` is not the system's own thread-local
//! storage: each access goes through `std::sys::thread_local::guard::windows::
//! enable()`, a locked increment and decrement of one global counter with a
//! full fence between them, on one cache line every thread shares. A player's
//! profile of a GNU build (RTX 3080, Arch Linux, Proton; an in-process sampler
//! of the eight `victory-list` threads) found 70% of those threads' samples in
//! it, and the threads' work per frame 665-729 ms against about 200 ms once the
//! hottest thread-locals below no longer used it (their report, not measured
//! here: docs/linux-proton.md).
//!
//! The MSVC target, which the releases are built for, reads a thread-local as
//! one load through the thread's own block, and has nothing to gain: there
//! [`hot_local!`] is `thread_local!` itself, as written before. On the GNU
//! target it is a [`FastLocal`]: one Win32 TLS index (`TlsAlloc`) per
//! variable, a thread's value made on its first use and never dropped (the
//! recording threads live as long as the game).

/// As `thread_local!` (same syntax, `const { .. }` initializers included):
/// `thread_local!` itself on every target but `x86_64-pc-windows-gnu`, a
/// [`FastLocal`] there. The methods the callers use (`with`, and `get`, `set`,
/// `replace`, `take`, `with_borrow`, `with_borrow_mut` for a `Cell` or a
/// `RefCell`) are the same on both.
macro_rules! hot_local {
    () => {};
    ($(#[$attr:meta])* $vis:vis static $name:ident: $t:ty = const { $init:expr }; $($rest:tt)*) => {
        $crate::hot_local::hot_local!(@const $(#[$attr])* $vis $name, $t, $init);
        $crate::hot_local::hot_local!($($rest)*);
    };
    ($(#[$attr:meta])* $vis:vis static $name:ident: $t:ty = const { $init:expr }) => {
        $crate::hot_local::hot_local!(@const $(#[$attr])* $vis $name, $t, $init);
    };
    ($(#[$attr:meta])* $vis:vis static $name:ident: $t:ty = $init:expr; $($rest:tt)*) => {
        $crate::hot_local::hot_local!(@lazy $(#[$attr])* $vis $name, $t, $init);
        $crate::hot_local::hot_local!($($rest)*);
    };
    ($(#[$attr:meta])* $vis:vis static $name:ident: $t:ty = $init:expr) => {
        $crate::hot_local::hot_local!(@lazy $(#[$attr])* $vis $name, $t, $init);
    };
    (@const $(#[$attr:meta])* $vis:vis $name:ident, $t:ty, $init:expr) => {
        #[cfg(not(all(windows, target_env = "gnu")))]
        ::std::thread_local!($(#[$attr])* $vis static $name: $t = const { $init });
        $crate::hot_local::hot_local!(@fast $(#[$attr])* $vis $name, $t, $init);
    };
    (@lazy $(#[$attr:meta])* $vis:vis $name:ident, $t:ty, $init:expr) => {
        #[cfg(not(all(windows, target_env = "gnu")))]
        ::std::thread_local!($(#[$attr])* $vis static $name: $t = $init);
        $crate::hot_local::hot_local!(@fast $(#[$attr])* $vis $name, $t, $init);
    };
    (@fast $(#[$attr:meta])* $vis:vis $name:ident, $t:ty, $init:expr) => {
        #[cfg(all(windows, target_env = "gnu"))]
        $(#[$attr])*
        $vis static $name: $crate::hot_local::FastLocal<$t> = {
            fn init() -> $t {
                $init
            }
            $crate::hot_local::FastLocal::new(init)
        };
    };
}
pub(crate) use hot_local;

/// A thread-local in a Win32 TLS index of its own ([`hot_local!`] on the GNU
/// target). Built on every Windows target so its test runs with the others;
/// only the GNU target's code uses it.
#[cfg(windows)]
#[cfg_attr(not(target_env = "gnu"), allow(dead_code))]
pub(crate) struct FastLocal<T: 'static> {
    /// The TLS index plus one (0: not allocated yet).
    index: std::sync::atomic::AtomicU32,
    init: fn() -> T,
}

// SAFETY: each thread reaches only the value it made itself (its own TLS
// slot); the index and the function are shared and immutable once set.
#[cfg(windows)]
unsafe impl<T: 'static> Sync for FastLocal<T> {}

#[cfg(windows)]
#[cfg_attr(not(target_env = "gnu"), allow(dead_code))]
impl<T: 'static> FastLocal<T> {
    pub(crate) const fn new(init: fn() -> T) -> Self {
        Self { index: std::sync::atomic::AtomicU32::new(0), init }
    }

    #[inline]
    fn index(&self) -> u32 {
        match self.index.load(std::sync::atomic::Ordering::Acquire) {
            0 => self.allocate(),
            n => n - 1,
        }
    }

    #[cold]
    fn allocate(&self) -> u32 {
        use std::sync::atomic::Ordering::{AcqRel, Acquire};
        use windows_sys::Win32::System::Threading::{TLS_OUT_OF_INDEXES, TlsAlloc, TlsFree};
        // SAFETY: plain call.
        let index = unsafe { TlsAlloc() };
        assert_ne!(index, TLS_OUT_OF_INDEXES, "no TLS index left for a thread-local");
        match self.index.compare_exchange(0, index + 1, AcqRel, Acquire) {
            Ok(_) => index,
            Err(won) => {
                // Another thread allocated one first: that one is the variable's.
                // SAFETY: ours, never handed out.
                unsafe { TlsFree(index) };
                won - 1
            }
        }
    }

    /// As `LocalKey::with`: this thread's value, made on its first use.
    #[inline]
    pub(crate) fn with<R>(&'static self, f: impl FnOnce(&T) -> R) -> R {
        use windows_sys::Win32::System::Threading::{TlsGetValue, TlsSetValue};
        let index = self.index();
        // SAFETY: an index of ours; the slot holds null or this thread's
        // value, leaked from a Box below and never freed.
        let mut value = unsafe { TlsGetValue(index) }.cast::<T>().cast_const();
        if value.is_null() {
            let made = Box::into_raw(Box::new((self.init)()));
            // SAFETY: as above.
            unsafe { TlsSetValue(index, made.cast()) };
            value = made;
        }
        // SAFETY: this thread's own value, alive for the thread (never freed).
        f(unsafe { &*value })
    }
}

#[cfg(windows)]
#[cfg_attr(not(target_env = "gnu"), allow(dead_code))]
impl<T: Copy + 'static> FastLocal<std::cell::Cell<T>> {
    pub(crate) fn get(&'static self) -> T {
        self.with(std::cell::Cell::get)
    }
    pub(crate) fn set(&'static self, value: T) {
        self.with(|c| c.set(value));
    }
}

#[cfg(windows)]
#[cfg_attr(not(target_env = "gnu"), allow(dead_code))]
impl<T: 'static> FastLocal<std::cell::Cell<T>> {
    pub(crate) fn replace(&'static self, value: T) -> T {
        self.with(|c| c.replace(value))
    }
    pub(crate) fn take(&'static self) -> T
    where
        T: Default,
    {
        self.with(std::cell::Cell::take)
    }
}

#[cfg(windows)]
#[cfg_attr(not(target_env = "gnu"), allow(dead_code))]
impl<T: 'static> FastLocal<std::cell::RefCell<T>> {
    pub(crate) fn with_borrow<R>(&'static self, f: impl FnOnce(&T) -> R) -> R {
        self.with(|c| f(&c.borrow()))
    }
    pub(crate) fn with_borrow_mut<R>(&'static self, f: impl FnOnce(&mut T) -> R) -> R {
        self.with(|c| f(&mut c.borrow_mut()))
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::FastLocal;
    use std::cell::{Cell, RefCell};

    static COUNT: FastLocal<Cell<u32>> = FastLocal::new(|| Cell::new(7));
    static LIST: FastLocal<RefCell<Vec<u32>>> = FastLocal::new(|| RefCell::new(Vec::new()));

    /// Each thread has its own value, made from the initializer on its first
    /// use, and keeps it between uses.
    #[test]
    fn each_thread_has_its_own_value() {
        COUNT.set(COUNT.get() + 1);
        LIST.with_borrow_mut(|l| l.push(1));
        let other = std::thread::spawn(|| {
            let fresh = COUNT.get();
            COUNT.set(100);
            LIST.with_borrow_mut(|l| l.push(2));
            (fresh, COUNT.get(), LIST.with_borrow(Vec::clone))
        })
        .join()
        .unwrap();
        assert_eq!(other, (7, 100, vec![2]));
        assert_eq!(COUNT.get(), 8);
        assert_eq!(COUNT.replace(3), 8);
        assert_eq!(LIST.with_borrow(Vec::clone), vec![1]);
    }

    hot_local! {
        /// Through the macro, both kinds of initializer.
        static KEPT: Cell<u32> = const { Cell::new(5) };
        static MADE: RefCell<String> = RefCell::new(String::from("a"));
    }

    #[test]
    fn the_macro_reads_as_thread_local() {
        KEPT.set(KEPT.get() + 1);
        MADE.with_borrow_mut(|s| s.push('b'));
        assert_eq!(KEPT.get(), 6);
        assert_eq!(MADE.with_borrow(String::clone), "ab");
    }
}
