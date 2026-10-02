// MOT directory mode - data carousel (ETSI EN 301 234 clause 7.2)
//
// Segments of the MOT directory (data group type 6) and of the MOT bodies (type 4) may be
// interleaved and arrive in any order. Bodies are linked to their header information in the
// directory by the TransportId.

use std::collections::{BTreeMap, HashMap, HashSet};

use derive_more::Debug;

use super::{parse_params, MotHeaderInfo, MotParam};
use crate::dab::datagroup::MscDataGroup;

const DG_TYPE_BODY: u8 = 4;
const DG_TYPE_DIRECTORY: u8 = 6;
const DG_TYPE_DIRECTORY_COMPRESSED: u8 = 7;

// limits for data held while waiting for segments or for the directory
const MAX_ASSEMBLING_BYTES: usize = 4 * 1024 * 1024;
const MAX_PENDING_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Default)]
struct Entity {
    #[debug("{} segments", segments.len())]
    segments: BTreeMap<u16, Vec<u8>>,
    last: Option<u16>,
    size: usize,
}

impl Entity {
    fn add(&mut self, segment: u16, last: bool, data: &[u8]) {
        if last {
            self.last = Some(segment);
        }
        if !self.segments.contains_key(&segment) {
            self.size += data.len();
            self.segments.insert(segment, data.to_vec());
        }
    }

    fn complete(&self) -> Option<Vec<u8>> {
        let last = self.last?;
        if self.segments.len() != last as usize + 1 {
            return None;
        }
        Some(self.segments.values().flatten().copied().collect())
    }
}

#[derive(Debug, Clone)]
pub struct MotDirectory {
    pub transport_id: u16,
    pub carousel_period: Option<u32>,
    pub segment_size: u16,
    pub params: Vec<MotParam>,
    pub entries: Vec<(u16, MotHeaderInfo)>,
}

impl MotDirectory {
    pub fn parse(transport_id: u16, data: &[u8]) -> Option<Self> {
        if data.len() < 13 {
            return None;
        }

        // CF (compression flag) must be 0, see EN 301 234 clause 7.2.3
        if data[0] & 0x80 != 0 {
            return None;
        }

        let num_objects = u16::from_be_bytes([data[4], data[5]]) as usize;
        let carousel_period = u32::from_be_bytes([0, data[6], data[7], data[8]]);
        let segment_size = u16::from_be_bytes([data[9], data[10]]) & 0x1FFF;
        let ext_len = u16::from_be_bytes([data[11], data[12]]) as usize;

        let mut n = 13 + ext_len;
        let params = parse_params(data.get(13..n)?)?;

        let mut entries = Vec::with_capacity(num_objects);
        for _ in 0..num_objects {
            let tid = u16::from_be_bytes([*data.get(n)?, *data.get(n + 1)?]);
            let header = MotHeaderInfo::parse(data.get(n + 2..)?)?;
            n += 2 + header.header_size;
            entries.push((tid, header));
        }

        Some(Self {
            transport_id,
            carousel_period: (carousel_period != 0).then_some(carousel_period),
            segment_size,
            params,
            entries,
        })
    }

    pub fn header(&self, transport_id: u16) -> Option<&MotHeaderInfo> {
        self.entries
            .iter()
            .find(|(tid, _)| *tid == transport_id)
            .map(|(_, h)| h)
    }
}

#[derive(Debug, Clone)]
pub struct CarouselObject {
    pub transport_id: u16,
    pub header: MotHeaderInfo,
    #[debug("{} bytes", body.len())]
    pub body: Vec<u8>,
}

#[derive(Debug)]
pub enum CarouselEvent {
    // a new MOT directory version has been received
    Directory(MotDirectory),
    // an object described by the current directory has been completed
    Object(CarouselObject),
}

#[derive(Debug, Default)]
pub struct MotCarousel {
    directory: Option<MotDirectory>,
    directory_segments: Option<(u16, Entity)>,
    bodies: HashMap<u16, Entity>,
    // completed bodies not (yet) described by the directory
    #[debug("{} bodies", pending.len())]
    pending: HashMap<u16, Vec<u8>>,
    // objects of the current directory that have been delivered
    delivered: HashSet<u16>,
    warned_compressed: bool,
}

