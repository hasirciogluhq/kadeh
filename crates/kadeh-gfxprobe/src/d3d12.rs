//! Direct3D 12 renderer: DXGI factory, direct queue, flip-model swapchain with two buffers,
//! per-slot allocators and upload buffers, and fence-based frame pacing.

use std::mem::ManuallyDrop;
use std::ptr::{copy_nonoverlapping, null, null_mut};

use windows::Win32::Foundation::{HANDLE, HWND, RECT, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::{
    D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_12_0,
    D3D_FEATURE_LEVEL_12_1, D3D_FEATURE_LEVEL_12_2, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob,
};
use windows::Win32::Graphics::Direct3D12::{
    D3D_ROOT_SIGNATURE_VERSION_1, D3D12_BLEND_DESC, D3D12_COLOR_WRITE_ENABLE_ALL, D3D12_COMMAND_LIST_TYPE_DIRECT,
    D3D12_COMMAND_QUEUE_DESC, D3D12_COMMAND_QUEUE_FLAG_NONE, D3D12_CPU_DESCRIPTOR_HANDLE,
    D3D12_CULL_MODE_NONE, D3D12_DESCRIPTOR_HEAP_DESC, D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
    D3D12_DESCRIPTOR_HEAP_TYPE_RTV, D3D12_FEATURE_DATA_FEATURE_LEVELS, D3D12_FEATURE_FEATURE_LEVELS,
    D3D12_FENCE_FLAG_NONE, D3D12_FILL_MODE_SOLID, D3D12_GRAPHICS_PIPELINE_STATE_DESC,
    D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_UPLOAD,
    D3D12_INPUT_ELEMENT_DESC, D3D12_INPUT_LAYOUT_DESC, D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
    D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE, D3D12_RASTERIZER_DESC,
    D3D12_RESOURCE_BARRIER, D3D12_RESOURCE_BARRIER_0, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
    D3D12_RESOURCE_BARRIER_FLAG_NONE, D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
    D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_RESOURCE_STATE_GENERIC_READ,
    D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET,
    D3D12_RESOURCE_TRANSITION_BARRIER, D3D12_ROOT_SIGNATURE_DESC,
    D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT, D3D12_SHADER_BYTECODE,
    D3D12_TEXTURE_LAYOUT_ROW_MAJOR, D3D12_VERTEX_BUFFER_VIEW, D3D12_VIEWPORT, D3D12CreateDevice,
    D3D12SerializeRootSignature, ID3D12CommandAllocator, ID3D12CommandQueue, ID3D12Device,
    ID3D12DescriptorHeap, ID3D12Fence, ID3D12GraphicsCommandList, ID3D12PipelineState,
    ID3D12Resource, ID3D12RootSignature, D3D12_RESOURCE_STATES,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R32G32_FLOAT, DXGI_FORMAT_R32G32B32_FLOAT,
    DXGI_FORMAT_UNKNOWN, DXGI_MODE_DESC, DXGI_MODE_SCALING_UNSPECIFIED,
    DXGI_MODE_SCANLINE_ORDER_UNSPECIFIED, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_PRESENT, DXGI_SWAP_CHAIN_DESC, DXGI_SWAP_EFFECT_FLIP_DISCARD,
    DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIAdapter1, IDXGIFactory1, IDXGISwapChain, IDXGISwapChain3,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{Interface, s};

use crate::bench::Backend;
use crate::emit;
use crate::report::utf16_to_string;
use crate::scene::{self, VERTEX_SIZE, VERTICES, Vertex};
use crate::shaders;
use crate::win::{err, feature_level_name};

const FRAMES_IN_FLIGHT: usize = 2;
const BUFFER_COUNT: u32 = 2;
const CLEAR: [f32; 4] = [0.02, 0.02, 0.05, 1.0];
/// A frame slot that does not finish within this time is reported as an error instead of hanging.
const WAIT_MS: u32 = 5000;

pub struct Renderer {
    queue: ID3D12CommandQueue,
    swapchain: IDXGISwapChain3,
    backs: Vec<ID3D12Resource>,
    rtv_heap: ID3D12DescriptorHeap,
    rtv_size: usize,
    allocators: Vec<ID3D12CommandAllocator>,
    list: ID3D12GraphicsCommandList,
    root_sig: ID3D12RootSignature,
    pso: ID3D12PipelineState,
    vbs: Vec<ID3D12Resource>,
    vb_ptrs: Vec<*mut u8>,
    fence: ID3D12Fence,
    event: HANDLE,
    fence_values: [u64; FRAMES_IN_FLIGHT],
    next_value: u64,
    frame: usize,
    viewport: D3D12_VIEWPORT,
    scissor: RECT,
    verts: Vec<Vertex>,
}

impl Renderer {
    pub fn new(hwnd: HWND, width: u32, height: u32) -> Result<Renderer, String> {
        // SAFETY: factory and adapter creation take no borrowed memory beyond local out-parameters.
        // SAFETY: factory and adapter creation take no borrowed memory.
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.map_err(|e| err("CreateDXGIFactory1", e))?;
        let adapter: IDXGIAdapter1 = unsafe { factory.EnumAdapters1(0) }.map_err(|e| err("EnumAdapters1", e))?;
        // SAFETY: plain query on the adapter created above.
        let desc1 = unsafe { adapter.GetDesc1() }.map_err(|e| err("GetDesc1", e))?;
        emit::update_info(|i| i.adapter = Some(utf16_to_string(&desc1.Description)));

        // SAFETY: the adapter is a live COM object; the device is written to a local out-parameter.
        let device: ID3D12Device = unsafe {
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device)
                .map_err(|e| err("D3D12CreateDevice", e))?;
            device.ok_or_else(|| "D3D12CreateDevice returned no device".to_string())?
        };

        // Ask for every level up to 12_2 so the answer is the device's real maximum, not the 11_0 we created with.
        let candidates = [
            D3D_FEATURE_LEVEL_12_2,
            D3D_FEATURE_LEVEL_12_1,
            D3D_FEATURE_LEVEL_12_0,
            D3D_FEATURE_LEVEL_11_1,
            D3D_FEATURE_LEVEL_11_0,
        ];
        let mut levels = D3D12_FEATURE_DATA_FEATURE_LEVELS {
            NumFeatureLevels: candidates.len() as u32,
            pFeatureLevelsRequested: candidates.as_ptr(),
            MaxSupportedFeatureLevel: D3D_FEATURE_LEVEL_11_0,
        };
        // SAFETY: the feature-level structure and the array it points to are locals alive for the call.
        unsafe {
            device.CheckFeatureSupport(
                D3D12_FEATURE_FEATURE_LEVELS,
                (&mut levels as *mut D3D12_FEATURE_DATA_FEATURE_LEVELS).cast(),
                std::mem::size_of::<D3D12_FEATURE_DATA_FEATURE_LEVELS>() as u32,
            )
        }
        .map_err(|e| err("CheckFeatureSupport(feature levels)", e))?;
        let max_level: D3D_FEATURE_LEVEL = levels.MaxSupportedFeatureLevel;
        emit::update_info(|i| i.feature_level = feature_level_name(max_level.0).map(str::to_string));

        let queue: ID3D12CommandQueue = unsafe {
            device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                Priority: 0,
                Flags: D3D12_COMMAND_QUEUE_FLAG_NONE,
                NodeMask: 0,
            })
        }
        .map_err(|e| err("CreateCommandQueue", e))?;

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
            BufferCount: BUFFER_COUNT,
            OutputWindow: hwnd,
            Windowed: true.into(),
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            Flags: 0,
        };
        // SAFETY: the queue is passed as IUnknown; `desc` is a local alive for the call.
        let swapchain: IDXGISwapChain3 = unsafe {
            let mut sc: Option<IDXGISwapChain> = None;
            factory
                .CreateSwapChain(&queue, &desc, &mut sc)
                .ok()
                .map_err(|e| err("CreateSwapChain", e))?;
            sc.ok_or_else(|| "CreateSwapChain returned no swapchain".to_string())?
                .cast()
                .map_err(|e| err("QueryInterface IDXGISwapChain3", e))?
        };

        // SAFETY: descriptor heap and RTVs are created on the device with local descriptors.
        let (rtv_heap, rtv_size, backs) = unsafe {
            let heap: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: BUFFER_COUNT,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                    NodeMask: 0,
                })
                .map_err(|e| err("CreateDescriptorHeap", e))?;
            let size = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV) as usize;
            let start = heap.GetCPUDescriptorHandleForHeapStart();
            let mut backs = Vec::new();
            for i in 0..BUFFER_COUNT {
                let back: ID3D12Resource = swapchain.GetBuffer(i).map_err(|e| err("GetBuffer", e))?;
                device.CreateRenderTargetView(&back, None, handle(start, i as usize * size));
                backs.push(back);
            }
            (heap, size, backs)
        };

        let mut allocators = Vec::new();
        for _ in 0..FRAMES_IN_FLIGHT {
            // SAFETY: plain creation call.
            let alloc: ID3D12CommandAllocator = unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT) }
                .map_err(|e| err("CreateCommandAllocator", e))?;
            allocators.push(alloc);
        }
        // SAFETY: the list is created on the first allocator and closed straight away, because every
        // frame starts with Reset.
        let list: ID3D12GraphicsCommandList = unsafe {
            let list: ID3D12GraphicsCommandList = device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocators[0], None)
                .map_err(|e| err("CreateCommandList", e))?;
            list.Close().map_err(|e| err("Close", e))?;
            list
        };

        let root_sig = create_root_signature(&device)?;
        let pso = create_pipeline(&device, &root_sig)?;

        let mut vbs = Vec::new();
        let mut vb_ptrs = Vec::new();
        for _ in 0..FRAMES_IN_FLIGHT {
            let (buffer, ptr) = create_upload_buffer(&device)?;
            vbs.push(buffer);
            vb_ptrs.push(ptr);
        }

        // SAFETY: fence and event creation with local/default arguments.
        let (fence, event) = unsafe {
            let fence: ID3D12Fence = device
                .CreateFence(0, D3D12_FENCE_FLAG_NONE)
                .map_err(|e| err("CreateFence", e))?;
            let event = CreateEventW(None, false, false, None).map_err(|e| err("CreateEventW", e))?;
            (fence, event)
        };

        Ok(Renderer {
            queue,
            swapchain,
            backs,
            rtv_heap,
            rtv_size,
            allocators,
            list,
            root_sig,
            pso,
            vbs,
            vb_ptrs,
            fence,
            event,
            fence_values: [0; FRAMES_IN_FLIGHT],
            next_value: 0,
            frame: 0,
            viewport: D3D12_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: width as f32,
                Height: height as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            },
            scissor: RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 },
            verts: Vec::with_capacity(VERTICES),
        })
    }

    /// Blocks until the GPU has finished the frame that last used slot `slot`.
    fn wait_slot(&self, slot: usize) -> Result<(), String> {
        let value = self.fence_values[slot];
        // SAFETY: the fence and event are owned by the renderer and stay valid.
        unsafe {
            if self.fence.GetCompletedValue() < value {
                self.fence
                    .SetEventOnCompletion(value, self.event)
                    .map_err(|e| err("SetEventOnCompletion", e))?;
                if WaitForSingleObject(self.event, WAIT_MS) != WAIT_OBJECT_0 {
                    return Err(format!("GPU did not finish a frame within {} s", WAIT_MS / 1000));
                }
            }
        }
        Ok(())
    }
}

