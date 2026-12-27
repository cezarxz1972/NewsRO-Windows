//! Dates in Romanian local time (Europe/Bucharest): feed dates, Romanian date formats, calendar
//! days and exact-day search queries ("5 dec 2023", "05.12.2023", "ieri").

use std::sync::LazyLock;

use chrono::{DateTime, Datelike, Duration, LocalResult, NaiveDate, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Europe::Bucharest;
use chrono_tz::Tz;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::model::Precision;
use crate::text::normalize;

pub const TZ: Tz = Bucharest;

/// Romanian (and English) month names and abbreviations, already diacritic-folded.
pub fn month_number(name: &str) -> Option<u32> {
    Some(match name {
        "ianuarie" | "ian" | "january" | "jan" => 1,
        "februarie" | "feb" | "february" => 2,
        "martie" | "mar" | "march" => 3,
        "aprilie" | "apr" | "april" => 4,
        "mai" | "may" => 5,
        "iunie" | "iun" | "june" | "jun" => 6,
        "iulie" | "iul" | "july" | "jul" => 7,
        "august" | "aug" => 8,
        "septembrie" | "sep" | "sept" | "september" => 9,
        "octombrie" | "oct" | "october" => 10,
        "noiembrie" | "noi" | "nov" | "november" => 11,
        "decembrie" | "dec" | "december" => 12,
        _ => return None,
    })
}

/// Bucharest wall-clock time → epoch milliseconds (DST gaps move forward, overlaps take the first).
pub fn bucharest_time(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> Option<i64> {
    let naive = NaiveDate::from_ymd_opt(y, mo, d)?.and_hms_opt(h, mi, s)?;
    local_to_ms(naive)
}

fn local_to_ms(naive: NaiveDateTime) -> Option<i64> {
    match TZ.from_local_datetime(&naive) {
        LocalResult::Single(t) => Some(t.timestamp_millis()),
        LocalResult::Ambiguous(a, _) => Some(a.timestamp_millis()),
        LocalResult::None => match TZ.from_local_datetime(&(naive + Duration::hours(1))) {
            LocalResult::Single(t) | LocalResult::Ambiguous(t, _) => Some(t.timestamp_millis()),
            LocalResult::None => None,
        },
    }
}

/// Bucharest's UTC offset at an instant, as "+02:00".
pub fn offset_string(ms: i64) -> String {
    let t = Utc.timestamp_millis_opt(ms).single().unwrap_or_else(Utc::now).with_timezone(&TZ);
    t.format("%:z").to_string()
}

pub fn to_local(ms: i64) -> DateTime<Tz> {
    Utc.timestamp_millis_opt(ms).single().unwrap_or_else(Utc::now).with_timezone(&TZ)
}

pub fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

#[allow(clippy::too_many_arguments)]
fn make(y: i32, mo: u32, d: u32, h: Option<u32>, mi: Option<u32>, s: Option<u32>, precision: Precision, offset_min: Option<i32>) -> Option<(i64, Precision)> {
    if !(1990..=2100).contains(&y) || !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    if h.is_some_and(|h| h > 23) || mi.is_some_and(|m| m > 59) || s.is_some_and(|s| s > 60) {
        return None;
    }
    let hour = h.unwrap_or(if precision == Precision::Day { 12 } else { 0 });
    let naive = NaiveDate::from_ymd_opt(y, mo, d)?.and_hms_opt(hour, mi.unwrap_or(0), s.unwrap_or(0).min(59))?;
    let ms = match offset_min {
        None => local_to_ms(naive)?,
        Some(off) => naive.and_utc().timestamp_millis() - i64::from(off) * 60_000,
    };
    Some((ms, precision))
}

static ISO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\d{4})-(\d{2})-(\d{2})[T ](\d{2}):(\d{2})(?::(\d{2}))?(?:\.\d+)?\s*(Z|[+-]\d{2}:?\d{2})?").unwrap()
});
static ISO_DAY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d{4})-(\d{2})-(\d{2})$").unwrap());
static NUMERIC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\d{1,2})[.\-/](\d{1,2})[.\-/](\d{4})(?:[^\d]{1,12}?(\d{1,2}):(\d{2})(?::(\d{2}))?)?").unwrap()
});
static LONG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\d{1,2})\s+([a-z]{3,10})\s+(\d{4})(?:\s+(?:ora\s+|la\s+)?(\d{1,2})\s+(\d{2})(?:\s+(\d{2}))?)?").unwrap()
});