impl MotCarousel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn directory(&self) -> Option<&MotDirectory> {
        self.directory.as_ref()
    }

    // number of objects of the current directory that have been delivered
    pub fn delivered(&self) -> usize {
        self.delivered.len()
    }

    pub fn feed(&mut self, dg: &MscDataGroup) -> Vec<CarouselEvent> {
        let mut events = Vec::new();

        if !dg.is_valid || !dg.segment_flag || dg.data_field.len() < 2 {
            return events;
        }

        let (Some(tid), Some(segment)) = (dg.transport_id, dg.segment_num) else {
            return events;
        };

        // strip the segmentation header (RepetitionCount / SegmentSize)
        let data = &dg.data_field[2..];

        match dg.seg_type {
            DG_TYPE_DIRECTORY => self.feed_directory(tid, segment, dg.last_flag, data, &mut events),
            DG_TYPE_BODY => self.feed_body(tid, segment, dg.last_flag, data, &mut events),
            DG_TYPE_DIRECTORY_COMPRESSED if !self.warned_compressed => {
                log::warn!("MOT carousel: compressed directory not supported");
                self.warned_compressed = true;
            }
            _ => {}
        }

        events
    }

    fn feed_directory(
        &mut self,
        tid: u16,
        segment: u16,
        last: bool,
        data: &[u8],
        events: &mut Vec<CarouselEvent>,
    ) {
        // repetition of the current directory
        if self.directory.as_ref().map(|d| d.transport_id) == Some(tid) {
            return;
        }

        if self.directory_segments.as_ref().map(|(t, _)| *t) != Some(tid) {
            self.directory_segments = Some((tid, Entity::default()));
        }
        let Some((_, entity)) = self.directory_segments.as_mut() else {
            return;
        };
        entity.add(segment, last, data);

        let Some(raw) = entity.complete() else {
            return;
        };
        self.directory_segments = None;

        let Some(directory) = MotDirectory::parse(tid, &raw) else {
            log::warn!("MOT carousel: invalid directory (TID {})", tid);
            return;
        };

        log::debug!(
            "MOT carousel: directory TID {} - {} objects",
            tid,
            directory.entries.len()
        );

        // objects with unchanged TransportId stay valid
        self.delivered.retain(|t| directory.header(*t).is_some());
        self.bodies.retain(|t, _| directory.header(*t).is_some());

        events.push(CarouselEvent::Directory(directory.clone()));
        self.directory = Some(directory);

        // bodies received before the directory
        let ready: Vec<u16> = self
            .pending
            .keys()
            .copied()
            .filter(|t| self.directory.as_ref().and_then(|d| d.header(*t)).is_some())
            .collect();
        for t in ready {
            if let Some(body) = self.pending.remove(&t) {
                self.deliver(t, body, events);
            }
        }
    }

    fn feed_body(
        &mut self,
        tid: u16,
        segment: u16,
        last: bool,
        data: &[u8],
        events: &mut Vec<CarouselEvent>,
    ) {
        if self.delivered.contains(&tid) || self.pending.contains_key(&tid) {
            return;
        }

        let entity = self.bodies.entry(tid).or_default();
        entity.add(segment, last, data);

        let Some(body) = entity.complete() else {
            if self.bodies.values().map(|e| e.size).sum::<usize>() > MAX_ASSEMBLING_BYTES {
                log::warn!("MOT carousel: assembly buffer full - dropping partial bodies");
                self.bodies.clear();
            }
            return;
        };
        self.bodies.remove(&tid);

        if self
            .directory
            .as_ref()
            .and_then(|d| d.header(tid))
            .is_some()
        {
            self.deliver(tid, body, events);
        } else {
            if self.pending.values().map(|b| b.len()).sum::<usize>() + body.len()
                > MAX_PENDING_BYTES
            {
                self.pending.clear();
            }
            self.pending.insert(tid, body);
        }
    }

    fn deliver(&mut self, tid: u16, body: Vec<u8>, events: &mut Vec<CarouselEvent>) {
        let Some(header) = self.directory.as_ref().and_then(|d| d.header(tid)) else {
            return;
        };

        if body.len() != header.body_size {
            log::warn!(
                "MOT carousel: body size mismatch for {:?} ({} != {})",
                header.content_name,
                body.len(),
                header.body_size
            );
        }

        self.delivered.insert(tid);
        events.push(CarouselEvent::Object(CarouselObject {
            transport_id: tid,
            header: header.clone(),
            body,
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::calc_crc16_ccitt;

    // MOT header information: header core + ContentName parameter
    fn header(body_size: usize, ct: u8, cst: u16, name: &str) -> Vec<u8> {
        let mut ext = vec![0xC0 | 0x0C, (name.len() + 1) as u8, 0x00];
        ext.extend(name.as_bytes());
        let header_size = 7 + ext.len();
        let mut h = vec![
            (body_size >> 20) as u8,
            (body_size >> 12) as u8,
            (body_size >> 4) as u8,
            ((body_size as u8) << 4) | ((header_size >> 9) as u8 & 0x0F),
            (header_size >> 1) as u8,
            ((header_size as u8 & 1) << 7) | (ct << 1) | (cst >> 8) as u8,
            cst as u8,
        ];
        h.extend(ext);
        h
    }

    fn directory(entries: &[(u16, Vec<u8>)]) -> Vec<u8> {
        let mut d = vec![0; 13];
        d[4..6].copy_from_slice(&(entries.len() as u16).to_be_bytes());
        for (tid, h) in entries {
            d.extend(tid.to_be_bytes());
            d.extend(h);
        }
        let size = d.len() as u32;
        d[0..4].copy_from_slice(&size.to_be_bytes());
        d
    }

    fn dg(ty: u8, tid: u16, segment: u16, last: bool, payload: &[u8]) -> MscDataGroup {
        let seg = segment | if last { 0x8000 } else { 0 };
        let mut d = vec![0x70 | ty, 0x00];
        d.extend(seg.to_be_bytes());
        d.push(0x12);
        d.extend(tid.to_be_bytes());
        // segmentation header
        d.extend(((payload.len() as u16) & 0x1FFF).to_be_bytes());
        d.extend(payload);
        let crc = calc_crc16_ccitt(&d);
        d.extend(crc.to_be_bytes());
        MscDataGroup::from_bytes(&d)
    }

    fn objects(events: Vec<CarouselEvent>) -> Vec<CarouselObject> {
        events
            .into_iter()
            .filter_map(|e| match e {
                CarouselEvent::Object(o) => Some(o),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn assembles_out_of_order_body_after_directory() {
        let mut c = MotCarousel::new();
        let dir = directory(&[(10, header(6, 2, 3, "logo.png"))]);

        assert!(matches!(
            c.feed(&dg(6, 1, 0, true, &dir))[..],
            [CarouselEvent::Directory(_)]
        ));
        assert!(c.feed(&dg(4, 10, 1, true, b"def")).is_empty());
        let objs = objects(c.feed(&dg(4, 10, 0, false, b"abc")));

        assert_eq!(objs.len(), 1);
        assert_eq!(objs[0].header.content_name.as_deref(), Some("logo.png"));
        assert_eq!(objs[0].body, b"abcdef");

        // repetitions are not delivered again
        assert!(c.feed(&dg(4, 10, 0, false, b"abc")).is_empty());
        assert_eq!(c.delivered(), 1);
    }

    #[test]
    fn delivers_bodies_received_before_directory() {
        let mut c = MotCarousel::new();
        assert!(c.feed(&dg(4, 10, 0, true, b"si")).is_empty());

        let dir = directory(&[(10, header(2, 7, 0, "SI.xml"))]);
        let events = c.feed(&dg(6, 1, 0, true, &dir));

        assert!(matches!(events[0], CarouselEvent::Directory(_)));
        let objs = objects(events);
        assert_eq!(objs[0].header.content_type, 7);
        assert_eq!(objs[0].body, b"si");
    }

    #[test]
    fn keeps_unchanged_objects_across_directory_versions() {
        let mut c = MotCarousel::new();
        let a = (10, header(1, 2, 3, "a.png"));
        let b = (11, header(1, 2, 3, "b.png"));

        c.feed(&dg(6, 1, 0, true, &directory(&[a.clone(), b.clone()])));
        c.feed(&dg(4, 10, 0, true, b"a"));
        c.feed(&dg(4, 11, 0, true, b"b"));
        assert_eq!(c.delivered(), 2);

        // new directory: b replaced by c
        let c2 = (12, header(1, 2, 3, "c.png"));
        c.feed(&dg(6, 2, 0, true, &directory(&[a, c2])));
        assert_eq!(c.delivered(), 1);
        assert!(c.feed(&dg(4, 10, 0, true, b"a")).is_empty());
        assert_eq!(objects(c.feed(&dg(4, 12, 0, true, b"c"))).len(), 1);
    }
}
