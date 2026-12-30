//! What a provider's refusals mean, in one place for every app and for core.

/// Its one connection is taken: waiting helps, and another of its streams doesn't.
pub fn taken(status: u16) -> bool {
    matches!(status, 429 | 503 | 509) || own(status)
}

/// Codes no standard has, which IPTV providers answer with. What each means is a guess: 460 came once, to a computer
/// away from home. So they are waited for only as long as a closed stream is usually counted, and then shown.
pub fn own(status: u16) -> bool {
    matches!(status, 456 | 458 | 460)
}
