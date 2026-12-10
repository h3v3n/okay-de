mod adshield;
mod activation;
mod animation;
mod auth;
mod blur;
mod desktop;
mod icons;
mod idle;
mod input;
mod overlays;
mod panel;
mod popover;
mod icon_set;
mod mimeapps;
mod notifications;
mod context_menu;
mod cursors;
mod keychord;
mod screenshot;
mod render;
mod screencopy;
mod session;
mod settings;
mod shell;
mod state;
mod ui;
mod system_backends;
mod window;
mod worker;
mod xwayland;

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::Path,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use calloop::{EventLoop, LoopHandle};
use smithay::{
    backend::{
        allocator::{
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
            Fourcc,
        },
        drm::{
            compositor::{DrmCompositor, FrameFlags},
            exporter::gbm::GbmFramebufferExporter,
            DrmDevice, DrmDeviceFd, DrmEvent, DrmNode, NodeType,
        },
        egl::{EGLContext, EGLDevice, EGLDisplay},
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        renderer::{
            damage::OutputDamageTracker,
            gles::GlesRenderer,
            ImportDma,
        },
        session::{libseat::LibSeatSession, Event as SessionEvent, Session},
        udev::{self, UdevBackend, UdevEvent},
        winit::{self, WinitEvent},
    },
    desktop::layer_map_for_output,
    output::{Mode as OutputMode, Output, PhysicalProperties, Subpixel},
    reexports::{
        drm::control::{connector, crtc, Device as ControlDevice},
        input::Libinput,
        rustix::fs::OFlags,
        wayland_server::Display,
    },
    utils::{DeviceFd, Scale, Transform},
    wayland::{dmabuf::DmabufFeedbackBuilder, socket::ListeningSocketSource},
};
use tracing_subscriber::EnvFilter;

use crate::{
    input::process_input_event,
    render::{render_output, send_frame_callbacks},
    state::{ClientState, OkayState},
};

const SUPPORTED_COLOR_FORMATS: &[Fourcc] = &[
    Fourcc::Argb8888,
    Fourcc::Xrgb8888,
    Fourcc::Abgr8888,
    Fourcc::Xbgr8888,
];

fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "Non-string panic payload".to_string()
        };
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown location>".to_string());
        let bt = std::backtrace::Backtrace::force_capture();
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let report = format!(
            "=== OKay DE Crash Report (unix={}) ===\nLocation: {}\nMessage: {}\nBacktrace:\n{}\n\n",
            ts, loc, payload, bt
        );

        let log_path = std::env::var_os("HOME")
            .map(|h| {
                std::path::PathBuf::from(h)
                    .join(".local")
                    .join("state")
                    .join("okay-de")
                    .join("crash.log")
            })
            .unwrap_or_else(|| std::path::PathBuf::from("/tmp/okay-de-crash.log"));
        if let Some(parent) = log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
        {
            use std::io::Write;
            let _ = f.write_all(report.as_bytes());
        }
        eprintln!("{}", report);
        prev(info);
    }));
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // `okay-de --export-cursor-pack <dir>`: write the built-in vector cursor pack and exit.
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--export-icon-theme") {
        let dir = args.get(i + 1).map(std::path::PathBuf::from).unwrap_or_else(|| "icons/okay-icons".into());
        let n = crate::icon_set::export_theme(&dir)?;
        println!("Exported {n} icons to {}", dir.display());
        return Ok(());
    }
    if let Some(i) = args.iter().position(|a| a == "--export-cursor-pack") {
        let dir = args.get(i + 1).map(std::path::PathBuf::from).unwrap_or_else(|| "cursors/packs/macOS".into());
        crate::cursors::export_builtin_pack(&dir)?;
        println!("Exported the built-in cursor pack to {}", dir.display());
        return Ok(());
    }
    install_panic_hook();
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    if std::env::var_os("OKAY_ICON_THEME").is_none() {
        std::env::set_var("OKAY_ICON_THEME", "okay-icons");
    }
    if std::env::var_os("GTK_ICON_THEME").is_none() {
        std::env::set_var("GTK_ICON_THEME", "okay-icons");
    }
    if std::env::var_os("QT_QPA_PLATFORMTHEME").is_none() {
        std::env::set_var("QT_QPA_PLATFORMTHEME", "gtk3");
    }
    if std::env::var_os("XCURSOR_THEME").is_none() {
        std::env::set_var("XCURSOR_THEME", crate::cursors::ACTIVE_THEME);
    }
    if std::env::var_os("XCURSOR_SIZE").is_none() {
        std::env::set_var("XCURSOR_SIZE", "24");
    }

    let force_winit = std::env::args().any(|a| a == "--winit");
    let force_drm = std::env::args().any(|a| a == "--drm");
    let is_nested = std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var_os("DISPLAY").is_some();

    let use_winit = if force_drm {
        false
    } else if force_winit {
        true
    } else {
        is_nested
    };

    if use_winit {
        tracing::info!("Starting OKay DE with Winit nested backend");
        run_winit()?;
    } else {
        tracing::info!("Starting OKay DE with DRM/KMS + libseat + libinput backend");
        run_drm()?;
    }

    Ok(())
}

