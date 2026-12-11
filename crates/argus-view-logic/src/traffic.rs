//! The traffic page's model: the adapter rail, the four time dimensions, and
//! the totals above them.
//!
//! Everything here is pure data: buckets that already hold the local calendar
//! fields the interface labels them with, the physical sum with the imported
//! days merged in, and the totals the page's four cards show. Reading the
//! ledger and choosing adapters stays outside.

use std::collections::BTreeMap;

use argus_core::traffic::{HourRecord, ImportedDay, Ledger, NicMeta};
use time::{OffsetDateTime, UtcOffset};

/// Which series a rail entry shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    /// Every physical adapter, plus the imported days.
    Physical,
    /// One adapter, by its index in the ledger's adapter list.
    Nic(u16),
    /// Only the days imported from TrafficMonitor.
    Imported,
}

/// How a rail entry groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    /// The physical aggregate, first in the rail.
    Physical,
    PhysicalNic,
    VirtualNic,
    OtherNic,
    Imported,
}

/// One line of the adapter rail.
#[derive(Clone, Debug)]
pub struct Row {
    pub selection: Selection,
    pub group: Group,
    pub name: String,
    pub model: String,
    /// Bytes received and sent this year, the figure beside the name.
    pub year_total: u64,
}

/// A bucket of the local calendar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stamp {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    /// Zero for day buckets and above.
    pub hour: u8,
}

/// One bar of a chart.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bucket {
    pub stamp: Stamp,
    pub rx: u64,
    pub tx: u64,
    /// Received and sent bytes that TrafficMonitor recorded, not Argus.
    pub imported_rx: u64,
    pub imported_tx: u64,
    /// Seconds within the bucket Argus observed.
    pub coverage: u32,
    /// Seconds the bucket spans, for the "partly observed" mark.
    pub span: u32,
}

impl Bucket {
    pub fn total(&self) -> u64 {
        self.rx.saturating_add(self.tx)
    }
    /// Whether part of the bucket was not observed.
    pub fn partial(&self) -> bool {
        self.coverage > 0 && self.coverage < self.span
    }
    /// Whether nothing at all was observed within it.
    pub fn gap(&self) -> bool {
        self.coverage == 0 && self.total() == 0
    }
    /// Whether any of it came from TrafficMonitor.
    pub fn imported(&self) -> bool {
        self.imported_rx > 0 || self.imported_tx > 0
    }
}

/// The four charts of one selection, oldest bucket first.
#[derive(Clone, Debug, Default)]
pub struct Series {
    pub hours: Vec<Bucket>,
    pub days: Vec<Bucket>,
    pub months: Vec<Bucket>,
    pub years: Vec<Bucket>,
}

/// The four figures above the charts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Totals {
    pub today: u64,
    pub week: u64,
    pub month: u64,
    pub year: u64,
    /// Whether part of the period was not observed.
    pub partial: [bool; 4],
}

/// Everything the page draws.
#[derive(Clone, Debug, Default)]
pub struct Page {
    pub rows: Vec<Row>,
    /// One series per row, in the same order.
    pub series: Vec<Series>,
    /// The physical aggregate's totals.
    pub totals: Totals,
    /// Whether the ledger has anything at all.
    pub empty: bool,
}

/// How many hours, days and months the charts show.
pub const HOURS: usize = 24;
pub const DAYS: usize = 30;
pub const MONTHS: usize = 12;
/// How far the year chart may go back.
const MAX_YEARS: usize = 30;

/// Builds the page from a ledger and the current time.
pub fn page(ledger: &Ledger, now_ms: i64) -> Page {
    let offset = local_offset(now_ms);
    let now = local(now_ms, offset);
    let hours = hour_stamps(now, offset, HOURS);
    let days = day_stamps(now, DAYS);
    let months = month_stamps(now, MONTHS);
    let years = year_stamps(now, first_year(ledger, now), MAX_YEARS);

    let mut rows = Vec::new();
    let mut series = Vec::new();

    let (physical, totals) = aggregate(
        ledger,
        Aggregate::Physical,
        &hours,
        &days,
        &months,
        &years,
        now,
    );
    rows.push(Row {
        selection: Selection::Physical,
        group: Group::Physical,
        name: String::new(),
        model: String::new(),
        year_total: year_total(&physical),
    });
    series.push(physical);

    for (index, meta) in ledger.nics.iter().enumerate() {
        if meta.guid.is_empty() {
            continue;
        }
        let Some(index) = u16::try_from(index).ok() else {
            continue;
        };
        let (own, _) = aggregate(
            ledger,
            Aggregate::Nic(index),
            &hours,
            &days,
            &months,
            &years,
            now,
        );
        rows.push(Row {
            selection: Selection::Nic(index),
            group: group_of(&meta.kind),
            name: meta.name.clone(),
            model: meta.model.clone(),
            year_total: year_total(&own),
        });
        series.push(own);
    }

    if !ledger.imported.is_empty() {
        let (imported, _) = aggregate(
            ledger,
            Aggregate::Imported,
            &hours,
            &days,
            &months,
            &years,
            now,
        );
        rows.push(Row {
            selection: Selection::Imported,
            group: Group::Imported,
            name: String::new(),
            model: String::new(),
            year_total: year_total(&imported),
        });
        series.push(imported);
    }

    Page {
        empty: ledger.is_empty(),
        rows,
        series,
        totals,
    }
}

