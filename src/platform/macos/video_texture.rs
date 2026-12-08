use objc::{
    msg_send,
    runtime::{Class, BOOL, YES},
    sel, sel_impl,
};
use scrap::ImageRgb;

const TEXTURE_TOKEN_BIT: usize = 1 << 62;

fn texture_class() -> Option<&'static Class> {
    Class::get("RustDeskRemoteVideoTexture")
}

pub(crate) fn available() -> bool {
    texture_class().is_some()
}

pub(crate) fn is_token(texture: usize) -> bool {
    texture & TEXTURE_TOKEN_BIT != 0
}

#[no_mangle]
pub extern "C" fn rustdesk_macos_native_texture_api() -> u32 {
    1
}

pub(crate) fn submit_bgra(token: usize, frame: &ImageRgb) -> bool {
    let Some(class) = texture_class() else {
        return false;
    };
    let alignment = frame.align();
    if !alignment.is_power_of_two() {
        return false;
    }
    let Some(stride) = frame
        .w
        .checked_mul(4)
        .and_then(|bytes| bytes.checked_add(alignment - 1))
        .map(|bytes| bytes & !(alignment - 1))
    else {
        return false;
    };
    let submitted: BOOL = unsafe {
        msg_send![
            class,
            submitBgraFor: token as isize
            buffer: frame.raw.as_ptr()
            length: frame.raw.len() as isize
            stride: stride as isize
            width: frame.w as isize
            height: frame.h as isize
        ]
    };
    submitted == YES
}

#[cfg(feature = "hwcodec")]
pub(crate) fn submit_nv12(token: usize, frame: &scrap::hwcodec::MacNv12Frame<'_>) -> bool {
    let Some(class) = texture_class() else {
        return false;
    };
    if !frame
        .y_stride
        .checked_mul(frame.height)
        .is_some_and(|bytes| bytes <= frame.y.len())
        || !frame
            .uv_stride
            .checked_mul(frame.height / 2)
            .is_some_and(|bytes| bytes <= frame.uv.len())
    {
        return false;
    }
    let submitted: BOOL = unsafe {
        msg_send![
            class,
            submitNv12For: token as isize
            y: frame.y.as_ptr()
            uv: frame.uv.as_ptr()
            yStride: frame.y_stride as isize
            uvStride: frame.uv_stride as isize
            width: frame.width as isize
            height: frame.height as isize
        ]
    };
    submitted == YES
}