// ============================================================================
// Wayland Display + Calloop Socket Setup
// ============================================================================

fn init_wayland_loop() -> Result<
    (
        EventLoop<'static, OkayState>,
        Display<OkayState>,
        OkayState,
    ),
    Box<dyn std::error::Error>,
> {
    let event_loop: EventLoop<'static, OkayState> = EventLoop::try_new()?;
    let display: Display<OkayState> = Display::new()?;

    let socket = ListeningSocketSource::new_auto()?;
    let socket_name = socket.socket_name().to_os_string();
    tracing::info!(?socket_name, "Listening on Wayland socket");

    event_loop
        .handle()
        .insert_source(socket, |client_stream, _, state| {
            if let Err(err) = state
                .display_handle
                .insert_client(client_stream, Arc::new(ClientState::default()))
            {
                tracing::warn!(?err, "Failed to insert Wayland client");
            }
        })?;

    let (worker_tx, worker_rx) = calloop::channel::channel::<crate::worker::WorkerResponse>();
    crate::worker::init_worker(worker_tx);
    crate::worker::dispatch(crate::worker::WorkerRequest::ScanDesktopApps);
    crate::worker::dispatch(crate::worker::WorkerRequest::RefreshSystemInfo);
    crate::worker::dispatch(crate::worker::WorkerRequest::PollPanelStatus);
    event_loop
        .handle()
        .insert_source(worker_rx, |event, _, state| {
            if let calloop::channel::Event::Msg(resp) = event {
                crate::worker::handle_response(state, resp);
            }
        })?;

    let mut state = OkayState::new(&display, event_loop.get_signal(), socket_name);
    crate::idle::init(&mut state, event_loop.handle());
    apply_ui_preview(&mut state);
    crate::cursors::ensure_builtin_pack_installed();
    crate::cursors::apply_prefs(&state.panel, true);

    Ok((event_loop, display, state))
}

/// Developer aid for UI work and screenshots: `OKAY_DE_UI_PREVIEW=settings:appearance,control_center`
/// opens the listed panels at startup (`settings[:tab]`, `control_center`, `notifications`,
/// `launcher`, `lock`, `toasts`, `tiling`, `light`, `dark`).
fn apply_ui_preview(state: &mut OkayState) {
    let Ok(spec) = std::env::var("OKAY_DE_UI_PREVIEW") else {
        return;
    };
    for item in spec.split(',').map(str::trim) {
        let (name, arg) = item.split_once(':').unwrap_or((item, ""));
        match name {
            "settings" => {
                state.settings.open = true;
                if !arg.is_empty() {
                    state.settings.select_tab_by_name(arg);
                }
            }
            "control_center" => state.overlays.control_center_open = true,
            "notifications" => state.overlays.notif_drawer_open = true,
            "launcher" => state.panel.launcher_open = true,
            "lock" => state.overlays.lock(),
            "tiling" => state.toggle_tiling(),
            "light" => state.panel.light_mode = true,
            "dark" => state.panel.light_mode = false,
            "toasts" => {
                state.overlays.push_notification("Steam", "Your download of Portal 2 has finished.");
                state.overlays.push_notification("Battery", "20% remaining — plug in soon.");
            }
            other => tracing::warn!(item = other, "Unknown OKAY_DE_UI_PREVIEW item"),
        }
    }
}

// ============================================================================
// Winit Nested Backend (Development & Debugging inside Wayland/X11)
// ============================================================================

fn target_frame_duration(state: &OkayState) -> Duration {
    if state.panel.target_refresh_hz >= 30 {
        return Duration::from_micros(1_000_000 / state.panel.target_refresh_hz as u64);
    }
    let max_refresh_mhz = state
        .space
        .outputs()
        .filter_map(|o| o.current_mode())
        .map(|m| m.refresh)
        .max()
        .unwrap_or(60_000);
    if max_refresh_mhz >= 120_000 {
        Duration::from_micros(8_333)
    } else {
        Duration::from_millis(16)
    }
}

