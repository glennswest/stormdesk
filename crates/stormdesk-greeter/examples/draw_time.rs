//! How long drawing takes with the C library this is linked with (#103): the boot screen's window by
//! Slint, the desktop's background, and a copy of the picture, each for a whole 4K screen.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::PlatformError;
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::platform::{Platform, WindowAdapter};
use stormdesk_greeter::boot::BootView;
use stormdesk_theme::{Background, Variant};

const SIZE: (u32, u32) = (3840, 2160);
const TIMES: usize = 41;

thread_local!(static WINDOW: RefCell<Option<Rc<MinimalSoftwareWindow>>> = const { RefCell::new(None) });

struct Memory(Instant);

impl Platform for Memory {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        WINDOW.with(|w| w.replace(Some(window.clone())));
        Ok(window)
    }

    fn duration_since_start(&self) -> Duration {
        self.0.elapsed()
    }
}

/// The first time, the one in the middle and the longest of the others, in milliseconds.
fn time(what: &str, mut draw: impl FnMut()) {
    let mut times: Vec<f64> = (0..TIMES)
        .map(|_| {
            let start = Instant::now();
            draw();
            start.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    let first = times.remove(0);
    times.sort_by(f64::total_cmp);
    println!(
        "{what}: first {first:.2} ms, middle {:.2} ms, longest {:.2} ms",
        times[times.len() / 2],
        times[times.len() - 1]
    );
}

fn main() {
    slint::platform::set_platform(Box::new(Memory(Instant::now()))).unwrap();
    let view = BootView::new().unwrap();
    view.show().unwrap();
    let window = WINDOW.with(|w| w.borrow_mut().take()).unwrap();
    window.set_size(slint::PhysicalSize::new(SIZE.0, SIZE.1));
    let mut pixels = vec![PremultipliedRgbaColor::default(); (SIZE.0 * SIZE.1) as usize];
    time("window", || {
        window.request_redraw();
        assert!(window.draw_if_needed(|r| {
            r.render(&mut pixels, SIZE.0 as usize);
        }));
    });
    time("background", || {
        let background = Background::new(Variant::Dark, SIZE);
        let sum = (0..SIZE.1)
            .flat_map(|y| (0..SIZE.0).map(move |x| (x, y)))
            .fold(0u64, |sum, (x, y)| {
                sum + u64::from(background.pixel(x, y).1)
            });
        std::hint::black_box(sum);
    });
    time("copy", || {
        std::hint::black_box(pixels.clone());
    });
}
