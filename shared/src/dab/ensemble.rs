use serde::Serialize;
use std::fmt;

use super::bus::{emit_event, DabEvent};
use super::fic::Fig;
use super::frame::DetiTag;
use super::msc::AudioFormat;
use super::tables;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Subchannel {
    pub id: u8,
    pub start: Option<usize>,
    pub size: Option<usize>,
    pub pl: Option<String>,
    pub bitrate: Option<usize>,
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
}

impl ServiceComponent {
    fn new(scid: u8, transport: Transport, primary: bool, ty: Option<u8>) -> Self {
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
    packet_components: Vec<(u8, PacketInfo)>,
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
        }
    }

    pub async fn feed(&mut self, tag: &DetiTag) -> bool {
        let mut updated = false;

        for fig in &tag.figs {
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
                                });
                                updated = true;
                            }
                        }
                    }
                }
                Fig::F0_2(fig) => {
                    for entry in &fig.services {
                        updated |= self.add_component(entry);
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

                        match self
                            .packet_components
                            .iter_mut()
                            .find(|(_, p)| p.scid == pc.scid)
                        {
                            Some(existing) => *existing = (pc.subchid, info.clone()),
                            None => self.packet_components.push((pc.subchid, info.clone())),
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
    fn add_component(&mut self, entry: &super::fic::ServiceComponent) -> bool {
        let component = match (entry.tmid, entry.subchid, entry.packet_scid) {
            (0 | 1, Some(subchid), _) => {
                let transport = if entry.tmid == 0 {
                    Transport::StreamAudio
                } else {
                    Transport::StreamData
                };
                ServiceComponent::new(subchid, transport, entry.primary, entry.ty)
            }
            (3, _, Some(scid)) => {
                // the sub-channel is only known once FIG 0/3 has been received
                let Some((subchid, info)) =
                    self.packet_components.iter().find(|(_, p)| p.scid == scid)
                else {
                    return false;
                };
                let mut c = ServiceComponent::new(
                    *subchid,
                    Transport::PacketData,
                    entry.primary,
                    Some(info.dscty),
                );
                c.packet = Some(info.clone());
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
                if service.components.iter().any(same) {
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
}
