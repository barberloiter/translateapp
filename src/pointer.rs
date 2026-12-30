//! Wayland 全局指针位置探测（仅弹窗进程使用）。
//!
//! Wayland 协议本身不允许普通客户端读取指针的全局坐标，niri 的 IPC 也
//! 没有提供指针位置。这里用一个极短的 wlr-layer-shell 探针解决：
//! 在每个输出上临时铺一张完全透明的 Overlay 层表面，指针进入哪张表面，
//! 就拿到该表面内的局部坐标，加上输出的逻辑位置即为全局逻辑坐标。
//! 拿到坐标后立即销毁所有探针表面，整个过程通常只有几毫秒到几十毫秒。
//!
//! 探针表面使用 1x1 透明缓冲 + wp_viewport 缩放到输出尺寸，避免分配
//! 整屏大小的共享内存；合成器不支持 viewporter 时退回到整屏缓冲。
//! 探针只在显示弹窗前调用一次，不影响常驻进程。

use std::time::{Duration, Instant};

use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_layer, delegate_output, delegate_pointer, delegate_registry,
    delegate_seat, delegate_shm,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    reexports::{
        client::{
            delegate_noop,
            globals::registry_queue_init,
            protocol::{wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
            Connection, EventQueue, QueueHandle,
        },
        protocols::wp::viewporter::client::{wp_viewport, wp_viewporter},
    },
    seat::{
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
        Capability, SeatHandler, SeatState,
    },
    shell::{
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
        WaylandSurface,
    },
    shm::{slot::SlotPool, Shm, ShmHandler},
};

/// 一次探测得到的指针全局逻辑坐标与所在输出信息。
#[derive(Debug, Clone)]
pub struct PointerLocation {
    /// 指针全局逻辑 X（所有输出的逻辑坐标系）。
    pub x: f64,
    /// 指针全局逻辑 Y。
    pub y: f64,
    /// 指针所在输出名称（niri `MoveWindowToMonitor` 用）。
    pub output: String,
    /// 输出逻辑位置与尺寸，用于边缘翻转/夹取。
    pub output_x: i32,
    pub output_y: i32,
    pub output_w: u32,
    pub output_h: u32,
}

/// 探针等待指针进入事件的最长时间。niri 下映射后下一帧就会补发 enter，
/// 通常几毫秒内拿到结果；这里只兜底“合成器始终不发事件”的异常情况。
const PROBE_TIMEOUT: Duration = Duration::from_millis(1500);

struct OutputMeta {
    name: String,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
}

struct ProbeState {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    shm: Shm,
    pool: SlotPool,
    viewporter: Option<wp_viewporter::WpViewporter>,
    pointer: Option<wl_pointer::WlPointer>,
    /// 每个输出一张探针表面；记录表面对象与输出信息，用于把指针事件映射回全局坐标。
    surfaces: Vec<(wl_surface::WlSurface, OutputMeta)>,
    layers: Vec<LayerSurface>,
    /// wp_viewport 是表面角色对象，必须和表面一起存活、一起销毁。
    viewports: Vec<wp_viewport::WpViewport>,
    result: Option<PointerLocation>,
}

impl ProbeState {
    fn new(
        registry_state: RegistryState,
        seat_state: SeatState,
        output_state: OutputState,
        shm: Shm,
        viewporter: Option<wp_viewporter::WpViewporter>,
    ) -> Self {
        let pool = SlotPool::new(4, &shm).expect("创建探针缓冲池失败");
        Self {
            registry_state,
            seat_state,
            output_state,
            shm,
            pool,
            viewporter,
            pointer: None,
            surfaces: Vec::new(),
            layers: Vec::new(),
            viewports: Vec::new(),
            result: None,
        }
    }

    /// 销毁所有探针表面。角色对象（layer surface / viewport）先于 wl_surface 销毁。
    fn teardown(&mut self) {
        self.viewports.clear();
        self.layers.clear();
        self.surfaces.clear();
    }
}

