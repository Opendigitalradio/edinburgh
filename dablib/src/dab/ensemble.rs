use serde::Serialize;
use std::fmt;

use super::bus::{emit_event, DabEvent};
use super::ews::Ews;
use super::fic::{AnnouncementSwitching, Fig, Fig0_0};
use super::following::Following;
use super::frame::DetiTag;
use super::msc::AudioFormat;
use super::tables;

/// entries no longer announced in the FIC are removed after this many frames (2 s at 24 ms)
const ENTRY_TIMEOUT_FRAMES: u64 = 2000 / 24;
/// how often expired entries are removed (40 frames = 960 ms)
const SWEEP_INTERVAL_FRAMES: u64 = 40;
/// an announcement is repeated once per second (§8.1.6.2) - it is over without this for 5 s
/// (its end is normally signalled, but may be missed)
const ANNOUNCEMENT_TIMEOUT_FRAMES: u64 = 5000 / 24;
/// flag and cluster of alarm announcements
const ALARM: u16 = 1;
const ALARM_CLUSTER: u8 = 0xFF;
/// the next configuration is only switched to when it was collected for at least this many
/// frames: during a reconfiguration the next MCI is signalled within two 96 ms periods (§6.1)
const NEXT_CONFIG_MIN_FRAMES: u64 = 2 * 96 / 24;
/// CIF count modulo (FIG 0/0, deti DLFC) and modulo of its lower part (occurrence change)
pub(super) const CIF_COUNT_MODULO: u64 = 5000;
const CIF_COUNT_LOWER_MODULO: u64 = 250;

/// FIG 0/0 change flags: parts of the next configuration that are signalled
const CHANGE_SUBCHANNELS: u8 = 0b01;
const CHANGE_SERVICES: u8 = 0b10;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Subchannel {
    pub id: u8,
    pub start: Option<usize>,
    pub size: Option<usize>,
    pub pl: Option<String>,
    pub bitrate: Option<usize>,
    // frame in which the sub-channel was last announced (FIG 0/1)
    #[serde(skip)]
    last_seen: u64,
}

/// Transport mechanism of a service component (FIG 0/2 TMId)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    StreamAudio,
    StreamData,
    PacketData,
}

/// Packet mode details of a service component (FIG 0/3)
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PacketInfo {
    /// SCId - service component identifier (12 bits)
    pub scid: u16,
    pub address: u16,
    pub dscty: u8,
    pub data_groups: bool,
}

/// FIG 0/3 entry, kept until FIG 0/2 announces the component
#[derive(Debug, Clone)]
struct PacketEntry {
    subchid: u8,
    info: PacketInfo,
    last_seen: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ServiceComponent {
    /// SubChId of the sub-channel carrying the component
    pub scid: u8,
    pub transport: Transport,
    pub primary: bool,
    /// SCIdS - component id within the service (FIG 0/8, 0 for the primary component)
    pub scids: Option<u8>,
    /// ASCTy (audio) / DSCTy (data)
    pub ty: Option<u8>,
    pub packet: Option<PacketInfo>,
    pub language: Option<tables::Language>,
    pub subchannel_id: Option<u8>,
    pub user_apps: Vec<tables::UserApplication>,
    // is this a good idea?
    pub audio_format: Option<AudioFormat>,
    // frame in which the component was last announced (FIG 0/2)
    #[serde(skip)]
    last_seen: u64,
}

impl ServiceComponent {
    fn new(scid: u8, transport: Transport, primary: bool, ty: Option<u8>, frame: u64) -> Self {
        Self {
            scid,
            transport,
            primary,
            scids: if primary { Some(0) } else { None },
            ty,
            packet: None,
            language: None,
            subchannel_id: Some(scid),
            user_apps: Vec::new(),
            audio_format: None,
            last_seen: frame,
        }
    }

