//! Device requests (`ioctl`) with plain numbers in and out, for the kernel interfaces the Rust
//! seat and input devices use (ADR-0012): `linux/vt.h`, `linux/kd.h` and `linux/input.h`.

use std::os::fd::AsFd;

use rustix::ioctl::{Direction, Ioctl, IoctlOutput, Opcode, opcode};

/// Arrays of integers: any bytes the kernel writes are a value.
mod plain {
    pub trait Plain {}
    impl<const N: usize> Plain for [u8; N] {}
    impl<const N: usize> Plain for [u16; N] {}
    impl<const N: usize> Plain for [i32; N] {}
}

/// A request whose argument is memory the kernel reads or writes.
struct Memory<'a, T> {
    opcode: Opcode,
    value: &'a mut T,
}

// SAFETY: the pointer is to a whole, exclusively borrowed `T`, and `T` is an array of integers
// (`plain::Plain`), valid whatever the kernel writes. That the kernel writes no more than `T` is the
// callers' part, below: each request's size is `T`'s, or fixed by the kernel's headers.
#[allow(unsafe_code)]
unsafe impl<T: plain::Plain> Ioctl for Memory<'_, T> {
    type Output = ();
    const IS_MUTATING: bool = true;

    fn opcode(&self) -> Opcode {
        self.opcode
    }

    fn as_ptr(&mut self) -> *mut std::ffi::c_void {
        std::ptr::from_mut(self.value).cast()
    }

    unsafe fn output_from_ptr(
        _: IoctlOutput,
        _: *mut std::ffi::c_void,
    ) -> rustix::io::Result<Self::Output> {
        Ok(())
    }
}

/// A request whose argument is a number.
struct Number {
    opcode: Opcode,
    value: usize,
}

// SAFETY: the argument is a number, which the kernel does not follow as a pointer for the requests
// made with it, below.
#[allow(unsafe_code)]
unsafe impl Ioctl for Number {
    type Output = ();
    const IS_MUTATING: bool = false;

    fn opcode(&self) -> Opcode {
        self.opcode
    }

    fn as_ptr(&mut self) -> *mut std::ffi::c_void {
        std::ptr::without_provenance_mut(self.value)
    }

    unsafe fn output_from_ptr(
        _: IoctlOutput,
        _: *mut std::ffi::c_void,
    ) -> rustix::io::Result<Self::Output> {
        Ok(())
    }
}

/// Requests to a virtual terminal.
pub mod vt {
    use super::*;

    /// How a terminal is switched (`struct vt_mode`): by the kernel alone, or with signals to a
    /// process that agrees to it.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Switching {
        Kernel,
        Signals { release: i32, acquire: i32 },
    }

    /// What a terminal shows (`KDSETMODE`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Shows {
        Text = 0,
        Graphics = 1,
    }

    /// The keyboard mode in which the terminal gets no keys (`K_OFF`).
    pub const KEYBOARD_OFF: i32 = 4;

    /// The answers to a request to switch (`VT_RELDISP`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Answer {
        /// The terminal may be left.
        Leave = 1,
        /// The terminal was taken.
        Taken = 2,
    }

    fn number(fd: impl AsFd, opcode: Opcode, value: usize) -> std::io::Result<()> {
        // SAFETY: only for `linux/vt.h` and `linux/kd.h` requests that take a number, below.
        #[allow(unsafe_code)]
        unsafe {
            rustix::ioctl::ioctl(fd, Number { opcode, value })
        }?;
        Ok(())
    }

    fn memory<T: plain::Plain>(fd: impl AsFd, opcode: Opcode, value: &mut T) -> std::io::Result<()> {
        // SAFETY: only for the requests below, each with the structure `linux/vt.h` and
        // `linux/kd.h` give it, as an array of the same size.
        #[allow(unsafe_code)]
        unsafe {
            rustix::ioctl::ioctl(fd, Memory { opcode, value })
        }?;
        Ok(())
    }

    /// The number of the terminal shown now (`VT_GETSTATE`).
    pub fn active(fd: impl AsFd) -> std::io::Result<i32> {
        // struct vt_stat: v_active, v_signal, v_state.
        let mut stat = [0u16; 3];
        memory(fd, 0x5603, &mut stat)?;
        Ok(i32::from(stat[0]))
    }

    /// Say how the terminal is switched (`VT_SETMODE`).
    pub fn set_switching(fd: impl AsFd, how: Switching) -> std::io::Result<()> {
        memory(fd, 0x5602, &mut switching_bytes(how))
    }

    /// `struct vt_mode`: mode and waitv, a byte each, then three signals of two bytes.
    pub(super) fn switching_bytes(how: Switching) -> [u8; 8] {
        let mut mode = [0u8; 8];
        if let Switching::Signals { release, acquire } = how {
            mode[0] = 1; // VT_PROCESS
            mode[2..4].copy_from_slice(&(release as i16).to_ne_bytes());
            mode[4..6].copy_from_slice(&(acquire as i16).to_ne_bytes());
        }
        mode
    }

    /// Answer a request to switch (`VT_RELDISP`).
    pub fn answer(fd: impl AsFd, answer: Answer) -> std::io::Result<()> {
        number(fd, 0x5605, answer as usize)
    }

    /// Go to terminal `n` (`VT_ACTIVATE`).
    pub fn activate(fd: impl AsFd, n: i32) -> std::io::Result<()> {
        let n = usize::try_from(n).map_err(|_| std::io::ErrorKind::InvalidInput)?;
        number(fd, 0x5606, n)
    }

    /// Have the terminal show its text or leave the display alone (`KDSETMODE`).
    pub fn show(fd: impl AsFd, what: Shows) -> std::io::Result<()> {
        number(fd, 0x4b3a, what as usize)
    }

    /// The terminal's keyboard mode (`KDGKBMODE`).
    pub fn keyboard_mode(fd: impl AsFd) -> std::io::Result<i32> {
        let mut mode = [0i32; 1];
        memory(fd, 0x4b44, &mut mode)?;
        Ok(mode[0])
    }

    /// Set the terminal's keyboard mode (`KDSKBMODE`).
    pub fn set_keyboard_mode(fd: impl AsFd, mode: i32) -> std::io::Result<()> {
        let mode = usize::try_from(mode).map_err(|_| std::io::ErrorKind::InvalidInput)?;
        number(fd, 0x4b45, mode)
    }
}

