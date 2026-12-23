//! Single-pass WGSL shader for the 320x180 immersive album background.

use crate::visuals::blur::{IMMERSIVE_HEIGHT, IMMERSIVE_WIDTH};
use crate::visuals::state::Layer;
use iced::advanced::image::Id;
use iced::widget::image::Handle;
use iced::widget::shader::{self, Viewport};
use iced::{Color, Rectangle, mouse, wgpu};

const TEX_ASPECT: f32 = IMMERSIVE_WIDTH as f32 / IMMERSIVE_HEIGHT as f32;
const EXPECTED_BYTES: usize = (IMMERSIVE_WIDTH * IMMERSIVE_HEIGHT * 4) as usize;

/// Shader program rendering the immersive ambient canvas with crossfade, brightness, and dither.
#[derive(Debug, Clone)]
pub struct ImmersiveProgram {
  pub from: Option<Handle>,
  pub to: Option<Handle>,
  pub mix_t: f32,
  pub brightness: f32,
  pub fallback: Color,
}

impl ImmersiveProgram {
  /// Builds the shader program from the current [`Layer`] state.
  #[must_use]
  pub fn from_layer(layer: &Layer, brightness: f32, fallback: Color) -> Self {
    match &layer.fade {
      Some(fade) => Self {
        from: fade.from.clone(),
        to: layer.current.clone(),
        mix_t: fade.progress.clamp(0.0, 1.0),
        brightness,
        fallback,
      },
      None => Self {
        from: None,
        to: layer.current.clone(),
        mix_t: 1.0,
        brightness,
        fallback,
      },
    }
  }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
  fallback: [f32; 4],
  area: [f32; 4],
  params: [f32; 4],
}

impl std::fmt::Debug for Uniforms {
  fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    formatter.write_str("ImmersiveUniforms")
  }
}

/// Draw primitive carrying the layer handles and shader parameters for one frame.
#[derive(Debug)]
pub struct ImmersivePrimitive {
  from: Option<Handle>,
  to: Option<Handle>,
  mix_t: f32,
  brightness: f32,
  fallback: Color,
}

impl ImmersivePrimitive {
  fn build_uniforms(
    &self,
    width: f32,
    height: f32,
    is_srgb: bool,
    has_from: bool,
    has_to: bool,
  ) -> Uniforms {
    Uniforms {
      fallback: [self.fallback.r, self.fallback.g, self.fallback.b, 1.0],
      area: [
        width.max(1.0),
        height.max(1.0),
        TEX_ASPECT,
        if is_srgb { 1.0 } else { 0.0 },
      ],
      params: [
        self.mix_t.clamp(0.0, 1.0),
        self.brightness.max(0.0),
        if has_from { 1.0 } else { 0.0 },
        if has_to { 1.0 } else { 0.0 },
      ],
    }
  }
}

impl<Message> shader::Program<Message> for ImmersiveProgram {
  type State = ();
  type Primitive = ImmersivePrimitive;

  fn draw(&self, _state: &(), _cursor: mouse::Cursor, _bounds: Rectangle) -> ImmersivePrimitive {
    ImmersivePrimitive {
      from: self.from.clone(),
      to: self.to.clone(),
      mix_t: self.mix_t,
      brightness: self.brightness,
      fallback: self.fallback,
    }
  }
}

/// Persistent GPU resources for the immersive background shader (two 320x180 textures + uniforms).
pub struct ImmersivePipeline {
  pipeline: wgpu::RenderPipeline,
  buffer: wgpu::Buffer,
  tex_from: wgpu::Texture,
  tex_to: wgpu::Texture,
  bind_group: wgpu::BindGroup,
  uploaded_from: Option<Id>,
  uploaded_to: Option<Id>,
  is_srgb: bool,
}

fn create_slot_texture(device: &wgpu::Device, label: &str) -> wgpu::Texture {
  device.create_texture(&wgpu::TextureDescriptor {
    label: Some(label),
    size: wgpu::Extent3d {
      width: IMMERSIVE_WIDTH,
      height: IMMERSIVE_HEIGHT,
      depth_or_array_layers: 1,
    },
    mip_level_count: 1,
    sample_count: 1,
    dimension: wgpu::TextureDimension::D2,
    format: wgpu::TextureFormat::Rgba8Unorm,
    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
    view_formats: &[],
  })
}

fn upload_slot(
  queue: &wgpu::Queue,
  texture: &wgpu::Texture,
  uploaded_id: &mut Option<Id>,
  handle: Option<&Handle>,
) -> bool {
  let Some(handle) = handle else {
    return false;
  };
  let id = handle.id();
  let Handle::Rgba {
    width,
    height,
    pixels,
    ..
  } = handle
  else {
    return false;
  };
  if *width != IMMERSIVE_WIDTH || *height != IMMERSIVE_HEIGHT || pixels.len() != EXPECTED_BYTES {
    return false;
  }
  if *uploaded_id != Some(id) {
    queue.write_texture(
      wgpu::TexelCopyTextureInfo {
        texture,
        mip_level: 0,
        origin: wgpu::Origin3d::ZERO,
        aspect: wgpu::TextureAspect::All,
      },
      pixels,
      wgpu::TexelCopyBufferLayout {
        offset: 0,
        bytes_per_row: Some(IMMERSIVE_WIDTH * 4),
        rows_per_image: Some(IMMERSIVE_HEIGHT),
      },
      wgpu::Extent3d {
        width: IMMERSIVE_WIDTH,
        height: IMMERSIVE_HEIGHT,
        depth_or_array_layers: 1,
      },
    );
    *uploaded_id = Some(id);
  }
  true
}