/// 探测当前指针位置；Wayland 不可用、没有指针或探测超时时返回 None。
pub fn query() -> Option<PointerLocation> {
    let conn = Connection::connect_to_env().ok()?;
    let (globals, mut queue) = registry_queue_init(&conn).ok()?;
    let qh = queue.handle();

    let compositor = CompositorState::bind(&globals, &qh).ok()?;
    let layer_shell = LayerShell::bind(&globals, &qh).ok()?;
    let shm = Shm::bind(&globals, &qh).ok()?;
    let registry_state = RegistryState::new(&globals);
    let seat_state = SeatState::new(&globals, &qh);
    let output_state = OutputState::new(&globals, &qh);
    let viewporter = globals
        .bind::<wp_viewporter::WpViewporter, _, _>(&qh, 1..=1, ())
        .ok();

    let mut state = ProbeState::new(
        registry_state,
        seat_state,
        output_state,
        shm,
        viewporter,
    );

    // 第一轮：拿到输出、座位和指针能力。
    queue.roundtrip(&mut state).ok()?;
    if state.pointer.is_none() {
        return None;
    }

    // 收集输出信息，为每个输出建一张探针表面。
    for output in state.output_state.outputs() {
        let Some(info) = state.output_state.info(&output) else {
            continue;
        };
        let Some((x, y)) = info.logical_position else {
            continue;
        };
        let Some((w, h)) = info.logical_size else {
            continue;
        };
        let (w, h) = (w.max(0) as u32, h.max(0) as u32);
        let name = info
            .name
            .clone()
            .or_else(|| info.description.clone())
            .unwrap_or_default();
        tracing::debug!(output = %name, x, y, w, h, "探针覆盖输出");
        let surface = compositor.create_surface(&qh);
        let layer = layer_shell.create_layer_surface(
            &qh,
            surface.clone(),
            Layer::Overlay,
            Some("translateapp-pointer-probe"),
            Some(&output),
        );
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        // -1 = 不占用独占区，探针覆盖整个输出（包括被任务栏占用的区域）。
        layer.set_exclusive_zone(-1);
        layer.set_size(0, 0);
        layer.commit();
        state.surfaces.push((
            surface,
            OutputMeta {
                name,
                x,
                y,
                w,
                h,
            },
        ));
        state.layers.push(layer);
    }
    if state.surfaces.is_empty() {
        return None;
    }

    // 第二轮：收到每个输出的 configure 后铺上透明缓冲。
    queue.roundtrip(&mut state).ok()?;
    // 第三轮：等待指针进入探针表面。
    let result = pump(&conn, &mut queue, &mut state);

    state.teardown();
    let _ = conn.flush();
    result
}

/// 非阻塞地派发事件直到拿到指针位置或超时。
fn pump(
    conn: &Connection,
    queue: &mut EventQueue<ProbeState>,
    state: &mut ProbeState,
) -> Option<PointerLocation> {
    let deadline = Instant::now() + PROBE_TIMEOUT;
    loop {
        if state.result.is_some() {
            break;
        }
        // 关键：configure 回调里排队的缓冲 commit 可能还没发出去——
        // roundtrip 在 configure 与 Sync 回调同批到达时不会再次 flush，
        // 这里必须主动 flush，否则合成器永远收不到缓冲、不会渲染探针表面。
        if conn.flush().is_err() {
            break;
        }
        if queue.dispatch_pending(state).is_err() {
            break;
        }
        if let Some(guard) = conn.prepare_read() {
            // 没有事件时返回 WouldBlock，忽略即可；这里只做一次非阻塞读取。
            let _ = guard.read();
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let result = state.result.take();
    match &result {
        Some(loc) => tracing::info!(x = loc.x, y = loc.y, output = %loc.output, "指针探测成功"),
        None => tracing::warn!("指针探测超时或失败"),
    }
    result
}

impl CompositorHandler for ProbeState {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_factor: i32,
    ) {
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for ProbeState {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }
}

impl SeatHandler for ProbeState {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _seat: wl_seat::WlSeat,
    ) {
    }

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer && self.pointer.is_none() {
            if let Ok(pointer) = self.seat_state.get_pointer(qh, &seat) {
                self.pointer = Some(pointer);
            }
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _seat: wl_seat::WlSeat,
        _capability: Capability,
    ) {
    }

    fn remove_seat(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _seat: wl_seat::WlSeat,
    ) {
    }
}

impl PointerHandler for ProbeState {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        if self.result.is_some() {
            return;
        }
        for event in events {
            tracing::debug!(
                kind = ?event.kind,
                pos = ?event.position,
                "探针收到指针事件"
            );
            // 指针进入探针表面时拿到坐标；若进入事件缺失（部分合成器在
            // 映射时不补发 enter），用运动事件兜底。
            let relevant = matches!(
                event.kind,
                PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. }
            );
            if !relevant {
                continue;
            }
            let Some((_, meta)) = self
                .surfaces
                .iter()
                .find(|(surface, _)| surface == &event.surface)
            else {
                continue;
            };
            self.result = Some(PointerLocation {
                x: meta.x as f64 + event.position.0,
                y: meta.y as f64 + event.position.1,
                output: meta.name.clone(),
                output_x: meta.x,
                output_y: meta.y,
                output_w: meta.w,
                output_h: meta.h,
            });
            return;
        }
    }
}

