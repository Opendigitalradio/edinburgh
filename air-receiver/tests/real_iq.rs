use std::fs::File;
use std::io::Read;

use edinburgh_air_receiver::dab::constants::fib_crc_valid;
use edinburgh_air_receiver::dab::fic::fib::fic_cif_count;
use edinburgh_air_receiver::dab::receiver::DabReceiver;
use num_complex::Complex;

#[test]
#[ignore = "requires AIR_RECEIVER_IQ_FIXTURE pointing to a stable 2.048 MS/s CU8 capture"]
fn decodes_complete_ensemble_with_continuous_counters_and_aligned_fic() {
    let path = std::env::var("AIR_RECEIVER_IQ_FIXTURE").expect("set AIR_RECEIVER_IQ_FIXTURE");
    let mut source = File::open(path).unwrap();
    let mut receiver = DabReceiver::new();
    let mut raw = [0; 16_384];
    let mut previous = None;
    let mut emitted = 0;
    let mut signalled_counters = 0;
    loop {
        let count = source.read(&mut raw).unwrap();
        if count == 0 {
            break;
        }
        assert!(
            count.is_multiple_of(2),
            "capture ends halfway through a CU8 sample"
        );
        let samples: Vec<_> = raw[..count]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[i, q]| {
                Complex::new(
                    (f32::from(i) - 127.5) / 128.0,
                    (f32::from(q) - 127.5) / 128.0,
                )
            })
            .collect();
        for cif in receiver.process(&samples) {
            if let Some(previous) = previous {
                assert_eq!(cif.cif_count, (previous + 1) % 5000);
            }
            previous = Some(cif.cif_count);
            assert!(!cif.subchannels.is_empty());
            assert_eq!(cif.subchannels.len(), receiver.ensemble().subchannels.len());
            assert!(cif
                .subchannels
                .windows(2)
                .all(|pair| pair[0].id < pair[1].id));
            for fib in cif
                .fic
                .as_chunks::<32>()
                .0
                .iter()
                .filter(|fib| fib_crc_valid(*fib))
            {
                if let Some(signalled) = fic_cif_count(fib) {
                    assert_eq!(
                        signalled, cif.cif_count,
                        "FIC was paired with the wrong MSC CIF"
                    );
                    signalled_counters += 1;
                }
            }
            emitted += 1;
        }
    }
    assert!(emitted > 100, "not enough decoded CIFs: {emitted}");
    assert!(signalled_counters > 10);
    assert!(receiver.stats().valid_fibs > receiver.stats().invalid_fibs);
}