fn num(c: Option<regex::Match>) -> Option<u32> {
    c.and_then(|m| m.as_str().parse().ok())
}

fn iso(text: &str) -> Option<(i64, Precision)> {
    let Some(m) = ISO.captures(text) else {
        let d = ISO_DAY.captures(text)?;
        return make(d[1].parse().ok()?, d[2].parse().ok()?, d[3].parse().ok()?, None, None, None, Precision::Day, None);
    };
    let offset = m.get(7).map(|o| {
        let o = o.as_str();
        if o == "Z" {
            0
        } else {
            let digits = o[1..].replace(':', "");
            let sign = if o.starts_with('-') { -1 } else { 1 };
            sign * (digits[..2].parse::<i32>().unwrap_or(0) * 60 + digits[digits.len() - 2..].parse::<i32>().unwrap_or(0))
        }
    });
    let precision = if m.get(6).is_some() { Precision::Second } else { Precision::Minute };
    make(m[1].parse().ok()?, m[2].parse().ok()?, m[3].parse().ok()?, num(m.get(4)), num(m.get(5)), num(m.get(6)), precision, offset)
}

fn numeric(text: &str) -> Option<(i64, Precision)> {
    let m = NUMERIC.captures(text)?;
    let precision = if m.get(6).is_some() {
        Precision::Second
    } else if m.get(4).is_some() {
        Precision::Minute
    } else {
        Precision::Day
    };
    make(m[3].parse().ok()?, m[2].parse().ok()?, m[1].parse().ok()?, num(m.get(4)), num(m.get(5)), num(m.get(6)), precision, None)
}

fn long_form(text: &str) -> Option<(i64, Precision)> {
    let folded = normalize(text);
    for m in LONG.captures_iter(&folded) {
        let Some(month) = month_number(&m[2]) else { continue };
        let precision = if m.get(6).is_some() {
            Precision::Second
        } else if m.get(4).is_some() {
            Precision::Minute
        } else {
            Precision::Day
        };
        return make(m[3].parse().ok()?, month, m[1].parse().ok()?, num(m.get(4)), num(m.get(5)), num(m.get(6)), precision, None);
    }
    None
}

/// ISO 8601, numeric (`05.12.2023 14:30`) and long Romanian forms (`5 decembrie 2023, ora 14:30`).
/// Times without an offset are Bucharest local time.
pub fn parse_romanian_date(raw: &str) -> Option<(i64, Precision)> {
    let text = raw.trim();
    if text.is_empty() || text.len() >= 300 {
        return None;
    }
    iso(text).or_else(|| numeric(text)).or_else(|| long_form(text))
}

/// RFC 822 / RFC 3339 feed dates (with a Romanian-format fallback) → epoch ms.
pub fn parse_feed_date(raw: &str) -> Option<i64> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(t) = DateTime::parse_from_rfc2822(text) {
        return Some(t.timestamp_millis());
    }
    if let Ok(t) = DateTime::parse_from_rfc3339(text) {
        return Some(t.timestamp_millis());
    }
    // "Sat, 12 Dec 2026 22:59:22 EET" and other zone names: read as Bucharest time.
    static LOOSE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(\d{1,2})\s+([A-Za-z]{3,9})\s+(\d{4})\s+(\d{1,2}):(\d{2})(?::(\d{2}))?").unwrap());
    if let Some(m) = LOOSE.captures(text) {
        if let Some(month) = month_number(&m[2].to_lowercase()) {
            if let Some(ms) = bucharest_time(m[3].parse().ok()?, month, m[1].parse().ok()?, m[4].parse().ok()?, m[5].parse().ok()?, num(m.get(6)).unwrap_or(0)) {
                return Some(ms);
            }
        }
    }
    parse_romanian_date(text).map(|(ms, _)| ms)
}

pub fn feed_date_has_seconds(raw: &str) -> bool {
    static SECONDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d{1,2}:\d{2}:\d{2}").unwrap());
    SECONDS.is_match(raw)
}

// ---------- Calendar days ----------

/// One calendar day in Bucharest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "RawDay")]
pub struct CalendarDay {
    pub year: i32,
    pub month: u32,
    pub day: u32,
}

