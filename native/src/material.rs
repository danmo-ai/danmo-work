//! System materials behind the window: macOS vibrancy and Windows 11 Mica.
//!
//! Ported from the danmo-ui native demo.

/// Whether this platform can show a system material, so the window has to be
/// created transparent.
pub const SUPPORTED: bool = cfg!(any(target_os = "macos", target_os = "windows"));

/// Ask wgpu for a surface that keeps alpha. On Windows only the DX12
/// DirectComposition swapchain does.
pub fn configure(options: &mut eframe::NativeOptions) {
    #[cfg(target_os = "windows")]
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        let descriptor = &mut setup.instance_descriptor;
        descriptor.backends = eframe::wgpu::Backends::DX12;
        descriptor.backend_options.dx12.presentation_system =
            eframe::wgpu::Dx12SwapchainKind::DxgiFromVisual;
    }
    #[cfg(not(target_os = "windows"))]
    let _ = options;
}

/// Whether the user turned transparency down in the system settings.
pub fn reduce_transparency() -> bool {
    platform::reduce_transparency()
}

/// A system material installed behind the egui surface.
pub struct NativeMaterial {
    inner: platform::Material,
}

impl NativeMaterial {
    pub fn attach(cc: &eframe::CreationContext<'_>, dark: bool) -> Option<Self> {
        platform::Material::attach(cc, dark).map(|inner| Self { inner })
    }

    pub fn name(&self) -> &'static str {
        platform::NAME
    }

    pub fn set_dark(&mut self, dark: bool) {
        self.inner.set_dark(dark);
    }

    /// Whether the user turned transparency down in the system settings.
    pub fn reduce_transparency(&self) -> bool {
        platform::reduce_transparency()
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use objc2::rc::Retained;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{
        NSAutoresizingMaskOptions, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
        NSVisualEffectState, NSVisualEffectView, NSWindowOrderingMode, NSWorkspace,
    };
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    pub const NAME: &str = "macOS 侧栏材质";

    pub struct Material {
        view: Retained<NSVisualEffectView>,
    }

    impl Material {
        pub fn attach(cc: &eframe::CreationContext<'_>, _dark: bool) -> Option<Self> {
            let mtm = MainThreadMarker::new()?;
            let RawWindowHandle::AppKit(handle) = cc.window_handle().ok()?.as_raw() else {
                return None;
            };
            // SAFETY: the handle comes from the live window eframe just created,
            // and we are on the main thread.
            let content: &NSView = unsafe { handle.ns_view.cast().as_ref() };
            // SAFETY: as above; the content view's parent is the window frame.
            let parent = unsafe { content.superview() }?;

            let view = NSVisualEffectView::initWithFrame(mtm.alloc(), content.frame());
            view.setMaterial(NSVisualEffectMaterial::Sidebar);
            view.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
            view.setState(NSVisualEffectState::FollowsWindowActiveState);
            view.setAutoresizingMask(
                NSAutoresizingMaskOptions::ViewWidthSizable
                    | NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            // A sibling below the content view: a subview would cover the
            // Metal layer egui draws into.
            parent.addSubview_positioned_relativeTo(
                &view,
                NSWindowOrderingMode::Below,
                Some(content),
            );
            Some(Self { view })
        }

        pub fn set_dark(&mut self, _dark: bool) {
            // The view follows the window appearance set by `SetTheme`.
        }
    }

    impl Drop for Material {
        fn drop(&mut self) {
            self.view.removeFromSuperview();
        }
    }

    pub fn reduce_transparency() -> bool {
        NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceTransparency()
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Dwm::{DwmExtendFrameIntoClientArea, DwmSetWindowAttribute};
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    use windows_sys::Win32::UI::Controls::MARGINS;

    pub const NAME: &str = "Windows Mica";

    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
    const DWMSBT_MAINWINDOW: u32 = 2;

    pub struct Material {
        hwnd: HWND,
    }

    impl Material {
        pub fn attach(cc: &eframe::CreationContext<'_>, dark: bool) -> Option<Self> {
            let backend = cc.wgpu_render_state.as_ref()?.adapter.get_info().backend;
            if backend != eframe::wgpu::Backend::Dx12 {
                return None;
            }
            let RawWindowHandle::Win32(handle) = cc.window_handle().ok()?.as_raw() else {
                return None;
            };
            let mut material = Self {
                hwnd: handle.hwnd.get() as HWND,
            };
            // Fails before Windows 11 22H2.
            if !material.set(DWMWA_SYSTEMBACKDROP_TYPE, DWMSBT_MAINWINDOW) {
                return None;
            }
            let margins = MARGINS {
                cxLeftWidth: -1,
                cxRightWidth: -1,
                cyTopHeight: -1,
                cyBottomHeight: -1,
            };
            // SAFETY: `hwnd` is the live window and `margins` outlives the call.
            unsafe { DwmExtendFrameIntoClientArea(material.hwnd, &margins) };
            material.set_dark(dark);
            Some(material)
        }

        fn set(&self, attribute: u32, value: u32) -> bool {
            // SAFETY: `hwnd` is the live window and `value` is a 4-byte attribute.
            unsafe {
                DwmSetWindowAttribute(self.hwnd, attribute, std::ptr::from_ref(&value).cast(), 4)
                    >= 0
            }
        }

        pub fn set_dark(&mut self, dark: bool) {
            self.set(DWMWA_USE_IMMERSIVE_DARK_MODE, u32::from(dark));
        }
    }

    pub fn reduce_transparency() -> bool {
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
        let name = wide("EnableTransparency");
        let mut value = 1u32;
        let mut size = 4u32;
        // SAFETY: both strings are NUL-terminated and `value` holds `size` bytes.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                std::ptr::from_mut(&mut value).cast(),
                &mut size,
            )
        };
        status == 0 && value == 0
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod platform {
    pub const NAME: &str = "";

    pub struct Material;

    impl Material {
        pub fn attach(_cc: &eframe::CreationContext<'_>, _dark: bool) -> Option<Self> {
            None
        }

        pub fn set_dark(&mut self, _dark: bool) {}
    }

    pub fn reduce_transparency() -> bool {
        false
    }
}
