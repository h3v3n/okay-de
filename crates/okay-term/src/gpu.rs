//! wgpu surface + the instanced rounded-rect pipeline (`quad.wgsl`) + background image.

use bytemuck::{Pod, Zeroable};
use std::{path::Path, sync::Arc};
use winit::window::Window;

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Quad {
    pub rect: [f32; 4],
    pub color: [f32; 4],
    /// radius, softness, mode (0 fill, 1 image, 2 ring), ring width
    pub params: [f32; 4],
    pub uv: [f32; 4],
}

impl Quad {
    pub fn fill(x: f32, y: f32, w: f32, h: f32, color: [f32; 4], radius: f32) -> Self {
        Self { rect: [x, y, w, h], color, params: [radius, 0.0, 0.0, 0.0], uv: [0.0; 4] }
    }

    pub fn soft(x: f32, y: f32, w: f32, h: f32, color: [f32; 4], radius: f32, softness: f32) -> Self {
        Self { rect: [x, y, w, h], color, params: [radius, softness, 0.0, 0.0], uv: [0.0; 4] }
    }

    pub fn ring(x: f32, y: f32, w: f32, h: f32, color: [f32; 4], radius: f32, width: f32) -> Self {
        Self { rect: [x, y, w, h], color, params: [radius, 0.0, 2.0, width], uv: [0.0; 4] }
    }

    pub fn image(x: f32, y: f32, w: f32, h: f32, uv: [f32; 4], alpha: f32) -> Self {
        Self { rect: [x, y, w, h], color: [1.0, 1.0, 1.0, alpha], params: [0.0, 0.0, 1.0, 0.0], uv }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Globals {
    screen: [f32; 2],
    srgb_target: f32,
    _pad: f32,
}

pub struct Gpu {
    pub instance: wgpu::Instance,
    pub surface: wgpu::Surface<'static>,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub config: wgpu::SurfaceConfiguration,
    /// The surface composites with alpha (translucent background possible).
    pub transparent: bool,
    pub srgb: bool,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    globals: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    instances: wgpu::Buffer,
    instance_cap: u64,
    /// Background image size (when loaded).
    pub image_size: Option<(u32, u32)>,
}

fn make_texture(device: &wgpu::Device, queue: &wgpu::Queue, w: u32, h: u32, rgba: &[u8]) -> wgpu::Texture {
    let size = wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 };
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("okay-term image"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture: &tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        rgba,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4 * w), rows_per_image: Some(h) },
        size,
    );
    tex
}

