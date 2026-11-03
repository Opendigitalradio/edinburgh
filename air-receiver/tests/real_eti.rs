use std::fs::File;
use std::io::Read;

use edinburgh_air_receiver::eti::{self, EdiEncoder, ETI_FRAME_SIZE};

#[test]
#[ignore = "requires AIR_RECEIVER_ETI_FIXTURE pointing to a local ETI(NI) capture"]
fn decodes_captured_12c_eti_and_emits_well_framed_edi() {
    let path = std::env::var("AIR_RECEIVER_ETI_FIXTURE")
        .expect("set AIR_RECEIVER_ETI_FIXTURE to a local ETI(NI) capture");
    let mut file = File::open(path).unwrap();
    let mut encoder = EdiEncoder::new();
    let mut raw = [0; ETI_FRAME_SIZE];
    let mut frames = 0;
    let mut parsed = 0;
    let mut saw_edi = false;

    loop {
        match file.read_exact(&mut raw) {
            Ok(()) => {
                frames += 1;
                if let Ok(eti) = eti::parse(&raw) {
                    parsed += 1;
                    let edi = encoder.encode(&eti);
                    assert_eq!(&edi[..2], b"AF");
                    let tags_len = u32::from_be_bytes(edi[2..6].try_into().unwrap()) as usize;
                    assert_eq!(edi.len(), 10 + tags_len + 2);
                    assert_eq!(
                        edi[edi.len() - 2..],
                        crc16(&edi[..edi.len() - 2]).to_be_bytes()
                    );
                    assert!(edi.windows(4).any(|tag| tag == b"deti"));
                    assert!(edi.windows(4).any(|tag| tag == b"est\x01"));
                    saw_edi = true;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(error) => panic!("read ETI capture: {error}"),
        }
    }

    assert!(frames > 0, "empty ETI capture");
    assert!(
        parsed * 100 >= frames * 95,
        "only {parsed}/{frames} ETI frames passed checks"
    );
    assert!(saw_edi);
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
