//! Bare-metal DRM/KMS + GBM + EGL/GLES + libseat + libinput + udev backend for **NEON DE**.
//!
//! Enables standalone bare-metal Wayland sessions (e.g. launched from SDDM/GDM via `neon-session`)
//! with multi-connector discovery, VBlank-synchronized pageflips, DMA-BUF acceleration,
//! software cursor rendering, and safe VT pause/resume.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    os::fd::AsFd,
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use neon_ipc::default_socket_path;
use neon_renderer::{
    BlurSettings, FALLBACK_CLEAR_COLOR, LOCK_CURTAIN_COLOR, NeonRenderElement, NeonRenderer,
    screenshot::{capture_output_rgba, capture_output_to_png},
};
use smithay::{
    reexports::wayland_server::Resource,
    backend::{
        allocator::{
            Fourcc,
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
        },
        drm::{
            DrmDevice, DrmDeviceFd, DrmEvent, DrmEventMetadata, DrmEventTime, DrmNode, NodeType,
            compositor::FrameFlags,
            exporter::gbm::GbmFramebufferExporter,
            output::{DrmOutput, DrmOutputManager, DrmOutputRenderElements},
        },
        egl::{EGLContext, EGLDisplay},
        input::InputEvent,
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        renderer::{ImportDma, gles::GlesRenderer},
        session::{Event as SessionEvent, Session, libseat::LibSeatSession},
        udev::UdevBackend,
    },
    desktop::{layer_map_for_output, utils::OutputPresentationFeedback},
    output::{Mode as OutputMode, Output, PhysicalProperties, Subpixel},
    reexports::{
        calloop::{
            EventLoop, Interest, Mode as TriggerMode, PostAction,
            generic::Generic,
            timer::{TimeoutAction, Timer},
        },
        drm::control::{Device as ControlDevice, connector, crtc},
        input::{Device as LibinputDevice, DeviceCapability, Libinput},
        rustix::fs::OFlags,
        wayland_protocols::wp::presentation_time::server::wp_presentation_feedback,
        wayland_server::Display,
    },
    utils::{DeviceFd, Monotonic, Time, Transform},
    wayland::socket::ListeningSocketSource,
};
use tracing::{error, info, warn};

use crate::{
    input::process_input_event,
    ipc::IpcServer,
    state::{NeonState, output_refresh_interval},
    wayland::xwayland::spawn_xwayland,
};

type NeonDrmManager = DrmOutputManager<
    GbmAllocator<DrmDeviceFd>,
    GbmFramebufferExporter<DrmDeviceFd>,
    Option<OutputPresentationFeedback>,
    DrmDeviceFd,
>;
type NeonDrmOutput = DrmOutput<
    GbmAllocator<DrmDeviceFd>,
    GbmFramebufferExporter<DrmDeviceFd>,
    Option<OutputPresentationFeedback>,
    DrmDeviceFd,
>;

/// Configuration for running the bare-metal DRM/KMS backend.
#[derive(Debug, Clone)]
pub struct DrmConfig {
    pub socket_name: Option<String>,
    pub ipc_socket: Option<PathBuf>,
    pub spawn_shell: bool,
    pub enable_xwayland: bool,
    pub startup_command: Option<String>,
    pub startup_args: Vec<String>,
    pub reduced_motion: bool,
    pub shadows_enabled: bool,
    pub blur_enabled: bool,
    pub safe_mode: bool,
}

struct ActiveDrmOutput {
    crtc: crtc::Handle,
    output: Output,
    drm_output: NeonDrmOutput,
    drm_modes: Vec<smithay::reexports::drm::control::Mode>,
    neon_renderer: NeonRenderer,
    pending_vblank_since: Option<std::time::Instant>,
}

struct DrmRuntime {
    manager: NeonDrmManager,
    renderer: GlesRenderer,
    outputs: HashMap<crtc::Handle, ActiveDrmOutput>,
    paused: bool,
}