fn year_total(series: &Series) -> u64 {
    series.years.last().map(Bucket::total).unwrap_or(0)
}

/// Which bytes an aggregate takes.
#[derive(Clone, Copy)]
enum Aggregate {
    /// Physical adapters, with imported days where Argus has none.
    Physical,
    Nic(u16),
    Imported,
}

impl Aggregate {
    fn takes_imported(self) -> bool {
        matches!(self, Aggregate::Physical | Aggregate::Imported)
    }
    fn takes_own(self) -> bool {
        !matches!(self, Aggregate::Imported)
    }
}

fn aggregate(
    ledger: &Ledger,
    what: Aggregate,
    hours: &[Stamp],
    days: &[Stamp],
    months: &[Stamp],
    years: &[Stamp],
    now: OffsetDateTime,
) -> (Series, Totals) {
    // Self-recorded bytes per local hour and per local day.
    let mut hourly: BTreeMap<i64, (u64, u64, u32)> = BTreeMap::new();
    let mut daily: BTreeMap<i64, (u64, u64, u32)> = BTreeMap::new();
    if what.takes_own() {
        for record in &ledger.hours {
            let (rx, tx) = bytes_of(ledger, record, what);
            if rx == 0 && tx == 0 {
                continue;
            }
            let Some((day, stamp)) = day_identity(record.hour) else {
                continue;
            };
            let coverage = record.coverage.min(3600);
            let slot = daily.entry(day).or_insert((0, 0, 0));
            slot.0 = slot.0.saturating_add(rx);
            slot.1 = slot.1.saturating_add(tx);
            slot.2 = slot.2.saturating_add(coverage);
            let hour = hour_key(stamp);
            let slot = hourly.entry(hour).or_insert((0, 0, 0));
            slot.0 = slot.0.saturating_add(rx);
            slot.1 = slot.1.saturating_add(tx);
            slot.2 = slot.2.saturating_add(coverage);
        }
    }

    // Every day that has data, Argus's own winning over TrafficMonitor's.
    let mut merged: BTreeMap<i64, Bucket> = BTreeMap::new();
    for (day, (rx, tx, coverage)) in &daily {
        merged.insert(
            *day,
            Bucket {
                stamp: stamp_of_day(*day),
                rx: *rx,
                tx: *tx,
                coverage: *coverage,
                span: 86_400,
                ..Bucket::default()
            },
        );
    }
    if what.takes_imported() {
        for ImportedDay { day, tx, rx } in &ledger.imported {
            if *rx == 0 && *tx == 0 {
                continue;
            }
            let entry = merged.entry(*day).or_insert_with(|| Bucket {
                stamp: stamp_of_day(*day),
                span: 86_400,
                ..Bucket::default()
            });
            // A day Argus recorded keeps its own figure; the imported one
            // only fills days Argus has nothing for.
            if entry.rx == 0 && entry.tx == 0 {
                entry.rx = *rx;
                entry.tx = *tx;
                entry.imported_rx = *rx;
                entry.imported_tx = *tx;
            }
        }
    }

    let hours_out = hours
        .iter()
        .map(|stamp| {
            let (rx, tx, coverage) = hourly.get(&hour_key(*stamp)).copied().unwrap_or_default();
            Bucket {
                stamp: *stamp,
                rx,
                tx,
                coverage,
                span: 3600,
                ..Bucket::default()
            }
        })
        .collect();

    let days_out = days
        .iter()
        .map(|stamp| match merged.get(&day_of(*stamp)) {
            Some(bucket) => Bucket {
                stamp: *stamp,
                ..*bucket
            },
            None => Bucket {
                stamp: *stamp,
                span: 86_400,
                ..Bucket::default()
            },
        })
        .collect();

    let months_out = sum_into(months, &merged, |stamp| (stamp.year, stamp.month));
    let years_out = sum_into(years, &merged, |stamp| (stamp.year, 0));
    let totals = totals_of(&merged, now);
    (
        Series {
            hours: hours_out,
            days: days_out,
            months: months_out,
            years: years_out,
        },
        totals,
    )
}