impl shader::Pipeline for ImmersivePipeline {
  fn new(device: &wgpu::Device, _queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
      label: Some("immersive"),
      source: wgpu::ShaderSource::Wgsl(include_str!("immersive.wgsl").into()),
    });
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
      label: Some("immersive"),
      entries: &[
        wgpu::BindGroupLayoutEntry {
          binding: 0,
          visibility: wgpu::ShaderStages::FRAGMENT,
          ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<Uniforms>() as u64),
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
          ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
          },
          count: None,
        },
        wgpu::BindGroupLayoutEntry {
          binding: 3,
          visibility: wgpu::ShaderStages::FRAGMENT,
          ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
          count: None,
        },
      ],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
      label: Some("immersive"),
      bind_group_layouts: &[&layout],
      push_constant_ranges: &[],
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
      label: Some("immersive"),
      layout: Some(&pipeline_layout),
      vertex: wgpu::VertexState {
        module: &module,
        entry_point: Some("vs"),
        buffers: &[],
        compilation_options: wgpu::PipelineCompilationOptions::default(),
      },
      primitive: wgpu::PrimitiveState::default(),
      depth_stencil: None,
      multisample: wgpu::MultisampleState::default(),
      fragment: Some(wgpu::FragmentState {
        module: &module,
        entry_point: Some("fs"),
        targets: &[Some(wgpu::ColorTargetState {
          format,
          blend: Some(wgpu::BlendState::REPLACE),
          write_mask: wgpu::ColorWrites::ALL,
        })],
        compilation_options: wgpu::PipelineCompilationOptions::default(),
      }),
      multiview: None,
      cache: None,
    });
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
      label: Some("immersive"),
      size: std::mem::size_of::<Uniforms>() as u64,
      usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
      mapped_at_creation: false,
    });
    let tex_from = create_slot_texture(device, "immersive_from");
    let tex_to = create_slot_texture(device, "immersive_to");
    let view_from = tex_from.create_view(&wgpu::TextureViewDescriptor::default());
    let view_to = tex_to.create_view(&wgpu::TextureViewDescriptor::default());
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
      label: Some("immersive_sampler"),
      address_mode_u: wgpu::AddressMode::ClampToEdge,
      address_mode_v: wgpu::AddressMode::ClampToEdge,
      address_mode_w: wgpu::AddressMode::ClampToEdge,
      mag_filter: wgpu::FilterMode::Linear,
      min_filter: wgpu::FilterMode::Linear,
      mipmap_filter: wgpu::FilterMode::Nearest,
      ..Default::default()
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
      label: Some("immersive"),
      layout: &layout,
      entries: &[
        wgpu::BindGroupEntry {
          binding: 0,
          resource: buffer.as_entire_binding(),
        },
        wgpu::BindGroupEntry {
          binding: 1,
          resource: wgpu::BindingResource::TextureView(&view_from),
        },
        wgpu::BindGroupEntry {
          binding: 2,
          resource: wgpu::BindingResource::TextureView(&view_to),
        },
        wgpu::BindGroupEntry {
          binding: 3,
          resource: wgpu::BindingResource::Sampler(&sampler),
        },
      ],
    });
    Self {
      pipeline,
      buffer,
      tex_from,
      tex_to,
      bind_group,
      uploaded_from: None,
      uploaded_to: None,
      is_srgb: format.is_srgb(),
    }
  }
}

impl shader::Primitive for ImmersivePrimitive {
  type Pipeline = ImmersivePipeline;

  fn prepare(
    &self,
    pipeline: &mut ImmersivePipeline,
    _device: &wgpu::Device,
    queue: &wgpu::Queue,
    bounds: &Rectangle,
    viewport: &Viewport,
  ) {
    let scale = viewport.scale_factor();
    let has_from = upload_slot(
      queue,
      &pipeline.tex_from,
      &mut pipeline.uploaded_from,
      self.from.as_ref(),
    );
    let has_to = upload_slot(
      queue,
      &pipeline.tex_to,
      &mut pipeline.uploaded_to,
      self.to.as_ref(),
    );
    let uniforms = self.build_uniforms(
      bounds.width * scale,
      bounds.height * scale,
      pipeline.is_srgb,
      has_from,
      has_to,
    );
    queue.write_buffer(&pipeline.buffer, 0, bytemuck::bytes_of(&uniforms));
  }