/// Runs the NEON DE Wayland compositor directly on bare-metal Linux DRM/KMS + libseat + libinput.
pub fn run_drm(config: DrmConfig) -> Result<()> {
    let mut event_loop: EventLoop<NeonState> =
        EventLoop::try_new().context("Failed to create calloop event loop")?;
    let display: Display<NeonState> = Display::new().context("Failed to create Wayland display")?;

    let listening_socket = match &config.socket_name {
        Some(name) => ListeningSocketSource::with_name(name)
            .with_context(|| format!("Failed to bind Wayland socket '{name}'"))?,
        None => {
            ListeningSocketSource::new_auto().context("Failed to bind automatic Wayland socket")?
        }
    };
    let socket_name = listening_socket.socket_name().to_os_string();
    let ipc_path = config
        .ipc_socket
        .clone()
        .unwrap_or_else(|| default_socket_path(&socket_name.to_string_lossy()));

    info!(
        wayland_display = ?socket_name,
        ipc_socket = %ipc_path.display(),
        safe_mode = config.safe_mode,
        "Starting NEON DE bare-metal DRM/KMS compositor"
    );

    // 1. Open libseat session (handles seatd / systemd-logind DRM & input fd privileges safely).
    let (mut session, session_notifier) = LibSeatSession::new()
        .context("Failed to initialize libseat session (is seatd or systemd-logind active?)")?;
    let seat_name = session.seat();

    let mut state = NeonState::new(
        &display,
        event_loop.handle(),
        event_loop.get_signal(),
        socket_name.clone(),
    );
    state.backend_name = "drm-kms".to_string();
    state.safe_mode = config.safe_mode;
    {
        let mut session_for_vt = session.clone();
        state.vt_switch_hook = Some(Box::new(move |vt| {
            if let Err(err) = session_for_vt.change_vt(vt) {
                warn!(vt, ?err, "Failed to switch VT via libseat");
            }
        }));
    }

    let loaded_cfg = neon_config::load_or_default(&neon_config::default_config_path());
    state.apply_config(loaded_cfg);
    if config.safe_mode {
        state.effects.config.reduced_motion = true;
        state.effects.config.shadows_enabled = false;
        state.effects.config.blur_enabled = false;
    }
    if config.reduced_motion {
        state.effects.config.reduced_motion = true;
    }
    if !config.shadows_enabled {
        state.effects.config.shadows_enabled = false;
    }
    if !config.blur_enabled {
        state.effects.config.blur_enabled = false;
    }
    state.ipc_socket_path = Some(ipc_path.clone());

    let ipc_server = Rc::new(RefCell::new(
        IpcServer::bind(ipc_path).context("Failed to bind NEON DE IPC socket")?,
    ));

    // 2. Discover GPUs via udev and open the primary DRM node with connected outputs.
    let udev_backend = UdevBackend::new(&seat_name)
        .with_context(|| format!("Failed to initialize udev DRM backend for seat '{seat_name}'"))?;
    let gpu_paths: Vec<PathBuf> = udev_backend
        .device_list()
        .map(|(_, path)| path.to_path_buf())
        .collect();
    if gpu_paths.is_empty() {
        bail!("No DRM GPU devices found on seat '{seat_name}'");
    }

    let mut selected_drm = None;
    for path in &gpu_paths {
        let fd = match session.open(
            path,
            OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK,
        ) {
            Ok(fd) => fd,
            Err(err) => {
                warn!(?path, ?err, "Skipping DRM device that could not be opened");
                continue;
            }
        };
        let drm_fd = DrmDeviceFd::new(DeviceFd::from(fd));
        let Ok((drm_dev, drm_notifier)) = DrmDevice::new(drm_fd.clone(), false) else {
            continue;
        };
        let has_connected = drm_dev
            .resource_handles()
            .ok()
            .map(|res| {
                res.connectors().iter().any(|&c| {
                    drm_dev
                        .get_connector(c, false)
                        .is_ok_and(|info| info.state() == connector::State::Connected)
                })
            })
            .unwrap_or(false);
        if has_connected || selected_drm.is_none() {
            info!(?path, has_connected, "Selected DRM KMS device");
            selected_drm = Some((path.clone(), drm_fd, drm_dev, drm_notifier));
            if has_connected {
                break;
            }
        }
    }

    let (gpu_path, drm_fd, drm_device, drm_notifier) =
        selected_drm.context("Failed to open any usable DRM KMS device")?;

    // 3. Initialize GBM + EGL + GLES renderer + DrmOutputManager.
    let gbm = GbmDevice::new(drm_fd.clone())
        .with_context(|| format!("Failed to create GBM device on {}", gpu_path.display()))?;
    let egl_display = unsafe { EGLDisplay::new(gbm.clone()) }
        .context("Failed to initialize EGLDisplay on GBM device")?;
    let egl_context = EGLContext::new(&egl_display).context("Failed to create EGLContext")?;
    let mut renderer = unsafe { GlesRenderer::new(egl_context) }
        .context("Failed to initialize GlesRenderer on DRM/GBM")?;

    let render_formats: Vec<_> = renderer
        .egl_context()
        .dmabuf_render_formats()
        .iter()
        .copied()
        .collect();
    let dmabuf_formats = renderer.dmabuf_formats();

    let allocator = GbmAllocator::new(
        gbm.clone(),
        GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
    );
    let drm_node = DrmNode::from_file(drm_fd.as_fd()).ok();
    let exporter = GbmFramebufferExporter::new(gbm.clone(), drm_node);
    let mut manager = DrmOutputManager::new(
        drm_device,
        allocator,
        exporter,
        Some(gbm),
        [Fourcc::Argb8888, Fourcc::Xrgb8888],
        render_formats,
    );

    // 4. Discover connected connectors, bind CRTCs, and create NEON DE outputs.
    let mut active_outputs: HashMap<crtc::Handle, ActiveDrmOutput> = HashMap::new();
    let mut used_crtcs: HashSet<crtc::Handle> = HashSet::new();
    let mut next_output_x: i32 = 0;
    let resources = manager
        .device()
        .resource_handles()
        .context("Failed to query DRM resource handles")?;

    for &conn_handle in resources.connectors() {
        let Ok(conn_info) = manager.device().get_connector(conn_handle, true) else {
            continue;
        };
        if conn_info.state() != connector::State::Connected {
            continue;
        }
        let Some(&mode) = conn_info
            .modes()
            .iter()
            .find(|m| {
                m.mode_type()
                    .contains(smithay::reexports::drm::control::ModeTypeFlags::PREFERRED)
            })
            .or_else(|| conn_info.modes().first())
        else {
            continue;
        };

        let chosen_crtc = conn_info
            .current_encoder()
            .and_then(|enc| manager.device().get_encoder(enc).ok())
            .and_then(|enc| enc.crtc())
            .filter(|c| !used_crtcs.contains(c))
            .or_else(|| {
                conn_info.encoders().iter().find_map(|&enc_h| {
                    let enc = manager.device().get_encoder(enc_h).ok()?;
                    resources
                        .filter_crtcs(enc.possible_crtcs())
                        .into_iter()
                        .find(|c| !used_crtcs.contains(c))
                })
            });

        let Some(crtc_handle) = chosen_crtc else {
            warn!(?conn_handle, "No free CRTC available for connected output");
            continue;
        };

        let conn_name = format!("{:?}-{}", conn_info.interface(), conn_info.interface_id());
        let (phys_w, phys_h) = conn_info.size().unwrap_or((0, 0));
        let output = Output::new(
            conn_name.clone(),
            PhysicalProperties {
                size: (phys_w as i32, phys_h as i32).into(),
                subpixel: Subpixel::HorizontalRgb,
                make: "NEON DE".into(),
                model: conn_name.clone(),
            },
        );
        let output_mode = OutputMode::from(mode);
        output.change_current_state(
            Some(output_mode),
            Some(Transform::Normal),
            Some(smithay::output::Scale::Fractional(1.0)),
            Some((0, 0).into()),
        );
        output.set_preferred(output_mode);

        let empty_elements: DrmOutputRenderElements<GlesRenderer, NeonRenderElement> =
            DrmOutputRenderElements::default();
        match manager.initialize_output(
            crtc_handle,
            mode,
            &[conn_handle],
            &output,
            None,
            &mut renderer,
            &empty_elements,
        ) {
            Ok(drm_output) => {
                let neon_renderer = NeonRenderer::new(&mut renderer, &output);
                let drm_modes: Vec<_> = conn_info.modes().to_vec();
                let mut available_modes: Vec<neon_output::DisplayMode> = drm_modes
                    .iter()
                    .map(|m| {
                        let om = OutputMode::from(*m);
                        neon_output::DisplayMode {
                            width: om.size.w,
                            height: om.size.h,
                            refresh_mhz: om.refresh,
                        }
                    })
                    .collect();
                available_modes.sort_by(|a, b| {
                    b.width
                        .cmp(&a.width)
                        .then_with(|| b.height.cmp(&a.height))
                        .then_with(|| b.refresh_mhz.cmp(&a.refresh_mhz))
                });
                available_modes.dedup();
                state.register_output_with_modes(
                    output.clone(),
                    (next_output_x, 0).into(),
                    available_modes,
                );
                next_output_x += output_mode.size.w;
                info!(
                    connector = %conn_name,
                    width = output_mode.size.w,
                    height = output_mode.size.h,
                    refresh_mhz = output_mode.refresh,
                    modes = drm_modes.len(),
                    "Initialized bare-metal DRM/KMS output"
                );
                used_crtcs.insert(crtc_handle);
                active_outputs.insert(
                    crtc_handle,
                    ActiveDrmOutput {
                        crtc: crtc_handle,
                        output,
                        drm_output,
                        drm_modes,
                        neon_renderer,
                        pending_vblank_since: None,
                    },
                );
            }
            Err(err) => {
                warn!(connector = %conn_name, ?err, "Failed to initialize DRM output");
            }
        }
    }

    if active_outputs.is_empty() {
        bail!("No connected DRM/KMS displays could be initialized");
    }

    let runtime = Rc::new(RefCell::new(DrmRuntime {
        manager,
        renderer,
        outputs: active_outputs,
        paused: false,
    }));

    // Advertise DMA-BUF v4 (with default DmabufFeedback) backed by the DRM GLES render node.
    {
        let render_dev_id = drm_node
            .and_then(|n| n.node_with_type(NodeType::Render).and_then(Result::ok).or(Some(n)))
            .map(|n| n.dev_id());
        let rt_for_dmabuf = Rc::clone(&runtime);
        state.enable_dmabuf(
            dmabuf_formats,
            render_dev_id,
            Box::new(move |dmabuf| {
                rt_for_dmabuf
                    .borrow_mut()
                    .renderer
                    .import_dmabuf(dmabuf, None)
                    .is_ok()
            }),
        );
    }

    // 5. Initialize libinput bound to the libseat session & track keyboard LEDs.
    let keyboard_devices: Rc<RefCell<Vec<LibinputDevice>>> = Rc::new(RefCell::new(Vec::new()));
    {
        let kbds_for_hook = Rc::clone(&keyboard_devices);
        state.led_sync_hook = Some(Box::new(move |led_state| {
            sync_libinput_keyboard_leds(&mut kbds_for_hook.borrow_mut(), led_state);
        }));
    }

    let mut libinput_ctx =
        Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(session.clone().into());
    libinput_ctx
        .udev_assign_seat(&seat_name)
        .map_err(|()| anyhow::anyhow!("Failed to assign libinput seat '{seat_name}'"))?;
    // `udev_assign_seat()` populates libinput's internal event queue synchronously without
    // leaving unread bytes on its epoll fd; drain those initial `DeviceAdded` events right away
    // so keyboards, touchpads, mice, and hardware LEDs attach immediately at session boot rather
    // than waiting until the next kernel udev/input event arrives.
    if let Err(err) = libinput_ctx.dispatch() {
        warn!(?err, "Initial libinput dispatch failed");
    } else {
        use smithay::reexports::input::event::{DeviceEvent as LibinputDeviceEvent, EventTrait};
        for raw_ev in &mut libinput_ctx {
            if let smithay::reexports::input::Event::Device(LibinputDeviceEvent::Added(added)) =
                raw_ev
            {
                let mut device = added.device();
                attach_libinput_device(&mut device, &state, &keyboard_devices);
                process_input_event::<LibinputInputBackend>(
                    &mut state,
                    InputEvent::DeviceAdded { device },
                );
            }
        }
    }
    let libinput_for_session = libinput_ctx.clone();
    let libinput_backend = LibinputInputBackend::new(libinput_ctx);

    let kbds_for_events = Rc::clone(&keyboard_devices);
    event_loop
        .handle()
        .insert_source(libinput_backend, move |mut event, _, state| {
            match &mut event {
                InputEvent::DeviceAdded { device } => {
                    attach_libinput_device(device, state, &kbds_for_events);
                }
                InputEvent::DeviceRemoved { device } => {
                    let sysname = device.sysname().to_string();
                    kbds_for_events
                        .borrow_mut()
                        .retain(|existing| existing.sysname() != sysname);
                }
                _ => {}
            }
            let should_flush = !matches!(
                event,
                InputEvent::DeviceAdded { .. } | InputEvent::DeviceRemoved { .. }
            );
            process_input_event(state, event);
            if should_flush {
                let _ = state.display_handle.flush_clients();
            }
        })
        .map_err(|err| anyhow::anyhow!("Failed to insert libinput event source: {err}"))?;

    // 6. Handle VT switch pause/resume via libseat.
    {
        let rt_for_session = Rc::clone(&runtime);
        let mut libinput_ctrl = libinput_for_session;
        let kbds_for_session = Rc::clone(&keyboard_devices);
        event_loop
            .handle()
            .insert_source(session_notifier, move |event, _, state| match event {
                SessionEvent::PauseSession => {
                    info!("VT switched away — pausing DRM and libinput");
                    libinput_ctrl.suspend();
                    let mut rt = rt_for_session.borrow_mut();
                    rt.paused = true;
                    rt.manager.pause();
                }
                SessionEvent::ActivateSession => {
                    info!("VT reactivated — resuming DRM and libinput");
                    libinput_ctrl.suspend();
                    if let Err(()) = libinput_ctrl.resume() {
                        warn!("Failed to resume libinput context");
                    }
                    let cur_leds = state
                        .seat
                        .get_keyboard()
                        .map(|k| k.led_state())
                        .unwrap_or_default();
                    sync_libinput_keyboard_leds(&mut kbds_for_session.borrow_mut(), cur_leds);
                    let mut rt = rt_for_session.borrow_mut();
                    if let Err(err) = rt.manager.activate(false) {
                        warn!(?err, "Failed to reactivate DRM device");
                    }
                    for out in rt.outputs.values_mut() {
                        out.pending_vblank_since = None;
                        out.drm_output.reset_buffers();
                    }
                    rt.paused = false;
                }
            })
            .map_err(|err| anyhow::anyhow!("Failed to insert libseat notifier: {err}"))?;
    }

    // 7. Handle DRM VBlank completion notifications (fires wp_presentation_feedback & triggers
    //    immediate VSync-locked redraw if dirty).
    {
        let rt_for_drm = Rc::clone(&runtime);
        event_loop
            .handle()
            .insert_source(drm_notifier, move |event, meta, state| match event {
                DrmEvent::VBlank(crtc_handle) => {
                    let mut rt = rt_for_drm.borrow_mut();
                    if let Some(out) = rt.outputs.get_mut(&crtc_handle) {
                        match out.drm_output.frame_submitted() {
                            Ok(Some(Some(mut feedback))) => {
                                let (tp, flags) = resolve_drm_presentation_time(
                                    meta.as_ref(),
                                    state.clock.now(),
                                );
                                let seq =
                                    meta.as_ref().map(|m| u64::from(m.sequence)).unwrap_or(0);
                                let refresh = output_refresh_interval(&out.output);
                                feedback.presented(tp, refresh, seq, flags);
                            }
                            Ok(_) => {}
                            Err(err) => {
                                warn!(?crtc_handle, ?err, "DRM frame_submitted error");
                            }
                        }
                        out.pending_vblank_since = None;
                    }
                    if state.needs_redraw {
                        render_all_drm_outputs(&mut rt, state);
                    }
                }
                DrmEvent::Error(err) => {
                    error!(?err, "DRM device event error");
                }
            })
            .map_err(|err| anyhow::anyhow!("Failed to insert DRM notifier: {err}"))?;
    }

    // 7b. Register incoming IPC socket accepts into calloop for instant non-polling IPC response.
    {
        let ipc_for_accept = Rc::clone(&ipc_server);
        let fd = ipc_for_accept
            .borrow()
            .listener()
            .try_clone()
            .context("Failed to clone IPC listener socket")?;
        event_loop
            .handle()
            .insert_source(
                Generic::new(fd, Interest::READ, TriggerMode::Level),
                move |_, _, state| {
                    ipc_for_accept.borrow_mut().poll_requests(state);
                    Ok(PostAction::Continue)
                },
            )
            .map_err(|err| anyhow::anyhow!("Failed to insert IPC listener source: {err}"))?;
    }

    // 8. Wire Wayland socket & client dispatch.
    event_loop
        .handle()
        .insert_source(listening_socket, |client_stream, _, state| {
            state.insert_client(client_stream);
        })
        .map_err(|err| anyhow::anyhow!("Failed to insert Wayland socket source: {err}"))?;

    let display_cell = Rc::new(RefCell::new(display));
    {
        let display_for_fd = Rc::clone(&display_cell);
        let poll_fd = display_for_fd
            .borrow_mut()
            .backend()
            .poll_fd()
            .try_clone_to_owned()
            .context("Failed to clone Wayland display poll fd")?;

        event_loop
            .handle()
            .insert_source(
                Generic::new(poll_fd, Interest::READ, TriggerMode::Level),
                move |_, _, state| {
                    let mut disp = display_for_fd.borrow_mut();
                    if let Err(err) = disp.dispatch_clients(state) {
                        error!(?err, "Failed to dispatch Wayland clients");
                    }
                    Ok(PostAction::Continue)
                },
            )
            .map_err(|err| anyhow::anyhow!("Failed to insert display poll source: {err}"))?;
    }

    // 9. Frame pacing & IPC timer (dynamically paced to highest active output refresh rate).
    {
        let rt_for_timer = Rc::clone(&runtime);
        let ipc_for_timer = Rc::clone(&ipc_server);
        event_loop
            .handle()
            .insert_source(
                Timer::from_duration(Duration::from_millis(16)),
                move |_, _, state| {
                    ipc_for_timer.borrow_mut().poll_requests(state);
                    let next_delay = {
                        let mut rt = rt_for_timer.borrow_mut();
                        let has_pending_work = state.needs_redraw
                            || !state.pending_drm_mode_changes.is_empty()
                            || state.pending_screenshot.is_some()
                            || !state.pending_screencopy_frames.is_empty()
                            || !state.pending_screencast_previews.is_empty()
                            || !state.pending_close_ghosts.is_empty()
                            || !state.pending_overlay_anims.is_empty();
                        let any_ready_or_stalled = !rt.paused
                            && rt.outputs.values().any(|o| {
                                o.pending_vblank_since
                                    .map_or(true, |s| s.elapsed() > Duration::from_millis(45))
                            });
                        if has_pending_work && any_ready_or_stalled {
                            render_all_drm_outputs(&mut rt, state);
                        }
                        let max_hz = rt
                            .outputs
                            .values()
                            .filter_map(|a| a.output.current_mode())
                            .map(|m| (f64::from(m.refresh) / 1000.0).clamp(30.0, 360.0))
                            .fold(60.0_f64, f64::max);
                        let frame_us = (1_000_000.0 / max_hz).round() as u64;
                        Duration::from_micros(frame_us.clamp(2_700, 33_333))
                    };
                    TimeoutAction::ToDuration(next_delay)
                },
            )
            .map_err(|err| anyhow::anyhow!("Failed to insert DRM frame timer: {err}"))?;
    }

    if config.enable_xwayland {
        spawn_xwayland(&mut state);
    }
    if config.spawn_shell {
        spawn_sibling_binary(&state, "neon-shell");
    }
    if let Some(program) = &config.startup_command {
        state.spawn_client(program, &config.startup_args);
    }

    info!(
        wayland_display = ?state.socket_name,
        "NEON DE bare-metal DRM/KMS compositor is ready"
    );

    let rt_for_idle = Rc::clone(&runtime);
    event_loop
        .run(None, &mut state, |state| {
            state.cleanup_dead_windows();
            if let Some(ref bridge) = state.xdnd_bridge {
                bridge.borrow_mut().pump_wayland();
            }
            {
                let mut display = display_cell.borrow_mut();
                if let Err(err) = display.dispatch_clients(state) {
                    warn!(?err, "Error dispatching Wayland clients during idle");
                }
                // Flush queued pointer/scroll/configure events before GPU compositing and DRM
                // atomic commit so clients start scrolling/rendering immediately in parallel.
                if let Err(err) = display.flush_clients() {
                    warn!(?err, "Error flushing Wayland clients before render");
                }
            }
            // Render immediately on Wayland commits or input when an output is not waiting on
            // VBlank, eliminating unsynchronized timer latency and beat-frequency frame drops.
            if state.needs_redraw {
                let mut rt = rt_for_idle.borrow_mut();
                let any_ready = !rt.paused
                    && rt
                        .outputs
                        .values()
                        .any(|o| o.pending_vblank_since.is_none());
                if any_ready {
                    render_all_drm_outputs(&mut rt, state);
                }
            }
            let mut display = display_cell.borrow_mut();
            if let Err(err) = display.flush_clients() {
                warn!(?err, "Error flushing Wayland clients");
            }
        })
        .context("Error while running DRM calloop event loop")?;

    info!("NEON DE bare-metal DRM/KMS compositor shut down cleanly");
    Ok(())
}

