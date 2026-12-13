//! Random bytes from the operating system, for session tokens and session names.

use std::fs::File;
use std::io::Read;

/// Reads `N` bytes from the kernel's random source. An error means no bytes:
/// the caller must not go on with anything weaker.
pub fn bytes<const N: usize>() -> std::io::Result<[u8; N]> {
    let mut bytes = [0u8; N];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}