impl Backend for Renderer {
    fn render(&mut self, time_s: f32) -> Result<(), String> {
        let slot = self.frame;
        self.wait_slot(slot)?;

        scene::build(time_s, &mut self.verts);
        let bytes = scene::as_bytes(&self.verts);
        // SAFETY: the upload buffer for this slot is not used by the GPU any more (waited above), and
        // it holds VERTICES * VERTEX_SIZE bytes.
        unsafe { copy_nonoverlapping(bytes.as_ptr(), self.vb_ptrs[slot], bytes.len()) };

        let back_index = unsafe { self.swapchain.GetCurrentBackBufferIndex() } as usize;
        let back = &self.backs[back_index];
        let rtv = handle(
            unsafe { self.rtv_heap.GetCPUDescriptorHandleForHeapStart() },
            back_index * self.rtv_size,
        );
        let vb_view = D3D12_VERTEX_BUFFER_VIEW {
            BufferLocation: unsafe { self.vbs[slot].GetGPUVirtualAddress() },
            SizeInBytes: (VERTICES * VERTEX_SIZE) as u32,
            StrideInBytes: VERTEX_SIZE as u32,
        };

        // SAFETY: the allocator was waited on above; the list, PSO and root signature are live.
        unsafe {
            self.allocators[slot].Reset().map_err(|e| err("Reset allocator", e))?;
            self.list
                .Reset(&self.allocators[slot], &self.pso)
                .map_err(|e| err("Reset list", e))?;

            let to_rt = transition(back, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET);
            self.list.ResourceBarrier(std::slice::from_ref(&to_rt));
            drop_barrier(to_rt);

            self.list.OMSetRenderTargets(1, Some(&rtv), false, None);
            self.list.ClearRenderTargetView(rtv, &CLEAR, None);
            self.list.RSSetViewports(&[self.viewport]);
            self.list.RSSetScissorRects(&[self.scissor]);
            self.list.SetGraphicsRootSignature(&self.root_sig);
            self.list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.list.IASetVertexBuffers(0, Some(&[vb_view]));
            self.list.DrawInstanced(VERTICES as u32, 1, 0, 0);

            let to_present = transition(back, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_PRESENT);
            self.list.ResourceBarrier(std::slice::from_ref(&to_present));
            drop_barrier(to_present);

            self.list.Close().map_err(|e| err("Close list", e))?;
            let lists = [Some(self.list.cast::<windows::Win32::Graphics::Direct3D12::ID3D12CommandList>()
                .map_err(|e| err("QueryInterface command list", e))?)];
            self.queue.ExecuteCommandLists(&lists);

            self.swapchain
                .Present(0, DXGI_PRESENT(0))
                .ok()
                .map_err(|e| err("Present", e))?;

            self.next_value += 1;
            self.queue
                .Signal(&self.fence, self.next_value)
                .map_err(|e| err("Signal", e))?;
        }
        self.fence_values[slot] = self.next_value;
        self.frame = (slot + 1) % FRAMES_IN_FLIGHT;
        Ok(())
    }
}

