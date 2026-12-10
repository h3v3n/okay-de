//! Screenshot capture feedback: a white **flash** over the captured area that shrinks and
//! morphs into a rounded **floating thumbnail**, glides to the top-right corner and hovers there
//! for a few seconds (the dismiss timer pauses while the pointer is over it). Hovering reveals an
//! action bar with *Open Location* (okay-files with the file selected), *Copy* (PNG to the
//! clipboard via `wl-copy`) and *Dismiss*.
//!
//! The thumbnail is uploaded to the GPU once per capture; every frame only a single textured
//! quad (rounded mask + flash white-mix shader), its soft shadow and — on hover — the small
//! action bar canvas are emitted.

use std::{
    cell::RefCell,
    path::PathBuf,
    process::{Command, Stdio},
    time::Instant,
};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
                texture::TextureRenderElement,
                Id, Kind,
            },
            gles::{element::TextureShaderElement, GlesRenderer, GlesTexProgram, GlesTexture, Uniform, UniformName, UniformType},
            utils::DamageSnapshot,
            ImportMem, Renderer,
        },
    },
    output::Output,
    utils::{Buffer as BufferCoords, Logical, Physical, Point, Rectangle, Scale, Size, Transform},
};

use crate::{panel::Canvas, render::OkayRenderElements, state::OkayState};

/// Longest side of the stored preview image (enough for a crisp morph from full screen).
const PREVIEW_MAX_SIDE: usize = 1280;
/// Thumbnail width when parked in the corner (logical px).
const THUMB_W: i32 = 232;
const THUMB_MAX_H: i32 = 168;
const THUMB_RADIUS: f32 = 12.0;
const ACTION_BAR_H: i32 = 34;

/// Phase timings (seconds).
const FLASH_S: f32 = 0.14;
const MORPH_S: f32 = 0.52;
const HOLD_S: f32 = 5.0;
const DISMISS_S: f32 = 0.30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewAction {
    OpenLocation,
    Copy,
    Dismiss,
}

pub struct ScreenshotPreview {
    id: u64,
    pub path: PathBuf,
    /// Saved to disk by the worker (actions are disabled until then).
    pub saved: bool,
    rgba: Vec<u8>,
    img_w: i32,
    img_h: i32,
    /// Captured area, output-local logical.
    src_rect: Rectangle<i32, Logical>,
    output_name: String,
    started: Instant,
    last_tick: Instant,
    /// Seconds spent un-hovered while parked; dismisses at [`HOLD_S`].
    hold_elapsed: f32,
    hovered: bool,
    hover_anim: f32,
    dismiss_started: Option<Instant>,
    /// Global logical hit rects of the thumbnail and the action buttons (rebuilt every frame).
    thumb_hit: Option<Rectangle<i32, Logical>>,
    button_hits: Vec<(Rectangle<i32, Logical>, PreviewAction)>,
    /// Short confirmation label ("Copied") shown on the action bar.
    toast: Option<(String, Instant)>,
}

thread_local! {
    static THUMB_TEX: RefCell<Option<(u64, GlesTexture)>> = const { RefCell::new(None) };
    static THUMB_SHADER: RefCell<Option<GlesTexProgram>> = const { RefCell::new(None) };
}

static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Starts the flash → thumbnail sequence for a capture that is being saved to `path`.
/// `rgba` is the full-resolution capture (`w * h`, straight RGBA, opaque);
/// `src_rect` is the captured area in output-local logical coordinates.
pub fn begin_preview(
    state: &mut OkayState,
    output: &Output,
    path: PathBuf,
    rgba: &[u8],
    w: usize,
    h: usize,
    src_rect: Rectangle<i32, Logical>,
) {
    if w == 0 || h == 0 || rgba.len() < w * h * 4 {
        return;
    }
    let (small, sw, sh) = downscale_rgba(rgba, w, h, PREVIEW_MAX_SIDE);
    let now = Instant::now();
    state.screenshot_preview = Some(ScreenshotPreview {
        id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        path,
        saved: false,
        rgba: small,
        img_w: sw as i32,
        img_h: sh as i32,
        src_rect,
        output_name: output.name(),
        started: now,
        last_tick: now,
        hold_elapsed: 0.0,
        hovered: false,
        hover_anim: 0.0,
        dismiss_started: None,
        thumb_hit: None,
        button_hits: Vec::new(),
        toast: None,
    });
}