/// Bytes of one hour record that `what` counts.
fn bytes_of(ledger: &Ledger, record: &HourRecord, what: Aggregate) -> (u64, u64) {
    match what {
        Aggregate::Imported => (0, 0),
        Aggregate::Nic(index) => record
            .nics
            .iter()
            .filter(|nic| nic.index == index)
            .fold((0u64, 0u64), |(rx, tx), nic| {
                (rx.saturating_add(nic.rx), tx.saturating_add(nic.tx))
            }),
        Aggregate::Physical => record
            .nics
            .iter()
            .filter(|nic| {
                ledger
                    .nics
                    .get(usize::from(nic.index))
                    .is_some_and(|meta| is_physical(meta))
            })
            .fold((0u64, 0u64), |(rx, tx), nic| {
                (rx.saturating_add(nic.rx), tx.saturating_add(nic.tx))
            }),
    }
}

/// Sums the days of every month or year into its bucket.
fn sum_into(
    targets: &[Stamp],
    days: &BTreeMap<i64, Bucket>,
    key: impl Fn(&Stamp) -> (i32, u8),
) -> Vec<Bucket> {
    targets
        .iter()
        .map(|stamp| {
            let mut bucket = Bucket {
                stamp: *stamp,
                ..Bucket::default()
            };
            let wanted = key(stamp);
            for day in days.values() {
                if key(&day.stamp) != wanted {
                    continue;
                }
                bucket.rx = bucket.rx.saturating_add(day.rx);
                bucket.tx = bucket.tx.saturating_add(day.tx);
                bucket.imported_rx = bucket.imported_rx.saturating_add(day.imported_rx);
                bucket.imported_tx = bucket.imported_tx.saturating_add(day.imported_tx);
                bucket.coverage = bucket.coverage.saturating_add(day.coverage);
                bucket.span = bucket.span.saturating_add(day.span);
            }
            bucket
        })
        .collect()
}

fn totals_of(days: &BTreeMap<i64, Bucket>, now: OffsetDateTime) -> Totals {
    let today = day_of(Stamp {
        year: now.year(),
        month: u8::from(now.month()),
        day: now.day() as u8,
        hour: 0,
    });
    let week = week_start(now).map(|date| (date.to_julian_day() as i64) - 2_440_588);
    let mut totals = Totals::default();
    for (day, bucket) in days {
        if *day == today {
            totals.today = totals.today.saturating_add(bucket.total());
            totals.partial[0] |= bucket.partial();
        }
        if week.is_some_and(|week| *day >= week) {
            totals.week = totals.week.saturating_add(bucket.total());
            totals.partial[1] |= bucket.partial();
        }
        if bucket.stamp.year == now.year() && bucket.stamp.month == u8::from(now.month()) {
            totals.month = totals.month.saturating_add(bucket.total());
            totals.partial[2] |= bucket.partial();
        }
        if bucket.stamp.year == now.year() {
            totals.year = totals.year.saturating_add(bucket.total());
            totals.partial[3] |= bucket.partial();
        }
    }
    totals
}

fn week_start(now: OffsetDateTime) -> Option<time::Date> {
    use time::Weekday;
    let date = now.date();
    let back = match date.weekday() {
        Weekday::Monday => 0,
        Weekday::Tuesday => 1,
        Weekday::Wednesday => 2,
        Weekday::Thursday => 3,
        Weekday::Friday => 4,
        Weekday::Saturday => 5,
        Weekday::Sunday => 6,
    };
    date.checked_sub(time::Duration::days(back))
}

fn is_physical(meta: &NicMeta) -> bool {
    matches!(meta.kind.as_str(), "ethernet" | "wifi")
}

fn first_year(ledger: &Ledger, now: OffsetDateTime) -> i32 {
    let mut first = now.year();
    for record in &ledger.hours {
        if let Some((_, stamp)) = day_identity(record.hour) {
            first = first.min(stamp.year);
        }
    }
    for day in &ledger.imported {
        first = first.min(stamp_of_day(day.day).year);
    }
    first
}

