//! Per-adapter traffic ledger: bytes received and sent by each network
//! adapter, summed per hour, kept per year, and never removed on its own.
//!
//! Bytes come from the interface table's cumulative counters (`InOctets`,
//! `OutOctets`). The recorder takes differences between samples, so it never
//! integrates the per-second rates the interface shows. A counter that goes
//! backwards (an adapter reset, a driver reload, a reboot) only resets the
//! baseline: that sample adds nothing, and the hour it lands in is marked as
//! having a gap.
//!
//! # Format
//!
//! `traffic/YYYY.bin` begins with `TRFC` and version `1`. Records follow,
//! each a tag `u8`, its payload length `u16`, the payload, and a `u32` FNV-1a
//! checksum of the payload. All numbers are little endian.
//!
//! * 1, adapter: index `u16`, then the interface GUID, the connection name
//!   and the adapter model, each as a `u16` length and UTF-8 bytes.
//! * 2, hour: hour start (Unix ms, UTC) `i64`, covered seconds `u32`, adapter
//!   count `u16`, then per adapter its index `u16` and received and sent
//!   bytes `u64`.
//!
//! The hour being recorded is rewritten in place as it grows: the recorder
//! remembers where that record starts, seeks back to it, and truncates the
//! file after the new record. A torn final record fails its checksum and is
//! dropped on read, costing at most the hour in progress. A record for an
//! hour that already appeared replaces it, so a day split while a new adapter
//! arrives keeps the later, complete record.
//!
//! Days imported from TrafficMonitor live in `traffic/imported.bin` (`TRFI`,
//! version 1): a record per day of up and down bytes and the source, merged by
//! day keeping the larger value. See the `import` module.

mod writer;
pub mod import;

pub use import::{ImportOutcome, ImportedDay, import_traffic_monitor};
pub use writer::TrafficRecorder;

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The folder under the history directory that holds the ledger.
pub const DIR: &str = "traffic";
/// Bytes in a KiB: TrafficMonitor records KiB, the ledger bytes.
pub const KIB: u64 = 1024;
pub const HOUR_MS: i64 = 3_600_000;

const MAGIC: &[u8; 4] = b"TRFC";
const VERSION: u8 = 1;
const TAG_ADAPTER: u8 = 1;
const TAG_HOUR: u8 = 2;
/// Far above any real record; a length past this is corruption.
const MAX_RECORD: usize = 64 * 1024;

/// One adapter as the ledger names it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NicMeta {
    pub guid: String,
    pub name: String,
    pub model: String,
    /// `ethernet` | `wifi` | `virtual` | `other`, as collected; kept here
    /// because an adapter that has gone is no longer in the snapshot.
    pub kind: String,
}

/// One adapter's bytes in one hour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HourNic {
    /// Index into the ledger's adapter list.
    pub index: u16,
    pub rx: u64,
    pub tx: u64,
}

/// An hour with traffic from at least one adapter.
#[derive(Clone, Debug, Default)]
pub struct HourRecord {
    /// Unix ms of the hour's start, UTC and aligned to the hour.
    pub hour: i64,
    /// Seconds within the hour Argus observed.
    pub coverage: u32,
    pub nics: Vec<HourNic>,
}

/// Everything the traffic page reads.
#[derive(Clone, Debug, Default)]
pub struct Ledger {
    /// Adapters in index order. An index a file names without defining it
    /// reads as an empty entry.
    pub nics: Vec<NicMeta>,
    /// Hours between the asked-for bounds, ascending.
    pub hours: Vec<HourRecord>,
    /// Imported days, ascending.
    pub imported: Vec<ImportedDay>,
}

impl Ledger {
    /// Whether nothing was ever recorded.
    pub fn is_empty(&self) -> bool {
        self.hours.is_empty() && self.imported.is_empty()
    }
}

/// The ledger folder inside a history directory.
pub fn directory(history_dir: &Path) -> PathBuf {
    history_dir.join(DIR)
}

fn year_path(dir: &Path, year: i32) -> PathBuf {
    dir.join(format!("{year:04}.bin"))
}

/// The civil year of a day number (days since the Unix epoch).
pub(crate) fn year_of_day(day: i64) -> i32 {
    // Howard Hinnant's civil_from_days.
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    (yoe + era * 400 + i64::from({
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        mp >= 10
    })) as i32
}

/// Checksum of a record's payload. Integrity detection for torn writes, not
/// authentication of local files.
pub(crate) fn checksum(bytes: &[u8]) -> u32 {
    bytes.iter().fold(2166136261, |h, b| {
        (h ^ u32::from(*b)).wrapping_mul(16777619)
    })
}

