//! The publication period of an archive search, in whole Bucharest days.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::dates::{fold_keep_separators, month_token, parse_date_query, CalendarDay};

/// The first year any outlet's public archive reaches (Știrile ProTV's sections and clips; Digi24
/// goes back to 2012, Observator's topics to 2014).
pub const EARLIEST_YEAR: i32 = 2008;
/// The years offered next to "Oricând".
pub const RECENT_YEARS: i32 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Period {
    /// "Oricând"
    #[default]
    All,
    Year { year: i32 },
    /// Both days included, in whichever order they were given.
    Range { from: CalendarDay, to: CalendarDay },
}

impl Period {
    pub fn is_all(self) -> bool {
        self.first_day().is_none()
    }

    pub fn first_day(self) -> Option<CalendarDay> {
        match self {
            Period::All => None,
            Period::Year { year } => CalendarDay::new(year, 1, 1),
            Period::Range { from, to } => Some(from.min(to)),
        }
    }

    pub fn last_day(self) -> Option<CalendarDay> {
        match self {
            Period::All => None,
            Period::Year { year } => CalendarDay::new(year, 12, 31),
            Period::Range { from, to } => Some(from.max(to)),
        }
    }

    /// A day, a week or a month: short enough to read every story of it.
    pub fn is_about_a_month(self) -> bool {
        self.spans_at_most(32)
    }

    pub fn spans_at_most(self, days: i64) -> bool {
        self.start().zip(self.end()).is_some_and(|(start, end)| end - start <= days * 24 * 3_600_000)
    }

    /// Midnight that opens the period (None = no lower bound).
    pub fn start(self) -> Option<i64> {
        self.first_day().map(CalendarDay::start)
    }

    /// Midnight after its last day (None = no upper bound).
    pub fn end(self) -> Option<i64> {
        self.last_day().map(CalendarDay::next_start)
    }

    pub fn contains(self, ms: i64) -> bool {
        self.start().is_none_or(|s| ms >= s) && self.end().is_none_or(|e| ms < e)
    }

    /// The period and the span between two days share at least one day.
    pub fn overlaps(self, first: CalendarDay, last: CalendarDay) -> bool {
        self.last_day().is_none_or(|d| first <= d) && self.first_day().is_none_or(|d| last >= d)
    }

    /// The period ended long enough ago that an outlet's first pages do not reach it.
    pub fn is_past(self, now: i64) -> bool {
        self.last_day().is_some_and(|d| d < CalendarDay::containing(now).adding(-7))
    }

    /// "Oricând", "2023", "14 aug 2023", "1 mai 2022 – 31 mai 2022".
    pub fn label(self) -> String {
        match self {
            Period::All => "Oricând".into(),
            Period::Year { year } => year.to_string(),
            Period::Range { from, to } if from == to => from.query_text(),
            Period::Range { from, to } => format!("{} – {}", from.min(to).query_text(), from.max(to).query_text()),
        }
    }

    /// [`label`](Self::label) as a heading: "Decembrie 2014" for a whole month, "Anul 2014".
    pub fn title(self) -> String {
        match (self, self.first_day(), self.last_day()) {
            (Period::Year { year }, ..) => format!("Anul {year}"),
            (Period::Range { .. }, Some(first), Some(last)) if first == last => first.title(),
            (Period::Range { .. }, Some(first), Some(last)) if first.day == 1 && last == first.last_of_month() => {
                let name = first.month_name();
                format!("{}{} {}", name[..1].to_uppercase(), &name[1..], first.year)
            }
            _ => self.label(),
        }
    }

    pub fn is_single_day(self) -> bool {
        self.first_day().is_some_and(|d| Some(d) == self.last_day())
    }

    /// Reads a period typed in Romanian (diacritics and case ignored): "2023", "mai 2022",
    /// "14.08.2023", "14 august 2023", "ieri", and two of them with "–", "-" or "până la" between
    /// ("mai 2022 – iulie 2022", "1.03.2021 - 15.03.2021").
    pub fn parse(text: &str, now: i64) -> Option<Period> {
        let folded = fold_keep_separators(text).trim().to_string();
        if folded.is_empty() || folded.chars().count() > 80 {
            return None;
        }
        if let Some((first, last)) = span(&folded, now) {
            return Some(whole(first, last));
        }
        for separator in [" pana la ", " pana in ", " – ", " — ", " - ", "–", "—", " la ", "-"] {
            let parts: Vec<&str> = folded.split(separator).collect();
            let [first, last] = parts[..] else { continue };
            let first = first.strip_prefix("de la ").or_else(|| first.strip_prefix("din ")).unwrap_or(first);
            let Some(to) = span(last, now) else { continue };
            // "mai – iulie 2022": the first part borrows the year of the second.
            let Some(from) = span(first, now).or_else(|| span(&format!("{first} {}", to.0.year), now)) else { continue };
            return (from.0 <= to.1).then(|| whole(from.0, to.1));
        }
        None
    }
}

