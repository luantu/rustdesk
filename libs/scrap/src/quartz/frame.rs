use std::{ops, ptr, ptr::NonNull, slice};

use super::ffi::*;

pub struct Frame {
    surface: IOSurfaceRef,
    data: NonNull<u8>,
    len: usize,
    stride: usize,
}

impl Frame {
    pub unsafe fn new(
        surface: IOSurfaceRef,
        minimum_stride: usize,
        height: usize,
    ) -> Option<Frame> {
        if surface.is_null() {
            return None;
        }
        CFRetain(surface);
        IOSurfaceIncrementUseCount(surface);

        if IOSurfaceLock(surface, SURFACE_LOCK_READ_ONLY, ptr::null_mut()) != 0 {
            IOSurfaceDecrementUseCount(surface);
            CFRelease(surface);
            return None;
        }
        let mut frame = Frame {
            surface,
            data: NonNull::dangling(),
            len: 0,
            stride: IOSurfaceGetBytesPerRowOfPlane(surface, 0),
        };
        frame.data = NonNull::new(IOSurfaceGetBaseAddressOfPlane(surface, 0).cast())?;
        frame.len = frame.stride.checked_mul(height)?;
        let base = NonNull::new(IOSurfaceGetBaseAddress(surface))?;
        let offset = (frame.data.as_ptr() as usize).checked_sub(base.as_ptr() as usize)?;
        if frame.stride < minimum_stride
            || frame.len == 0
            || frame.len > isize::MAX as usize
            || offset.checked_add(frame.len)? > IOSurfaceGetAllocSize(surface)
        {
            return None;
        }
        Some(frame)
    }

    pub fn stride(&self) -> usize {
        self.stride
    }
}

impl ops::Deref for Frame {
    type Target = [u8];
    fn deref<'a>(&'a self) -> &'a [u8] {
        // The surface is retained and read-locked for this frame's lifetime.
        unsafe { slice::from_raw_parts(self.data.as_ptr(), self.len) }
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        unsafe {
            IOSurfaceUnlock(self.surface, SURFACE_LOCK_READ_ONLY, ptr::null_mut());

            IOSurfaceDecrementUseCount(self.surface);
            CFRelease(self.surface);
        }
    }
}