fn run_winit() -> Result<(), Box<dyn std::error::Error>> {
    // Initialize Winit BEFORE overriding WAYLAND_DISPLAY so it connects to the host compositor.
    let (mut backend, winit_evt_loop) = winit::init::<GlesRenderer>()?;

    let (mut event_loop, mut display, mut state) = init_wayland_loop()?;
    std::env::set_var("WAYLAND_DISPLAY", &state.socket_name);
    init_winit_dmabuf_global(&mut state, backend.renderer());
    // Own XWayland on a fresh display number: safe nested, never touches the host's X server.
    crate::xwayland::start(&event_loop.handle(), &mut state);
    crate::session::start_session_services(true);
    state.spawn_autostart();

    let size = backend.window_size();
    let mode = OutputMode {
        size,
        refresh: 60_000,
    };

    let output = Output::new(
        "okay-winit-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "OKay DE".into(),
            model: "Winit Virtual Output".into(),
        },
    );
    output.create_global::<OkayState>(&state.display_handle);
    output.change_current_state(
        Some(mode),
        Some(Transform::Flipped180),
        None,
        Some((0, 0).into()),
    );
    output.set_preferred(mode);
    state.space.map_output(&output, (0, 0));
    let logical_winit = state
        .space
        .output_geometry(&output)
        .map(|g| g.size)
        .unwrap_or(mode.size.to_f64().to_logical(1.0).to_i32_round());
    state.pointer_location = (
        (logical_winit.w as f64) * 0.5,
        (logical_winit.h as f64) * 0.5,
    )
        .into();

    let mut damage_tracker = OutputDamageTracker::from_output(&output);

    // Render and submit the initial frame immediately so the nested Wayland window maps.
    {
        let age = backend.buffer_age().unwrap_or(0);
        let (renderer, mut framebuffer) = backend.bind()?;
        let _ = render_output(
            &mut state,
            renderer,
            &mut framebuffer,
            &mut damage_tracker,
            &output,
            age,
        );
    }
    if let Err(err) = backend.submit(None) {
        tracing::warn!(?err, "Initial Winit submit failed");
    }
    backend.window().request_redraw();

    event_loop
        .handle()
        .insert_source(winit_evt_loop, move |event, _, state| match event {
            WinitEvent::Resized { size, scale_factor } => {
                let new_mode = OutputMode {
                    size,
                    refresh: 60_000,
                };
                output.change_current_state(
                    Some(new_mode),
                    None,
                    Some(smithay::output::Scale::Fractional(scale_factor)),
                    None,
                );
                output.set_preferred(new_mode);
                layer_map_for_output(&output).arrange();
            }
            WinitEvent::Input(input_event) => {
                process_input_event(state, input_event);
            }
            WinitEvent::Redraw => {
                let age = backend.buffer_age().unwrap_or(0);
                let frame_ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let Ok((renderer, mut framebuffer)) = backend.bind() else {
                        tracing::warn!("Winit EGL bind failed; skipping frame");
                        return;
                    };
                    if let Err(err) = render_output(
                        state,
                        renderer,
                        &mut framebuffer,
                        &mut damage_tracker,
                        &output,
                        age,
                    ) {
                        tracing::warn!(?err, "Winit render_output failed");
                    }
                    if !state.pending_screencopies.is_empty() {
                        let scale = Scale::from(output.current_scale().fractional_scale());
                        crate::screencopy::process_pending_screencopies(
                            state,
                            renderer,
                            &output,
                            scale,
                        );
                    }
                    if state.pending_native_screenshot.is_some() {
                        let scale = Scale::from(output.current_scale().fractional_scale());
                        crate::screencopy::capture_native_screenshot(
                            state,
                            renderer,
                            &output,
                            scale,
                        );
                    }
                }));
                if frame_ok.is_err() {
                    tracing::error!("Recovered from panic during Winit frame render");
                }
                if let Err(err) = backend.submit(None) {
                    tracing::warn!(?err, "Winit submit failed");
                }
                // Color picking binds an offscreen texture, which detaches the window's EGL
                // surface from the context. Run it only after the frame has been swapped;
                // the next `backend.bind()` makes the window surface current again.
                if state.pending_color_pick.is_some() {
                    let scale = Scale::from(output.current_scale().fractional_scale());
                    let pick_ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        crate::screencopy::capture_pixel_color(
                            state,
                            backend.renderer(),
                            &output,
                            scale,
                        );
                    }));
                    if pick_ok.is_err() {
                        state.pending_color_pick = None;
                        tracing::error!("Recovered from panic during Winit color pick");
                    }
                }
                send_frame_callbacks(state, &output);
                backend.window().request_redraw();
            }
            WinitEvent::CloseRequested => {
                state.running = false;
                state.loop_signal.stop();
            }
            WinitEvent::Focus(_) => {}
        })?;

    while state.running {
        event_loop.dispatch(Some(target_frame_duration(&state)), &mut state)?;
        state.poll_config_hot_reload();
        state.process_hot_corners();
        state.adshield.poll_updates();
        if state.last_status_poll.elapsed() >= Duration::from_secs(5) {
            state.last_status_poll = Instant::now();
            crate::worker::dispatch(crate::worker::WorkerRequest::PollPanelStatus);
        }
        display.dispatch_clients(&mut state)?;
        display.flush_clients()?;
        crate::xwayland::sync_x11_geometry(&mut state);
        crate::idle::update(&mut state);
        crate::session::sync_gtk_theme(state.panel.light_mode, state.panel.accent_rgb());
        state.space.refresh();
        state.popups.cleanup();
    }

    Ok(())
}

// ============================================================================
// DRM/KMS + GBM + EGL/GLES + libseat + libinput Backend (Bare-Metal TTY)
// ============================================================================

