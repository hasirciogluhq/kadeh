//! Vulkan renderer. vulkan-1.dll is loaded at run time by ash, so there is no import dependency.
//! MoltenVK and KosmicKrisp devices are only listed with the portability enumeration flag, which this
//! renderer sets when the loader offers it.

use std::ffi::{CStr, c_char};
use std::ptr::copy_nonoverlapping;

use ash::{Device, Entry, Instance, khr, vk};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;

use crate::bench::Backend;
use crate::emit;
use crate::scene::{self, VERTEX_SIZE, VERTICES, Vertex};
use crate::shaders;

const FRAMES: usize = 2;
/// A frame that does not finish within this time is reported as an error instead of hanging.
const TIMEOUT_NS: u64 = 5_000_000_000;
const CLEAR: [f32; 4] = [0.02, 0.02, 0.05, 1.0];

const SURFACE_EXT: &CStr = c"VK_KHR_surface";
const WIN32_SURFACE_EXT: &CStr = c"VK_KHR_win32_surface";
const PORTABILITY_ENUM_EXT: &CStr = c"VK_KHR_portability_enumeration";
const PORTABILITY_SUBSET_EXT: &CStr = c"VK_KHR_portability_subset";
const SWAPCHAIN_EXT: &CStr = c"VK_KHR_swapchain";

pub struct Renderer {
    // The entry owns the loaded vulkan-1.dll function table, so it must outlive every call.
    _entry: Entry,
    device: Device,
    queue: vk::Queue,
    swapchain_loader: khr::swapchain::Device,
    swapchain: vk::SwapchainKHR,
    framebuffers: Vec<vk::Framebuffer>,
    render_pass: vk::RenderPass,
    pipeline: vk::Pipeline,
    cmd_bufs: Vec<vk::CommandBuffer>,
    image_available: Vec<vk::Semaphore>,
    render_finished: Vec<vk::Semaphore>,
    in_flight: Vec<vk::Fence>,
    vbs: Vec<vk::Buffer>,
    vb_ptrs: Vec<*mut u8>,
    extent: vk::Extent2D,
    frame: usize,
    verts: Vec<Vertex>,
}

fn vk_err(what: &str, result: vk::Result) -> String {
    format!("{what} failed: {result:?}")
}

fn ext_name(props: &vk::ExtensionProperties) -> &CStr {
    // SAFETY: the loader fills the fixed array with a NUL-terminated name.
    unsafe { CStr::from_ptr(props.extension_name.as_ptr()) }
}

fn has_ext(list: &[vk::ExtensionProperties], name: &CStr) -> bool {
    list.iter().any(|p| ext_name(p) == name)
}

fn memory_type(instance: &Instance, pd: vk::PhysicalDevice, bits: u32, want: vk::MemoryPropertyFlags) -> Option<u32> {
    // SAFETY: plain query on a live physical device.
    let props = unsafe { instance.get_physical_device_memory_properties(pd) };
    (0..props.memory_type_count).find(|&i| {
        bits & (1 << i) != 0 && props.memory_types[i as usize].property_flags.contains(want)
    })
}