impl LayerShellHandler for ProbeState {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _layer: &LayerSurface) {
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        let (width, height) = configure.new_size;
        tracing::debug!(width, height, "探针表面 configure");
        if width == 0 || height == 0 {
            return;
        }
        let surface = layer.wl_surface();
        let Some(meta) = self
            .surfaces
            .iter()
            .find(|(s, _)| s == surface)
            .map(|(_, meta)| meta)
        else {
            return;
        };

        // 调试：TRANSLATEAPP_PROBE_NO_VIEWPORT=1 强制整屏缓冲，排查 viewport 相关问题；
        // TRANSLATEAPP_PROBE_VISIBLE=1 用不透明红色填充，验证合成器是否真的渲染了探针。
        let use_viewport =
            self.viewporter.is_some() && std::env::var("TRANSLATEAPP_PROBE_NO_VIEWPORT").is_err();
        let visible = std::env::var("TRANSLATEAPP_PROBE_VISIBLE").is_ok();
        if use_viewport {
            let viewporter = self.viewporter.as_ref().unwrap();
            // 1x1 透明缓冲 + viewport 缩放到输出尺寸，内存占用只有几字节。
            let viewport = viewporter.get_viewport(surface, qh, ());
            viewport.set_destination(width as i32, height as i32);
            self.viewports.push(viewport);
            let (buffer, canvas) = self
                .pool
                .create_buffer(1, 1, 4, wl_shm::Format::Argb8888)
                .expect("创建探针缓冲失败");
            fill_canvas(canvas, visible);
            surface.damage_buffer(0, 0, 1, 1);
            let _ = buffer.attach_to(surface);
            surface.commit();
            tracing::debug!("探针已附加 1x1 透明缓冲（viewport 缩放）");
        } else {
            // 没有 viewporter 时只能分配整屏缓冲（仍然只有几毫秒生命周期）。
            let (w, h) = (meta.w.max(1), meta.h.max(1));
            let (buffer, canvas) = self
                .pool
                .create_buffer(
                    w as i32,
                    h as i32,
                    (w * 4) as i32,
                    wl_shm::Format::Argb8888,
                )
                .expect("创建探针缓冲失败");
            fill_canvas(canvas, visible);
            surface.damage_buffer(0, 0, w as i32, h as i32);
            let _ = buffer.attach_to(surface);
            surface.commit();
            tracing::debug!(w, h, "探针已附加整屏透明缓冲");
        }
    }
}

/// 填充探针缓冲：visible=false 全透明；visible=true 不透明红色（ARGB8888 小端字节序）。
fn fill_canvas(canvas: &mut [u8], visible: bool) {
    if !visible {
        canvas.fill(0);
        return;
    }
    for chunk in canvas.chunks_exact_mut(4) {
        chunk[0] = 0x00; // B
        chunk[1] = 0x00; // G
        chunk[2] = 0xFF; // R
        chunk[3] = 0xFF; // A
    }
}

impl ShmHandler for ProbeState {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for ProbeState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(ProbeState);
delegate_output!(ProbeState);
delegate_shm!(ProbeState);
delegate_seat!(ProbeState);
delegate_pointer!(ProbeState);
delegate_layer!(ProbeState);
delegate_registry!(ProbeState);
delegate_noop!(ProbeState: ignore wp_viewporter::WpViewporter);
delegate_noop!(ProbeState: ignore wp_viewport::WpViewport);
