#![forbid(unsafe_code)]

// The native build exercises the same pin and destination checks as the browser.
#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(any(target_arch = "wasm32", test))]
mod peer;
#[cfg(target_arch = "wasm32")]
mod socket;
