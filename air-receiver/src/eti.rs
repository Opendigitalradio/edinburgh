//! Conversion of one ETI(NI) frame into one EDI Application Frame.
//!
//! The ETI layout follows ETS 300 799. The EDI TAG and AF layouts follow
//! TS 102 693 and TS 102 821. Only DAB Mode I is accepted by this receiver.

use std::fmt;

pub const ETI_FRAME_SIZE: usize = 6144;
const FIC_SIZE: usize = 96;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    InvalidSync,
    InvalidMode(u8),
    InvalidHeader,
    InvalidLength,
    InvalidHeaderCrc,
    InvalidPayloadCrc,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Error {}

#[derive(Debug, Clone)]
pub struct Subchannel<'a> {
    pub id: u8,
    pub start_address: u16,
    pub protection: u8,
    pub data: &'a [u8],
}

#[derive(Debug, Clone)]
pub struct EtiFrame<'a> {
    pub frame_count: u8,
    pub frame_phase: u8,
    pub status: u8,
    pub mnsc: [u8; 2],
    pub fic: &'a [u8],
    pub subchannels: Vec<Subchannel<'a>>,
}

fn crc16(data: &[u8]) -> u16 {
    let mut crc = 0xffffu16;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc ^ 0xffff
}

pub fn parse(frame: &[u8; ETI_FRAME_SIZE]) -> Result<EtiFrame<'_>, Error> {
    if !matches!(&frame[1..4], [0x07, 0x3a, 0xb6] | [0xf8, 0xc5, 0x49]) {
        return Err(Error::InvalidSync);
    }
    let frame_count = frame[4];
    if frame_count >= 250 {
        return Err(Error::InvalidHeader);
    }
    let fic_present = frame[5] & 0x80 != 0;
    let stream_count = usize::from(frame[5] & 0x7f);
    let frame_phase = frame[6] >> 5;
    let mode = (frame[6] >> 3) & 0x03;
    if mode != 1 {
        return Err(Error::InvalidMode(mode));
    }
    if stream_count > 64 || !fic_present {
        return Err(Error::InvalidHeader);
    }

    let frame_length_words = usize::from((u16::from(frame[6] & 7) << 8) | u16::from(frame[7]));
    let header_end = 8 + stream_count * 4 + 4;
    let header_crc = u16::from_be_bytes([frame[header_end - 2], frame[header_end - 1]]);
    if crc16(&frame[4..header_end - 2]) != header_crc {
        return Err(Error::InvalidHeaderCrc);
    }

    let fic_start = header_end;
    let fic_end = fic_start + FIC_SIZE;
    let mut payload_end = fic_end;
    let mut subchannels = Vec::with_capacity(stream_count);
    let mut stream_words = 0usize;
    for index in 0..stream_count {
        let offset = 8 + index * 4;
        let characterization = &frame[offset..offset + 4];
        let length_words =
            usize::from((u16::from(characterization[2] & 3) << 8) | u16::from(characterization[3]));
        let length_bytes = length_words * 8;
        let next_end = payload_end
            .checked_add(length_bytes)
            .ok_or(Error::InvalidLength)?;
        if next_end > ETI_FRAME_SIZE - 8 {
            return Err(Error::InvalidLength);
        }
        subchannels.push(Subchannel {
            id: characterization[0] >> 2,
            start_address: (u16::from(characterization[0] & 3) << 8)
                | u16::from(characterization[1]),
            protection: characterization[2] >> 2,
            data: &frame[payload_end..next_end],
        });
        payload_end = next_end;
        stream_words += length_words * 2;
    }
    if frame_length_words != stream_count + 1 + FIC_SIZE / 4 + stream_words {
        return Err(Error::InvalidLength);
    }
    let payload_crc = u16::from_be_bytes([frame[payload_end], frame[payload_end + 1]]);
    if crc16(&frame[fic_start..payload_end]) != payload_crc {
        return Err(Error::InvalidPayloadCrc);
    }

    Ok(EtiFrame {
        frame_count,
        frame_phase,
        status: frame[0],
        mnsc: [frame[header_end - 4], frame[header_end - 3]],
        fic: &frame[fic_start..fic_end],
        subchannels,
    })
}

fn fig_cif_high(fic: &[u8], frame_count: u8) -> Option<u8> {
    fic.as_chunks::<32>()
        .0
        .iter()
        .filter(|fib| crate::dab::constants::fib_crc_valid(*fib))
        .filter_map(crate::dab::fic::fib::fic_cif_count)
        .find(|count| count % 250 == u16::from(frame_count))
        .map(|count| (count / 250) as u8)
}

fn add_tag(payload: &mut Vec<u8>, name: [u8; 4], value: &[u8]) {
    payload.extend_from_slice(&name);
    payload.extend_from_slice(&((value.len() * 8) as u32).to_be_bytes());
    payload.extend_from_slice(value);
}

struct EdiHeader {
    cif_count: u16,
    frame_phase: u8,
    status: u8,
    mnsc: [u8; 2],
}

#[derive(Debug, Default)]
pub struct EdiEncoder {
    sequence: u16,
    cif_high: u8,
    last_frame_count: Option<u8>,
}