/// A day as it arrives from outside: only one that exists becomes a [`CalendarDay`].
#[derive(Deserialize)]
struct RawDay {
    year: i32,
    month: u32,
    day: u32,
}

impl TryFrom<RawDay> for CalendarDay {
    type Error = &'static str;
    fn try_from(raw: RawDay) -> Result<CalendarDay, Self::Error> {
        CalendarDay::new(raw.year, raw.month, raw.day).ok_or("zi inexistentă")
    }
}

const MONTH_NAMES: [&str; 12] = [
    "ianuarie", "februarie", "martie", "aprilie", "mai", "iunie", "iulie", "august", "septembrie", "octombrie", "noiembrie", "decembrie",
];
const SHORT_MONTHS: [&str; 12] = ["ian", "feb", "mar", "apr", "mai", "iun", "iul", "aug", "sep", "oct", "noi", "dec"];

impl CalendarDay {
    /// None when the components do not name a real day (31.02.2023) or fall outside 1990–2100.
    pub fn new(year: i32, month: u32, day: u32) -> Option<CalendarDay> {
        if !(1990..=2100).contains(&year) {
            return None;
        }
        NaiveDate::from_ymd_opt(year, month, day)?;
        Some(CalendarDay { year, month, day })
    }

    /// The Bucharest day containing an instant.
    pub fn containing(ms: i64) -> CalendarDay {
        let t = to_local(ms);
        CalendarDay { year: t.year(), month: t.month(), day: t.day() }
    }

    pub fn parse_iso(text: &str) -> Option<CalendarDay> {
        let d = NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d").ok()?;
        CalendarDay::new(d.year(), d.month(), d.day())
    }

    fn naive(self) -> NaiveDate {
        NaiveDate::from_ymd_opt(self.year, self.month, self.day).expect("validated day")
    }

    /// 00:00:00 local time (DST-aware), epoch ms.
    pub fn start(self) -> i64 {
        local_to_ms(self.naive().and_hms_opt(0, 0, 0).unwrap()).unwrap_or(0)
    }

    /// 00:00:00 of the next day (exclusive end).
    pub fn next_start(self) -> i64 {
        self.adding(1).start()
    }

    /// 23:59:59 local time.
    pub fn end(self) -> i64 {
        self.next_start() - 1000
    }

    pub fn noon(self) -> i64 {
        local_to_ms(self.naive().and_hms_opt(12, 0, 0).unwrap()).unwrap_or(0)
    }

    /// `hour:00` local time of this day (DST-aware), epoch ms.
    pub fn at_hour(self, hour: u32) -> i64 {
        local_to_ms(self.naive().and_hms_opt(hour.min(23), 0, 0).unwrap()).unwrap_or(0)
    }

    /// "Duminică, 13 decembrie 2026".
    pub fn long_title(self) -> String {
        const WEEKDAYS: [&str; 7] = ["Duminică", "Luni", "Marți", "Miercuri", "Joi", "Vineri", "Sâmbătă"];
        format!("{}, {} {} {}", WEEKDAYS[(self.weekday() as usize - 1) % 7], self.day, MONTH_NAMES[self.month as usize - 1], self.year)
    }

    pub fn contains(self, ms: i64) -> bool {
        ms >= self.start() && ms < self.next_start()
    }

    pub fn adding(self, days: i64) -> CalendarDay {
        let d = self.naive() + Duration::days(days);
        CalendarDay { year: d.year(), month: d.month(), day: d.day() }
    }

    /// The last day of this day's month (28 or 29 February included).
    pub fn last_of_month(self) -> CalendarDay {
        let (year, month) = if self.month == 12 { (self.year + 1, 1) } else { (self.year, self.month + 1) };
        CalendarDay { year, month, day: 1 }.adding(-1)
    }

    /// Whole days from this day to `other` (negative when it is earlier).
    pub fn days_until(self, other: CalendarDay) -> i64 {
        (other.naive() - self.naive()).num_days()
    }

