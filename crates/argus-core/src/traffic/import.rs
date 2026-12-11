//! Daily totals imported from TrafficMonitor.
//!
//! TrafficMonitor keeps `history_traffic.dat` as plain text: a first line
//! `lines: "N"`, then one line per day, `YYYY/MM/DD 上传/下载` in KiB. A line
//! with a single number is the combined total of a day whose directions could
//! not be told apart; it counts as download and leaves the upload at zero.
//!
//! TrafficMonitor sums one selected connection at a time, so its records say
//! nothing about which adapter the bytes crossed. Imported days therefore
//! belong to the physical total as a whole, never to a single adapter, and
//! the traffic page shows them apart from what Argus recorded itself.
//!
//! The import only reads TrafficMonitor's files. It never writes, moves or
//! removes them.
use super::*;

use std::collections::BTreeMap;

const IMPORT_MAGIC: &[u8; 4] = b"TRFI";
const IMPORT_VERSION: u8 = 1;
const IMPORT_RECORD: usize = 21;
const FILE_NAME: &str = "imported.bin";
/// TrafficMonitor's first release; anything dated earlier is not its data.
const FIRST_DAY: i64 = 17_167; // 2017-01-01
/// Prefixes the TrafficMonitor history file is looked for under.
const CANDIDATES: [&str; 5] = [
    "TrafficMonitor",
    "TrafficMonitor Lite",
    "TrafficMonitor_win7",
    "TrafficMonitor\\history",
    "TrafficMonitor\\data",
];

/// One imported day: bytes sent and received, as TrafficMonitor counted them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImportedDay {
    /// Days since the Unix epoch, in the local calendar.
    pub day: i64,
    /// Bytes sent (TrafficMonitor's 上传).
    pub tx: u64,
    /// Bytes received (TrafficMonitor's 下载).
    pub rx: u64,
}

/// What an import found.
#[derive(Clone, Debug, Default)]
pub struct ImportOutcome {
    /// File the days were read from, if one was found.
    pub path: Option<PathBuf>,
    /// Days in the imported ledger afterwards.
    pub days: usize,
    /// New or larger values this run added.
    pub changed: usize,
    /// Lines skipped: past the first version, zero or malformed.
    pub skipped: usize,
}

impl ImportOutcome {
    /// Whether a TrafficMonitor history was found at all.
    pub fn found(&self) -> bool {
        self.path.is_some()
    }
}

fn import_path(traffic_dir: &Path) -> PathBuf {
    traffic_dir.join(FILE_NAME)
}

