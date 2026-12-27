//! In what order a driver starts, ends and gives everything back. The kernel
//! and the tests each bring their own [`Host`].

use crate::resources::Resource;

/// Whoever runs one driver. While the driver runs it asks for resources, so
/// nothing here is borrowed for changing.
pub trait Host {
    fn call_start(&self) -> i32;
    fn call_stop(&self);
    /// The device must not write to memory nor interrupt from now on, whatever
    /// the driver left it doing.
    fn silence(&self);
    /// One of the resources that the driver still has, which is then no longer
    /// its own.
    fn take(&self) -> Option<Resource>;
    fn give_back(&self, resource: Resource);
}

/// Start the driver. If it says that it failed, it has nothing afterwards, and
/// its answer comes back.
pub fn start(host: &impl Host) -> Result<(), i32> {
    match host.call_start() {
        0 => Ok(()),
        failed => {
            release(host);
            Err(failed)
        }
    }
}

/// Stop a driver that started.
pub fn stop(host: &impl Host) {
    host.call_stop();
    release(host);
}

/// First the device, and then the memory that it may be writing to.
fn release(host: &impl Host) {
    host.silence();
    while let Some(resource) = host.take() {
        host.give_back(resource);
    }
}