/// Reads the ledger for the days `from`..`to` (Unix ms), both inclusive, from
/// `history_dir`. Missing files read as empty.
pub fn read(history_dir: &Path, from: i64, to: i64) -> io::Result<Ledger> {
    let dir = directory(history_dir);
    let mut ledger = Ledger {
        imported: import::read(&dir)?,
        ..Ledger::default()
    };
    if to < from {
        return Ok(ledger);
    }
    let first = year_of_day(from.div_euclid(86_400_000));
    let last = year_of_day(to.div_euclid(86_400_000));
    let mut hours: BTreeMap<i64, HourRecord> = BTreeMap::new();
    let mut guard = 0u32;
    let mut year = first;
    while year <= last && guard < 512 {
        guard += 1;
        read_year(&year_path(&dir, year), from, to, &mut ledger.nics, &mut hours)?;
        year += 1;
    }
    // The earliest record that defined an adapter's name wins, so a rename
    // keeps the name the ledger was first written under.
    ledger.hours = hours
        .into_values()
        .filter(|h| h.hour >= from && h.hour <= to)
        .collect();
    Ok(ledger)
}

fn read_year(
    path: &Path,
    from: i64,
    to: i64,
    nics: &mut Vec<NicMeta>,
    hours: &mut BTreeMap<i64, HourRecord>,
) -> io::Result<()> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if bytes.len() < 5 || &bytes[..4] != MAGIC || bytes[4] != VERSION {
        // Another version writes its own file name; a file named for this
        // version that does not start with it is damage, not a draft.
        return Ok(());
    }
    let mut at = 5;
    while at + 7 <= bytes.len() {
        let tag = bytes[at];
        let len = usize::from(u16::from_le_bytes([bytes[at + 1], bytes[at + 2]]));
        if len > MAX_RECORD || at + 7 + len > bytes.len() {
            // A torn tail: the rest of the file cannot be trusted.
            return Ok(());
        }
        let payload = &bytes[at + 3..at + 3 + len];
        let sum = u32::from_le_bytes([
            bytes[at + 3 + len],
            bytes[at + 4 + len],
            bytes[at + 5 + len],
            bytes[at + 6 + len],
        ]);
        if checksum(payload) != sum {
            return Ok(());
        }
        match tag {
            TAG_ADAPTER => read_adapter(payload, nics),
            TAG_HOUR => read_hour(payload, from, to, hours),
            _ => {}
        }
        at += 7 + len;
    }
    Ok(())
}

fn read_adapter(payload: &[u8], nics: &mut Vec<NicMeta>) {
    let mut r = Reader { bytes: payload, at: 0 };
    let Some(index) = r.u16() else { return };
    let Some(guid) = r.text() else { return };
    let Some(name) = r.text() else { return };
    let Some(model) = r.text() else { return };
    let Some(kind) = r.text() else { return };
    let index = usize::from(index);
    if index > 4096 {
        return;
    }
    if nics.len() <= index {
        nics.resize(index + 1, NicMeta::default());
    }
    nics[index] = NicMeta {
        guid,
        name,
        model,
        kind,
    };
}