fn hour_stamps(now: OffsetDateTime, offset: UtcOffset, count: usize) -> Vec<Stamp> {
    let mut out = Vec::with_capacity(count);
    for back in (0..count).rev() {
        let at = (now - time::Duration::hours(back as i64)).to_offset(offset);
        out.push(Stamp {
            year: at.year(),
            month: u8::from(at.month()),
            day: at.day() as u8,
            hour: at.hour() as u8,
        });
    }
    out
}

fn day_stamps(now: OffsetDateTime, count: usize) -> Vec<Stamp> {
    let mut out = Vec::with_capacity(count);
    for back in (0..count).rev() {
        let at = now - time::Duration::days(back as i64);
        out.push(Stamp {
            year: at.year(),
            month: u8::from(at.month()),
            day: at.day() as u8,
            hour: 0,
        });
    }
    out
}

fn month_stamps(now: OffsetDateTime, count: usize) -> Vec<Stamp> {
    let mut out = Vec::with_capacity(count);
    let (mut year, mut month) = (now.year(), u8::from(now.month()));
    for _ in 0..count {
        out.push(Stamp {
            year,
            month,
            day: 0,
            hour: 0,
        });
        if month == 1 {
            month = 12;
            year -= 1;
        } else {
            month -= 1;
        }
    }
    out.reverse();
    out
}

fn year_stamps(now: OffsetDateTime, first: i32, most: usize) -> Vec<Stamp> {
    let last = now.year();
    let first = first.min(last).max(last - most as i32 + 1);
    (first..=last)
        .map(|year| Stamp {
            year,
            month: 0,
            day: 0,
            hour: 0,
        })
        .collect()
}

/// A record's local day number and stamp.
fn day_identity(at_ms: i64) -> Option<(i64, Stamp)> {
    let at = local(at_ms, local_offset(at_ms));
    let stamp = Stamp {
        year: at.year(),
        month: u8::from(at.month()),
        day: at.day() as u8,
        hour: 0,
    };
    Some((day_of(stamp), stamp))
}

/// Days since the Unix epoch of a local date.
fn day_of(stamp: Stamp) -> i64 {
    time::Date::from_calendar_date(
        stamp.year,
        time::Month::try_from(stamp.month).unwrap_or(time::Month::January),
        stamp.day.max(1),
    )
    .map(|date| (date.to_julian_day() as i64) - 2_440_588)
    .unwrap_or(0)
}

/// The local date of a day number.
fn stamp_of_day(day: i64) -> Stamp {
    let date = time::Date::from_julian_day((day + 2_440_588) as i32).unwrap_or(
        time::Date::from_calendar_date(1970, time::Month::January, 1).expect("the epoch"),
    );
    Stamp {
        year: date.year(),
        month: u8::from(date.month()),
        day: date.day(),
        hour: 0,
    }
}

fn hour_key(stamp: Stamp) -> i64 {
    day_of(stamp) * 100 + i64::from(stamp.hour)
}

fn local(at_ms: i64, offset: UtcOffset) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(at_ms.div_euclid(1000))
        .map(|at| at.to_offset(offset))
        .unwrap_or_else(|_| OffsetDateTime::UNIX_EPOCH.to_offset(offset))
}

fn local_offset(at_ms: i64) -> UtcOffset {
    OffsetDateTime::from_unix_timestamp(at_ms.div_euclid(1000))
        .ok()
        .and_then(|at| UtcOffset::local_offset_at(at).ok())
        .unwrap_or(UtcOffset::UTC)
}

