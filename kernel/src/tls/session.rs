//! The TLS session of a program's connection, with record buffers of its own, so
//! that there can be as many as there is memory for (issue #87).

use core::mem::size_of;
use core::ptr::{NonNull, addr_of_mut};

use smoltcp::iface::SocketHandle;

use super::{Connection, READ_BUF, Records, Stream, WRITE_BUF, wipe};
use crate::memory::{self, FRAME_SIZE, Frame};
use crate::netstack::Stack;

struct Block {
    /// Its buffers are the two below.
    connection: Option<Connection<'static>>,
    read: [u8; READ_BUF],
    write: [u8; WRITE_BUF],
}

const FRAMES: u64 = (size_of::<Block>() as u64).div_ceil(FRAME_SIZE);
const _: () = assert!(align_of::<Block>() as u64 <= FRAME_SIZE);

/// Page frames with one connection, or room for it. Never a reference to all of
/// the block: the connection has references into it.
pub(crate) struct Session(NonNull<Block>);

impl Session {
    /// Room for a connection. `None`: programs have no memory left.
    pub(crate) fn new() -> Option<Self> {
        let start = memory::alloc_contiguous_for_program(FRAMES)?;
        let at = NonNull::new(start as *mut Block)?;
        // SAFETY: these frames are new and nobody else knows them. They are in one
        // piece, large and aligned enough for a `Block`, and below 4 GiB, which
        // every page table maps for ring 0 at its own address. Every field gets a
        // value here.
        unsafe {
            addr_of_mut!((*at.as_ptr()).connection).write(None);
            addr_of_mut!((*at.as_ptr()).read).write_bytes(0, 1);
            addr_of_mut!((*at.as_ptr()).write).write_bytes(0, 1);
        }
        Some(Self(at))
    }

    /// What [`open_soft`](super::open_soft) needs for the one connection of this
    /// session, over the socket `handle` of `stack`.
    ///
    /// # Safety
    /// `stack` lives as long as the machine runs. While the connection is used
    /// nobody else has a reference to it, except in the waits for the network,
    /// which keep everybody away from the stack ([`crate::netstack::in_use`]).
    pub(crate) unsafe fn transport(
        &mut self,
        stack: *mut Stack,
        handle: SocketHandle,
    ) -> (Stream<'static>, Records) {
        // SAFETY: the block is valid until `Drop`; this only computes addresses.
        let records = unsafe {
            Records {
                read: addr_of_mut!((*self.0.as_ptr()).read),
                write: addr_of_mut!((*self.0.as_ptr()).write),
            }
        };
        (Stream::over(stack, handle), records)
    }

    /// Keep the connection that was made with [`transport`](Self::transport).
    pub(crate) fn set(&mut self, connection: Connection<'static>) {
        *self.slot() = Some(connection);
    }

    pub(crate) fn connection(&mut self) -> Option<&mut Connection<'static>> {
        self.slot().as_mut()
    }

    fn slot(&mut self) -> &mut Option<Connection<'static>> {
        // SAFETY: `new` gave the field a value, and it is not part of the buffers
        // that the connection refers to. `self` is the only way to it.
        unsafe { &mut *addr_of_mut!((*self.0.as_ptr()).connection) }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        *self.slot() = None;
        // SAFETY: the connection, which had the only references to the buffers, was
        // dropped just now. They held what the program sent and received.
        unsafe {
            wipe(&mut *addr_of_mut!((*self.0.as_ptr()).read));
            wipe(&mut *addr_of_mut!((*self.0.as_ptr()).write));
        }
        for index in 0..FRAMES {
            // Of the allocator, from `new`, and nothing refers to them any more.
            if let Some(frame) = Frame::from_phys(self.0.as_ptr() as u64 + index * FRAME_SIZE) {
                memory::free(frame);
            }
        }
    }
}