/// Box-filter downscale so the longest side is at most `max_side`.
fn downscale_rgba(src: &[u8], w: usize, h: usize, max_side: usize) -> (Vec<u8>, usize, usize) {
    let longest = w.max(h);
    if longest <= max_side {
        return (src[..w * h * 4].to_vec(), w, h);
    }
    let factor = longest.div_ceil(max_side);
    let dw = (w / factor).max(1);
    let dh = (h / factor).max(1);
    let mut out = vec![0u8; dw * dh * 4];
    for dy in 0..dh {
        for dx in 0..dw {
            let mut acc = [0u32; 4];
            let mut n = 0u32;
            for sy in dy * factor..((dy + 1) * factor).min(h) {
                let row = sy * w * 4;
                for sx in dx * factor..((dx + 1) * factor).min(w) {
                    let i = row + sx * 4;
                    acc[0] += src[i] as u32;
                    acc[1] += src[i + 1] as u32;
                    acc[2] += src[i + 2] as u32;
                    acc[3] += src[i + 3] as u32;
                    n += 1;
                }
            }
            let o = (dy * dw + dx) * 4;
            for c in 0..4 {
                out[o + c] = (acc[c] / n.max(1)) as u8;
            }
        }
    }
    (out, dw, dh)
}

/// Marks the preview's file as written (enables the actions). Returns `false` when no preview
/// for `path` is showing, so the caller can fall back to a notification.
pub fn mark_saved(state: &mut OkayState, path: &std::path::Path, ok: bool) -> bool {
    match state.screenshot_preview.as_mut() {
        Some(p) if p.path == path => {
            if ok {
                p.saved = true;
            } else {
                state.screenshot_preview = None;
                return false;
            }
            true
        }
        _ => false,
    }
}

fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Parked thumbnail rect (output-local logical) for an output of `out_size`.
fn parked_rect(state: &OkayState, out_size: Size<i32, Logical>, img_w: i32, img_h: i32) -> Rectangle<i32, Logical> {
    let aspect = img_h.max(1) as f32 / img_w.max(1) as f32;
    let mut tw = THUMB_W;
    let mut th = (tw as f32 * aspect).round() as i32;
    if th > THUMB_MAX_H {
        th = THUMB_MAX_H;
        tw = (th as f32 / aspect.max(0.01)).round() as i32;
    }
    let top = if state.panel.dock_mode || state.panel.panel_top { state.panel.topbar_h() + 14 } else { 18 };
    Rectangle::new((out_size.w - tw - 18, top).into(), (tw.max(32), th.max(24)).into())
}

