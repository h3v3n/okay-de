use crate::window::WindowExt;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            damage::{OutputDamageTracker, RenderOutputResult},
            element::{
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
                solid::SolidColorRenderElement,
                surface::{render_elements_from_surface_tree, WaylandSurfaceRenderElement},
                texture::TextureRenderElement,
                AsRenderElements, Id, Kind,
            },
            gles::{
                element::{PixelShaderElement, TextureShaderElement},
                GlesError, GlesPixelProgram, GlesRenderer, GlesTarget, GlesTexProgram, GlesTexture,
                Uniform, UniformName, UniformType,
            },
            utils::{draw_render_elements, DamageSnapshot},
            Bind, Color32F, Frame, Offscreen, Renderer,
        },
    },
    desktop::{layer_map_for_output, utils::send_frames_surface_tree},
    input::pointer::{CursorImageAttributes, CursorImageStatus},
    output::Output,
    reexports::wayland_server::backend::ObjectId,
    render_elements,
    utils::{IsAlive, Logical, Physical, Point, Rectangle, Scale, Size, Transform},
    wayland::{compositor::with_states, shell::wlr_layer::Layer},
};

use crate::state::OkayState;

render_elements! {
    pub OkayRenderElements<=GlesRenderer>;
    Surface=WaylandSurfaceRenderElement<GlesRenderer>,
    Solid=SolidColorRenderElement,
    Memory=MemoryRenderBufferRenderElement<GlesRenderer>,
    Shader=PixelShaderElement,
    TexShader=TextureShaderElement,
}

