//! Use of the FIC: how often each FIG and each entry in it (service, sub-channel, ..) is repeated.

use std::collections::{BTreeMap, VecDeque};

use serde::Serialize;

use super::fic::Fig;
use super::frame::DetiTag;

const FRAME_MS: u64 = 24;
/// period covered by the statistics
const WINDOW_FRAMES: u64 = 10_000 / FRAME_MS;
/// how often they are updated
const UPDATE_FRAMES: u64 = 1000 / FRAME_MS;
/// entries not seen for this time are dropped
const ENTRY_TIMEOUT_FRAMES: u64 = 30_000 / FRAME_MS;
/// bytes of a FIB without its CRC
const FIB_LEN: usize = 30;

/// A FIG as carried in a FIB, also if it is not decoded
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CarriedFig {
    pub kind: u8,
    pub ext: u8,
    /// bytes, including the FIG header
    pub len: usize,
    /// FIG of the next multiplex configuration
    pub next_config: bool,
    /// what it has information about, empty if this is not known
    pub entries: Vec<FigEntryId>,
}

/// SubChId, SCId, SId or cluster, depending on the FIG
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct FigEntryId {
    pub id: u32,
    /// component of the service, for FIG 0/8 and 0/13
    pub scids: Option<u8>,
}

impl CarriedFig {
    /// `data`: FIG data field, `fig`: the same decoded
    pub fn new(kind: u8, data: &[u8], fig: Option<&Fig>) -> Self {
        let header = data.first().copied().unwrap_or(0);
        let ext = header & if kind == 0 { 0x1F } else { 0x07 };

        Self {
            kind,
            ext,
            len: data.len() + 1,
            // the flag has another meaning in SI
            next_config: kind == 0
                && matches!(ext, 1 | 2 | 3 | 4 | 7 | 8 | 13 | 14)
                && header & 0x80 != 0,
            entries: fig.map(entries).unwrap_or_default(),
        }
    }
}

fn entries(fig: &Fig) -> Vec<FigEntryId> {
    let entry = |id: u32| FigEntryId { id, scids: None };
    let component = |id: u32, scids: u8| FigEntryId {
        id,
        scids: Some(scids),
    };

    let mut entries: Vec<_> = match fig {
        Fig::F0_1(f) => f.subchannels.iter().map(|s| entry(s.id.into())).collect(),
        Fig::F0_2(f) => f.services.iter().map(|s| entry(s.sid)).collect(),
        Fig::F0_3(f) => f.components.iter().map(|c| entry(c.scid.into())).collect(),
        Fig::F0_5(f) => f.services.iter().map(|s| entry(s.scid.into())).collect(),
        Fig::F0_8(f) => f
            .components
            .iter()
            .map(|c| component(c.sid, c.scids))
            .collect(),
        Fig::F0_13(f) => f
            .services
            .iter()
            .map(|s| component(s.sid, s.scids))
            .collect(),
        Fig::F0_17(f) => f.services.iter().map(|s| entry(s.sid.into())).collect(),
        Fig::F0_18(f) => f.services.iter().map(|s| entry(s.sid.into())).collect(),
        Fig::F0_19(f) => f
            .announcements
            .iter()
            .map(|a| entry(a.cluster.into()))
            .collect(),
        Fig::F1_1(f) => vec![entry(f.sid.into())],
        Fig::F1_5(f) => vec![entry(f.sid)],
        _ => Vec::new(),
    };
    // FIG 0/2 has an entry per component
    entries.sort();
    entries.dedup();
    entries
}

/// Nominal repetition interval in ms: EN 300 401 (6.1, 8.1), TS 103 176 (5.1, table 1).
///
/// None: depends on the situation (announcement switching), or is a database to be complete
/// within 2 minutes (0/6, 0/21, 0/24), which can not be told from single FIGs.
/// FIG 0/8 may be as slow as once per second for components with data applications only, this is
/// not distinguished.
fn nominal_ms(kind: u8, ext: u8) -> Option<u32> {
    match (kind, ext) {
        (0, 0..=4 | 7 | 14) => Some(96),
        (0, 5 | 8 | 9 | 10 | 13 | 15 | 17 | 18 | 20 | 25) => Some(1000),
        (1 | 2, _) => Some(1000),
        _ => None,
    }
}

/// Use of the FIC over the last `duration_ms`
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct FicStats {
    pub duration_ms: u32,
    /// bytes available in the FIBs received without error
    pub capacity: usize,
    /// bytes used by FIGs, the rest is padding
    pub used: usize,
    /// by type and extension
    pub figs: Vec<FigStats>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FigStats {
    pub kind: u8,
    pub ext: u8,
    pub count: usize,
    pub bytes: usize,
    /// nominal repetition interval of each entry, if there is a single one
    pub nominal_ms: Option<u32>,
    /// a single one with id 0 if the FIG has no entries or is not decoded
    pub entries: Vec<FigEntryStats>,
}

/// Repetition of an entry. Intervals with reception errors are left out.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FigEntryStats {
    pub id: u32,
    pub scids: Option<u8>,
    /// average interval, None if it was not repeated yet
    pub interval_ms: Option<u32>,
    /// longest interval, including the one since it was last seen
    pub longest_ms: Option<u32>,
}