/// Builds the preview's render elements (front-to-back) for `output` and advances its timers.
/// Returns nothing while a capture is being rendered so the preview never appears in a screenshot.
pub fn preview_elements(
    state: &mut OkayState,
    renderer: &mut GlesRenderer,
    output: &Output,
    scale: Scale<f64>,
) -> Vec<OkayRenderElements> {
    let mut out = Vec::new();
    if state.capturing_screenshot {
        return out;
    }
    let Some(output_geo) = state.space.output_geometry(output) else {
        return out;
    };
    let anim_enabled = state.animations.enabled;
    let pointer = state.pointer_location;
    let parked = {
        let Some(p) = state.screenshot_preview.as_ref() else {
            return out;
        };
        if p.output_name != output.name() {
            return out;
        }
        parked_rect(state, output_geo.size, p.img_w, p.img_h)
    };
    let Some(p) = state.screenshot_preview.as_mut() else {
        return out;
    };

    let now = Instant::now();
    let dt = now.duration_since(p.last_tick).as_secs_f32().min(0.1);
    p.last_tick = now;
    let age = now.duration_since(p.started).as_secs_f32();
    let (flash_s, morph_s) = if anim_enabled { (FLASH_S, MORPH_S) } else { (0.0, 0.0) };

    // ---- Geometry & flash for the current phase ----
    let src = p.src_rect;
    let (mut rect_f, radius, white) = if age < flash_s {
        let ft = age / flash_s.max(1e-3);
        ([src.loc.x as f32, src.loc.y as f32, src.size.w as f32, src.size.h as f32], 0.0, 1.0 - 0.55 * ft)
    } else {
        let mt = ((age - flash_s) / morph_s.max(1e-3)).clamp(0.0, 1.0);
        let e = ease_out_cubic(mt);
        // Shrink in place for the first part, then glide: the size leads the position slightly.
        let es = ease_out_cubic((mt * 1.25).min(1.0));
        let w = lerp(src.size.w as f32, parked.size.w as f32, es);
        let h = lerp(src.size.h as f32, parked.size.h as f32, es);
        let cx = lerp(src.loc.x as f32 + src.size.w as f32 * 0.5, parked.loc.x as f32 + parked.size.w as f32 * 0.5, e);
        let cy = lerp(src.loc.y as f32 + src.size.h as f32 * 0.5, parked.loc.y as f32 + parked.size.h as f32 * 0.5, e);
        ([cx - w * 0.5, cy - h * 0.5, w, h], THUMB_RADIUS * es, 0.45 * (1.0 - mt).powi(2))
    };
    let morph_done = age >= flash_s + morph_s;

    // ---- Hover / hold timer / dismissal ----
    let thumb_global = Rectangle::<i32, Logical>::new(
        (output_geo.loc.x + parked.loc.x, output_geo.loc.y + parked.loc.y).into(),
        (parked.size.w, parked.size.h + ACTION_BAR_H + 8).into(),
    );
    p.hovered = morph_done
        && p.dismiss_started.is_none()
        && thumb_global.to_f64().contains(pointer);
    let hover_target = if p.hovered { 1.0 } else { 0.0 };
    p.hover_anim = if anim_enabled {
        let k = (dt * 9.0).min(1.0);
        p.hover_anim + (hover_target - p.hover_anim) * k
    } else {
        hover_target
    };
    if morph_done && !p.hovered && p.dismiss_started.is_none() {
        p.hold_elapsed += dt;
        if p.hold_elapsed >= HOLD_S {
            p.dismiss_started = Some(now);
        }
    }
    let mut alpha = 1.0f32;
    if let Some(ds) = p.dismiss_started {
        let dtime = if anim_enabled { DISMISS_S } else { 0.0 };
        let t = (now.duration_since(ds).as_secs_f32() / dtime.max(1e-3)).clamp(0.0, 1.0);
        if t >= 1.0 {
            state.screenshot_preview = None;
            THUMB_TEX.with(|c| *c.borrow_mut() = None);
            return out;
        }
        let e = t * t;
        rect_f[0] += e * (parked.size.w as f32 + 40.0);
        alpha = 1.0 - e;
    }

    // Slight lift on hover.
    let lift = p.hover_anim * 1.5;
    rect_f[1] -= lift;

    let draw_rect = Rectangle::<i32, Logical>::new(
        (rect_f[0].round() as i32, rect_f[1].round() as i32).into(),
        ((rect_f[2].round() as i32).max(1), (rect_f[3].round() as i32).max(1)).into(),
    );

    // ---- Action bar (on hover) ----
    p.button_hits.clear();
    p.thumb_hit = None;
    if morph_done && p.dismiss_started.is_none() {
        p.thumb_hit = Some(Rectangle::new(
            (output_geo.loc.x + draw_rect.loc.x, output_geo.loc.y + draw_rect.loc.y).into(),
            draw_rect.size,
        ));
    }
    if p.hover_anim > 0.02 && morph_done {
        let bar_w = parked.size.w.max(220);
        let bar_x = parked.loc.x + parked.size.w - bar_w;
        let bar_y = draw_rect.loc.y + draw_rect.size.h + 6;
        let (canvas, buttons) = draw_action_bar(bar_w, p.saved, &p.toast, pointer, (output_geo.loc.x + bar_x, output_geo.loc.y + bar_y));
        if p.hovered {
            for (r, a) in buttons {
                p.button_hits.push((r, a));
            }
        }
        let a = (p.hover_anim * alpha).clamp(0.0, 1.0);
        if let Some(e) = upload(renderer, &canvas, (bar_x, bar_y), scale, a) {
            out.push(e);
        }
    }
    if let Some((_, at)) = &p.toast {
        if at.elapsed().as_secs_f32() > 1.6 {
            p.toast = None;
        }
    }

    // ---- Thumbnail quad ----
    let id = p.id;
    let (img_w, img_h) = (p.img_w, p.img_h);
    let tex = THUMB_TEX.with(|c| {
        let mut slot = c.borrow_mut();
        if slot.as_ref().map(|(i, _)| *i) != Some(id) {
            let t = renderer
                .import_memory(&p.rgba, Fourcc::Abgr8888, Size::<i32, BufferCoords>::from((img_w, img_h)), false)
                .ok()?;
            *slot = Some((id, t));
        }
        slot.as_ref().map(|(_, t)| t.clone())
    });
    if let Some(tex) = tex {
        if let Some(e) = thumb_element(renderer, tex, img_w, img_h, draw_rect, radius, white, p.hover_anim, alpha, scale) {
            out.push(e);
        }
    }
    // Soft shadow once it has detached from the screen surface.
    let shadow_a = if morph_done { 1.0 } else { ((age - flash_s) / morph_s.max(1e-3)).clamp(0.0, 1.0) };
    if let Some(sh) = crate::render::window_shadow_element(renderer, draw_rect, radius.max(4.0), 0.9, shadow_a * alpha) {
        out.push(sh);
    }
    out
}