/// Collects all render elements for a given `Output` in front-to-back order
/// (Cursor -> Overlay/Top Layer -> Native Panel -> Visible Windows & Borders -> Bottom/Background Layer -> Desktop Wallpaper).
///
/// Designed to be easily extended with custom GLSL post-processing shaders,
/// window animations, and native compositor UI widgets.
pub fn collect_output_elements(
    state: &mut OkayState,
    renderer: &mut GlesRenderer,
    output: &Output,
    scale: Scale<f64>,
) -> Vec<OkayRenderElements> {
    let mut elements: Vec<OkayRenderElements> = Vec::new();
    let Some(output_geo) = state.space.output_geometry(output) else {
        return elements;
    };

    let is_primary = state
        .space
        .outputs()
        .next()
        .map(|o| o == output)
        .unwrap_or(false);
    if is_primary {
        state.overlays.clear_hit_regions();
    }

    // Advance 60+ FPS animations once per output frame
    // Cheap string compare: applies wallpaper changes from Settings or a config hot-reload.
    state.desktop.set_selection(&state.panel.wallpaper);
    state.panel.wallpaper_accent = state.desktop.dominant_accent();
    crate::panel::set_active_m3_palette(state.panel.material_palette());
    state.animations.tick(
        state.panel.launcher_open,
        state.overlays.calendar_open,
        state.overlays.notif_drawer_open,
        state.overlays.clipboard_open,
        state.overlays.control_center_open,
        state.panel.top_bar_menu.is_some(),
        state.panel.tray_open,
    );

    // Night Light warm color-temperature overlay (2700K..6500K)
    if state.panel.night_light_enabled {
        let warmth = ((6500 - state.panel.night_light_temp.clamp(2700, 6500)) as f32 / 3800.0).clamp(0.0, 1.0);
        if warmth > 0.01 {
            let nl_alpha = warmth * 0.24;
            let nl_rect = Rectangle::new((0, 0).into(), output_geo.size).to_physical_precise_round(scale);
            let nl_elem = SolidColorRenderElement::new(
                Id::new(),
                nl_rect,
                0,
                Color32F::new(1.0 * nl_alpha, 0.56 * nl_alpha, 0.16 * nl_alpha, nl_alpha),
                Kind::Unspecified,
            );
            elements.insert(0, OkayRenderElements::Solid(nl_elem));
        }
    }

    // 0. Pointer cursor (topmost element on whichever output contains the pointer)
    if output_geo.to_f64().contains(state.pointer_location) && !state.capturing_screenshot {
        let local_cursor = state.pointer_location - output_geo.loc.to_f64();
        let elapsed_ms = state.start_time.elapsed().as_millis() as u64;
        elements.extend(collect_cursor_elements(
            &state.cursor_status,
            local_cursor,
            elapsed_ms,
            renderer,
            scale,
        ));
    }

    // 0'. Floating screenshot flash / thumbnail (above everything but the pointer)
    if !state.ext_locked {
        elements.extend(crate::screenshot::preview_elements(state, renderer, output, scale));
        // 0''. Context menus (desktop, icons, titlebars, menu bar widgets)
        elements.extend(crate::context_menu::render_elements(state, renderer, output, scale));
    }

    // 0'''. X11 override-redirect windows (Steam/Wine menus, tooltips, combo boxes): above all
    // windows and panels, at the position the client chose. Never over a lock screen.
    if !state.ext_locked && !state.overlays.locked {
        for x11 in state.x11_override_redirect.iter().rev() {
            let Some(surface) = x11.wl_surface() else {
                continue;
            };
            let geo = x11.geometry();
            if !x11.is_mapped() || !geo.overlaps(output_geo) {
                continue;
            }
            let loc = (geo.loc - output_geo.loc).to_physical_precise_round(scale);
            elements.extend(render_elements_from_surface_tree::<_, OkayRenderElements>(
                renderer,
                &surface,
                loc,
                scale,
                1.0,
                Kind::Unspecified,
            ));
        }
    }

    // 0a. ext_session_lock_v1: when locked, render ONLY the lock surface(s) + cursor (hide desktop & windows)
    if state.ext_locked {
        for (lock_out, lock_surf) in &state.ext_lock_surfaces {
            if lock_out == output {
                let lock_elems: Vec<OkayRenderElements> = render_elements_from_surface_tree(
                    renderer,
                    lock_surf.wl_surface(),
                    (0, 0),
                    scale,
                    1.0,
                    Kind::Unspecified,
                );
                elements.extend(lock_elems);
            }
        }
        return elements;
    }

    // Collect background elements (windows, bottom layers, desktop icons, wallpaper) first
    // so Dual-Kawase blur can capture them when dirty without re-running on idle frames.
    let mut bg_elements: Vec<OkayRenderElements> = Vec::new();
    let layer_map = layer_map_for_output(output);

    // 2a. Blurred desktop backdrop (wallpaper + background layers only) for the icon glass tiles
    //     and for okay-term windows that ask for blur-behind.
    //     Cached: re-blurred only when the wallpaper revision, the background layer set or the
    //     output size changes (animated background layers refresh at 2 Hz).
    let term_blur = crate::blur::okay_term_wants_blur()
        && state.space.elements().any(|w| {
            state.workspaces.is_visible(w) && crate::panel::window_app_id(w) == "okay-term"
        });
    if term_blur || (state.overlays.show_desktop_icons && state.panel.desktop_icon_glass) {
        let mut backdrop: Vec<OkayRenderElements> = Vec::new();
        let mut key: u64 = state.desktop.revision.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut live = false;
        for layer in layer_map.layers_on(Layer::Background).rev() {
            if let Some(geo) = layer_map.layer_geometry(layer) {
                live = true;
                key = key.rotate_left(7) ^ (geo.size.w as u64) << 20 ^ geo.size.h as u64;
                let loc = geo.loc.to_physical_precise_round(scale);
                backdrop.extend(render_elements_from_surface_tree::<_, OkayRenderElements>(
                    renderer,
                    layer.wl_surface(),
                    loc,
                    scale,
                    1.0,
                    Kind::Unspecified,
                ));
            }
        }
        if let Some(bg) = state.desktop.background_element(renderer, output, scale) {
            backdrop.push(bg);
        }
        let clear_color = Color32F::from(state.theme.background_color);
        crate::blur::update_desktop_backdrop(renderer, output, scale, &backdrop, key, live, clear_color);
    }

    // 2b. Active Magic Lamp (Genie) minimize / restore animations
    for window in state.space.elements().rev() {
        if !state.workspaces.is_on_active_workspace(window) {
            continue;
        }
        if let Some(id) = window.surface_id() {
            if state.animations.is_animating_minimize(&id) {
                bg_elements.extend(state.animations.render_minimize_effect(
                    &id,
                    output_geo.loc,
                    renderer,
                    scale,
                ));
            }
        }
    }

    // 3. Visible XDG windows on the active workspace (Always-on-Top first, then normal top-to-bottom)
    let focused_id = state
        .seat
        .get_keyboard()
        .and_then(|k| k.current_focus())
        .and_then(|s| s.id());
    let accent = state.panel.accent_rgb();
    let ws_slide_x = state.animations.workspace_slide_x.round() as i32;

    let mut ordered_windows: Vec<_> = state.space.elements().rev().cloned().collect();
    ordered_windows.sort_by_key(|w| if state.workspaces.is_pinned(w) { 0 } else { 1 });

    for window in &ordered_windows {
        if !window.alive() {
            continue;
        }
        let win_geo_check = window.geometry();
        if win_geo_check.size.w <= 0 || win_geo_check.size.h <= 0 {
            continue;
        }
        let win_id = window.surface_id();
        if let Some(ref id) = win_id {
            if state.animations.is_animating_minimize(id) {
                // Window is currently mid-Magic-Lamp funnel animation
                continue;
            }
        }
        if !state.workspaces.is_visible(window) {
            continue;
        }
        let Some(win_loc) = state.space.element_location(window) else {
            continue;
        };

        let (move_dx, move_dy, open_p, open_blur_alpha) = win_id
            .as_ref()
            .and_then(|id| state.animations.windows.get(id))
            .map(|a| {
                (
                    a.move_offset.x.round() as i32,
                    a.move_offset.y.round() as i32,
                    a.open_progress.clamp(0.0, 1.0),
                    a.open_blur_alpha.clamp(0.0, 1.0),
                )
            })
            .unwrap_or((0, 0, 1.0, 0.0));
        let open_ease = 1.0 - (1.0 - open_p).powi(3);
        let alpha = open_ease.clamp(0.15, 1.0);

        // Translate global space coordinates into output-local coordinates + smooth animation offsets
        let local_loc = win_loc - output_geo.loc + Point::from((ws_slide_x + move_dx, move_dy));
        let phys_loc: Point<i32, Physical> = local_loc.to_physical_precise_round(scale);

        // Fullscreen windows and self-decorated X11 windows: client content only.
        if state.workspaces.is_fullscreen(window) || window.client_decorated() {
            let win_elements: Vec<OkayRenderElements> =
                window.render_elements(renderer, phys_loc, scale, alpha);
            bg_elements.extend(win_elements);
        } else if state.workspaces.is_shaded(window) {
            let is_focused = win_id.as_ref() == focused_id.as_ref();
            let is_pinned = state.workspaces.is_pinned(window);
            let is_maximized = state.workspaces.is_maximized(window);
            let pointer_local = state.pointer_location - output_geo.loc.to_f64();
            let stack_tabs = win_id
                .as_ref()
                .and_then(|id| state.stack_tabs_for(id))
                .map(|(_, tabs, act)| (tabs, act));
            if let Some(tb_elem) = crate::panel::render_titlebar_element(
                window,
                local_loc,
                pointer_local,
                is_focused,
                is_pinned,
                is_maximized,
                accent,
                stack_tabs.as_ref().map(|(t, a)| (t.as_slice(), *a)),
                renderer,
                scale,
            ) {
                bg_elements.push(tb_elem);
            }
        } else {
            let is_focused = win_id.as_ref() == focused_id.as_ref();
            let is_pinned = state.workspaces.is_pinned(window);
            let is_maximized = state.workspaces.is_maximized(window);
            let corner_radius = if is_maximized {
                0.0f32
            } else {
                state.panel.window_corner_radius.clamp(0, 24) as f32
            };
            let alpha = (alpha * state.panel.window_opacity.clamp(0.5, 1.0)).clamp(0.15, 1.0);
            let pointer_local = state.pointer_location - output_geo.loc.to_f64();
            let win_geo = window.geometry();
            let tb_h = crate::state::TITLEBAR_HEIGHT;
            let full_w = win_geo.size.w.max(120);
            let full_h = win_geo.size.h + tb_h;
            let border_alpha = if state.panel.appearance_mode == crate::panel::AppearanceMode::GlassBlur {
                if is_focused { 0.20f32 } else { 0.10f32 }
            } else if is_focused {
                0.22f32
            } else {
                state.theme.inactive_border_color[3].clamp(0.08, 0.16)
            };

            let stack_tabs = win_id
                .as_ref()
                .and_then(|id| state.stack_tabs_for(id))
                .map(|(_, tabs, act)| (tabs, act));

            let rendered_offscreen = win_id.as_ref().and_then(|id| {
                render_rounded_window_offscreen(
                    renderer,
                    window,
                    id,
                    local_loc,
                    pointer_local,
                    is_focused,
                    is_pinned,
                    is_maximized,
                    corner_radius,
                    accent,
                    scale,
                    alpha,
                    border_alpha,
                    open_ease,
                    stack_tabs.as_ref().map(|(t, a)| (t.as_slice(), *a)),
                )
            });

            if let Some(rounded_elem) = rendered_offscreen {
                // Every layer of the open transition (veil, window, shadow) shares the exact same
                // animated rect. Drawing the shadow at the final size while the window is still
                // scaled down left a detached dark frame around the opening window.
                let base_loc = local_loc + win_geo.loc - Point::from((0, tb_h));
                let (anim_rect, anim_r) = open_anim_rect(base_loc, full_w, full_h, open_ease, corner_radius);
                if open_blur_alpha > 0.005 {
                    if let Some(blur_elem) = open_blur_veil_element(renderer, anim_rect, anim_r, open_blur_alpha) {
                        bg_elements.push(blur_elem);
                    }
                }
                bg_elements.push(rounded_elem);
                // Frosted wallpaper behind translucent okay-term windows (drawn under the window).
                if term_blur && crate::panel::window_app_id(window) == "okay-term" {
                    if let Some(frost) =
                        crate::blur::window_backdrop_element(renderer, output, scale, anim_rect, anim_r, alpha * open_ease)
                    {
                        bg_elements.push(frost);
                    }
                }
                // Soft layered drop shadow beneath the window (skipped for edge-to-edge maximized
                // windows). It grows with the window and fades in quadratically so the dark
                // penumbra never outweighs the still-translucent window during the transition.
                if !is_maximized {
                    let strength = if is_focused { 1.0 } else { 0.6 };
                    let shadow_alpha = alpha * open_ease * open_ease;
                    if let Some(sh) = window_shadow_element(
                        renderer,
                        anim_rect,
                        anim_r.max(4.0),
                        strength,
                        shadow_alpha,
                    ) {
                        bg_elements.push(sh);
                    }
                }
            } else {
                // Fallback direct rendering
                let win_elements: Vec<OkayRenderElements> =
                    window.render_elements(renderer, phys_loc, scale, alpha);
                bg_elements.extend(win_elements);

                if let Some(tb_elem) = crate::panel::render_titlebar_element(
                    window,
                    local_loc,
                    pointer_local,
                    is_focused,
                    is_pinned,
                    is_maximized,
                    accent,
                    stack_tabs.as_ref().map(|(t, a)| (t.as_slice(), *a)),
                    renderer,
                    scale,
                ) {
                    bg_elements.push(tb_elem);
                }

                let pad = 14;
                let shader_area = Rectangle::new(
                    local_loc + win_geo.loc - Point::from((pad, pad + tb_h)),
                    (full_w + pad * 2, full_h + pad * 2).into(),
                );
                if let Some(sdf_elem) = sdf_rounded_window_element(
                    renderer,
                    shader_area,
                    12.0,
                    pad as f32,
                    border_alpha,
                    alpha,
                ) {
                    bg_elements.push(sdf_elem);
                }
            }
        }
    }

    // 4. Bottom and Background layer-shell surfaces (external wallpapers, desktop widgets)
    for layer_type in [Layer::Bottom, Layer::Background] {
        for layer in layer_map.layers_on(layer_type).rev() {
            if let Some(geo) = layer_map.layer_geometry(layer) {
                let loc = geo.loc.to_physical_precise_round(scale);
                let surface_elems: Vec<OkayRenderElements> =
                    render_elements_from_surface_tree(
                        renderer,
                        layer.wl_surface(),
                        loc,
                        scale,
                        1.0,
                        Kind::Unspecified,
                    );
                if !surface_elems.is_empty() {
                    bg_elements.extend(surface_elems);
                }
            }
        }
    }

    // 4a. Desktop Rubber-Band Selection Box (underneath windows, above desktop icons)
    if let Some(rb_elem) = crate::overlays::render_desktop_rubberband(state, renderer, output, scale) {
        bg_elements.push(rb_elem);
    }

    // 4b. Desktop Icons Grid (right above wallpaper, underneath all windows)
    let icon_elems = crate::overlays::render_desktop_icons(state, renderer, output, scale);
    if !icon_elems.is_empty() {
        bg_elements.extend(icon_elems);
    }

    // 5. Native OKay DE desktop wallpaper / gradient (bottommost)
    if let Some(bg) = state.desktop.background_element(renderer, output, scale) {
        bg_elements.push(bg);
    }

    // Run full Dual-Kawase blur pass unconditionally every frame in GlassBlur mode
    state.blur_dirty = false;
    if state.panel.appearance_mode == crate::panel::AppearanceMode::GlassBlur {
        let clear_color = Color32F::from(state.theme.background_color);
        crate::blur::update_output_blur(renderer, output, scale, &bg_elements, clear_color);
    }

    // 0b. Topmost desktop overlays (isolated with catch_unwind so a UI panic never kills the compositor)
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::overlays::render_top_overlays(state, renderer, output, scale)
    })) {
        Ok(elems) => elements.extend(elems),
        Err(_) => tracing::error!("Recovered from panic in render_top_overlays"),
    }

    // 1. Overlay and Top layer-shell surfaces (notifications, bars, docks, launchers)
    for layer_type in [Layer::Overlay, Layer::Top] {
        for layer in layer_map.layers_on(layer_type).rev() {
            if let Some(geo) = layer_map.layer_geometry(layer) {
                let loc = geo.loc.to_physical_precise_round(scale);
                let surface_elems: Vec<OkayRenderElements> =
                    render_elements_from_surface_tree(
                        renderer,
                        layer.wl_surface(),
                        loc,
                        scale,
                        1.0,
                        Kind::Unspecified,
                    );
                elements.extend(surface_elems);
            }
        }
    }

    // 2. Native OKay DE taskbar, launcher popup & OKay Settings window (panic-isolated)
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::panel::render_panel_elements(state, renderer, output, scale)
    })) {
        Ok(elems) => elements.extend(elems),
        Err(_) => tracing::error!("Recovered from panic in render_panel_elements"),
    }
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::settings::render_settings_elements(state, renderer, output, scale)
    })) {
        Ok(elems) => elements.extend(elems),
        Err(_) => tracing::error!("Recovered from panic in render_settings_elements"),
    }

    elements.extend(bg_elements);
    elements
}