fn read_hour(payload: &[u8], from: i64, to: i64, hours: &mut BTreeMap<i64, HourRecord>) {
    let mut r = Reader { bytes: payload, at: 0 };
    let Some(hour) = r.i64() else { return };
    let Some(coverage) = r.u32() else { return };
    let Some(count) = r.u16() else { return };
    if hour.rem_euclid(HOUR_MS) != 0 {
        return;
    }
    let mut nics = Vec::with_capacity(usize::from(count).min(64));
    for _ in 0..count {
        let Some(index) = r.u16() else { return };
        let Some(rx) = r.u64() else { return };
        let Some(tx) = r.u64() else { return };
        nics.push(HourNic { index, rx, tx });
    }
    if r.at != payload.len() {
        return;
    }
    if hour < from || hour > to {
        return;
    }
    // A later record for the same hour is the complete one: see the module
    // note on adapters arriving mid-hour.
    hours.insert(
        hour,
        HourRecord {
            hour,
            coverage,
            nics,
        },
    );
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        if end > self.bytes.len() {
            return None;
        }
        let slice = &self.bytes[self.at..end];
        self.at = end;
        Some(slice)
    }
    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn i64(&mut self) -> Option<i64> {
        Some(i64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn text(&mut self) -> Option<String> {
        let len = usize::from(self.u16()?);
        String::from_utf8(self.take(len)?.to_vec()).ok()
    }
}

/// Appends a record to `out` in the ledger's framing.
pub(crate) fn frame(tag: u8, payload: &[u8], out: &mut Vec<u8>) {
    out.push(tag);
    out.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    out.extend_from_slice(payload);
    out.extend_from_slice(&checksum(payload).to_le_bytes());
}

/// Deletes the whole ledger, imported days included.
pub fn clear(history_dir: &Path) -> io::Result<()> {
    let dir = directory(history_dir);
    match fs::remove_dir_all(&dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Bytes the ledger takes on disk.
pub fn usage(history_dir: &Path) -> u64 {
    let mut total = 0;
    let Ok(entries) = fs::read_dir(directory(history_dir)) else {
        return 0;
    };
    for entry in entries.flatten() {
        if let Ok(meta) = entry.metadata() {
            if meta.is_file() {
                total += meta.len();
            }
        }
    }
    total
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A folder of its own for one test.
    pub(crate) fn temp_dir(tag: &str) -> PathBuf {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "argus-traffic-{tag}-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn a_year_of_hours_reads_back_with_its_adapters() {
        let dir = temp_dir("read-back");
        let traffic = directory(&dir);
        fs::create_dir_all(&traffic).unwrap();
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        let mut adapter = Vec::new();
        adapter.extend_from_slice(&0u16.to_le_bytes());
        for text in ["guid-1", "以太网", "Intel(R) I219", "ethernet"] {
            adapter.extend_from_slice(&(text.len() as u16).to_le_bytes());
            adapter.extend_from_slice(text.as_bytes());
        }
        frame(TAG_ADAPTER, &adapter, &mut out);
        let hour = 1_764_000_000_000i64.div_euclid(HOUR_MS) * HOUR_MS;
        let mut record = Vec::new();
        record.extend_from_slice(&hour.to_le_bytes());
        record.extend_from_slice(&3600u32.to_le_bytes());
        record.extend_from_slice(&1u16.to_le_bytes());
        record.extend_from_slice(&0u16.to_le_bytes());
        record.extend_from_slice(&4096u64.to_le_bytes());
        record.extend_from_slice(&1024u64.to_le_bytes());
        frame(TAG_HOUR, &record, &mut out);
        let year = year_of_day(hour.div_euclid(86_400_000));
        fs::write(year_path(&traffic, year), &out).unwrap();

        let ledger = read(&dir, hour - HOUR_MS * 2, hour + HOUR_MS * 2).unwrap();
        assert_eq!(ledger.nics[0].name, "以太网");
        assert_eq!(ledger.nics[0].guid, "guid-1");
        assert_eq!(ledger.hours.len(), 1);
        assert_eq!(ledger.hours[0].coverage, 3600);
        assert_eq!(
            ledger.hours[0].nics[0],
            HourNic {
                index: 0,
                rx: 4096,
                tx: 1024
            }
        );
    }

    #[test]
    fn a_torn_tail_costs_only_the_record_it_cut() {
        let dir = temp_dir("torn");
        let traffic = directory(&dir);
        fs::create_dir_all(&traffic).unwrap();
        let hour = 1_764_000_000_000i64.div_euclid(HOUR_MS) * HOUR_MS;
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        let mut record = Vec::new();
        record.extend_from_slice(&hour.to_le_bytes());
        record.extend_from_slice(&60u32.to_le_bytes());
        record.extend_from_slice(&0u16.to_le_bytes());
        frame(TAG_HOUR, &record, &mut out);
        // A second record whose payload was cut short.
        out.push(TAG_HOUR);
        out.extend_from_slice(&24u16.to_le_bytes());
        out.extend_from_slice(&[7; 8]);
        let year = year_of_day(hour.div_euclid(86_400_000));
        fs::write(year_path(&traffic, year), &out).unwrap();

        let ledger = read(&dir, hour, hour).unwrap();
        assert_eq!(ledger.hours.len(), 1, "the whole record survives");
    }

    #[test]
    fn a_later_record_for_an_hour_replaces_the_earlier_one() {
        let dir = temp_dir("replace");
        let traffic = directory(&dir);
        fs::create_dir_all(&traffic).unwrap();
        let hour = 1_764_000_000_000i64.div_euclid(HOUR_MS) * HOUR_MS;
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        for (rx, coverage) in [(10u64, 60u32), (20, 120)] {
            let mut record = Vec::new();
            record.extend_from_slice(&hour.to_le_bytes());
            record.extend_from_slice(&coverage.to_le_bytes());
            record.extend_from_slice(&1u16.to_le_bytes());
            record.extend_from_slice(&0u16.to_le_bytes());
            record.extend_from_slice(&rx.to_le_bytes());
            record.extend_from_slice(&0u64.to_le_bytes());
            frame(TAG_HOUR, &record, &mut out);
        }
        let year = year_of_day(hour.div_euclid(86_400_000));
        fs::write(year_path(&traffic, year), &out).unwrap();

        let ledger = read(&dir, hour, hour).unwrap();
        assert_eq!(ledger.hours.len(), 1);
        assert_eq!(ledger.hours[0].nics[0].rx, 20);
        assert_eq!(ledger.hours[0].coverage, 120);
    }

    #[test]
    fn a_foreign_version_is_ignored_rather_than_misread() {
        let dir = temp_dir("version");
        let traffic = directory(&dir);
        fs::create_dir_all(&traffic).unwrap();
        fs::write(year_path(&traffic, 2026), b"TRFC\x09junk").unwrap();
        let ledger = read(&dir, 0, i64::MAX).unwrap();
        assert!(ledger.hours.is_empty());
    }
}