impl FigStats {
    /// average interval of the entry that is repeated the least
    pub fn interval_ms(&self) -> Option<u32> {
        self.entries.iter().filter_map(|e| e.interval_ms).max()
    }

    pub fn longest_ms(&self) -> Option<u32> {
        self.entries.iter().filter_map(|e| e.longest_ms).max()
    }
}

type FigKey = (u8, u8);

/// Collects the statistics. Times are frame numbers.
#[derive(Debug, Default)]
pub struct FicMonitor {
    frame: u64,
    started: Option<u64>,
    // per frame: frame, capacity
    fibs: VecDeque<(u64, usize)>,
    // per FIG: frame, type, bytes
    figs: VecDeque<(u64, FigKey, usize)>,
    // when an entry was seen: in the window and once before
    seen: BTreeMap<(FigKey, FigEntryId), VecDeque<u64>>,
    // frames before which something was lost
    lost: VecDeque<u64>,
}

impl FicMonitor {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// `missing`: frames lost before this one. Returns the statistics about once per second.
    pub fn feed(&mut self, tag: &DetiTag, missing: usize) -> Option<FicStats> {
        let previous = self.frame;
        self.frame += 1 + missing as u64;
        let now = self.frame;
        self.started.get_or_insert(now);

        if missing > 0 || tag.fib_errors > 0 {
            self.lost.push_back(now);
        }
        self.fibs
            .push_back((now, (tag.fibs - tag.fib_errors) * FIB_LEN));

        for fig in &tag.carried {
            let key = (fig.kind, fig.ext);
            self.figs.push_back((now, key, fig.len));
            if fig.next_config {
                continue;
            }
            let whole = [FigEntryId { id: 0, scids: None }];
            let entries = if fig.entries.is_empty() {
                &whole[..]
            } else {
                &fig.entries
            };
            for entry in entries {
                let times = self.seen.entry((key, *entry)).or_default();
                times.push_back(now);
            }
        }

        self.trim();
        // the frame in which it is due may be a missing one
        (now / UPDATE_FRAMES > previous / UPDATE_FRAMES).then(|| self.stats())
    }

    fn trim(&mut self) {
        let start = (self.frame + 1).saturating_sub(WINDOW_FRAMES);
        let oldest = self.frame.saturating_sub(ENTRY_TIMEOUT_FRAMES);

        while self.fibs.front().is_some_and(|(t, _)| *t < start) {
            self.fibs.pop_front();
        }
        while self.figs.front().is_some_and(|(t, ..)| *t < start) {
            self.figs.pop_front();
        }
        while self.lost.front().is_some_and(|t| *t < oldest) {
            self.lost.pop_front();
        }
        self.seen.retain(|_, times| {
            while times.get(1).is_some_and(|t| *t < start) {
                times.pop_front();
            }
            times.back().is_some_and(|t| *t >= oldest)
        });
    }

    fn stats(&self) -> FicStats {
        let mut figs: BTreeMap<FigKey, FigStats> = BTreeMap::new();
        let new = |(kind, ext): FigKey| FigStats {
            kind,
            ext,
            count: 0,
            bytes: 0,
            nominal_ms: nominal_ms(kind, ext),
            entries: Vec::new(),
        };

        for (_, key, bytes) in &self.figs {
            let fig = figs.entry(*key).or_insert_with(|| new(*key));
            fig.count += 1;
            fig.bytes += bytes;
        }
        for ((key, entry), times) in &self.seen {
            let fig = figs.entry(*key).or_insert_with(|| new(*key));
            fig.entries.push(self.entry_stats(*entry, times));
        }

        let started = self.started.unwrap_or(self.frame);
        FicStats {
            duration_ms: ((self.frame - started + 1).min(WINDOW_FRAMES) * FRAME_MS) as u32,
            capacity: self.fibs.iter().map(|(_, bytes)| bytes).sum(),
            used: self.figs.iter().map(|(.., bytes)| bytes).sum(),
            figs: figs.into_values().collect(),
        }
    }