/// Renders either the client-provided cursor surface or the active cursor pack (HiDPI, see `cursors.rs`).
fn collect_cursor_elements(
    cursor_status: &CursorImageStatus,
    local_cursor: Point<f64, Logical>,
    elapsed_ms: u64,
    renderer: &mut GlesRenderer,
    scale: Scale<f64>,
) -> Vec<OkayRenderElements> {
    let render_named = |name: &str, renderer: &mut GlesRenderer| -> Vec<OkayRenderElements> {
        if let Some((buf, logical_size, hotspot)) = crate::cursors::cursor_frame(name, elapsed_ms, scale.x) {
            let phys_loc: Point<f64, Physical> = (local_cursor - hotspot)
                .to_physical_precise_round::<f64, i32>(scale)
                .to_f64();
            if let Ok(elem) = MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                phys_loc,
                &buf,
                None,
                None,
                Some(logical_size),
                Kind::Cursor,
            ) {
                return vec![OkayRenderElements::Memory(elem)];
            }
        }
        let buf = default_cursor_buffer();
        let phys_loc: Point<f64, Physical> = local_cursor.to_physical_precise_round::<f64, i32>(scale).to_f64();
        match MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            phys_loc,
            buf,
            None,
            None,
            Some((16, 22).into()),
            Kind::Cursor,
        ) {
            Ok(elem) => vec![OkayRenderElements::Memory(elem)],
            Err(err) => {
                tracing::warn!(?err, "Failed to create software cursor render element");
                Vec::new()
            }
        }
    };

    match cursor_status {
        CursorImageStatus::Hidden => Vec::new(),
        CursorImageStatus::Surface(surface) if surface.alive() => {
            let hotspot = with_states(surface, |states| {
                states
                    .data_map
                    .get::<Mutex<CursorImageAttributes>>()
                    .and_then(|attrs| attrs.lock().ok().map(|a| a.hotspot))
                    .unwrap_or_default()
            });
            let pos = (local_cursor - hotspot.to_f64()).to_physical_precise_round(scale);
            let elems = render_elements_from_surface_tree(renderer, surface, pos, scale, 1.0, Kind::Cursor);
            if elems.is_empty() {
                render_named("default", renderer)
            } else {
                elems
            }
        }
        CursorImageStatus::Named(icon) => render_named(icon.name(), renderer),
        _ => render_named("default", renderer),
    }
}

