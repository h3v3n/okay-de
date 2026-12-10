use std::cell::RefCell;
use std::collections::HashMap;

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{texture::TextureRenderElement, Id, Kind},
            gles::{
                element::TextureShaderElement, GlesRenderer, GlesTexProgram, GlesTexture, Uniform,
                UniformName, UniformType,
            },
            utils::{draw_render_elements, DamageSnapshot},
            Bind, Color32F, Frame, Offscreen, Renderer,
        },
    },
    output::Output,
    utils::{Buffer as BufferCoord, Logical, Physical, Point, Rectangle, Scale, Size, Transform},
};

use crate::render::OkayRenderElements;

const KAWASE_DOWN_FRAG: &str = r#"
//_DEFINES
precision mediump float;
varying vec2 v_coords;
uniform float alpha;
uniform vec2 u_halfpixel;
uniform float u_offset;
#ifdef EXTERNAL
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif

void main() {
    vec2 uv = v_coords;
    vec2 hp = u_halfpixel * u_offset;
    vec4 sum = texture2D(tex, clamp(uv, vec2(0.001), vec2(0.999))) * 4.0;
    sum += texture2D(tex, clamp(uv - hp, vec2(0.001), vec2(0.999)));
    sum += texture2D(tex, clamp(uv + hp, vec2(0.001), vec2(0.999)));
    sum += texture2D(tex, clamp(uv + vec2(hp.x, -hp.y), vec2(0.001), vec2(0.999)));
    sum += texture2D(tex, clamp(uv - vec2(hp.x, -hp.y), vec2(0.001), vec2(0.999)));
    gl_FragColor = (sum / 8.0) * alpha;
}
"#;

const KAWASE_UP_FRAG: &str = r#"
//_DEFINES
precision mediump float;
varying vec2 v_coords;
uniform float alpha;
uniform vec2 u_halfpixel;
uniform float u_offset;
#ifdef EXTERNAL
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif

void main() {
    vec2 uv = v_coords;
    vec2 hp = u_halfpixel * u_offset;
    vec4 sum = texture2D(tex, clamp(uv + vec2(-hp.x * 2.0, 0.0), vec2(0.001), vec2(0.999)));
    sum += texture2D(tex, clamp(uv + vec2(-hp.x, hp.y), vec2(0.001), vec2(0.999))) * 2.0;
    sum += texture2D(tex, clamp(uv + vec2(0.0, hp.y * 2.0), vec2(0.001), vec2(0.999)));
    sum += texture2D(tex, clamp(uv + vec2(hp.x, hp.y), vec2(0.001), vec2(0.999))) * 2.0;
    sum += texture2D(tex, clamp(uv + vec2(hp.x * 2.0, 0.0), vec2(0.001), vec2(0.999)));
    sum += texture2D(tex, clamp(uv + vec2(hp.x, -hp.y), vec2(0.001), vec2(0.999))) * 2.0;
    sum += texture2D(tex, clamp(uv + vec2(0.0, -hp.y * 2.0), vec2(0.001), vec2(0.999)));
    sum += texture2D(tex, clamp(uv + vec2(-hp.x, -hp.y), vec2(0.001), vec2(0.999))) * 2.0;
    gl_FragColor = (sum / 12.0) * alpha;
}
"#;

const FROSTED_COMPOSITE_FRAG: &str = r#"
//_DEFINES
precision mediump float;
varying vec2 v_coords;
uniform float alpha;
uniform vec2 u_pos;
uniform vec2 u_size;
uniform vec2 u_out_size;
uniform vec2 u_texel_step;
uniform float u_radius;
uniform vec3 u_tint;
uniform float u_tint_alpha;
uniform float u_edge_alpha;
uniform float u_squircle;
uniform float u_sheen;
#ifdef EXTERNAL
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif

float sdRoundedBox(vec2 p, vec2 b, float r) {
    vec2 q = abs(p) - b + vec2(r);
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
}

// Approximate signed distance (px) to a superellipse |x|^5 + |y|^5 = 1 (Apple-style squircle).
float sdSquircle(vec2 p, vec2 b) {
    vec2 q = abs(p) / max(b, vec2(1.0));
    float f = pow(pow(q.x, 5.0) + pow(q.y, 5.0), 0.2);
    return (f - 1.0) * min(b.x, b.y);
}