    // the same component of a service: same packet mode SCId or same stream mode sub-channel
    fn is_same(&self, other: &ServiceComponent) -> bool {
        match (&self.packet, &other.packet) {
            (Some(a), Some(b)) => a.scid == b.scid,
            (None, None) => self.scid == other.scid,
            _ => false,
        }
    }
}

/// multiplex reconfiguration announced in FIG 0/0
#[derive(Debug, Clone, Copy)]
struct Change {
    flags: u8,
    // CIF (unwrapped count) from which the next configuration applies
    at: u64,
}

/// next configuration, built from the MCI FIGs with the C/N flag set
#[derive(Debug, Clone)]
struct NextConfig {
    mci: Ensemble,
    // frame in which collecting started
    since: u64,
}

/// Programme type (PTy) of a service (FIG 0/17)
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProgrammeType {
    pub code: u8,
    /// None for codes that are not in use
    pub name: Option<&'static str>,
    /// the code follows the items within a programme, otherwise it is its overall genre
    pub dynamic: bool,
}

/// Announcements that may interrupt a service (FIG 0/18)
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AnnouncementSupport {
    /// ASu flags
    pub flags: u16,
    pub types: Vec<&'static str>,
    pub clusters: Vec<u8>,
}

/// An announcement going on (FIG 0/19)
#[derive(Debug, Clone, Serialize)]
pub struct Announcement {
    /// services of this cluster are interrupted, 255: all (alarm)
    pub cluster: u8,
    /// ASw flags
    pub flags: u16,
    pub types: Vec<&'static str>,
    /// sub-channel carrying the announcement
    pub subchannel_id: u8,
    #[serde(skip)]
    last_seen: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Service {
    pub sid: u32,
    pub label: Option<String>,
    pub short_label: Option<String>,
    pub pty: Option<ProgrammeType>,
    pub announcement_support: Option<AnnouncementSupport>,
    pub components: Vec<ServiceComponent>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Ensemble {
    pub eid: Option<u16>,
    pub ecc: Option<u8>,
    pub al_flag: Option<bool>,
    pub label: Option<String>,
    pub short_label: Option<String>,
    pub services: Vec<Service>,
    pub subchannels: Vec<Subchannel>,
    pub announcements: Vec<Announcement>,
    /// None: does not take part in the emergency warning system
    pub ews: Option<Ews>,
    pub following: Following,
    pub complete: bool,
    // FIG 0/3 by SCId - needed to place packet mode components announced in FIG 0/2
    #[serde(skip)]
    packet_components: Vec<PacketEntry>,
    // frames (24 ms) fed so far - time base for removing entries that left the multiplex
    #[serde(skip)]
    frame: u64,
    // CIFs fed so far, unwrapped from the deti frame count - time base for reconfigurations
    #[serde(skip)]
    cif: u64,
    #[serde(skip)]
    last_cif_count: Option<u16>,
    #[serde(skip)]
    change: Option<Change>,
    #[serde(skip)]
    next: Option<Box<NextConfig>>,
    // set when FIG 0/0 signalled another EId and the ensemble was started over
    #[serde(skip)]
    replaced: bool,
}

impl Default for Ensemble {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for Ensemble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "0x{:4X}  {:16}  {:3} services",
            self.eid.unwrap_or(0),
            self.label.as_ref().unwrap_or(&"".into()),
            self.services.len()
        )
    }
}

impl Ensemble {
    pub fn new() -> Self {
        Ensemble {
            eid: None,
            ecc: None,
            al_flag: None,
            label: None,
            short_label: None,
            services: Vec::new(),
            subchannels: Vec::new(),
            announcements: Vec::new(),
            ews: None,
            following: Following::default(),
            complete: false,
            packet_components: Vec::new(),
            frame: 0,
            cif: 0,
            last_cif_count: None,
            change: None,
            next: None,
            replaced: false,
        }
    }

    pub async fn feed(&mut self, tag: &DetiTag) -> bool {
        let mut updated = false;

        self.frame += 1;
        let frame = self.frame;
        self.advance_cif(tag.cif_count);

        // another EId: a different ensemble (e.g. the receiver was retuned) - start over
        let eid = tag.figs.iter().find_map(|fig| match fig {
            Fig::F0_0(f) => Some(f.eid),
            _ => None,
        });
        if let (Some(current), Some(eid)) = (self.eid, eid) {
            if current != eid {
                log::info!("Ensemble: EId changed 0x{current:04X} -> 0x{eid:04X}");
                self.clear();
                self.replaced = true;
                updated = true;
            }
        }

        // first CIF of an announced reconfiguration: switch before reading its FIGs
        if self.change.is_some_and(|c| self.cif >= c.at) {
            updated |= self.reconfigure();
        }

        for fig in &tag.figs {
            // MCI for the next configuration (multiplex reconfiguration) - not valid yet
            if Self::is_next_config(fig) {
                self.next
                    .get_or_insert_with(|| {
                        Box::new(NextConfig {
                            mci: Ensemble::new(),
                            since: frame,
                        })
                    })
                    .mci
                    .apply(fig, frame);
                continue;
            }

            updated |= self.apply(fig, frame);

            // SI of services introduced by the next configuration may be signalled in advance
            if matches!(
                fig,
                Fig::F0_5(_) | Fig::F0_17(_) | Fig::F0_18(_) | Fig::F1_1(_) | Fig::F1_5(_)
            ) {
                if let Some(next) = &mut self.next {
                    next.mci.apply(fig, frame);
                }
            }
        }

        if frame.is_multiple_of(SWEEP_INTERVAL_FRAMES) {
            updated |= self.remove_expired();
        }

        if updated {
            // "completeness" means for the moment:
            // - EID and label present
            // - SID and label present on all services

            // this is not so nice, as complete could / will set to true
            // when subchannels are not yet completed (e.g. language)

            self.complete = self.eid.is_some()
                && self.label.is_some()
                && self.services.iter().all(|s| s.label.is_some());
        }

        if updated {
            emit_event(DabEvent::EnsembleUpdated(self.clone()));
        }

        updated
    }

