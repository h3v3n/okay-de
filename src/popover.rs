//! Topbar popovers with a GPU **Magic Lamp (Genie)** open / close transition.
//!
//! Every dropdown or popover triggered from the menu bar (File/View/Window/Help menus, Calendar,
//! Notification Center, Control Center, Activity popup, Running Apps, widget context menus) is
//! rendered through [`topbar_popover_elements`]. While open, the caller hands over the freshly
//! drawn canvas; the module keeps the last frame per popover so the *closing* animation can keep
//! warping the content back into its menu bar button after the owning state was already cleared.
//!
//! The warp itself is a single full-quad fragment shader: rows nearest the anchor are pinched
//! toward the clicked button (funnel), the top edge reaches the button first and the bottom edge
//! follows, mirroring the Dock minimize Genie so both effects feel like one family.

use std::{cell::RefCell, collections::HashMap};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
                texture::TextureRenderElement,
                Id, Kind,
            },
            gles::{element::TextureShaderElement, GlesRenderer, GlesTexProgram, Uniform, UniformName, UniformType},
            utils::DamageSnapshot,
            ImportMem, Renderer,
        },
    },
    output::Output,
    utils::{Buffer as BufferCoords, Logical, Physical, Point, Rectangle, Scale, Size, Transform},
};

use crate::{render::OkayRenderElements, state::OkayState};

/// One rendered frame of a popover in output-local logical coordinates.
pub struct PopoverFrame {
    /// Straight-alpha RGBA pixels (`Canvas::pixels`) of size `w * h`.
    pub pixels: Vec<u8>,
    pub w: i32,
    pub h: i32,
    /// Top-left corner, output-local.
    pub pos: Point<i32, Logical>,
    /// Center x of the anchoring menu bar button, output-local.
    pub anchor_x: i32,
    /// Edge of the anchoring menu bar button facing the popover, output-local
    /// (its bottom for a top bar, its top for a bottom panel).
    pub anchor_y: i32,
    /// Corner radius of the popover card (used for its frosted backdrop).
    pub radius: f32,
}

impl PopoverFrame {
    pub fn new(
        pixels: Vec<u8>,
        w: i32,
        h: i32,
        pos: (i32, i32),
        anchor_x: i32,
        anchor_y: i32,
        radius: f32,
    ) -> Self {
        Self {
            pixels,
            w,
            h,
            pos: Point::from(pos),
            anchor_x,
            anchor_y,
            radius,
        }
    }
}

thread_local! {
    /// Last open frame of every popover, replayed while its close animation runs.
    static SNAPSHOTS: RefCell<HashMap<&'static str, PopoverFrame>> = RefCell::new(HashMap::new());
    static GENIE_SHADER: RefCell<Option<GlesTexProgram>> = const { RefCell::new(None) };
}

/// Width of the funnel's narrow end at the anchor button (logical px).
const FUNNEL_TIP_W: f32 = 22.0;

