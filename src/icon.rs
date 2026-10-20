//! The app icons, embedded from `assets/`.
//!   tray-*.png   a bolder cut of the logo for the tray, one per size (scripts/tray-icons.py)
//!   warden-*.png the logo itself (source: warden.svg / warden-1024.png)

const TRAY: &[(u32, &[u8])] = &[
    (16, include_bytes!("../assets/tray-16.png")),
    (20, include_bytes!("../assets/tray-20.png")),
    (24, include_bytes!("../assets/tray-24.png")),
    (32, include_bytes!("../assets/tray-32.png")),
    (40, include_bytes!("../assets/tray-40.png")),
    (48, include_bytes!("../assets/tray-48.png")),
    (64, include_bytes!("../assets/tray-64.png")),
];
const WINDOW_256: &[u8] = include_bytes!("../assets/warden-256.png");

/// The tray icon at the size the system draws it, so it's never blurred by resampling.
pub fn tray() -> (Vec<u8>, u32, u32) {
    let want = tray_size();
    let (_, bytes) = TRAY.iter().find(|(s, _)| *s >= want).unwrap_or(TRAY.last().expect("tray icons"));
    decode(bytes)
}

/// Windows: the small-icon size for the current scaling (16 at 100%, 24 at 150%, 32 at 200%…).
#[cfg(windows)]
fn tray_size() -> u32 {
    #[link(name = "user32")]
    extern "system" {
        fn GetSystemMetrics(index: i32) -> i32;
    }
    const SM_CXSMICON: i32 = 49;
    match unsafe { GetSystemMetrics(SM_CXSMICON) } {
        n if n > 0 => n as u32,
        _ => 16,
    }
}

/// The macOS menu bar is 22 pt, retina: 44 px, served from the 64 px cut.
#[cfg(target_os = "macos")]
fn tray_size() -> u32 {
    64
}

#[cfg(all(unix, not(target_os = "macos")))]
fn tray_size() -> u32 {
    32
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
    fn icons_are_rgba_and_tray_sizes_match_their_names() {
        for (size, bytes) in super::TRAY {
            let (rgba, w, h) = super::decode(bytes);
            assert_eq!((w, h), (*size, *size));
            assert_eq!(rgba.len(), (w * h * 4) as usize);
        }
        let (rgba, w, h) = super::window();
        assert_eq!(rgba.len(), (w * h * 4) as usize);
        let (_, w, _) = super::tray();
        assert!(w >= 16);
    }
}
