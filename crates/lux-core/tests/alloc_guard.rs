//! Integration test with `RtGuardAlloc` installed as the global allocator.

use lux_core::rt::alloc::{guard_is_installed, thread_violations, total_violations};
use lux_core::rt::{FixedRing, RtGuardAlloc, RtSection, RtUnchecked};

#[global_allocator]
static GLOBAL: RtGuardAlloc = RtGuardAlloc::system();

#[test]
fn guard_is_active() {
    assert!(guard_is_installed());
}

#[test]
fn counts_allocations_inside_sections_only() {
    let before = thread_violations();
    let v = vec![0u8; 64]; // outside: fine
    {
        let s = RtSection::enter();
        let w = std::hint::black_box(vec![1u8; 32]); // alloc: violation
        drop(w); // dealloc: violation
        assert_eq!(s.violations(), 2);
    }
    drop(v);
    assert_eq!(thread_violations() - before, 2);
    assert!(total_violations() >= 2);
}

#[test]
fn rt_safe_code_has_zero_violations() {
    let mut ring: FixedRing<u64, 128> = FixedRing::new();
    let mut buf = vec![0f32; 1024];
    let s = RtSection::enter();
    for i in 0..10_000u64 {
        let _ = ring.push_overwrite(i);
        buf[(i % 1024) as usize] += 1.0;
    }
    lux_core::rt_log!(Info, "no alloc {}", 1u8); // queue uninitialised → dropped, no alloc
    assert_eq!(s.violations(), 0);
}

#[test]
fn unchecked_exempts() {
    let s = RtSection::enter();
    {
        let _u = RtUnchecked::enter();
        // RT-AUDIT: test of the escape hatch itself.
        drop(std::hint::black_box(Box::new(5u32)));
    }
    assert_eq!(s.violations(), 0);
}

#[test]
fn macro_section() {
    let n = lux_core::rt_section!({
        let x = std::hint::black_box(Box::new(1u8));
        *x
    });
    assert_eq!(n, 1);
}
