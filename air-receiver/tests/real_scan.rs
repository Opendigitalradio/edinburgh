use std::fs::File;
use std::io::Read;

use edinburgh_air_receiver::dab::constants::SAMPLE_RATE;
use edinburgh_air_receiver::dab::fic::probe::EnsembleProbe;
use edinburgh_air_receiver::dab::receiver::DabReceiver;
use edinburgh_air_receiver::iq::IqSamples;

#[test]
#[ignore = "requires AIR_RECEIVER_IQ_FIXTURE pointing to a stable labelled CU8 ensemble"]
fn fic_only_probe_matches_normal_reception_on_recorded_iq() {
    let path = std::env::var("AIR_RECEIVER_IQ_FIXTURE").expect("set AIR_RECEIVER_IQ_FIXTURE");
    let mut input = File::open(path)
        .unwrap()
        .take(u64::from(SAMPLE_RATE) * 2 * 4);
    let mut iq = IqSamples::default();
    let mut probe = EnsembleProbe::default();
    let mut receiver = DabReceiver::new();
    let mut raw = [0; 16_384];
    loop {
        let count = input.read(&mut raw).unwrap();
        if count == 0 {
            break;
        }
        let samples = iq.feed(&raw[..count]);
        probe.process(samples);
        receiver.process(samples);
    }
    let detection = probe.detection().expect("no confirmed ensemble");
    assert!(probe.ready(), "did not receive an ensemble label");
    assert_eq!(Some(detection.ensemble_id), receiver.ensemble().ensemble_id);
    assert_eq!(detection.label, receiver.ensemble().ensemble_label);
    assert_eq!(probe.stats().valid_fibs, receiver.stats().valid_fibs);
    assert_eq!(probe.stats().invalid_fibs, receiver.stats().invalid_fibs);
    assert_eq!(probe.stats().emitted_cifs, 0);
    assert!(receiver.stats().emitted_cifs > 0);
    // A separate frequency gets a fresh probe with no retained identity.
    assert!(EnsembleProbe::default().detection().is_none());
}
