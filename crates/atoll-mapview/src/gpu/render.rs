use std::cell::{Cell, RefCell};

use glam::Vec3;
use thiserror::Error;
use web_sys::HtmlCanvasElement;
use wgpu::util::DeviceExt;
use wgpu::{self as w, BufferUsages, ShaderStages, TextureUsages};

use super::{
    CELL, INDICES, Layout, QUAD, Translucent, UNIFORMS, UPLOAD_BYTES, View, packing, shader,
};
use crate::{
    atlas::{Atlas, AtlasError},
    tile::{Detail, Tile, TileId},
};

const DEPTH: w::TextureFormat = w::TextureFormat::Depth24Plus;
// Enough for the worst legal tile (250,000 translucent quads). Smaller tiles
// share the allowance. An unfinished reorder keeps the previous valid order.
const SORT_BYTES: usize = 6 << 20;

/// Failures that can be presented without exposing GPU diagnostics.
#[derive(Debug, Error)]
pub enum GpuError {
    /// Neither backend could initialize.
    #[error(
        "WebGPU and WebGL2 are unavailable. Enable graphics acceleration or use the marker list."
    )]
    Unavailable,
    /// The browser could not compile a pipeline.
    #[error("The browser could not prepare the terrain shaders.")]
    Pipeline,
    /// The browser released the canvas or device.
    #[error("The graphics context was lost. Reopen the viewer to reconnect.")]
    Lost,
}

/// One canvas, shared pipelines, and a depth target matching its drawing size.
pub struct Renderer {
    backend: &'static str,
    surface: w::Surface<'static>,
    config: w::SurfaceConfiguration,
    device: w::Device,
    queue: w::Queue,
    depth: w::TextureView,
    corners: w::Buffer,
    layout: w::BindGroupLayout,
    sampler: w::Sampler,
    originals: Originals,
    pipelines: [w::RenderPipeline; 4],
    redraw: bool,
}

// All tile bind groups reference the same image. Allocate a single dummy
// texel when this report uses only embedded sprites and offline swatches.
struct Originals {
    atlas: Option<Atlas>,
    texture: w::Texture,
    view: w::TextureView,
    sampler: w::Sampler,
    row: usize,
}