    // apply a FIG to the ensemble. returns true if the ensemble changed.
    fn apply(&mut self, fig: &Fig, frame: u64) -> bool {
        let mut updated = false;

        match fig {
            Fig::F0_0(fig) => {
                updated |= self.eid.replace(fig.eid) != Some(fig.eid);
                updated |= self.al_flag.replace(fig.al_flag) != Some(fig.al_flag);
                self.announce(fig);
            }
            Fig::F0_1(fig) => {
                for sc in &fig.subchannels {
                    let existing_sc = self.subchannels.iter_mut().find(|s| s.id == sc.id);

                    match existing_sc {
                        Some(existing_sc) => {
                            existing_sc.last_seen = frame;
                            updated |= existing_sc.start.replace(sc.start) != Some(sc.start);
                            updated |=
                                existing_sc.size.replace(sc.size.unwrap_or_default()) != sc.size;
                            updated |= existing_sc.bitrate.replace(sc.bitrate.unwrap_or_default())
                                != sc.bitrate;
                            if existing_sc.pl != sc.pl {
                                existing_sc.pl = sc.pl.clone();
                                updated = true;
                            }
                        }
                        None => {
                            self.subchannels.push(Subchannel {
                                id: sc.id,
                                start: Some(sc.start),
                                size: sc.size,
                                pl: sc.pl.clone(),
                                bitrate: sc.bitrate,
                                last_seen: frame,
                            });
                            updated = true;
                        }
                    }
                }
            }
            Fig::F0_2(fig) => {
                for entry in &fig.services {
                    updated |= self.add_component(entry, frame);
                }
            }
            Fig::F0_3(fig) => {
                for pc in &fig.components {
                    let info = PacketInfo {
                        scid: pc.scid,
                        address: pc.packet_address,
                        dscty: pc.dscty,
                        data_groups: !pc.dg_flag,
                    };

                    let entry = PacketEntry {
                        subchid: pc.subchid,
                        info: info.clone(),
                        last_seen: frame,
                    };
                    match self
                        .packet_components
                        .iter_mut()
                        .find(|p| p.info.scid == pc.scid)
                    {
                        Some(existing) => *existing = entry,
                        None => self.packet_components.push(entry),
                    }

                    // update already known components
                    for component in self.components_mut() {
                        if component.packet.as_ref().map(|p| p.scid) == Some(pc.scid)
                            && (component.packet.as_ref() != Some(&info)
                                || component.scid != pc.subchid)
                        {
                            component.scid = pc.subchid;
                            component.subchannel_id = Some(pc.subchid);
                            component.ty = Some(pc.dscty);
                            component.packet = Some(info.clone());
                            updated = true;
                        }
                    }
                }
            }
            Fig::F0_8(fig) => {
                for entry in &fig.components {
                    let Some(service) = self.services.iter_mut().find(|s| s.sid == entry.sid)
                    else {
                        continue;
                    };

                    let component = service.components.iter_mut().find(|c| {
                        match (entry.subchid, entry.packet_scid) {
                            (Some(subchid), _) => {
                                c.transport != Transport::PacketData && c.scid == subchid
                            }
                            (_, Some(scid)) => c.packet.as_ref().map(|p| p.scid) == Some(scid),
                            _ => false,
                        }
                    });

                    if let Some(component) = component {
                        updated |= component.scids.replace(entry.scids) != Some(entry.scids);
                    }
                }
            }
            Fig::F0_9(fig) => {
                updated |= self.ecc.replace(fig.ecc) != Some(fig.ecc);
            }
            Fig::F0_5(fig) => {
                for lang in &fig.services {
                    for service in &mut self.services {
                        if let Some(component) =
                            service.components.iter_mut().find(|c| c.scid == lang.scid)
                        {
                            updated |=
                                component.language.replace(lang.language) != Some(lang.language);
                        }
                    }
                }
            }
            Fig::F0_13(fig) => {
                for entry in &fig.services {
                    let Some(service) = self.services.iter_mut().find(|s| s.sid == entry.sid)
                    else {
                        continue;
                    };

                    // SCIdS 0 is the primary component, others are mapped via FIG 0/8
                    let component = if entry.scids == 0 {
                        service.components.iter_mut().find(|c| c.primary)
                    } else {
                        service
                            .components
                            .iter_mut()
                            .find(|c| c.scids == Some(entry.scids))
                    };

                    if let Some(component) = component {
                        if component.user_apps != entry.uas {
                            component.user_apps = entry.uas.clone();
                            updated = true;
                        }
                    }
                }
            }
            Fig::F0_17(fig) => {
                for entry in &fig.services {
                    let Some(service) =
                        self.services.iter_mut().find(|s| s.sid == entry.sid as u32)
                    else {
                        continue;
                    };

                    let pty = Some(ProgrammeType {
                        code: entry.code,
                        name: tables::programme_type(entry.code),
                        dynamic: entry.dynamic,
                    });
                    if service.pty != pty {
                        service.pty = pty;
                        updated = true;
                    }
                }
            }
            Fig::F0_18(fig) => {
                for entry in &fig.services {
                    let Some(service) =
                        self.services.iter_mut().find(|s| s.sid == entry.sid as u32)
                    else {
                        continue;
                    };

                    let support = Some(AnnouncementSupport {
                        flags: entry.flags,
                        types: tables::announcement_types(entry.flags),
                        clusters: entry.clusters.clone(),
                    });
                    if service.announcement_support != support {
                        service.announcement_support = support;
                        updated = true;
                    }
                }
            }
            Fig::F0_19(fig) => {
                for entry in &fig.announcements {
                    updated |= self.switch_announcement(entry, frame);
                }
            }
            Fig::F0_15(fig) => {
                updated |= self.ews.is_none();
                updated |= self
                    .ews
                    .get_or_insert_with(|| Ews::new(frame))
                    .apply(fig, frame);
            }
            Fig::F0_6(fig) => updated |= self.following.apply_links(fig, frame),
            Fig::F0_21(fig) => updated |= self.following.apply_frequencies(fig, frame),
            Fig::F0_24(fig) => updated |= self.following.apply_ensembles(fig, frame),
            Fig::F1_0(fig) => {
                updated |= self.label.replace(fig.label.clone()) != Some(fig.label.clone());
                updated |= self.short_label.replace(fig.short_label.clone())
                    != Some(fig.short_label.clone());
            }
            Fig::F1_1(fig) => {
                if let Some(service) = self.services.iter_mut().find(|s| s.sid == fig.sid as u32) {
                    updated |= service.label.replace(fig.label.clone()) != Some(fig.label.clone());
                    updated |= service.short_label.replace(fig.short_label.clone())
                        != Some(fig.short_label.clone());
                }
            }
            Fig::F1_5(fig) => {
                if let Some(service) = self.services.iter_mut().find(|s| s.sid == fig.sid) {
                    updated |= service.label.replace(fig.label.clone()) != Some(fig.label.clone());
                    updated |= service.short_label.replace(fig.short_label.clone())
                        != Some(fig.short_label.clone());
                }
            }
            _ => {}
        }

        updated
    }

