//! COMP-001-c (#108): the clock on a kernel whose vDSO has none in it, as StormKernel's with its
//! random module. The process takes the names out of its own copy of the vDSO first.
//!
//! One test in a file of its own: rustix looks at the vDSO once in a process.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs::{File, OpenOptions};
use std::os::unix::fs::FileExt as _;
use std::time::Duration;

use rustix::time::{ClockId, clock_gettime};
use smithay::utils::{Clock, Monotonic};

/// The functions rustix insists on. The names before them, `__vdso_` or `__kernel_`, stay.
const NAMES: [&[u8]; 2] = [b"clock_gettime", b"getcpu"];

fn places(image: &[u8], name: &[u8]) -> Vec<usize> {
    let windows = image.windows(name.len()).enumerate();
    windows
        .filter(|(_, w)| *w == name)
        .map(|(i, _)| i)
        .collect()
}

/// The vDSO's address and what is in it.
fn vdso(memory: &File) -> (u64, Vec<u8>) {
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
    let line = maps.lines().find(|l| l.ends_with("[vdso]"));
    let range = line.expect("a vDSO").split(' ').next().unwrap();
    let (from, to) = range.split_once('-').unwrap();
    let [from, to] = [from, to].map(|a| u64::from_str_radix(a, 16).unwrap());
    let mut image = vec![0; (to - from) as usize];
    memory.read_exact_at(&mut image, from).unwrap();
    (from, image)
}

/// Seconds since the start, by the kernel's own account.
fn uptime() -> f64 {
    let text = std::fs::read_to_string("/proc/uptime").unwrap();
    text.split(' ').next().unwrap().parse().unwrap()
}

#[test]
fn comp_001_c_a_vdso_without_a_clock() {
    let memory = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/proc/self/mem")
        .unwrap();
    let (start, image) = vdso(&memory);
    assert!(!places(&image, NAMES[0]).is_empty(), "Linux has a clock");
    for name in NAMES {
        for at in places(&image, name) {
            memory.write_all_at(b"x", start + at as u64).unwrap();
        }
    }
    let (_, image) = vdso(&memory);
    for name in NAMES {
        assert!(places(&image, name).is_empty());
    }

    // As input reads it.
    let input = clock_gettime(ClockId::Monotonic);
    let input = Duration::new(input.tv_sec as u64, input.tv_nsec as u32);
    // As Smithay does when a drag starts.
    let drag = Duration::from(Clock::<Monotonic>::new().now());
    assert!(drag >= input);
    // Not a zero, and the clock that was asked for.
    assert!((uptime() - drag.as_secs_f64()).abs() < 5.0, "{drag:?}");
}
