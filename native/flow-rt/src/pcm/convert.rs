pub fn decode(b: &[u8], samples: &mut [f32]) {
    for (x, pair) in samples.iter_mut().zip(b.as_chunks::<2>().0.iter()) {
        *x = i16::from_le_bytes([pair[0], pair[1]]) as f32 / 32768.0;
    }
}
pub fn encode(samples: &[f32], b: &mut [u8]) {
    for (x, pair) in samples.iter().zip(b.as_chunks_mut::<2>().0.iter_mut()) {
        pair.copy_from_slice(&((*x * 32768.).round_ties_even() as i16).to_le_bytes())
    }
}
#[test]
fn pcm16() {
    for n in i16::MIN..=i16::MAX {
        let mut f = [0.];
        decode(&n.to_le_bytes(), &mut f);
        let mut out = [0; 2];
        encode(&f, &mut out);
        assert_eq!(out, n.to_le_bytes())
    }
}
