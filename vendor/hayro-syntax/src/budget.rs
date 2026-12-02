//! PdfCraft patch: a limit on the stream bytes one thread may decode, for callers that read
//! files they don't trust. Every stream decode passes through [`crate::object::Stream`]'s common
//! decoder, which takes what it produced (or, when it failed, the most it could have produced)
//! off the limit, so forms, shadings, functions, fonts and anything added later share one budget
//! and none has to be counted by hand. The limit only runs down. By default there is none,
//! and viewing and rendering are unchanged. Without the `std` feature there are no thread
//! locals, and so no limit.

#[cfg(feature = "std")]
std::thread_local! {
    static BYTES_LEFT: core::cell::Cell<Option<usize>> = const { core::cell::Cell::new(None) };
    static STREAM_CAP: core::cell::Cell<Option<usize>> = const { core::cell::Cell::new(None) };
    static CAP_HIT: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
}

/// PdfCraft patch: the most one stream decode on this thread may produce (`None`: only the usual
/// per-stream bound). The byte budget above bounds the work; this bounds the memory one decode
/// holds, for callers that must stay inside a memory limit. A decode that reaches it stops there
/// and is recorded (see [`take_stream_cap_hit`]), so the caller can refuse the result instead of
/// using a cut stream. Setting it clears the record.
pub fn set_stream_cap(bytes: Option<usize>) {
    #[cfg(feature = "std")]
    {
        STREAM_CAP.with(|c| c.set(bytes));
        CAP_HIT.with(|h| h.set(false));
    }
    #[cfg(not(feature = "std"))]
    let _ = bytes;
}

/// The limit set by [`set_stream_cap`].
pub fn stream_cap() -> Option<usize> {
    #[cfg(feature = "std")]
    return STREAM_CAP.with(core::cell::Cell::get);
    #[cfg(not(feature = "std"))]
    None
}

/// Whether a decode reached [`set_stream_cap`]'s limit since it was set or last asked; asking
/// clears it.
pub fn take_stream_cap_hit() -> bool {
    #[cfg(feature = "std")]
    return CAP_HIT.with(|h| h.replace(false));
    #[cfg(not(feature = "std"))]
    false
}

pub(crate) fn note_stream_cap_hit() {
    #[cfg(feature = "std")]
    CAP_HIT.with(|h| h.set(true));
}

/// Limit the stream bytes this thread may decode from now on (`None` lifts the limit).
pub fn set_content_byte_budget(bytes: Option<usize>) {
    #[cfg(feature = "std")]
    BYTES_LEFT.with(|b| b.set(bytes));
    #[cfg(not(feature = "std"))]
    let _ = bytes;
}

/// What is left of the limit set by [`set_content_byte_budget`] (`None`: no limit).
pub fn content_byte_budget_left() -> Option<usize> {
    #[cfg(feature = "std")]
    return BYTES_LEFT.with(core::cell::Cell::get);
    #[cfg(not(feature = "std"))]
    None
}

/// Take `len` bytes off the limit, if there is one.
pub fn spend_content_bytes(len: usize) {
    #[cfg(feature = "std")]
    BYTES_LEFT.with(|b| b.set(b.get().map(|left| left.saturating_sub(len))));
    #[cfg(not(feature = "std"))]
    let _ = len;
}