/// The rail group of an adapter kind.
pub fn group_of(kind: &str) -> Group {
    match kind {
        "virtual" => Group::VirtualNic,
        "other" => Group::OtherNic,
        _ => Group::PhysicalNic,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use argus_core::traffic::HourNic;

    fn meta(guid: &str, name: &str, kind: &str) -> NicMeta {
        NicMeta {
            guid: guid.into(),
            name: name.into(),
            model: String::new(),
            kind: kind.into(),
        }
    }

    fn hour(at: i64, nics: Vec<HourNic>) -> HourRecord {
        HourRecord {
            hour: at.div_euclid(3_600_000) * 3_600_000,
            coverage: 3600,
            nics,
        }
    }

    /// 2026-12-11 12:00 UTC.
    const NOW: i64 = 1_797_000_000_000;

    fn nic(index: u16, rx: u64, tx: u64) -> HourNic {
        HourNic { index, rx, tx }
    }

    #[test]
    fn the_physical_sum_leaves_virtual_adapters_out() {
        let at = NOW - 3_600_000;
        let ledger = Ledger {
            nics: vec![meta("a", "Ethernet", "ethernet"), meta("b", "WSL", "virtual")],
            hours: vec![hour(at, vec![nic(0, 1000, 100), nic(1, 50, 5)])],
            imported: Vec::new(),
        };
        let page = page(&ledger, NOW);
        let physical_rx: u64 = page.series[0].hours.iter().map(|bucket| bucket.rx).sum();
        assert_eq!(physical_rx, 1000, "only the physical adapter's download");
        let virtual_row = page
            .rows
            .iter()
            .position(|row| row.group == Group::VirtualNic)
            .expect("a virtual row");
        let virtual_rx: u64 = page.series[virtual_row].hours.iter().map(|bucket| bucket.rx).sum();
        assert_eq!(virtual_rx, 50);
    }

    #[test]
    fn an_imported_day_fills_the_physical_total_where_argus_has_none() {
        let yesterday = day_of(Stamp {
            year: 2026,
            month: 12,
            day: 10,
            hour: 0,
        });
        let ledger = Ledger {
            nics: vec![meta("a", "Ethernet", "ethernet")],
            hours: Vec::new(),
            imported: vec![ImportedDay {
                day: yesterday,
                rx: 2048,
                tx: 1024,
            }],
        };
        let page = page(&ledger, NOW);
        let day = page.series[0]
            .days
            .iter()
            .find(|bucket| bucket.stamp.day == 10)
            .expect("yesterday's bucket");
        assert_eq!(day.rx, 2048);
        assert!(day.imported());
        assert_eq!(page.totals.month, 3072);
    }

    #[test]
    fn a_day_argus_recorded_keeps_its_own_figure_over_the_imported_one() {
        let yesterday = day_of(Stamp {
            year: 2026,
            month: 12,
            day: 10,
            hour: 0,
        });
        let ledger = Ledger {
            nics: vec![meta("a", "Ethernet", "ethernet")],
            hours: vec![hour(
                yesterday * 86_400_000 + 3_600_000,
                vec![nic(0, 500, 100)],
            )],
            imported: vec![ImportedDay {
                day: yesterday,
                rx: 2048,
                tx: 1024,
            }],
        };
        let page = page(&ledger, NOW);
        let day = page.series[0]
            .days
            .iter()
            .find(|bucket| bucket.stamp.day == 10)
            .expect("yesterday's bucket");
        assert_eq!(day.rx, 500, "Argus's own figure wins");
        assert!(!day.imported());
    }

    #[test]
    fn a_year_bucket_covers_days_outside_the_thirty_day_chart() {
        let january = day_of(Stamp {
            year: 2026,
            month: 1,
            day: 5,
            hour: 0,
        });
        let december = day_of(Stamp {
            year: 2026,
            month: 12,
            day: 1,
            hour: 0,
        });
        let ledger = Ledger {
            nics: vec![meta("a", "Ethernet", "ethernet")],
            hours: vec![
                hour(january * 86_400_000 + 3_600_000, vec![nic(0, 10, 1)]),
                hour(december * 86_400_000 + 3_600_000, vec![nic(0, 20, 2)]),
            ],
            imported: Vec::new(),
        };
        let page = page(&ledger, NOW);
        let year = page.series[0]
            .years
            .iter()
            .find(|bucket| bucket.stamp.year == 2026)
            .expect("this year's bucket");
        assert_eq!(year.rx, 30, "January's day still counts");
        assert_eq!(page.totals.year, 33);
    }

    #[test]
    fn a_row_exists_for_every_adapter_and_for_the_imported_days() {
        let ledger = Ledger {
            nics: vec![
                meta("a", "Ethernet", "ethernet"),
                meta("b", "WSL", "virtual"),
                meta("c", "Desconocido", "other"),
                NicMeta::default(),
            ],
            hours: Vec::new(),
            imported: vec![ImportedDay {
                day: 20_797,
                rx: 1,
                tx: 1,
            }],
        };
        let page = page(&ledger, NOW);
        let groups: Vec<Group> = page.rows.iter().map(|row| row.group).collect();
        assert_eq!(
            groups,
            vec![
                Group::Physical,
                Group::PhysicalNic,
                Group::VirtualNic,
                Group::OtherNic,
                Group::Imported
            ]
        );
        assert_eq!(page.rows.len(), page.series.len());
    }

    #[test]
    fn an_empty_ledger_shows_the_physical_row_and_nothing_else() {
        let page = page(&Ledger::default(), NOW);
        assert!(page.empty);
        assert_eq!(page.rows.len(), 1);
        assert_eq!(page.rows[0].group, Group::Physical);
        assert_eq!(page.totals.year, 0);
    }
}