    // start, continuation or end of an announcement. returns true if the ensemble changed.
    fn switch_announcement(&mut self, entry: &AnnouncementSwitching, frame: u64) -> bool {
        let index = self
            .announcements
            .iter()
            .position(|a| a.cluster == entry.cluster);

        if entry.flags == 0 {
            if let Some(index) = index {
                log::info!("Ensemble: announcement in cluster {} ended", entry.cluster);
                self.announcements.remove(index);
            }
            return index.is_some();
        }

        if let Some(index) = index {
            let current = &mut self.announcements[index];
            current.last_seen = frame;
            if (current.flags, current.subchannel_id) == (entry.flags, entry.subchid) {
                return false;
            }
            self.announcements.remove(index);
        }

        let types = tables::announcement_types(entry.flags);
        log::info!(
            "Ensemble: announcement in cluster {} on sub-channel {}: {}",
            entry.cluster,
            entry.subchid,
            types.join(", ")
        );
        self.announcements.push(Announcement {
            cluster: entry.cluster,
            flags: entry.flags,
            types,
            subchannel_id: entry.subchid,
            last_seen: frame,
        });

        true
    }

    /// The audio services that a receiver following TS 103 176 (7.3, 7.4, 7.6) interrupts for
    /// the announcement, if its user has enabled the type. The one carrying it may be included.
    pub fn interrupted_services(&self, announcement: &Announcement) -> Vec<&Service> {
        let Announcement { cluster, flags, .. } = *announcement;
        let alarm = cluster == ALARM_CLUSTER;

        // ignored: several types, alarms in other clusters or while not enabled (FIG 0/0)
        let valid = flags.count_ones() == 1
            && alarm == (flags == ALARM)
            && (!alarm || self.al_flag == Some(true));

        self.services
            .iter()
            .filter(|_| valid)
            .filter(|s| {
                let mut components = s.components.iter();
                components.any(|c| c.transport == Transport::StreamAudio)
            })
            .filter(|s| {
                alarm
                    || s.announcement_support
                        .as_ref()
                        .is_some_and(|a| a.flags & flags != 0 && a.clusters.contains(&cluster))
            })
            .collect()
    }

    fn is_next_config(fig: &Fig) -> bool {
        match fig {
            Fig::F0_1(f) => f.base.next_config(),
            Fig::F0_2(f) => f.base.next_config(),
            Fig::F0_3(f) => f.base.next_config(),
            Fig::F0_8(f) => f.base.next_config(),
            Fig::F0_13(f) => f.base.next_config(),
            _ => false,
        }
    }

    // unwrap the modulo-5 000 frame count of the deti tag (one ETI frame per CIF)
    fn advance_cif(&mut self, cif_count: u16) {
        let delta = match self.last_cif_count {
            Some(last) => (cif_count as u64 + CIF_COUNT_MODULO - last as u64) % CIF_COUNT_MODULO,
            None => 1,
        };
        self.last_cif_count = Some(cif_count);
        self.cif += delta;
    }

    // FIG 0/0 change flags: schedule (or cancel) the switch to the next configuration
    fn announce(&mut self, fig: &Fig0_0) {
        let Some(occurrence) = fig.occurrence_change else {
            if self.change.take().is_some() {
                log::info!("Ensemble: reconfiguration withdrawn");
            }
            self.next = None;
            return;
        };

        // the earliest CIF whose lower count part equals the occurrence change
        let lower = fig.cif_count as u64 % CIF_COUNT_LOWER_MODULO;
        let ahead = (occurrence as u64 + CIF_COUNT_LOWER_MODULO - lower) % CIF_COUNT_LOWER_MODULO;
        let at = self.cif + ahead;

        if self.change.map(|c| c.at) != Some(at) {
            log::info!(
                "Ensemble: reconfiguration announced in {} CIFs ({} ms) - change flags {:02b}",
                ahead,
                ahead * 24,
                fig.change_flags
            );
        }

        self.change = Some(Change {
            flags: fig.change_flags,
            at,
        });
    }

    // replace the current MCI with the next configuration. SI and data not repeated in the
    // next configuration (labels, programme types, announcement support, languages, audio format) are kept for unchanged services and
    // components. returns true if the ensemble changed.
    fn reconfigure(&mut self) -> bool {
        let Some(change) = self.change.take() else {
            return false;
        };

        // otherwise the entries of the old configuration time out (and new ones are added)
        // as the current MCI is received
        let Some(next) = self.next.take() else {
            log::warn!("Ensemble: reconfiguration without next configuration");
            return false;
        };
        if self.frame - next.since < NEXT_CONFIG_MIN_FRAMES {
            log::warn!("Ensemble: next configuration incomplete - not switching");
            return false;
        }

        let frame = self.frame;
        let next = next.mci;

        // legacy change flags 01 / 10: only part of the next configuration is signalled
        if change.flags & CHANGE_SUBCHANNELS != 0 {
            self.subchannels = next.subchannels;
        }
        if change.flags & CHANGE_SERVICES != 0 {
            self.packet_components = next.packet_components;
            let current = std::mem::replace(&mut self.services, next.services);

            for service in &mut self.services {
                let Some(old) = current.iter().find(|s| s.sid == service.sid) else {
                    continue;
                };
                if service.label.is_none() {
                    service.label = old.label.clone();
                    service.short_label = old.short_label.clone();
                }
                if service.pty.is_none() {
                    service.pty = old.pty.clone();
                }
                if service.announcement_support.is_none() {
                    service.announcement_support = old.announcement_support.clone();
                }
                for c in &mut service.components {
                    let Some(o) = old.components.iter().find(|o| o.is_same(c)) else {
                        continue;
                    };
                    c.language = c.language.or(o.language);
                    c.scids = c.scids.or(o.scids);
                    if c.audio_format.is_none() {
                        c.audio_format = o.audio_format.clone();
                    }
                    if c.user_apps.is_empty() {
                        c.user_apps = o.user_apps.clone();
                    }
                }
            }
        }

        // the next configuration was collected over several frames - it is all current now
        for sc in &mut self.subchannels {
            sc.last_seen = frame;
        }
        for p in &mut self.packet_components {
            p.last_seen = frame;
        }
        for c in self.components_mut() {
            c.last_seen = frame;
        }

        log::info!(
            "Ensemble: reconfigured at CIF {} - {} services, {} sub-channels",
            self.last_cif_count.unwrap_or_default(),
            self.services.len(),
            self.subchannels.len()
        );

        true
    }

