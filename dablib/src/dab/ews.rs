//! Emergency Warning System: alerts signalled in FIG 0/15 (EN 300 401, 8.1.7 and annex A,
//! TS 104 089).

use std::fmt;

use serde::{Serialize, Serializer};

use super::fic::{EwsSignal, Fig0_15};

/// an ensemble without FIG 0/15 for this time (10 s) does not take part in EWS any longer
/// (TS 104 089, 7.2.2)
const EWS_TIMEOUT_FRAMES: u64 = 10_000 / 24;
/// alerts are repeated once per second - they are over without this for 5 s. This is the normal
/// end of alerts in other ensembles, if there are still others.
const ALERT_TIMEOUT_FRAMES: u64 = 5000 / 24;

/// Zones of the location codes: 0 and 41 are the polar ones
const SOUTH_POLE: u8 = 41;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EwsPhase {
    /// about to start, meant for other ensembles
    PreTrigger,
    /// receivers decide whether to play it
    Trigger,
    /// going on
    Sustain,
    End,
}

impl From<u8> for EwsPhase {
    fn from(value: u8) -> Self {
        match value & 0b11 {
            0 => Self::PreTrigger,
            1 => Self::Trigger,
            2 => Self::Sustain,
            _ => Self::End,
        }
    }
}

/// Level 1 alerts also wake up sleeping receivers, level 2 ones do not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EwsStage {
    Level1Start,
    Level1Update,
    Level1Repeat,
    Level1Critical,
    Level2Start,
    Level2Update,
    Level2Repeat,
    /// ignored by consumer receivers
    Test,
}

impl From<u8> for EwsStage {
    fn from(value: u8) -> Self {
        match value & 0b111 {
            0 => Self::Level1Start,
            1 => Self::Level1Update,
            2 => Self::Level1Repeat,
            3 => Self::Level1Critical,
            4 => Self::Level2Start,
            5 => Self::Level2Update,
            6 => Self::Level2Repeat,
            _ => Self::Test,
        }
    }
}

impl fmt::Display for EwsStage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Level1Start => "Level 1 Start",
            Self::Level1Update => "Level 1 Update",
            Self::Level1Repeat => "Level 1 Repeat",
            Self::Level1Critical => "Level 1 Critical",
            Self::Level2Start => "Level 2 Start",
            Self::Level2Update => "Level 2 Update",
            Self::Level2Repeat => "Level 2 Repeat",
            Self::Test => "Test",
        })
    }
}

/// Area on the earth, displayed and serialized as e.g. `Z10:B736BB`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocationCode {
    pub zone: u8,
    /// 1 to 6, each one 0 to 15: the more the smaller the area
    pub digits: Vec<u8>,
}

/// In degrees (WGS84), west and south are negative
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct GeoBounds {
    pub north: f64,
    pub west: f64,
    pub south: f64,
    pub east: f64,
}

impl fmt::Display for LocationCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Z{}:", self.zone)?;
        self.digits.iter().try_for_each(|d| write!(f, "{d:X}"))
    }
}

impl Serialize for LocationCode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl LocationCode {
    pub fn bounds(&self) -> GeoBounds {
        // degrees from the north pole, degrees eastwards from Greenwich (0 to 360)
        let (mut y, mut x, mut height, mut width, digits);
        if self.zone == 0 || self.zone == SOUTH_POLE {
            let south = self.zone == SOUTH_POLE;
            let (first, rest) = self.digits.split_first().unwrap_or((&0, &[]));
            let (inner, column);
            (inner, column, width) = match first {
                0 => (false, 0, 360.0),
                1..=10 => (false, first - 1, 36.0),
                _ => (true, first - 11, 72.0),
            };
            height = if *first == 0 { 18.0 } else { 9.0 };
            // the inner part is the one at the pole
            y = match (south, inner) {
                (false, true) => 0.0,
                (false, false) if *first == 0 => 0.0,
                (false, false) => 9.0,
                (true, false) => 162.0,
                (true, true) => 171.0,
            };
            x = f64::from(column) * width;
            digits = rest;
        } else {
            let index = self.zone - 1;
            (height, width) = (36.0, 36.0);
            y = 18.0 + f64::from(index / 10) * height;
            x = f64::from(index % 10) * width;
            digits = &self.digits[..];
        }

        for digit in digits {
            height /= 4.0;
            width /= 4.0;
            y += f64::from(digit >> 2) * height;
            x += f64::from(digit & 0b11) * width;
        }

        let west = if x >= 180.0 { x - 360.0 } else { x };
        GeoBounds {
            north: 90.0 - y,
            west,
            south: 90.0 - y - height,
            east: west + width,
        }
    }