    fn entry_stats(&self, entry: FigEntryId, times: &VecDeque<u64>) -> FigEntryStats {
        // nothing lost after `from` up to and including `to`
        let complete = |from: u64, to: u64| !self.lost.iter().any(|t| from < *t && *t <= to);
        let ms = |frames: u64| (frames * FRAME_MS) as u32;

        let intervals: Vec<u64> = times
            .iter()
            .zip(times.iter().skip(1))
            .filter(|(from, to)| complete(**from, **to))
            .map(|(from, to)| to - from)
            .collect();
        let count = intervals.len() as u64;
        let total: u64 = intervals.iter().sum();

        // not repeated for longer than ever before
        let open = times
            .back()
            .filter(|last| complete(**last, self.frame))
            .map(|last| self.frame - last);

        FigEntryStats {
            id: entry.id,
            scids: entry.scids,
            interval_ms: (count > 0).then(|| (ms(total) as u64 / count) as u32),
            longest_ms: intervals.into_iter().chain(open).max().map(ms),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fig(kind: u8, ext: u8, len: usize, ids: &[u32]) -> CarriedFig {
        CarriedFig {
            kind,
            ext,
            len,
            next_config: false,
            entries: ids
                .iter()
                .map(|id| FigEntryId {
                    id: *id,
                    scids: None,
                })
                .collect(),
        }
    }

    // feed frames 1..=count, returns the last statistics
    fn run(
        monitor: &mut FicMonitor,
        count: u64,
        figs: impl Fn(u64) -> Vec<CarriedFig>,
        lost: impl Fn(u64) -> bool,
    ) -> FicStats {
        let mut latest = None;
        let mut missing = 0;
        for frame in 1..=count {
            if lost(frame) {
                missing += 1;
                continue;
            }
            let tag = DetiTag {
                cif_count: 0,
                timestamp: None,
                figs: Vec::new(),
                carried: figs(frame),
                fibs: 3,
                fib_errors: 0,
                rfudf: Vec::new(),
            };
            latest = monitor.feed(&tag, missing).or(latest);
            missing = 0;
        }
        latest.unwrap()
    }

    #[test]
    fn measures_each_entry_of_a_fig() {
        // sub-channel 1 in every 4th frame, 2 only in every 8th
        let figs = |frame: u64| match frame % 8 {
            0 => vec![fig(0, 1, 10, &[1, 2])],
            4 => vec![fig(0, 1, 6, &[1])],
            _ => vec![],
        };
        let stats = run(&mut FicMonitor::default(), 451, figs, |_| false);

        let f = &stats.figs[0];
        assert_eq!((f.kind, f.ext, f.nominal_ms), (0, 1, Some(96)));
        assert_eq!(f.entries[0].interval_ms, Some(96));
        assert_eq!(f.entries[1].interval_ms, Some(192));
        assert_eq!((f.interval_ms(), f.longest_ms()), (Some(192), Some(192)));

        // window of 416 frames with 3 FIBs, 52 times both FIGs
        assert_eq!(stats.duration_ms, 416 * 24);
        assert_eq!(stats.capacity, 416 * 90);
        assert_eq!((f.count, f.bytes, stats.used), (104, 832, 832));
    }

    #[test]
    fn shows_entries_that_are_not_repeated_any_more() {
        let figs = |frame: u64| match frame {
            41 | 82 => vec![fig(1, 1, 22, &[7])],
            _ => vec![],
        };
        let stats = run(&mut FicMonitor::default(), 246, figs, |_| false);
        let entry = &stats.figs[0].entries[0];
        assert_eq!(entry.interval_ms, Some(41 * 24));
        assert_eq!(entry.longest_ms, Some((246 - 82) * 24));

        // dropped after 30 s
        let stats = run(&mut FicMonitor::default(), 1353, figs, |_| false);
        assert!(stats.figs.is_empty());
    }

    #[test]
    fn leaves_out_intervals_with_lost_frames() {
        // every 4th frame, the one at 100 is lost
        let figs = |frame: u64| match frame % 4 {
            0 => vec![fig(0, 0, 5, &[])],
            _ => vec![],
        };
        let stats = run(&mut FicMonitor::default(), 205, figs, |f| f == 100);
        let fig = &stats.figs[0];
        assert_eq!((fig.interval_ms(), fig.longest_ms()), (Some(96), Some(96)));
    }

    #[test]
    fn updates_also_if_the_frame_is_lost_in_which_it_is_due() {
        let figs = |_| vec![fig(0, 0, 5, &[])];
        let stats = run(&mut FicMonitor::default(), 42, figs, |f| f == 41);
        assert_eq!((stats.figs[0].count, stats.duration_ms), (41, 42 * 24));
    }

    #[test]
    fn next_configuration_only_counts_for_the_load() {
        let figs = |_| {
            vec![CarriedFig {
                next_config: true,
                ..fig(0, 1, 10, &[1])
            }]
        };
        let stats = run(&mut FicMonitor::default(), 41, figs, |_| false);
        assert_eq!(stats.used, 410);
        assert!(stats.figs[0].entries.is_empty());
    }

    #[test]
    fn reads_the_header_of_undecoded_figs() {
        // FIG 0/7 and FIG 0/1 of the next configuration, FIG 2/1
        let f = CarriedFig::new(0, &[0x07, 0x10, 0x00], None);
        assert_eq!((f.ext, f.len, f.next_config), (7, 4, false));
        assert!(CarriedFig::new(0, &[0x81, 0, 0, 0], None).next_config);
        // continuation of a database, not a configuration
        assert!(!CarriedFig::new(0, &[0x86, 0, 0], None).next_config);
        assert_eq!(CarriedFig::new(2, &[0xF9], None).ext, 1);
    }
}