    // remove sub-channels, components and services that are no longer announced.
    // returns true if the ensemble changed.
    fn remove_expired(&mut self) -> bool {
        let Some(oldest) = self.frame.checked_sub(ENTRY_TIMEOUT_FRAMES) else {
            return false;
        };

        let subchannels = self.subchannels.len();
        let components = self.components().count();
        let announcements = self.announcements.len();

        let frame = self.frame;
        self.announcements
            .retain(|a| frame - a.last_seen <= ANNOUNCEMENT_TIMEOUT_FRAMES);
        let removed_announcements = announcements - self.announcements.len();
        if removed_announcements > 0 {
            log::warn!("Ensemble: {removed_announcements} announcements without signalled end");
        }

        let following_changed = self.following.remove_expired(frame);
        let mut ews_changed = false;
        if self.ews.as_ref().is_some_and(|e| e.is_expired(frame)) {
            self.ews = None;
            ews_changed = true;
        } else if let Some(ews) = &mut self.ews {
            ews_changed = ews.remove_expired(frame);
        }

        self.subchannels.retain(|sc| sc.last_seen >= oldest);
        self.packet_components.retain(|p| p.last_seen >= oldest);
        for service in &mut self.services {
            service.components.retain(|c| c.last_seen >= oldest);
        }
        self.services.retain(|s| {
            let alive = !s.components.is_empty();
            if !alive {
                log::info!("Ensemble: service 0x{:04X} removed", s.sid);
            }
            alive
        });

        let removed_subchannels = subchannels - self.subchannels.len();
        let removed_components = components - self.components().count();

        if removed_subchannels + removed_components > 0 {
            log::info!(
                "Ensemble: removed {} sub-channels, {} components",
                removed_subchannels,
                removed_components
            );
        }

        ews_changed
            || following_changed
            || removed_subchannels + removed_components + removed_announcements > 0
    }

    fn components(&self) -> impl Iterator<Item = &ServiceComponent> {
        self.services.iter().flat_map(|s| s.components.iter())
    }

    /// transport mechanism of the components carried in a sub-channel
    pub fn subchannel_transport(&self, subchid: u8) -> Option<Transport> {
        self.components()
            .find(|c| c.subchannel_id == Some(subchid))
            .map(|c| c.transport)
    }

    /// whether the packet mode component at sub-channel / address carries SPI in MOT data groups
    pub fn is_spi_component(&self, subchid: u8, address: u16) -> bool {
        self.components().any(|c| {
            c.subchannel_id == Some(subchid)
                && c.user_apps.contains(&tables::UserApplication::Spi)
                && c.packet
                    .as_ref()
                    .is_some_and(|p| p.address == address && p.data_groups)
        })
    }

    fn components_mut(&mut self) -> impl Iterator<Item = &mut ServiceComponent> {
        self.services
            .iter_mut()
            .flat_map(|s| s.components.iter_mut())
    }

    // add a component announced in FIG 0/2. returns true if the ensemble changed.
    fn add_component(&mut self, entry: &super::fic::ServiceComponent, frame: u64) -> bool {
        let component = match (entry.tmid, entry.subchid, entry.packet_scid) {
            (0 | 1, Some(subchid), _) => {
                let transport = if entry.tmid == 0 {
                    Transport::StreamAudio
                } else {
                    Transport::StreamData
                };
                ServiceComponent::new(subchid, transport, entry.primary, entry.ty, frame)
            }
            (3, _, Some(scid)) => {
                // the sub-channel is only known once FIG 0/3 has been received
                let Some(p) = self.packet_components.iter().find(|p| p.info.scid == scid) else {
                    return false;
                };
                let mut c = ServiceComponent::new(
                    p.subchid,
                    Transport::PacketData,
                    entry.primary,
                    Some(p.info.dscty),
                    frame,
                );
                c.packet = Some(p.info.clone());
                c
            }
            _ => return false,
        };

        match self.services.iter_mut().find(|s| s.sid == entry.sid) {
            Some(service) => {
                if let Some(existing) = service
                    .components
                    .iter_mut()
                    .find(|c| c.is_same(&component))
                {
                    existing.last_seen = frame;
                    return false;
                }
                service.components.push(component);
            }
            None => {
                self.services.push(Service {
                    sid: entry.sid,
                    label: None,
                    short_label: None,
                    pty: None,
                    announcement_support: None,
                    components: vec![component],
                });
            }
        }

        true
    }

    pub fn update_audio_format(&mut self, scid: u8, audio_format: Option<AudioFormat>) -> bool {
        let mut updated = false;

        // println!("Updating audio format for SCID {}: {:?}", scid, audio_format);

        for service in &mut self.services {
            if let Some(component) = service.components.iter_mut().find(|c| c.scid == scid) {
                if component.audio_format != audio_format {
                    component.audio_format = audio_format.clone();
                    updated = true;
                }
            }
        }

        if updated {
            emit_event(DabEvent::EnsembleUpdated(self.clone()));
        }

        updated
    }