/// Handles a pointer press at the global logical `pos`. Returns `true` when consumed.
pub fn handle_click(state: &mut OkayState, pos: Point<f64, Logical>, button: u32) -> bool {
    let Some(p) = state.screenshot_preview.as_mut() else {
        return false;
    };
    let hit_button = p.button_hits.iter().find(|(r, _)| r.to_f64().contains(pos)).map(|(_, a)| *a);
    let on_thumb = p.thumb_hit.map(|r| r.to_f64().contains(pos)).unwrap_or(false);
    if hit_button.is_none() && !on_thumb {
        return false;
    }
    if button == 0x111 {
        p.dismiss_started.get_or_insert_with(Instant::now);
        return true;
    }
    if button != 0x110 {
        return true;
    }
    let action = hit_button.unwrap_or(PreviewAction::OpenLocation);
    run_action(state, action);
    true
}

/// Executes one of the preview's actions.
pub fn run_action(state: &mut OkayState, action: PreviewAction) {
    let socket = state.socket_name.clone();
    let Some(p) = state.screenshot_preview.as_mut() else {
        return;
    };
    match action {
        PreviewAction::Dismiss => {
            p.dismiss_started.get_or_insert_with(Instant::now);
        }
        PreviewAction::OpenLocation => {
            if !p.saved {
                return;
            }
            let program = crate::panel::file_manager_program(crate::panel::OKAY_FILES);
            // `okay-files <file>` opens the parent folder with the file selected.
            if Command::new(&program).arg(&p.path).env("WAYLAND_DISPLAY", &socket).spawn().is_err() {
                let dir = p.path.parent().map(|d| d.to_path_buf());
                crate::panel::spawn_file_manager(crate::panel::OKAY_FILES, &socket, dir.as_deref());
            }
            p.dismiss_started.get_or_insert_with(Instant::now);
        }
        PreviewAction::Copy => {
            if !p.saved {
                return;
            }
            let ok = copy_png_to_clipboard(&p.path, &socket);
            p.toast = Some((if ok { "Copied".into() } else { "wl-copy not found".into() }, Instant::now()));
            p.hold_elapsed = 0.0;
        }
    }
}

/// Puts the PNG at `path` on the Wayland clipboard (`wl-copy --type image/png`).
fn copy_png_to_clipboard(path: &std::path::Path, socket: &std::ffi::OsStr) -> bool {
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    Command::new("wl-copy")
        .args(["--type", "image/png"])
        .stdin(Stdio::from(file))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env("WAYLAND_DISPLAY", socket)
        .spawn()
        .is_ok()
}