    /// The location codes at the end of a FIG 0/15, and the number of FIGs following with more
    /// for the same alert. None if they are invalid.
    pub(super) fn parse_all(mut data: &[u8]) -> Option<(Vec<Self>, u8)> {
        let following = data.first().map_or(0, |b| b >> 6);
        let mut codes = Vec::new();

        while !data.is_empty() {
            let [zone, b1, rest @ ..] = data else {
                return None;
            };
            let zone = zone & 0x3F;
            let has_sub_codes = b1 & 0x80 != 0;
            let count = usize::from(b1 >> 4 & 0b111);

            if zone > SOUTH_POLE || count > if has_sub_codes { 4 } else { 5 } {
                return None;
            }

            // two digits per byte, padded
            let (others, rest) = rest.split_at_checked(count.div_ceil(2))?;
            let mut digits = vec![b1 & 0x0F];
            digits.extend(others.iter().flat_map(|b| [b >> 4, b & 0x0F]).take(count));

            if has_sub_codes {
                let (flags, rest) = rest.split_first_chunk()?;
                let flags = u16::from_be_bytes(*flags);
                for sub in (0..16).filter(|i| flags & 1 << i != 0) {
                    let mut digits = digits.clone();
                    digits.push(sub);
                    codes.push(Self { zone, digits });
                }
                data = rest;
            } else {
                codes.push(Self { zone, digits });
                data = rest;
            }
        }

        Some((codes, following))
    }
}

/// Participation of an ensemble in the emergency warning system
#[derive(Debug, Clone, Serialize)]
pub struct Ews {
    /// alerts signalled at the moment
    pub alerts: Vec<EwsAlert>,
    #[serde(skip)]
    last_seen: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct EwsAlert {
    /// ensemble that carries the alert, None: this one
    pub ensemble_id: Option<u16>,
    /// sub-channel with the audio, None if in another ensemble
    pub subchannel_id: Option<u8>,
    pub phase: EwsPhase,
    /// second of the minute in which it will start (pre-trigger only)
    pub start_second: Option<u8>,
    /// None if not known: not signalled after the trigger phase
    pub stage: Option<EwsStage>,
    /// the same for all alerts about an incident
    pub incident: Option<u8>,
    /// None: not (completely) known, empty: the entire coverage area of the ensemble
    pub area: Option<Vec<LocationCode>>,
    // area received so far, and how many FIGs follow with the rest
    #[serde(skip)]
    partial: Option<(Vec<LocationCode>, u8)>,
    #[serde(skip)]
    last_seen: u64,
}

impl EwsAlert {
    fn is_same(&self, other: &Self) -> bool {
        (self.ensemble_id, self.subchannel_id, self.phase)
            == (other.ensemble_id, other.subchannel_id, other.phase)
            && (self.start_second, self.stage, self.incident)
                == (other.start_second, other.stage, other.incident)
    }

    fn is_upcoming(&self) -> bool {
        self.phase == EwsPhase::PreTrigger
    }

    /// `first`: start of the area, otherwise a continuation. Returns true if it changed.
    fn add_area(&mut self, first: bool, area: &Option<(Vec<LocationCode>, u8)>) -> bool {
        let partial = self.partial.take();
        // repeated later
        let Some((codes, following)) = area else {
            return false;
        };
        let codes = match partial {
            _ if first => codes.clone(),
            Some((mut known, expected)) if expected == following + 1 => {
                known.extend_from_slice(codes);
                known
            }
            // the one before was missed
            _ => return false,
        };

        if *following > 0 {
            self.partial = Some((codes, *following));
            return false;
        }
        let codes = Some(codes);
        let changed = self.area != codes;
        self.area = codes;
        changed
    }
}

impl Ews {
    pub(super) fn new(frame: u64) -> Self {
        Self {
            alerts: Vec::new(),
            last_seen: frame,
        }
    }

