//! Direct3D 11 renderer: device and swapchain from D3D11CreateDeviceAndSwapChain on the default adapter.

use std::ptr::copy_nonoverlapping;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1,
    D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_VERTEX_BUFFER, D3D11_BUFFER_DESC, D3D11_CPU_ACCESS_WRITE, D3D11_CREATE_DEVICE_FLAG,
    D3D11_CULL_NONE, D3D11_FILL_SOLID, D3D11_INPUT_ELEMENT_DESC, D3D11_INPUT_PER_VERTEX_DATA,
    D3D11_MAP_WRITE_DISCARD, D3D11_MAPPED_SUBRESOURCE, D3D11_RASTERIZER_DESC, D3D11_SDK_VERSION,
    D3D11_USAGE_DYNAMIC, D3D11_VIEWPORT, D3D11CreateDeviceAndSwapChain, ID3D11Buffer,
    ID3D11Device, ID3D11DeviceContext, ID3D11InputLayout, ID3D11PixelShader,
    ID3D11RasterizerState, ID3D11RenderTargetView, ID3D11Texture2D, ID3D11VertexShader,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R32G32_FLOAT, DXGI_FORMAT_R32G32B32_FLOAT,
    DXGI_MODE_DESC, DXGI_MODE_SCALING_UNSPECIFIED, DXGI_MODE_SCANLINE_ORDER_UNSPECIFIED,
    DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_PRESENT, DXGI_SWAP_CHAIN_DESC, DXGI_SWAP_EFFECT_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIDevice, IDXGISwapChain,
};
use windows::core::{Interface, s};

use crate::bench::Backend;
use crate::scene::{self, VERTEX_SIZE, VERTICES, Vertex};
use crate::shaders;
use crate::win::{err, feature_level_name};
use crate::emit;
use crate::report::utf16_to_string;

const CLEAR: [f32; 4] = [0.02, 0.02, 0.05, 1.0];

pub struct Renderer {
    swapchain: IDXGISwapChain,
    context: ID3D11DeviceContext,
    rtv: ID3D11RenderTargetView,
    vb: ID3D11Buffer,
    verts: Vec<Vertex>,
}

impl Renderer {
    pub fn new(hwnd: HWND, width: u32, height: u32) -> Result<Renderer, String> {
        let desc = DXGI_SWAP_CHAIN_DESC {
            BufferDesc: DXGI_MODE_DESC {
                Width: width,
                Height: height,
                RefreshRate: DXGI_RATIONAL { Numerator: 60, Denominator: 1 },
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                ScanlineOrdering: DXGI_MODE_SCANLINE_ORDER_UNSPECIFIED,
                Scaling: DXGI_MODE_SCALING_UNSPECIFIED,
            },
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            OutputWindow: hwnd,
            Windowed: true.into(),
            SwapEffect: DXGI_SWAP_EFFECT_DISCARD,
            Flags: 0,
        };
        let levels = [
            D3D_FEATURE_LEVEL_11_1,
            D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_10_1,
            D3D_FEATURE_LEVEL_10_0,
        ];

        let mut swapchain: Option<IDXGISwapChain> = None;
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        let mut level = D3D_FEATURE_LEVEL::default();
        // SAFETY: all pointers refer to locals that outlive the call. `None` selects the default adapter.
        unsafe {
            D3D11CreateDeviceAndSwapChain(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&desc),
                Some(&mut swapchain),
                Some(&mut device),
                Some(&mut level),
                Some(&mut context),
            )
        }
        .map_err(|e| err("D3D11CreateDeviceAndSwapChain", e))?;
        let (Some(swapchain), Some(device), Some(context)) = (swapchain, device, context) else {
            return Err("D3D11CreateDeviceAndSwapChain returned no objects".to_string());
        };
        let level_name = feature_level_name(level.0);
        emit::update_info(|i| {
            i.feature_level = level_name.map(str::to_string);
        });

        let adapter_name = adapter_name(&device)?;
        emit::update_info(|i| i.adapter = Some(adapter_name));

        let (vs, ps, layout) = create_shaders(&device)?;
        let vb = create_vertex_buffer(&device)?;
        let rs = create_rasterizer(&device)?;

        // SAFETY: GetBuffer returns a valid back buffer; the RTV is created on it.
        let rtv = unsafe {
            let back: ID3D11Texture2D = swapchain.GetBuffer(0).map_err(|e| err("GetBuffer", e))?;
            let mut rtv = None;
            device
                .CreateRenderTargetView(&back, None, Some(&mut rtv))
                .map_err(|e| err("CreateRenderTargetView", e))?;
            rtv.ok_or_else(|| "CreateRenderTargetView returned no view".to_string())?
        };

        // The state below never changes during the run, so it is bound once.
        let viewport = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: width as f32,
            Height: height as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        // SAFETY: binds objects that we own and keep alive in the renderer.
        unsafe {
            context.RSSetState(&rs);
            context.RSSetViewports(Some(&[viewport]));
            context.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            context.IASetInputLayout(&layout);
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(&vs, None);
            context.PSSetShader(&ps, None);
        }