type OkayDrmCompositor = DrmCompositor<
    GbmAllocator<DrmDeviceFd>,
    GbmFramebufferExporter<DrmDeviceFd>,
    (),
    DrmDeviceFd,
>;

struct DrmOutputState {
    connector: connector::Handle,
    output: Output,
    compositor: OkayDrmCompositor,
    #[allow(dead_code)]
    damage_tracker: OutputDamageTracker,
    frame_pending: bool,
    pending_since: Option<Instant>,
}

struct DrmBackendData {
    session: LibSeatSession,
    devices: HashMap<DrmNode, DrmDeviceData>,
    dev_to_node: HashMap<smithay::reexports::rustix::fs::Dev, DrmNode>,
    primary_gpu: Option<DrmNode>,
    used_crtcs: HashSet<(DrmNode, crtc::Handle)>,
}

struct DrmDeviceData {
    drm_device: DrmDevice,
    gbm: GbmDevice<DrmDeviceFd>,
    renderer: GlesRenderer,
    outputs: HashMap<crtc::Handle, DrmOutputState>,
}

fn run_drm() -> Result<(), Box<dyn std::error::Error>> {
    let (mut event_loop, mut display, mut state) = init_wayland_loop()?;
    std::env::set_var("WAYLAND_DISPLAY", &state.socket_name);
    // Before the session services, so DISPLAY is exported to D-Bus/systemd with WAYLAND_DISPLAY.
    crate::xwayland::start(&event_loop.handle(), &mut state);
    crate::session::start_session_services(false);
    // org.freedesktop.Notifications - DRM only, a nested compositor must not take the host's.
    state.overlays.notify_out = crate::notifications::start(&event_loop.handle());
    state.spawn_autostart();

    let (session, notifier) = LibSeatSession::new()?;
    let seat_name = session.seat();

    let udev_backend = UdevBackend::new(&seat_name)?;
    let mut libinput_context =
        Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(session.clone().into());
    libinput_context
        .udev_assign_seat(&seat_name)
        .map_err(|_| "Failed to assign udev seat to libinput")?;

    let libinput_backend = LibinputInputBackend::new(libinput_context.clone());
    event_loop
        .handle()
        .insert_source(libinput_backend, |mut event, _, state| {
            match &mut event {
                smithay::backend::input::InputEvent::DeviceAdded { device } => {
                    let is_pointer = device.has_capability(
                        smithay::reexports::input::DeviceCapability::Pointer,
                    );
                    tracing::info!(
                        name = device.name(),
                        sysname = device.sysname(),
                        is_pointer,
                        "Libinput device added"
                    );
                    let _ = device.config_send_events_set_mode(
                        smithay::reexports::input::SendEventsMode::ENABLED,
                    );
                    if is_pointer {
                        let _ = device.config_tap_set_enabled(true);
                        let _ = device.config_accel_set_speed(0.0);
                        let desired_profile = if state.pointer_accel_disabled {
                            smithay::reexports::input::AccelProfile::Flat
                        } else {
                            smithay::reexports::input::AccelProfile::Adaptive
                        };
                        let supported = device.config_accel_profiles();
                        if supported.contains(&desired_profile) {
                            let _ = device.config_accel_set_profile(desired_profile);
                        } else if supported.contains(&smithay::reexports::input::AccelProfile::Flat)
                        {
                            let _ = device.config_accel_set_profile(
                                smithay::reexports::input::AccelProfile::Flat,
                            );
                        }
                    }
                    state.libinput_devices.push(device.clone());
                }
                smithay::backend::input::InputEvent::DeviceRemoved { device } => {
                    tracing::info!(name = device.name(), "Libinput device removed");
                    state.libinput_devices.retain(|d| d != device);
                }
                _ => {}
            }
            process_input_event(state, event);
        })?;

    let drm_data = Rc::new(RefCell::new(DrmBackendData {
        session: session.clone(),
        devices: HashMap::new(),
        dev_to_node: HashMap::new(),
        primary_gpu: udev::primary_gpu(&seat_name)
            .ok()
            .flatten()
            .and_then(|p| DrmNode::from_path(p).ok()),
        used_crtcs: HashSet::new(),
    }));

    let loop_handle = event_loop.handle();
    for (dev_id, path) in udev_backend.device_list() {
        let mut data = drm_data.borrow_mut();
        if let Err(err) =
            on_drm_device_added(&loop_handle, &mut state, &drm_data, &mut data, dev_id, path)
        {
            tracing::warn!(?err, ?path, "Failed to initialize DRM device");
        }
    }
    rearrange_drm_outputs(&mut state, &drm_data.borrow());

    // Monitor hotplug udev events (Added / Changed / Removed)
    let drm_data_udev = Rc::clone(&drm_data);
    let udev_loop_handle = event_loop.handle();
    event_loop
        .handle()
        .insert_source(udev_backend, move |event, _, state| {
            let mut data = drm_data_udev.borrow_mut();
            match event {
                UdevEvent::Added { device_id, path } => {
                    tracing::info!(?path, "Udev DRM device added");
                    if let Err(err) = on_drm_device_added(
                        &udev_loop_handle,
                        state,
                        &drm_data_udev,
                        &mut data,
                        device_id,
                        &path,
                    ) {
                        tracing::warn!(?err, ?path, "Failed to hotplug-add DRM device");
                    } else {
                        rearrange_drm_outputs(state, &data);
                        state.retile_workspace();
                    }
                }
                UdevEvent::Changed { device_id } => {
                    tracing::info!(?device_id, "Udev DRM device changed (connector hotplug)");
                    if let Err(err) = on_drm_device_changed(state, &mut data, device_id) {
                        tracing::warn!(?err, "Failed to handle DRM connector hotplug");
                    } else {
                        rearrange_drm_outputs(state, &data);
                        state.retile_workspace();
                    }
                }
                UdevEvent::Removed { device_id } => {
                    tracing::info!(?device_id, "Udev DRM device removed");
                    on_drm_device_removed(state, &mut data, device_id);
                    rearrange_drm_outputs(state, &data);
                    state.retile_workspace();
                }
            }
        })?;

    // Monitor VT switching via libseat
    let drm_data_vt = Rc::clone(&drm_data);
    event_loop
        .handle()
        .insert_source(notifier, move |event, _, state| match event {
            SessionEvent::PauseSession => {
                libinput_context.suspend();
                tracing::info!("Session paused (VT switch)");
            }
            SessionEvent::ActivateSession => {
                if let Err(err) = libinput_context.resume() {
                    tracing::error!(?err, "Failed to resume libinput after VT switch");
                }
                if let Ok(mut data) = drm_data_vt.try_borrow_mut() {
                    for dev in data.devices.values_mut() {
                        for out_state in dev.outputs.values_mut() {
                            let _ = out_state.compositor.reset_state();
                            out_state.compositor.reset_buffers();
                            out_state.frame_pending = false;
                            out_state.pending_since = None;
                        }
                    }
                }
                state.blur_dirty = true;
                tracing::info!("Session resumed");
            }
        })?;

    // Main DRM frame & Wayland event loop
    while state.running {
        event_loop.dispatch(Some(target_frame_duration(&state)), &mut state)?;
        // Drain any burst of high-polling-rate (e.g. 2000Hz) input events before rendering
        for _ in 0..2 {
            if event_loop.dispatch(Some(Duration::ZERO), &mut state).is_err() {
                break;
            }
        }
        state.poll_config_hot_reload();
        state.process_hot_corners();
        state.adshield.poll_updates();

        // Render active DRM outputs when not waiting for a VBlank flip
        {
            let mut data = drm_data.borrow_mut();
            let frame_flags = FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT
                | FrameFlags::ALLOW_OVERLAY_PLANE_SCANOUT;
            for dev in data.devices.values_mut() {
                for out_state in dev.outputs.values_mut() {
                    let vblank_timed_out = out_state
                        .pending_since
                        .is_some_and(|t| t.elapsed() > Duration::from_millis(150));
                    if out_state.frame_pending && !vblank_timed_out {
                        continue;
                    }
                    let scale = Scale::from(out_state.output.current_scale().fractional_scale());
                    let frame_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        let elements = crate::render::collect_output_elements(
                            &mut state,
                            &mut dev.renderer,
                            &out_state.output,
                            scale,
                        );
                        let clear_color = smithay::backend::renderer::Color32F::from(
                            state.theme.background_color,
                        );

                        match out_state.compositor.render_frame(
                            &mut dev.renderer,
                            &elements,
                            clear_color,
                            frame_flags,
                        ) {
                            Ok(res) => {
                                if !res.is_empty {
                                    match out_state.compositor.queue_frame(()) {
                                        Ok(()) => {
                                            out_state.frame_pending = true;
                                            out_state.pending_since = Some(Instant::now());
                                        }
                                        Err(err) => {
                                            tracing::debug!(?err, "DRM queue_frame skipped/failed");
                                            out_state.frame_pending = false;
                                            out_state.pending_since = None;
                                        }
                                    }
                                }
                                send_frame_callbacks(&state, &out_state.output);
                            }
                            Err(err) => {
                                tracing::debug!(?err, "DRM render_frame skipped/failed");
                            }
                        }

                        if !state.pending_screencopies.is_empty() {
                            crate::screencopy::process_pending_screencopies(
                                &mut state,
                                &mut dev.renderer,
                                &out_state.output,
                                scale,
                            );
                        }
                        if let Some((_, region_opt)) = &state.pending_native_screenshot {
                            let region_opt = *region_opt;
                            let matches_out = if let Some(r) = region_opt {
                                state
                                    .space
                                    .output_geometry(&out_state.output)
                                    .map(|g| g.overlaps(r))
                                    .unwrap_or(true)
                            } else {
                                state
                                    .output_under_pointer()
                                    .map(|o| o == out_state.output)
                                    .unwrap_or(true)
                            };
                            if matches_out {
                                crate::screencopy::capture_native_screenshot(
                                    &mut state,
                                    &mut dev.renderer,
                                    &out_state.output,
                                    scale,
                                );
                            }
                        }
                        if let Some(pick_pt) = state.pending_color_pick {
                            let matches_out = state
                                .space
                                .output_geometry(&out_state.output)
                                .map(|g| g.contains(pick_pt))
                                .unwrap_or(true);
                            if matches_out {
                                crate::screencopy::capture_pixel_color(
                                    &mut state,
                                    &mut dev.renderer,
                                    &out_state.output,
                                    scale,
                                );
                            }
                        }
                    }));
                    if frame_res.is_err() {
                        tracing::error!("Recovered from panic during DRM output frame render");
                    }
                }
            }
        }

        if state.last_status_poll.elapsed() >= Duration::from_secs(5) {
            state.last_status_poll = Instant::now();
            crate::worker::dispatch(crate::worker::WorkerRequest::PollPanelStatus);
        }

        display.dispatch_clients(&mut state)?;
        display.flush_clients()?;
        crate::xwayland::sync_x11_geometry(&mut state);
        crate::idle::update(&mut state);
        crate::session::sync_gtk_theme(state.panel.light_mode, state.panel.accent_rgb());
        state.space.refresh();
        state.popups.cleanup();
    }

    Ok(())
}

