//! The app icon, embedded from `assets/` (the source is `assets/warden.svg`).

const TRAY_32: &[u8] = include_bytes!("../assets/warden-32.png");
const TRAY_64: &[u8] = include_bytes!("../assets/warden-64.png");
const WINDOW_256: &[u8] = include_bytes!("../assets/warden-256.png");

/// The macOS menu bar is retina, so it gets the 64 px version; Windows and Linux trays use 32 px.
pub fn tray() -> (Vec<u8>, u32, u32) {
    decode(if cfg!(target_os = "macos") { TRAY_64 } else { TRAY_32 })
}

pub fn window() -> (Vec<u8>, u32, u32) {
    decode(WINDOW_256)
}

/// RGBA pixels. The assets are 8-bit RGBA PNGs, checked by the test below.
fn decode(bytes: &[u8]) -> (Vec<u8>, u32, u32) {
    let mut reader = png::Decoder::new(bytes).read_info().expect("embedded icon is a valid PNG");
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).expect("embedded icon decodes");
    buf.truncate(info.buffer_size());
    (buf, info.width, info.height)
}

#[cfg(test)]
mod tests {
    #[test]
    fn icons_are_rgba() {
        for (rgba, w, h) in [super::tray(), super::window()] {
            assert_eq!(rgba.len(), (w * h * 4) as usize);
        }
    }
}