/// Builds the render elements (front-to-back: content, then frosted backdrop) of the popover `key`.
///
/// * `frame`: `Some` while the popover is open (stored as the close-animation snapshot), `None`
///   once it was dismissed.
/// * `progress`: linear open progress `0.0 ..= 1.0` from the [`crate::animation::AnimationManager`].
#[allow(clippy::too_many_arguments)]
pub fn topbar_popover_elements(
    state: &OkayState,
    renderer: &mut GlesRenderer,
    output: &Output,
    scale: Scale<f64>,
    key: &'static str,
    frame: Option<PopoverFrame>,
    progress: f32,
) -> Vec<OkayRenderElements> {
    let open = frame.is_some();
    if let Some(f) = frame {
        SNAPSHOTS.with(|s| {
            s.borrow_mut().insert(key, f);
        });
    }
    let anim_enabled = state.animations.enabled;
    let t = if anim_enabled { progress.clamp(0.0, 1.0) } else if open { 1.0 } else { 0.0 };
    if t <= 0.002 {
        if !open {
            SNAPSHOTS.with(|s| {
                s.borrow_mut().remove(key);
            });
        }
        return Vec::new();
    }

    SNAPSHOTS.with(|s| {
        let snaps = s.borrow();
        let Some(f) = snaps.get(key) else {
            return Vec::new();
        };
        let full_rect = Rectangle::new(f.pos, (f.w, f.h).into());
        let mut out = Vec::with_capacity(2);

        if t >= 0.995 {
            let buf = MemoryRenderBuffer::from_slice(&f.pixels, Fourcc::Abgr8888, (f.w, f.h), 1, Transform::Normal, None);
            let phys: Point<f64, Physical> = f.pos.to_f64().to_physical(scale);
            if let Ok(elem) =
                MemoryRenderBufferRenderElement::from_buffer(renderer, phys, &buf, None, None, Some((f.w, f.h).into()), Kind::Unspecified)
            {
                out.push(OkayRenderElements::Memory(elem));
            }
            if let Some(bd) = crate::render::panel_backdrop_element(state, renderer, output, scale, key, full_rect, f.radius, 1.0) {
                out.push(bd);
            }
            return out;
        }

        let eased = crate::animation::cubic_ease_in_out(t);
        if let Some(elem) = genie_element(renderer, f, eased, scale) {
            out.push(elem);
        }
        // The frosted backdrop is a rectangle; it only fades in once the warp has (almost)
        // settled into the card shape so it never peeks out around the funnel.
        let bd_alpha = smoothstep(0.82, 1.0, eased);
        if bd_alpha > 0.01 {
            if let Some(bd) = crate::render::panel_backdrop_element(state, renderer, output, scale, key, full_rect, f.radius, bd_alpha) {
                out.push(bd);
            }
        }
        out
    })
}


fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

const GENIE_OPEN_FRAG: &str = r#"
//_DEFINES
precision mediump float;
varying vec2 v_coords;
uniform float alpha;
uniform vec2 u_quad;      // quad size (logical px)
uniform vec4 u_card;      // card rect inside the quad: x0, y0, x1, y1
uniform vec3 u_anchor;    // anchor x, anchor y, funnel tip width
uniform float u_t;        // eased open progress (1 = fully open)
#ifdef EXTERNAL
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif

float genieCurve(float x) {
    float c = clamp(x, 0.0, 1.0);
    float cos_s = 0.5 - 0.5 * cos(3.14159265 * c);
    float bez_s = c * c * (3.0 - 2.0 * c);
    return mix(cos_s, bez_s, 0.35);
}

void main() {
    vec2 px = v_coords * u_quad;
    float q = 1.0 - u_t; // suction progress toward the menu bar button
    // 1.0 when the button sits below the card (bottom panel layout), 0.0 when above.
    float below = step(u_card.w, u_anchor.y);

    // The edge nearest the button travels first, the far edge follows.
    float lead = smoothstep(0.0, 0.55, q);
    float trail = smoothstep(0.18, 1.0, q);
    float top_t = mix(lead, trail, below);
    float bot_t = mix(trail, lead, below);
    float top_y = mix(u_card.y, u_anchor.y, top_t);
    float bot_y = mix(u_card.w, u_anchor.y, bot_t);
    float span_y = max(bot_y - top_y, 0.5);
    float v = (px.y - top_y) / span_y;
    float vc = clamp(v, 0.0, 1.0);

    // Rows closest to the button are pinched hardest into the funnel tip.
    float near = mix(1.0 - vc, vc, below);
    float funnel = clamp(q * 1.35 + near * 0.65 - 0.2, 0.0, 1.0);
    float s = genieCurve(funnel);
    float tip_l = u_anchor.x - u_anchor.z * 0.5;
    float tip_r = u_anchor.x + u_anchor.z * 0.5;
    float left_x = mix(u_card.x, tip_l, s);
    float right_x = mix(u_card.z, tip_r, s);
    float span_x = max(right_x - left_x, 0.5);
    float u = (px.x - left_x) / span_x;

    float mask_x = smoothstep(left_x - 0.8, left_x + 0.6, px.x) *
                   (1.0 - smoothstep(right_x - 0.6, right_x + 0.8, px.x));
    float mask_y = smoothstep(top_y - 0.8, top_y + 0.5, px.y) *
                   (1.0 - smoothstep(bot_y - 0.5, bot_y + 0.8, px.y));
    float mask = mask_x * mask_y;
    if (mask <= 0.001) {
        gl_FragColor = vec4(0.0);
        return;
    }

    vec4 col = texture2D(tex, clamp(vec2(u, vc), vec2(0.0), vec2(1.0)));
    #ifdef NO_ALPHA
    col.a = 1.0;
    #endif
    // Fade the very last sliver so the tip dissolves into the button instead of popping.
    float fade = smoothstep(0.0, 0.18, u_t);
    gl_FragColor = col * (mask * fade * alpha);
}
"#;