/// Draws the action bar; returns the canvas and the global hit rects of its buttons.
fn draw_action_bar(
    w: i32,
    saved: bool,
    toast: &Option<(String, Instant)>,
    pointer: Point<f64, Logical>,
    global_origin: (i32, i32),
) -> (Canvas, Vec<(Rectangle<i32, Logical>, PreviewAction)>) {
    let h = ACTION_BAR_H;
    let mut c = Canvas::new(w, h);
    c.fill_rounded_rect_aa(0, 0, w, h, 10, [24, 26, 34, 236]);
    c.stroke_rounded_rect_aa(0, 0, w, h, 10, [255, 255, 255, 34]);

    let mut hits = Vec::new();
    if let Some((msg, _)) = toast {
        let tw = c.measure_text_bold_px(msg, 12.0);
        draw_check(&mut c, ((w - tw) / 2 - 12) as f32, (h / 2) as f32);
        c.draw_text_bold_px((w - tw) / 2 + 4, h / 2 - 7, msg, 12.0, [236, 240, 250, 255]);
        return (c, hits);
    }

    let items = [
        (PreviewAction::OpenLocation, "Open Location"),
        (PreviewAction::Copy, "Copy"),
        (PreviewAction::Dismiss, ""),
    ];
    let dismiss_w = 28;
    let inner = w - 8 - dismiss_w - 4;
    let widths = {
        let a = c.measure_text_px(items[0].1, 11.5) + 30;
        let b = c.measure_text_px(items[1].1, 11.5) + 30;
        let total = (a + b).max(1);
        let a2 = a * inner / total;
        [a2, inner - a2 - 4, dismiss_w]
    };
    let mut x = 4;
    for (i, (action, label)) in items.iter().enumerate() {
        let bw = widths[i];
        let r = Rectangle::<i32, Logical>::new((global_origin.0 + x, global_origin.1 + 4).into(), (bw, h - 8).into());
        let hovered = r.to_f64().contains(pointer);
        let enabled = saved || *action == PreviewAction::Dismiss;
        if hovered && enabled {
            c.fill_rounded_rect_aa(x, 4, bw, h - 8, 7, [255, 255, 255, 30]);
        }
        let fg = if enabled { [236, 240, 250, 255] } else { [236, 240, 250, 110] };
        let cy = (h / 2) as f32;
        match action {
            PreviewAction::OpenLocation => {
                let tw = c.measure_text_px(label, 11.5);
                let gx = x + (bw - tw - 18) / 2;
                draw_folder(&mut c, gx as f32, cy, fg);
                c.draw_text_px(gx + 18, h / 2 - 7, label, 11.5, fg);
            }
            PreviewAction::Copy => {
                let tw = c.measure_text_px(label, 11.5);
                let gx = x + (bw - tw - 18) / 2;
                draw_copy(&mut c, gx as f32, cy, fg);
                c.draw_text_px(gx + 18, h / 2 - 7, label, 11.5, fg);
            }
            PreviewAction::Dismiss => {
                let cx = x as f32 + bw as f32 * 0.5;
                crate::icons::draw_thick_line(&mut c, cx - 4.0, cy - 4.0, cx + 4.0, cy + 4.0, 0.8, fg);
                crate::icons::draw_thick_line(&mut c, cx + 4.0, cy - 4.0, cx - 4.0, cy + 4.0, 0.8, fg);
            }
        }
        if i < 2 {
            c.fill_rect(x + bw + 1, 9, 1, h - 18, [255, 255, 255, 30]);
        }
        if enabled {
            hits.push((r, *action));
        }
        x += bw + 4;
    }
    (c, hits)
}

fn draw_folder(c: &mut Canvas, x: f32, cy: f32, col: [u8; 4]) {
    let l = crate::icons::draw_thick_line;
    l(c, x, cy - 4.0, x + 4.5, cy - 4.0, 0.7, col);
    l(c, x + 4.5, cy - 4.0, x + 6.0, cy - 2.5, 0.7, col);
    l(c, x + 6.0, cy - 2.5, x + 12.0, cy - 2.5, 0.7, col);
    l(c, x + 12.0, cy - 2.5, x + 12.0, cy + 4.5, 0.7, col);
    l(c, x + 12.0, cy + 4.5, x, cy + 4.5, 0.7, col);
    l(c, x, cy + 4.5, x, cy - 4.0, 0.7, col);
}

fn draw_copy(c: &mut Canvas, x: f32, cy: f32, col: [u8; 4]) {
    c.stroke_rounded_rect_aa(x as i32 + 3, cy as i32 - 6, 8, 9, 2, col);
    c.stroke_rounded_rect_aa(x as i32, cy as i32 - 3, 8, 9, 2, col);
    c.fill_rounded_rect_aa(x as i32 + 1, cy as i32 - 2, 6, 7, 1, [24, 26, 34, 255]);
}

fn draw_check(c: &mut Canvas, x: f32, cy: f32) {
    let col = [110, 220, 140, 255];
    crate::icons::draw_thick_line(c, x, cy, x + 3.5, cy + 3.5, 0.9, col);
    crate::icons::draw_thick_line(c, x + 3.5, cy + 3.5, x + 10.0, cy - 4.0, 0.9, col);
}

