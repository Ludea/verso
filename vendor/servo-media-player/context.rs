// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

//! `PlayerGLContext` is a trait to be used to pass the GL context for
//! rendering purposes.
//!
//! The current consumer of this trait is the GL rendering mechanism
//! for the GStreamer backend.
//!
//! The client application should implement this trait and pass the
//! trait object to its `player` instance.

use malloc_size_of_derive::MallocSizeOf;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize, MallocSizeOf)]
pub enum GlContext {
    /// The EGL platform used primarily with the X11, Wayland and
    /// Android window systems as well as on embedded Linux.
    Egl(usize),
    /// The GLX platform used primarily with the X11 window system.
    Glx(usize),
    /// The CGL platform used by macOS.
    Cgl(usize),
    /// The WGL platform used by Windows.
    Wgl(usize),
    Unknown,
}

#[derive(Clone, Debug, Deserialize, Serialize, MallocSizeOf)]
pub enum NativeDisplay {
    /// The EGLDisplay memory address
    Egl(usize),
    /// XDisplay memory address
    X11(usize),
    /// wl_display memory address
    Wayland(usize),
    Headless,
    Unknown,
}

#[derive(Clone, Debug, Deserialize, Serialize, MallocSizeOf)]
pub enum GlApi {
    OpenGL,
    OpenGL3,
    Gles1,
    Gles2,
    None,
}

pub trait PlayerGLContext {
    /// Returns the GL context living pointer wrapped by `GlContext`
    fn get_gl_context(&self) -> GlContext;
    /// Returns the living pointer to the native display structure
    /// wrapped by `NativeDisplay`.
    fn get_native_display(&self) -> NativeDisplay;
    /// Returns the GL API of the context
    fn get_gl_api(&self) -> GlApi;
}


/// Native Direct3D 11 and WGL interop handles owned by Surfman's Windows device.
///
/// The D3D11 pointer is an owned COM reference returned by Surfman's
/// `NativeDevice::native_device`. The interop handle remains owned by Surfman
/// and is valid while that device is alive.
#[cfg(target_os = "windows")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WglD3D11Device {
    pub d3d11_device: usize,
    pub gl_dx_interop_device: usize,
}

#[cfg(target_os = "windows")]
static WGL_D3D11_DEVICE: std::sync::OnceLock<WglD3D11Device> = std::sync::OnceLock::new();

/// Registers Surfman's native D3D11/WGL device pair for the media renderer.
///
/// This is a process-wide singleton because Servo's media GL player thread is
/// initialized once and shares the application's rendering device.
#[cfg(target_os = "windows")]
pub fn register_wgl_d3d11_device(
    device: WglD3D11Device,
) -> Result<(), WglD3D11Device> {
    if device.d3d11_device == 0 || device.gl_dx_interop_device == 0 {
        return Err(device);
    }

    match WGL_D3D11_DEVICE.set(device) {
        Ok(()) => Ok(()),
        Err(device) if WGL_D3D11_DEVICE.get() == Some(&device) => Ok(()),
        Err(device) => Err(device),
    }
}

/// Returns the registered Surfman D3D11/WGL device pair, if available.
#[cfg(target_os = "windows")]
pub fn wgl_d3d11_device() -> Option<WglD3D11Device> {
    WGL_D3D11_DEVICE.get().copied()
}