impl Renderer {
    pub fn new(hwnd: HWND, width: u32, height: u32) -> Result<Renderer, String> {
        // SAFETY: loads vulkan-1.dll once; the entry is kept in the renderer for the process lifetime.
        let entry = unsafe { Entry::load() }.map_err(|e| format!("cannot load vulkan-1.dll: {e}"))?;
        // SAFETY: plain loader query.
        let loader_version = unsafe { entry.try_enumerate_instance_version() }
            .map_err(|e| vk_err("vkEnumerateInstanceVersion", e))?;
        let api_version = match loader_version {
            Some(v) if v >= vk::API_VERSION_1_3 => vk::API_VERSION_1_3,
            _ => vk::API_VERSION_1_0,
        };

        // SAFETY: plain enumeration with no layer name.
        let instance_exts = unsafe { entry.enumerate_instance_extension_properties(None) }
            .map_err(|e| vk_err("vkEnumerateInstanceExtensionProperties", e))?;
        for required in [SURFACE_EXT, WIN32_SURFACE_EXT] {
            if !has_ext(&instance_exts, required) {
                return Err(format!("missing instance extension {}", required.to_string_lossy()));
            }
        }
        let portability = has_ext(&instance_exts, PORTABILITY_ENUM_EXT);
        let mut inst_exts: Vec<*const c_char> = vec![SURFACE_EXT.as_ptr(), WIN32_SURFACE_EXT.as_ptr()];
        let mut inst_flags = vk::InstanceCreateFlags::empty();
        if portability {
            inst_exts.push(PORTABILITY_ENUM_EXT.as_ptr());
            inst_flags |= vk::InstanceCreateFlags::ENUMERATE_PORTABILITY_KHR;
        }
        let app = vk::ApplicationInfo::default()
            .application_name(c"kadeh-gfxprobe")
            .api_version(api_version);
        let info = vk::InstanceCreateInfo::default()
            .application_info(&app)
            .enabled_extension_names(&inst_exts)
            .flags(inst_flags);
        // SAFETY: `info` and the arrays it points to are alive for the call.
        let instance = unsafe { entry.create_instance(&info, None) }.map_err(|e| vk_err("vkCreateInstance", e))?;

        let surface_loader = khr::surface::Instance::new(&entry, &instance);
        let win32_loader = khr::win32_surface::Instance::new(&entry, &instance);
        // SAFETY: the module handle is a constant for this process.
        let hinstance = unsafe { GetModuleHandleW(None) }.map_err(|e| format!("GetModuleHandleW failed: {e}"))?;
        let surface_info = vk::Win32SurfaceCreateInfoKHR::default()
            .hinstance(hinstance.0 as isize)
            .hwnd(hwnd.0 as isize);
        // SAFETY: the window handle is live for the whole run.
        let surface = unsafe { win32_loader.create_win32_surface(&surface_info, None) }
            .map_err(|e| vk_err("vkCreateWin32SurfaceKHR", e))?;

        // SAFETY: plain queries on handles created above.
        let (pd, family, subset_ext) = unsafe {
            let pds = instance
                .enumerate_physical_devices()
                .map_err(|e| vk_err("vkEnumeratePhysicalDevices", e))?;
            let mut chosen = None;
            for pd in pds {
                let families = instance.get_physical_device_queue_family_properties(pd);
                let family = (0..families.len()).find(|&i| {
                    families[i].queue_flags.contains(vk::QueueFlags::GRAPHICS)
                        && surface_loader
                            .get_physical_device_surface_support(pd, i as u32, surface)
                            .unwrap_or(false)
                });
                let Some(family) = family else { continue };
                let exts = instance
                    .enumerate_device_extension_properties(pd)
                    .map_err(|e| vk_err("vkEnumerateDeviceExtensionProperties", e))?;
                if !has_ext(&exts, SWAPCHAIN_EXT) {
                    continue;
                }
                chosen = Some((pd, family as u32, has_ext(&exts, PORTABILITY_SUBSET_EXT)));
                break;
            }
            chosen.ok_or_else(|| "no physical device has a graphics queue that can present".to_string())?
        };

        // SAFETY: plain property query.
        let props = unsafe { instance.get_physical_device_properties(pd) };
        let device_name = ext_name_from_array(&props.device_name);
        let v = props.api_version;
        let api_text = format!(
            "{}.{}.{}",
            vk::api_version_major(v),
            vk::api_version_minor(v),
            vk::api_version_patch(v)
        );
        emit::update_info(|i| {
            i.adapter = Some(device_name);
            i.vk_api_version = Some(api_text);
        });

        let priorities = [1.0f32];
        let queue_infos = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(family)
            .queue_priorities(&priorities)];
        let mut dev_exts: Vec<*const c_char> = vec![SWAPCHAIN_EXT.as_ptr()];
        if subset_ext {
            dev_exts.push(PORTABILITY_SUBSET_EXT.as_ptr());
        }
        let dev_info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queue_infos)
            .enabled_extension_names(&dev_exts);
        // SAFETY: the create info and its arrays are alive for the call.
        let device = unsafe { instance.create_device(pd, &dev_info, None) }
            .map_err(|e| vk_err("vkCreateDevice", e))?;
        // SAFETY: the queue exists because it was requested above.
        let queue = unsafe { device.get_device_queue(family, 0) };
        let swapchain_loader = khr::swapchain::Device::new(&instance, &device);

        // SAFETY: plain surface queries.
        let (format, present_name, present_mode, caps) = unsafe {
            let formats = surface_loader
                .get_physical_device_surface_formats(pd, surface)
                .map_err(|e| vk_err("vkGetPhysicalDeviceSurfaceFormatsKHR", e))?;
            let format = formats
                .iter()
                .find(|f| f.format == vk::Format::B8G8R8A8_UNORM)
                .or(formats.first())
                .copied()
                .ok_or_else(|| "the surface has no formats".to_string())?;
            let modes = surface_loader
                .get_physical_device_surface_present_modes(pd, surface)
                .map_err(|e| vk_err("vkGetPhysicalDeviceSurfacePresentModesKHR", e))?;
            let (mode, name) = if modes.contains(&vk::PresentModeKHR::IMMEDIATE) {
                (vk::PresentModeKHR::IMMEDIATE, "immediate")
            } else if modes.contains(&vk::PresentModeKHR::MAILBOX) {
                (vk::PresentModeKHR::MAILBOX, "mailbox")
            } else {
                (vk::PresentModeKHR::FIFO, "fifo")
            };
            let caps = surface_loader
                .get_physical_device_surface_capabilities(pd, surface)
                .map_err(|e| vk_err("vkGetPhysicalDeviceSurfaceCapabilitiesKHR", e))?;
            (format, name, mode, caps)
        };
        emit::update_info(|i| i.present_mode = Some(present_name.to_string()));

        let extent = if caps.current_extent.width != u32::MAX {
            caps.current_extent
        } else {
            vk::Extent2D { width, height }
        };
        let mut image_count = caps.min_image_count + 1;
        if caps.max_image_count > 0 {
            image_count = image_count.min(caps.max_image_count);
        }
        let composite = [
            vk::CompositeAlphaFlagsKHR::OPAQUE,
            vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
            vk::CompositeAlphaFlagsKHR::POST_MULTIPLIED,
            vk::CompositeAlphaFlagsKHR::INHERIT,
        ]
        .into_iter()
        .find(|f| caps.supported_composite_alpha.contains(*f))
        .unwrap_or(vk::CompositeAlphaFlagsKHR::OPAQUE);
        let sc_info = vk::SwapchainCreateInfoKHR::default()
            .surface(surface)
            .min_image_count(image_count)
            .image_format(format.format)
            .image_color_space(format.color_space)
            .image_extent(extent)
            .image_array_layers(1)
            .image_usage(vk::ImageUsageFlags::COLOR_ATTACHMENT)
            .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
            .pre_transform(caps.current_transform)
            .composite_alpha(composite)
            .present_mode(present_mode)
            .clipped(true);
        // SAFETY: the create info is alive for the call; the returned handles are owned by the renderer.
        let swapchain = unsafe { swapchain_loader.create_swapchain(&sc_info, None) }
            .map_err(|e| vk_err("vkCreateSwapchainKHR", e))?;
        // SAFETY: plain query on the swapchain created above.
        let images = unsafe { swapchain_loader.get_swapchain_images(swapchain) }
            .map_err(|e| vk_err("vkGetSwapchainImagesKHR", e))?;

        let mut views = Vec::new();
        for &image in &images {
            let view_info = vk::ImageViewCreateInfo::default()
                .image(image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(format.format)
                .subresource_range(vk::ImageSubresourceRange {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    base_mip_level: 0,
                    level_count: 1,
                    base_array_layer: 0,
                    layer_count: 1,
                });
            // SAFETY: the create info is alive for the call.
            let view = unsafe { device.create_image_view(&view_info, None) }
                .map_err(|e| vk_err("vkCreateImageView", e))?;
            views.push(view);
        }

        let attachment = vk::AttachmentDescription::default()
            .format(format.format)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(vk::AttachmentLoadOp::CLEAR)
            .store_op(vk::AttachmentStoreOp::STORE)
            .initial_layout(vk::ImageLayout::UNDEFINED)
            .final_layout(vk::ImageLayout::PRESENT_SRC_KHR);
        let color_ref = [vk::AttachmentReference::default()
            .attachment(0)
            .layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)];
        let subpass = vk::SubpassDescription::default()
            .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
            .color_attachments(&color_ref);
        let dependency = [vk::SubpassDependency::default()
            .src_subpass(vk::SUBPASS_EXTERNAL)
            .dst_subpass(0)
            .src_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
            .dst_stage_mask(vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT)
            .dst_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE)];
        let rp_info = vk::RenderPassCreateInfo::default()
            .attachments(std::slice::from_ref(&attachment))
            .subpasses(std::slice::from_ref(&subpass))
            .dependencies(&dependency);
        // SAFETY: create infos are alive for each call.
        let render_pass = unsafe { device.create_render_pass(&rp_info, None) }
            .map_err(|e| vk_err("vkCreateRenderPass", e))?;

        let mut framebuffers = Vec::new();
        for view in &views {
            let fb_info = vk::FramebufferCreateInfo::default()
                .render_pass(render_pass)
                .attachments(std::slice::from_ref(view))
                .width(extent.width)
                .height(extent.height)
                .layers(1);
            // SAFETY: the create info is alive for the call.
            let fb = unsafe { device.create_framebuffer(&fb_info, None) }
                .map_err(|e| vk_err("vkCreateFramebuffer", e))?;
            framebuffers.push(fb);
        }

        let spirv = shaders::wgsl_to_spirv(shaders::WGSL)?;
        let module_info = vk::ShaderModuleCreateInfo::default().code(&spirv);
        // SAFETY: the SPIR-V words are alive for the call.
        let module = unsafe { device.create_shader_module(&module_info, None) }
            .map_err(|e| vk_err("vkCreateShaderModule", e))?;

        let pipeline_layout = unsafe { device.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default(), None) }
            .map_err(|e| vk_err("vkCreatePipelineLayout", e))?;
        let pipeline = create_pipeline(&device, module, render_pass, pipeline_layout, extent)?;

        let pool_info = vk::CommandPoolCreateInfo::default()
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER)
            .queue_family_index(family);
        // SAFETY: create infos are alive for each call.
        let cmd_pool = unsafe { device.create_command_pool(&pool_info, None) }
            .map_err(|e| vk_err("vkCreateCommandPool", e))?;
        let alloc_info = vk::CommandBufferAllocateInfo::default()
            .command_pool(cmd_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(FRAMES as u32);
        // SAFETY: the allocation info is alive for the call.
        let cmd_bufs = unsafe { device.allocate_command_buffers(&alloc_info) }
            .map_err(|e| vk_err("vkAllocateCommandBuffers", e))?;

        let sem_info = vk::SemaphoreCreateInfo::default();
        let fence_info = vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED);
        let mut image_available = Vec::new();
        let mut in_flight = Vec::new();
        for _ in 0..FRAMES {
            // SAFETY: create infos are alive for each call.
            unsafe {
                image_available.push(
                    device
                        .create_semaphore(&sem_info, None)
                        .map_err(|e| vk_err("vkCreateSemaphore", e))?,
                );
                in_flight.push(
                    device
                        .create_fence(&fence_info, None)
                        .map_err(|e| vk_err("vkCreateFence", e))?,
                );
            }
        }
        let mut render_finished = Vec::new();
        for _ in 0..images.len() {
            // SAFETY: the create info is alive for the call.
            render_finished.push(
                unsafe { device.create_semaphore(&sem_info, None) }
                    .map_err(|e| vk_err("vkCreateSemaphore", e))?,
            );
        }

        let mut vbs = Vec::new();
        let mut vb_ptrs = Vec::new();
        for _ in 0..FRAMES {
            let (buffer, ptr) = create_host_buffer(&instance, &device, pd)?;
            vbs.push(buffer);
            vb_ptrs.push(ptr);
        }

        Ok(Renderer {
            _entry: entry,
            device,
            queue,
            swapchain_loader,
            swapchain,
            framebuffers,
            render_pass,
            pipeline,
            cmd_bufs,
            image_available,
            render_finished,
            in_flight,
            vbs,
            vb_ptrs,
            extent,
            frame: 0,
            verts: Vec::with_capacity(VERTICES),
        })
    }
}