void main() {
    vec2 local_uv = clamp(v_coords, vec2(0.0), vec2(1.0));
    vec2 px = local_uv * u_size;
    float d = u_squircle > 0.5
        ? sdSquircle(px - u_size * 0.5, u_size * 0.5)
        : sdRoundedBox(px - u_size * 0.5, u_size * 0.5, u_radius);
    float mask = 1.0 - smoothstep(-0.75, 0.75, d);
    if (mask <= 0.001) {
        discard;
    }

    vec2 screen_uv = clamp((u_pos + local_uv * u_size) / max(u_out_size, vec2(1.0)), vec2(0.001), vec2(0.999));

    // Additional 9-tap tent smoothing over the Dual-Kawase blurred texture
    vec3 blur_sum = texture2D(tex, screen_uv).rgb * 4.0;
    blur_sum += texture2D(tex, clamp(screen_uv + vec2(-u_texel_step.x, 0.0), vec2(0.001), vec2(0.999))).rgb * 2.0;
    blur_sum += texture2D(tex, clamp(screen_uv + vec2( u_texel_step.x, 0.0), vec2(0.001), vec2(0.999))).rgb * 2.0;
    blur_sum += texture2D(tex, clamp(screen_uv + vec2(0.0, -u_texel_step.y), vec2(0.001), vec2(0.999))).rgb * 2.0;
    blur_sum += texture2D(tex, clamp(screen_uv + vec2(0.0,  u_texel_step.y), vec2(0.001), vec2(0.999))).rgb * 2.0;
    blur_sum += texture2D(tex, clamp(screen_uv + vec2(-u_texel_step.x, -u_texel_step.y), vec2(0.001), vec2(0.999))).rgb;
    blur_sum += texture2D(tex, clamp(screen_uv + vec2( u_texel_step.x, -u_texel_step.y), vec2(0.001), vec2(0.999))).rgb;
    blur_sum += texture2D(tex, clamp(screen_uv + vec2(-u_texel_step.x,  u_texel_step.y), vec2(0.001), vec2(0.999))).rgb;
    blur_sum += texture2D(tex, clamp(screen_uv + vec2( u_texel_step.x,  u_texel_step.y), vec2(0.001), vec2(0.999))).rgb;
    vec3 blurred_color = blur_sum / 16.0;

    // Lighter frosted glass tint so background colors & shapes show through cleanly
    vec3 col = mix(blurred_color, u_tint, u_tint_alpha);

    // Soft top-down specular sheen (glass tiles), then a crisp 1px bright border on the SDF perimeter
    col = mix(col, vec3(1.0), u_sheen * (1.0 - local_uv.y) * (1.0 - local_uv.y));
    float edge = (1.0 - smoothstep(0.0, 1.05, abs(d + 0.5))) * u_edge_alpha;
    col = mix(col, vec3(1.0), edge);

    gl_FragColor = vec4(col * mask * alpha, mask * alpha);
}
"#;

struct BlurShaders {
    down: GlesTexProgram,
    up: GlesTexProgram,
    composite: GlesTexProgram,
}

struct BlurPyramid {
    full_size: Size<i32, Physical>,
    half_size: Size<i32, Physical>,
    quarter_size: Size<i32, Physical>,
    eighth_size: Size<i32, Physical>,
    tex_full: GlesTexture,
    tex_half_a: GlesTexture,
    tex_half_b: GlesTexture,
    tex_quarter_a: GlesTexture,
    tex_quarter_b: GlesTexture,
    tex_eighth_a: GlesTexture,
}

struct OutputBlurState {
    phys_size: Size<i32, Physical>,
    logical_size: Size<i32, Logical>,
    pyramid: Option<BlurPyramid>,
    blurred_tex: Option<GlesTexture>,
}

impl OutputBlurState {
    fn new(phys_size: Size<i32, Physical>, logical_size: Size<i32, Logical>) -> Self {
        Self {
            phys_size,
            logical_size,
            pyramid: None,
            blurred_tex: None,
        }
    }
}

/// Blurred *desktop backdrop* (wallpaper + background layer-shell surfaces only) of one output.
/// Desktop icon glass tiles sample this instead of the full scene blur, so an icon's own pixels
/// (or a neighbour's) never bleed into its tile through transparent cut-outs.
struct DesktopBackdropState {
    key: u64,
    phys_size: Size<i32, Physical>,
    logical_size: Size<i32, Logical>,
    pyramid: Option<BlurPyramid>,
    blurred_tex: Option<GlesTexture>,
    captured_at: std::time::Instant,
}