    /// "septembrie"
    pub fn month_name(self) -> &'static str {
        MONTH_NAMES[self.month as usize - 1]
    }

    /// "sep"
    pub fn short_month(self) -> &'static str {
        SHORT_MONTHS[self.month as usize - 1]
    }

    /// 1 = Sunday … 7 = Saturday (as Foundation's Calendar).
    pub fn weekday(self) -> u32 {
        self.naive().weekday().num_days_from_sunday() + 1
    }

    pub fn is_weekend(self) -> bool {
        matches!(self.weekday(), 1 | 7)
    }

    /// "2023-12-05"
    pub fn iso(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    /// "5 Decembrie 2023" (header pill).
    pub fn title(self) -> String {
        let name = MONTH_NAMES[self.month as usize - 1];
        format!("{} {}{} {}", self.day, name[..1].to_uppercase(), &name[1..], self.year)
    }

    /// "5 dec 2023": what the search field shows after day-by-day navigation.
    pub fn query_text(self) -> String {
        format!("{} {} {}", self.day, SHORT_MONTHS[self.month as usize - 1], self.year)
    }

    /// "2023-12-04T21:00:00" style local stamp of an instant (WordPress site time).
    pub fn local_stamp(ms: i64) -> String {
        to_local(ms).format("%Y-%m-%dT%H:%M:%S").to_string()
    }
}

/// A search that names one calendar day, optionally with keywords ("5 dec 2023 buget").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DateQuery {
    pub day: CalendarDay,
    /// Remaining words in the user's own spelling. Empty = the whole day.
    pub keywords: String,
}

impl DateQuery {
    /// The query text for the same keywords on another day.
    pub fn text_for(&self, day: CalendarDay) -> String {
        if self.keywords.is_empty() {
            day.query_text()
        } else {
            format!("{} {}", day.query_text(), self.keywords)
        }
    }
}

fn split_tokens(text: &str) -> Vec<&str> {
    text.split([' ', ',', '\t', '\n']).filter(|t| !t.is_empty()).collect()
}

pub(crate) fn fold_keep_separators(text: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    text.to_lowercase()
        .nfd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .map(|c| match c {
            'ș' | 'ş' => 's',
            'ț' | 'ţ' => 't',
            other => other,
        })
        .collect()
}

static NUM_ISO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d{4})-(\d{1,2})-(\d{1,2})$").unwrap());
static NUM_DMY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d{1,2})([./\-])(\d{1,2})([./\-])(\d{4})$").unwrap());

fn numeric_token(token: &str) -> Option<CalendarDay> {
    if let Some(m) = NUM_ISO.captures(token) {
        return CalendarDay::new(m[1].parse().ok()?, m[2].parse().ok()?, m[3].parse().ok()?);
    }
    let m = NUM_DMY.captures(token)?;
    if m[2] != m[4] {
        return None;
    }
    CalendarDay::new(m[5].parse().ok()?, m[3].parse().ok()?, m[1].parse().ok()?)
}

fn relative_token(token: &str) -> Option<i64> {
    match token {
        "azi" | "astazi" => Some(0),
        "ieri" => Some(-1),
        "alaltaieri" | "alaltaseara" => Some(-2),
        _ => None,
    }
}

pub(crate) fn month_token(token: &str) -> Option<u32> {
    let name = token.trim_end_matches('.');
    if name.chars().count() < 3 {
        return None;
    }
    month_number(name)
}