/// Cached 16x22 high-contrast RGBA pointer arrow (white fill with dark outline).
fn default_cursor_buffer() -> &'static MemoryRenderBuffer {
    static CURSOR_BUF: OnceLock<MemoryRenderBuffer> = OnceLock::new();
    CURSOR_BUF.get_or_init(|| {
        const W: usize = 16;
        const H: usize = 22;
        #[rustfmt::skip]
        const SHAPE: [&[u8; W]; H] = [
            b"#...............",
            b"##..............",
            b"#.#.............",
            b"#..#............",
            b"#...#...........",
            b"#....#..........",
            b"#.....#.........",
            b"#......#........",
            b"#.......#.......",
            b"#........#......",
            b"#.........#.....",
            b"#..........#....",
            b"#......######...",
            b"#...#..#........",
            b"#..#.#..#.......",
            b"#.#..#..#.......",
            b"##....#..#......",
            b"#.....#..#......",
            b".......#..#.....",
            b".......#..#.....",
            b"........##......",
            b"................",
        ];

        let mut pixels = vec![0u8; W * H * 4];
        for (y, row) in SHAPE.iter().enumerate() {
            let mut inside = false;
            let mut last_hash = None;
            for x in (0..W).rev() {
                if row[x] == b'#' {
                    last_hash = Some(x);
                    break;
                }
            }
            for x in 0..W {
                let idx = (y * W + x) * 4;
                if row[x] == b'#' {
                    // Crisp dark outline
                    pixels[idx] = 16;
                    pixels[idx + 1] = 18;
                    pixels[idx + 2] = 28;
                    pixels[idx + 3] = 255;
                    if Some(x) != last_hash {
                        inside = true;
                    } else {
                        inside = false;
                    }
                } else if inside {
                    // Bright white pointer fill
                    pixels[idx] = 250;
                    pixels[idx + 1] = 252;
                    pixels[idx + 2] = 255;
                    pixels[idx + 3] = 255;
                }
            }
        }

        MemoryRenderBuffer::from_slice(
            &pixels,
            Fourcc::Abgr8888,
            (W as i32, H as i32),
            1,
            Transform::Normal,
            None,
        )
    })
}