fn attach_libinput_device(
    device: &mut LibinputDevice,
    state: &NeonState,
    keyboard_devices: &Rc<RefCell<Vec<LibinputDevice>>>,
) {
    let is_kbd = device.has_capability(DeviceCapability::Keyboard);
    let is_ptr = device.has_capability(DeviceCapability::Pointer);
    let is_touch = device.has_capability(DeviceCapability::Touch);
    crate::input::apply_libinput_device_config(device, &state.config.input);
    if is_kbd {
        let cur_leds = state
            .seat
            .get_keyboard()
            .map(|k| k.led_state())
            .unwrap_or_default();
        let mut dev = device.clone();
        dev.led_update(cur_leds.into());
        let mut list = keyboard_devices.borrow_mut();
        if !list
            .iter()
            .any(|existing| existing.sysname() == dev.sysname())
        {
            list.push(dev);
        }
    }
    info!(
        device = %device.name(),
        keyboard = is_kbd,
        pointer = is_ptr,
        touch = is_touch,
        "Attached libinput device"
    );
}

fn sync_libinput_keyboard_leds(
    devices: &mut [LibinputDevice],
    led_state: smithay::input::keyboard::LedState,
) {
    let leds: smithay::reexports::input::Led = led_state.into();
    for dev in devices.iter_mut() {
        dev.led_update(leds);
    }
}

