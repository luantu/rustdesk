#![allow(non_camel_case_types)]
#![allow(non_snake_case)]
#![allow(non_upper_case_globals)]
#![allow(improper_ctypes)]
#![allow(dead_code)]

include!(concat!(env!("OUT_DIR"), "/yuv_ffi.rs"));

#[cfg(not(target_os = "ios"))]
use crate::PixelBuffer;
use crate::{generate_call_macro, EncodeYuvFormat, TraitPixelBuffer};
use hbb_common::{bail, log, ResultType};

generate_call_macro!(call_yuv, false);

#[cfg(not(target_os = "ios"))]
pub fn convert_to_yuv(
    captured: &PixelBuffer,
    dst_fmt: EncodeYuvFormat,
    dst: &mut Vec<u8>,
    mid_data: &mut Vec<u8>,
) -> ResultType<()> {
    let src = captured.data();
    let src_stride = captured.stride();
    let src_pixfmt = captured.pixfmt();
    let src_width = captured.width();
    let src_height = captured.height();
    if src_width > dst_fmt.w || src_height > dst_fmt.h {
        bail!(
            "src rect > dst rect: ({src_width}, {src_height}) > ({},{})",
            dst_fmt.w,
            dst_fmt.h
        );
    }
    if src_pixfmt == crate::Pixfmt::BGRA
        || src_pixfmt == crate::Pixfmt::RGBA
        || src_pixfmt == crate::Pixfmt::RGB565LE
    {
        // stride is calculated, not real, so we need to check it
        if src_stride[0] < src_width * src_pixfmt.bytes_per_pixel() {
            bail!(
                "src_stride too small: {} < {}",
                src_stride[0],
                src_width * src_pixfmt.bytes_per_pixel()
            );
        }
        if src.len() < src_stride[0] * src_height {
            bail!(
                "wrong src len, {} < {} * {}",
                src.len(),
                src_stride[0],
                src_height
            );
        }
    }
    let align = |x: usize| (x + 63) / 64 * 64;
    let unsupported = format!(
        "unsupported pixfmt conversion: {src_pixfmt:?} -> {:?}",
        dst_fmt.pixfmt
    );

    match (src_pixfmt, dst_fmt.pixfmt) {
        (crate::Pixfmt::BGRA, crate::Pixfmt::I420)
        | (crate::Pixfmt::RGBA, crate::Pixfmt::I420)
        | (crate::Pixfmt::RGB565LE, crate::Pixfmt::I420) => {
            let dst_stride_y = dst_fmt.stride[0];
            let dst_stride_uv = dst_fmt.stride[1];
            dst.resize(dst_fmt.h * dst_stride_y * 2, 0); // waste some memory to ensure memory safety
            let dst_y = dst.as_mut_ptr();
            let dst_u = dst[dst_fmt.u..].as_mut_ptr();
            let dst_v = dst[dst_fmt.v..].as_mut_ptr();
            let f = match src_pixfmt {
                crate::Pixfmt::BGRA => ARGBToI420,
                crate::Pixfmt::RGBA => ABGRToI420,
                crate::Pixfmt::RGB565LE => RGB565ToI420,
                _ => bail!(unsupported),
            };
            call_yuv!(f(
                src.as_ptr(),
                src_stride[0] as _,
                dst_y,
                dst_stride_y as _,
                dst_u,
                dst_stride_uv as _,
                dst_v,
                dst_stride_uv as _,
                src_width as _,
                src_height as _,
            ));
        }
        (crate::Pixfmt::BGRA, crate::Pixfmt::NV12)
        | (crate::Pixfmt::RGBA, crate::Pixfmt::NV12)
        | (crate::Pixfmt::RGB565LE, crate::Pixfmt::NV12) => {
            let dst_stride_y = dst_fmt.stride[0];
            let dst_stride_uv = dst_fmt.stride[1];
            dst.resize(
                align(dst_fmt.h) * (align(dst_stride_y) + align(dst_stride_uv / 2)),
                0,
            );
            #[cfg(target_os = "macos")]
            if src_pixfmt == crate::Pixfmt::BGRA
                && src_width >= 2560
                && src_height >= 1440
                && src_width % 2 == 0
                && src_height % 2 == 0
            {
                if let Some(status) = macos_nv12::convert(
                    src, src_stride[0], dst, &dst_fmt, src_width, src_height,
                ) {
                    if status != 0 {
                        bail!("ARGBToNV12 failed: {status}");
                    }
                    return Ok(());
                }
            }
            let dst_y = dst.as_mut_ptr();
            let dst_uv = dst[dst_fmt.u..].as_mut_ptr();
            let (input, input_stride) = match src_pixfmt {
                crate::Pixfmt::BGRA => (src.as_ptr(), src_stride[0]),
                crate::Pixfmt::RGBA => (src.as_ptr(), src_stride[0]),
                crate::Pixfmt::RGB565LE => {
                    let mid_stride = src_width * 4;
                    mid_data.resize(mid_stride * src_height, 0);
                    call_yuv!(RGB565ToARGB(
                        src.as_ptr(),
                        src_stride[0] as _,
                        mid_data.as_mut_ptr(),
                        mid_stride as _,
                        src_width as _,
                        src_height as _,
                    ));
                    (mid_data.as_ptr(), mid_stride)
                }
                _ => bail!(unsupported),
            };
            let f = match src_pixfmt {
                crate::Pixfmt::BGRA => ARGBToNV12,
                crate::Pixfmt::RGBA => ABGRToNV12,
                crate::Pixfmt::RGB565LE => ARGBToNV12,
                _ => bail!(unsupported),
            };
            call_yuv!(f(
                input,
                input_stride as _,
                dst_y,
                dst_stride_y as _,
                dst_uv,
                dst_stride_uv as _,
                src_width as _,
                src_height as _,
            ));
        }
        (crate::Pixfmt::BGRA, crate::Pixfmt::I444)
        | (crate::Pixfmt::RGBA, crate::Pixfmt::I444)
        | (crate::Pixfmt::RGB565LE, crate::Pixfmt::I444) => {
            let dst_stride_y = dst_fmt.stride[0];
            let dst_stride_u = dst_fmt.stride[1];
            let dst_stride_v = dst_fmt.stride[2];
            dst.resize(
                align(dst_fmt.h)
                    * (align(dst_stride_y) + align(dst_stride_u) + align(dst_stride_v)),
                0,
            );
            let dst_y = dst.as_mut_ptr();
            let dst_u = dst[dst_fmt.u..].as_mut_ptr();
            let dst_v = dst[dst_fmt.v..].as_mut_ptr();
            let (input, input_stride) = match src_pixfmt {
                crate::Pixfmt::BGRA => (src.as_ptr(), src_stride[0]),
                crate::Pixfmt::RGBA => {
                    mid_data.resize(src.len(), 0);
                    call_yuv!(ABGRToARGB(
                        src.as_ptr(),
                        src_stride[0] as _,
                        mid_data.as_mut_ptr(),
                        src_stride[0] as _,
                        src_width as _,
                        src_height as _,
                    ));
                    (mid_data.as_ptr(), src_stride[0])
                }
                crate::Pixfmt::RGB565LE => {
                    let mid_stride = src_width * 4;
                    mid_data.resize(mid_stride * src_height, 0);
                    call_yuv!(RGB565ToARGB(
                        src.as_ptr(),
                        src_stride[0] as _,
                        mid_data.as_mut_ptr(),
                        mid_stride as _,
                        src_width as _,
                        src_height as _,
                    ));
                    (mid_data.as_ptr(), mid_stride)
                }
                _ => bail!(unsupported),
            };

            call_yuv!(ARGBToI444(
                input,
                input_stride as _,
                dst_y,
                dst_stride_y as _,
                dst_u,
                dst_stride_u as _,
                dst_v,
                dst_stride_v as _,
                src_width as _,
                src_height as _,
            ));
        }
        _ => {
            bail!(unsupported);
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
mod macos_nv12 {
    use super::{ARGBToNV12, EncodeYuvFormat};
    use std::{convert::TryFrom, ffi::c_void, ptr};

    extern "C" {
        fn dispatch_apply_f(
            count: usize,
            queue: *const c_void,
            context: *mut c_void,
            work: unsafe extern "C" fn(*mut c_void, usize),
        );
    }

    struct Rows<'a> {
        src: &'a [u8],
        y: &'a mut [u8],
        uv: &'a mut [u8],
        width: i32,
        height: i32,
        src_stride: i32,
        y_stride: i32,
        uv_stride: i32,
        status: i32,
    }

    unsafe extern "C" fn convert_rows(context: *mut c_void, index: usize) {
        let rows = &mut *context.cast::<Rows<'_>>().add(index);
        rows.status = ARGBToNV12(
            rows.src.as_ptr(),
            rows.src_stride,
            rows.y.as_mut_ptr(),
            rows.y_stride,
            rows.uv.as_mut_ptr(),
            rows.uv_stride,
            rows.width,
            rows.height,
        );
    }

    pub(super) fn convert(
        src: &[u8],
        src_stride: usize,
        dst: &mut [u8],
        dst_fmt: &EncodeYuvFormat,
        width: usize,
        height: usize,
    ) -> Option<i32> {
        let y_stride = dst_fmt.stride[0];
        let uv_stride = dst_fmt.stride[1];
        let top = (height / 2) & !1;
        if top == 0
            || width % 2 != 0
            || height % 2 != 0
            || src_stride < width.checked_mul(4)?
            || y_stride < width
            || uv_stride < width
        {
            return None;
        }
        let src = src.get(..src_stride.checked_mul(height)?)?;
        let (y, uv) = dst.split_at_mut_checked(dst_fmt.u)?;
        let y = y.get_mut(..y_stride.checked_mul(height)?)?;
        let uv = uv.get_mut(..uv_stride.checked_mul(height / 2)?)?;
        let (src_top, src_bottom) = src.split_at(src_stride * top);
        let (y_top, y_bottom) = y.split_at_mut(y_stride * top);
        let (uv_top, uv_bottom) = uv.split_at_mut(uv_stride * (top / 2));
        let width = i32::try_from(width).ok()?;
        let src_stride = i32::try_from(src_stride).ok()?;
        let y_stride = i32::try_from(y_stride).ok()?;
        let uv_stride = i32::try_from(uv_stride).ok()?;
        let mut rows = [
            Rows {
                src: src_top,
                y: y_top,
                uv: uv_top,
                width,
                height: i32::try_from(top).ok()?,
                src_stride,
                y_stride,
                uv_stride,
                status: 0,
            },
            Rows {
                src: src_bottom,
                y: y_bottom,
                uv: uv_bottom,
                width,
                height: i32::try_from(height - top).ok()?,
                src_stride,
                y_stride,
                uv_stride,
                status: 0,
            },
        ];
        // libdispatch joins both jobs before these disjoint plane slices go out of scope.
        unsafe { dispatch_apply_f(rows.len(), ptr::null(), rows.as_mut_ptr().cast(), convert_rows) };
        Some(rows[0].status | rows[1].status)
    }

    #[cfg(test)]
    #[test]
    fn macos_parallel_nv12_matches_serial_conversion() {
        let (width, height, src_stride, stride) = (96, 66, 400, 128);
        let format = EncodeYuvFormat {
            pixfmt: crate::Pixfmt::NV12,
            w: width,
            h: height,
            stride: vec![stride, stride],
            u: height * stride,
            v: 0,
        };
        let src: Vec<_> = (0..src_stride * height)
            .map(|i| (i.wrapping_mul(31).wrapping_add(i / 19)) as u8)
            .collect();
        let mut serial = vec![0; format.u + height / 2 * stride];
        let mut parallel = serial.clone();
        let (y, uv) = serial.split_at_mut(format.u);
        let status = unsafe {
            ARGBToNV12(
                src.as_ptr(), src_stride as _, y.as_mut_ptr(), stride as _,
                uv.as_mut_ptr(), stride as _, width as _, height as _,
            )
        };
        assert_eq!(status, 0);
        assert_eq!(
            convert(&src, src_stride, &mut parallel, &format, width, height),
            Some(0)
        );
        assert_eq!(parallel, serial);
    }
}

#[cfg(not(target_os = "ios"))]
pub fn convert(captured: &PixelBuffer, pixfmt: crate::Pixfmt, dst: &mut Vec<u8>) -> ResultType<()> {
    if captured.pixfmt() == pixfmt {
        dst.extend_from_slice(captured.data());
        return Ok(());
    }

    let src = captured.data();
    let src_stride = captured.stride();
    let src_pixfmt = captured.pixfmt();
    let src_width = captured.width();
    let src_height = captured.height();

    let unsupported = format!(
        "unsupported pixfmt conversion: {src_pixfmt:?} -> {:?}",
        pixfmt
    );

    match (src_pixfmt, pixfmt) {
        (crate::Pixfmt::BGRA, crate::Pixfmt::RGBA) | (crate::Pixfmt::RGBA, crate::Pixfmt::BGRA) => {
            dst.resize(src.len(), 0);
            call_yuv!(ABGRToARGB(
                src.as_ptr(),
                src_stride[0] as _,
                dst.as_mut_ptr(),
                src_stride[0] as _,
                src_width as _,
                src_height as _,
            ));
        }
        _ => {
            bail!(unsupported);
        }
    }
    Ok(())
}