thread_local! {
    static OFFSCREEN_WIN_CACHE: RefCell<HashMap<ObjectId, (Size<i32, Physical>, GlesTexture)>> =
        RefCell::new(HashMap::new());
}

/// Returns the most recently rendered offscreen `GlesTexture` for a window, if available
/// (used by the Magic Lamp minimize shader to warp the live window contents smoothly).
pub fn get_cached_window_texture(id: &ObjectId) -> Option<GlesTexture> {
    OFFSCREEN_WIN_CACHE.with(|cache| cache.borrow().get(id).map(|(_, tex)| tex.clone()))
}

/// Drops any cached offscreen GPU texture when a window closes.
pub fn evict_window_cache(id: &ObjectId) {
    OFFSCREEN_WIN_CACHE.with(|cache| {
        cache.borrow_mut().remove(id);
    });
}

/// Animated on-screen rect + corner radius of a window (titlebar included) during its open
/// transition: it grows from a small rounded card centered on the final rect to the full size.
/// `open_ease >= 0.999` returns the final rect and radius exactly.
fn open_anim_rect(
    base_loc: Point<i32, Logical>,
    full_w: i32,
    full_h: i32,
    open_ease: f32,
    corner_radius: f32,
) -> (Rectangle<i32, Logical>, f32) {
    if open_ease >= 0.999 {
        return (Rectangle::new(base_loc, (full_w, full_h).into()), corner_radius);
    }
    let e = open_ease.clamp(0.0, 1.0);
    let start_dim = (full_w.min(full_h) as f32 * 0.18).max(40.0);
    let sw = (start_dim + (full_w as f32 - start_dim) * e).round().max(1.0) as i32;
    let sh = (start_dim + (full_h as f32 - start_dim) * e).round().max(1.0) as i32;
    let loc = Point::from((base_loc.x + (full_w - sw) / 2, base_loc.y + (full_h - sh) / 2));
    let r = (sw.min(sh) as f32 * 0.5) * (1.0 - e) + corner_radius * e;
    (Rectangle::new(loc, (sw, sh).into()), r)
}

#[allow(clippy::too_many_arguments)]
fn render_rounded_window_offscreen(
    renderer: &mut GlesRenderer,
    window: &smithay::desktop::Window,
    win_id: &ObjectId,
    local_loc: Point<i32, Logical>,
    pointer_local: Point<f64, Logical>,
    is_focused: bool,
    is_pinned: bool,
    is_maximized: bool,
    corner_radius: f32,
    accent: [u8; 3],
    scale: Scale<f64>,
    alpha: f32,
    border_alpha: f32,
    open_ease: f32,
    stack_tabs: Option<(&[(ObjectId, String)], usize)>,
) -> Option<OkayRenderElements> {
    if !window.alive() {
        return None;
    }
    let win_geo = window.geometry();
    if win_geo.size.w <= 0 || win_geo.size.h <= 0 {
        return None;
    }
    let tb_h = crate::state::TITLEBAR_HEIGHT;
    let full_w = win_geo.size.w.max(120);
    let full_h = win_geo.size.h + tb_h;
    if full_w <= 0 || full_h <= 0 {
        return None;
    }

    let logical_size: Size<i32, Logical> = (full_w, full_h).into();
    let phys_size: Size<i32, Physical> = logical_size.to_physical_precise_round(scale);
    if phys_size.w <= 0 || phys_size.h <= 0 {
        return None;
    }
    let buf_size: Size<i32, smithay::utils::Buffer> = (phys_size.w, phys_size.h).into();

    let mut tex = OFFSCREEN_WIN_CACHE.with(|cache| {
        let mut map = cache.borrow_mut();
        if let Some((cached_sz, existing)) = map.get(win_id) {
            if *cached_sz == phys_size {
                return Some(existing.clone());
            }
        }
        if let Ok(new_tex) =
            <GlesRenderer as Offscreen<GlesTexture>>::create_buffer(renderer, Fourcc::Abgr8888, buf_size)
        {
            map.insert(win_id.clone(), (phys_size, new_tex.clone()));
            Some(new_tex)
        } else {
            None
        }
    })?;

    // Origin inside the offscreen texture so titlebar sits at (0, 0) and client surface at (0, tb_h)
    let off_local_loc = Point::from((-win_geo.loc.x, tb_h - win_geo.loc.y));
    let off_phys_loc: Point<i32, Physical> = off_local_loc.to_physical_precise_round(scale);
    let off_pointer = pointer_local - (local_loc - off_local_loc).to_f64();

    let mut inner_elems: Vec<OkayRenderElements> = Vec::new();
    if let Some(tb_elem) = crate::panel::render_titlebar_element(
        window,
        off_local_loc,
        off_pointer,
        is_focused,
        is_pinned,
        is_maximized,
        accent,
        stack_tabs,
        renderer,
        scale,
    ) {
        inner_elems.push(tb_elem);
    }
    let win_elements: Vec<OkayRenderElements> =
        window.render_elements(renderer, off_phys_loc, scale, 1.0);
    inner_elems.extend(win_elements);

    {
        let mut target = renderer.bind(&mut tex).ok()?;
        let mut frame = renderer
            .render(&mut target, phys_size, Transform::Normal)
            .ok()?;
        let dmg = Rectangle::from_size(phys_size);
        let _ = frame.clear(Color32F::TRANSPARENT, &[dmg]);
        let _ = draw_render_elements(&mut frame, scale, &inner_elems, &[dmg]);
        let _ = frame.finish().ok()?;
    }

    const ROUNDED_TEX_FRAG: &str = r#"
//_DEFINES
precision mediump float;
varying vec2 v_coords;
uniform float alpha;
uniform vec2 u_pos;
uniform vec2 u_size;
uniform float u_radius;
uniform float u_border_alpha;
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
    vec2 local_uv = clamp(v_coords, vec2(0.0), vec2(1.0));
    vec4 texel = texture2D(tex, local_uv);
    #ifdef NO_ALPHA
    texel.a = 1.0;
    #endif

    // Local pixel position inside this window's [0..u_size] bounds (origin top-left)
    vec2 px = local_uv * u_size + (u_pos - u_pos);
    float d = sdRoundedBox(px - u_size * 0.5, u_size * 0.5, u_radius);

    // Smooth anti-aliased clip across all 4 corners (top-left, top-right, bottom-left, bottom-right)
    float mask = 1.0 - smoothstep(-0.75, 0.75, d);

    // Continuous 1px inner hairline border around the entire rounded perimeter
    float border = (1.0 - smoothstep(0.0, 1.05, abs(d + 0.5))) * u_border_alpha;

    // Everything here is premultiplied: the clipped window texel, then the white hairline
    // composited *over* it with the standard premultiplied `src + dst * (1 - src.a)` operator.
    vec4 clipped = texel * mask;
    float b = clamp(border * mask, 0.0, 1.0);
    vec4 out_col = vec4(vec3(b), b) + clipped * (1.0 - b);
    gl_FragColor = out_col * alpha;
}
"#;

    thread_local! {
        static ROUNDED_TEX_SHADER: RefCell<Option<GlesTexProgram>> = const { RefCell::new(None) };
    }

    let program = ROUNDED_TEX_SHADER.with(|cell| {
        let mut borrow = cell.borrow_mut();
        if borrow.is_none() {
            if let Ok(prog) = renderer.compile_custom_texture_shader(
                ROUNDED_TEX_FRAG,
                &[
                    UniformName::new("u_pos", UniformType::_2f),
                    UniformName::new("u_size", UniformType::_2f),
                    UniformName::new("u_radius", UniformType::_1f),
                    UniformName::new("u_border_alpha", UniformType::_1f),
                ],
            ) {
                *borrow = Some(prog);
            }
        }
        borrow.clone()
    })?;

    let base_loc = local_loc + win_geo.loc - Point::from((0, tb_h));
    let (anim_rect, draw_radius) = open_anim_rect(base_loc, full_w, full_h, open_ease, corner_radius);
    let draw_logical_loc = anim_rect.loc;
    let draw_loc: Point<i32, Physical> = draw_logical_loc.to_physical_precise_round(scale);
    let draw_size = anim_rect.size;
    debug_assert!(open_ease < 0.999 || draw_size == logical_size);

    let tex_src: Rectangle<f64, Logical> = Rectangle::from_size(Size::from((
        phys_size.w.max(1) as f64,
        phys_size.h.max(1) as f64,
    )));
    let tex_elem = TextureRenderElement::from_texture_with_damage(
        Id::new(),
        renderer.context_id(),
        draw_loc.to_f64(),
        tex,
        1,
        Transform::Normal,
        Some(alpha),
        Some(tex_src),
        Some(draw_size),
        None,
        DamageSnapshot::empty(),
        Kind::Unspecified,
    );

    Some(OkayRenderElements::TexShader(TextureShaderElement::new(
        tex_elem,
        program,
        vec![
            Uniform::new("u_pos", [draw_logical_loc.x as f32, draw_logical_loc.y as f32]),
            Uniform::new("u_size", [draw_size.w as f32, draw_size.h as f32]),
            Uniform::new("u_radius", draw_radius),
            Uniform::new("u_border_alpha", border_alpha),
        ],
    )))
}

