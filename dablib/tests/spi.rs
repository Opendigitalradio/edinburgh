use dablib::dab::datagroup::MscDataGroup;
use dablib::dab::packet::PacketDecoder;
use dablib::dab::spi::model::{Bearer, MultimediaKind};
use dablib::dab::spi::{SpiDecoder, SpiEvent};

fn decode(fixture: &str) -> (Vec<SpiEvent>, PacketDecoder) {
    let path = format!(
        "{}/tests/fixtures/spi/{}",
        env!("CARGO_MANIFEST_DIR"),
        fixture
    );
    let data = std::fs::read(path).unwrap();

    let mut packets = PacketDecoder::new();
    let mut spi = SpiDecoder::new(30, 1);
    let mut events = Vec::new();

    // one 24-byte packet per 24 ms frame at 8 kbit/s
    for frame in data.chunks(24) {
        for (address, dg) in packets.feed(frame) {
            assert_eq!(address, 1);
            events.extend(spi.feed(&MscDataGroup::from_bytes(&dg)));
        }
    }
    (events, packets)
}

#[test]
fn decodes_service_information_from_live_carousel() {
    let (events, packets) = decode("carousel-dir-si.bin");
    assert_eq!(packets.stats.crc_errors, 0);
    assert_eq!(packets.stats.data_groups, 2);

    let directory = events.iter().find_map(|e| match e {
        SpiEvent::Directory(d) => Some(d),
        _ => None,
    });
    let entries = &directory.expect("directory").entries;
    assert_eq!(entries.len(), 61);
    // announced, whether received or not
    assert!(entries.iter().all(|e| e.size > 0));
    assert_eq!(
        entries.iter().filter(|e| e.content_type == "7/0").count(),
        1
    );

    let si = events
        .iter()
        .find_map(|e| match e {
            SpiEvent::ServiceInformation(si) => Some(si),
            _ => None,
        })
        .expect("SI object");

    assert_eq!(si.scope_id.as_deref(), Some("e1.4401"));
    let ensemble = si.info.ensemble.as_ref().unwrap();
    assert_eq!((ensemble.ecc, ensemble.eid), (Some(0xE1), Some(0x4401)));
    assert_eq!(ensemble.names.medium_name.as_deref(), Some("DIG D04 - ZH"));
    assert_eq!(si.info.services.len(), 15);

    let radio_x = &si.info.services[0];
    assert_eq!(radio_x.names.short_name.as_deref(), Some("Radio X"));
    assert!(radio_x.bearers.contains(&Bearer::Dab {
        ecc: 0xE1,
        eid: 0x4401,
        sid: 0x4F32,
        scids: 0
    }));
    let kinds: Vec<_> = radio_x.multimedia.iter().map(|m| m.kind).collect();
    assert_eq!(
        kinds,
        vec![
            Some(MultimediaKind::LogoColourSquare),
            Some(MultimediaKind::LogoColourRectangle),
            Some(MultimediaKind::LogoUnrestricted),
            Some(MultimediaKind::LogoUnrestricted),
        ]
    );

    // the SI object arrives before the directory, the logos never
    let status = events
        .iter()
        .filter_map(|e| match e {
            SpiEvent::CarouselStatus(s) => Some(s),
            _ => None,
        })
        .next_back()
        .unwrap();
    assert_eq!(
        (status.objects, status.received, status.invalid),
        (61, 1, 0)
    );
    assert!(!events.iter().any(|e| matches!(e, SpiEvent::ServiceLogo(_))));
}

#[test]
fn skips_fec_and_padding_packets_of_enhanced_packet_mode() {
    let (events, packets) = decode("odr-dabmux-subch30-head.bin");
    assert_eq!(packets.stats.crc_errors, 0);
    assert_eq!(packets.stats.continuity_errors, 0);

    let status = events.iter().find_map(|e| match e {
        SpiEvent::CarouselStatus(s) => Some(s),
        _ => None,
    });
    assert_eq!(status.map(|s| s.objects), Some(61));
}
