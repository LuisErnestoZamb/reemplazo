//! Loading a driver (drivers#15), as far as it needs no hardware: the interface
//! that the driver protocol fixes ([`abi`]), whether a module may be
//! loaded and what goes where ([`module`]), and what a driver holds and how it
//! all comes back ([`resources`], [`lifecycle`]).
//!
//! A driver is compiled against [`abi`] too, so this crate has no dependencies.

#![no_std]
#![forbid(unsafe_code)]

pub mod abi;
pub mod config;
pub mod lifecycle;
pub mod module;
pub mod resources;