/// Recognizes a fully named calendar day in the search field. A bare year or number
/// (`buget 2027`, `5 2023`, `Legea 5/2023`) is never a date.
pub fn parse_date_query(text: &str, now_ms: i64) -> Option<DateQuery> {
    let raw = text.trim();
    if raw.is_empty() || raw.chars().count() > 200 {
        return None;
    }
    let folded = fold_keep_separators(raw);
    let tokens = split_tokens(&folded);
    let mut found: Option<(CalendarDay, std::ops::Range<usize>)> = None;
    for i in 0..tokens.len() {
        let token = tokens[i];
        if let Some(day) = numeric_token(token) {
            found = Some((day, i..i + 1));
            break;
        }
        if let Some(offset) = relative_token(token) {
            found = Some((CalendarDay::containing(now_ms).adding(offset), i..i + 1));
            break;
        }
        if i + 2 < tokens.len() && token.len() <= 2 && token.chars().all(|c| c.is_ascii_digit()) {
            if let (Some(month), true) = (month_token(tokens[i + 1]), tokens[i + 2].len() == 4 && tokens[i + 2].chars().all(|c| c.is_ascii_digit())) {
                if let Some(day) = CalendarDay::new(tokens[i + 2].parse().ok()?, month, token.parse().ok()?) {
                    found = Some((day, i..i + 3));
                    break;
                }
            }
        }
    }
    let (day, consumed) = found?;
    let original = split_tokens(raw);
    let keywords: Vec<&str> = if original.len() == tokens.len() {
        original.iter().enumerate().filter(|(i, _)| !consumed.contains(i)).map(|(_, t)| *t).collect()
    } else {
        tokens.iter().enumerate().filter(|(i, _)| !consumed.contains(i)).map(|(_, t)| *t).collect()
    };
    Some(DateQuery { day, keywords: keywords.join(" ") })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 13 Dec 2026, 11:00 Bucharest.
    const NOW: i64 = 1_797_152_400_000;

    fn day(y: i32, m: u32, d: u32) -> CalendarDay {
        CalendarDay::new(y, m, d).unwrap()
    }

    #[test]
    fn month_names_full_and_short_any_case_and_diacritics() {
        let cases = [
            ("5 dec 2023", day(2023, 12, 5)),
            ("5 decembrie 2023", day(2023, 12, 5)),
            ("05 dec. 2023", day(2023, 12, 5)),
            ("14 mai 2024", day(2024, 5, 14)),
            ("1 ian 2025", day(2025, 1, 1)),
            ("20 sept 2022", day(2022, 9, 20)),
            ("3 noi 2021", day(2021, 11, 3)),
            ("3 nov 2021", day(2021, 11, 3)),
            ("5 DECEMBRIE 2023", day(2023, 12, 5)),
            ("29 feb 2024", day(2024, 2, 29)),
            ("  7 Iulie 2019 ", day(2019, 7, 7)),
        ];
        for (text, expected) in cases {
            let q = parse_date_query(text, NOW).unwrap_or_else(|| panic!("{text}"));
            assert_eq!(q.day, expected, "{text}");
            assert!(q.keywords.is_empty(), "{text}");
        }
    }

    #[test]
    fn numeric_dates() {
        for (text, expected) in [
            ("05.12.2023", day(2023, 12, 5)),
            ("5.12.2023", day(2023, 12, 5)),
            ("05/12/2023", day(2023, 12, 5)),
            ("05-12-2023", day(2023, 12, 5)),
            ("2023-12-05", day(2023, 12, 5)),
            ("1.1.2020", day(2020, 1, 1)),
        ] {
            assert_eq!(parse_date_query(text, NOW).map(|q| q.day), Some(expected), "{text}");
        }
    }

    #[test]
    fn relative_shortcuts_use_the_bucharest_calendar() {
        assert_eq!(parse_date_query("azi", NOW).unwrap().day, day(2026, 12, 13));
        assert_eq!(parse_date_query("astăzi", NOW).unwrap().day, day(2026, 12, 13));
        assert_eq!(parse_date_query("ieri", NOW).unwrap().day, day(2026, 12, 12));
        assert_eq!(parse_date_query("Alaltăieri", NOW).unwrap().day, day(2026, 12, 11));
        // 23:30 UTC on 12 Dec is already 13 Dec in Bucharest.
        assert_eq!(parse_date_query("azi", 1_797_118_200_000).unwrap().day, day(2026, 12, 13));
    }

    #[test]
    fn date_plus_keywords_keeps_the_keywords() {
        let q = parse_date_query("5 dec 2023 buget", NOW).unwrap();
        assert_eq!((q.day, q.keywords.as_str()), (day(2023, 12, 5), "buget"));
        assert_eq!(parse_date_query("Ciolacu Lockheed 05.12.2023", NOW).unwrap().keywords, "Ciolacu Lockheed");
        assert_eq!(parse_date_query("ieri Iași", NOW).unwrap().keywords, "Iași");
        assert_eq!(q.text_for(q.day.adding(1)), "6 dec 2023 buget");
    }

    #[test]
    fn ordinary_searches_are_never_dates() {
        for text in [
            "buget 2027", "2027", "Iohannis", "5 2023", "dec 2023", "5 dec", "mai 2024 alegeri", "1989 revolutie", "31.02.2023",
            "32 dec 2023", "5 decor 2023", "2023-13-01", "12345", "azimut", "ierarhie", "pensii 2026 calcul", "05.12.23",
            "Legea 5/2023", "05.12-2023",
        ] {
            assert_eq!(parse_date_query(text, NOW), None, "{text}");
        }
    }

    #[test]
    fn day_window_is_bucharest_midnight_to_midnight_and_dst_aware() {
        let winter = day(2023, 12, 5);
        assert_eq!(winter.start(), 1_701_727_200_000);
        assert_eq!(winter.end(), 1_701_813_599_000);
        assert_eq!(day(2024, 5, 14).start(), 1_715_634_000_000);
        let dst = day(2026, 10, 25);
        assert_eq!(dst.next_start() - dst.start(), 25 * 3600 * 1000);
        assert!(winter.contains(winter.start()) && winter.contains(winter.end()));
        assert!(!winter.contains(winter.next_start()) && !winter.contains(winter.start() - 1000));
        assert_eq!(winter.title(), "5 Decembrie 2023");
        assert_eq!(winter.query_text(), "5 dec 2023");
        assert_eq!(winter.adding(-5), day(2023, 11, 30));
        assert_eq!(day(2024, 2, 28).adding(1), day(2024, 2, 29));
        assert_eq!(CalendarDay::new(2023, 2, 29), None);
        assert!(day(2023, 12, 9).is_weekend() && !day(2023, 12, 5).is_weekend());
        assert_eq!(CalendarDay::parse_iso("2023-12-05"), Some(winter));
    }

    #[test]
    fn dates_as_old_pages_printed_them() {
        let at = |d, h, mi| bucharest_time(2015, 11, d, h, mi, 0).unwrap();
        for (text, expected) in [
            ("03-11-2015 | 19:15", (at(3, 19, 15), Precision::Minute)),
            ("Data publicării: 03 noiembrie 2015, ora 19:20", (at(3, 19, 20), Precision::Minute)),
            ("Marţi, 3 Noiembrie 2015 | 19:20", (at(3, 19, 20), Precision::Minute)),
            ("03.11.2015", (at(3, 12, 0), Precision::Day)),
            ("3 nov. 2015", (at(3, 12, 0), Precision::Day)),
            ("03/11/2015 - 08:05", (at(3, 8, 5), Precision::Minute)),
        ] {
            assert_eq!(parse_romanian_date(text), Some(expected), "{text}");
        }
        assert_eq!(parse_romanian_date("14 Mai 2012").map(|d| CalendarDay::containing(d.0)), CalendarDay::new(2012, 5, 14));
        for text in ["31.02.2015", "acum 3 ore", "Actualizat", "2015"] {
            assert_eq!(parse_romanian_date(text), None, "{text}");
        }
    }

    #[test]
    fn feed_and_romanian_date_formats() {
        // Digi24 RFC 822 with +0200.
        assert_eq!(parse_feed_date("Sat, 12 Dec 2026 22:59:22 +0200"), Some(1_797_109_162_000));
        assert_eq!(parse_feed_date("2026-12-12T20:59:22Z"), Some(1_797_109_162_000));
        assert_eq!(parse_feed_date("Sat, 12 Dec 2026 22:59:22 EET"), Some(1_797_109_162_000));
        let (ms, p) = parse_romanian_date("12-12-2026 23:08").unwrap();
        assert_eq!((ms, p), (1_797_109_680_000, Precision::Minute));
        let (ms, p) = parse_romanian_date("5 decembrie 2023, ora 14:30").unwrap();
        assert_eq!(p, Precision::Minute);
        assert_eq!(to_local(ms).format("%Y-%m-%d %H:%M").to_string(), "2023-12-05 14:30");
        assert_eq!(parse_romanian_date("2023-12-05").unwrap().1, Precision::Day);
        assert_eq!(parse_romanian_date("2026-12-12T22:59:22+02:00").unwrap(), (1_797_109_162_000, Precision::Second));
        assert!(feed_date_has_seconds("Sat, 12 Dec 2026 22:59:22 +0200"));
        assert!(!feed_date_has_seconds("12-12-2026 23:08"));
        assert_eq!(offset_string(1_797_109_162_000), "+02:00");
        assert_eq!(CalendarDay::local_stamp(day(2023, 12, 5).start() - 3 * 3600 * 1000), "2023-12-04T21:00:00");
    }
}