fn init_drm_connector_output(
    state: &mut OkayState,
    node: DrmNode,
    drm_device: &mut DrmDevice,
    gbm: &GbmDevice<DrmDeviceFd>,
    renderer: &GlesRenderer,
    res_handles: &smithay::reexports::drm::control::ResourceHandles,
    conn_handle: connector::Handle,
    used_crtcs: &mut HashSet<(DrmNode, crtc::Handle)>,
) -> Result<Option<(crtc::Handle, DrmOutputState)>, Box<dyn std::error::Error>> {
    let conn = drm_device.get_connector(conn_handle, false)?;
    if conn.state() != connector::State::Connected {
        return Ok(None);
    }
    let Some(mode) = conn.modes().first().copied() else {
        return Ok(None);
    };

    let Some(encoder_handle) = conn
        .current_encoder()
        .or_else(|| conn.encoders().first().copied())
    else {
        return Ok(None);
    };
    let encoder = drm_device.get_encoder(encoder_handle)?;
    let crtc_handle = encoder
        .crtc()
        .filter(|c| !used_crtcs.contains(&(node, *c)))
        .or_else(|| {
            res_handles
                .filter_crtcs(encoder.possible_crtcs())
                .into_iter()
                .find(|c| !used_crtcs.contains(&(node, *c)))
        });
    let Some(crtc_handle) = crtc_handle else {
        tracing::warn!(connector = ?conn.interface(), "No free CRTC available for connected output");
        return Ok(None);
    };
    used_crtcs.insert((node, crtc_handle));

    let surface = drm_device.create_surface(crtc_handle, mode, &[conn.handle()])?;
    let allocator = GbmAllocator::new(
        gbm.clone(),
        GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
    );
    let exporter = GbmFramebufferExporter::new(gbm.clone(), Some(node));

    let phys_size = conn.size().unwrap_or((0, 0));
    let output_name = format!("{:?}-{}", conn.interface(), conn.interface_id());
    let output = Output::new(
        output_name.clone(),
        PhysicalProperties {
            size: (phys_size.0 as i32, phys_size.1 as i32).into(),
            subpixel: Subpixel::Unknown,
            make: "OKay DE".into(),
            model: "DRM/KMS Output".into(),
        },
    );
    let wl_mode = OutputMode::from(mode);
    for m in conn.modes() {
        output.add_mode(OutputMode::from(*m));
    }
    output.create_global::<OkayState>(&state.display_handle);
    output.change_current_state(
        Some(wl_mode),
        Some(Transform::Normal),
        None,
        Some((0, 0).into()),
    );
    output.set_preferred(wl_mode);
    state.space.map_output(&output, (0, 0));

    let renderer_formats = renderer
        .egl_context()
        .dmabuf_render_formats()
        .iter()
        .copied();

    let compositor = DrmCompositor::new(
        &output,
        surface,
        None,
        allocator,
        exporter,
        SUPPORTED_COLOR_FORMATS.iter().copied(),
        renderer_formats,
        drm_device.cursor_size(),
        Some(gbm.clone()),
    )?;

    let damage_tracker = OutputDamageTracker::from_output(&output);
    tracing::info!(
        output = %output_name,
        ?crtc_handle,
        w = wl_mode.size.w,
        h = wl_mode.size.h,
        "Initialized DRM/KMS output"
    );

    Ok(Some((
        crtc_handle,
        DrmOutputState {
            connector: conn_handle,
            output,
            compositor,
            damage_tracker,
            frame_pending: false,
            pending_since: None,
        },
    )))
}

