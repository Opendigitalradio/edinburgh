//! Service following: where else a service can be received (EN 300 401, 8.1.8, 8.1.10, 8.1.15 and
//! TS 103 176, 5).
//!
//! The information is a database, signalled in parts that are repeated every 2 minutes. There is
//! no way to tell whether it is complete.

use serde::Serialize;

use super::fic::{Fig0_21, Fig0_24, Fig0_6};

/// Entries are repeated every 2 minutes, in large ensembles at a third of this rate
/// (TS 103 176, 4). They are removed without this.
const TIMEOUT_FRAMES: u64 = 3 * 120_000 / 24;

#[derive(Debug, Clone, Default, Serialize)]
pub struct Following {
    /// same or related services (FIG 0/6)
    pub links: Vec<LinkageSet>,
    /// other ensembles with a service (FIG 0/24)
    pub ensembles: Vec<ServiceEnsembles>,
    /// frequencies of ensembles and of services outside of DAB (FIG 0/21)
    pub frequencies: Vec<FrequencyInfo>,
}

/// Services to choose from if one of them is not received
#[derive(Debug, Clone, Serialize)]
pub struct LinkageSet {
    /// linkage set number
    pub lsn: u16,
    /// data services, otherwise programmes
    pub data: bool,
    /// the same content, otherwise related content
    pub hard: bool,
    pub international: bool,
    /// otherwise prepared for other times of the day
    pub active: bool,
    /// the only purpose is to prevent that receivers switch to the FM service with the same id
    pub dead: bool,
    /// the first one is carried in this ensemble
    pub services: Vec<LinkedService>,
    #[serde(skip)]
    parts: Parts<LinkedService>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct LinkedService {
    pub bearer: Bearer,
    /// SId or PI code
    pub id: u32,
    /// None: the one of the ensemble (or part of the id)
    pub ecc: Option<u8>,
    pub low_preference: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Bearer {
    Dab,
    FmRds,
    Drm,
    Amss,
    /// FIG 0/6 does not tell which one
    DrmOrAmss,
}

#[derive(Debug, Clone, Serialize)]
pub struct ServiceEnsembles {
    pub sid: u32,
    /// 32 bit SId
    pub data: bool,
    /// the service is not carried in this ensemble
    pub other: bool,
    pub eids: Vec<u16>,
    #[serde(skip)]
    parts: Parts<u16>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FrequencyInfo {
    pub bearer: Bearer,
    /// EId, PI code or SId
    pub id: u32,
    /// about another ensemble, or a service not carried in this one
    pub other: bool,
    pub frequencies: Vec<Frequency>,
    // to be told apart by receivers, but reserved
    #[serde(skip)]
    rfa: u16,
    #[serde(skip)]
    parts: Parts<Frequency>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Frequency {
    pub khz: u32,
    /// geographically adjacent area (DAB only)
    pub adjacent: Option<bool>,
    /// DAB: can be switched to without interruption, others: the delay of DAB is compensated
    pub continuity: bool,
}

/// Entry of the database, received in parts: the start, and any number of continuations
#[derive(Debug, Clone)]
struct Parts<T> {
    start: Vec<T>,
    rest: Vec<T>,
    last_seen: u64,
}

impl<T: Clone + PartialEq> Parts<T> {
    fn new(frame: u64) -> Self {
        Self {
            start: Vec::new(),
            rest: Vec::new(),
            last_seen: frame,
        }
    }

    /// returns all items if they changed
    fn add(&mut self, is_start: bool, items: &[T], frame: u64) -> Option<Vec<T>> {
        self.last_seen = frame;

        if is_start {
            if self.start == items {
                return None;
            }
            // the order is constant: this is a new definition, if there was one before
            if !self.start.is_empty() {
                self.rest.clear();
            }
            self.start = items.to_vec();
        } else {
            let known = self.rest.len();
            for item in items {
                if !self.rest.contains(item) {
                    self.rest.push(item.clone());
                }
            }
            if self.rest.len() == known {
                return None;
            }
        }

        Some([&self.start[..], &self.rest[..]].concat())
    }
}

/// index of the entry, added if there is none yet
fn find_or_add<T>(list: &mut Vec<T>, is: impl Fn(&T) -> bool, new: impl FnOnce() -> T) -> usize {
    list.iter().position(is).unwrap_or_else(|| {
        list.push(new());
        list.len() - 1
    })
}

/// returns true if there was one
fn remove<T>(list: &mut Vec<T>, is: impl Fn(&T) -> bool) -> bool {
    let count = list.len();
    list.retain(|entry| !is(entry));
    list.len() < count
}

impl Following {
    /// returns true if it changed, as the other ones
    pub(super) fn apply_links(&mut self, fig: &Fig0_6, frame: u64) -> bool {
        let mut updated = false;

        for link in &fig.links {
            let is = |l: &LinkageSet| {
                (l.lsn, l.data, l.hard, l.international)
                    == (link.lsn, fig.is_data(), link.hard, link.international)
            };

            let Some(services) = &link.services else {
                if fig.is_start() {
                    // is going to change
                    updated |= remove(&mut self.links, is);
                } else if let Some(set) = self.links.iter_mut().find(|l| is(l)) {
                    updated |= set.active != link.active;
                    set.active = link.active;
                }
                continue;
            };

            let index = find_or_add(&mut self.links, is, || {
                updated = true;
                LinkageSet {
                    lsn: link.lsn,
                    data: fig.is_data(),
                    hard: link.hard,
                    international: link.international,
                    active: link.active,
                    dead: false,
                    services: Vec::new(),
                    parts: Parts::new(frame),
                }
            });
            let set = &mut self.links[index];
            updated |= set.active != link.active;
            set.active = link.active;

            if fig.is_start() {
                updated |= set.dead != link.dead;
                set.dead = link.dead;
            }
            if let Some(services) = set.parts.add(fig.is_start(), services, frame) {
                set.services = services;
                updated = true;
            }
        }

        updated
    }

    pub(super) fn apply_ensembles(&mut self, fig: &Fig0_24, frame: u64) -> bool {
        let mut updated = false;

        for entry in &fig.services {
            let is = |s: &ServiceEnsembles| {
                (s.sid, s.data, s.other) == (entry.sid, fig.is_data(), fig.is_other())
            };

            if entry.eids.is_empty() {
                updated |= remove(&mut self.ensembles, is);
                continue;
            }

            let index = find_or_add(&mut self.ensembles, is, || ServiceEnsembles {
                sid: entry.sid,
                data: fig.is_data(),
                other: fig.is_other(),
                eids: Vec::new(),
                parts: Parts::new(frame),
            });
            let service = &mut self.ensembles[index];
            if let Some(eids) = service.parts.add(fig.is_start(), &entry.eids, frame) {
                service.eids = eids;
                updated = true;
            }
        }

        updated
    }

    pub(super) fn apply_frequencies(&mut self, fig: &Fig0_21, frame: u64) -> bool {
        let mut updated = false;

        for (i, entry) in fig.entries.iter().enumerate() {
            // the most significant byte of 24 bit ids is missing if there are no frequencies
            let is = |f: &FrequencyInfo| {
                (f.bearer, f.id & 0xFFFF, f.other, f.rfa)
                    == (entry.bearer, entry.id & 0xFFFF, fig.is_other(), entry.rfa)
            };

            let Some(frequencies) = &entry.frequencies else {
                updated |= remove(&mut self.frequencies, is);
                continue;
            };

            let index = find_or_add(&mut self.frequencies, is, || {
                updated = true;
                FrequencyInfo {
                    bearer: entry.bearer,
                    id: entry.id,
                    other: fig.is_other(),
                    frequencies: Vec::new(),
                    rfa: entry.rfa,
                    parts: Parts::new(frame),
                }
            });
            let info = &mut self.frequencies[index];

            // an ensemble may be listed more than once, e.g. with and without continuity
            let is_first = !fig.entries[..i]
                .iter()
                .any(|e| (e.bearer, e.id, e.rfa) == (entry.bearer, entry.id, entry.rfa));
            let is_start = fig.is_start() && is_first;

            if let Some(frequencies) = info.parts.add(is_start, frequencies, frame) {
                info.frequencies = frequencies;
                updated = true;
            }
        }

        updated
    }

    pub(super) fn remove_expired(&mut self, frame: u64) -> bool {
        let expired = |last_seen: u64| frame - last_seen > TIMEOUT_FRAMES;

        remove(&mut self.links, |l| expired(l.parts.last_seen))
            | remove(&mut self.ensembles, |s| expired(s.parts.last_seen))
            | remove(&mut self.frequencies, |f| expired(f.parts.last_seen))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dab::fic::{FicDecoder, Fig};

    // returns true if it changed
    fn apply(following: &mut Following, hex: &str, frame: u64) -> bool {
        let data: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        match FicDecoder::decode_fig0(&data).unwrap() {
            Fig::F0_6(fig) => following.apply_links(&fig, frame),
            Fig::F0_21(fig) => following.apply_frequencies(&fig, frame),
            Fig::F0_24(fig) => following.apply_ensembles(&fig, frame),
            other => panic!("unexpected {other:?}"),
        }
    }

    fn ids(set: &LinkageSet) -> Vec<(Bearer, u32)> {
        set.services.iter().map(|s| (s.bearer, s.id)).collect()
    }

    fn khz(info: &FrequencyInfo) -> Vec<u32> {
        info.frequencies.iter().map(|f| f.khz).collect()
    }

    #[test]
    fn links_services() {
        use Bearer::{Dab, FmRds};
        let mut f = Following::default();

        // captured: Niederbayern, soft link 0x193 with a continuation, hard link 0x193
        assert!(apply(&mut f, "06c19305d711d411d511d811d911", 1));
        assert!(apply(&mut f, "86c19324d411d511d811d911", 2));
        assert!(apply(&mut f, "06e19323d711d311d711", 3));
        assert_eq!(f.links.len(), 2);

        let soft = &f.links[0];
        assert_eq!((soft.lsn, soft.hard, soft.active), (0x193, false, true));
        assert_eq!(ids(soft)[..2], [(Dab, 0xD711), (Dab, 0xD411)]);
        assert_eq!(ids(soft)[5..7], [(FmRds, 0xD411), (FmRds, 0xD511)]);
        assert_eq!(soft.services.len(), 9);

        // the key service is a DAB one, followed by FM with the same id
        let hard = &f.links[1];
        assert!(hard.hard && !hard.dead);
        assert_eq!(ids(hard), [(Dab, 0xD711), (FmRds, 0xD311), (FmRds, 0xD711)]);

        // repeated
        assert!(!apply(&mut f, "06c19305d711d411d511d811d911", 4));
        assert!(!apply(&mut f, "86c19324d411d511d811d911", 5));

        // activation state: the soft one is deactivated
        assert!(!apply(&mut f, "8641936193", 6));
        assert!(apply(&mut f, "8601936193", 7));
        assert!(!f.links[0].active);
        assert!(f.links[1].active);

        // the hard one changes: deleted, and defined again
        assert!(apply(&mut f, "066193", 8));
        assert!(!apply(&mut f, "066193", 9));
        assert_eq!(f.links.len(), 1);
        assert!(apply(&mut f, "06e19321d711", 10));
        assert!(f.links[1].dead);

        // another definition, the change was missed
        assert!(apply(&mut f, "06c19302d711d411", 11));
        assert_eq!(f.links[0].services.len(), 2);
    }

    #[test]
    fn links_services_of_other_countries_and_systems() {
        let mut f = Following::default();
        // ILS: SId 0x4001 (ECC 0xE1), 0xD301 (ECC 0xE0, low preference)
        assert!(apply(&mut f, "06f00102e14001e04002", 1));
        assert!(apply(&mut f, "86f00111e0d301", 2));
        // DRM / AMSS: 24 bit id instead of the ECC
        assert!(apply(&mut f, "86f00161a13839", 3));
        let s = &f.links[0].services;
        assert!(f.links[0].international);
        assert_eq!((s[0].id, s[0].ecc), (0x4001, Some(0xE1)));
        assert_eq!((s[2].id, s[2].low_preference), (0xD301, true));
        assert_eq!(
            (s[3].bearer, s[3].id, s[3].ecc),
            (Bearer::DrmOrAmss, 0xA13839, None)
        );
    }

    #[test]
    fn lists_frequencies_of_ensembles() {
        let mut f = Following::default();
        // captured: Antenne DE, own ensemble twice in the same FIG
        let own = "15001211f706002bf60030ac11f7060031f60037ed";
        assert!(apply(&mut f, own, 1));
        assert!(!apply(&mut f, own, 2));
        assert_eq!(f.frequencies.len(), 1);
        let info = &f.frequencies[0];
        assert_eq!(
            (info.bearer, info.id, info.other),
            (Bearer::Dab, 0x11F7, false)
        );
        assert_eq!(khz(info), [180_064, 199_360, 204_640, 229_072]);
        assert_eq!(info.frequencies[0].adjacent, Some(true));

        // captured: hr Radio, with and without continuity
        let own = "15000c107a03102e8b107a0b102e8b";
        assert!(apply(&mut f, own, 3));
        assert!(!apply(&mut f, own, 4));
        let frequencies = &f.frequencies[1].frequencies;
        assert_eq!(frequencies.len(), 2);
        assert!(!frequencies[0].continuity && frequencies[1].continuity);

        // TS 103 176, table A.10
        assert!(apply(
            &mut f,
            "5500126002031035cc6003031836ac600403103482",
            5
        ));
        assert_eq!(khz(&f.frequencies[2]), [220_352]);
        assert_eq!(f.frequencies[3].frequencies[0].adjacent, Some(false));
        assert_eq!(khz(&f.frequencies[4]), [215_072]);
        assert!(f.frequencies[4].other);

        // is going to change
        assert!(apply(&mut f, "550003600200", 6));
        assert!(!apply(&mut f, "550003600200", 7));
        assert_eq!(f.frequencies.len(), 4);
    }

    #[test]
    fn lists_frequencies_outside_of_dab() {
        let mut f = Following::default();
        // captured: hr Radio, FM with more frequencies in a continuation
        assert!(apply(&mut f, "550005d564828e9d", 1));
        assert_eq!(khz(&f.frequencies[0]), [101_700, 103_200]);
        assert!(apply(&mut f, "d50004d5648101", 2));
        assert_eq!(khz(&f.frequencies[0]), [101_700, 103_200, 87_600]);

        // DRM: 15 785 kHz and 95,54 MHz, AMSS: 693 kHz
        assert!(apply(&mut f, "150008383965a13da9a552", 3));
        let drm = &f.frequencies[1];
        assert_eq!((drm.bearer, drm.id), (Bearer::Drm, 0xA13839));
        assert_eq!(khz(drm), [15_785, 95_540]);
        assert!(apply(&mut f, "1500063839e3a102b5", 4));
        assert_eq!(f.frequencies[2].bearer, Bearer::Amss);
        assert_eq!(khz(&f.frequencies[2]), [693]);
        // its announced change lacks the most significant byte
        assert!(apply(&mut f, "150003383960", 5));
        assert_eq!(f.frequencies.len(), 2);
    }

    #[test]
    fn lists_other_ensembles_with_a_service() {
        let mut f = Following::default();
        // captured: AllgaeuDonauIller, not in this ensemble
        assert!(apply(&mut f, "58d30b0210c91133", 1));
        // two services in this ensemble
        assert!(apply(&mut f, "181813011133d609011133", 2));
        assert!(!apply(&mut f, "181813011133d609011133", 3));
        assert_eq!(f.ensembles.len(), 3);
        assert_eq!(f.ensembles[0].eids, [0x10C9, 0x1133]);
        assert!(f.ensembles[0].other && !f.ensembles[1].other);

        assert!(apply(&mut f, "981813011196", 4));
        assert_eq!(f.ensembles[1].eids, [0x1133, 0x1196]);

        assert!(apply(&mut f, "18181300", 5));
        assert_eq!(f.ensembles.len(), 2);

        // truncated
        assert!(FicDecoder::decode_fig0(&[0x18, 0x18, 0x13, 0x02, 0x11, 0x33]).is_err());
    }

    #[test]
    fn removes_what_is_not_repeated() {
        let mut f = Following::default();
        apply(&mut f, "181813011133", 1);
        apply(&mut f, "06e19321d711", 10_000);
        assert!(!f.remove_expired(15_001));
        assert!(f.remove_expired(15_002));
        assert!(f.ensembles.is_empty());
        assert_eq!(f.links.len(), 1);
    }
}