/// CPU descriptor handle at `start + offset` bytes.
fn handle(start: D3D12_CPU_DESCRIPTOR_HANDLE, offset: usize) -> D3D12_CPU_DESCRIPTOR_HANDLE {
    D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start.ptr + offset }
}

/// Transition barrier for a back buffer. The resource is borrowed into the barrier without an AddRef,
/// so `drop_barrier` must be called once the barrier has been submitted.
fn transition(res: &ID3D12Resource, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: a bitwise copy of the interface pointer that is never released (see drop_barrier).
                pResource: ManuallyDrop::new(Some(unsafe { std::ptr::read(res) })),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

/// Ends the borrow made by `transition` without releasing the resource.
fn drop_barrier(barrier: D3D12_RESOURCE_BARRIER) {
    // SAFETY: `transition` always fills the Transition member. The copied pointer is forgotten, so no
    // Release happens for it.
    let inner = unsafe { ManuallyDrop::into_inner(barrier.Anonymous.Transition) };
    std::mem::forget(ManuallyDrop::into_inner(inner.pResource));
}

fn create_root_signature(device: &ID3D12Device) -> Result<ID3D12RootSignature, String> {
    let desc = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: 0,
        pParameters: null(),
        NumStaticSamplers: 0,
        pStaticSamplers: null(),
        Flags: D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    };
    let mut blob: Option<ID3DBlob> = None;
    let mut error: Option<ID3DBlob> = None;
    // SAFETY: the descriptor and out-pointers are locals alive for the call.
    unsafe {
        D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, Some(&mut error))
    }
    .map_err(|e| err("D3D12SerializeRootSignature", e))?;
    let blob = blob.ok_or_else(|| "D3D12SerializeRootSignature returned no blob".to_string())?;
    // SAFETY: the blob owns its bytes while `blob` is alive, and CreateRootSignature copies them.
    unsafe {
        let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        device
            .CreateRootSignature(0, bytes)
            .map_err(|e| err("CreateRootSignature", e))
    }
}

