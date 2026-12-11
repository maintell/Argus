//! The recorder that turns a sample's cumulative adapter counters into the
//! per-hour ledger described in the module above.
use super::*;

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::time::{Duration, Instant};

use crate::Snapshot;

/// A gap longer than this between samples is not attributed to the hour it
/// resumes in: Argus was not watching, so the bytes are unknown.
const MAX_SAMPLE_GAP_MS: i64 = 60_000;
/// How often the hour in progress is rewritten, ms.
const FLUSH_MS: i64 = 60_000;
/// Seconds a single sample interval may contribute as covered, at most.
const MAX_COVERED_SECS: i64 = 60;

/// Records per-adapter traffic into `<history>/traffic/YYYY.bin`.
pub struct TrafficRecorder {
    dir: PathBuf,
    year: Option<i32>,
    file: Option<File>,
    /// Offset where the hour record in progress starts.
    record_start: u64,
    /// Adapters this year's file defines, in index order.
    nics: Vec<NicMeta>,
    /// How many of `nics` the file already defines.
    defined: usize,
    /// The hour in progress.
    hour: Option<HourBucket>,
    /// Cumulative counters at the previous sample, by adapter GUID.
    prev: HashMap<String, (u64, u64)>,
    /// Timestamp of the previous sample.
    last_ts: Option<i64>,
    /// When the hour in progress was last written.
    flushed_at: Option<Instant>,
}

struct HourBucket {
    hour: i64,
    coverage: u32,
    /// Bytes per adapter index in this hour.
    nics: BTreeMap<u16, (u64, u64)>,
}

impl TrafficRecorder {
    /// Opens the ledger in the history directory's `traffic` folder.
    pub fn start(dir: PathBuf) -> Self {
        Self {
            dir,
            year: None,
            file: None,
            record_start: 0,
            nics: Vec::new(),
            defined: 0,
            hour: None,
            prev: HashMap::new(),
            last_ts: None,
            flushed_at: None,
        }
    }

    /// Adds one sample. It only touches the disk when an hour ends, when a new
    /// adapter appears, and at most once a minute otherwise.
    pub fn record(&mut self, s: &Snapshot) {
        if s.timestamp <= 0 {
            return;
        }
        let gap = self
            .last_ts
            .map(|last| s.timestamp.saturating_sub(last))
            .filter(|gap| *gap > 0 && *gap <= MAX_SAMPLE_GAP_MS);
        self.last_ts = Some(s.timestamp);

        let hour = s.timestamp.div_euclid(HOUR_MS) * HOUR_MS;
        if self.hour.as_ref().map(|h| h.hour) != Some(hour) {
            self.flush(true);
            if self.sync_year(hour).is_err() {
                self.hour = None;
                return;
            }
            self.hour = Some(HourBucket {
                hour,
                coverage: 0,
                nics: BTreeMap::new(),
            });
        }
        if let Some(gap) = gap {
            let secs = (gap / 1000).clamp(0, MAX_COVERED_SECS);
            if let Some(bucket) = self.hour.as_mut() {
                bucket.coverage = bucket.coverage.saturating_add(secs as u32).min(3600);
            }
        }
        let mut new_adapter = false;
        let mut deltas: Vec<(u16, u64, u64)> = Vec::new();
        for nic in &s.hardware.nics {
            let guid = &nic.info.history_guid;
            if guid.is_empty() {
                continue;
            }
            let total = (nic.rx_total, nic.tx_total);
            let delta = self
                .prev
                .get(guid)
                .filter(|(rx, tx)| total.0 >= *rx && total.1 >= *tx)
                .map(|(rx, tx)| (total.0 - rx, total.1 - tx));
            self.prev.insert(guid.clone(), total);
            // A counter that went backwards (reset, driver reload, reboot)
            // moves the baseline only: this sample adds nothing.
            let Some((drx, dtx)) = delta else {
                continue;
            };
            if drx == 0 && dtx == 0 {
                continue;
            }
            let index = match self.index_of(guid) {
                Some(index) => index,
                None => {
                    if self.nics.len() >= usize::from(u16::MAX) {
                        continue;
                    }
                    self.nics.push(NicMeta {
                        guid: guid.clone(),
                        name: nic.info.name.clone(),
                        model: nic.info.description.clone(),
                        kind: nic.info.kind.to_owned(),
                    });
                    new_adapter = true;
                    (self.nics.len() - 1) as u16
                }
            };
            deltas.push((index, drx, dtx));
        }
        if let Some(bucket) = self.hour.as_mut() {
            for (index, rx, tx) in deltas {
                let slot = bucket.nics.entry(index).or_insert((0, 0));
                slot.0 = slot.0.saturating_add(rx);
                slot.1 = slot.1.saturating_add(tx);
            }
        }
        // New definitions must precede the hour record that names them, and
        // the record itself is rewritten at least once a minute.
        let due = self
            .flushed_at
            .is_none_or(|at| at.elapsed() >= Duration::from_millis(FLUSH_MS as u64));
        if new_adapter || due {
            self.flush(false);
        }
    }

    fn index_of(&self, guid: &str) -> Option<u16> {
        self.nics
            .iter()
            .position(|meta| meta.guid == guid)
            .and_then(|index| u16::try_from(index).ok())
    }