/// A search that names a month, a year or a stretch of time, optionally with words ("decembrie
/// 2014", "inundații mai 2012").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeriodQuery {
    pub period: Period,
    /// The other words, spelled as typed. Empty: everything published in the period.
    pub keywords: String,
}

/// Said about the time, not searched for: "din luna mai 2012".
const FILLERS: [&str; 6] = ["in", "din", "luna", "lunii", "anul", "anului"];

impl PeriodQuery {
    /// Reads the period typed among the words of a search. Single days belong to
    /// [`parse_date_query`].
    ///
    /// Alone, anything [`Period::parse`] reads is a period. Next to other words a month needs its
    /// year ("mai 2012", "12.2014"), and a bare year stays a word ("buget 2027") unless it is
    /// introduced as a time: "anul 2014", "din 2014", "în 2014". Years nobody can have news from
    /// are words too.
    pub fn parse(text: &str, now: i64) -> Option<PeriodQuery> {
        let raw = text.trim();
        if raw.is_empty() || raw.chars().count() > 200 {
            return None;
        }
        let alone = Period::parse(raw, now).filter(|p| !p.is_single_day());
        // "1.03.2021 - 15.03.2021" holds two days: a stretch, not a day with words.
        if alone.is_none() && parse_date_query(raw, now).is_some() {
            return None;
        }
        if let Some(period) = alone.filter(|p| is_plausible(*p, now)) {
            return Some(PeriodQuery { period, keywords: String::new() });
        }
        let typed: Vec<&str> = raw.split([' ', ',', '\t', '\n']).filter(|w| !w.is_empty()).collect();
        let tokens: Vec<String> = typed.iter().map(|w| fold_keep_separators(w)).collect();
        if typed.len() < 2 {
            return None;
        }
        for index in 0..tokens.len() {
            for length in [2, 1] {
                let Some(period) = tokens.get(index..index + length).and_then(|words| typed_period(words, now)) else { continue };
                let first = tokens[..index].iter().rposition(|w| !FILLERS.contains(&w.as_str())).map_or(0, |at| at + 1);
                let kept: Vec<&str> = typed[..first].iter().chain(&typed[index + length..]).copied().collect();
                return Some(PeriodQuery { period, keywords: kept.join(" ") });
            }
        }
        None
    }
}

/// "mai 2012", "12.2014" or "anul 2014".
fn typed_period(tokens: &[String], now: i64) -> Option<Period> {
    let found = match tokens {
        [word] if !word.contains(['.', '/', '-']) => return None,
        [filler, year] if month_token(filler).is_none() => {
            if !FILLERS.contains(&filler.as_str()) || filler.starts_with("lun") || year.len() != 4 {
                return None;
            }
            Period::Year { year: year.parse().ok()? }
        }
        _ => Period::parse(&tokens.join(" "), now)?,
    };
    (!found.is_single_day() && is_plausible(found, now)).then_some(found)
}

fn is_plausible(period: Period, now: i64) -> bool {
    period.first_day().zip(period.last_day()).is_some_and(|(first, last)| first <= CalendarDay::containing(now) && last.year >= EARLIEST_YEAR)
}

fn whole(first: CalendarDay, last: CalendarDay) -> Period {
    if first.year == last.year && (first.month, first.day, last.month, last.day) == (1, 1, 12, 31) {
        return Period::Year { year: first.year };
    }
    Period::Range { from: first, to: last }
}

/// One year, month or day.
fn span(raw: &str, now: i64) -> Option<(CalendarDay, CalendarDay)> {
    static MONTH_YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d{1,2})[./\-](\d{4})$").unwrap());
    let text = raw.trim_matches([' ', ',', '\t']);
    if let Some(date) = parse_date_query(text, now) {
        return date.keywords.is_empty().then_some((date.day, date.day));
    }
    let words: Vec<&str> = text.split(' ').filter(|w| !w.is_empty()).collect();
    let year_of = |w: &str| (w.len() == 4).then(|| w.parse::<i32>().ok()).flatten();
    if let [word] = words[..] {
        if let Some(year) = year_of(word) {
            return Some((CalendarDay::new(year, 1, 1)?, CalendarDay::new(year, 12, 31)?));
        }
    }
    let (month, year) = match words[..] {
        [month, year] => (month_token(month)?, year_of(year)?),
        _ => {
            let m = MONTH_YEAR.captures(text)?;
            (m[1].parse().ok()?, m[2].parse().ok()?)
        }
    };
    let first = CalendarDay::new(year, month, 1)?;
    Some((first, first.last_of_month()))
}

/// The last five years, newest first.
pub fn recent_years(now: i64) -> Vec<i32> {
    let year = CalendarDay::containing(now).year;
    (0..RECENT_YEARS).map(|n| year - n).collect()
}

/// Every other year down to [`EARLIEST_YEAR`] ("Alt an…").
pub fn older_years(now: i64) -> Vec<i32> {
    let year = CalendarDay::containing(now).year;
    (EARLIEST_YEAR..=(year - RECENT_YEARS).max(EARLIEST_YEAR)).rev().collect()
}
