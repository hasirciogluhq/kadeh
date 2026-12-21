//! Shader sources, HLSL compilation through d3dcompiler_47.dll, and WGSL to SPIR-V through naga.

use std::ffi::{CString, c_void};
use std::ptr::null_mut;

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::core::{HRESULT, Interface, PCSTR, w};

/// Same triangle for D3D11 and D3D12 (both compiled as vs_5_0 / ps_5_0, which D3D12 accepts as DXBC).
pub const HLSL: &str = r#"
struct VsIn {
    float2 pos : POSITION;
    float3 col : COLOR;
};
struct PsIn {
    float4 pos : SV_POSITION;
    float3 col : COLOR;
};
PsIn VSMain(VsIn i) {
    PsIn o;
    o.pos = float4(i.pos, 0.0f, 1.0f);
    o.col = i.col;
    return o;
}
float4 PSMain(PsIn i) : SV_TARGET {
    return float4(i.col, 1.0f);
}
"#;

/// Same triangle for Vulkan, compiled to SPIR-V by naga.
pub const WGSL: &str = r#"
struct VsIn {
    @location(0) pos: vec2<f32>,
    @location(1) col: vec3<f32>,
};
struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) col: vec3<f32>,
};
@vertex
fn vs_main(i: VsIn) -> VsOut {
    var o: VsOut;
    o.pos = vec4<f32>(i.pos, 0.0, 1.0);
    o.col = i.col;
    return o;
}
@fragment
fn fs_main(i: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(i.col, 1.0);
}
"#;

type D3DCompileFn = unsafe extern "system" fn(
    src: *const c_void,
    src_size: usize,
    source_name: PCSTR,
    defines: *const c_void,
    include: *mut c_void,
    entry: PCSTR,
    target: PCSTR,
    flags1: u32,
    flags2: u32,
    code: *mut *mut c_void,
    errors: *mut *mut c_void,
) -> HRESULT;

/// Compiles HLSL at run time and returns the bytecode.
pub fn compile_hlsl(source: &str, entry: &str, target: &str) -> Result<Vec<u8>, String> {
    let entry_c = CString::new(entry).map_err(|e| e.to_string())?;
    let target_c = CString::new(target).map_err(|e| e.to_string())?;

    // SAFETY: loads a system-provided DLL and reads one exported function by name. The function
    // pointer is cast to the documented D3DCompile signature.
    let compile: D3DCompileFn = unsafe {
        let module: HMODULE = LoadLibraryW(w!("d3dcompiler_47.dll"))
            .map_err(|e| format!("LoadLibrary d3dcompiler_47.dll failed: {e}"))?;
        let proc = GetProcAddress(module, windows::core::s!("D3DCompile"))
            .ok_or_else(|| "d3dcompiler_47.dll has no D3DCompile".to_string())?;
        std::mem::transmute::<unsafe extern "system" fn() -> isize, D3DCompileFn>(proc)
    };

    let mut code: *mut c_void = null_mut();
    let mut errors: *mut c_void = null_mut();
    // SAFETY: the source buffer and C strings live across the call; the out-pointers are valid.
    // Ownership of the returned blobs passes to ID3DBlob::from_raw below.
    let hr = unsafe {
        compile(
            source.as_ptr().cast(),
            source.len(),
            PCSTR::null(),
            null_mut(),
            null_mut(),
            PCSTR(entry_c.as_ptr().cast()),
            PCSTR(target_c.as_ptr().cast()),
            0,
            0,
            &mut code,
            &mut errors,
        )
    };
    // SAFETY: when non-null, the blobs are owned by us and are released by the wrappers.
    let error_blob = (!errors.is_null()).then(|| unsafe { ID3DBlob::from_raw(errors) });
    if hr.is_err() {
        let text = match &error_blob {
            Some(blob) => String::from_utf8_lossy(&blob_bytes(blob)).into_owned(),
            None => String::new(),
        };
        let text: String = text.chars().take(300).collect();
        return Err(format!("HLSL {entry} ({target}) failed to compile: {hr:?} {text}"));
    }
    if code.is_null() {
        return Err(format!("HLSL {entry} compiled to nothing"));
    }
    // SAFETY: as above, the successful code blob is owned by us now.
    let code_blob = unsafe { ID3DBlob::from_raw(code) };
    Ok(blob_bytes(&code_blob))
}

fn blob_bytes(blob: &ID3DBlob) -> Vec<u8> {
    // SAFETY: the blob owns `GetBufferSize()` bytes at `GetBufferPointer()` while it is alive.
    unsafe {
        let ptr = blob.GetBufferPointer().cast::<u8>();
        let len = blob.GetBufferSize();
        std::slice::from_raw_parts(ptr, len).to_vec()
    }
}

/// Compiles WGSL to SPIR-V with naga. Returns an error text when the source is invalid.
pub fn wgsl_to_spirv(source: &str) -> Result<Vec<u32>, String> {
    let module = naga::front::wgsl::parse_str(source).map_err(|e| format!("WGSL parse: {}", e.emit_to_string(source)))?;
    let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
        .validate(&module)
        .map_err(|e| format!("WGSL validation: {e}"))?;
    naga::back::spv::write_vec(&module, &info, &naga::back::spv::Options::default(), None)
        .map_err(|e| format!("SPIR-V generation: {e}"))
}
