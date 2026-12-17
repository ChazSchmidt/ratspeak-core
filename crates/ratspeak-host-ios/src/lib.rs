//! Ratspeak Core's host as `libratspeak_host_ios.a`, which the iOS packet
//! tunnel links and drives through the C ABI in `include/ratspeak_host_ios.h`.
//! Elsewhere the crate holds the boundary policy, and its tests run the
//! tunnel's glue for apps against a real host.

mod policy;

#[cfg(any(target_os = "ios", test))]
mod bridge;

#[cfg(any(target_os = "ios", test))]
mod clients;

#[cfg(target_os = "ios")]
mod ios;

// Freed memory is wiped, so secrets the host handled never outlive their use.
#[cfg(target_os = "ios")]
#[global_allocator]
static ALLOCATOR: ratspeak_common::alloc::ZeroizingAllocator =
    ratspeak_common::alloc::ZeroizingAllocator(std::alloc::System);