thread_local! {
    static BLUR_SHADERS: RefCell<Option<BlurShaders>> = const { RefCell::new(None) };
    static BLUR_STATE: RefCell<HashMap<String, OutputBlurState>> = RefCell::new(HashMap::new());
    static DESKTOP_BACKDROP: RefCell<HashMap<String, DesktopBackdropState>> = RefCell::new(HashMap::new());
}

fn ensure_shaders(renderer: &mut GlesRenderer) -> Option<(GlesTexProgram, GlesTexProgram, GlesTexProgram)> {
    BLUR_SHADERS.with(|cell| {
        let mut borrow = cell.borrow_mut();
        if borrow.is_none() {
            let down = match renderer.compile_custom_texture_shader(
                KAWASE_DOWN_FRAG,
                &[
                    UniformName::new("u_halfpixel", UniformType::_2f),
                    UniformName::new("u_offset", UniformType::_1f),
                ],
            ) {
                Ok(p) => p,
                Err(err) => {
                    tracing::error!(?err, "Failed to compile KAWASE_DOWN_FRAG");
                    return None;
                }
            };
            let up = match renderer.compile_custom_texture_shader(
                KAWASE_UP_FRAG,
                &[
                    UniformName::new("u_halfpixel", UniformType::_2f),
                    UniformName::new("u_offset", UniformType::_1f),
                ],
            ) {
                Ok(p) => p,
                Err(err) => {
                    tracing::error!(?err, "Failed to compile KAWASE_UP_FRAG");
                    return None;
                }
            };
            let composite = match renderer.compile_custom_texture_shader(
                FROSTED_COMPOSITE_FRAG,
                &[
                    UniformName::new("u_pos", UniformType::_2f),
                    UniformName::new("u_size", UniformType::_2f),
                    UniformName::new("u_out_size", UniformType::_2f),
                    UniformName::new("u_texel_step", UniformType::_2f),
                    UniformName::new("u_radius", UniformType::_1f),
                    UniformName::new("u_tint", UniformType::_3f),
                    UniformName::new("u_tint_alpha", UniformType::_1f),
                    UniformName::new("u_edge_alpha", UniformType::_1f),
                    UniformName::new("u_squircle", UniformType::_1f),
                    UniformName::new("u_sheen", UniformType::_1f),
                ],
            ) {
                Ok(p) => p,
                Err(err) => {
                    tracing::error!(?err, "Failed to compile FROSTED_COMPOSITE_FRAG");
                    return None;
                }
            };
            *borrow = Some(BlurShaders { down, up, composite });
        }
        borrow
            .as_ref()
            .map(|s| (s.down.clone(), s.up.clone(), s.composite.clone()))
    })
}

fn create_offscreen(renderer: &mut GlesRenderer, size: Size<i32, Physical>) -> Option<GlesTexture> {
    let buf_size: Size<i32, BufferCoord> = (size.w.max(1), size.h.max(1)).into();
    match <GlesRenderer as Offscreen<GlesTexture>>::create_buffer(renderer, Fourcc::Abgr8888, buf_size) {
        Ok(t) => Some(t),
        Err(err) => {
            tracing::error!(?err, ?buf_size, "Failed to create offscreen blur FBO texture");
            None
        }
    }
}

fn create_pyramid(renderer: &mut GlesRenderer, phys_size: Size<i32, Physical>) -> Option<BlurPyramid> {
    let full_size: Size<i32, Physical> = (phys_size.w.max(1), phys_size.h.max(1)).into();
    let half_size: Size<i32, Physical> = ((phys_size.w / 2).max(1), (phys_size.h / 2).max(1)).into();
    let quarter_size: Size<i32, Physical> = ((phys_size.w / 4).max(1), (phys_size.h / 4).max(1)).into();
    let eighth_size: Size<i32, Physical> = ((phys_size.w / 8).max(1), (phys_size.h / 8).max(1)).into();

    Some(BlurPyramid {
        full_size,
        half_size,
        quarter_size,
        eighth_size,
        tex_full: create_offscreen(renderer, full_size)?,
        tex_half_a: create_offscreen(renderer, half_size)?,
        tex_half_b: create_offscreen(renderer, half_size)?,
        tex_quarter_a: create_offscreen(renderer, quarter_size)?,
        tex_quarter_b: create_offscreen(renderer, quarter_size)?,
        tex_eighth_a: create_offscreen(renderer, eighth_size)?,
    })
}