fn spawn_sibling_binary(state: &NeonState, binary_name: &str) {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(binary_name);
        if sibling.exists() {
            state.spawn_client(&sibling.to_string_lossy(), &[]);
            return;
        }
    }
    state.spawn_client(binary_name, &[]);
}

fn render_all_drm_outputs(rt: &mut DrmRuntime, state: &mut NeonState) {
    if rt.paused {
        return;
    }

    // Apply any pending hardware DRM mode / refresh-rate switches before rendering.
    if !state.pending_drm_mode_changes.is_empty() {
        let mode_changes = std::mem::take(&mut state.pending_drm_mode_changes);
        let empty_elements: DrmOutputRenderElements<GlesRenderer, NeonRenderElement> =
            DrmOutputRenderElements::default();
        for (out_name, target_w, target_h, target_mhz) in mode_changes {
            if let Some(active) = rt
                .outputs
                .values_mut()
                .find(|a| a.output.name() == out_name)
            {
                let chosen = active
                    .drm_modes
                    .iter()
                    .copied()
                    .filter(|m| {
                        let om = OutputMode::from(*m);
                        om.size.w == target_w && om.size.h == target_h
                    })
                    .min_by_key(|m| (OutputMode::from(*m).refresh - target_mhz).abs());
                if let Some(drm_mode) = chosen {
                    match active
                        .drm_output
                        .use_mode(drm_mode, &mut rt.renderer, &empty_elements)
                    {
                        Ok(()) => {
                            let new_om = OutputMode::from(drm_mode);
                            active
                                .output
                                .change_current_state(Some(new_om), None, None, None);
                            active.pending_vblank_since = None;
                            info!(
                                output = %out_name,
                                width = new_om.size.w,
                                height = new_om.size.h,
                                refresh_mhz = new_om.refresh,
                                "Applied hardware DRM/KMS display mode switch"
                            );
                        }
                        Err(err) => {
                            warn!(
                                output = %out_name,
                                target_w,
                                target_h,
                                target_mhz,
                                ?err,
                                "Failed to apply DRM/KMS mode switch"
                            );
                        }
                    }
                }
            }
        }
    }

    let is_locked = state.is_locked();
    let animating = if !is_locked {
        let anim = state.sync_scene_graph();
        let _dirty = state.scene.take_dirty_regions();
        anim
    } else {
        false
    };
    let had_pending_redraw = state.needs_redraw;
    state.needs_redraw = animating;

    let blur = BlurSettings {
        enabled: state.effects.config.blur_enabled
            && !state.config.appearance.reduce_blur
            && state.effects.config.blur_strength > 0.01,
        strength: state.effects.config.blur_strength,
        corner_radius: state.effects.config.corner_radius,
        animations_enabled: state.effects.config.enabled && !state.effects.config.reduced_motion,
        speed_scale: state.effects.config.speed_scale as f32,
        android_opaque_chrome: neon_config::normalize_ui_style(&state.config.appearance.ui_style)
            == "android",
    };
    let cursor_theme = state.config.appearance.cursor_theme.clone();
    let cursor_size = state.config.appearance.cursor_size;
    let pointer_loc = state.pointer_location;
    let now = state.clock.now();

    let crtcs: Vec<crtc::Handle> = rt.outputs.keys().copied().collect();
    for active in rt.outputs.values_mut() {
        active
            .neon_renderer
            .set_motion_config(blur.animations_enabled, blur.speed_scale);
        active
            .neon_renderer
            .set_dynamic_island_glass(&state.dynamic_island_glass_regions);
    }
    if !state.pending_overlay_anims.is_empty() {
        let anims = std::mem::take(&mut state.pending_overlay_anims);
        for active in rt.outputs.values_mut() {
            for (ns, opening) in &anims {
                active.neon_renderer.trigger_overlay_anim(ns, *opening);
            }
        }
    }
    if !state.pending_close_ghosts.is_empty() {
        let ghosts = std::mem::take(&mut state.pending_close_ghosts);
        for active in rt.outputs.values_mut() {
            active
                .neon_renderer
                .ingest_close_ghosts(&mut rt.renderer, &active.output, &ghosts);
        }
        state.needs_redraw = true;
    }
    // Fulfill queued native screenshot capture cleanly via offscreen GLES readback.
    if let Some((shot_path, region)) = state.pending_screenshot.take()
        && let Some(&primary_crtc) = crtcs.first()
        && let Some(active) = rt.outputs.get_mut(&primary_crtc)
    {
        match capture_output_to_png(
            &mut rt.renderer,
            &mut active.neon_renderer,
            &active.output,
            &state.scene,
            blur,
            is_locked,
            region,
            |id| state.managed_windows.get(&id),
            &shot_path,
        ) {
            Ok(()) => state.notify_screenshot_saved(shot_path),
            Err(err) => warn!(%err, "Failed to capture DRM screenshot"),
        }
    }

    // Fulfill queued fast GPU preview thumbnails for neon-screencast-picker.
    if !state.pending_screencast_previews.is_empty() {
        let previews = std::mem::take(&mut state.pending_screencast_previews);
        if let Some(&primary_crtc) = crtcs.first()
            && let Some(active) = rt.outputs.get_mut(&primary_crtc)
        {
            crate::wayland::screencopy::fulfill_screencast_previews(
                &mut rt.renderer,
                &mut active.neon_renderer,
                &active.output,
                state,
                previews,
            );
        }
    }

    // Fulfill queued zwlr_screencopy_frame_v1 requests (OBS Studio / xdg-desktop-portal-wlr / grim).
    if !state.pending_screencopy_frames.is_empty() {
        let frames = std::mem::take(&mut state.pending_screencopy_frames);
        let now_dur: Duration = now.into();
        let or_popups: Vec<_> = state
            .override_redirect_windows
            .iter()
            .filter_map(|w| {
                let loc = state
                    .space
                    .element_location(w)
                    .or_else(|| w.x11_surface().map(|s| s.geometry().loc))?;
                Some((w, loc))
            })
            .collect();

        for pending in frames {
            if !pending.frame.is_alive() {
                continue;
            }
            let target_crtc = crtcs
                .iter()
                .copied()
                .find(|c| {
                    rt.outputs
                        .get(c)
                        .is_some_and(|a| a.output.name() == pending.output_name)
                })
                .or_else(|| crtcs.first().copied());

            let Some(crtc_h) = target_crtc else {
                pending.frame.failed();
                continue;
            };
            let Some(active) = rt.outputs.get_mut(&crtc_h) else {
                pending.frame.failed();
                continue;
            };

            let extra_top = if pending.overlay_cursor {
                active
                    .neon_renderer
                    .sync_cursor_config(&cursor_theme, cursor_size);
                let scale_f = active.output.current_scale().fractional_scale();
                let output_origin = active.output.current_location();
                active.neon_renderer.cursor_elements(
                    &mut rt.renderer,
                    pointer_loc,
                    output_origin,
                    scale_f,
                    &state.cursor_status,
                )
            } else {
                Vec::new()
            };

            let lock_surface = if is_locked {
                state.lock_state.surface_for_output(&active.output.name())
            } else {
                None
            };

            match &pending.target {
                crate::wayland::screencopy::ScreencopyTarget::Dmabuf(dmabuf) => {
                    let mut dmabuf = dmabuf.clone();
                    match crate::wayland::screencopy::fulfill_screencopy_dmabuf(
                        &mut rt.renderer,
                        &mut active.neon_renderer,
                        &active.output,
                        state,
                        blur,
                        is_locked,
                        lock_surface,
                        &or_popups,
                        extra_top,
                        pending.overlay_cursor,
                        now_dur,
                        &mut dmabuf,
                    ) {
                        Ok(()) => {
                            crate::wayland::screencopy::emit_screencopy_ready(&pending, now_dur);
                        }
                        Err(err) => {
                            warn!(%err, "Failed DMA-BUF zwlr_screencopy_frame_v1 on DRM");
                            pending.frame.failed();
                        }
                    }
                }
                crate::wayland::screencopy::ScreencopyTarget::Shm(buffer) => {
                    if let Err(err) = capture_output_rgba(
                        &mut rt.renderer,
                        &mut active.neon_renderer,
                        &active.output,
                        &state.scene,
                        blur,
                        is_locked,
                        lock_surface,
                        &or_popups,
                        extra_top,
                        |id| state.managed_windows.get(&id),
                        |rgba, w, h| {
                            crate::wayland::screencopy::complete_screencopy_shm_frame(
                                &pending, buffer, rgba, w, h, now_dur,
                            );
                            Ok(())
                        },
                    ) {
                        warn!(%err, "Failed SHM zwlr_screencopy_frame_v1 on DRM");
                        pending.frame.failed();
                    }
                }
            }
        }
    }

    let mut deferred_for_vblank = false;
    for crtc_handle in crtcs {
        let Some(active) = rt.outputs.get_mut(&crtc_handle) else {
            continue;
        };
        if let Some(since) = active.pending_vblank_since {
            if since.elapsed() < Duration::from_millis(500) {
                deferred_for_vblank = true;
                continue;
            }
            warn!(crtc = ?active.crtc, "DRM VBlank watchdog expired; recovering output swapchain");
            if let Ok(Some(Some(mut fb))) = active.drm_output.frame_submitted() {
                fb.discarded();
            }
            active.pending_vblank_since = None;
        }

        let frame_start = std::time::Instant::now();
        active
            .neon_renderer
            .sync_cursor_config(&cursor_theme, cursor_size);
        let scale_f = active.output.current_scale().fractional_scale();
        let output_origin = active.output.current_location();
        let mut elements = active.neon_renderer.cursor_elements(
            &mut rt.renderer,
            pointer_loc,
            output_origin,
            scale_f,
            &state.cursor_status,
        );
        elements.extend(active.neon_renderer.dnd_icon_elements(
            &mut rt.renderer,
            pointer_loc,
            output_origin,
            scale_f,
            state.dnd_icon.as_ref(),
        ));
        let clear_color = if is_locked {
            let lock_surface = state.lock_state.surface_for_output(&active.output.name());
            elements.extend(active.neon_renderer.collect_locked_elements(
                &active.output,
                &mut rt.renderer,
                lock_surface,
            ));
            LOCK_CURTAIN_COLOR
        } else {
            let or_popups: Vec<_> = state
                .override_redirect_windows
                .iter()
                .filter_map(|w| {
                    let loc = state
                        .space
                        .element_location(w)
                        .or_else(|| w.x11_surface().map(|s| s.geometry().loc))?;
                    Some((w, loc))
                })
                .collect();
            elements.extend(active.neon_renderer.collect_scene_elements_with_popups(
                &active.output,
                &mut rt.renderer,
                &state.scene,
                blur,
                &or_popups,
                |id| state.managed_windows.get(&id),
            ));
            if active.neon_renderer.has_active_overlay_animation() {
                state.needs_redraw = true;
            }
            FALLBACK_CLEAR_COLOR
        };

        match active.drm_output.render_frame(
            &mut rt.renderer,
            &elements,
            clear_color,
            FrameFlags::DEFAULT,
        ) {
            Ok(res) => {
                if !res.is_empty {
                    let mut feedback = state.take_presentation_feedback(&active.output);
                    if is_locked {
                        feedback.discarded();
                    }
                    let queued_fb = (!is_locked).then_some(feedback);
                    if let Err(err) = active.drm_output.queue_frame(queued_fb) {
                        warn!(crtc = ?active.crtc, ?err, "Failed to queue DRM frame");
                    } else {
                        active.pending_vblank_since = Some(std::time::Instant::now());
                        state.frames_rendered += 1;
                        state.last_frame_time_us = frame_start.elapsed().as_micros() as u64;
                    }
                } else {
                    let mut feedback = state.take_presentation_feedback(&active.output);
                    if is_locked {
                        feedback.discarded();
                    } else {
                        let refresh = output_refresh_interval(&active.output);
                        feedback.presented(
                            now,
                            refresh,
                            state.frames_rendered,
                            wp_presentation_feedback::Kind::Vsync,
                        );
                    }
                    state.idle_frames_skipped += 1;
                }
            }
            Err(err) => {
                warn!(crtc = ?active.crtc, ?err, "DRM render_frame failed");
            }
        }

        if !is_locked {
            for window in state.space.elements() {
                window.send_frame(&active.output, now, Some(Duration::ZERO), |_, _| {
                    Some(active.output.clone())
                });
            }
            for layer in layer_map_for_output(&active.output).layers() {
                layer.send_frame(&active.output, now, Some(Duration::ZERO), |_, _| {
                    Some(active.output.clone())
                });
            }
        }
        state.send_cursor_and_dnd_frames(&active.output, now);
    }

    // Never drop pending client commits when an output was skipped mid-VBlank; preserve
    // `needs_redraw` so `DrmEvent::VBlank` flips the waiting frame on the very next refresh.
    if deferred_for_vblank && had_pending_redraw {
        state.needs_redraw = true;
    }
}

