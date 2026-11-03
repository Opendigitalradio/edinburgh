//! Convert unsigned interleaved RTL-SDR IQ while preserving partial reads.

use std::io;

use num_complex::Complex;

#[derive(Default)]
pub struct IqSamples {
    samples: Vec<Complex<f32>>,
    pending_i: Option<u8>,
    sample_count: u64,
}

impl IqSamples {
    pub fn feed(&mut self, mut bytes: &[u8]) -> &[Complex<f32>] {
        self.samples.clear();
        if bytes.is_empty() {
            return &self.samples;
        }
        if let Some(i) = self.pending_i.take() {
            self.samples.push(cu8_sample(i, bytes[0]));
            bytes = &bytes[1..];
        }
        let (pairs, remainder) = bytes.as_chunks::<2>();
        self.samples
            .extend(pairs.iter().map(|&[i, q]| cu8_sample(i, q)));
        self.pending_i = remainder.first().copied();
        self.sample_count += self.samples.len() as u64;
        &self.samples
    }

    pub fn sample_count(&self) -> u64 {
        self.sample_count
    }

    pub fn finish(&self) -> io::Result<()> {
        if self.pending_i.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "IQ input ended halfway through an I/Q sample",
            ));
        }
        Ok(())
    }
}

fn cu8_sample(i: u8, q: u8) -> Complex<f32> {
    Complex::new(
        (f32::from(i) - 127.5) / 128.0,
        (f32::from(q) - 127.5) / 128.0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_iq_pairs_across_odd_and_empty_reads() {
        let mut iq = IqSamples::default();
        assert_eq!(iq.feed(&[0, 255, 128]), [cu8_sample(0, 255)]);
        assert!(iq.feed(&[]).is_empty());
        assert_eq!(
            iq.feed(&[127, 1, 2]),
            [cu8_sample(128, 127), cu8_sample(1, 2)]
        );
        assert_eq!(iq.sample_count(), 3);
        iq.finish().unwrap();
        iq.feed(&[3]);
        assert_eq!(
            iq.finish().unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }
}