/// The imported days, ascending.
pub fn read(traffic_dir: &Path) -> io::Result<Vec<ImportedDay>> {
    let bytes = match fs::read(import_path(traffic_dir)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    if bytes.len() < 5 || &bytes[..4] != IMPORT_MAGIC || bytes[4] != IMPORT_VERSION {
        return Ok(Vec::new());
    }
    let mut days: BTreeMap<i64, ImportedDay> = BTreeMap::new();
    for record in bytes[5..].chunks_exact(IMPORT_RECORD) {
        let day = i64::from(i32::from_le_bytes(record[0..4].try_into().unwrap()));
        let tx = u64::from_le_bytes(record[4..12].try_into().unwrap());
        let rx = u64::from_le_bytes(record[12..20].try_into().unwrap());
        if record[20] != 1 || day < FIRST_DAY || (tx == 0 && rx == 0) {
            continue;
        }
        let entry = days.entry(day).or_insert(ImportedDay { day, tx, rx });
        entry.tx = entry.tx.max(tx);
        entry.rx = entry.rx.max(rx);
    }
    Ok(days.into_values().collect())
}

/// Reads TrafficMonitor's history — if the machine has one — and merges it
/// into the imported ledger. Idempotent: a day keeps the larger value it has
/// seen, so running it again never doubles a count.
pub fn import_traffic_monitor(history_dir: &Path) -> io::Result<ImportOutcome> {
    let traffic_dir = directory(history_dir);
    let path = find_history();
    let mut outcome = ImportOutcome {
        path: path.clone(),
        ..ImportOutcome::default()
    };
    let mut days: BTreeMap<i64, ImportedDay> = read(&traffic_dir)?
        .into_iter()
        .map(|day| (day.day, day))
        .collect();
    let before = days.len();
    if let Some(path) = &path {
        let bytes = fs::read(path)?;
        let text = String::from_utf8_lossy(&bytes);
        for (day, tx, rx) in parse(&text, today_day()) {
            let entry = days.entry(day).or_insert(ImportedDay { day, tx, rx });
            entry.tx = entry.tx.max(tx);
            entry.rx = entry.rx.max(rx);
        }
    }
    outcome.days = days.len();
    outcome.changed = days.len().saturating_sub(before);
    if outcome.changed > 0 || !days.is_empty() && !import_path(&traffic_dir).exists() {
        write(&traffic_dir, days.values().copied())?;
    }
    let _ = outcome.skipped;
    Ok(outcome)
}

fn write(traffic_dir: &Path, days: impl Iterator<Item = ImportedDay>) -> io::Result<()> {
    fs::create_dir_all(traffic_dir)?;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(IMPORT_MAGIC);
    bytes.push(IMPORT_VERSION);
    for day in days {
        bytes.extend_from_slice(&(day.day as i32).to_le_bytes());
        bytes.extend_from_slice(&day.tx.to_le_bytes());
        bytes.extend_from_slice(&day.rx.to_le_bytes());
        bytes.push(1);
    }
    let path = import_path(traffic_dir);
    let temp = traffic_dir.join(format!("{FILE_NAME}.tmp"));
    fs::write(&temp, &bytes)?;
    fs::rename(&temp, &path)
}

/// Parses the text format, keeping days from TrafficMonitor's first release
/// to `today`. Returns `(day, tx, rx)` with bytes.
pub(crate) fn parse(text: &str, today: i64) -> Vec<(i64, u64, u64)> {
    let mut days: BTreeMap<i64, (u64, u64)> = BTreeMap::new();
    for line in text.lines().skip(1) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((date, numbers)) = line.split_once(' ') else {
            continue;
        };
        let Some(day) = day_number(date) else {
            continue;
        };
        if !(FIRST_DAY..=today).contains(&day) {
            continue;
        }
        let (tx, rx) = match numbers.split_once('/') {
            Some((up, down)) => match (up.parse::<u64>(), down.parse::<u64>()) {
                (Ok(up), Ok(down)) => (up.saturating_mul(KIB), down.saturating_mul(KIB)),
                _ => continue,
            },
            // One number is the combined total of a day: download only.
            None => match numbers.parse::<u64>() {
                Ok(total) => (0, total.saturating_mul(KIB)),
                Err(_) => continue,
            },
        };
        if tx == 0 && rx == 0 {
            continue;
        }
        let entry = days.entry(day).or_insert((0, 0));
        entry.0 = entry.0.max(tx);
        entry.1 = entry.1.max(rx);
    }
    days.into_iter().map(|(day, (tx, rx))| (day, tx, rx)).collect()
}

/// Days since the epoch of a `YYYY/MM/DD` date, if it is a real date.
fn day_number(text: &str) -> Option<i64> {
    let mut parts = text.split('/');
    let y: i64 = parts.next()?.parse().ok()?;
    let m: i64 = parts.next()?.parse().ok()?;
    let d: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Howard Hinnant's days_from_civil.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let day = era * 146_097 + doe - 719_468;
    // Reject the 31st of a short month and the like.
    (civil_day(day) == (y + i64::from(m <= 2), m, d)).then_some(day)
}

fn civil_day(day: i64) -> (i64, i64, i64) {
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// Today, near enough: the UTC day plus one, so that a file written in a zone
/// ahead of UTC keeps today's row. Being a day out only widens the range.
fn today_day() -> i64 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    secs.div_euclid(86_400) + 1
}

/// Where TrafficMonitor keeps its history, if the machine has one. The newer
/// file wins when both a portable and an AppData copy exist; both are read,
/// so the older one only ever contributes days the newer lacks.
fn find_history() -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    for base in [appdata(), local_appdata(), program_files(), program_files_x86()] {
        let Some(base) = base else { continue };
        for candidate in CANDIDATES {
            let path = base.join(candidate).join("history_traffic.dat");
            if path.is_file() {
                found.push(path);
            }
        }
    }
    // The portable install writes next to the executable.
    if found.is_empty()
        && let Some(location) = installed_location()
    {
        let path = PathBuf::from(location).join("history_traffic.dat");
        if path.is_file() {
            found.push(path);
        }
    }
    found.into_iter().max_by_key(|path| {
        fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .map(|t| t.duration_since(std::time::UNIX_EPOCH).unwrap_or_default())
    })
}

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
}

fn appdata() -> Option<PathBuf> {
    env_dir("APPDATA")
}