/// Resolves the hardware VBlank presentation timestamp and `wp_presentation_feedback` flags,
/// safely falling back to the compositor monotonic clock if the driver omits monotonic timing.
fn resolve_drm_presentation_time(
    meta: Option<&DrmEventMetadata>,
    fallback_now: Time<Monotonic>,
) -> (Time<Monotonic>, wp_presentation_feedback::Kind) {
    match meta.map(|m| m.time) {
        Some(DrmEventTime::Monotonic(dur)) if !dur.is_zero() => (
            Time::<Monotonic>::from(dur),
            wp_presentation_feedback::Kind::Vsync
                | wp_presentation_feedback::Kind::HwClock
                | wp_presentation_feedback::Kind::HwCompletion,
        ),
        _ => (
            fallback_now,
            wp_presentation_feedback::Kind::Vsync | wp_presentation_feedback::Kind::HwCompletion,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::refresh_from_millihertz;
    use smithay::wayland::presentation::Refresh;

    #[test]
    fn resolves_drm_presentation_timestamp_and_refresh_cleanly() {
        let fallback = Time::<Monotonic>::from(Duration::from_millis(5_000));
        let hw_meta = DrmEventMetadata {
            time: DrmEventTime::Monotonic(Duration::from_millis(5_016)),
            sequence: 42,
        };
        let (tp, flags) = resolve_drm_presentation_time(Some(&hw_meta), fallback);
        assert_eq!(Duration::from(tp), Duration::from_millis(5_016));
        assert!(flags.contains(wp_presentation_feedback::Kind::Vsync));
        assert!(flags.contains(wp_presentation_feedback::Kind::HwClock));
        assert!(flags.contains(wp_presentation_feedback::Kind::HwCompletion));

        let zero_meta = DrmEventMetadata {
            time: DrmEventTime::Monotonic(Duration::ZERO),
            sequence: 43,
        };
        let (tp_fb, flags_fb) = resolve_drm_presentation_time(Some(&zero_meta), fallback);
        assert_eq!(Duration::from(tp_fb), Duration::from_millis(5_000));
        assert!(!flags_fb.contains(wp_presentation_feedback::Kind::HwClock));
        assert!(flags_fb.contains(wp_presentation_feedback::Kind::Vsync));

        assert_eq!(
            refresh_from_millihertz(60_000),
            Refresh::fixed(Duration::from_nanos(16_666_666))
        );
        assert_eq!(refresh_from_millihertz(0), Refresh::Unknown);
    }
}
