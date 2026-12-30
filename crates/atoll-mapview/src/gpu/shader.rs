//! One shader for both browser backends. All resources are WebGL2-compatible.

pub(super) const TERRAIN: &str = r#"
struct Scene {
    matrix: mat4x4f,
    offset_clip: vec4f,
    sky_fog: vec4f,
    grid: vec4f,
    mask: vec4u,
}
@group(0) @binding(0) var<uniform> scene: Scene;
@group(0) @binding(1) var atlas: texture_2d<f32>;
@group(0) @binding(2) var pixels: sampler;
@group(0) @binding(3) var originals: texture_2d<f32>;
@group(0) @binding(4) var filtered: sampler;

struct Corner {
    @builtin(position) projected: vec4f,
    @location(0) local: vec3f,
    @location(1) uv: vec2f,
    @location(2) color: vec4f,
    @location(3) @interpolate(flat) rect: vec4f,
}

fn project(p: vec3f, uv: vec2f, color: vec4f, rect: vec4f) -> Corner {
    let relative = p + scene.offset_clip.xyz;
    return Corner(scene.matrix * vec4f(relative, 1.), p, uv, color, rect);
}

// Real-mode vertices keep sky and lamp levels in the alpha byte. Match the
// CPU camera before interpolation. A negative mode selects legacy colors.
fn lit(color: vec4f, alpha: f32) -> vec4f {
    if scene.grid.w < 0. {
        return color;
    }
    let packed = u32(round(color.a * 255.));
    let sky = f32(packed >> 4u) / 15.;
    let lamp = f32(packed & 15u) / 15.;
    let night = scene.grid.w > 0.;
    let moon = select(vec3f(1.), vec3f(0.28, 0.35, 0.54), night);
    let ambient = select(vec3f(0.64, 0.63, 0.63), vec3f(0.23, 0.25, 0.32), night);
    let daylight = sky * sky * moon;
    let warm = lamp * vec3f(1.12, 0.94, 0.72);
    let light = ambient + (vec3f(1.) - ambient) * (daylight + warm * (vec3f(1.) - daylight));
    return vec4f(color.rgb * light, alpha);
}

@vertex
fn detail(@location(0) p: vec3f, @location(1) uv: vec2f,
          @location(2) tint: vec4f, @location(3) rect: vec4u) -> Corner {
    let alpha = select(1., f32(rect.x) / 255., rect.z == 0u);
    return project(p, uv, lit(tint, alpha), vec4f(rect));
}

// Each instance covers exactly one occupied surface sample. Corner heights
// come from the neighboring samples, including the shared east/south apron.
@vertex
fn surface(@location(0) corner: u32, @location(1) cell: vec2u,
           @location(2) heights: vec4f, @location(3) color: vec4f) -> Corner {
    let x = select(0., 1., corner >= 2u);
    let z = select(0., 1., corner == 1u || corner == 2u);
    let xz = (vec2f(cell) + vec2f(x, z)) * scene.grid.x;
    return project(vec3f(xz.x, heights[corner], xz.y), vec2f(0.), lit(color, 1.), vec4f(0.));
}

// Each sprite owns a stack of isolated reduced images beside its full-size
// pixels. Clamp to the outer texel centers of this level, never the atlas.
fn mip(origin: vec2f, size: vec2f, uv: vec2f, level: f32, dimensions: vec2f) -> vec4f {
    let factor = f32(1u << u32(level));
    let extent = max(vec2f(1.), floor(size / factor));
    var offset = origin;
    if level > 0. {
        offset += vec2f(size.x, size.y - floor(2. * size.y / factor));
    }
    let p = clamp(uv * extent, vec2f(0.5), extent - vec2f(0.5));
    return textureSampleLevel(originals, filtered, (offset + p) / dimensions, 0.);
}

fn original(rect: vec4f, coords: vec2f, footprint: f32) -> vec4f {
    let origin = rect.xy - vec2f(32768., 0.);
    let dimensions = vec2f(textureDimensions(originals, 0));
    var size = rect.zw;
    var uv = fract(coords);
    if size.x > size.y {
        size = size.yx;
        uv = uv.yx;
    }
    var texel: vec4f;
    if footprint <= 1. {
        let center = origin + min(floor(uv * size), size - vec2f(1.)) + vec2f(0.5);
        texel = textureSampleLevel(originals, filtered, center / dimensions, 0.);
    } else {
        let last = floor(log2(size.y) + 0.0001);
        let level = min(last, 0.5 * log2(footprint));
        let low = floor(level);
        let a = mip(origin, size, uv, low, dimensions);
        let b = mip(origin, size, uv, min(last, low + 1.), dimensions);
        texel = mix(a, b, fract(level));
    }
    // The shared image was premultiplied for filtering. The render passes
    // expect straight alpha, exactly like the embedded project atlas.
    return vec4f(texel.rgb / max(texel.a, 1. / 255.), texel.a);
}

