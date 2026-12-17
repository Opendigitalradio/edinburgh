//! Viterbi convolutional decoder for DAB.
//!
//! DAB uses a rate 1/4 mother code with constraint length K=7 (64 states).
//! Generator polynomials (octal): G1=133, G2=171, G3=145, G4=133.
//! Note: G1 == G4 in the DAB standard.
//!
//! For the FIC, the code is punctured to rate 1/3 (one of the four output
//! streams is discarded per puncturing pattern).
//!
//! Reference: ETSI EN 300 401 §11.1, welle.io src/backend/viterbi.cpp

/// Generator polynomials for the rate-1/4 convolutional code (octal).
///
/// DAB standard (ETSI EN 300 401) uses the "official" polynomials:
///   G1=0155, G2=0117, G3=0123, G4=0155
/// where the input bit enters at the LSB of the shift register.
///
/// The "bit-reversed" form {0133, 0171, 0145, 0133} has the input at MSB.
/// Both produce the same trellis but with different state numbering.
/// We must match the convention used by the DAB transmitter.
///
/// welle.io uses {0155, 0117, 0123, 0155} with a butterfly decoder where
/// the state register has the newest bit at LSB. We need our build_output_table
/// and state transitions to be consistent.
const POLY: [u8; 4] = [
    0o155, // G1 (official DAB standard)
    0o117, // G2
    0o123, // G3
    0o155, // G4 (same as G1)
];

const K: usize = 7; // Constraint length
const NUM_STATES: usize = 1 << (K - 1); // 64 states

/// Compute the parity (number of 1-bits mod 2) of a byte.
#[inline]
const fn parity(x: u8) -> u8 {
    let mut v = x;
    v ^= v >> 4;
    v ^= v >> 2;
    v ^= v >> 1;
    v & 1
}

/// Build the branch output table.
/// For each state (0..63) and input bit (0 or 1), compute the 4-bit output.
/// Returns `output[state][input]` as a [u8; 4] (one bit per generator).
///
/// Convention (matching welle.io / DAB standard):
/// - State = upper (K-1) = 6 bits of shift register
/// - Input bit enters at LSB (bit 0)
/// - Register = (state << 1) | input
const fn build_output_table() -> [[[u8; 4]; 2]; NUM_STATES] {
    let mut table = [[[0; 4]; 2]; NUM_STATES];
    let mut state = 0;
    while state < NUM_STATES {
        let mut input = 0;
        while input < 2 {
            let reg = ((state as u8) << 1) | input as u8;
            let mut generator = 0;
            while generator < 4 {
                table[state][input][generator] = parity(reg & POLY[generator]);
                generator += 1;
            }
            input += 1;
        }
        state += 1;
    }
    table
}

const OUTPUT_TABLE: [[[u8; 4]; 2]; NUM_STATES] = build_output_table();

/// Decode a terminated DAB convolutional block. Both FIC and MSC append six
/// zero tail bits, so traceback starts at the known final state zero.
pub fn viterbi_decode_state0(soft_bits: &[i8]) -> (Vec<u8>, i32) {
    let n_steps = soft_bits.len() / 4;
    if n_steps == 0 {
        return (Vec::new(), 0);
    }

    let output_table = &OUTPUT_TABLE;

    // Match welle.io: small penalty for non-start states
    let mut prev_metrics = [-63i32; NUM_STATES];
    let mut curr_metrics = [i32::MIN / 2; NUM_STATES];
    prev_metrics[0] = 0;

    let mut survivors = vec![[0u8; NUM_STATES]; n_steps];

    const RENORM_THRESHOLD: i32 = 100_000;

    for (step, survivor_row) in survivors.iter_mut().enumerate() {
        for m in curr_metrics.iter_mut() {
            *m = i32::MIN / 2;
        }

        let base = step * 4;
        let s0 = soft_bits[base] as i32;
        let s1 = soft_bits[base + 1] as i32;
        let s2 = soft_bits[base + 2] as i32;
        let s3 = soft_bits[base + 3] as i32;

        for state in 0..NUM_STATES {
            if prev_metrics[state] <= i32::MIN / 2 + 1000 {
                continue;
            }

            for input in 0..2u8 {
                let next_state = ((state << 1) | input as usize) & (NUM_STATES - 1);
                let out = &output_table[state][input as usize];

                let mut branch_metric = 0i32;
                branch_metric += if out[0] == 1 { s0 } else { -s0 };
                branch_metric += if out[1] == 1 { s1 } else { -s1 };
                branch_metric += if out[2] == 1 { s2 } else { -s2 };
                branch_metric += if out[3] == 1 { s3 } else { -s3 };

                let candidate = prev_metrics[state] + branch_metric;
                if candidate > curr_metrics[next_state] {
                    curr_metrics[next_state] = candidate;
                    survivor_row[next_state] = state as u8;
                }
            }
        }

        std::mem::swap(&mut prev_metrics, &mut curr_metrics);

        // Renormalize to prevent overflow
        let max_metric = prev_metrics.iter().copied().max().unwrap_or(0);
        if max_metric > RENORM_THRESHOLD {
            for m in prev_metrics.iter_mut() {
                if *m > i32::MIN / 2 + 1000 {
                    *m -= max_metric;
                }
            }
        }
    }

    // Always trace back from state 0 (tail-terminated code)
    let best_metric = prev_metrics[0];
    let mut decoded = vec![0u8; n_steps];
    let mut state = 0usize;
    for step in (0..n_steps).rev() {
        decoded[step] = (state & 1) as u8;
        state = survivors[step][state] as usize;
    }

    (decoded, best_metric)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parity() {
        assert_eq!(parity(0b0000_0000), 0);
        assert_eq!(parity(0b0000_0001), 1);
        assert_eq!(parity(0b0000_0011), 0);
        assert_eq!(parity(0b0111_1111), 1);
    }

    #[test]
    fn test_output_table_state0() {
        let table = build_output_table();
        // State 0, input 0: register = 0b0_000000, all polys give parity(0) = 0
        assert_eq!(table[0][0], [0, 0, 0, 0]);
        // State 0, input 1: register = 0b1_000000 = 0x40
        // G1=0o133=0x5B: 0x40 & 0x5B = 0x40 = parity(1) = 1
        // G2=0o171=0x79: 0x40 & 0x79 = 0x40 = parity(1) = 1
        // G3=0o145=0x65: 0x40 & 0x65 = 0x40 = parity(1) = 1
        // G4=0o133=0x5B: same as G1 = 1
        assert_eq!(table[0][1], [1, 1, 1, 1]);
    }

    #[test]
    fn test_encode_decode_roundtrip() {
        // Encode a short message, then decode and verify
        let message = [1u8, 0, 1, 1, 0, 0, 1, 0];
        let table = build_output_table();

        // Encode
        let mut encoded = Vec::new();
        let mut state = 0usize;
        for &bit in &message {
            let out = table[state][bit as usize];
            for &b in &out {
                // Convert to soft: 1 -> +100 (positive = likely '1'), 0 -> -100
                encoded.push(if b == 1 { 100i8 } else { -100i8 });
            }
            state = ((state << 1) | bit as usize) & (NUM_STATES - 1);
        }
        // Add tail bits to flush the encoder
        for _ in 0..(K - 1) {
            let out = table[state][0];
            for &b in &out {
                encoded.push(if b == 1 { 100i8 } else { -100i8 });
            }
            state = (state << 1) & (NUM_STATES - 1);
        }

        let (decoded, _) = viterbi_decode_state0(&encoded);
        assert_eq!(&decoded[..message.len()], &message);
    }
}