fn rearrange_drm_outputs(state: &mut OkayState, drm_data: &DrmBackendData) {
    let mut x = 0i32;
    let mut max_w = 1280i32;
    let mut max_h = 720i32;

    for dev in drm_data.devices.values() {
        for out_state in dev.outputs.values() {
            let mode_size = out_state
                .output
                .current_mode()
                .map(|m| m.size)
                .unwrap_or_else(|| (1280, 720).into());
            out_state
                .output
                .change_current_state(None, None, None, Some((x, 0).into()));
            state.space.map_output(&out_state.output, (x, 0));
            layer_map_for_output(&out_state.output).arrange();
            x += mode_size.w;
            max_w = x.max(1);
            max_h = max_h.max(mode_size.h);
        }
    }

    if !state.pointer_location.x.is_finite()
        || !state.pointer_location.y.is_finite()
        || (state.pointer_location.x == 0.0 && state.pointer_location.y == 0.0)
    {
        state.pointer_location.x = (max_w as f64) * 0.5;
        state.pointer_location.y = (max_h as f64) * 0.5;
    } else {
        state.pointer_location.x = state.pointer_location.x.clamp(0.0, (max_w - 1) as f64);
        state.pointer_location.y = state.pointer_location.y.clamp(0.0, (max_h - 1) as f64);
    }
}