  fn draw(&self, pipeline: &ImmersivePipeline, render_pass: &mut wgpu::RenderPass<'_>) -> bool {
    render_pass.set_pipeline(&pipeline.pipeline);
    render_pass.set_bind_group(0, &pipeline.bind_group, &[]);
    render_pass.draw(0..3, 0..1);
    true
  }
}

/// CPU mirror of WGSL `cover_uv` for unit tests.
#[cfg(test)]
fn cover_uv(u: f32, v: f32, width: f32, height: f32, tex_aspect: f32) -> (f32, f32) {
  let view_aspect = width / height.max(1.0);
  if view_aspect > tex_aspect {
    let scale_y = tex_aspect / view_aspect.max(1e-4);
    (u, (v - 0.5) * scale_y + 0.5)
  } else {
    let scale_x = view_aspect / tex_aspect.max(1e-4);
    ((u - 0.5) * scale_x + 0.5, v)
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::visuals::state::{LayerRole, Target};
  use std::time::{Duration, Instant};

  fn dummy_handle() -> Handle {
    Handle::from_rgba(IMMERSIVE_WIDTH, IMMERSIVE_HEIGHT, vec![255; EXPECTED_BYTES])
  }

  #[test]
  fn cover_uv_preserves_16_9_and_crops_ultrawide_or_portrait() {
    let exact = cover_uv(0.25, 0.75, 1920.0, 1080.0, TEX_ASPECT);
    assert!((exact.0 - 0.25).abs() < 1e-5 && (exact.1 - 0.75).abs() < 1e-5);

    // Ultrawide (32:9): crops vertically around 0.5
    let wide = cover_uv(0.0, 0.0, 3840.0, 1080.0, TEX_ASPECT);
    assert_eq!(wide.0, 0.0);
    assert!((wide.1 - 0.25).abs() < 1e-5);

    // Portrait compact window (1:2): crops horizontally around 0.5
    let tall = cover_uv(0.0, 0.0, 400.0, 800.0, TEX_ASPECT);
    assert!(tall.0 > 0.3 && tall.0 < 0.4);
    assert_eq!(tall.1, 0.0);
  }

  #[test]
  fn program_from_layer_packs_uniforms_across_all_fade_states() {
    let fallback = Color::from_rgb8(18, 20, 24);
    let mut layer = Layer::default();
    let t0 = Instant::now();

    // None / None -> steady fallback
    let p_empty = ImmersiveProgram::from_layer(&layer, 0.55, fallback);
    assert!(p_empty.from.is_none() && p_empty.to.is_none());
    assert_eq!(p_empty.mix_t, 1.0);
    let u_empty = ImmersivePrimitive {
      from: p_empty.from,
      to: p_empty.to,
      mix_t: p_empty.mix_t,
      brightness: p_empty.brightness,
      fallback: p_empty.fallback,
    }
    .build_uniforms(1280.0, 720.0, true, false, false);
    assert_eq!(u_empty.area[3], 1.0);
    assert_eq!(u_empty.params, [1.0, 0.55, 0.0, 0.0]);

    // None -> Some (fade-in from fallback)
    let h1 = dummy_handle();
    layer.update(LayerRole::ImmersiveBackground, Target::Ready(h1), t0);
    let p_in = ImmersiveProgram::from_layer(&layer, 0.6, fallback);
    assert!(p_in.from.is_none() && p_in.to.is_some());
    assert_eq!(p_in.mix_t, 0.0);

    // Steady Some
    layer.update(
      LayerRole::ImmersiveBackground,
      Target::Pending,
      t0 + Duration::from_millis(1050),
    );
    let p_steady = ImmersiveProgram::from_layer(&layer, 0.6, fallback);
    assert!(p_steady.from.is_none() && p_steady.to.is_some());
    assert_eq!(p_steady.mix_t, 1.0);

    // Some -> Some (crossfade)
    let h2 = dummy_handle();
    layer.update(
      LayerRole::ImmersiveBackground,
      Target::Ready(h2),
      t0 + Duration::from_millis(1150),
    );
    let p_cross = ImmersiveProgram::from_layer(&layer, 0.7, fallback);
    assert!(p_cross.from.is_some() && p_cross.to.is_some());
    let u_cross = ImmersivePrimitive {
      from: p_cross.from,
      to: p_cross.to,
      mix_t: 0.4,
      brightness: p_cross.brightness,
      fallback: p_cross.fallback,
    }
    .build_uniforms(1280.0, 720.0, false, true, true);
    assert_eq!(u_cross.area[3], 0.0);
    assert_eq!(u_cross.params, [0.4, 0.7, 1.0, 1.0]);

    // Some -> None (fade-out to fallback)
    layer.update(
      LayerRole::ImmersiveBackground,
      Target::Empty,
      t0 + Duration::from_millis(2200),
    );
    let p_out = ImmersiveProgram::from_layer(&layer, 0.7, fallback);
    assert!(p_out.from.is_some() && p_out.to.is_none());
  }
}
