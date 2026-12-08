use crate::{quartz, Frame, Pixfmt};
use std::io;
use std::{
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};

pub struct Capturer {
    inner: quartz::Capturer,
    frame: Arc<(Mutex<Option<quartz::Frame>>, Condvar)>,
}

impl Capturer {
    pub fn new(display: Display) -> io::Result<Capturer> {
        let frame = Arc::new((Mutex::new(None), Condvar::new()));

        let f = frame.clone();
        let inner = quartz::Capturer::new(
            display.0,
            display.width(),
            display.height(),
            quartz::PixelFormat::Argb8888,
            Default::default(),
            move |inner| {
                if let Ok(mut latest) = f.0.lock() {
                    let previous = latest.replace(inner);
                    drop(latest);
                    f.1.notify_one();
                    drop(previous);
                }
            },
        )
        .map_err(|_| io::Error::from(io::ErrorKind::Other))?;

        Ok(Capturer { inner, frame })
    }

    pub fn width(&self) -> usize {
        self.inner.width()
    }

    pub fn height(&self) -> usize {
        self.inner.height()
    }
}

impl crate::TraitCapturer for Capturer {
    fn frame<'a>(&'a mut self, timeout: Duration) -> io::Result<Frame<'a>> {
        let frame = take_latest_frame(&self.frame, timeout)?;
        Ok(Frame::PixelBuffer(PixelBuffer {
            source: PixelSource::Screen(frame),
            width: self.width(),
            height: self.height(),
        }))
    }
}

fn take_latest_frame<T>(frame: &(Mutex<Option<T>>, Condvar), timeout: Duration) -> io::Result<T> {
    let (latest, ready) = frame;
    let latest = latest.lock().map_err(|_| io::ErrorKind::Other)?;
    let (mut latest, _) = ready
        .wait_timeout_while(latest, timeout, |slot| slot.is_none())
        .map_err(|_| io::ErrorKind::Other)?;
    latest.take().ok_or_else(|| io::ErrorKind::WouldBlock.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_a_new_frame_then_returns_would_block_on_idle() {
        let slot = (Mutex::new(None), Condvar::new());
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(20));
                *slot.0.lock().unwrap() = Some(42);
                slot.1.notify_one();
            });
            assert_eq!(take_latest_frame(&slot, Duration::from_secs(1)).unwrap(), 42);
        });
        let idle = take_latest_frame(&slot, Duration::from_millis(1)).unwrap_err();
        assert_eq!(idle.kind(), io::ErrorKind::WouldBlock);
    }
}

enum PixelSource<'a> {
    Screen(quartz::Frame),
    Bytes {
        data: &'a [u8],
        pixfmt: Pixfmt,
        stride: usize,
    },
}

pub struct PixelBuffer<'a> {
    source: PixelSource<'a>,
    width: usize,
    height: usize,
}

impl<'a> PixelBuffer<'a> {
    /// Wraps tightly packed data (e.g. RGBA from a camera).
    pub fn new(data: &'a [u8], pixfmt: Pixfmt, width: usize, height: usize) -> Self {
        let stride = width * pixfmt.bytes_per_pixel();
        PixelBuffer {
            source: PixelSource::Bytes {
                data,
                pixfmt,
                stride,
            },
            width,
            height,
        }
    }
}

impl<'a> crate::TraitPixelBuffer for PixelBuffer<'a> {
    fn data(&self) -> &[u8] {
        match &self.source {
            PixelSource::Screen(frame) => &**frame,
            PixelSource::Bytes { data, .. } => data,
        }
    }

    fn width(&self) -> usize {
        self.width
    }

    fn height(&self) -> usize {
        self.height
    }

    fn stride(&self) -> Vec<usize> {
        match &self.source {
            PixelSource::Screen(frame) => vec![frame.stride()],
            PixelSource::Bytes { stride, .. } => vec![*stride],
        }
    }

    fn pixfmt(&self) -> Pixfmt {
        match &self.source {
            PixelSource::Screen(_) => Pixfmt::BGRA,
            PixelSource::Bytes { pixfmt, .. } => *pixfmt,
        }
    }
}

pub struct Display(quartz::Display);

impl Display {
    pub fn primary() -> io::Result<Display> {
        Ok(Display(quartz::Display::primary()))
    }

    pub fn all() -> io::Result<Vec<Display>> {
        Ok(quartz::Display::online()
            .map_err(|_| io::Error::from(io::ErrorKind::Other))?
            .into_iter()
            .map(Display)
            .collect())
    }

    pub fn width(&self) -> usize {
        self.0.width()
    }

    pub fn height(&self) -> usize {
        self.0.height()
    }

    pub fn scale(&self) -> f64 {
        self.0.scale()
    }

    pub fn name(&self) -> String {
        self.0.id().to_string()
    }

    pub fn is_online(&self) -> bool {
        self.0.is_online()
    }

    pub fn origin(&self) -> (i32, i32) {
        let o = self.0.bounds().origin;
        (o.x as _, o.y as _)
    }

    pub fn is_primary(&self) -> bool {
        self.0.is_primary()
    }
}