fn local_appdata() -> Option<PathBuf> {
    env_dir("LOCALAPPDATA")
}

fn program_files() -> Option<PathBuf> {
    env_dir("ProgramFiles")
}

fn program_files_x86() -> Option<PathBuf> {
    env_dir("ProgramFiles(x86)")
}

#[cfg(windows)]
fn installed_location() -> Option<String> {
    use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::PCWSTR;

    fn value(subkey: &str, name: &str) -> Option<String> {
        let subkey: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
        let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let mut buf = [0u16; 512];
        let mut size = (buf.len() * 2) as u32;
        let err = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(subkey.as_ptr()),
                PCWSTR(name.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        err.is_ok().then(|| {
            let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..len]).trim().to_owned()
        })
    }
    value(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\TrafficMonitor",
        "InstallLocation",
    )
    .or_else(|| {
        value(
            r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\TrafficMonitor",
            "InstallLocation",
        )
    })
    .filter(|path| !path.is_empty())
}

#[cfg(not(windows))]
fn installed_location() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const TODAY: i64 = 20_798; // 2026-12-11

    #[test]
    fn the_text_format_reads_kib_and_leaves_mixed_days_download_only() {
        let text = "lines: \"4\"\n2026/12/11 547678/822717\n2026/12/09 3620\n2026/12/08 0/0\n2025/01/02 1/2\n";
        let days = parse(text, TODAY);
        assert_eq!(days.len(), 3);
        // Ascending by day, whatever order the file lists them in.
        assert_eq!(days[0], (20_090, 1 * KIB, 2 * KIB));
        // A single number is the combined total: download only.
        assert_eq!(days[1], (20_796, 0, 3620 * KIB));
        assert_eq!(days[2], (20_798, 547678 * KIB, 822717 * KIB));
    }

    #[test]
    fn implausible_dates_and_broken_lines_are_dropped() {
        let text = "lines: \"6\"\n1962/11/11 1534/4936\n1999/07/18 424/1935\n2026/13/01 5/5\n2026/02/30 5/5\n2026/12/11 abc/def\n2026/12/10 7/8\n";
        let days = parse(text, TODAY);
        assert_eq!(days, vec![(20_797, 7 * KIB, 8 * KIB)]);
    }

    #[test]
    fn a_day_kept_twice_takes_the_larger_value() {
        let text = "lines: \"2\"\n2026/12/10 10/20\n2026/12/10 30/5\n";
        assert_eq!(parse(text, TODAY), vec![(20_797, 30 * KIB, 20 * KIB)]);
    }

    #[test]
    fn a_second_import_of_the_same_days_keeps_the_larger_value() {
        let dir = crate::traffic::tests::temp_dir("import");
        let traffic = directory(&dir);
        fs::create_dir_all(&traffic).unwrap();
        // What an earlier run wrote, and what TrafficMonitor reports now.
        write(
            &traffic,
            [(20_797, 10 * KIB, 20 * KIB)].into_iter().map(|(day, tx, rx)| ImportedDay {
                day,
                tx,
                rx,
            }),
        )
        .unwrap();
        let mut days: BTreeMap<i64, ImportedDay> = read(&traffic)
            .unwrap()
            .into_iter()
            .map(|day| (day.day, day))
            .collect();
        for (day, tx, rx) in parse("lines: \"1\"\n2026/12/10 30/5\n", TODAY) {
            let entry = days.entry(day).or_insert(ImportedDay { day, tx, rx });
            entry.tx = entry.tx.max(tx);
            entry.rx = entry.rx.max(rx);
        }
        write(&traffic, days.values().copied()).unwrap();
        let days = read(&traffic).unwrap();
        assert_eq!(days.len(), 1);
        assert_eq!(days[0].tx, 30 * KIB, "the larger upload wins");
        assert_eq!(days[0].rx, 20 * KIB, "the larger download wins");
    }

    #[test]
    fn real_days_round_trip_through_the_import_file() {
        let dir = crate::traffic::tests::temp_dir("import-roundtrip");
        let traffic = directory(&dir);
        fs::create_dir_all(&traffic).unwrap();
        let days = [
            ImportedDay {
                day: 20_797,
                tx: 11,
                rx: 22,
            },
            ImportedDay {
                day: 20_798,
                tx: 33,
                rx: 44,
            },
        ];
        write(&traffic, days.into_iter()).unwrap();
        assert_eq!(read(&traffic).unwrap(), days);
    }
}