impl EdiEncoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn encode(&mut self, eti: &EtiFrame<'_>) -> Vec<u8> {
        if let Some(high) = fig_cif_high(eti.fic, eti.frame_count) {
            self.cif_high = high % 20;
        } else if self
            .last_frame_count
            .is_some_and(|previous| previous > 200 && eti.frame_count < 50)
        {
            self.cif_high = (self.cif_high + 1) % 20;
        }
        self.last_frame_count = Some(eti.frame_count);

        self.encode_parts(
            EdiHeader {
                cif_count: u16::from(self.cif_high) * 250 + u16::from(eti.frame_count),
                frame_phase: eti.frame_phase,
                status: eti.status,
                mnsc: eti.mnsc,
            },
            eti.fic,
            &eti.subchannels,
        )
    }

    /// Encode one CIF emitted by the Rust DAB demodulator directly as EDI.
    pub fn encode_cif(
        &mut self,
        cif_count: u16,
        fic: &[u8; FIC_SIZE],
        subchannels: &[Subchannel<'_>],
    ) -> Vec<u8> {
        self.cif_high = ((cif_count / 250) % 20) as u8;
        self.last_frame_count = Some((cif_count % 250) as u8);
        self.encode_parts(
            EdiHeader {
                cif_count: cif_count % 5000,
                frame_phase: (cif_count % 8) as u8,
                status: 0xff,
                mnsc: [0xff; 2],
            },
            fic,
            subchannels,
        )
    }

    fn encode_parts(
        &mut self,
        header: EdiHeader,
        fic: &[u8],
        subchannels: &[Subchannel<'_>],
    ) -> Vec<u8> {
        let mut tags = Vec::with_capacity(6144);
        add_tag(&mut tags, *b"*ptr", b"DETI\0\0\0\0");

        let mut deti = Vec::with_capacity(6 + fic.len());
        deti.push(0x40 | (header.cif_count / 250) as u8);
        deti.push((header.cif_count % 250) as u8);
        deti.push(header.status);
        deti.push((1 << 6) | (header.frame_phase << 3));
        deti.extend_from_slice(&header.mnsc);
        deti.extend_from_slice(fic);
        add_tag(&mut tags, *b"deti", &deti);

        for (index, subchannel) in subchannels.iter().enumerate() {
            let mut value = Vec::with_capacity(3 + subchannel.data.len());
            value.push((subchannel.id << 2) | (subchannel.start_address >> 8) as u8);
            value.push(subchannel.start_address as u8);
            value.push(subchannel.protection << 2);
            value.extend_from_slice(subchannel.data);
            add_tag(&mut tags, [b'e', b's', b't', (index + 1) as u8], &value);
        }
        while tags.len() % 8 != 0 {
            tags.push(0);
        }

        let mut packet = Vec::with_capacity(10 + tags.len() + 2);
        packet.extend_from_slice(b"AF");
        packet.extend_from_slice(&(tags.len() as u32).to_be_bytes());
        packet.extend_from_slice(&self.sequence.to_be_bytes());
        self.sequence = self.sequence.wrapping_add(1);
        packet.extend_from_slice(&[0x90, b'T']);
        packet.extend_from_slice(&tags);
        let crc = crc16(&packet);
        packet.extend_from_slice(&crc.to_be_bytes());
        packet
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_sync() {
        assert_eq!(parse(&[0; ETI_FRAME_SIZE]).unwrap_err(), Error::InvalidSync);
    }

    #[test]
    fn ignores_bad_crc_or_other_ensemble_counters_when_reconstructing_eti_clock() {
        let mut fic = [0xff; 96];
        fic[..6].copy_from_slice(&[5, 0, 0x40, 1, 19, 249]);
        let crc = crc16(&fic[..30]);
        fic[30..32].copy_from_slice(&crc.to_be_bytes());
        assert_eq!(fig_cif_high(&fic, 249), Some(19));
        fic[6] ^= 1;
        assert_eq!(fig_cif_high(&fic, 249), None);
        fic[1] = 0x40;
        let crc = crc16(&fic[..30]);
        fic[30..32].copy_from_slice(&crc.to_be_bytes());
        assert_eq!(fig_cif_high(&fic, 249), None);
    }

    #[test]
    fn preserves_fic_and_all_subchannels() {
        let mut raw = [0x55; ETI_FRAME_SIZE];
        raw[..4].copy_from_slice(&[0xff, 0x07, 0x3a, 0xb6]);
        raw[4] = 7;
        raw[5] = 0x82;
        raw[6] = 0x08;
        raw[7] = 31;
        raw[8..12].copy_from_slice(&[4, 0, 0x80, 1]);
        raw[12..16].copy_from_slice(&[8, 8, 0x84, 1]);
        raw[16..18].copy_from_slice(&[0xff, 0xff]);
        let header_crc = crc16(&raw[4..18]);
        raw[18..20].copy_from_slice(&header_crc.to_be_bytes());
        raw[20..116].fill(0xff);
        raw[116..124].fill(0x11);
        raw[124..132].fill(0x22);
        let payload_crc = crc16(&raw[20..132]);
        raw[132..134].copy_from_slice(&payload_crc.to_be_bytes());

        let eti = parse(&raw).unwrap();
        assert_eq!(eti.subchannels.len(), 2);
        assert_eq!(eti.subchannels[0].data, &[0x11; 8]);
        assert_eq!(eti.subchannels[1].data, &[0x22; 8]);
        let edi = EdiEncoder::new().encode(&eti);
        assert_eq!(&edi[..2], b"AF");
        assert!(edi.windows(4).any(|window| window == b"deti"));
        assert!(edi.windows(4).any(|window| window == [b'e', b's', b't', 1]));
        assert!(edi.windows(4).any(|window| window == [b'e', b's', b't', 2]));
    }
}
