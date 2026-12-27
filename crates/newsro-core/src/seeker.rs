//! Finds the page of a newest-first listing where a past period begins, in a handful of requests.
//!
//! Pages 1, 2, 3… of "klaus iohannis" on Digi24 are all from this year; 2019 is on page 900. The
//! seeker reads a few pages' dates and closes in on it with guesses drawn from the dates already
//! seen. Every probe is one page request, at most [`MAX_PROBES`].

use std::future::Future;

pub const MAX_PROBES: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    /// The page's dates, and the listing's last page when its links tell.
    Span { oldest: i64, last_page: Option<u32> },
    /// There is no such page.
    BeyondEnd,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Found {
    /// First page to read. Pages before it are all newer than the period, so nothing is skipped
    /// even when the probes ran out early (it is then a little too new).
    pub page: u32,
    pub probes: u32,
    /// false when the whole archive is newer than the period: there is nothing to read.
    pub reaches_period: bool,
    /// false when not even the first page is there.
    pub exists: bool,
}

/// `end` is the first instant after the period; the page wanted is the first one that holds a story
/// older than this. `estimate` is a first guess, when the outlet's pace is known.
pub async fn seek<F, W>(end: i64, estimate: Option<u32>, mut probe: F) -> Found
where
    F: FnMut(u32) -> W,
    W: Future<Output = Probe>,
{
    let mut low = 1u32; // every page below is known to be too new
    let mut high: Option<u32> = None; // the wanted page is not above this
    let mut high_guessed = false; // `high` only means the page after it does not exist
    let mut high_seen = false; // `high` was read and reaches the period
    let mut newer: Option<(u32, i64)> = None; // closest page known to be too new
    let mut older: Option<(u32, i64)> = None; // closest page known to reach the period
    // A side that keeps its place twice in a row counts half as much the next time, so the guesses
    // close in from both sides however unevenly the outlet published.
    let (mut newer_weight, mut older_weight) = (1.0f64, 1.0f64);
    let mut was_older: Option<bool> = None;
    let mut next = 1u32;
    let mut probes = 0;
    while probes < MAX_PROBES {
        probes += 1;
        let is_older = match probe(next).await {
            Probe::Failed => return Found { page: low, probes, reaches_period: true, exists: true },
            Probe::BeyondEnd => {
                if next <= 1 {
                    return Found { page: 1, probes, reaches_period: false, exists: false };
                }
                high = Some(next - 1);
                (high_seen, high_guessed) = (false, true);
                true
            }
            Probe::Span { oldest, .. } if oldest < end => {
                high = Some(next);
                high_seen = true;
                older = Some((next, oldest));
                true
            }
            Probe::Span { oldest, last_page } => {
                low = next + 1;
                newer = Some((next, oldest));
                // Paging links may show only the pages nearby: the limit moves as we do.
                if let (false, Some(last)) = (high_seen, last_page) {
                    high = Some(high.unwrap_or(0).max(last));
                }
                false
            }
        };
        match (was_older == Some(is_older), is_older) {
            (true, true) => newer_weight /= 2.0,
            (true, false) => older_weight /= 2.0,
            _ => (newer_weight, older_weight) = (1.0, 1.0),
        }
        was_older = Some(is_older);
        if let Some(high) = high {
            if low > high {
                return Found { page: high, probes, reaches_period: high_seen, exists: true };
            }
            // Walking through two pages costs no more than another probe or two.
            if high_seen && high - low <= 2 {
                return Found { page: low, probes, reaches_period: true, exists: true };
            }
        }
        next = match (estimate, newer, older, high) {
            (Some(guess), ..) if probes == 1 => guess.max(low).min(high.unwrap_or(u32::MAX)),
            (_, Some(newer), Some(older), Some(high)) => {
                let above = (newer.1 - end) as f64 * newer_weight;
                let below = (end - older.1) as f64 * older_weight;
                let fraction = if above + below > 0.0 { above / (above + below) } else { 0.5 };
                let guess = newer.0 + (f64::from(older.0.saturating_sub(newer.0)) * fraction).round() as u32;
                let margin = if high - low > 6 { ((high - low) / 20).max(1) } else { 0 };
                (low + margin).max(guess.min(high - margin))
            }
            // Only too-new pages so far: the last page shows the archive's pace at once.
            (.., Some(high)) => if high_guessed { (low + high) / 2 } else { high },
            // Nothing says how long the listing is.
            _ => low.max(newer.map_or(1, |n| n.0).saturating_mul(4)),
        };
    }
    Found { page: low, probes, reaches_period: true, exists: true }
}
