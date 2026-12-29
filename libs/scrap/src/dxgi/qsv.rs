use super::{Capturer, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY, DXGI_OUTDUPL_DESC};
use std::{ffi::c_void, io, time::Duration};

pub struct DesktopFrame<'a>(&'a mut Capturer);

impl Capturer {
    pub(crate) fn qsv_frame(&mut self) -> Option<DesktopFrame<'_>> {
        if self.duplication.is_null() || self.is_gdi() || !self.output_texture {
            return None;
        }
        let mut desc: DXGI_OUTDUPL_DESC = unsafe { std::mem::zeroed() };
        unsafe { (*self.duplication.0).GetDesc(&mut desc) };
        (desc.ModeDesc.Format == DXGI_FORMAT_B8G8R8A8_UNORM
            && self.display.rotation() == DXGI_MODE_ROTATION_IDENTITY)
            .then_some(DesktopFrame(self))
    }
}

impl DesktopFrame<'_> {
    // Once conversion has been queued on the capture device, the encoder reads
    // its own NV12 surface. Release the desktop even if conversion failed.
    pub fn prepare(
        self,
        timeout: Duration,
        convert: impl FnOnce(*mut c_void) -> io::Result<()>,
    ) -> io::Result<()> {
        let result = match self.0.get_texture(timeout.as_millis() as _) {
            Ok((texture, 0)) if !texture.is_null() => convert(texture),
            Ok(_) => Err(io::ErrorKind::InvalidData.into()),
            Err(e) if e.kind() == io::ErrorKind::TimedOut => Err(io::ErrorKind::WouldBlock.into()),
            Err(e) => Err(e),
        };
        self.0.release_frame()?;
        result
    }
}