    /// True once after the ensemble was started over because the EId changed:
    /// everything derived from the previous ensemble must be dropped as well.
    pub fn take_replaced(&mut self) -> bool {
        std::mem::take(&mut self.replaced)
    }

    pub fn reset(&mut self) {
        self.clear();
        self.replaced = false;
        self.frame = 0;
        self.cif = 0;
        self.last_cif_count = None;
    }

    // drop the ensemble's content, keeping the time base
    fn clear(&mut self) {
        self.eid = None;
        self.ecc = None;
        self.al_flag = None;
        self.label = None;
        self.short_label = None;
        self.services.clear();
        self.subchannels.clear();
        self.announcements.clear();
        self.ews = None;
        self.following = Following::default();
        self.packet_components.clear();
        self.complete = false;
        self.change = None;
        self.next = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dab::fic::FicDecoder;
    use crate::utils::calc_crc16_ccitt;
    use futures::executor::block_on;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    // wrap FIG bodies ("type/ext header + data") into a FIB with padding and CRC
    fn fib(fig_type: u8, figs: &[&str]) -> Vec<u8> {
        let mut fib = Vec::new();
        for f in figs {
            let body = hex(f);
            fib.push((fig_type << 5) | body.len() as u8);
            fib.extend(body);
        }
        fib.resize(30, 0xFF);
        let crc = calc_crc16_ccitt(&fib);
        fib.extend(crc.to_be_bytes());
        fib
    }

    // feed a frame with the CIF count following the frames fed so far
    fn feed(ensemble: &mut Ensemble, fib: Vec<u8>) {
        let cif_count = (ensemble.frame % CIF_COUNT_MODULO) as u16;
        feed_at(ensemble, cif_count, fib);
    }

    fn feed_at(ensemble: &mut Ensemble, cif_count: u16, fib: Vec<u8>) {
        let fic = FicDecoder::from_bytes(&fib).unwrap();
        let tag = DetiTag {
            cif_count,
            timestamp: None,
            figs: fic.figs,
            carried: fic.carried,
            fibs: fic.fibs,
            fib_errors: fic.fib_errors,
            rfudf: vec![],
        };
        block_on(ensemble.feed(&tag));
    }

    #[test]
    fn builds_packet_mode_spi_service() {
        let mut e = Ensemble::new();

        // FIG 0/2 before FIG 0/3: sub-channel unknown, component not yet placed
        feed(&mut e, fib(0, &["224401000101c002"]));
        assert!(e.services.is_empty());

        feed(&mut e, fib(0, &["0300003c7801", "0984e10140e01498"]));
        feed(&mut e, fib(0, &["224401000101c002", "2844010001008000"]));
        feed(&mut e, fib(0, &["2d440100010100e101"]));
        feed(
            &mut e,
            fib(1, &["05440100014449475f535049202020202020202020fe00"]),
        );

        assert_eq!(e.ecc, Some(0xE1));
        let svc = e.services.iter().find(|s| s.sid == 0x4401_0001).unwrap();
        assert_eq!(svc.label.as_deref(), Some("DIG_SPI"));

        let c = &svc.components[0];
        assert_eq!(c.transport, Transport::PacketData);
        assert_eq!(c.scid, 30);
        assert_eq!(c.scids, Some(0));
        assert_eq!(c.ty, Some(60));
        assert_eq!(
            c.packet,
            Some(PacketInfo {
                scid: 0,
                address: 1,
                dscty: 60,
                data_groups: true
            })
        );
        assert_eq!(c.user_apps, vec![tables::UserApplication::Spi]);
    }

    #[test]
    fn assigns_user_apps_to_primary_component_only() {
        let mut e = Ensemble::new();
        // SId 0x4F32: primary audio on SubChId 1, secondary audio on SubChId 2
        feed(&mut e, fib(0, &["024f32023f063f08"]));
        // FIG 0/13: SCIdS 0 -> SLS (X-PAD AppTy 12, DSCTy 60)
        feed(&mut e, fib(0, &["0d4f320100420c3c"]));

        let svc = &e.services[0];
        assert_eq!(svc.components.len(), 2);
        assert_eq!(
            svc.components[0].user_apps,
            vec![tables::UserApplication::Sls]
        );
        assert!(svc.components[1].user_apps.is_empty());
    }

    #[test]
    fn follows_the_programme_type_of_a_service() {
        let mut e = Ensemble::new();

        // unknown service: ignored
        feed(&mut e, fib(0, &["114f32800f"]));
        assert!(e.services.is_empty());

        feed(&mut e, fib(0, &["024f32013f06", "114f32800f"]));
        assert_eq!(
            e.services[0].pty,
            Some(ProgrammeType {
                code: 15,
                name: Some("Other Music"),
                dynamic: true
            })
        );

        feed(&mut e, fib(0, &["114f320001"]));
        let pty = e.services[0].pty.as_ref().unwrap();
        assert_eq!((pty.name, pty.dynamic), (Some("News"), false));

        // a code that is not in use
        feed(&mut e, fib(0, &["114f32001f"]));
        let pty = e.services[0].pty.as_ref().unwrap();
        assert_eq!((pty.code, pty.name), (31, None));
    }

    // two services with traffic announcements: 0x4F32 in cluster 1 and 2, 0x4F33 in cluster 2,
    // one without (0x4F34)
    fn with_announcement_support() -> Ensemble {
        let mut e = Ensemble::new();
        feed(
            &mut e,
            fib(0, &["024f32013f064f33013f0a4f34013f0e", "004fff0300"]),
        );
        feed(&mut e, fib(0, &["124f3200020201024f3300020102"]));
        e
    }

    fn interrupted(e: &Ensemble) -> Vec<Vec<u32>> {
        e.announcements
            .iter()
            .map(|a| e.interrupted_services(a).iter().map(|s| s.sid).collect())
            .collect()
    }

    #[test]
    fn takes_part_in_ews_as_long_as_it_is_signalled() {
        let mut e = Ensemble::new();
        feed(&mut e, fib(0, &["004fff0300"]));
        assert!(e.ews.is_none());

        feed(&mut e, fib(0, &["af"]));
        assert!(e.ews.as_ref().unwrap().alerts.is_empty());
        feed(&mut e, fib(0, &["0f4385"]));
        assert_eq!(e.ews.as_ref().unwrap().alerts.len(), 1);

        for _ in 0..260 {
            feed(&mut e, fib(0, &["004fff0300"]));
        }
        assert!(e.ews.as_ref().unwrap().alerts.is_empty());
        for _ in 0..200 {
            feed(&mut e, fib(0, &["004fff0300"]));
        }
        assert!(e.ews.is_none());
    }

    #[test]
    fn follows_announcements_from_start_to_end() {
        let mut e = with_announcement_support();
        let support = e.services[0].announcement_support.as_ref().unwrap();
        assert_eq!(support.types, ["Road Traffic flash"]);
        assert_eq!(support.clusters, [1, 2]);
        assert!(e.services[2].announcement_support.is_none());

        // traffic in cluster 2 on sub-channel 1, weather in cluster 1 is not supported
        feed(&mut e, fib(0, &["1302000281", "1301002081"]));
        assert_eq!(e.announcements[0].types, ["Road Traffic flash"]);
        assert_eq!(e.announcements[0].subchannel_id, 1);
        assert_eq!(interrupted(&e), [vec![0x4F32, 0x4F33], vec![]]);

        feed(&mut e, fib(0, &["1302000081"]));
        assert_eq!(e.announcements.len(), 1);
        assert_eq!(e.announcements[0].cluster, 1);
    }

    #[test]
    fn ends_announcements_that_are_no_longer_repeated() {
        let mut e = with_announcement_support();
        let services = || fib(0, &["024f32013f064f33013f0a4f34013f0e"]);
        feed(&mut e, fib(0, &["1302000281"]));
        let start = e.frame;

        while e.frame < start + ANNOUNCEMENT_TIMEOUT_FRAMES {
            feed(&mut e, services());
        }
        assert_eq!(e.announcements.len(), 1);
        while e.frame < start + ANNOUNCEMENT_TIMEOUT_FRAMES + SWEEP_INTERVAL_FRAMES {
            feed(&mut e, services());
        }
        assert!(e.announcements.is_empty());
        assert_eq!(e.services.len(), 3);
    }

    #[test]
    fn alarms_interrupt_all_services_if_enabled() {
        let mut e = with_announcement_support();
        // Al flag 0
        feed(&mut e, fib(0, &["13ff000181"]));
        assert_eq!(interrupted(&e), [vec![]]);
        // Al flag 1
        feed(&mut e, fib(0, &["004fff2300"]));
        assert_eq!(interrupted(&e), [vec![0x4F32, 0x4F33, 0x4F34]]);

        // in another cluster, or with a second type
        feed(&mut e, fib(0, &["13ff000081", "1302000181", "1301000681"]));
        assert_eq!(interrupted(&e), [vec![], vec![]]);
    }

    #[test]
    fn removes_entries_no_longer_announced() {
        let mut e = Ensemble::new();
        // service A: SubChId 1, service B: SubChId 3
        let a = || fib(0, &["01040006", "024f32013f06"]);
        let b = || fib(0, &["010c0006", "024f33013f0e"]);

        feed(&mut e, a());
        feed(&mut e, b());
        assert_eq!(e.services.len(), 2);

        // only A is announced from now on
        while e.frame < 2 + ENTRY_TIMEOUT_FRAMES {
            feed(&mut e, a());
        }
        assert_eq!(e.services.len(), 2);

        while e.frame < 3 * SWEEP_INTERVAL_FRAMES {
            feed(&mut e, a());
        }
        assert_eq!(e.services.len(), 1);
        assert_eq!(e.services[0].sid, 0x4F32);
        assert_eq!(e.subchannels.len(), 1);
        assert_eq!(e.subchannels[0].id, 1);
    }

    #[test]
    fn starts_over_when_eid_changes() {
        let mut e = Ensemble::new();
        feed(
            &mut e,
            fib(0, &[&fig0_0(0, None), "01040006", "024f32013f06"]),
        );
        feed(&mut e, fib(1, &[&fig1_1(0x4F32, "Old")]));
        assert_eq!(e.eid, Some(0x4FFF));
        assert_eq!(e.services.len(), 1);
        assert!(!e.take_replaced());

        // same EId again: nothing changes
        feed(&mut e, fib(0, &[&fig0_0(2, None)]));
        assert!(!e.take_replaced());
        assert_eq!(e.services.len(), 1);

        // another ensemble on the same stream, its MCI in the same FIB as FIG 0/0
        feed(&mut e, fib(0, &["004ffe0000", "010c0006", "024f33013f0e"]));
        assert_eq!(e.eid, Some(0x4FFE));
        assert!(e.take_replaced());
        assert!(!e.take_replaced());
        assert!(e.label.is_none());
        assert_eq!(e.services.len(), 1);
        assert_eq!(e.services[0].sid, 0x4F33);
        assert_eq!(e.subchannels.len(), 1);
        assert_eq!(e.subchannels[0].id, 3);
    }

    #[test]
    fn ignores_next_configuration() {
        let mut e = Ensemble::new();
        // FIG 0/1 + 0/2 with the C/N flag set
        feed(&mut e, fib(0, &["81040006", "824f32013f06"]));
        assert!(e.services.is_empty());
        assert!(e.subchannels.is_empty());
    }

    // FIG 0/0 for EId 0x4FFF in the CIF with the given count, optionally announcing a
    // reconfiguration (change flags 11) at the occurrence change
    fn fig0_0(cif_count: u16, occurrence: Option<u8>) -> String {
        let flags = if occurrence.is_some() { 0xC0 } else { 0x00 };
        let mut s = format!(
            "004fff{:02x}{:02x}",
            flags | (cif_count / 250) as u8,
            cif_count % 250
        );
        if let Some(o) = occurrence {
            s += &format!("{o:02x}");
        }
        s
    }

    // FIG 1/1 programme service label
    fn fig1_1(sid: u16, label: &str) -> String {
        format!("01{sid:04x}{}ff00", hex_label(label))
    }

    fn hex_label(label: &str) -> String {
        format!("{label:16}")
            .bytes()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn sid(e: &Ensemble, sid: u32) -> Option<&Service> {
        e.services.iter().find(|s| s.sid == sid)
    }

    // current: 0x4F32 on SubChId 1
    const CURRENT_MCI: [&str; 2] = ["01040006", "024f32013f06"];
    // next: 0x4F32 moves to SubChId 3, 0x4F33 added on SubChId 4
    const NEXT_MCI: [&str; 2] = ["810c0006101006", "824f32013f0e4f33013f12"];

    #[test]
    fn switches_to_next_configuration_at_occurrence_change() {
        let mut e = Ensemble::new();
        for count in 0..10 {
            feed_at(&mut e, count, fib(0, &CURRENT_MCI));
        }
        feed_at(&mut e, 10, fib(1, &[&fig1_1(0x4F32, "OLD SERVICE")]));

        // announced at CIF count 11 - the next configuration applies from count 31
        for count in 11..31 {
            let fig0_0 = fig0_0(count, Some(31));
            feed_at(
                &mut e,
                count,
                fib(0, &[&fig0_0, CURRENT_MCI[0], CURRENT_MCI[1]]),
            );
            feed_at(&mut e, count, fib(0, &NEXT_MCI));
            // label of the service introduced by the reconfiguration
            feed_at(&mut e, count, fib(1, &[&fig1_1(0x4F33, "NEW SERVICE")]));
        }

        // still the current configuration
        assert_eq!(e.services.len(), 1);
        assert_eq!(e.subchannels.len(), 1);
        assert_eq!(sid(&e, 0x4F32).unwrap().components[0].scid, 1);

        // first CIF of the next configuration - no FIGs needed to switch
        feed_at(&mut e, 31, fib(0, &[]));

        assert_eq!(e.services.len(), 2);
        let mut ids: Vec<_> = e.subchannels.iter().map(|s| s.id).collect();
        ids.sort();
        assert_eq!(ids, vec![3, 4]);

        let moved = sid(&e, 0x4F32).unwrap();
        assert_eq!(moved.components[0].scid, 3);
        assert_eq!(moved.label.as_deref(), Some("OLD SERVICE"));

        let added = sid(&e, 0x4F33).unwrap();
        assert_eq!(added.components[0].scid, 4);
        assert_eq!(added.label.as_deref(), Some("NEW SERVICE"));
    }

    #[test]
    fn keeps_current_configuration_when_reconfiguration_withdrawn() {
        let mut e = Ensemble::new();
        for count in 0..20 {
            let fig0_0 = fig0_0(count, Some(30));
            feed_at(
                &mut e,
                count,
                fib(0, &[&fig0_0, CURRENT_MCI[0], CURRENT_MCI[1]]),
            );
            feed_at(&mut e, count, fib(0, &NEXT_MCI));
        }
        // change flags 00 before the occurrence change
        feed_at(&mut e, 20, fib(0, &[&fig0_0(20, None)]));
        for count in 21..40 {
            feed_at(&mut e, count, fib(0, &CURRENT_MCI));
        }

        assert_eq!(e.services.len(), 1);
        assert_eq!(sid(&e, 0x4F32).unwrap().components[0].scid, 1);
    }

    #[test]
    fn does_not_switch_to_partially_received_next_configuration() {
        let mut e = Ensemble::new();
        for count in 0..10 {
            feed_at(&mut e, count, fib(0, &CURRENT_MCI));
        }
        // tuned in just before the reconfiguration: next MCI seen in 2 frames only
        for count in 10..12 {
            let fig0_0 = fig0_0(count, Some(12));
            feed_at(&mut e, count, fib(0, &[&fig0_0, NEXT_MCI[0], NEXT_MCI[1]]));
        }
        feed_at(&mut e, 12, fib(0, &[]));

        assert_eq!(e.services.len(), 1);
        assert_eq!(sid(&e, 0x4F32).unwrap().components[0].scid, 1);
    }

    #[test]
    fn switches_across_cif_count_wrap_with_lost_frames() {
        let mut e = Ensemble::new();
        // CIF count 4 990 (lower part 240), occurrence change 5: 15 CIFs ahead, at count 5
        for count in 4980..5000 {
            let fig0_0 = fig0_0(count, (count >= 4990).then_some(5));
            feed_at(
                &mut e,
                count,
                fib(0, &[&fig0_0, CURRENT_MCI[0], CURRENT_MCI[1]]),
            );
            feed_at(&mut e, count, fib(0, &NEXT_MCI));
        }
        for count in 0..4 {
            feed_at(&mut e, count, fib(0, &[&fig0_0(count, Some(5))]));
        }
        assert_eq!(e.services.len(), 1);

        // counts 4 to 6 lost
        feed_at(&mut e, 7, fib(0, &[]));
        assert_eq!(e.services.len(), 2);
        assert_eq!(sid(&e, 0x4F32).unwrap().components[0].scid, 3);
    }
}