fn blit_kawase(
    renderer: &mut GlesRenderer,
    src_tex: &GlesTexture,
    src_size: Size<i32, Physical>,
    dst_tex: &mut GlesTexture,
    dst_size: Size<i32, Physical>,
    program: GlesTexProgram,
    offset: f32,
) -> Option<()> {
    let src_rect: Rectangle<f64, Logical> =
        Rectangle::from_size(Size::from((src_size.w.max(1) as f64, src_size.h.max(1) as f64)));
    let tex_elem = TextureRenderElement::from_texture_with_damage(
        Id::new(),
        renderer.context_id(),
        Point::<f64, Physical>::from((0.0, 0.0)),
        src_tex.clone(),
        1,
        Transform::Normal,
        Some(1.0),
        Some(src_rect),
        Some(Size::<i32, Logical>::from((dst_size.w, dst_size.h))),
        None,
        DamageSnapshot::empty(),
        Kind::Unspecified,
    );
    let shader_elem = OkayRenderElements::TexShader(TextureShaderElement::new(
        tex_elem,
        program,
        vec![
            Uniform::new(
                "u_halfpixel",
                [
                    0.5 / src_size.w.max(1) as f32,
                    0.5 / src_size.h.max(1) as f32,
                ],
            ),
            Uniform::new("u_offset", offset),
        ],
    ));

    let mut target = renderer.bind(dst_tex).ok()?;
    let mut frame = renderer
        .render(&mut target, dst_size, Transform::Normal)
        .ok()?;
    let dmg = Rectangle::from_size(dst_size);
    let _ = frame.clear(Color32F::TRANSPARENT, &[dmg]);
    let _ = draw_render_elements(&mut frame, Scale::from(1.0), &[shader_elem], &[dmg]);
    let _ = frame.finish().ok()?;
    Some(())
}

fn run_dual_kawase_passes(
    renderer: &mut GlesRenderer,
    pyramid: &mut BlurPyramid,
    down_prog: &GlesTexProgram,
    up_prog: &GlesTexProgram,
    capture_elements: &[OkayRenderElements],
    scale: Scale<f64>,
    clear_color: Color32F,
) -> Option<()> {
    // 1. Capture background scene at exact 1:1 output physical resolution & scale
    //    so every window/icon Physical location matches the FBO 1:1 with zero shift.
    {
        let mut target = renderer.bind(&mut pyramid.tex_full).ok()?;
        let mut frame = renderer
            .render(&mut target, pyramid.full_size, Transform::Normal)
            .ok()?;
        let dmg = Rectangle::from_size(pyramid.full_size);
        let _ = frame.clear(clear_color, &[dmg]);
        let _ = draw_render_elements(&mut frame, scale, capture_elements, &[dmg]);
        let _ = frame.finish().ok()?;
    }

    // 2. Multi-pass Downsample (1/1 -> 1/2 -> 1/4 -> 1/8)
    blit_kawase(
        renderer,
        &pyramid.tex_full,
        pyramid.full_size,
        &mut pyramid.tex_half_a,
        pyramid.half_size,
        down_prog.clone(),
        1.25,
    )?;
    blit_kawase(
        renderer,
        &pyramid.tex_half_a,
        pyramid.half_size,
        &mut pyramid.tex_quarter_a,
        pyramid.quarter_size,
        down_prog.clone(),
        1.5,
    )?;
    blit_kawase(
        renderer,
        &pyramid.tex_quarter_a,
        pyramid.quarter_size,
        &mut pyramid.tex_eighth_a,
        pyramid.eighth_size,
        down_prog.clone(),
        1.75,
    )?;

    // 3. Multi-pass Upsample (1/8 -> 1/4 -> 1/2)
    blit_kawase(
        renderer,
        &pyramid.tex_eighth_a,
        pyramid.eighth_size,
        &mut pyramid.tex_quarter_b,
        pyramid.quarter_size,
        up_prog.clone(),
        1.75,
    )?;
    blit_kawase(
        renderer,
        &pyramid.tex_quarter_b,
        pyramid.quarter_size,
        &mut pyramid.tex_half_b,
        pyramid.half_size,
        up_prog.clone(),
        1.5,
    )?;

    Some(())
}

