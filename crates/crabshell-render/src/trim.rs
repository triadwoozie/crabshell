//! Returning freed allocator pages to the OS on Linux glibc.
//!
//! This module holds the single maintainer-approved `unsafe` FFI exception
//! in Crabshell outside `wayland-scanner`'s generated bindings: calling
//! glibc's `malloc_trim(0)` after closing the GPU renderer or evicting large
//! idle images so freed Vulkan and decoder heap arenas are released back to
//! the kernel instead of staying resident in RSS.

/// Asks glibc to return unused heap pages to the OS. No-op on non-glibc
/// targets.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[allow(unsafe_code)]
pub(crate) fn heap() {
  unsafe extern "C" {
    fn malloc_trim(pad: usize) -> std::ffi::c_int;
  }
  // SAFETY: `malloc_trim(0)` is a thread-safe glibc C function that takes a
  // plain `usize` padding value and touches no Rust references.
  unsafe {
    let _ = malloc_trim(0);
  }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub(crate) fn heap() {}
