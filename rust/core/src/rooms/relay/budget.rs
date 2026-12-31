//! What the host's upload can carry: the renditions, best first, with whether each fits in three quarters of the line
//! (the rest is left for the room's own traffic and for a line that dips).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Choice {
    pub id: &'static str,
    pub name: &'static str,
    pub bps: u64,
    pub fits: bool,
}

pub(crate) const LOWER: [(&str, &str, u64); 3] = [("1080", "1080p", 5_000_000), ("720", "720p", 2_500_000), ("480", "480p", 1_000_000)];

/// `original_bps` 0 means the original can't be offered (its picture isn't one a browser may play, or isn't known).
pub(crate) fn advise(upload_bps: u64, original_bps: u64) -> Vec<Choice> {
    let room = upload_bps / 4 * 3;
    let mut out = Vec::new();
    if original_bps > 0 {
        out.push(Choice { id: "orig", name: "Original", bps: original_bps, fits: original_bps <= room });
    }
    for (id, name, bps) in LOWER {
        out.push(Choice { id, name, bps, fits: bps <= room });
    }
    out
}

/// A sensible pair to begin with: the best that fits and the lowest that fits (just the lowest rendition when nothing does).
pub(crate) fn preselect(choices: &[Choice]) -> Vec<&'static str> {
    let fit: Vec<&Choice> = choices.iter().filter(|c| c.fits).collect();
    match (fit.first(), fit.last()) {
        (Some(a), Some(b)) if a.id != b.id => vec![a.id, b.id],
        (Some(a), _) => vec![a.id],
        _ => choices.last().map(|c| vec![c.id]).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_fits_in_three_quarters_of_the_line() {
        let c = advise(8_000_000, 20_000_000);
        let fits: Vec<(&str, bool)> = c.iter().map(|c| (c.id, c.fits)).collect();
        assert_eq!(fits, vec![("orig", false), ("1080", true), ("720", true), ("480", true)]);
        // 6 Mbit/s of room: 5 fits, and 5 + 1 is the pair.
        assert_eq!(preselect(&c), vec!["1080", "480"]);
        let c = advise(3_000_000, 0);
        assert_eq!(c.iter().map(|c| c.id).collect::<Vec<_>>(), vec!["1080", "720", "480"]);
        assert_eq!(c.iter().map(|c| c.fits).collect::<Vec<_>>(), vec![false, true, true]);
        let c = advise(1_000_000, 4_000_000);
        assert!(c.iter().all(|c| !c.fits));
        assert_eq!(preselect(&c), vec!["480"]);
        assert_eq!(preselect(&advise(2_000_000, 0)), vec!["480"]);
    }
}
