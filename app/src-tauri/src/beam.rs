//! Beam on the student PC: sends this screen to the hub as JPEG frames.
//!
//! Only started after the student pressed Allow on the Beam request, and
//! stopped by the Stop bar, by the hub ending the Beam, or when the page
//! loads again. Frames go to the hub over the encrypted connection and are
//! never written to disk. View only: nothing here can move the mouse or type.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, RgbaImage};

use crate::client;
use crate::hub::MAX_FRAME_BYTES;

/// Up to 10 frames a second, so scrolling and typing look live. Slower PCs
/// send fewer: the next capture starts when the last frame is done.
const FRAME_INTERVAL: Duration = Duration::from_millis(100);
/// A screen that has not changed is not sent again, except this often, so a
/// frame dropped on a busy network is replaced soon.
const RESEND_UNCHANGED: Duration = Duration::from_secs(1);
/// Sharp enough to read code. Screens wider than this are scaled down.
const MAX_WIDTH: u32 = 1920;
/// Tried in order until a frame fits in MAX_FRAME_BYTES: first lower
/// quality, then a smaller picture. Normal screens fit at the first try.
const QUALITIES: [u8; 3] = [70, 50, 30];
const WIDTHS: [u32; 3] = [MAX_WIDTH, 1280, 960];

/// Tells the running capture loop to stop. At most one loop runs.
static RUNNING: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

/// Start sending this screen on hub connection `conn`, replacing any
/// capture that is already running.
pub fn start(conn: u64) {
    let stop_flag = Arc::new(AtomicBool::new(false));
    if let Some(old) = RUNNING.lock().unwrap_or_else(|e| e.into_inner()).replace(stop_flag.clone()) {
        old.store(true, Ordering::SeqCst);
    }
    // Capturing and encoding block for tens of milliseconds, so they get their
    // own thread instead of the async runtime.
    std::thread::spawn(move || {
        // The last picture sent, and when, to skip pictures that did not change.
        let mut last: Option<(RgbaImage, Instant)> = None;
        while !stop_flag.load(Ordering::SeqCst) {
            let started = Instant::now();
            match capture() {
                Ok(shot) if is_repeat(last.as_ref(), &shot, started) => {}
                Ok(shot) => match encode(&shot) {
                    Ok(jpeg) => {
                        if !client::send_binary(conn, jpeg) {
                            break; // the connection is gone
                        }
                        last = Some((shot, started));
                    }
                    Err(e) => eprintln!("beam: {e}"),
                },
                // e.g. the Windows secure desktop (UAC prompt) is showing: try again.
                Err(e) => eprintln!("beam: {e}"),
            }
            std::thread::sleep(FRAME_INTERVAL.saturating_sub(started.elapsed()));
        }
    });
}

/// True if `shot` is the same picture as the last one sent, and that one was
/// sent recently enough. Comparing the raw pixels takes about a millisecond,
/// far less than encoding a JPEG.
fn is_repeat(last: Option<&(RgbaImage, Instant)>, shot: &RgbaImage, now: Instant) -> bool {
    last.is_some_and(|(prev, sent)| {
        now.duration_since(*sent) < RESEND_UNCHANGED && prev.dimensions() == shot.dimensions() && prev.as_raw() == shot.as_raw()
    })
}

/// Stop sending this screen. Does nothing if no Beam is running.
pub fn stop() {
    if let Some(flag) = RUNNING.lock().unwrap_or_else(|e| e.into_inner()).take() {
        flag.store(true, Ordering::SeqCst);
    }
}

/// A picture of the primary monitor (where the lab's tools are open).
fn capture() -> Result<RgbaImage, String> {
    let monitors = xcap::Monitor::all().map_err(|e| format!("no monitors: {e}"))?;
    let primary = monitors.iter().find(|m| m.is_primary().unwrap_or(false)).or(monitors.first());
    let monitor = primary.ok_or("no monitors found")?;
    monitor.capture_image().map_err(|e| format!("screen capture failed: {e}"))
}