    /// returns true if the alerts changed
    pub(super) fn apply(&mut self, fig: &Fig0_15, frame: u64) -> bool {
        self.last_seen = frame;

        let alert = EwsAlert {
            ensemble_id: None,
            subchannel_id: None,
            phase: EwsPhase::Trigger,
            start_second: None,
            stage: None,
            incident: None,
            area: None,
            partial: None,
            last_seen: frame,
        };

        match &fig.signal {
            // no alert, but the next one may already be announced
            EwsSignal::Heartbeat => self.retain(EwsAlert::is_upcoming),
            EwsSignal::Tuned {
                phase: EwsPhase::End,
                ..
            } => {
                let ended = self.retain(|a| a.ensemble_id.is_some() || a.is_upcoming());
                ended | self.end_others(fig)
            }
            EwsSignal::Tuned {
                phase: EwsPhase::Sustain,
                subchid,
            } => {
                let current = self.alerts.iter_mut().find(|a| {
                    a.ensemble_id.is_none() && !a.is_upcoming() && a.subchannel_id == Some(*subchid)
                });
                let updated = match current {
                    Some(current) => {
                        current.last_seen = frame;
                        let updated = current.phase != EwsPhase::Sustain;
                        current.phase = EwsPhase::Sustain;
                        updated
                    }
                    // its start was missed
                    None => {
                        self.start(EwsAlert {
                            subchannel_id: Some(*subchid),
                            phase: EwsPhase::Sustain,
                            ..alert
                        });
                        true
                    }
                };
                updated | self.end_others(fig)
            }
            EwsSignal::Tuned { .. } => false,
            EwsSignal::Alert {
                ensemble_id,
                subchid,
                start_second,
                stage,
                incident,
                area,
            } => {
                let alert = EwsAlert {
                    ensemble_id: *ensemble_id,
                    subchannel_id: *subchid,
                    phase: match start_second {
                        Some(_) => EwsPhase::PreTrigger,
                        None => EwsPhase::Trigger,
                    },
                    start_second: *start_second,
                    stage: Some(*stage),
                    incident: Some(*incident),
                    ..alert
                };
                let index = self.alerts.iter().position(|a| a.is_same(&alert));
                let (index, started) = match index {
                    Some(index) => (index, false),
                    None => {
                        self.start(alert);
                        (self.alerts.len() - 1, true)
                    }
                };
                let alert = &mut self.alerts[index];
                alert.last_seen = frame;
                alert.add_area(fig.is_first(), area) | started
            }
        }
    }

    // replaces the previous alert of the same ensemble: there is only one at a time, next to an
    // upcoming one
    fn start(&mut self, alert: EwsAlert) {
        self.alerts.retain(|a| {
            a.ensemble_id != alert.ensemble_id || (alert.is_upcoming() && !a.is_upcoming())
        });

        let stage = alert
            .stage
            .map_or("unknown stage".into(), |s| s.to_string());
        let place = match (alert.ensemble_id, alert.subchannel_id) {
            (Some(eid), _) => format!("in ensemble 0x{eid:04X}"),
            (_, id) => format!("on sub-channel {}", id.unwrap_or_default()),
        };
        log::warn!("EWS: alert {place}: {stage} ({:?})", alert.phase);
        self.alerts.push(alert);
    }

    // C/N flag with the sustain and end phase: there are no alerts in other ensembles
    fn end_others(&mut self, fig: &Fig0_15) -> bool {
        !fig.is_first() && self.retain(|a| a.ensemble_id.is_none())
    }

    fn retain(&mut self, keep: impl Fn(&EwsAlert) -> bool) -> bool {
        let count = self.alerts.len();
        self.alerts.retain(keep);
        let ended = count - self.alerts.len();
        if ended > 0 {
            log::info!("EWS: {ended} alerts ended");
        }
        ended > 0
    }

    pub(super) fn is_expired(&self, frame: u64) -> bool {
        frame - self.last_seen > EWS_TIMEOUT_FRAMES
    }