fn ext_name_from_array(name: &[c_char; 256]) -> String {
    // SAFETY: Vulkan guarantees a NUL-terminated name inside the fixed array.
    unsafe { CStr::from_ptr(name.as_ptr()) }.to_string_lossy().into_owned()
}

fn create_pipeline(
    device: &Device,
    module: vk::ShaderModule,
    render_pass: vk::RenderPass,
    layout: vk::PipelineLayout,
    extent: vk::Extent2D,
) -> Result<vk::Pipeline, String> {
    let stages = [
        vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::VERTEX)
            .module(module)
            .name(c"vs_main"),
        vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::FRAGMENT)
            .module(module)
            .name(c"fs_main"),
    ];
    let binding = [vk::VertexInputBindingDescription::default()
        .binding(0)
        .stride(VERTEX_SIZE as u32)
        .input_rate(vk::VertexInputRate::VERTEX)];
    let attributes = [
        vk::VertexInputAttributeDescription::default()
            .location(0)
            .binding(0)
            .format(vk::Format::R32G32_SFLOAT)
            .offset(0),
        vk::VertexInputAttributeDescription::default()
            .location(1)
            .binding(0)
            .format(vk::Format::R32G32B32_SFLOAT)
            .offset(8),
    ];
    let vertex_input = vk::PipelineVertexInputStateCreateInfo::default()
        .vertex_binding_descriptions(&binding)
        .vertex_attribute_descriptions(&attributes);
    let input_assembly =
        vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
    let viewports = [vk::Viewport {
        x: 0.0,
        y: 0.0,
        width: extent.width as f32,
        height: extent.height as f32,
        min_depth: 0.0,
        max_depth: 1.0,
    }];
    let scissors = [vk::Rect2D { offset: vk::Offset2D { x: 0, y: 0 }, extent }];
    let viewport_state = vk::PipelineViewportStateCreateInfo::default()
        .viewports(&viewports)
        .scissors(&scissors);
    let rasterization = vk::PipelineRasterizationStateCreateInfo::default()
        .polygon_mode(vk::PolygonMode::FILL)
        .cull_mode(vk::CullModeFlags::NONE)
        .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
        .line_width(1.0);
    let multisample =
        vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
    let blend_attachments = [vk::PipelineColorBlendAttachmentState::default()
        .color_write_mask(vk::ColorComponentFlags::RGBA)];
    let color_blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend_attachments);
    let create_infos = [vk::GraphicsPipelineCreateInfo::default()
        .stages(&stages)
        .vertex_input_state(&vertex_input)
        .input_assembly_state(&input_assembly)
        .viewport_state(&viewport_state)
        .rasterization_state(&rasterization)
        .multisample_state(&multisample)
        .color_blend_state(&color_blend)
        .layout(layout)
        .render_pass(render_pass)
        .subpass(0)];
    // SAFETY: the create info and everything it points to are alive for the call.
    let pipelines = unsafe { device.create_graphics_pipelines(vk::PipelineCache::null(), &create_infos, None) }
        .map_err(|(_, e)| vk_err("vkCreateGraphicsPipelines", e))?;
    pipelines
        .first()
        .copied()
        .ok_or_else(|| "vkCreateGraphicsPipelines returned no pipeline".to_string())
}