fn on_drm_device_added(
    loop_handle: &LoopHandle<'static, OkayState>,
    state: &mut OkayState,
    drm_data_rc: &Rc<RefCell<DrmBackendData>>,
    drm_data: &mut DrmBackendData,
    dev_id: smithay::reexports::rustix::fs::Dev,
    path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let node = match DrmNode::from_path(path) {
        Ok(n) if n.ty() == NodeType::Primary => n,
        Ok(_) => return Ok(()),
        Err(err) => return Err(Box::new(err)),
    };

    if drm_data.devices.contains_key(&node) {
        return Ok(());
    }

    if drm_data.primary_gpu.is_some() && drm_data.primary_gpu != Some(node) {
        tracing::info!(?node, "Skipping secondary GPU");
        return Ok(());
    }

    let fd = drm_data
        .session
        .open(path, OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK)?;
    let device_fd = DrmDeviceFd::new(DeviceFd::from(fd));

    let (mut drm_device, drm_notifier) = DrmDevice::new(device_fd.clone(), true)?;
    let gbm = GbmDevice::new(device_fd)?;

    let egl_display = unsafe { EGLDisplay::new(gbm.clone())? };
    let egl_context = EGLContext::new(&egl_display)?;
    let renderer = unsafe { GlesRenderer::new(egl_context)? };

    let mut outputs = HashMap::new();
    let res_handles = drm_device.resource_handles()?;

    for conn_handle in res_handles.connectors() {
        if let Some((crtc_handle, out_state)) = init_drm_connector_output(
            state,
            node,
            &mut drm_device,
            &gbm,
            &renderer,
            &res_handles,
            *conn_handle,
            &mut drm_data.used_crtcs,
        )? {
            outputs.insert(crtc_handle, out_state);
        }
    }

    let drm_data_vblank = Rc::clone(drm_data_rc);
    loop_handle.insert_source(drm_notifier, move |event, _meta, _state| match event {
        DrmEvent::VBlank(crtc) => {
            if let Ok(mut data) = drm_data_vblank.try_borrow_mut() {
                if let Some(dev) = data.devices.get_mut(&node) {
                    if let Some(out_state) = dev.outputs.get_mut(&crtc) {
                        if let Err(err) = out_state.compositor.frame_submitted() {
                            tracing::debug!(?err, ?crtc, "DRM frame_submitted warning");
                        }
                        out_state.frame_pending = false;
                        out_state.pending_since = None;
                    }
                }
            }
        }
        DrmEvent::Error(err) => {
            tracing::error!(?err, "DRM error event");
        }
    })?;

    if state.dmabuf_global.is_none() {
        init_drm_dmabuf_global(state, drm_data_rc, node, &renderer);
    }

    drm_data.dev_to_node.insert(dev_id, node);
    drm_data.devices.insert(
        node,
        DrmDeviceData {
            drm_device,
            gbm,
            renderer,
            outputs,
        },
    );

    Ok(())
}

fn on_drm_device_changed(
    state: &mut OkayState,
    drm_data: &mut DrmBackendData,
    dev_id: smithay::reexports::rustix::fs::Dev,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(&node) = drm_data.dev_to_node.get(&dev_id) else {
        return Ok(());
    };
    let Some(dev) = drm_data.devices.get_mut(&node) else {
        return Ok(());
    };

    let res_handles = dev.drm_device.resource_handles()?;
    let mut disconnected_crtcs = Vec::new();
    let mut active_connectors = HashSet::new();

    for (&crtc_handle, out_state) in &dev.outputs {
        let conn = dev.drm_device.get_connector(out_state.connector, false)?;
        if conn.state() != connector::State::Connected {
            disconnected_crtcs.push(crtc_handle);
        } else {
            active_connectors.insert(out_state.connector);
        }
    }

    for crtc_handle in disconnected_crtcs {
        if let Some(out_state) = dev.outputs.remove(&crtc_handle) {
            tracing::info!(output = %out_state.output.name(), "Unplugged DRM output");
            state.space.unmap_output(&out_state.output);
            drm_data.used_crtcs.remove(&(node, crtc_handle));
        }
    }

    for &conn_handle in res_handles.connectors() {
        if active_connectors.contains(&conn_handle) {
            continue;
        }
        if let Some((crtc_handle, out_state)) = init_drm_connector_output(
            state,
            node,
            &mut dev.drm_device,
            &dev.gbm,
            &dev.renderer,
            &res_handles,
            conn_handle,
            &mut drm_data.used_crtcs,
        )? {
            dev.outputs.insert(crtc_handle, out_state);
        }
    }

    Ok(())
}