impl Gpu {
    pub async fn new(window: Arc<Window>, display: Box<dyn wgpu::wgt::WgpuHasDisplayHandle>) -> anyhow::Result<Self> {
        let size = window.inner_size();
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(display));
        let surface = instance.create_surface(window.clone())?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                ..Default::default()
            })
            .await?;
        let (device, queue) = adapter.request_device(&wgpu::DeviceDescriptor::default()).await?;

        let caps = surface.get_capabilities(&adapter);
        // Prefer a non-sRGB format: colours are authored in sRGB and blended as such,
        // like every other toolkit on the desktop.
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| matches!(f, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm))
            .unwrap_or(caps.formats[0]);
        let alpha_mode = if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::PreMultiplied) {
            wgpu::CompositeAlphaMode::PreMultiplied
        } else {
            caps.alpha_modes[0]
        };
        let transparent = alpha_mode == wgpu::CompositeAlphaMode::PreMultiplied;
        // COPY_SRC lets the debug snapshot (OKAY_TERM_SNAPSHOT) read frames back.
        let usage = if caps.usages.contains(wgpu::TextureUsages::COPY_SRC) {
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC
        } else {
            wgpu::TextureUsages::RENDER_ATTACHMENT
        };
        let config = wgpu::SurfaceConfiguration {
            usage,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&device, &config);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("okay-term quad"),
            source: wgpu::ShaderSource::Wgsl(include_str!("quad.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("okay-term quad bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("okay-term quad layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let attrs = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4];
        let premul = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("okay-term quad pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Quad>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &attrs,
                })],
            },
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState { color: premul, alpha: premul }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("okay-term sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("okay-term globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let white = make_texture(&device, &queue, 1, 1, &[255, 255, 255, 255]);
        let bind_group = Self::bind(&device, &layout, &globals, &white, &sampler);
        let instance_cap = 4096;
        let instances = Self::instance_buffer(&device, instance_cap);
        Ok(Self {
            instance,
            surface,
            device,
            queue,
            srgb: config.format.is_srgb(),
            config,
            transparent,
            pipeline,
            layout,
            sampler,
            globals,
            bind_group,
            instances,
            instance_cap,
            image_size: None,
        })
    }

    fn bind(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        globals: &wgpu::Buffer,
        tex: &wgpu::Texture,
        sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("okay-term quad bg"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
            ],
        })
    }

    fn instance_buffer(device: &wgpu::Device, cap: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("okay-term quads"),
            size: cap * std::mem::size_of::<Quad>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    /// Loads (or clears, with `None`) the background image. Returns an error message
    /// when the file can't be decoded.
    pub fn set_image(&mut self, path: Option<&Path>) -> Result<(), String> {
        let decoded = match path {
            None => None,
            Some(p) => {
                let img = image::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
                // Keep the texture within GPU limits and memory-friendly.
                let max = self.device.limits().max_texture_dimension_2d.min(4096);
                let img = if img.width() > max || img.height() > max {
                    img.resize(max, max, image::imageops::FilterType::Triangle)
                } else {
                    img
                };
                Some(img.to_rgba8())
            }
        };
        let tex = match &decoded {
            Some(rgba) => make_texture(&self.device, &self.queue, rgba.width(), rgba.height(), rgba.as_raw()),
            None => make_texture(&self.device, &self.queue, 1, 1, &[255, 255, 255, 255]),
        };
        self.image_size = decoded.as_ref().map(|i| (i.width(), i.height()));
        self.bind_group = Self::bind(&self.device, &self.layout, &self.globals, &tex, &self.sampler);
        Ok(())
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        self.config.width = w.max(1);
        self.config.height = h.max(1);
        self.surface.configure(&self.device, &self.config);
    }

    /// Uploads all quads of the frame (call once, before the render pass).
    pub fn upload(&mut self, quads: &[Quad]) {
        if quads.len() as u64 > self.instance_cap {
            self.instance_cap = (quads.len() as u64).next_power_of_two();
            self.instances = Self::instance_buffer(&self.device, self.instance_cap);
        }
        let g = Globals {
            screen: [self.config.width as f32, self.config.height as f32],
            srgb_target: if self.srgb { 1.0 } else { 0.0 },
            _pad: 0.0,
        };
        self.queue.write_buffer(&self.globals, 0, bytemuck::bytes_of(&g));
        if !quads.is_empty() {
            self.queue.write_buffer(&self.instances, 0, bytemuck::cast_slice(quads));
        }
    }

    /// Draws `range` of the uploaded quads.
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, range: std::ops::Range<u32>) {
        if range.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_vertex_buffer(0, self.instances.slice(..));
        pass.draw(0..4, range);
    }

    /// Copies `tex` (the frame about to be presented) into a PNG (debug aid).
    pub fn snapshot(&self, encoder: &mut wgpu::CommandEncoder, tex: &wgpu::Texture) -> Option<(wgpu::Buffer, u32, u32, u32)> {
        if !self.config.usage.contains(wgpu::TextureUsages::COPY_SRC) {
            return None;
        }
        let (w, h) = (self.config.width, self.config.height);
        let stride = (w * 4).div_ceil(256) * 256;
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("okay-term snapshot"),
            size: (stride * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(stride), rows_per_image: Some(h) } },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        Some((buf, stride, w, h))
    }

    /// Finishes a snapshot started with [`Gpu::snapshot`] after the submit.
    pub fn save_snapshot(&self, (buf, stride, w, h): (wgpu::Buffer, u32, u32, u32), path: &Path) -> anyhow::Result<()> {
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv()??;
        let data = slice.get_mapped_range().map_err(|e| anyhow::anyhow!("{e:?}"))?;
        let bgra = matches!(self.config.format, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb);
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for row in 0..h {
            let line = &data[(row * stride) as usize..(row * stride + w * 4) as usize];
            for px in line.chunks_exact(4) {
                let (r, g, b, a) = if bgra { (px[2], px[1], px[0], px[3]) } else { (px[0], px[1], px[2], px[3]) };
                // Un-premultiply for a regular PNG.
                let un = |c: u8| if a == 0 { 0 } else { ((c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8 };
                rgba.extend_from_slice(&[un(r), un(g), un(b), a]);
            }
        }
        drop(data);
        image::save_buffer(path, &rgba, w, h, image::ExtendedColorType::Rgba8)?;
        Ok(())
    }
}