fn genie_element(renderer: &mut GlesRenderer, f: &PopoverFrame, eased: f32, scale: Scale<f64>) -> Option<OkayRenderElements> {
    if f.w <= 0 || f.h <= 0 || f.pixels.len() < (f.w * f.h * 4) as usize {
        return None;
    }
    let prog = GENIE_SHADER.with(|cell| {
        let mut borrow = cell.borrow_mut();
        if borrow.is_none() {
            match renderer.compile_custom_texture_shader(
                GENIE_OPEN_FRAG,
                &[
                    UniformName::new("u_quad", UniformType::_2f),
                    UniformName::new("u_card", UniformType::_4f),
                    UniformName::new("u_anchor", UniformType::_3f),
                    UniformName::new("u_t", UniformType::_1f),
                ],
            ) {
                Ok(p) => *borrow = Some(p),
                Err(err) => tracing::error!(?err, "Failed to compile popover Genie shader"),
            }
        }
        borrow.clone()
    })?;

    let tex = renderer
        .import_memory(&f.pixels, Fourcc::Abgr8888, Size::<i32, BufferCoords>::from((f.w, f.h)), false)
        .ok()?;

    // The quad spans the card plus the gap up to the button so the funnel visibly attaches to it.
    let quad_x0 = f.pos.x.min(f.anchor_x - FUNNEL_TIP_W as i32);
    let quad_x1 = (f.pos.x + f.w).max(f.anchor_x + FUNNEL_TIP_W as i32);
    let quad_y0 = f.pos.y.min(f.anchor_y);
    let quad_y1 = (f.pos.y + f.h).max(f.anchor_y);
    let quad_w = (quad_x1 - quad_x0).max(1);
    let quad_h = (quad_y1 - quad_y0).max(1);

    let card = [
        (f.pos.x - quad_x0) as f32,
        (f.pos.y - quad_y0) as f32,
        (f.pos.x + f.w - quad_x0) as f32,
        (f.pos.y + f.h - quad_y0) as f32,
    ];
    let anchor = [(f.anchor_x - quad_x0) as f32, (f.anchor_y - quad_y0) as f32, FUNNEL_TIP_W];

    let phys_loc: Point<i32, Physical> = Point::<i32, Logical>::from((quad_x0, quad_y0)).to_physical_precise_round(scale);
    let tex_elem = TextureRenderElement::from_texture_with_damage(
        Id::new(),
        renderer.context_id(),
        phys_loc.to_f64(),
        tex,
        1,
        Transform::Normal,
        Some(1.0),
        Some(Rectangle::from_size(Size::from((f.w as f64, f.h as f64)))),
        Some(Size::from((quad_w, quad_h))),
        None,
        DamageSnapshot::empty(),
        Kind::Unspecified,
    );
    Some(OkayRenderElements::TexShader(TextureShaderElement::new(
        tex_elem,
        prog,
        vec![
            Uniform::new("u_quad", [quad_w as f32, quad_h as f32]),
            Uniform::new("u_card", card),
            Uniform::new("u_anchor", anchor),
            Uniform::new("u_t", eased.clamp(0.0, 1.0)),
        ],
    )))
}