/// A host-visible, coherent buffer for the vertices, mapped once and kept mapped.
fn create_host_buffer(instance: &Instance, device: &Device, pd: vk::PhysicalDevice) -> Result<(vk::Buffer, *mut u8), String> {
    let size = (VERTICES * VERTEX_SIZE) as u64;
    let info = vk::BufferCreateInfo::default()
        .size(size)
        .usage(vk::BufferUsageFlags::VERTEX_BUFFER)
        .sharing_mode(vk::SharingMode::EXCLUSIVE);
    // SAFETY: create info is alive for the call; the buffer is owned by the renderer.
    let buffer = unsafe { device.create_buffer(&info, None) }.map_err(|e| vk_err("vkCreateBuffer", e))?;
    // SAFETY: the buffer was just created on this device.
    let req = unsafe { device.get_buffer_memory_requirements(buffer) };
    let want = vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT;
    let type_index = memory_type(instance, pd, req.memory_type_bits, want)
        .ok_or_else(|| "no host-visible, coherent memory type for the vertex buffer".to_string())?;
    let alloc = vk::MemoryAllocateInfo::default()
        .allocation_size(req.size)
        .memory_type_index(type_index);
    // SAFETY: the allocation, bind and map calls use handles created above on the same device.
    unsafe {
        let memory = device.allocate_memory(&alloc, None).map_err(|e| vk_err("vkAllocateMemory", e))?;
        device
            .bind_buffer_memory(buffer, memory, 0)
            .map_err(|e| vk_err("vkBindBufferMemory", e))?;
        let ptr = device
            .map_memory(memory, 0, size, vk::MemoryMapFlags::empty())
            .map_err(|e| vk_err("vkMapMemory", e))?;
        Ok((buffer, ptr.cast()))
    }
}