    /// returns true if the alerts changed
    pub(super) fn remove_expired(&mut self, frame: u64) -> bool {
        self.retain(|a| frame - a.last_seen <= ALERT_TIMEOUT_FRAMES)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dab::fic::{FicDecoder, Fig};

    fn fig(hex: &str) -> Fig0_15 {
        let data: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        match FicDecoder::decode_fig0(&data) {
            Ok(Fig::F0_15(fig)) => fig,
            other => panic!("expected FIG 0/15, got {other:?}"),
        }
    }

    fn codes(codes: &[LocationCode]) -> Vec<String> {
        codes.iter().map(|c| c.to_string()).collect()
    }

    fn code(zone: u8, digits: &[u8]) -> LocationCode {
        LocationCode {
            zone,
            digits: digits.to_vec(),
        }
    }

    fn contains(bounds: GeoBounds, lat: f64, lon: f64) -> bool {
        (bounds.south..=bounds.north).contains(&lat) && (bounds.west..=bounds.east).contains(&lon)
    }

    // TS 104 089, annex C: alert area of Cardiff
    const CARDIFF: &str = "0abb6240cc000abb6250f7300a4b62830abb62900007";

    #[test]
    fn decodes_location_codes() {
        let data: Vec<u8> = (0..CARDIFF.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&CARDIFF[i..i + 2], 16).unwrap())
            .collect();
        let (area, following) = LocationCode::parse_all(&data).unwrap();

        assert_eq!(following, 0);
        assert_eq!(area.len(), 17);
        assert_eq!(
            codes(&area)[..5],
            [
                "Z10:B624A",
                "Z10:B624B",
                "Z10:B624E",
                "Z10:B624F",
                "Z10:B6254"
            ]
        );
        assert_eq!(codes(&area)[13], "Z10:B6283");
        assert!(area.iter().any(|c| contains(c.bounds(), 51.48, -3.18)));
        assert!(!area.iter().any(|c| contains(c.bounds(), 51.58, -3.0)));

        // ends within a code, invalid zone, too many digits
        assert_eq!(LocationCode::parse_all(&data[..5]), None);
        assert_eq!(LocationCode::parse_all(&[0x2A, 0x01]), None);
        assert_eq!(LocationCode::parse_all(&[0x01, 0x61, 0, 0, 0]), None);
    }

    #[test]
    fn locates_codes() {
        // TS 104 089, annex C
        let cardiff = GeoBounds {
            north: 51.75,
            west: -4.5,
            south: 49.5,
            east: -2.25,
        };
        assert_eq!(code(10, &[0xB, 6]).bounds(), cardiff);

        // EN 300 401, annex A: BBC Broadcasting House, Svalbard Museum
        let bbc = code(10, &[0xB, 7, 3, 6, 0xB, 0xB]).bounds();
        assert!(contains(bbc, 51.5187412, -0.1434571));
        let svalbard = code(0, &[1, 5, 2, 0xF, 0xF, 1]).bounds();
        assert!(contains(svalbard, 78.222609, 15.651605));

        // entire polar zones, and the parts at the poles
        let b = code(0, &[0]).bounds();
        assert_eq!((b.north, b.south, b.east - b.west), (90.0, 72.0, 360.0));
        let b = code(41, &[0]).bounds();
        assert_eq!((b.north, b.south, b.east - b.west), (-72.0, -90.0, 360.0));
        let b = code(0, &[11]).bounds();
        assert_eq!((b.north, b.south, b.east), (90.0, 81.0, 72.0));
        let b = code(41, &[15]).bounds();
        assert_eq!((b.north, b.south, b.east), (-81.0, -90.0, 0.0));
    }