    /// Writes the hour in progress. With `final_record`, the next write starts
    /// a new record after this one instead of replacing it.
    pub fn flush(&mut self, final_record: bool) {
        let Some(bucket) = self.hour.take() else {
            return;
        };
        if self.file.is_none() {
            self.hour = Some(bucket);
            return;
        }
        let mut bytes = Vec::new();
        for (index, meta) in self.nics.iter().enumerate().skip(self.defined) {
            let mut payload = Vec::new();
            payload.extend_from_slice(&(index as u16).to_le_bytes());
            for text in [&meta.guid, &meta.name, &meta.model, &meta.kind] {
                payload.extend_from_slice(&(text.len() as u16).to_le_bytes());
                payload.extend_from_slice(text.as_bytes());
            }
            frame(TAG_ADAPTER, &payload, &mut bytes);
        }
        let definitions = bytes.len() as u64;
        let mut payload = Vec::new();
        payload.extend_from_slice(&bucket.hour.to_le_bytes());
        payload.extend_from_slice(&bucket.coverage.to_le_bytes());
        payload.extend_from_slice(&(bucket.nics.len() as u16).to_le_bytes());
        for (index, (rx, tx)) in &bucket.nics {
            payload.extend_from_slice(&index.to_le_bytes());
            payload.extend_from_slice(&rx.to_le_bytes());
            payload.extend_from_slice(&tx.to_le_bytes());
        }
        frame(TAG_HOUR, &payload, &mut bytes);
        let start = self.record_start;
        let written = match self.file.as_mut() {
            Some(file) => file
                .seek(SeekFrom::Start(start))
                .and_then(|_| file.write_all(&bytes))
                .and_then(|_| {
                    let end = start + bytes.len() as u64;
                    file.set_len(end)?;
                    file.flush()
                }),
            None => Ok(()),
        };
        if written.is_err() {
            self.hour = Some(bucket);
            return;
        }
        self.defined = self.nics.len();
        let end = start + bytes.len() as u64;
        if final_record {
            self.record_start = end;
            self.flushed_at = None;
        } else {
            self.record_start = start + definitions;
            self.flushed_at = Some(Instant::now());
            self.hour = Some(bucket);
        }
    }

    /// Stops recording, writing the hour in progress.
    pub fn stop(&mut self) {
        self.flush(true);
        self.file = None;
        self.hour = None;
        self.last_ts = None;
    }

    /// Deletes the ledger. The caller stops the recorder first.
    pub fn clear(&mut self) {
        self.file = None;
        self.hour = None;
        self.year = None;
        self.nics.clear();
        self.defined = 0;
        self.prev.clear();
        self.last_ts = None;
        let _ = clear(&self.dir);
    }

    /// Opens this hour's year file, rebuilding what the file already defines.
    fn sync_year(&mut self, hour: i64) -> io::Result<()> {
        let year = year_of_day(hour.div_euclid(86_400_000));
        if self.year == Some(year) && self.file.is_some() {
            return Ok(());
        }
        self.file = None;
        self.year = Some(year);
        self.nics.clear();
        self.defined = 0;
        self.prev.clear();
        self.last_ts = None;
        fs::create_dir_all(&self.dir)?;
        let path = year_path(&self.dir, year);
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let scanned = scan(&bytes);
        if (scanned.end as usize) < bytes.len() {
            // A torn tail from an earlier run: cut it, so appends parse.
            file.set_len(scanned.end)?;
        }
        file.seek(SeekFrom::Start(scanned.end))?;
        if scanned.end == 0 {
            file.write_all(MAGIC)?;
            file.write_all(&[VERSION])?;
            file.flush()?;
            self.record_start = 5;
        } else {
            self.record_start = scanned.end;
        }
        self.nics = scanned.nics;
        self.defined = self.nics.len();
        self.file = Some(file);
        self.flushed_at = None;
        Ok(())
    }
}

/// What an existing year file already holds, as far as a restart needs it.
struct Scanned {
    nics: Vec<NicMeta>,
    /// Offset just past the last complete record.
    end: u64,
}

fn scan(bytes: &[u8]) -> Scanned {
    let mut scanned = Scanned {
        nics: Vec::new(),
        end: 0,
    };
    if bytes.len() < 5 || &bytes[..4] != MAGIC || bytes[4] != VERSION {
        return scanned;
    }
    let mut at = 5usize;
    while at + 7 <= bytes.len() {
        let tag = bytes[at];
        let len = usize::from(u16::from_le_bytes([bytes[at + 1], bytes[at + 2]]));
        if len > MAX_RECORD || at + 7 + len > bytes.len() {
            break;
        }
        let payload = &bytes[at + 3..at + 3 + len];
        let sum = u32::from_le_bytes([
            bytes[at + 3 + len],
            bytes[at + 4 + len],
            bytes[at + 5 + len],
            bytes[at + 6 + len],
        ]);
        if checksum(payload) != sum {
            break;
        }
        if tag == TAG_ADAPTER {
            let mut r = Reader {
                bytes: payload,
                at: 0,
            };
            if let Some(index) = r.u16()
                && let Some(guid) = r.text()
                && let Some(name) = r.text()
                && let Some(model) = r.text()
                && let Some(kind) = r.text()
            {
                let index = usize::from(index);
                if scanned.nics.len() <= index {
                    scanned.nics.resize(index + 1, NicMeta::default());
                }
                scanned.nics[index] = NicMeta {
                    guid,
                    name,
                    model,
                    kind,
                };
            }
        }
        at += 7 + len;
        scanned.end = at as u64;
    }
    scanned
}