/// Compiles (once) and instantiates an OpenGL ES SDF rounded-corner shadow + 1px hairline border shader.
#[allow(dead_code)]
fn sdf_rounded_window_element(
    renderer: &mut GlesRenderer,
    area: Rectangle<i32, Logical>,
    radius: f32,
    pad: f32,
    border_alpha: f32,
    alpha: f32,
) -> Option<OkayRenderElements> {
    const SDF_FRAG: &str = r#"
precision mediump float;
varying vec2 v_coords;
uniform vec2 size;
uniform float alpha;
uniform float u_radius;
uniform float u_pad;
uniform float u_border_alpha;

float sdRoundedBox(vec2 p, vec2 b, float r) {
    vec2 q = abs(p) - b + vec2(r);
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
}

void main() {
    vec2 px = v_coords * size;
    vec2 half_size = size * 0.5;
    vec2 box_half = max(half_size - vec2(u_pad), vec2(1.0));
    vec2 p = px - half_size;
    float d = sdRoundedBox(p, box_half, u_radius);

    float shadow = 0.0;
    if (d > 0.0) {
        // Two-layer analytical SDF drop shadow: tight contact + soft ambient penumbra
        float contact = exp(-d * 0.42) * 0.34;
        float ambient = exp(-d * 0.14) * 0.22;
        shadow = contact + ambient;
    }

    float border = (1.0 - smoothstep(0.0, 1.0, abs(d + 0.5))) * u_border_alpha;
    float a = clamp((shadow + border) * alpha, 0.0, 1.0);
    gl_FragColor = vec4(vec3(border * alpha), a);
}
"#;

    thread_local! {
        static SDF_SHADER: RefCell<Option<GlesPixelProgram>> = const { RefCell::new(None) };
    }

    let program = SDF_SHADER.with(|cell| {
        let mut borrow = cell.borrow_mut();
        if borrow.is_none() {
            if let Ok(prog) = renderer.compile_custom_pixel_shader(
                SDF_FRAG,
                &[
                    UniformName::new("u_radius", UniformType::_1f),
                    UniformName::new("u_pad", UniformType::_1f),
                    UniformName::new("u_border_alpha", UniformType::_1f),
                ],
            ) {
                *borrow = Some(prog);
            }
        }
        borrow.clone()
    })?;

    Some(OkayRenderElements::Shader(PixelShaderElement::new(
        program,
        area,
        None,
        alpha,
        vec![
            Uniform::new("u_radius", radius),
            Uniform::new("u_pad", pad),
            Uniform::new("u_border_alpha", border_alpha),
        ],
        Kind::Unspecified,
    )))
}

