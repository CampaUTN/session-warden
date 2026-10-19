//! The app icon, drawn in code: an orange disc with a white clock (history).

pub fn rgba(size: u32) -> Vec<u8> {
    let s = size as f32;
    let c = s / 2.0;
    let disc = s / 2.0 - 0.5;
    let ring = s * 0.25;
    let stroke = (s * 0.09).max(1.5);
    // Clock hands: up to 12 o'clock, then to about 4 o'clock.
    let hands = [((c, c), (c, c - ring * 0.65)), ((c, c), (c + ring * 0.5, c + ring * 0.35))];

    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let d = ((px - c).powi(2) + (py - c).powi(2)).sqrt();
            let disc_a = (disc - d + 0.5).clamp(0.0, 1.0);
            let ring_d = (d - ring).abs();
            let hand_d = hands.iter().map(|&(a, b)| seg_dist((px, py), a, b)).fold(f32::MAX, f32::min);
            let white = (stroke / 2.0 - ring_d.min(hand_d) + 0.5).clamp(0.0, 1.0);
            let (r, g, b) = mix((217.0, 119.0, 87.0), (255.0, 255.0, 255.0), white);
            out.extend([r as u8, g as u8, b as u8, (disc_a * 255.0) as u8]);
        }
    }
    out
}

fn mix(a: (f32, f32, f32), b: (f32, f32, f32), t: f32) -> (f32, f32, f32) {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t, a.2 + (b.2 - a.2) * t)
}

fn seg_dist(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 { 0.0 } else { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0) };
    let (qx, qy) = (a.0 + t * dx, a.1 + t * dy);
    ((p.0 - qx).powi(2) + (p.1 - qy).powi(2)).sqrt()
}
