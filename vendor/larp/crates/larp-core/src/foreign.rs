//! Sample fields that the title can change without taking our locks.
//!
//! A title store can span several fields. Use one x86-64 load per field without
//! forming a Rust reference or assuming a matching atomic store. Each call must
//! issue its own load, so the assembly is deliberately never marked `pure`.
//! There is no synchronization. Even equal samples can mix updates.

macro_rules! load {
    ($name:ident, $ty:ty, $reg:ident, $instruction:literal) => {
        /// Returns whatever bits the processor reads from the field.
        ///
        /// # Safety
        /// The caller keeps the naturally aligned field at `at` mapped and
        /// readable for this load and must tolerate every result.
        #[inline]
        pub unsafe fn $name(at: usize) -> $ty {
            let value: $ty;
            // SAFETY: the caller supplies a live field of this width. The mov
            // only reads it, leaves flags and stack alone, and all bit patterns
            // are valid for the unsigned output register.
            unsafe {
                core::arch::asm!(
                    $instruction,
                    at = in(reg) at,
                    value = lateout($reg) value,
                    options(nostack, preserves_flags, readonly),
                );
            }
            value
        }
    };
}

load!(byte, u8, reg_byte, "mov {value}, byte ptr [{at}]");
load!(dword, u32, reg, "mov {value:e}, dword ptr [{at}]");
load!(qword, u64, reg, "mov {value}, qword ptr [{at}]");

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering::Relaxed};

    #[test]
    fn aligned_stores_of_the_test_can_mix_between_fields_but_never_within_one() {
        let a = (0x5Au8, 0x1234_5678u32, 0xABCD_EF01_2345_6789u64);
        let b = (!a.0, !a.1, !a.2);
        let flag = AtomicU8::new(a.0);
        let size = AtomicU32::new(a.1);
        let address = AtomicU64::new(a.2);
        // SAFETY: these aligned fields outlive both threads. Only this test's
        // writer is known to store each field in one access of its own width.
        let read = || unsafe {
            (
                byte(flag.as_ptr() as usize),
                dword(size.as_ptr() as usize),
                qword(address.as_ptr() as usize),
            )
        };
        assert_eq!(read(), a);
        let start = Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                start.wait();
                for i in 0..4096 {
                    let (x, y, z) = if i % 2 == 0 { a } else { b };
                    flag.store(x, Relaxed);
                    size.store(y, Relaxed);
                    address.store(z, Relaxed);
                }
            });
            start.wait();
            for _ in 0..4096 {
                let (x, y, z) = read();
                assert!(x == a.0 || x == b.0, "byte {x:#x}");
                assert!(y == a.1 || y == b.1, "dword {y:#x}");
                assert!(z == a.2 || z == b.2, "qword {z:#x}");
            }
        });
        assert_eq!(read(), b);
    }
}