        Ok(Renderer { swapchain, context, rtv, vb, verts: Vec::with_capacity(VERTICES) })
    }
}

impl Backend for Renderer {
    fn render(&mut self, time_s: f32) -> Result<(), String> {
        scene::build(time_s, &mut self.verts);
        let bytes = scene::as_bytes(&self.verts);
        let stride = VERTEX_SIZE as u32;
        let offset = 0u32;
        // SAFETY: the mapped region is at least `bytes.len()` long because the buffer was created
        // with VERTICES * VERTEX_SIZE bytes. The map is released before any other call uses it.
        unsafe {
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&self.vb, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
                .map_err(|e| err("Map vertex buffer", e))?;
            copy_nonoverlapping(bytes.as_ptr(), mapped.pData.cast::<u8>(), bytes.len());
            self.context.Unmap(&self.vb, 0);

            self.context.ClearRenderTargetView(&self.rtv, &CLEAR);
            self.context
                .IASetVertexBuffers(0, 1, Some(&Some(self.vb.clone()) as *const _), Some(&stride), Some(&offset));
            self.context.Draw(VERTICES as u32, 0);
            self.swapchain
                .Present(0, DXGI_PRESENT(0))
                .ok()
                .map_err(|e| err("Present", e))?;
        }
        Ok(())
    }
}

fn adapter_name(device: &ID3D11Device) -> Result<String, String> {
    let dxgi: IDXGIDevice = device.cast().map_err(|e| err("QueryInterface IDXGIDevice", e))?;
    // SAFETY: plain COM calls on live objects; the descriptor is a local out-parameter.
    unsafe {
        let adapter = dxgi.GetAdapter().map_err(|e| err("GetAdapter", e))?;
        let desc = adapter.GetDesc().map_err(|e| err("GetDesc", e))?;
        Ok(utf16_to_string(&desc.Description))
    }
}

type Shaders = (ID3D11VertexShader, ID3D11PixelShader, ID3D11InputLayout);

fn create_shaders(device: &ID3D11Device) -> Result<Shaders, String> {
    let vs_code = shaders::compile_hlsl(shaders::HLSL, "VSMain", "vs_5_0")?;
    let ps_code = shaders::compile_hlsl(shaders::HLSL, "PSMain", "ps_5_0")?;
    let elements = [
        D3D11_INPUT_ELEMENT_DESC {
            SemanticName: s!("POSITION"),
            SemanticIndex: 0,
            Format: DXGI_FORMAT_R32G32_FLOAT,
            InputSlot: 0,
            AlignedByteOffset: 0,
            InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        },
        D3D11_INPUT_ELEMENT_DESC {
            SemanticName: s!("COLOR"),
            SemanticIndex: 0,
            Format: DXGI_FORMAT_R32G32B32_FLOAT,
            InputSlot: 0,
            AlignedByteOffset: 8,
            InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        },
    ];
    // SAFETY: the bytecode slices and element array are alive for each call.
    unsafe {
        let mut vs = None;
        device
            .CreateVertexShader(&vs_code, None, Some(&mut vs))
            .map_err(|e| err("CreateVertexShader", e))?;
        let mut ps = None;
        device
            .CreatePixelShader(&ps_code, None, Some(&mut ps))
            .map_err(|e| err("CreatePixelShader", e))?;
        let mut layout = None;
        device
            .CreateInputLayout(&elements, &vs_code, Some(&mut layout))
            .map_err(|e| err("CreateInputLayout", e))?;
        match (vs, ps, layout) {
            (Some(vs), Some(ps), Some(layout)) => Ok((vs, ps, layout)),
            _ => Err("shader creation returned no objects".to_string()),
        }
    }
}

fn create_vertex_buffer(device: &ID3D11Device) -> Result<ID3D11Buffer, String> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: (VERTICES * VERTEX_SIZE) as u32,
        Usage: D3D11_USAGE_DYNAMIC,
        BindFlags: D3D11_BIND_VERTEX_BUFFER.0 as u32,
        CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
        ..Default::default()
    };
    let mut vb = None;
    // SAFETY: no initial data is passed, and the out-pointer is a local.
    unsafe { device.CreateBuffer(&desc, None, Some(&mut vb)) }.map_err(|e| err("CreateBuffer", e))?;
    vb.ok_or_else(|| "CreateBuffer returned no buffer".to_string())
}

fn create_rasterizer(device: &ID3D11Device) -> Result<ID3D11RasterizerState, String> {
    let desc = D3D11_RASTERIZER_DESC {
        FillMode: D3D11_FILL_SOLID,
        CullMode: D3D11_CULL_NONE,
        DepthClipEnable: true.into(),
        ..Default::default()
    };
    let mut rs = None;
    // SAFETY: the descriptor is a local that lives for the call.
    unsafe { device.CreateRasterizerState(&desc, Some(&mut rs)) }
        .map_err(|e| err("CreateRasterizerState", e))?;
    rs.ok_or_else(|| "CreateRasterizerState returned no state".to_string())
}