fn create_pipeline(device: &ID3D12Device, root_sig: &ID3D12RootSignature) -> Result<ID3D12PipelineState, String> {
    let vs = shaders::compile_hlsl(shaders::HLSL, "VSMain", "vs_5_0")?;
    let ps = shaders::compile_hlsl(shaders::HLSL, "PSMain", "ps_5_0")?;

    let elements = [
        D3D12_INPUT_ELEMENT_DESC {
            SemanticName: s!("POSITION"),
            SemanticIndex: 0,
            Format: DXGI_FORMAT_R32G32_FLOAT,
            InputSlot: 0,
            AlignedByteOffset: 0,
            InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        },
        D3D12_INPUT_ELEMENT_DESC {
            SemanticName: s!("COLOR"),
            SemanticIndex: 0,
            Format: DXGI_FORMAT_R32G32B32_FLOAT,
            InputSlot: 0,
            AlignedByteOffset: 8,
            InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
            InstanceDataStepRate: 0,
        },
    ];

    let mut blend = D3D12_BLEND_DESC::default();
    blend.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8;
    let rasterizer = D3D12_RASTERIZER_DESC {
        FillMode: D3D12_FILL_MODE_SOLID,
        CullMode: D3D12_CULL_MODE_NONE,
        DepthClipEnable: true.into(),
        ..Default::default()
    };

    let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
        // SAFETY: a bitwise copy of the root signature pointer. It is taken back out below, so it is
        // never released by this struct.
        pRootSignature: ManuallyDrop::new(Some(unsafe { std::ptr::read(root_sig) })),
        VS: D3D12_SHADER_BYTECODE { pShaderBytecode: vs.as_ptr().cast(), BytecodeLength: vs.len() },
        PS: D3D12_SHADER_BYTECODE { pShaderBytecode: ps.as_ptr().cast(), BytecodeLength: ps.len() },
        BlendState: blend,
        SampleMask: u32::MAX,
        RasterizerState: rasterizer,
        InputLayout: D3D12_INPUT_LAYOUT_DESC {
            pInputElementDescs: elements.as_ptr(),
            NumElements: elements.len() as u32,
        },
        PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
        NumRenderTargets: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        ..Default::default()
    };
    desc.RTVFormats[0] = DXGI_FORMAT_B8G8R8A8_UNORM;
    desc.DSVFormat = DXGI_FORMAT_UNKNOWN;

    // SAFETY: `desc` and the arrays it points to are alive for the call.
    let result = unsafe { device.CreateGraphicsPipelineState::<ID3D12PipelineState>(&desc) };
    // SAFETY: the borrowed root signature copy is taken out once and forgotten, so it is never released.
    let borrowed = unsafe { ManuallyDrop::take(&mut desc.pRootSignature) };
    std::mem::forget(borrowed);
    result.map_err(|e| err("CreateGraphicsPipelineState", e))
}

fn create_upload_buffer(device: &ID3D12Device) -> Result<(ID3D12Resource, *mut u8), String> {
    let size = (VERTICES * VERTEX_SIZE) as u64;
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: Default::default(),
    };
    let mut buffer: Option<ID3D12Resource> = None;
    // SAFETY: descriptors are locals; the buffer is owned by the returned value.
    unsafe {
        device.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_RESOURCE_STATE_GENERIC_READ,
            None,
            &mut buffer,
        )
    }
    .map_err(|e| err("CreateCommittedResource", e))?;
    let buffer = buffer.ok_or_else(|| "CreateCommittedResource returned no buffer".to_string())?;

    let mut mapped: *mut std::ffi::c_void = null_mut();
    // SAFETY: a persistent map of an upload buffer; the pointer stays valid while the buffer lives.
    unsafe { buffer.Map(0, None, Some(&mut mapped)) }.map_err(|e| err("Map upload buffer", e))?;
    if mapped.is_null() {
        return Err("Map upload buffer returned null".to_string());
    }
    Ok((buffer, mapped.cast()))
}