fn shade(v: Corner) -> vec4f {
    // Derivatives must be taken before discard and before sprite-local wrap.
    let dx = dpdx(v.uv) * v.rect.zw;
    let dy = dpdy(v.uv) * v.rect.zw;
    if v.local.y > scene.offset_clip.w {
        discard;
    }
    // A detail child covers one eighth of each level-one axis. All higher
    // levels split in two. Hide cells only after the child has been uploaded.
    let side = scene.grid.y;
    if side > 0. {
        let scale = side / (256. * scene.grid.x);
        let cell = vec2u(clamp(floor(v.local.xz * scale), vec2f(0.), vec2f(side - 1.)));
        let bit = cell.y * u32(side) + cell.x;
        let word = select(scene.mask.x, scene.mask.y, bit >= 32u);
        if (word & (1u << (bit & 31u))) != 0u {
            discard;
        }
    }
    var color = v.color;
    if v.rect.x >= 32768. {
        color *= original(v.rect, v.uv, max(dot(dx, dx), dot(dy, dy)));
    } else if v.rect.z > 0. {
        let dimensions = vec2f(textureDimensions(atlas, 0));
        let uv = (v.rect.xy + fract(v.uv) * v.rect.zw) / dimensions;
        color *= textureSampleLevel(atlas, pixels, uv, 0.);
    }
    // Orthographic plans use an elevated eye. Fog should never obscure them.
    let distance = length(v.local + scene.offset_clip.xyz);
    let fade = smoothstep(0.52, 1., distance / scene.sky_fog.w);
    let fog = select(fade, 0., scene.matrix[3][3] > 0.);
    var rgb = mix(color.rgb, scene.sky_fog.rgb, fog);
    if scene.grid.z > 0. {
        // An sRGB framebuffer performs its own transfer on output.
        rgb = select(pow((rgb + vec3f(0.055)) / 1.055, vec3f(2.4)),
                     rgb / 12.92, rgb <= vec3f(0.04045));
    }
    return vec4f(rgb, color.a);
}

@fragment
fn opaque(v: Corner) -> @location(0) vec4f {
    return vec4f(shade(v).rgb, 1.);
}
@fragment
fn cutout(v: Corner) -> @location(0) vec4f {
    let color = shade(v);
    // A swatch has mean coverage, not per-texel alpha. Keep sparse vanilla
    // sprites visible without making entirely empty sprites selectable.
    if color.a == 0. || (v.rect.z > 0. && color.a < 0.5) { discard; }
    return vec4f(color.rgb, 1.);
}
@fragment
fn translucent(v: Corner) -> @location(0) vec4f {
    return shade(v);
}
"#;

#[cfg(test)]
mod tests {
    use naga::back::glsl;
    use naga::valid::{Capabilities, ValidationFlags, Validator};

    #[test]
    fn validates_and_translates_all_passes_to_webgl2() -> Result<(), Box<dyn std::error::Error>> {
        let module = naga::front::wgsl::parse_str(super::TERRAIN)?;
        let info =
            Validator::new(ValidationFlags::all(), Capabilities::empty()).validate(&module)?;
        let options = glsl::Options {
            version: glsl::Version::Embedded {
                version: 300,
                is_webgl: true,
            },
            ..Default::default()
        };
        assert_eq!(module.entry_points.len(), 5);
        for entry in &module.entry_points {
            let pipeline = glsl::PipelineOptions {
                shader_stage: entry.stage,
                entry_point: entry.name.clone(),
                multiview: None,
            };
            let mut source = String::new();
            glsl::Writer::new(
                &mut source,
                &module,
                &info,
                &options,
                &pipeline,
                naga::proc::BoundsCheckPolicies::default(),
            )?
            .write()?;
            assert!(source.starts_with("#version 300 es"));
        }
        Ok(())
    }
}
