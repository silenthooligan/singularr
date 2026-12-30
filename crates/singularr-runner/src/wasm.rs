//! What the plugin calls in the WebAssembly: memory for a question, the answer, memory let go.
//! Text goes both ways as JSON.

use crate::step::{Ask, Reply, advance};

/// Memory for a text of `len` bytes.
#[unsafe(no_mangle)]
pub extern "C" fn take(len: usize) -> *mut u8 {
    Box::into_raw(vec![0_u8; len].into_boxed_slice()).cast()
}

/// Let go of memory [`take`] or [`next`] gave.
///
/// # Safety
/// `at` came from [`take`] with this `len`, or from [`next`] with its answer's length and the four
/// bytes before it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn release(at: *mut u8, len: usize) {
    // SAFETY: the caller's promise: the box these two came from.
    drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(at, len)) });
}

/// The answer to a question ([`Ask`]) of `len` bytes at `at`, which this lets go of: its length in
/// four bytes, the least first, then the text ([`Reply`]).
///
/// # Safety
/// `at` came from [`take`] with this `len`, and holds the question.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn next(at: *mut u8, len: usize) -> *mut u8 {
    // SAFETY: the caller's promise: the box `take` gave.
    let text = unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(at, len)) };
    let reply = match serde_json::from_slice::<Ask>(&text) {
        Ok(ask) => advance(&ask),
        Err(err) => Reply::Refused(format!("The run does not read: {err}")),
    };
    let text = serde_json::to_vec(&reply).unwrap_or_default();
    let mut out = (text.len() as u32).to_le_bytes().to_vec();
    out.extend(text);
    Box::into_raw(out.into_boxed_slice()).cast()
}
