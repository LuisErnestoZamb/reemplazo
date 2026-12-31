//! The network sockets of the kernel, without a fixed number of them (issue
//! #87): the set that smoltcp works on ([`Set`]), and which program has which of
//! its sockets ([`programs`]).
//!
//! smoltcp keeps its sockets in a slice that somebody lends it. Here that slice
//! is moved to a larger one when it is full. Its memory and the buffers are page
//! frames and not the kernel's heap, because a full heap ends the kernel. The
//! hardware stays outside: the kernel gives [`Memory`].

#![cfg_attr(not(test), no_std)]

use core::mem;
use core::ops::{Deref, DerefMut};
use core::ptr::NonNull;

use smoltcp::iface::{SocketHandle, SocketSet, SocketStorage};
use smoltcp::socket::{AnySocket, Socket, tcp};

pub mod programs;

/// Bytes in one frame.
pub const FRAME: usize = 4096;

/// What a TCP socket receives before its program reads it. It caps a download at
/// one buffer per round trip, and stays below what the NIC rings hold between two
/// polls.
pub const RECEIVE: usize = 16 * 1024;
/// What it was given to send and the other end does not have yet.
pub const SEND: usize = 4 * 1024;
/// The buffers of one TCP socket, in one piece.
pub const TCP_FRAMES: usize = (RECEIVE + SEND).div_ceil(FRAME);

type Storage = SocketStorage<'static>;
const _: () = assert!(align_of::<Storage>() <= FRAME);

/// For whom memory is taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Whose {
    /// A program asked for it, so the kernel's reserve is not for this.
    Program,
    Kernel,
}

/// Page frames.
///
/// # Safety
/// What `take` returns is `frames` times [`FRAME`] bytes in one piece, aligned to
/// a frame, readable and writable, and nobody else uses it until `give_back`.
pub unsafe trait Memory {
    fn take(&self, frames: usize, whose: Whose) -> Option<NonNull<u8>>;

    /// # Safety
    /// `at` is from `take` with the same `frames`, it has not been given back, and
    /// nothing refers into it any more.
    unsafe fn give_back(&self, at: NonNull<u8>, frames: usize);
}

/// A TCP socket of a [`Set`] with buffers of its own. It goes back with
/// [`Set::remove_tcp`]; dropping it leaves the socket where it is for good.
#[derive(Debug)]
#[must_use]
pub struct Tcp {
    handle: SocketHandle,
    buffers: NonNull<u8>,
}

impl Tcp {
    pub fn handle(&self) -> SocketHandle {
        self.handle
    }
}

/// A `SocketSet` that grows. It reads as one, except that only the methods here
/// add and remove sockets.
///
/// A [`SocketHandle`] is the index of the socket. The sockets are moved in the
/// order of their index, each to the same index, so every handle stays good.
pub struct Set<M> {
    /// It has the only reference into `places`, except while the sockets move.
    sockets: SocketSet<'static>,
    /// The places that need no frames, for a machine with few connections.
    first: NonNull<[Storage]>,
    places: NonNull<[Storage]>,
    /// Of `places`; 0 while it is `first`.
    frames: usize,
    /// How many places have a socket.
    used: usize,
    memory: M,
}

impl<M: Memory> Set<M> {
    /// Without sockets, on `first` until it is full.
    pub fn new(first: &'static mut [Storage], memory: M) -> Self {
        let first = NonNull::from(first);
        Self {
            // SAFETY: made from the exclusive `'static` borrow that this function
            // was given, and nothing else is derived from it.
            sockets: SocketSet::new(unsafe { &mut *first.as_ptr() }),
            first,
            places: first,
            frames: 0,
            used: 0,
            memory,
        }
    }

