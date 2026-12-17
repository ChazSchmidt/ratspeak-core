//! Ratspeak Core's host as `libratspeak_host.so`, loaded only by the
//! network service's `:network` process. Elsewhere the crate holds just the
//! boundary policy, so its tests run on any host.

mod policy;

#[cfg(target_os = "android")]
mod android;

// Freed memory is wiped, so secrets the host handled never outlive their use.
#[cfg(target_os = "android")]
#[global_allocator]
static ALLOCATOR: ratspeak_common::alloc::ZeroizingAllocator =
    ratspeak_common::alloc::ZeroizingAllocator(std::alloc::System);