/// Scale to at most MAX_WIDTH and encode as a JPEG under MAX_FRAME_BYTES.
/// The work is done through DynamicImage's own methods: they are compiled
/// inside `image`, which is optimized even in debug builds (see Cargo.toml).
fn encode(shot: &RgbaImage) -> Result<Vec<u8>, String> {
    // JPEG has no transparency; drop it once, before trying sizes.
    let rgb = DynamicImage::ImageRgb8(DynamicImage::ImageRgba8(shot.clone()).into_rgb8());
    for width in WIDTHS {
        let scaled;
        let frame = if rgb.width() > width {
            let height = (rgb.height() as u64 * width as u64 / rgb.width() as u64).max(1) as u32;
            scaled = rgb.resize_exact(width, height, FilterType::Triangle);
            &scaled
        } else if width == MAX_WIDTH {
            &rgb
        } else {
            continue; // already smaller than this step: smaller steps cannot help it
        };
        for quality in QUALITIES {
            let mut jpeg = Vec::new();
            frame
                .write_with_encoder(JpegEncoder::new_with_quality(&mut jpeg, quality))
                .map_err(|e| format!("could not encode the screen: {e}"))?;
            if jpeg.len() <= MAX_FRAME_BYTES {
                return Ok(jpeg);
            }
        }
    }
    Err("the screen does not fit in one frame".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decoded_width(jpeg: &[u8]) -> u32 {
        image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg).unwrap().width()
    }

    /// Something like a code editor: dark background, rows of light "text".
    fn screen_like(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            let text = y % 18 < 12 && x % 9 < 6 && (x / 9 + y / 18) % 7 != 0;
            if text { image::Rgba([220, 220, 200, 255]) } else { image::Rgba([30, 30, 40, 255]) }
        })
    }

    #[test]
    fn a_wide_screen_is_scaled_to_1920_and_fits_in_a_frame() {
        let jpeg = encode(&screen_like(2560, 1440)).unwrap();
        assert!(jpeg.len() <= MAX_FRAME_BYTES, "{} bytes", jpeg.len());
        assert_eq!(decoded_width(&jpeg), 1920);
    }

    #[test]
    fn a_normal_screen_keeps_its_size() {
        let jpeg = encode(&screen_like(1366, 768)).unwrap();
        assert_eq!(decoded_width(&jpeg), 1366);
    }

    #[test]
    fn an_unchanged_screen_is_skipped_but_sent_again_after_a_second() {
        let t0 = Instant::now();
        let shot = screen_like(800, 600);
        assert!(!is_repeat(None, &shot, t0), "the first picture is always sent");
        let last = (shot.clone(), t0);
        assert!(is_repeat(Some(&last), &shot, t0 + Duration::from_millis(300)));
        assert!(!is_repeat(Some(&last), &shot, t0 + RESEND_UNCHANGED));
        let mut changed = shot.clone();
        changed.put_pixel(400, 300, image::Rgba([255, 0, 0, 255]));
        assert!(!is_repeat(Some(&last), &changed, t0 + Duration::from_millis(300)));
        assert!(!is_repeat(Some(&last), &screen_like(1024, 768), t0), "another size is another picture");
    }

    #[test]
    fn a_very_busy_screen_still_fits_by_getting_smaller() {
        // Noise is the hardest picture to compress; real screens are far easier.
        let mut seed = 1u32;
        let noise = RgbaImage::from_fn(1920, 1080, |_, _| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [r, g, b, _] = seed.to_le_bytes();
            image::Rgba([r, g, b, 255])
        });
        let jpeg = encode(&noise).unwrap();
        assert!(jpeg.len() <= MAX_FRAME_BYTES, "{} bytes", jpeg.len());
        assert!(decoded_width(&jpeg) < 1920);
    }
}
