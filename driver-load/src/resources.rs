//! What one driver has of the kernel's.

/// How many things a driver may have at a time, and how much memory.
pub const MAX_HELD: usize = 64;
pub const MEMORY_CAP: usize = 4 << 20;
pub const DMA_CAP: usize = 4 << 20;
pub const PAGE: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resource {
    /// Events for the device's interrupt line.
    Interrupt(u8),
    /// The registers behind a base address.
    Registers(u8),
    /// From `alloc`.
    Memory {
        at: usize,
        size: usize,
        align: usize,
    },
    /// From `dma_alloc`, in whole pages.
    Dma { at: usize, pages: usize },
}

/// Why a driver does not get something.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    TooMany,
    TooMuchMemory,
}

pub struct Ledger {
    held: [Option<Resource>; MAX_HELD],
    memory: usize,
    dma: usize,
}

impl Default for Ledger {
    fn default() -> Self {
        Self::new()
    }
}

impl Ledger {
    pub const fn new() -> Self {
        Self {
            held: [None; MAX_HELD],
            memory: 0,
            dma: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.held.iter().flatten().count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn has(&self, resource: Resource) -> bool {
        self.held.contains(&Some(resource))
    }

    /// The driver has `resource` from now on. When this refuses, whoever made
    /// it has to give it back.
    pub fn add(&mut self, resource: Resource) -> Result<(), Refused> {
        let more = |sum: usize, size: usize, cap: usize| {
            let sum = sum.checked_add(size).filter(|&sum| sum <= cap);
            sum.ok_or(Refused::TooMuchMemory)
        };
        let (memory, dma) = match resource {
            Resource::Memory { size, .. } => (more(self.memory, size, MEMORY_CAP)?, self.dma),
            Resource::Dma { pages, .. } => {
                let size = pages.checked_mul(PAGE).ok_or(Refused::TooMuchMemory)?;
                (self.memory, more(self.dma, size, DMA_CAP)?)
            }
            Resource::Interrupt(_) | Resource::Registers(_) => (self.memory, self.dma),
        };
        let place = self.held.iter_mut().find(|place| place.is_none());
        *place.ok_or(Refused::TooMany)? = Some(resource);
        (self.memory, self.dma) = (memory, dma);
        Ok(())
    }

    /// The memory from `alloc` at this address, if it is the driver's. It is
    /// not any more.
    pub fn take_memory(&mut self, address: usize) -> Option<Resource> {
        self.take_where(|held| matches!(held, Resource::Memory { at, .. } if *at == address))
    }

    /// The same from `dma_alloc`.
    pub fn take_dma(&mut self, address: usize) -> Option<Resource> {
        self.take_where(|held| matches!(held, Resource::Dma { at, .. } if *at == address))
    }

    /// Whatever is left, the interrupt first.
    pub fn take(&mut self) -> Option<Resource> {
        self.take_where(|held| matches!(held, Resource::Interrupt(_)))
            .or_else(|| self.take_where(|_| true))
    }

    fn take_where(&mut self, is_it: impl Fn(&Resource) -> bool) -> Option<Resource> {
        let mut places = self.held.iter_mut();
        let taken = places
            .find(|place| place.as_ref().is_some_and(&is_it))?
            .take()?;
        match taken {
            Resource::Memory { size, .. } => self.memory -= size,
            Resource::Dma { pages, .. } => self.dma -= pages * PAGE,
            Resource::Interrupt(_) | Resource::Registers(_) => {}
        }
        Some(taken)
    }
}
