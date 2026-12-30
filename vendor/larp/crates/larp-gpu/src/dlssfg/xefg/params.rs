//! Local MSVC x64 NGX parameter object. No allocator, vendor core or
//! persistent borrowed keys. The provider builds some lookup names on the fly.
use crate::dlss::{LAYOUTS, Map, Params};
use std::ffi::{CStr, c_void};

#[derive(Clone, Copy)]
enum Value {
    Pointer(*const c_void),
    Resource(*mut c_void),
    Signed(i32),
    Unsigned(u32),
    Double(f64),
    Float(f32),
    Wide(u64),
}

#[derive(Clone, Copy)]
struct Entry {
    key: [u8; 64],
    len: usize,
    value: Value,
}

#[repr(C)]
struct Parameters {
    table: *const usize,
    used: usize,
    entries: [Entry; 80],
}

const _: () = {
    assert!(std::mem::offset_of!(Parameters, table) == 0);
    assert!(std::mem::offset_of!(Parameters, used) == size_of::<usize>());
    assert!(size_of::<Params>() == size_of::<usize>());
    assert!(size_of::<usize>() == 8);
};

const FAIL: u32 = 0xbad0_0005;

impl Parameters {
    fn find(&self, key: &[u8]) -> Option<usize> {
        self.entries[..self.used].iter().position(|entry| &entry.key[..entry.len] == key)
    }

    fn put(&mut self, key: &[u8], value: Value) {
        let index = self.find(key).unwrap_or(self.used);
        let Some(entry) = self.entries.get_mut(index) else { return };
        let Some(bytes) = entry.key.get_mut(..key.len()) else { return };
        bytes.copy_from_slice(key);
        entry.len = key.len();
        entry.value = value;
        self.used = self.used.max(index + 1);
    }
}

// SAFETY contract for all overloads: the map is used synchronously by the
// pinned DLL and our own Map on the recording thread. Each call borrows the
// object only for its duration. The name is a C string and Get writes one T.
macro_rules! overload {
    ($set:ident, $get:ident, $variant:ident, $ty:ty) => {
        unsafe extern "C" fn $set(this: *mut Params, name: *const u8, value: $ty) {
            if this.is_null() || name.is_null() { return }
            // SAFETY: the table belongs to Parameters and the name lasts through this call.
            unsafe {
                (*this.cast::<Parameters>()).put(CStr::from_ptr(name.cast()).to_bytes(), Value::$variant(value));
            }
        }

        unsafe extern "C" fn $get(this: *const Params, name: *const u8, out: *mut $ty) -> u32 {
            if this.is_null() || name.is_null() || out.is_null() { return FAIL }
            // SAFETY: only a transient shared borrow and a terminated lookup key.
            let (map, key) = unsafe { (&*this.cast::<Parameters>(), CStr::from_ptr(name.cast()).to_bytes()) };
            match map.find(key).map(|i| map.entries[i].value) {
                Some(Value::$variant(value)) => {
                    // SAFETY: this overload's output points to writable storage for one value.
                    unsafe { out.write(value) };
                    1
                }
                _ => FAIL,
            }
        }
    };
}

overload!(set_ptr, get_ptr, Pointer, *const c_void);
overload!(set_resource, get_resource, Resource, *mut c_void);
overload!(set_i, get_i, Signed, i32);
overload!(set_u, get_u, Unsigned, u32);
overload!(set_double, get_double, Double, f64);
overload!(set_float, get_float, Float, f32);
overload!(set_wide, get_wide, Wide, u64);

unsafe extern "C" fn reset(this: *mut Params) {
    if !this.is_null() {
        // SAFETY: exclusive synchronous access as in the setters.
        unsafe { (*this.cast::<Parameters>()).used = 0 };
    }
}

pub(super) fn with_map<T>(call: impl FnOnce(Map) -> T) -> T {
    // MSVC reverses the eight overloads within each group. Both resource
    // overloads carry opaque pointers. We never dereference them here.
    let table: [*const (); 17] = [
        set_ptr as *const (), set_resource as *const (), set_resource as *const (), set_i as *const (), set_u as *const (),
        set_double as *const (), set_float as *const (), set_wide as *const (),
        get_ptr as *const (), get_resource as *const (), get_resource as *const (), get_i as *const (), get_u as *const (),
        get_double as *const (), get_float as *const (), get_wide as *const (), reset as *const (),
    ];
    let mut object = Parameters {
        table: table.as_ptr().cast(),
        used: 0,
        entries: [Entry { key: [0; 64], len: 0, value: Value::Unsigned(0) }; 80],
    };
    call(Map { params: (&raw mut object).cast(), layout: LAYOUTS[0] })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parameter_overloads_round_trip_and_reset() {
        with_map(|map| {
            let n = c"DLSSG.MultiFrameIndex";
            let name = n.as_ptr().cast();
            let p = map.params;
            map.set_u32(n, 5);
            assert_eq!(map.get_u32(n), Some(5));
            assert_eq!(map.get_i32(n), None);
            map.set_i32(n, -1);
            assert_eq!(map.get_i32(n), Some(-1));
            let mut token = 0u8;
            let ptr = (&raw mut token).cast::<c_void>();
            // SAFETY: live local map, terminated key and matching output types.
            unsafe {
                let mut resource = std::ptr::null_mut();
                map.set_resource(n, ptr);
                assert_eq!(get_resource(p, name, &mut resource), 1);
                assert_eq!(resource, ptr);
                map.set_pointer(n, ptr);
                let mut matrix = std::ptr::null();
                assert_eq!(get_ptr(p, name, &mut matrix), 1);
                assert_eq!(matrix, ptr.cast_const());
                let mut f = 0.0;
                map.set_f32(n, -0.25);
                assert_eq!(get_float(p, name, &mut f), 1);
                assert_eq!(f, -0.25);
                let mut d = 0.0;
                set_double(p, name, 0.125);
                assert_eq!(get_double(p, name, &mut d), 1);
                assert_eq!(d, 0.125);
                let mut u = 0;
                set_wide(p, name, u64::MAX);
                assert_eq!(get_wide(p, name, &mut u), 1);
                assert_eq!(u, u64::MAX);
                reset(p);
                assert_eq!(get_wide(p, name, &mut u), FAIL);
            }
        });
    }
}