/// Renders a soft, three-layer macOS-style window shadow (tight contact + key + wide ambient),
/// offset slightly downward. Interior pixels are discarded so translucent windows never darken.
pub fn window_shadow_element(
    renderer: &mut GlesRenderer,
    area: Rectangle<i32, Logical>,
    radius: f32,
    strength: f32,
    alpha: f32,
) -> Option<OkayRenderElements> {
    if area.size.w <= 0 || area.size.h <= 0 || alpha <= 0.005 || strength <= 0.0 {
        return None;
    }

    const WINDOW_SHADOW_FRAG: &str = r#"
precision mediump float;
varying vec2 v_coords;
uniform vec2 size;
uniform float alpha;
uniform float u_radius;
uniform float u_pad;
uniform float u_strength;

float sdRoundedBox(vec2 p, vec2 b, float r) {
    vec2 q = abs(p) - b + vec2(r);
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
}

float shadowLayer(vec2 p, vec2 b, float r, float dy, float blur, float opacity) {
    float d = sdRoundedBox(p - vec2(0.0, dy), b, r);
    float t = clamp(d / blur, 0.0, 1.0);
    // Gaussian-like falloff
    return opacity * (1.0 - smoothstep(0.0, 1.0, t)) * (d < 0.0 ? 1.0 : exp(-t * 2.2));
}

void main() {
    vec2 px = v_coords * size;
    vec2 half_size = size * 0.5;
    vec2 b = max(half_size - vec2(u_pad), vec2(1.0));
    vec2 p = px - half_size;
    if (sdRoundedBox(p, b, u_radius) < -0.5) {
        discard;
    }
    float a = shadowLayer(p, b, u_radius, 1.0, 2.5, 0.20)
            + shadowLayer(p, b, u_radius, 6.0, 14.0, 0.15)
            + shadowLayer(p, b, u_radius, 16.0, 36.0, 0.11);
    a = clamp(a * u_strength * alpha, 0.0, 1.0);
    gl_FragColor = vec4(0.0, 0.0, 0.0, a);
}
"#;

    thread_local! {
        static WINDOW_SHADOW_SHADER: RefCell<Option<GlesPixelProgram>> = const { RefCell::new(None) };
    }

    let program = WINDOW_SHADOW_SHADER.with(|cell| {
        let mut borrow = cell.borrow_mut();
        if borrow.is_none() {
            if let Ok(prog) = renderer.compile_custom_pixel_shader(
                WINDOW_SHADOW_FRAG,
                &[
                    UniformName::new("u_radius", UniformType::_1f),
                    UniformName::new("u_pad", UniformType::_1f),
                    UniformName::new("u_strength", UniformType::_1f),
                ],
            ) {
                *borrow = Some(prog);
            }
        }
        borrow.clone()
    })?;

    let pad = 52;
    let padded_area = Rectangle::new(
        area.loc - Point::from((pad, pad)),
        (area.size.w + pad * 2, area.size.h + pad * 2).into(),
    );

    Some(OkayRenderElements::Shader(PixelShaderElement::new(
        program,
        padded_area,
        None,
        alpha,
        vec![
            Uniform::new("u_radius", radius),
            Uniform::new("u_pad", pad as f32),
            Uniform::new("u_strength", strength),
        ],
        Kind::Unspecified,
    )))
}

/// Renders a soft SDF drop shadow around a floating panel `area`
/// (discards interior pixels so translucent panels never show dark shadow artifacts).
pub fn sdf_panel_shadow_element(
    renderer: &mut GlesRenderer,
    area: Rectangle<i32, Logical>,
    radius: f32,
    alpha: f32,
) -> Option<OkayRenderElements> {
    if area.size.w <= 0 || area.size.h <= 0 || alpha <= 0.005 {
        return None;
    }

    const SHADOW_FRAG: &str = r#"
precision mediump float;
varying vec2 v_coords;
uniform vec2 size;
uniform float alpha;
uniform float u_radius;
uniform float u_pad;

float sdRoundedBox(vec2 p, vec2 b, float r) {
    vec2 q = abs(p) - b + vec2(r);
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
}

void main() {
    vec2 px = v_coords * size;
    vec2 half_size = size * 0.5;
    vec2 box_half = max(half_size - vec2(u_pad), vec2(1.0));
    vec2 p = px - half_size - vec2(0.0, 2.5);
    float d = sdRoundedBox(p, box_half, u_radius);
    if (d <= 0.0) {
        discard;
    }
    float contact = exp(-d * 0.34) * 0.26;
    float ambient = exp(-d * 0.11) * 0.18;
    float a = clamp((contact + ambient) * alpha, 0.0, 1.0);
    gl_FragColor = vec4(0.0, 0.0, 0.0, a);
}
"#;

    thread_local! {
        static PANEL_SHADOW_SHADER: RefCell<Option<GlesPixelProgram>> = const { RefCell::new(None) };
    }

    let program = PANEL_SHADOW_SHADER.with(|cell| {
        let mut borrow = cell.borrow_mut();
        if borrow.is_none() {
            if let Ok(prog) = renderer.compile_custom_pixel_shader(
                SHADOW_FRAG,
                &[
                    UniformName::new("u_radius", UniformType::_1f),
                    UniformName::new("u_pad", UniformType::_1f),
                ],
            ) {
                *borrow = Some(prog);
            }
        }
        borrow.clone()
    })?;

    let pad = 16;
    let padded_area = Rectangle::new(
        area.loc - Point::from((pad, pad)),
        (area.size.w + pad * 2, area.size.h + pad * 2).into(),
    );

    Some(OkayRenderElements::Shader(PixelShaderElement::new(
        program,
        padded_area,
        None,
        alpha,
        vec![
            Uniform::new("u_radius", radius),
            Uniform::new("u_pad", pad as f32),
        ],
        Kind::Unspecified,
    )))
}