    /// `None`: there is no memory, and nothing changed.
    pub fn add<T: AnySocket<'static>>(&mut self, socket: T, whose: Whose) -> Option<SocketHandle> {
        // The set panics without a free place.
        if self.used == self.places.len() && !self.grow(whose) {
            return None;
        }
        self.used += 1;
        Some(self.sockets.add(socket))
    }

    /// Take a socket out. The memory of its buffers is the caller's business.
    pub fn remove(&mut self, handle: SocketHandle) -> Socket<'static> {
        let socket = self.sockets.remove(handle);
        self.used -= 1;
        self.shrink();
        socket
    }

    /// Take a socket out and put the one that `make` returns in the set. It always
    /// fits, but it can get another handle.
    pub fn replace<T: AnySocket<'static>>(
        &mut self,
        handle: SocketHandle,
        make: impl FnOnce() -> T,
    ) -> SocketHandle {
        // The old one ends first: the new one may use its buffers.
        _ = self.sockets.remove(handle);
        self.sockets.add(make())
    }

    /// A closed TCP socket. `None`: there is no memory, and nothing changed.
    pub fn add_tcp(&mut self, whose: Whose) -> Option<Tcp> {
        let buffers = self.memory.take(TCP_FRAMES, whose)?;
        // SAFETY: new memory of that many bytes, so the two halves are exclusive
        // and do not overlap; it is given a value here. They live until
        // `remove_tcp`, which drops the socket that has them first.
        let (receive, send) = unsafe {
            buffers.write_bytes(0, RECEIVE + SEND);
            (
                core::slice::from_raw_parts_mut(buffers.as_ptr(), RECEIVE),
                core::slice::from_raw_parts_mut(buffers.as_ptr().add(RECEIVE), SEND),
            )
        };
        let socket = tcp::Socket::new(
            tcp::SocketBuffer::new(receive),
            tcp::SocketBuffer::new(send),
        );
        let Some(handle) = self.add(socket, whose) else {
            // SAFETY: from `take` above, and `add` dropped the socket.
            unsafe { self.memory.give_back(buffers, TCP_FRAMES) };
            return None;
        };
        Some(Tcp { handle, buffers })
    }

    /// Forget a socket at once and give its buffers back. Whoever wants the other
    /// end to hear of it aborts it and polls first.
    pub fn remove_tcp(&mut self, tcp: Tcp) {
        _ = self.remove(tcp.handle);
        // SAFETY: from `take` in `add_tcp`, and `Tcp` is not `Clone`, so this is
        // the first time. The socket, which had the only references, is dropped.
        unsafe { self.memory.give_back(tcp.buffers, TCP_FRAMES) };
    }

    /// Sockets that there is room for without more memory, used places included.
    pub fn places(&self) -> usize {
        self.places.len()
    }

    /// Twice as many places, so it seldom has to move, or without so much memory
    /// in one piece, one frame more.
    fn grow(&mut self, whose: Whose) -> bool {
        let each = size_of::<Storage>();
        let places = self.places.len();
        [places * 2, places + 1].into_iter().any(|wanted| {
            let frames = (wanted * each).div_ceil(FRAME);
            let Some(at) = self.memory.take(frames, whose) else {
                return false;
            };
            let new = NonNull::slice_from_raw_parts(at.cast::<Storage>(), frames * FRAME / each);
            for index in 0..new.len() {
                // SAFETY: new memory for that many places, aligned to a frame,
                // which is enough (asserted above).
                unsafe { at.cast::<Storage>().add(index).write(Storage::EMPTY) };
            }
            self.move_to(new, frames);
            true
        })
    }

    /// Go back to the first places as soon as all sockets fit there.
    fn shrink(&mut self) {
        let first = self.first.len();
        if self.frames == 0 || self.used > first {
            return;
        }
        self.sockets = SocketSet::new(&mut [][..]);
        // SAFETY: the set that had the reference into `places` was dropped just
        // now, and this one ends before `places` is used again.
        let places = unsafe { &mut *self.places.as_ptr() };
        let fits = SocketSet::new(&mut places[first..]).iter().next().is_none();
        if fits {
            self.move_to(self.first, 0);
        } else {
            // SAFETY: as above; the set is the only user again.
            self.sockets = SocketSet::new(unsafe { &mut *self.places.as_ptr() });
        }
    }

    /// Move every socket to the same index in `new`, which is empty, has `frames`
    /// and is long enough. The old places are given back.
    fn move_to(&mut self, new: NonNull<[Storage]>, frames: usize) {
        self.sockets = SocketSet::new(&mut [][..]);
        // SAFETY: the set that had the reference into `places` was dropped just
        // now. `new` is not `places`: it is new memory, or `first` when `places`
        // has frames. So both are exclusive, and both hold initialized places.
        let (from, to) = unsafe { (&mut *self.places.as_ptr(), &mut *new.as_ptr()) };
        for (from, to) in from.iter_mut().zip(to) {
            *to = mem::take(from);
        }
        if self.frames > 0 {
            // SAFETY: from `take` in `grow` with this many frames. Every place in
            // it is empty, and the last reference was `from`.
            unsafe { self.memory.give_back(self.places.cast(), self.frames) };
        }
        self.places = new;
        self.frames = frames;
        // SAFETY: `to` is not used after this, so the set has the only reference.
        self.sockets = SocketSet::new(unsafe { &mut *new.as_ptr() });
    }
}

impl<M> Deref for Set<M> {
    type Target = SocketSet<'static>;

    fn deref(&self) -> &Self::Target {
        &self.sockets
    }
}

impl<M> DerefMut for Set<M> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.sockets
    }
}

#[cfg(test)]
mod tests;