/// Requests to an input device.
pub mod evdev {
    use super::*;

    /// The fingers a touch device may report at once, as far as this is read.
    pub const SLOTS: usize = 64;

    /// `struct input_absinfo`.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct Axis {
        pub value: i32,
        pub min: i32,
        pub max: i32,
        /// Units a millimetre, 0 where it is not known.
        pub resolution: i32,
    }

    /// Request `number` of the input devices' (`'E'`), for as many bytes as `value` has: the
    /// kernel fills no more than the size in the request.
    fn read<T: plain::Plain>(fd: impl AsFd, number: u8, value: &mut T) -> std::io::Result<()> {
        let opcode = opcode::from_components(Direction::Read, b'E', number, size_of::<T>());
        // SAFETY: the kernel writes at most the size in the request, which is `T`'s.
        #[allow(unsafe_code)]
        unsafe {
            rustix::ioctl::ioctl(fd, Memory { opcode, value })
        }?;
        Ok(())
    }

    /// The device's name (`EVIOCGNAME`).
    pub fn name(fd: impl AsFd) -> std::io::Result<String> {
        let mut name = [0u8; 256];
        read(fd, 0x06, &mut name)?;
        let end = name.iter().position(|b| *b == 0).unwrap_or(name.len());
        Ok(String::from_utf8_lossy(&name[..end]).into_owned())
    }

    /// What kind of device it is (`EVIOCGPROP`), a bit each.
    pub fn properties(fd: impl AsFd) -> std::io::Result<[u8; 4]> {
        let mut bits = [0u8; 4];
        read(fd, 0x09, &mut bits)?;
        Ok(bits)
    }

    /// The codes of event type `kind` the device has (`EVIOCGBIT`), a bit each.
    pub fn codes(fd: impl AsFd, kind: u8) -> std::io::Result<[u8; 96]> {
        let mut bits = [0u8; 96];
        read(fd, 0x20 + kind, &mut bits)?;
        Ok(bits)
    }

    /// The keys that are down (`EVIOCGKEY`), a bit each.
    pub fn keys_down(fd: impl AsFd) -> std::io::Result<[u8; 96]> {
        let mut bits = [0u8; 96];
        read(fd, 0x18, &mut bits)?;
        Ok(bits)
    }

    /// Absolute axis `code` (`EVIOCGABS`).
    pub fn axis(fd: impl AsFd, code: u8) -> std::io::Result<Axis> {
        // value, minimum, maximum, fuzz, flat, resolution.
        let mut info = [0i32; 6];
        read(fd, 0x40 + code, &mut info)?;
        Ok(Axis {
            value: info[0],
            min: info[1],
            max: info[2],
            resolution: info[5],
        })
    }

    /// What each finger's slot holds for axis `code` (`EVIOCGMTSLOTS`).
    pub fn slots(fd: impl AsFd, code: u16) -> std::io::Result<[i32; SLOTS]> {
        // The axis asked for, then a value for each slot.
        let mut request = [0i32; SLOTS + 1];
        request[0] = i32::from(code);
        read(fd, 0x0a, &mut request)?;
        let mut values = [0; SLOTS];
        values.copy_from_slice(&request[1..]);
        Ok(values)
    }

    /// Have the device's events carry the monotonic clock's time (`EVIOCSCLOCKID`).
    pub fn use_monotonic_clock(fd: impl AsFd) -> std::io::Result<()> {
        let mut clock = [1i32; 1]; // CLOCK_MONOTONIC
        let opcode = opcode::write::<[i32; 1]>(b'E', 0xa0);
        // SAFETY: the kernel reads one `int`, which the array is.
        #[allow(unsafe_code)]
        unsafe {
            rustix::ioctl::ioctl(
                fd,
                Memory {
                    opcode,
                    value: &mut clock,
                },
            )
        }?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminals_mode_is_laid_out_as_the_kernel_reads_it() {
        assert_eq!(vt::switching_bytes(vt::Switching::Kernel), [0; 8]);
        let mode = vt::switching_bytes(vt::Switching::Signals {
            release: 10,
            acquire: 12,
        });
        assert_eq!(mode[..2], [1, 0]);
        assert_eq!(mode[2..4], 10i16.to_ne_bytes());
        assert_eq!(mode[4..6], 12i16.to_ne_bytes());
    }

    #[test]
    fn what_is_no_terminal_or_input_device_is_an_error() {
        let file = std::fs::File::open("/dev/null").expect("open /dev/null");
        assert!(vt::active(&file).is_err());
        assert!(vt::activate(&file, -1).is_err());
        assert!(evdev::name(&file).is_err());
        assert!(evdev::slots(&file, 0x39).is_err());
    }
}
