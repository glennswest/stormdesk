//! Backend edges. ADR-0003: the only place in the compositor where `unsafe` is allowed, each block
//! with a comment saying why it is sound.

pub mod ioctl;
pub mod shm;
