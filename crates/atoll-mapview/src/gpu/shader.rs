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

@vertex
fn detail(@location(0) p: vec3f, @location(1) uv: vec2f,
          @location(2) tint: vec4f, @location(3) rect: vec4u) -> Corner {
    return project(p, uv, tint, vec4f(rect));
}

// Each instance covers exactly one occupied surface sample. Corner heights
// come from the neighboring samples, including the shared east/south apron.
@vertex
fn surface(@location(0) corner: u32, @location(1) cell: vec2u,
           @location(2) heights: vec4f, @location(3) color: vec4f) -> Corner {
    let x = select(0., 1., corner >= 2u);
    let z = select(0., 1., corner == 1u || corner == 2u);
    let xz = (vec2f(cell) + vec2f(x, z)) * scene.grid.x;
    return project(vec3f(xz.x, heights[corner], xz.y), vec2f(0.), color, vec4f(0.));
}

fn shade(v: Corner) -> vec4f {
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
    if v.rect.z > 0. {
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
