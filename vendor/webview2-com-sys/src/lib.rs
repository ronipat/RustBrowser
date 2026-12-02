#[allow(
    non_snake_case,
    non_upper_case_globals,
    non_camel_case_types,
    dead_code,
    clippy::all
)]
pub mod Microsoft {
    pub mod Web {
        pub mod WebView2 {
            pub mod Win32 {
                mod windows_core {
                    use std::ffi::{c_char, c_void, OsStr};
                    use std::os::windows::ffi::OsStrExt;
                    use std::sync::OnceLock;

                    #[link(name = "kernel32")]
                    unsafe extern "system" {
                        fn LoadLibraryW(lpLibFileName: *const u16) -> *mut c_void;
                        fn GetProcAddress(hModule: *mut c_void, lpProcName: *const c_char) -> *mut c_void;
                    }

                    #[cfg(target_arch = "x86_64")]
                    static LOADER_BYTES: &[u8] = include_bytes!("../x64/WebView2Loader.dll");
                    #[cfg(target_arch = "x86")]
                    static LOADER_BYTES: &[u8] = include_bytes!("../x86/WebView2Loader.dll");
                    #[cfg(target_arch = "aarch64")]
                    static LOADER_BYTES: &[u8] = include_bytes!("../arm64/WebView2Loader.dll");

                    fn ensure_loader_module() -> usize {
                        static MODULE: OnceLock<usize> = OnceLock::new();
                        *MODULE.get_or_init(|| {
                            let dir = std::env::temp_dir().join("RustBrowser-WebView2Loader-0.39.1");
                            let _ = std::fs::create_dir_all(&dir);
                            let dll_path = dir.join("WebView2Loader.dll");
                            if !dll_path.exists()
                                || std::fs::metadata(&dll_path).map(|m| m.len() as usize).unwrap_or(0)
                                    != LOADER_BYTES.len()
                            {
                                let _ = std::fs::write(&dll_path, LOADER_BYTES);
                            }
                            let wide: Vec<u16> = OsStr::new(&dll_path)
                                .encode_wide()
                                .chain(std::iter::once(0))
                                .collect();
                            let h = unsafe { LoadLibraryW(wide.as_ptr()) };
                            h as usize
                        })
                    }

                    pub(crate) unsafe fn resolve_proc(name: &[u8]) -> *mut c_void {
                        let h = ensure_loader_module() as *mut c_void;
                        unsafe { GetProcAddress(h, name.as_ptr() as *const c_char) }
                    }

                    macro_rules! link_webview2 {
                        ($library:literal $abi:literal fn $name:ident($($arg:ident : $argty:ty),*) -> $ret:ty) => (
                            unsafe fn $name($($arg : $argty),*) -> $ret {
                                type FnPtr = unsafe extern $abi fn($($argty),*) -> $ret;
                                let proc = $crate::Microsoft::Web::WebView2::Win32::windows_core::resolve_proc(
                                    concat!(stringify!($name), "\0").as_bytes()
                                );
                                let f: FnPtr = unsafe { core::mem::transmute(proc) };
                                unsafe { f($($arg),*) }
                            }
                        )
                    }

                    pub(crate) use ::windows_core::*;
                    pub(crate) use link_webview2 as link;
                }

                include!("bindings.rs");
            }
        }
    }
}

pub mod declared_interfaces;
