//! Draws the tray icon, so that the agent neither ships an image decoder nor opaque binary data.
//!
//! The shape is the mark of `assets/icon.svg`, a tunnel with a light in it, in the same coordinates.
//! Without a connection the light is off and the tunnel is grey. A dark outline makes both readable on
//! light bars, and disappears on dark ones.

use std::{env, fs, path::Path};

/// What bars ask for: 22 and 24 px, and twice as much on dense screens.
const SIZES: [u32; 4] = [22, 24, 32, 48];

/// The part of the 64 unit canvas that is drawn: the mark and its outline, without the margin of the
/// app icon.
const ORIGIN: f32 = 12.0 - OUTLINE;
const EXTENT: f32 = 40.0 + 2.0 * OUTLINE;
const OUTLINE: f32 = 2.5;

const WHITE: [f32; 3] = [255.0, 255.0, 255.0];
const GREY: [f32; 3] = [160.0, 160.0, 160.0];
const ORANGE: [f32; 3] = [255.0, 122.0, 46.0];
const DARK: [f32; 3] = [28.0, 25.0, 23.0];

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let directory = env::var_os("OUT_DIR").expect("cargo sets OUT_DIR");
    let mut table = String::new();
    for (name, connected) in [("DISCONNECTED", false), ("CONNECTED", true)] {
        let mut entries = String::new();
        for size in SIZES {
            let file = format!("{name}-{size}.argb");
            fs::write(Path::new(&directory).join(&file), draw(size, connected)).expect("OUT_DIR is writable");
            entries += &format!("({size}, include_bytes!(\"{file}\")), ");
        }
        table += &format!("const {name}: &[(i32, &[u8])] = &[{entries}];\n");
    }
    fs::write(Path::new(&directory).join("icons.rs"), table).expect("OUT_DIR is writable");
}

/// ARGB32 in network byte order. The colour is not premultiplied: tray hosts treat the data like a
/// `GdkPixbuf` or `QImage::Format_ARGB32`, and would show dark edges otherwise.
fn draw(size: u32, connected: bool) -> Vec<u8> {
    let scale = EXTENT / size as f32;
    let mut pixels = Vec::new();
    for row in 0..size {
        for column in 0..size {
            let x = ORIGIN + (column as f32 + 0.5) * scale;
            let y = ORIGIN + (row as f32 + 0.5) * scale;
            // The distance to the edge in pixels gives the anti-aliased coverage.
            let coverage = |distance: f32| (0.5 - distance / scale).clamp(0.0, 1.0);
            let (tunnel, light) = (tunnel(x, y), light(x, y));
            let mark = if connected { tunnel.min(light) } else { tunnel };
            let fill = match connected {
                true if light < tunnel => ORANGE,
                true => WHITE,
                false => GREY,
            };
            // The mark, over a slightly larger dark one.
            let front = coverage(mark);
            let back = coverage(mark - OUTLINE) * (1.0 - front);
            let alpha = front + back;
            pixels.push((alpha * 255.0).round() as u8);
            for (fill, dark) in fill.into_iter().zip(DARK) {
                pixels.push(((fill * front + dark * back) / alpha.max(f32::EPSILON)).round() as u8);
            }
        }
    }
    pixels
}

/// Signed distance to `<path d="M16 48V32a16 16 0 0 1 32 0V48" stroke-width="8" …/>`.
fn tunnel(x: f32, y: f32) -> f32 {
    let x = (x - 32.0).abs();
    let to_centre_line =
        if y < 32.0 { (x.hypot(y - 32.0) - 16.0).abs() } else { (x - 16.0).hypot((y - 48.0).max(0.0)) };
    to_centre_line - 4.0
}

/// Signed distance to `<circle cx="32" cy="45" r="7"/>`.
fn light(x: f32, y: f32) -> f32 {
    (x - 32.0).hypot(y - 45.0) - 7.0
}