/// Captures `bg_elements` at full 1:1 output scale into an offscreen FBO and runs
/// the 7-pass Dual-Kawase blur unconditionally on every frame.
pub fn update_output_blur(
    renderer: &mut GlesRenderer,
    output: &Output,
    scale: Scale<f64>,
    bg_elements: &[OkayRenderElements],
    clear_color: Color32F,
) {
    let Some(mode) = output.current_mode() else {
        return;
    };
    let phys_size = mode.size;
    if phys_size.w <= 0 || phys_size.h <= 0 {
        return;
    }
    let logical_size: Size<i32, Logical> = phys_size.to_f64().to_logical(scale).to_i32_round();
    if logical_size.w <= 0 || logical_size.h <= 0 {
        return;
    }

    let Some((down_prog, up_prog, _)) = ensure_shaders(renderer) else {
        return;
    };

    let out_name = output.name();
    BLUR_STATE.with(|cell| {
        let mut map = cell.borrow_mut();
        let entry = map
            .entry(out_name)
            .or_insert_with(|| OutputBlurState::new(phys_size, logical_size));

        if entry.phys_size != phys_size || entry.logical_size != logical_size {
            entry.phys_size = phys_size;
            entry.logical_size = logical_size;
            entry.pyramid = None;
            entry.blurred_tex = None;
        }

        if entry.pyramid.is_none() {
            entry.pyramid = create_pyramid(renderer, phys_size);
        }
        let Some(pyramid) = entry.pyramid.as_mut() else {
            return;
        };

        if run_dual_kawase_passes(
            renderer,
            pyramid,
            &down_prog,
            &up_prog,
            bg_elements,
            scale,
            clear_color,
        )
        .is_some()
        {
            entry.blurred_tex = Some(pyramid.tex_half_b.clone());
        } else {
            tracing::error!("Dual-Kawase blur pass failed for output");
        }
    });
}

/// Returns a frosted-glass backdrop element for `rect` sampling the blurred FBO texture,
/// clipped with an SDF rounded-rect mask, uniform tint (`vec3(0.10, 0.12, 0.18), 0.45`),
/// anti-banding grain, and a subtle 1px bright edge.
#[allow(clippy::too_many_arguments)]
pub fn blur_panel_element(
    renderer: &mut GlesRenderer,
    output: &Output,
    scale: Scale<f64>,
    _key: &'static str,
    rect: Rectangle<i32, Logical>,
    radius: f32,
    tint_rgb: [u8; 3],
    tint_alpha: f32,
    edge_alpha: f32,
    alpha: f32,
) -> Option<OkayRenderElements> {
    if rect.size.w <= 0 || rect.size.h <= 0 || alpha <= 0.005 {
        return None;
    }

    let Some((_, _, composite_prog)) = ensure_shaders(renderer) else {
        return None;
    };

    let out_name = output.name();
    let (tex, half_size, out_logical) = BLUR_STATE.with(|cell| {
        let map = cell.borrow();
        let entry = map.get(&out_name)?;
        let half_size = entry.pyramid.as_ref()?.half_size;
        Some((entry.blurred_tex.clone()?, half_size, entry.logical_size))
    })?;

    if out_logical.w <= 0 || out_logical.h <= 0 {
        return None;
    }

    let src_rect: Rectangle<f64, Logical> = Rectangle::from_size(Size::from((
        half_size.w.max(1) as f64,
        half_size.h.max(1) as f64,
    )));
    let phys_loc: Point<f64, Physical> = rect.loc.to_f64().to_physical(scale);
    let tex_elem = TextureRenderElement::from_texture_with_damage(
        Id::new(),
        renderer.context_id(),
        phys_loc,
        tex,
        1,
        Transform::Normal,
        Some(alpha),
        Some(src_rect),
        Some(rect.size),
        None,
        DamageSnapshot::empty(),
        Kind::Unspecified,
    );

    let texel_step = [
        1.0 / half_size.w.max(1) as f32,
        1.0 / half_size.h.max(1) as f32,
    ];

    let tint = [
        tint_rgb[0] as f32 / 255.0,
        tint_rgb[1] as f32 / 255.0,
        tint_rgb[2] as f32 / 255.0,
    ];

    Some(OkayRenderElements::TexShader(TextureShaderElement::new(
        tex_elem,
        composite_prog,
        vec![
            Uniform::new("u_pos", [rect.loc.x as f32, rect.loc.y as f32]),
            Uniform::new("u_size", [rect.size.w as f32, rect.size.h as f32]),
            Uniform::new(
                "u_out_size",
                [out_logical.w as f32, out_logical.h as f32],
            ),
            Uniform::new("u_texel_step", texel_step),
            Uniform::new("u_radius", radius),
            Uniform::new("u_tint", tint),
            Uniform::new("u_tint_alpha", tint_alpha),
            Uniform::new("u_edge_alpha", edge_alpha),
            Uniform::new("u_squircle", 0.0f32),
            Uniform::new("u_sheen", 0.0f32),
        ],
    )))
}