impl Backend for Renderer {
    fn render(&mut self, time_s: f32) -> Result<(), String> {
        let f = self.frame;
        // SAFETY: fence handles were created on this device. The wait is bounded by TIMEOUT_NS.
        unsafe {
            self.device
                .wait_for_fences(&[self.in_flight[f]], true, TIMEOUT_NS)
                .map_err(|e| vk_err("wait for frame fence", e))?;
            self.device
                .reset_fences(&[self.in_flight[f]])
                .map_err(|e| vk_err("reset fence", e))?;
        }

        scene::build(time_s, &mut self.verts);
        let bytes = scene::as_bytes(&self.verts);
        // SAFETY: the fence wait above means the GPU no longer reads this slot's buffer. The mapping
        // holds VERTICES * VERTEX_SIZE bytes.
        unsafe { copy_nonoverlapping(bytes.as_ptr(), self.vb_ptrs[f], bytes.len()) };

        // SAFETY: the semaphore belongs to this device and is not in use (its frame fence has signalled).
        let (idx, _suboptimal) = unsafe {
            self.swapchain_loader.acquire_next_image(
                self.swapchain,
                TIMEOUT_NS,
                self.image_available[f],
                vk::Fence::null(),
            )
        }
        .map_err(|e| vk_err("vkAcquireNextImageKHR", e))?;
        let image = idx as usize;
        let cmd = self.cmd_bufs[f];
        let clear = [vk::ClearValue { color: vk::ClearColorValue { float32: CLEAR } }];
        let begin = vk::RenderPassBeginInfo::default()
            .render_pass(self.render_pass)
            .framebuffer(self.framebuffers[image])
            .render_area(vk::Rect2D { offset: vk::Offset2D { x: 0, y: 0 }, extent: self.extent })
            .clear_values(&clear);
        let wait = [self.image_available[f]];
        let wait_stages = [vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT];
        let cmds = [cmd];
        let signal = [self.render_finished[image]];
        let submit = vk::SubmitInfo::default()
            .wait_semaphores(&wait)
            .wait_dst_stage_mask(&wait_stages)
            .command_buffers(&cmds)
            .signal_semaphores(&signal);
        let swapchains = [self.swapchain];
        let indices = [idx];
        let present = vk::PresentInfoKHR::default()
            .wait_semaphores(&signal)
            .swapchains(&swapchains)
            .image_indices(&indices);
        let begin_info = vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);

