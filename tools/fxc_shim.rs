//! Lightweight FXC-compatible HLSL compiler shim backed by Windows' built-in `d3dcompiler_47.dll`.
//! Used automatically via `.cargo/config.toml` (`GPUI_FXC_PATH`) during release builds of GPUI
//! on systems without the full Windows SDK installed.

use std::ffi::{CString, OsStr, c_char, c_void};
use std::fs::File;
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::process;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryA(name: *const c_char) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, proc_name: *const c_char) -> *mut c_void;
}

type D3DCompileFromFileFn = unsafe extern "system" fn(
    p_file_name: *const u16,
    p_defines: *const c_void,
    p_include: *const c_void,
    p_entrypoint: *const c_char,
    p_target: *const c_char,
    flags1: u32,
    flags2: u32,
    pp_code: *mut *mut c_void,
    pp_error_msgs: *mut *mut c_void,
) -> i32;

#[repr(C)]
struct ID3DBlobVtbl {
    query_interface: *const c_void,
    add_ref: *const c_void,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_buffer_pointer: unsafe extern "system" fn(*mut c_void) -> *const u8,
    get_buffer_size: unsafe extern "system" fn(*mut c_void) -> usize,
}

#[repr(C)]
struct ID3DBlob {
    vtbl: *const ID3DBlobVtbl,
}

unsafe fn blob_bytes<'a>(blob: *mut c_void) -> &'a [u8] {
    let b = blob as *mut ID3DBlob;
    let vtbl = unsafe { &*(*b).vtbl };
    let ptr = unsafe { (vtbl.get_buffer_pointer)(blob) };
    let len = unsafe { (vtbl.get_buffer_size)(blob) };
    unsafe { std::slice::from_raw_parts(ptr, len) }
}

unsafe fn blob_release(blob: *mut c_void) {
    if !blob.is_null() {
        let b = blob as *mut ID3DBlob;
        let vtbl = unsafe { &*(*b).vtbl };
        unsafe { (vtbl.release)(blob) };
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut target = String::new();
    let mut entry = String::new();
    let mut out_header = String::new();
    let mut var_name = String::from("g_shader");
    let mut flags1: u32 = 1 << 15; // D3DCOMPILE_OPTIMIZATION_LEVEL3
    let mut input_path = String::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "/T" | "-T" => {
                i += 1;
                if i < args.len() {
                    target = args[i].clone();
                }
            }
            "/E" | "-E" => {
                i += 1;
                if i < args.len() {
                    entry = args[i].clone();
                }
            }
            "/Fh" | "-Fh" => {
                i += 1;
                if i < args.len() {
                    out_header = args[i].clone();
                }
            }
            "/Vn" | "-Vn" => {
                i += 1;
                if i < args.len() {
                    var_name = args[i].clone();
                }
            }
            "/O0" | "-O0" => flags1 = 1 << 14,
            "/O1" | "-O1" => flags1 = 0,
            "/O2" | "-O2" => flags1 = (1 << 14) | (1 << 15),
            "/O3" | "-O3" => flags1 = 1 << 15,
            other if !other.starts_with('/') && !other.starts_with('-') => {
                input_path = other.to_string();
            }
            _ => {}
        }
        i += 1;
    }

    if target.is_empty() || entry.is_empty() || out_header.is_empty() || input_path.is_empty() {
        eprintln!("Usage: fxc_shim /T <target> /E <entry> /Fh <out.h> /Vn <var> [/O3] <shader.hlsl>");
        process::exit(2);
    }

    let wide_path: Vec<u16> = OsStr::new(&input_path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let c_entry = CString::new(entry).expect("valid entry");
    let c_target = CString::new(target).expect("valid target");

    unsafe {
        let dll_name = CString::new("d3dcompiler_47.dll").unwrap();
        let proc_name = CString::new("D3DCompileFromFile").unwrap();
        let module = LoadLibraryA(dll_name.as_ptr());
        if module.is_null() {
            eprintln!("Failed to load d3dcompiler_47.dll");
            process::exit(1);
        }
        let proc_ptr = GetProcAddress(module, proc_name.as_ptr());
        if proc_ptr.is_null() {
            eprintln!("Failed to resolve D3DCompileFromFile");
            process::exit(1);
        }
        let compile: D3DCompileFromFileFn = std::mem::transmute(proc_ptr);

        let mut code_blob: *mut c_void = std::ptr::null_mut();
        let mut err_blob: *mut c_void = std::ptr::null_mut();
        // D3D_COMPILE_STANDARD_FILE_INCLUDE == ((ID3DInclude*)(UINT_PTR)1)
        let std_include = 1usize as *const c_void;

        let hr = compile(
            wide_path.as_ptr(),
            std::ptr::null(),
            std_include,
            c_entry.as_ptr(),
            c_target.as_ptr(),
            flags1,
            0,
            &mut code_blob,
            &mut err_blob,
        );

        if hr < 0 || code_blob.is_null() {
            if !err_blob.is_null() {
                let msg = String::from_utf8_lossy(blob_bytes(err_blob));
                eprintln!("{msg}");
                blob_release(err_blob);
            } else {
                eprintln!("D3DCompileFromFile failed with HRESULT 0x{:08X}", hr as u32);
            }
            process::exit(1);
        }

        let bytecode = blob_bytes(code_blob);
        let mut file = File::create(&out_header).unwrap_or_else(|e| {
            eprintln!("Failed to create {out_header}: {e}");
            process::exit(1);
        });
        write!(file, "const BYTE {var_name}[] = {{\n").unwrap();
        for (idx, chunk) in bytecode.chunks(16).enumerate() {
            if idx > 0 {
                write!(file, ",\n").unwrap();
            }
            write!(file, "    ").unwrap();
            for (j, byte) in chunk.iter().enumerate() {
                if j > 0 {
                    write!(file, ", ").unwrap();
                }
                write!(file, "0x{byte:02x}").unwrap();
            }
        }
        writeln!(file, "\n}};").unwrap();

        blob_release(code_blob);
        blob_release(err_blob);
    }
}