impl Originals {
    fn new(device: &w::Device, atlas: Option<Atlas>) -> Self {
        let size = atlas.as_ref().map_or([1; 2], |a| a.size.map(|n| n as u32));
        let texture = texture(
            device,
            size,
            w::TextureFormat::Rgba8Unorm,
            TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        );
        let view = texture.create_view(&Default::default());
        let sampler = device.create_sampler(&w::SamplerDescriptor {
            mag_filter: w::FilterMode::Linear,
            min_filter: w::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            atlas,
            texture,
            view,
            sampler,
            row: 0,
        }
    }
}

/// Resident resources for a single verified tile. Drop on eviction.
pub struct Mesh {
    id: TileId,
    center: Vec3,
    vertices: w::Buffer,
    indices: w::Buffer,
    uniforms: w::Buffer,
    group: w::BindGroup,
    ends: [u32; 3],
    cells: u32,
    faces: RefCell<Vec<Translucent>>,
    sorted: Cell<Option<Vec3>>,
}

/// An in-progress tile. Dropping it cancels upload and frees its resources.
pub struct Upload {
    mesh: Mesh,
    atlas: w::Texture,
    rectangles: Option<Vec<[u16; 4]>>,
    row: usize,
    face: usize,
    ready: bool,
}

impl Upload {
    /// Only complete meshes can become visible.
    pub fn finish(self) -> Option<Mesh> {
        self.ready.then_some(self.mesh)
    }
}

async fn device(adapter: &w::Adapter) -> Result<(w::Device, w::Queue), GpuError> {
    let descriptor = w::DeviceDescriptor {
        required_limits: w::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
        ..Default::default()
    };
    adapter
        .request_device(&descriptor)
        .await
        .map_err(|_| GpuError::Unavailable)
}

async fn context(
    canvas: HtmlCanvasElement,
) -> Result<(w::Surface<'static>, w::Adapter, w::Device, w::Queue), GpuError> {
    // Binding a canvas to one context type prevents using the other. Request
    // a WebGPU device first, leaving the canvas free if that request fails.
    let instance = w::util::new_instance_with_webgpu_detection(w::InstanceDescriptor {
        backends: w::Backends::BROWSER_WEBGPU | w::Backends::GL,
        ..w::InstanceDescriptor::new_without_display_handle()
    })
    .await;
    if let Ok(adapter) = instance.request_adapter(&Default::default()).await
        && adapter.get_info().backend == w::Backend::BrowserWebGpu
        && let Ok((device, queue)) = device(&adapter).await
        && let Ok(surface) = instance.create_surface(w::SurfaceTarget::Canvas(canvas.clone()))
    {
        return Ok((surface, adapter, device, queue));
    }
    let instance = w::Instance::new(w::InstanceDescriptor {
        backends: w::Backends::GL,
        ..w::InstanceDescriptor::new_without_display_handle()
    });
    let surface = instance
        .create_surface(w::SurfaceTarget::Canvas(canvas))
        .map_err(|_| GpuError::Unavailable)?;
    let adapter = instance
        .request_adapter(&w::RequestAdapterOptions {
            compatible_surface: Some(&surface),
            ..Default::default()
        })
        .await
        .map_err(|_| GpuError::Unavailable)?;
    let (device, queue) = device(&adapter).await?;
    Ok((surface, adapter, device, queue))
}

fn bindings(device: &w::Device) -> w::BindGroupLayout {
    let entry = |binding, visibility, ty| w::BindGroupLayoutEntry {
        binding,
        visibility,
        ty,
        count: None,
    };
    device.create_bind_group_layout(&w::BindGroupLayoutDescriptor {
        label: Some("Map tile"),
        entries: &[
            entry(
                0,
                ShaderStages::VERTEX_FRAGMENT,
                w::BindingType::Buffer {
                    ty: w::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: w::BufferSize::new(UNIFORMS as u64),
                },
            ),
            entry(
                1,
                ShaderStages::FRAGMENT,
                w::BindingType::Texture {
                    sample_type: w::TextureSampleType::Float { filterable: false },
                    view_dimension: w::TextureViewDimension::D2,
                    multisampled: false,
                },
            ),
            entry(
                2,
                ShaderStages::FRAGMENT,
                w::BindingType::Sampler(w::SamplerBindingType::NonFiltering),
            ),
            entry(
                3,
                ShaderStages::FRAGMENT,
                w::BindingType::Texture {
                    sample_type: w::TextureSampleType::Float { filterable: true },
                    view_dimension: w::TextureViewDimension::D2,
                    multisampled: false,
                },
            ),
            entry(
                4,
                ShaderStages::FRAGMENT,
                w::BindingType::Sampler(w::SamplerBindingType::Filtering),
            ),
        ],
    })
}

fn pipelines(
    device: &w::Device,
    group: &w::BindGroupLayout,
    format: w::TextureFormat,
) -> [w::RenderPipeline; 4] {
    let layout = device.create_pipeline_layout(&w::PipelineLayoutDescriptor {
        label: Some("Map terrain"),
        bind_group_layouts: &[Some(group)],
        immediate_size: 0,
    });
    let module = device.create_shader_module(w::ShaderModuleDescriptor {
        label: Some("Map terrain"),
        source: w::ShaderSource::Wgsl(shader::TERRAIN.into()),
    });
    let detail = w::VertexBufferLayout {
        array_stride: (QUAD / 4) as u64,
        step_mode: w::VertexStepMode::Vertex,
        attributes: &w::vertex_attr_array![0 => Float32x3, 1 => Float32x2, 2 => Unorm8x4, 3 => Uint16x4],
    };
    let cell = w::VertexBufferLayout {
        array_stride: CELL as u64,
        step_mode: w::VertexStepMode::Instance,
        attributes: &w::vertex_attr_array![1 => Uint16x2, 2 => Float32x4, 3 => Unorm8x4],
    };
    let corners = w::VertexBufferLayout {
        array_stride: 4,
        step_mode: w::VertexStepMode::Vertex,
        attributes: &w::vertex_attr_array![0 => Uint32],
    };
    let pipeline =
        |vertex, buffers: &[Option<w::VertexBufferLayout<'_>>], fragment, blend: bool| {
            device.create_render_pipeline(&w::RenderPipelineDescriptor {
                label: Some(fragment),
                layout: Some(&layout),
                vertex: w::VertexState {
                    module: &module,
                    entry_point: Some(vertex),
                    buffers,
                    compilation_options: Default::default(),
                },
                primitive: Default::default(),
                depth_stencil: Some(w::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(!blend),
                    depth_compare: Some(w::CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                fragment: Some(w::FragmentState {
                    module: &module,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets: &[Some(w::ColorTargetState {
                        format,
                        blend: blend.then_some(w::BlendState::ALPHA_BLENDING),
                        write_mask: w::ColorWrites::ALL,
                    })],
                }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
    let detail = &[Some(detail)];
    [
        pipeline("surface", &[Some(corners), Some(cell)], "opaque", false),
        pipeline("detail", detail, "opaque", false),
        pipeline("detail", detail, "cutout", false),
        pipeline("detail", detail, "translucent", true),
    ]
}

fn texture(
    device: &w::Device,
    [width, height]: [u32; 2],
    format: w::TextureFormat,
    usage: TextureUsages,
) -> w::Texture {
    device.create_texture(&w::TextureDescriptor {
        label: Some("Map texture"),
        size: w::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: w::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn depth(device: &w::Device, config: &w::SurfaceConfiguration) -> w::TextureView {
    texture(
        device,
        [config.width, config.height],
        DEPTH,
        TextureUsages::RENDER_ATTACHMENT,
    )
    .create_view(&Default::default())
}

impl Renderer {
    /// Prefer WebGPU and fall back to WebGL2 on the same canvas.
    pub async fn new(canvas: HtmlCanvasElement) -> Result<Self, GpuError> {
        let (width, height) = (canvas.width(), canvas.height());
        let (surface, adapter, device, queue) = context(canvas).await?;
        let limit = device.limits().max_texture_dimension_2d;
        let config = surface
            .get_default_config(&adapter, width.clamp(1, limit), height.clamp(1, limit))
            .ok_or(GpuError::Unavailable)?;
        let backend = if adapter.get_info().backend == w::Backend::Gl {
            "WebGL2"
        } else {
            "WebGPU"
        };
        let errors = device.push_error_scope(w::ErrorFilter::Validation);
        surface.configure(&device, &config);
        let depth = depth(&device, &config);
        let layout = bindings(&device);
        // WebGL2 instanced draws need an enabled per-vertex attribute with
        // divisor zero. All surface cells share this six-corner sequence.
        let mut data = Vec::with_capacity(INDICES);
        packing::indices(&mut data, 0);
        let corners = device.create_buffer_init(&w::util::BufferInitDescriptor {
            label: Some("Surface corners"),
            contents: &data,
            usage: BufferUsages::VERTEX,
        });
        let sampler = device.create_sampler(&Default::default());
        let originals = Originals::new(&device, None);
        let pipelines = pipelines(&device, &layout, config.format);
        if errors.pop().await.is_some() {
            return Err(GpuError::Pipeline);
        }
        Ok(Self {
            backend,
            surface,
            config,
            device,
            queue,
            depth,
            corners,
            layout,
            sampler,
            originals,
            pipelines,
            redraw: true,
        })
    }

    /// Backend name for the viewport status.
    pub fn backend(&self) -> &'static str {
        self.backend
    }

    /// Validate the single shared atlas before beginning any tile uploads.
    /// A renderer belongs to exactly one authorized report.
    pub fn begin_atlas(&mut self, digest: &str, data: &[u8]) -> Result<(), AtlasError> {
        if self.originals.atlas.is_some() {
            return Err(AtlasError::Format);
        }
        let atlas = Atlas::decode(digest, data)?;
        self.originals = Originals::new(&self.device, Some(atlas));
        Ok(())
    }

    /// Upload at most 2 MiB per frame. Finish this before streaming tiles.
    pub fn advance_atlas(&mut self) -> bool {
        let originals = &mut self.originals;
        let Some(atlas) = &mut originals.atlas else {
            return true;
        };
        let [width, height] = atlas.size;
        if originals.row == height {
            return true;
        }
        upload_rows(
            &self.queue,
            &originals.texture,
            &atlas.pixels,
            width,
            height,
            &mut originals.row,
        );
        self.queue.submit([]);
        if originals.row == height {
            atlas.pixels = Vec::new();
            self.redraw = true;
            return true;
        }
        false
    }

    /// Fully uploaded atlas for CPU picking and stream memory accounting.
    pub fn atlas(&self) -> Option<&Atlas> {
        self.originals
            .atlas
            .as_ref()
            .filter(|a| a.pixels.is_empty())
    }

    /// Retry after a temporarily unavailable frame or deferred depth sort.
    pub fn needs_redraw(&self) -> bool {
        self.redraw
    }

    /// Resize only when physical canvas dimensions change.
    pub fn resize(&mut self, width: u32, height: u32) {
        let limit = self.device.limits().max_texture_dimension_2d;
        let (width, height) = (width.clamp(1, limit), height.clamp(1, limit));
        if (width, height) != (self.config.width, self.config.height) {
            self.config.width = width;
            self.config.height = height;
            self.surface.configure(&self.device, &self.config);
            self.depth = depth(&self.device, &self.config);
        }
    }

    /// Allocate resources after admission by the viewer's geometry budget.
    pub fn begin(&self, tile: &Tile) -> Upload {
        let layout = Layout::new(tile);
        let buffer = |size: usize, usage| {
            self.device.create_buffer(&w::BufferDescriptor {
                label: Some("Map tile"),
                size: size.max(4) as u64,
                usage: usage | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let atlas = texture(
            &self.device,
            layout.atlas,
            w::TextureFormat::Rgba8Unorm,
            TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        );
        let uniforms = buffer(UNIFORMS, BufferUsages::UNIFORM);
        let view = atlas.create_view(&Default::default());
        let group = self.device.create_bind_group(&w::BindGroupDescriptor {
            label: Some("Map tile"),
            layout: &self.layout,
            entries: &[
                w::BindGroupEntry {
                    binding: 0,
                    resource: uniforms.as_entire_binding(),
                },
                w::BindGroupEntry {
                    binding: 1,
                    resource: w::BindingResource::TextureView(&view),
                },
                w::BindGroupEntry {
                    binding: 2,
                    resource: w::BindingResource::Sampler(&self.sampler),
                },
                w::BindGroupEntry {
                    binding: 3,
                    resource: w::BindingResource::TextureView(&self.originals.view),
                },
                w::BindGroupEntry {
                    binding: 4,
                    resource: w::BindingResource::Sampler(&self.originals.sampler),
                },
            ],
        });
        let mut end = 0;
        let ends = match tile {
            Tile::Detail(d) => d.passes.each_ref().map(|faces| {
                end += faces.len() as u32 * 6;
                end
            }),
            Tile::Surface(_) => [0; 3],
        };
        let mesh = Mesh {
            id: tile.id(),
            center: match tile {
                Tile::Detail(d) => d.bounds.map_or(Vec3::ZERO, |[min, max]| {
                    (Vec3::from(min) + Vec3::from(max)) * 0.5
                }),
                Tile::Surface(_) => Vec3::ZERO,
            },
            vertices: buffer(layout.vertices, BufferUsages::VERTEX),
            indices: buffer(layout.indices, BufferUsages::INDEX),
            uniforms,
            group,
            ends,
            cells: if matches!(tile, Tile::Surface(_)) {
                (layout.vertices / CELL) as u32
            } else {
                0
            },
            faces: RefCell::new(Vec::with_capacity(layout.translucent)),
            sorted: Cell::new(None),
        };
        Upload {
            mesh,
            atlas,
            rectangles: match tile {
                Tile::Detail(d) => self.atlas().map(|atlas| packing::rectangles(d, atlas)),
                Tile::Surface(_) => None,
            },
            row: 0,
            face: 0,
            ready: false,
        }
    }

    /// Advance the same tile by at most 2 MiB of uploads. Call once per frame.
    /// Returns true only when the entire tile is ready to draw.
    pub fn advance(&self, upload: &mut Upload, tile: &Tile) -> bool {
        if upload.ready || upload.mesh.id != tile.id() {
            return upload.ready;
        }
        upload.ready = match tile {
            Tile::Surface(surface) => {
                let mut data = Vec::with_capacity(upload.mesh.cells as usize * CELL);
                packing::cells(surface, &mut data, self.atlas().is_some());
                if !data.is_empty() {
                    self.queue.write_buffer(&upload.mesh.vertices, 0, &data);
                }
                true
            }
            Tile::Detail(detail) => upload.detail(&self.queue, detail),
        };
        // WebGL queues staging writes until submission. Flush incomplete
        // batches even if no already-visible tile needs a redraw this frame.
        if !upload.ready {
            self.queue.submit([]);
        }
        upload.ready
    }

    /// Draw uploaded meshes. Each mask marks direct children already covering
    /// part of this tile, with bit `z * side + x` (8×8 at level 1, else 2×2).
    pub fn draw(&mut self, view: View, tiles: &[(&Mesh, u64)]) -> Result<(), GpuError> {
        use w::CurrentSurfaceTexture as Frame;
        self.redraw = true;
        let frame = match self.surface.get_current_texture() {
            Frame::Success(f) | Frame::Suboptimal(f) => f,
            Frame::Timeout | Frame::Occluded => return Ok(()),
            Frame::Outdated => {
                self.surface.configure(&self.device, &self.config);
                return Ok(());
            }
            Frame::Lost | Frame::Validation => return Err(GpuError::Lost),
        };
        self.redraw = false;
        let srgb = self.config.format.has_srgb_suffix();
        let real = self.atlas().is_some();
        let axis =
            Vec3::new(view.matrix[0][2], view.matrix[1][2], view.matrix[2][2]).normalize_or_zero();
        let mut transparent = Vec::new();
        let mut allowance = SORT_BYTES;
        for &(mesh, mask) in tiles {
            let origin = mesh.id.origin();
            let data = packing::uniforms(view, origin, mesh.id.level, mask, srgb, real);
            self.queue.write_buffer(&mesh.uniforms, 0, &data);
            if mesh.ends[2] > mesh.ends[1] {
                self.redraw |= !mesh.order(&self.queue, axis, &mut allowance);
                let center = glam::DVec3::from(origin) - glam::DVec3::from(view.eye)
                    + mesh.center.as_dvec3();
                transparent.push((mesh, center.dot(axis.as_dvec3())));
            }
        }
        transparent.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));
        let color = frame.texture.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let [r, g, b] = packing::sky(view, real).map(|value| {
            let c = f64::from(value);
            if srgb {
                ((c + 0.055) / 1.055).powf(2.4)
            } else {
                c
            }
        });
        {
            let mut pass = encoder.begin_render_pass(&w::RenderPassDescriptor {
                label: Some("Map"),
                color_attachments: &[Some(w::RenderPassColorAttachment {
                    view: &color,
                    depth_slice: None,
                    resolve_target: None,
                    ops: w::Operations {
                        load: w::LoadOp::Clear(w::Color { r, g, b, a: 1. }),
                        store: w::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(w::RenderPassDepthStencilAttachment {
                    view: &self.depth,
                    stencil_ops: None,
                    depth_ops: Some(w::Operations {
                        load: w::LoadOp::Clear(1.),
                        store: w::StoreOp::Discard,
                    }),
                }),
                ..Default::default()
            });
            pass.set_pipeline(&self.pipelines[0]);
            pass.set_vertex_buffer(0, self.corners.slice(..));
            for &(mesh, _) in tiles {
                if mesh.cells > 0 {
                    pass.set_bind_group(0, &mesh.group, &[]);
                    pass.set_vertex_buffer(1, mesh.vertices.slice(..));
                    pass.draw(0..6, 0..mesh.cells);
                }
            }
            for i in 0..2 {
                pass.set_pipeline(&self.pipelines[i + 1]);
                for &(mesh, _) in tiles {
                    mesh.draw(&mut pass, i);
                }
            }
            pass.set_pipeline(&self.pipelines[3]);
            for (mesh, _) in transparent {
                mesh.draw(&mut pass, 2);
            }
        }
        self.queue.submit([encoder.finish()]);
        self.queue.present(frame);
        Ok(())
    }
}

fn upload_rows(
    queue: &w::Queue,
    texture: &w::Texture,
    pixels: &[u8],
    width: usize,
    height: usize,
    row: &mut usize,
) {
    let stride = width * 4;
    let rows = (UPLOAD_BYTES / stride).min(height - *row);
    let mut target = texture.as_image_copy();
    target.origin.y = *row as u32;
    queue.write_texture(
        target,
        &pixels[*row * stride..(*row + rows) * stride],
        w::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(stride as u32),
            rows_per_image: None,
        },
        w::Extent3d {
            width: width as u32,
            height: rows as u32,
            depth_or_array_layers: 1,
        },
    );
    *row += rows;
}

impl Upload {
    fn detail(&mut self, queue: &w::Queue, tile: &Detail) -> bool {
        if !tile.atlas.is_empty() && self.row < usize::from(tile.size[1]) {
            let [width, height] = tile.size.map(usize::from);
            upload_rows(
                queue,
                &self.atlas,
                &tile.atlas,
                width,
                height,
                &mut self.row,
            );
            return false;
        }
        let count = self.mesh.ends[2] as usize / 6;
        let chunk = (count - self.face).min(UPLOAD_BYTES / (QUAD + INDICES));
        if chunk == 0 {
            return true;
        }
        let (vertices, indices) = packing::batch(
            tile,
            self.face,
            chunk,
            self.mesh.faces.get_mut(),
            self.rectangles.as_deref(),
        );
        queue.write_buffer(&self.mesh.vertices, (self.face * QUAD) as u64, &vertices);
        queue.write_buffer(&self.mesh.indices, (self.face * INDICES) as u64, &indices);
        self.face += chunk;
        self.face == count
    }
}

impl Mesh {
    fn order(&self, queue: &w::Queue, axis: Vec3, allowance: &mut usize) -> bool {
        // Translation adds a constant to all view depths, so only a new
        // viewing direction requires sorting or rewriting these indices.
        if self.sorted.get() == Some(axis) {
            return true;
        }
        let mut faces = self.faces.borrow_mut();
        let bytes = faces.len() * INDICES;
        if bytes > *allowance {
            return false;
        }
        *allowance -= bytes;
        self.sorted.set(Some(axis));
        packing::sort(&mut faces, axis);
        let mut offset = u64::from(self.ends[1]) * 4;
        for chunk in faces.chunks(UPLOAD_BYTES / INDICES) {
            let mut data = Vec::with_capacity(chunk.len() * INDICES);
            for f in chunk {
                packing::indices(&mut data, f.first);
            }
            queue.write_buffer(&self.indices, offset, &data);
            offset += data.len() as u64;
        }
        true
    }

    fn draw(&self, pass: &mut w::RenderPass<'_>, index: usize) {
        let start = if index == 0 { 0 } else { self.ends[index - 1] };
        let end = self.ends[index];
        if start == end {
            return;
        }
        pass.set_bind_group(0, &self.group, &[]);
        pass.set_vertex_buffer(0, self.vertices.slice(..));
        pass.set_index_buffer(self.indices.slice(..), w::IndexFormat::Uint32);
        pass.draw_indexed(start..end, 0, 0..1);
    }
}
