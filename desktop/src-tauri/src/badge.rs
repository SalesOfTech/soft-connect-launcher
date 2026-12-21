//! Windows overlays are downsampled by Explorer. Draw on a transparent
//! surface at high resolution, with a solid blue edge and no white stroke.
const DIGITS: [&[(i8, i8)]; 11] = [
    &[
        (1, 4),
        (2, 1),
        (5, 0),
        (8, 1),
        (9, 4),
        (9, 10),
        (8, 13),
        (5, 14),
        (2, 13),
        (1, 10),
        (1, 4),
    ],
    &[(2, 3), (6, 0), (6, 14)],
    &[
        (1, 3),
        (2, 1),
        (5, 0),
        (8, 1),
        (9, 3),
        (8, 6),
        (1, 14),
        (9, 14),
    ],
    &[
        (1, 2),
        (4, 0),
        (7, 0),
        (9, 2),
        (9, 4),
        (7, 6),
        (4, 7),
        (7, 7),
        (9, 9),
        (9, 12),
        (7, 14),
        (4, 14),
        (1, 12),
    ],
    &[(8, 14), (8, 0), (0, 10), (10, 10)],
    &[
        (9, 0),
        (2, 0),
        (1, 7),
        (5, 6),
        (8, 7),
        (9, 9),
        (9, 11),
        (7, 14),
        (4, 14),
        (1, 12),
    ],
    &[
        (8, 0),
        (5, 1),
        (2, 4),
        (1, 8),
        (1, 11),
        (3, 14),
        (7, 14),
        (9, 11),
        (9, 9),
        (7, 6),
        (4, 6),
        (1, 8),
    ],
    &[(1, 0), (9, 0), (3, 14)],
    &[
        (5, 7),
        (2, 5),
        (1, 3),
        (3, 0),
        (7, 0),
        (9, 3),
        (8, 5),
        (5, 7),
        (2, 8),
        (1, 11),
        (3, 14),
        (7, 14),
        (9, 11),
        (8, 8),
        (5, 7),
    ],
    &[
        (2, 14),
        (5, 13),
        (8, 10),
        (9, 6),
        (9, 3),
        (7, 0),
        (3, 0),
        (1, 3),
        (1, 5),
        (3, 8),
        (6, 8),
        (9, 6),
    ],
    &[(1, 7), (9, 7), (-1, -1), (5, 3), (5, 11)],
];

fn marked(digit: usize, x: f32, y: f32) -> bool {
    DIGITS[digit].windows(2).any(|p| {
        if p[0].0 < 0 || p[1].0 < 0 {
            return false;
        }
        let (dx, dy) = ((p[1].0 - p[0].0) as f32, (p[1].1 - p[0].1) as f32);
        let (u, v) = (x - p[0].0 as f32, y - p[0].1 as f32);
        let t = ((u * dx + v * dy) / (dx * dx + dy * dy)).clamp(0., 1.);
        (u - t * dx).powi(2) + (v - t * dy).powi(2) < 1.65
    })
}

pub const SIZE: u32 = 48;

pub fn draw(count: u32) -> Vec<u8> {
    let labels = match count {
        0 => return Vec::new(),
        1..=9 => vec![count as usize],
        10..=99 => vec![(count / 10) as usize, (count % 10) as usize],
        _ => vec![9, 9, 10],
    };
    let mut image = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    let scale = [0., 1.95, 1.51, 1.12][labels.len()];
    for py in 0..SIZE {
        for px in 0..SIZE {
            let x = px as f32 + 0.5 - SIZE as f32 / 2.;
            let y = py as f32 + 0.5 - SIZE as f32 / 2.;
            let alpha = (24. - x.hypot(y)).clamp(0., 1.);
            let mut ink = 0;
            if alpha == 1. {
                for sx in [-0.375, -0.125, 0.125, 0.375] {
                    for sy in [-0.375, -0.125, 0.125, 0.375] {
                        if labels.iter().enumerate().any(|(i, digit)| {
                            let center = (i as f32 - (labels.len() - 1) as f32 / 2.) * 12.6;
                            marked(
                                *digit,
                                (x + sx) / scale + 5. - center,
                                (y + sy) / scale + 7.,
                            )
                        }) {
                            ink += 1;
                        }
                    }
                }
            }
            let blend = |base: i32| (base + (255 - base) * ink / 16) as u8;
            image.extend_from_slice(&[blend(0), blend(119), blend(234), (alpha * 255.) as u8]);
        }
    }
    image
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overlay_has_digits_and_a_blue_edge() {
        assert!(draw(0).is_empty());
        for n in [1, 8, 12, 42, 99, 100] {
            let data = draw(n);
            assert_eq!(data.len(), (SIZE * SIZE * 4) as usize);
            assert!(data.chunks_exact(4).any(|v| v == [255; 4]));
            assert!(data.chunks_exact(4).all(|v| v[3] == 255 || v[0] == 0));
        }
        assert_ne!(draw(1), draw(2));
        assert_eq!(draw(100), draw(u32::MAX));
    }
}