/// Re-blurs the desktop backdrop of `output` when `key` (wallpaper revision + background layer
/// set) or the output size changed, or — if `live` (animated background layers present) — at
/// most every 500 ms. Static wallpapers are blurred exactly once.
pub fn update_desktop_backdrop(
    renderer: &mut GlesRenderer,
    output: &Output,
    scale: Scale<f64>,
    backdrop_elements: &[OkayRenderElements],
    key: u64,
    live: bool,
    clear_color: Color32F,
) {
    let Some(mode) = output.current_mode() else {
        return;
    };
    let phys_size = mode.size;
    let logical_size: Size<i32, Logical> = phys_size.to_f64().to_logical(scale).to_i32_round();
    if phys_size.w <= 0 || phys_size.h <= 0 || logical_size.w <= 0 || logical_size.h <= 0 {
        return;
    }
    let Some((down_prog, up_prog, _)) = ensure_shaders(renderer) else {
        return;
    };
    let out_name = output.name();
    DESKTOP_BACKDROP.with(|cell| {
        let mut map = cell.borrow_mut();
        let stale = match map.get(&out_name) {
            Some(st) => {
                st.key != key
                    || st.phys_size != phys_size
                    || st.blurred_tex.is_none()
                    || (live && st.captured_at.elapsed() >= std::time::Duration::from_millis(500))
            }
            None => true,
        };
        if !stale {
            return;
        }
        let entry = map.entry(out_name).or_insert_with(|| DesktopBackdropState {
            key,
            phys_size,
            logical_size,
            pyramid: None,
            blurred_tex: None,
            captured_at: std::time::Instant::now(),
        });
        if entry.phys_size != phys_size || entry.pyramid.is_none() {
            entry.pyramid = create_pyramid(renderer, phys_size);
        }
        entry.key = key;
        entry.phys_size = phys_size;
        entry.logical_size = logical_size;
        entry.captured_at = std::time::Instant::now();
        let Some(pyramid) = entry.pyramid.as_mut() else {
            return;
        };
        if run_dual_kawase_passes(renderer, pyramid, &down_prog, &up_prog, backdrop_elements, scale, clear_color).is_some() {
            entry.blurred_tex = Some(pyramid.tex_half_b.clone());
        } else {
            entry.blurred_tex = None;
            tracing::error!("Desktop backdrop blur pass failed for output");
        }
    });
}

/// Frosted squircle glass tile for a desktop icon at `rect` (output-local logical), sampling the
/// blurred desktop backdrop from [`update_desktop_backdrop`].
#[allow(clippy::too_many_arguments)]
pub fn desktop_tile_element(
    renderer: &mut GlesRenderer,
    output: &Output,
    scale: Scale<f64>,
    rect: Rectangle<i32, Logical>,
    tint_rgb: [u8; 3],
    tint_alpha: f32,
    edge_alpha: f32,
    alpha: f32,
) -> Option<OkayRenderElements> {
    let radius = rect.size.w.min(rect.size.h) as f32 * 0.25;
    backdrop_shape_element(renderer, output, scale, rect, radius, true, 0.10, tint_rgb, tint_alpha, edge_alpha, alpha)
}

/// Frosted wallpaper behind a translucent window (rounded rectangle, no tint/sheen —
/// the client draws its own tint). Uses the cached desktop backdrop blur.
pub fn window_backdrop_element(
    renderer: &mut GlesRenderer,
    output: &Output,
    scale: Scale<f64>,
    rect: Rectangle<i32, Logical>,
    radius: f32,
    alpha: f32,
) -> Option<OkayRenderElements> {
    backdrop_shape_element(renderer, output, scale, rect, radius, false, 0.0, [0, 0, 0], 0.0, 0.0, alpha)
}