        // SAFETY: all handles are owned by the renderer and were created on `self.device`. The frame
        // fence was waited on, so the command buffer and vertex buffer are free to reuse.
        unsafe {
            self.device
                .reset_command_buffer(cmd, vk::CommandBufferResetFlags::empty())
                .map_err(|e| vk_err("reset command buffer", e))?;
            self.device
                .begin_command_buffer(cmd, &begin_info)
                .map_err(|e| vk_err("vkBeginCommandBuffer", e))?;
            self.device
                .cmd_begin_render_pass(cmd, &begin, vk::SubpassContents::INLINE);
            self.device
                .cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, self.pipeline);
            self.device
                .cmd_bind_vertex_buffers(cmd, 0, &[self.vbs[f]], &[0]);
            self.device.cmd_draw(cmd, VERTICES as u32, 1, 0, 0);
            self.device.cmd_end_render_pass(cmd);
            self.device
                .end_command_buffer(cmd)
                .map_err(|e| vk_err("vkEndCommandBuffer", e))?;
            self.device
                .queue_submit(self.queue, &[submit], self.in_flight[f])
                .map_err(|e| vk_err("vkQueueSubmit", e))?;
            self.swapchain_loader
                .queue_present(self.queue, &present)
                .map_err(|e| vk_err("vkQueuePresentKHR", e))?;
        }
        self.frame = (f + 1) % FRAMES;
        Ok(())
    }
}