    #[test]
    fn follows_an_alert_from_pre_trigger_to_end() {
        let mut ews = Ews::new(0);
        assert!(!ews.apply(&fig("8f"), 1));

        // sub-channel 3 at second 44, level 1 start, incident 5
        assert!(ews.apply(&fig("0f032c85"), 2));
        assert!(!ews.apply(&fig("8f"), 3));
        let alert = &ews.alerts[0];
        assert_eq!(alert.phase, EwsPhase::PreTrigger);
        assert_eq!(
            (alert.subchannel_id, alert.start_second),
            (Some(3), Some(44))
        );

        assert!(ews.apply(&fig("0f4385"), 4));
        assert!(!ews.apply(&fig("0f4385"), 5));
        assert_eq!(ews.alerts.len(), 1);
        let alert = &ews.alerts[0];
        assert_eq!(alert.phase, EwsPhase::Trigger);
        assert_eq!(alert.stage, Some(EwsStage::Level1Start));
        assert_eq!((alert.incident, alert.start_second), (Some(5), None));
        // the entire ensemble
        assert_eq!(alert.area, Some(vec![]));

        // not signalled any more, but still known
        assert!(ews.apply(&fig("8f83"), 6));
        assert!(!ews.apply(&fig("8f83"), 7));
        let alert = &ews.alerts[0];
        assert_eq!(alert.phase, EwsPhase::Sustain);
        assert_eq!(alert.stage, Some(EwsStage::Level1Start));

        // the next one is announced while this one goes on
        assert!(ews.apply(&fig("0f033f95"), 8));
        assert!(!ews.apply(&fig("8f83"), 9));
        assert_eq!(ews.alerts.len(), 2);
        assert_eq!(ews.alerts[1].start_second, Some(0));

        assert!(ews.apply(&fig("8fc3"), 10));
        assert!(!ews.apply(&fig("8fc3"), 11));
        assert_eq!(ews.alerts.len(), 1);
        assert_eq!(ews.alerts[0].phase, EwsPhase::PreTrigger);
    }

    #[test]
    fn joins_an_alert_that_is_going_on() {
        let mut ews = Ews::new(0);
        assert!(ews.apply(&fig("8f83"), 1));
        let alert = &ews.alerts[0];
        assert_eq!((alert.stage, alert.incident), (None, None));
        // must not look like the entire ensemble
        assert_eq!(alert.area, None);
    }

    #[test]
    fn area_is_only_known_if_complete() {
        let area = |ews: &Ews| ews.alerts[0].area.as_deref().map(codes);
        let (first, second, last) = ("0f4305810a", "8f4305410b", "8f4385010c");
        let mut ews = Ews::new(0);

        // the second one of three is lost
        assert!(ews.apply(&fig(first), 1));
        assert!(!ews.apply(&fig(last), 2));
        assert_eq!(area(&ews), None);

        assert!(!ews.apply(&fig(first), 3));
        assert!(!ews.apply(&fig(second), 4));
        assert!(ews.apply(&fig(last), 5));
        let complete = ["Z1:A", "Z1:B", "Z1:C"].map(String::from).to_vec();
        assert_eq!(area(&ews), Some(complete.clone()));

        // stays while it is repeated
        assert!(!ews.apply(&fig(first), 6));
        assert_eq!(area(&ews), Some(complete));

        // invalid location codes do not hide the alert
        let mut ews = Ews::new(0);
        assert!(ews.apply(&fig("0f43852a01"), 1));
        assert_eq!(area(&ews), None);
    }

    #[test]
    fn follows_alerts_in_other_ensembles() {
        let mut ews = Ews::new(0);
        // in 0x10BC (level 2 update) and 0x10A5 (test), while one is going on here
        assert!(ews.apply(&fig("4f10bc52"), 1));
        assert!(ews.apply(&fig("4f10a5f0"), 2));
        assert!(ews.apply(&fig("0f83"), 3));
        assert_eq!(ews.alerts.len(), 3);
        assert_eq!(ews.alerts[0].ensemble_id, Some(0x10BC));
        assert_eq!(ews.alerts[0].subchannel_id, None);
        assert_eq!(ews.alerts[0].stage, Some(EwsStage::Level2Update));
        assert_eq!(ews.alerts[1].stage, Some(EwsStage::Test));

        // one is no longer signalled
        ews.apply(&fig("4f10bc52"), 200);
        ews.apply(&fig("0f83"), 200);
        assert!(ews.remove_expired(220));
        assert_eq!(ews.alerts.len(), 2);

        // sustain with C/N: no others
        assert!(ews.apply(&fig("8f83"), 221));
        assert_eq!(ews.alerts.len(), 1);
        assert!(ews.apply(&fig("8f"), 222));
        assert!(ews.alerts.is_empty());
    }
}