/// Whether okay-term asks for blur-behind (`[background] mode = "blur"`, the default),
/// read from its config with a 1 s mtime-checked cache.
pub fn okay_term_wants_blur() -> bool {
    use std::time::{Instant, SystemTime};
    thread_local! {
        static CACHE: RefCell<(Option<Instant>, Option<SystemTime>, bool)> = const { RefCell::new((None, None, true)) };
    }
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.0.is_some_and(|t| t.elapsed().as_millis() < 1000) {
            return c.2;
        }
        c.0 = Some(Instant::now());
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|d| !d.is_empty())
            .map(std::path::PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")));
        let Some(path) = base.map(|b| b.join("okay-term/config.toml")) else { return c.2 };
        let mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if mtime == c.1 && mtime.is_some() {
            return c.2;
        }
        c.1 = mtime;
        c.2 = match std::fs::read_to_string(&path) {
            Ok(text) => {
                let mut section = String::new();
                let mut mode = None;
                for line in text.lines() {
                    let line = line.split('#').next().unwrap_or("").trim();
                    if line.starts_with('[') {
                        section = line.trim_matches(['[', ']']).trim().to_string();
                    } else if section == "background" {
                        if let Some((k, v)) = line.split_once('=') {
                            if k.trim() == "mode" {
                                mode = Some(v.trim().trim_matches('"').to_string());
                            }
                        }
                    }
                }
                mode.map(|m| m == "blur").unwrap_or(true)
            }
            Err(_) => true,
        };
        c.2
    })
}

#[allow(clippy::too_many_arguments)]
fn backdrop_shape_element(
    renderer: &mut GlesRenderer,
    output: &Output,
    scale: Scale<f64>,
    rect: Rectangle<i32, Logical>,
    radius: f32,
    squircle: bool,
    sheen: f32,
    tint_rgb: [u8; 3],
    tint_alpha: f32,
    edge_alpha: f32,
    alpha: f32,
) -> Option<OkayRenderElements> {
    if rect.size.w <= 0 || rect.size.h <= 0 || alpha <= 0.005 {
        return None;
    }
    let (_, _, composite_prog) = ensure_shaders(renderer)?;
    let out_name = output.name();
    let (tex, half_size, out_logical) = DESKTOP_BACKDROP.with(|cell| {
        let map = cell.borrow();
        let entry = map.get(&out_name)?;
        Some((entry.blurred_tex.clone()?, entry.pyramid.as_ref()?.half_size, entry.logical_size))
    })?;
    let src_rect: Rectangle<f64, Logical> =
        Rectangle::from_size(Size::from((half_size.w.max(1) as f64, half_size.h.max(1) as f64)));
    let tex_elem = TextureRenderElement::from_texture_with_damage(
        Id::new(),
        renderer.context_id(),
        rect.loc.to_f64().to_physical(scale),
        tex,
        1,
        Transform::Normal,
        Some(alpha),
        Some(src_rect),
        Some(rect.size),
        None,
        DamageSnapshot::empty(),
        Kind::Unspecified,
    );
    Some(OkayRenderElements::TexShader(TextureShaderElement::new(
        tex_elem,
        composite_prog,
        vec![
            Uniform::new("u_pos", [rect.loc.x as f32, rect.loc.y as f32]),
            Uniform::new("u_size", [rect.size.w as f32, rect.size.h as f32]),
            Uniform::new("u_out_size", [out_logical.w as f32, out_logical.h as f32]),
            Uniform::new("u_texel_step", [1.0 / half_size.w.max(1) as f32, 1.0 / half_size.h.max(1) as f32]),
            Uniform::new("u_radius", radius),
            Uniform::new(
                "u_tint",
                [tint_rgb[0] as f32 / 255.0, tint_rgb[1] as f32 / 255.0, tint_rgb[2] as f32 / 255.0],
            ),
            Uniform::new("u_tint_alpha", tint_alpha),
            Uniform::new("u_edge_alpha", edge_alpha),
            Uniform::new("u_squircle", if squircle { 1.0f32 } else { 0.0 }),
            Uniform::new("u_sheen", sheen),
        ],
    )))
}