/// Emits the appropriate backdrop element for a UI panel based on the active `AppearanceMode`:
/// - `GlassBlur`: Dual-Kawase blurred backdrop clipped with an SDF rounded-rect mask, anti-banding
///   noise grain, and subtle 1px bright edge.
/// - `Solid` (Reduce Transparency): soft analytical SDF drop shadow around floating panels.
#[allow(clippy::too_many_arguments)]
pub fn panel_backdrop_element(
    state: &OkayState,
    renderer: &mut GlesRenderer,
    output: &Output,
    scale: Scale<f64>,
    key: &'static str,
    rect: Rectangle<i32, Logical>,
    radius: f32,
    alpha: f32,
) -> Option<OkayRenderElements> {
    match state.panel.appearance_mode {
        crate::panel::AppearanceMode::GlassBlur => {
            let pal = crate::panel::active_m3_palette();
            let (tint_rgb, tint_alpha, edge_alpha) = if pal.light_mode {
                ([242, 246, 252], 0.46, 0.55)
            } else {
                ([26, 30, 46], 0.26, 0.22)
            };
            crate::blur::blur_panel_element(
                renderer,
                output,
                scale,
                key,
                rect,
                radius,
                tint_rgb,
                tint_alpha,
                edge_alpha,
                alpha,
            )
        }
        crate::panel::AppearanceMode::Solid => {
            if radius <= 0.0 {
                None
            } else {
                sdf_panel_shadow_element(renderer, rect, radius, alpha)
            }
        }
    }
}

/// Computes the scaled rect and alpha for the Launcher animating with `render_launcher_genie_canvas`.
pub fn animated_launcher_backdrop_rect(
    rect: Rectangle<i32, Logical>,
    t: f32,
) -> (Rectangle<i32, Logical>, f32) {
    let x = t.clamp(0.0, 1.0);
    let ease = 1.0 - (1.0 - x).powi(4);
    let s = 0.95 + 0.05 * ease;
    let w = (rect.size.w as f32 * s).round().max(1.0) as i32;
    let h = (rect.size.h as f32 * s).round().max(1.0) as i32;
    let dx = (rect.size.w - w) / 2;
    let dy = rect.size.h - h;
    (
        Rectangle::new((rect.loc.x + dx, rect.loc.y + dy).into(), (w, h).into()),
        ease,
    )
}

/// Renders a subtle frosted-blur/glow veil over a newly opening window that smoothly fades out.
fn open_blur_veil_element(
    renderer: &mut GlesRenderer,
    area: Rectangle<i32, Logical>,
    radius: f32,
    blur_alpha: f32,
) -> Option<OkayRenderElements> {
    const BLUR_VEIL_FRAG: &str = r#"
precision mediump float;
varying vec2 v_coords;
uniform vec2 size;
uniform float alpha;
uniform float u_radius;

float sdRoundedBox(vec2 p, vec2 b, float r) {
    vec2 q = abs(p) - b + vec2(r);
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
}

void main() {
    vec2 px = v_coords * size;
    vec2 half_size = size * 0.5;
    float d = sdRoundedBox(px - half_size, max(half_size, vec2(1.0)), u_radius);
    if (d > 0.0) {
        discard;
    }
    float edge = 1.0 - smoothstep(-1.5, 0.0, d);
    float radial = 1.0 - clamp(length((v_coords - 0.5) * 1.45), 0.0, 1.0);
    float veil = (0.28 + 0.18 * radial) * alpha * edge;
    gl_FragColor = vec4(vec3(0.92, 0.94, 1.0) * veil, veil);
}
"#;

    thread_local! {
        static BLUR_VEIL_SHADER: RefCell<Option<GlesPixelProgram>> = const { RefCell::new(None) };
    }

    let program = BLUR_VEIL_SHADER.with(|cell| {
        let mut borrow = cell.borrow_mut();
        if borrow.is_none() {
            if let Ok(prog) = renderer.compile_custom_pixel_shader(
                BLUR_VEIL_FRAG,
                &[UniformName::new("u_radius", UniformType::_1f)],
            ) {
                *borrow = Some(prog);
            }
        }
        borrow.clone()
    })?;

    Some(OkayRenderElements::Shader(PixelShaderElement::new(
        program,
        area,
        None,
        blur_alpha.clamp(0.0, 1.0),
        vec![Uniform::new("u_radius", radius)],
        Kind::Unspecified,
    )))
}

/// Renders a single frame for `output` using `OutputDamageTracker`.
pub fn render_output<'a, 'd>(
    state: &mut OkayState,
    renderer: &mut GlesRenderer,
    framebuffer: &mut GlesTarget<'a>,
    damage_tracker: &'d mut OutputDamageTracker,
    output: &Output,
    age: usize,
) -> Result<RenderOutputResult<'d>, smithay::backend::renderer::damage::Error<GlesError>> {
    let scale = Scale::from(output.current_scale().fractional_scale());
    let elements = collect_output_elements(state, renderer, output, scale);
    let clear_color = Color32F::from(state.theme.background_color);

    damage_tracker.render_output(renderer, framebuffer, age, &elements, clear_color)
}

/// Sends Wayland frame callbacks to all mapped windows and layer-shell surfaces on `output`.
pub fn send_frame_callbacks(state: &OkayState, output: &Output) {
    let time = state.start_time.elapsed();

    for window in state.space.elements() {
        if state.workspaces.is_visible(window) {
            window.send_frame(output, time, Some(std::time::Duration::ZERO), |_, _| {
                Some(output.clone())
            });
        }
    }

    for x11 in &state.x11_override_redirect {
        if let Some(surface) = x11.wl_surface() {
            send_frames_surface_tree(&surface, output, time, Some(std::time::Duration::ZERO), |_, _| {
                Some(output.clone())
            });
        }
    }

    let layer_map = layer_map_for_output(output);
    for layer in layer_map.layers() {
        send_frames_surface_tree(
            layer.wl_surface(),
            output,
            time,
            Some(std::time::Duration::ZERO),
            |_, _| Some(output.clone()),
        );
    }
}