fn upload(
    renderer: &mut GlesRenderer,
    canvas: &Canvas,
    pos: (i32, i32),
    scale: Scale<f64>,
    alpha: f32,
) -> Option<OkayRenderElements> {
    let buf = MemoryRenderBuffer::from_slice(&canvas.pixels, Fourcc::Abgr8888, (canvas.width, canvas.height), 1, Transform::Normal, None);
    let phys: Point<f64, Physical> = Point::<i32, Logical>::from(pos).to_f64().to_physical(scale);
    MemoryRenderBufferRenderElement::from_buffer(
        renderer,
        phys,
        &buf,
        Some(alpha),
        None,
        Some((canvas.width, canvas.height).into()),
        Kind::Unspecified,
    )
    .ok()
    .map(OkayRenderElements::Memory)
}

const THUMB_FRAG: &str = r#"
//_DEFINES
precision mediump float;
varying vec2 v_coords;
uniform float alpha;
uniform vec2 u_size;
uniform float u_radius;
uniform float u_white;
uniform float u_hover;
#ifdef EXTERNAL
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif

float sdRoundedBox(vec2 p, vec2 b, float r) {
    vec2 q = abs(p) - b + vec2(r);
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
}

void main() {
    vec2 px = v_coords * u_size;
    float d = sdRoundedBox(px - u_size * 0.5, u_size * 0.5, u_radius);
    float mask = 1.0 - smoothstep(-0.75, 0.75, d);
    if (mask <= 0.001) {
        gl_FragColor = vec4(0.0);
        return;
    }
    vec4 c = texture2D(tex, v_coords);
    c.a = 1.0;
    // Flash: blend toward white; hover: subtle brighten.
    vec3 rgb = mix(c.rgb, vec3(1.0), clamp(u_white, 0.0, 1.0));
    rgb = mix(rgb, vec3(1.0), 0.04 * u_hover);
    // Thin bright hairline on the rounded perimeter (only once it has become a card).
    float edge = (1.0 - smoothstep(0.0, 1.2, abs(d + 0.6))) * 0.35 * clamp(u_radius / 6.0, 0.0, 1.0);
    rgb = mix(rgb, vec3(1.0), edge);
    float a = mask * alpha;
    gl_FragColor = vec4(rgb * a, a);
}
"#;

#[allow(clippy::too_many_arguments)]
fn thumb_element(
    renderer: &mut GlesRenderer,
    tex: GlesTexture,
    img_w: i32,
    img_h: i32,
    rect: Rectangle<i32, Logical>,
    radius: f32,
    white: f32,
    hover: f32,
    alpha: f32,
    scale: Scale<f64>,
) -> Option<OkayRenderElements> {
    let prog = THUMB_SHADER.with(|cell| {
        let mut b = cell.borrow_mut();
        if b.is_none() {
            match renderer.compile_custom_texture_shader(
                THUMB_FRAG,
                &[
                    UniformName::new("u_size", UniformType::_2f),
                    UniformName::new("u_radius", UniformType::_1f),
                    UniformName::new("u_white", UniformType::_1f),
                    UniformName::new("u_hover", UniformType::_1f),
                ],
            ) {
                Ok(p) => *b = Some(p),
                Err(err) => tracing::error!(?err, "Failed to compile screenshot thumbnail shader"),
            }
        }
        b.clone()
    })?;
    let phys_loc: Point<i32, Physical> = rect.loc.to_physical_precise_round(scale);
    let tex_elem = TextureRenderElement::from_texture_with_damage(
        Id::new(),
        renderer.context_id(),
        phys_loc.to_f64(),
        tex,
        1,
        Transform::Normal,
        Some(alpha),
        Some(Rectangle::from_size(Size::from((img_w as f64, img_h as f64)))),
        Some(rect.size),
        None,
        DamageSnapshot::empty(),
        Kind::Unspecified,
    );
    Some(OkayRenderElements::TexShader(TextureShaderElement::new(
        tex_elem,
        prog,
        vec![
            Uniform::new("u_size", [rect.size.w as f32, rect.size.h as f32]),
            Uniform::new("u_radius", radius),
            Uniform::new("u_white", white),
            Uniform::new("u_hover", hover),
        ],
    )))
}