fn on_drm_device_removed(
    state: &mut OkayState,
    drm_data: &mut DrmBackendData,
    dev_id: smithay::reexports::rustix::fs::Dev,
) {
    let Some(node) = drm_data.dev_to_node.remove(&dev_id) else {
        return;
    };
    if let Some(mut dev) = drm_data.devices.remove(&node) {
        for (crtc_handle, out_state) in dev.outputs.drain() {
            tracing::info!(output = %out_state.output.name(), "Removed DRM output");
            state.space.unmap_output(&out_state.output);
            drm_data.used_crtcs.remove(&(node, crtc_handle));
        }
    }
    if drm_data.devices.is_empty() {
        // The GPU backing the dmabuf global is gone; a re-added GPU creates a fresh one.
        if let Some(global) = state.dmabuf_global.take() {
            state
                .dmabuf_state
                .destroy_global::<OkayState>(&state.display_handle, global);
        }
        state.dmabuf_import_hook = None;
    }
}

// ============================================================================
// linux-dmabuf global (hardware-accelerated client buffers)
// ============================================================================

/// Creates the linux-dmabuf v4 global for the DRM backend. The default feedback points clients at
/// the GPU's render node, and client buffers are test-imported into that GPU's GLES renderer.
fn init_drm_dmabuf_global(
    state: &mut OkayState,
    drm_data_rc: &Rc<RefCell<DrmBackendData>>,
    node: DrmNode,
    renderer: &GlesRenderer,
) {
    let formats = renderer.dmabuf_formats();
    if formats.iter().next().is_none() {
        tracing::warn!(?node, "Renderer reports no dmabuf formats; linux-dmabuf disabled");
        return;
    }
    let render_node = node
        .node_with_type(NodeType::Render)
        .and_then(Result::ok)
        .unwrap_or(node);
    let global = match DmabufFeedbackBuilder::new(render_node.dev_id(), formats.clone()).build() {
        Ok(feedback) => state
            .dmabuf_state
            .create_global_with_default_feedback::<OkayState>(&state.display_handle, &feedback),
        Err(err) => {
            tracing::warn!(?err, "dmabuf feedback unavailable; falling back to linux-dmabuf v3");
            state
                .dmabuf_state
                .create_global::<OkayState>(&state.display_handle, formats)
        }
    };

    // Weak: OkayState must not keep the backend alive (and must not form an Rc cycle).
    let drm_data_weak = Rc::downgrade(drm_data_rc);
    state.dmabuf_import_hook = Some(Box::new(move |dmabuf| {
        let Some(drm_data) = drm_data_weak.upgrade() else {
            return false;
        };
        // Client requests are dispatched outside backend borrows; if it is ever busy, accept and
        // let the render path reject a broken buffer instead of failing a valid one.
        let Ok(mut data) = drm_data.try_borrow_mut() else {
            return true;
        };
        data.devices
            .get_mut(&node)
            .is_some_and(|dev| dev.renderer.import_dmabuf(dmabuf, None).is_ok())
    }));
    state.dmabuf_global = Some(global);
    tracing::info!(?render_node, "linux-dmabuf enabled (GPU-accelerated client buffers)");
}

/// Nested (winit) backend: v4 when the host EGL exposes a render node, v3 otherwise.
/// No import hook: the renderer is owned by the winit event source.
fn init_winit_dmabuf_global(state: &mut OkayState, renderer: &mut GlesRenderer) {
    let formats = renderer.dmabuf_formats();
    if formats.iter().next().is_none() {
        tracing::warn!("Winit renderer reports no dmabuf formats; linux-dmabuf disabled");
        return;
    }
    let render_node = EGLDevice::device_for_display(renderer.egl_context().display())
        .ok()
        .and_then(|dev| dev.try_get_render_node().ok().flatten());
    let feedback = render_node
        .and_then(|node| DmabufFeedbackBuilder::new(node.dev_id(), formats.clone()).build().ok());
    let global = match feedback {
        Some(feedback) => state
            .dmabuf_state
            .create_global_with_default_feedback::<OkayState>(&state.display_handle, &feedback),
        None => state
            .dmabuf_state
            .create_global::<OkayState>(&state.display_handle, formats),
    };
    state.dmabuf_global = Some(global);
    tracing::info!(?render_node, "linux-dmabuf enabled (winit)");
}
