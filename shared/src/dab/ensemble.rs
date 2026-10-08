use serde::Serialize;
use std::fmt;

use super::bus::{emit_event, DabEvent};
use super::fic::Fig;
use super::frame::DetiTag;
use super::msc::AudioFormat;
use super::tables;

/// entries no longer announced in the FIC are removed after this many frames (2 s at 24 ms)
const ENTRY_TIMEOUT_FRAMES: u64 = 2000 / 24;
/// how often expired entries are removed (40 frames = 960 ms)
const SWEEP_INTERVAL_FRAMES: u64 = 40;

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
}

#[derive(Debug, Clone, Serialize)]
pub struct Service {
    pub sid: u32,
    pub label: Option<String>,
    pub short_label: Option<String>,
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
    pub complete: bool,
    // FIG 0/3 by SCId - needed to place packet mode components announced in FIG 0/2
    #[serde(skip)]
    packet_components: Vec<PacketEntry>,
    // frames (24 ms) fed so far - time base for removing entries that left the multiplex
    #[serde(skip)]
    frame: u64,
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
            complete: false,
            packet_components: Vec::new(),
            frame: 0,
        }
    }

    pub async fn feed(&mut self, tag: &DetiTag) -> bool {
        let mut updated = false;

        self.frame += 1;
        let frame = self.frame;

        for fig in &tag.figs {
            // MCI for the next configuration (multiplex reconfiguration) - not valid yet
            if Self::is_next_config(fig) {
                continue;
            }

            match fig {
                Fig::F0_0(fig) => {
                    updated |= self.eid.replace(fig.eid) != Some(fig.eid);
                    updated |= self.al_flag.replace(fig.al_flag) != Some(fig.al_flag);
                }
                Fig::F0_1(fig) => {
                    for sc in &fig.subchannels {
                        let existing_sc = self.subchannels.iter_mut().find(|s| s.id == sc.id);

                        match existing_sc {
                            Some(existing_sc) => {
                                existing_sc.last_seen = frame;
                                updated |= existing_sc.start.replace(sc.start) != Some(sc.start);
                                updated |= existing_sc.size.replace(sc.size.unwrap_or_default())
                                    != sc.size;
                                updated |=
                                    existing_sc.bitrate.replace(sc.bitrate.unwrap_or_default())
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
                                updated |= component.language.replace(lang.language)
                                    != Some(lang.language);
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
                Fig::F1_0(fig) => {
                    updated |= self.label.replace(fig.label.clone()) != Some(fig.label.clone());
                    updated |= self.short_label.replace(fig.short_label.clone())
                        != Some(fig.short_label.clone());
                }
                Fig::F1_1(fig) => {
                    if let Some(service) =
                        self.services.iter_mut().find(|s| s.sid == fig.sid as u32)
                    {
                        updated |=
                            service.label.replace(fig.label.clone()) != Some(fig.label.clone());
                        updated |= service.short_label.replace(fig.short_label.clone())
                            != Some(fig.short_label.clone());
                    }
                }
                Fig::F1_5(fig) => {
                    if let Some(service) = self.services.iter_mut().find(|s| s.sid == fig.sid) {
                        updated |=
                            service.label.replace(fig.label.clone()) != Some(fig.label.clone());
                        updated |= service.short_label.replace(fig.short_label.clone())
                            != Some(fig.short_label.clone());
                    }
                }
                _ => {}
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

    fn is_next_config(fig: &Fig) -> bool {
        match fig {
            Fig::F0_1(f) => f.base.next_config(),
            Fig::F0_2(f) => f.base.next_config(),
            Fig::F0_3(f) => f.base.next_config(),
            Fig::F0_8(f) => f.base.next_config(),
            _ => false,
        }
    }

    // remove sub-channels, components and services that are no longer announced.
    // returns true if the ensemble changed.
    fn remove_expired(&mut self) -> bool {
        let Some(oldest) = self.frame.checked_sub(ENTRY_TIMEOUT_FRAMES) else {
            return false;
        };

        let subchannels = self.subchannels.len();
        let components = self.components().count();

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

        removed_subchannels + removed_components > 0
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

        let same = |c: &ServiceComponent| match (&c.packet, &component.packet) {
            (Some(a), Some(b)) => a.scid == b.scid,
            (None, None) => c.scid == component.scid,
            _ => false,
        };

        match self.services.iter_mut().find(|s| s.sid == entry.sid) {
            Some(service) => {
                if let Some(existing) = service.components.iter_mut().find(|c| same(c)) {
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

    pub fn reset(&mut self) {
        self.eid = None;
        self.ecc = None;
        self.al_flag = None;
        self.label = None;
        self.short_label = None;
        self.services.clear();
        self.subchannels.clear();
        self.packet_components.clear();
        self.frame = 0;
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

    fn feed(ensemble: &mut Ensemble, fib: Vec<u8>) {
        let tag = DetiTag {
            atstf: vec![],
            figs: FicDecoder::from_bytes(&fib).unwrap(),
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
    fn ignores_next_configuration() {
        let mut e = Ensemble::new();
        // FIG 0/1 + 0/2 with the C/N flag set
        feed(&mut e, fib(0, &["81040006", "824f32013f06"]));
        assert!(e.services.is_empty());
        assert!(e.subchannels.is_empty());
    }
}
