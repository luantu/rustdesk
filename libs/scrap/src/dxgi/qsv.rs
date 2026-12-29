use super::{
    Capturer, ComPtr, IDXGIOutputDuplication, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_OUTDUPL_DESC,
    HRESULT,
};
use std::{cell::Cell, ffi::c_void, ptr, rc::Rc};

extern "C" {
    fn ff_qsv_desktop_callback(
        notify: Option<unsafe extern "C" fn(*const c_void)>,
        opaque: *const c_void,
    );
}

struct Release {
    duplication: ComPtr<IDXGIOutputDuplication>,
    result: Cell<Option<HRESULT>>,
}

#[derive(Clone)]
pub struct DesktopFrame(Rc<Release>);

impl Capturer {
    pub(crate) fn qsv_frame(&mut self) -> Option<DesktopFrame> {
        if self.duplication.is_null() || self.is_gdi() {
            return None;
        }
        let duplication = self.duplication.0;
        // HDR recovery can replace the duplication object mid-stream.
        let mut desc: DXGI_OUTDUPL_DESC = unsafe { std::mem::zeroed() };
        unsafe { (*duplication).GetDesc(&mut desc) };
        if desc.ModeDesc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
            return None;
        }
        Some(
            self.qsv_frame
                .get_or_insert_with(|| {
                    unsafe { (*duplication).AddRef() };
                    DesktopFrame(Rc::new(Release {
                        duplication: ComPtr(duplication),
                        result: Cell::new(None),
                    }))
                })
                .clone(),
        )
    }
}

impl DesktopFrame {
    pub(super) fn take_result(&self) -> Option<HRESULT> {
        self.0.result.take()
    }

    pub fn release_on_submit(&self) -> impl Drop {
        // The codec invokes this once on the submitting thread, after it has
        // consumed the desktop texture. The guard also covers early errors.
        unsafe extern "C" fn submitted(opaque: *const c_void) {
            let frame = unsafe { &*opaque.cast::<Release>() };
            let hr = unsafe { (*frame.duplication.0).ReleaseFrame() };
            frame.result.set(Some(hr));
        }

        struct Pending(Rc<Release>);
        impl Drop for Pending {
            fn drop(&mut self) {
                unsafe { ff_qsv_desktop_callback(None, ptr::null()) };
            }
        }

        let pending = Pending(Rc::clone(&self.0));
        unsafe { ff_qsv_desktop_callback(Some(submitted), Rc::as_ptr(&pending.0).cast()) };
        pending
    }
}
