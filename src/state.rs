//! Состояние композитора: [`AppState`] со всеми глобалами Smithay и
//! данными WM, и общая уборка окон.
//!
//! Обработчики протоколов — в [`crate::handlers`], ввод — в [`crate::input`],
//! раскладка — в [`crate::layout`], фокус — в [`crate::focus`].

use smithay::{
    backend::session::libseat::LibSeatSession,
    desktop::{PopupManager, Space, Window},
    input::{Seat, SeatState, pointer::CursorImageStatus},
    reexports::calloop::LoopHandle,
    reexports::wayland_server::{
        DisplayHandle,
        backend::{ClientData, ClientId, DisconnectReason, GlobalId},
        protocol::wl_surface::WlSurface,
    },
    utils::{Clock, Logical, Monotonic, Rectangle, Size},
    wayland::{
        compositor::{CompositorClientState, CompositorState},
        drm_syncobj::DrmSyncobjState,
        output::OutputManagerState,
        relative_pointer::RelativePointerManagerState,
        seat::WaylandFocus,
        selection::{data_device::DataDeviceState, primary_selection::PrimarySelectionState},
        shell::xdg::{XdgShellState, decoration::XdgDecorationState},
        shm::ShmState,
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatingDragMode {
    Move,
    Resize { left: bool, top: bool },
}

#[derive(Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
}

/// Режим раскладки окон. Переключается горячей клавишей Super+G.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutMode {
    /// Жёсткий тайлинг (BSP/Dwindle) — поведение до Phase 1.
    Tiling,
    /// Физический режим: окна = динамические тела rapier2d на бесконечном
    /// холсте с гравитацией и полом.
    Physics,
}

impl Default for LayoutMode {
    fn default() -> Self {
        LayoutMode::Tiling
    }
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

pub struct AppState {
    pub display_handle: DisplayHandle,
    pub loop_handle: LoopHandle<'static, AppState>,
    pub clock: Clock<Monotonic>,

    /// Загруженный при старте конфиг (см. `config.rs`).
    pub config: crate::config::Config,
    pub config_fingerprint: u64,
    pub config_checked: std::time::Instant,
    pub children: Vec<std::process::Child>,
    pub startup_done: bool,
    pub startup_deadline: std::time::Instant,
    pub input_devices: Vec<smithay::reexports::input::Device>,
    pub outputs_dirty: bool,
    pub output_positions: std::collections::HashMap<String, smithay::utils::Point<i32, Logical>>,
    pub locked: bool,
    pub session_lock_state: smithay::wayland::session_lock::SessionLockManagerState,
    pub lock_pending: Option<smithay::wayland::session_lock::SessionLocker>,
    pub lock_resource: Option<smithay::reexports::wayland_protocols::ext::session_lock::v1::server::ext_session_lock_v1::ExtSessionLockV1>,
    pub lock_surfaces: Vec<(smithay::output::Output, smithay::wayland::session_lock::LockSurface)>,
    pub lock_waiting: std::collections::HashSet<String>,
    pub lock_generation: u64,
    pub idle_notifier: smithay::wayland::idle_notify::IdleNotifierState<Self>,
    pub idle_inhibitors: Vec<WlSurface>,

    // Smithay states
    pub compositor_state: CompositorState,
    pub shm_state: ShmState,
    pub xdg_shell_state: XdgShellState,
    pub popup_manager: PopupManager,
    pub output_manager_state: OutputManagerState,
    pub seat_state: SeatState<Self>,
    pub xdg_decoration_state: XdgDecorationState,
    pub screencopy_state: crate::screencopy::ScreencopyState,
    pub data_device_state: DataDeviceState,
    pub data_control_state: smithay::wayland::selection::wlr_data_control::DataControlState,
    pub ext_data_control_state: smithay::wayland::selection::ext_data_control::DataControlState,
    pub primary_selection_state: PrimarySelectionState,
    pub wlr_output_manager_state: crate::output_manager::OutputManagerState,
    pub foreign_toplevel_state: crate::foreign_toplevel::ForeignToplevelState,
    pub output_power_state: crate::output_power::OutputPowerState,
    pub gamma_control_state: crate::gamma_control::GammaControlState,
    pub fractional_scale_state: smithay::wayland::fractional_scale::FractionalScaleManagerState,
    pub viewporter_state: smithay::wayland::viewporter::ViewporterState,
    /// wlr-layer-shell: панели (waybar), фоны, лаунчеры, уведомления.
    pub layer_shell_state: smithay::wayland::shell::wlr_layer::WlrLayerShellState,
    /// Относительное движение мыши и захват указателя — для игр (см.
    /// `input::constraints`). `None`, если `[input] pointer_lock = false`.
    pub relative_pointer_state: Option<RelativePointerManagerState>,
    pub pointer_constraints_global: Option<GlobalId>,
    /// ext-workspace-v1: рабочие столы для панелей.
    pub ext_workspace_state: crate::ext_workspace::ExtWorkspaceState,
    pub xdg_activation_state: smithay::wayland::xdg_activation::XdgActivationState,
    pub xdg_foreign_state: smithay::wayland::xdg_foreign::XdgForeignState,
    pub xdg_dialog_state: smithay::wayland::shell::xdg::dialog::XdgDialogState,
    pub cursor_shape_state: smithay::wayland::cursor_shape::CursorShapeManagerState,
    pub single_pixel_buffer_state: smithay::wayland::single_pixel_buffer::SinglePixelBufferState,
    pub alpha_modifier_state: smithay::wayland::alpha_modifier::AlphaModifierState,
    pub pointer_gestures_state: smithay::wayland::pointer_gestures::PointerGesturesState,
    pub presentation_state: smithay::wayland::presentation::PresentationState,
    pub text_input_state: smithay::wayland::text_input::TextInputManagerState,
    pub input_method_state: smithay::wayland::input_method::InputMethodManagerState,
    pub keyboard_shortcuts_inhibit_state: smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState,
    pub xwayland_keyboard_grab_state: smithay::wayland::xwayland_keyboard_grab::XWaylandKeyboardGrabState,
    pub foreign_toplevel_list_state: smithay::wayland::foreign_toplevel_list::ForeignToplevelListState,
    pub foreign_toplevel_list_handles: std::collections::HashMap<Window, smithay::wayland::foreign_toplevel_list::ForeignToplevelHandle>,
    pub input_method_popups: Vec<smithay::wayland::input_method::PopupSurface>,
    /// linux-drm-syncobj-v1 (явная синхронизация, см. `handlers::sync`).
    /// Включает бэкенд, когда знает DRM-устройство.
    pub syncobj_state: Option<DrmSyncobjState>,

    // XWayland: shell-state, оконный менеджер X11 и номер X-дисплея
    pub xwayland_shell_state: smithay::wayland::xwayland_shell::XWaylandShellState,
    pub xwm: Option<smithay::xwayland::X11Wm>,
    /// Новое X11-окно попадает в X-стек Smithay только после MapNotify —
    /// порядок нужно повторить на его первом коммите.
    pub x11_stacking_dirty: bool,
    /// Последний синхронизированный X11-стек (ID окон сверху вниз), чтобы
    /// избегать лишних `grab_server()` / `ConfigureWindow` и циклов restack.
    pub last_x11_stacking: Vec<u32>,
    /// Ограничитель частоты X11 restack (защита от event-шторма).
    pub x11_restack_budget: (std::time::Instant, u32),
    pub xdisplay: Option<u32>,
    pub xwayland_client: Option<smithay::reexports::wayland_server::Client>,
    pub xwayland_retry: Option<std::time::Instant>,
    pub xwayland_source: Option<smithay::reexports::calloop::RegistrationToken>,
    pub intercepted_keys: std::collections::HashSet<u32>,

    // WM states
    pub space: Space<Window>,
    pub seat: Seat<Self>,
    pub running: bool,

    // Tiling / resize state
    pub resize_window: Option<Window>,
    pub resize_start_ptr: Option<(f64, f64)>,
    pub resize_edges: Option<(bool, bool)>, // (drag_left, drag_top)
    pub tile_tree: Option<crate::tiling::TileNode>,
    pub floating_windows: std::collections::HashMap<Window, Rectangle<i32, Logical>>,
    pub floating_checked: std::collections::HashSet<Window>,
    pub floating_drag: Option<(Window, smithay::utils::Point<f64, Logical>, Rectangle<i32, Logical>, FloatingDragMode)>,
    pub maximized_windows: std::collections::HashMap<Window, Rectangle<i32, Logical>>,

    // ── Рабочие столы (см. workspace.rs) ────────────────────────────────
    /// Данные неактивных столов; слот активного пуст — его данные в полях ниже.
    pub workspaces: Vec<crate::workspace::Workspace>,
    pub active_workspace: usize,
    pub active_workspaces: std::collections::HashMap<String, usize>,
    pub focused_output: Option<String>,
    pub window_workspace: std::collections::HashMap<Window, usize>,
    /// Полноэкранное окно активного стола (см. fullscreen.rs).
    pub fullscreen: Option<crate::workspace::Fullscreen>,

    // ── Физический режим (см. sandbox.rs) ───────────────────────────────
    pub layout_mode: LayoutMode,
    /// Физический мир. Создаётся при первом входе в физику и живёт дальше:
    /// в тайлинге тела окон выключены, линии и связи сохраняются.
    pub physics: Option<crate::physics::WindowPhysics>,
    /// Куски окон (неразрезанное окно — один кусок).
    pub pieces: Vec<crate::sandbox::Piece>,
    /// Камера: экран = (мир − offset) · zoom.
    pub camera_offset: (f64, f64),
    pub target_camera_offset: (f64, f64),
    pub camera_zoom: f64,
    /// Камера физики на время тайлинга (offset x, y, zoom).
    pub saved_camera: (f64, f64, f64),
    // Панорамирование камеры удержанием средней кнопки мыши.
    pub camera_pan_active: bool,
    pub camera_pan_last_ptr: Option<(f64, f64)>,
    /// Super+ЛКМ тащит окно (механика — в WindowPhysics).
    pub dragging: bool,
    /// Удержание Super+A/D: -1 влево, +1 вправо, 0 — не крутим.
    pub spin_dir: f32,
    pub spin_piece: Option<u32>,
    pub tool: crate::sandbox::Tool,
    pub last_material: Option<crate::physics::Material>,
    pub transition: Option<crate::sandbox::Transition>,
    /// Размеры окон в физике на время тайлинга.
    pub physics_sizes: std::collections::HashMap<Window, Size<i32, Logical>>,
    pub last_physics_tick: Option<std::time::Instant>,
    /// Мягкие тела кусков (концепт §5): id куска → сетка.
    pub soft: std::collections::HashMap<u32, crate::sandbox::SoftPiece>,
    /// Захват края мягкого окна (Super+Shift+ЛКМ).
    pub soft_grab: Option<(u32, crate::softbody::SoftGrab)>,
    /// Снимки окон для отрисовки деформированной сеткой.
    pub snapshots: crate::mesh_render::SnapshotCache,
    /// Окно под указателем в момент нажатия кнопки: пока кнопка зажата,
    /// координаты считаются относительно него (выделение текста за краем).
    pub pointer_grab_target: Option<crate::sandbox::PointerTarget>,
    /// Кнопки, нажатия которых отданы клиентам (их отпускание — тоже клиентам).
    pub forwarded_buttons: std::collections::HashSet<u32>,
    /// Нажатие ушло поверхности слоя (панели): до отпускания указатель — ей.
    pub pointer_on_layer: bool,
    /// Поверхности с новым захватом указателя, ждущие включения (см.
    /// PointerConstraintsHandler::new_constraint).
    pub pending_constraints: Vec<WlSurface>,
    /// Фокус, отданный Smithay последним `motion`: поверхность и её начало
    /// (см. `input::pointer::send_motion`).
    pub pointer_focus: crate::input::pointer::PointerFocus,
    /// Фокус указателя пересчитать после обработки клиентов (под курсором
    /// появилось или пропало окно) — см. `queue_pointer_refresh`.
    pub pointer_refresh_pending: bool,
    pub pending_x11_focus: Option<smithay::xwayland::X11Surface>,
    pub render_cache: crate::render::RenderCache,

    // ── Сессия (концепт §3) ─────────────────────────────────────────────
    pub session_loaded: bool,
    pub restored_floor_y: Option<f32>,
    pub autosave: Option<crate::session::Autosave>,
    pub restorer: Option<crate::session::SessionRestorer>,
    pub pending_joints: Vec<crate::session::SavedJoint>,
    /// Восстановленные окна сессии: индекс → (рабочий стол, куски).
    pub restored_windows: std::collections::HashMap<usize, (usize, Vec<u32>)>,
    /// Рабочий стол каждого сохранённого окна (индекс — как в restorer).
    pub restore_workspaces: Vec<usize>,
    /// Окна, для которых уже пробовали найти место в сессии.
    pub restore_tried: std::collections::HashSet<Window>,
    /// Команды из сессии, ждущие готовности XWayland.
    pub pending_relaunch: Vec<(Vec<String>, Option<String>)>,
    pub relaunch_deadline: Option<std::time::Instant>,

    // Tracks windows that have received a configure event but haven't committed
    // a new buffer yet. This prevents us from spamming configure events faster
    // than the client can process them (backpressure).
    pub pending_configures: std::collections::HashSet<Window>,

    // DMA-BUF global state for zero-copy buffer sharing.
    pub dmabuf_state: smithay::wayland::dmabuf::DmabufState,
    pub dmabuf_global: Option<smithay::wayland::dmabuf::DmabufGlobal>,

    // TTY session (None in winit/nested mode)
    pub session: Option<LibSeatSession>,
    pub session_paused: bool,

    // Cursor
    pub cursor_status: CursorImageStatus,
    pub cursor_dirty: bool,
    pub pointer_location: smithay::utils::Point<f64, smithay::utils::Logical>,
    /// Абсолютная позиция указателя хоста/планшета: из её изменений
    /// считается относительное движение (под захватом наш курсор стоит).
    pub host_pointer_location: Option<smithay::utils::Point<f64, smithay::utils::Logical>>,

    // Damage flag — the render loop only redraws when something actually changed
    // (window added/removed/focused/resized, surface committed, pointer moved).
    // Set to `true` at the relevant mutation points, reset after a successful frame.
    pub needs_render: bool,

    // Deferred layout flag — set when tile tree ratios change (resize, winit
    // window resize) so that recalculate_layout() runs exactly once per render
    // frame instead of on every mouse event (100-1000 Hz → ~60 Hz).
    pub layout_dirty: bool,
}

impl AppState {
    pub fn new(display_handle: DisplayHandle, loop_handle: LoopHandle<'static, AppState>) -> Self {
        let native = std::env::var_os("WAYLAND_DISPLAY").is_none_or(|v| v.is_empty())
            && std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty());
        Self::new_for_backend(display_handle, loop_handle, native)
    }

    pub fn new_for_backend(
        display_handle: DisplayHandle,
        loop_handle: LoopHandle<'static, AppState>,
        native: bool,
    ) -> Self {
        let config = crate::config::Config::load();
        // A nested host cannot provide a secure-lock presentation guarantee.
        let session_lock_state = smithay::wayland::session_lock::SessionLockManagerState::new::<
            Self,
            _,
        >(&display_handle, move |_| native);
        let idle_notifier = smithay::wayland::idle_notify::IdleNotifierState::new(
            &display_handle,
            loop_handle.clone(),
        );
        smithay::wayland::idle_inhibit::IdleInhibitManagerState::new::<Self>(&display_handle);
        let compositor_state = CompositorState::new::<Self>(&display_handle);
        let shm_state = ShmState::new::<Self>(&display_handle, vec![]);
        let xdg_shell_state = XdgShellState::new::<Self>(&display_handle);
        let xdg_decoration_state = XdgDecorationState::new::<Self>(&display_handle);
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(&display_handle);
        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(&display_handle, "seat0");
        if let Err(err) = seat.add_keyboard(
            config.input.xkb_config(),
            config.input.repeat_delay,
            config.input.repeat_rate,
        ) {
            eprintln!("[input] invalid keymap: {err}; using default");
            seat.add_keyboard(Default::default(), 200, 25)
                .expect("default XKB keymap");
        }
        let _ = seat.add_pointer();
        // Touch capability is added dynamically when a touch device is present.

        let dmabuf_state = smithay::wayland::dmabuf::DmabufState::new();
        let screencopy_state = crate::screencopy::ScreencopyState::new::<Self>(&display_handle);
        let data_device_state = DataDeviceState::new::<Self>(&display_handle);
        let primary_selection_state = PrimarySelectionState::new::<Self>(&display_handle);
        let data_control_state =
            smithay::wayland::selection::wlr_data_control::DataControlState::new::<Self, _>(
                &display_handle,
                Some(&primary_selection_state),
                |_| true,
            );
        let ext_data_control_state =
            smithay::wayland::selection::ext_data_control::DataControlState::new::<Self, _>(
                &display_handle,
                Some(&primary_selection_state),
                |_| true,
            );
        let wlr_output_manager_state =
            crate::output_manager::OutputManagerState::new::<Self>(&display_handle);
        let foreign_toplevel_state =
            crate::foreign_toplevel::ForeignToplevelState::new::<Self>(&display_handle);
        let output_power_state =
            crate::output_power::OutputPowerState::new::<Self>(&display_handle);
        let gamma_control_state =
            crate::gamma_control::GammaControlState::new::<Self>(&display_handle);
        let xwayland_shell_state =
            smithay::wayland::xwayland_shell::XWaylandShellState::new::<Self>(&display_handle);
        // wp_viewporter: клиенты (видео, браузеры) сами кадрируют/масштабируют
        // буферы; рендер-элементы Smithay учитывают viewport автоматически.
        let fractional_scale_state =
            smithay::wayland::fractional_scale::FractionalScaleManagerState::new::<Self>(
                &display_handle,
            );
        let viewporter_state =
            smithay::wayland::viewporter::ViewporterState::new::<Self>(&display_handle);
        let layer_shell_state =
            smithay::wayland::shell::wlr_layer::WlrLayerShellState::new::<Self>(&display_handle);
        // Без этих глобалов XWayland работает с абсолютным курсором (как до
        // рабочих столов) — см. `[input] pointer_lock`.
        let (relative_pointer_state, pointer_constraints_global) = if config.input.pointer_lock {
            (
                Some(RelativePointerManagerState::new::<Self>(&display_handle)),
                Some(crate::input::constraints::create_global(
                    &display_handle,
                    config.input.xwayland_pointer_lock,
                )),
            )
        } else {
            (None, None)
        };
        let ext_workspace_state = crate::ext_workspace::ExtWorkspaceState::new(&display_handle);
        let clock = Clock::new();
        let xdg_activation_state =
            smithay::wayland::xdg_activation::XdgActivationState::new::<Self>(&display_handle);
        let xdg_foreign_state =
            smithay::wayland::xdg_foreign::XdgForeignState::new::<Self>(&display_handle);
        let xdg_dialog_state =
            smithay::wayland::shell::xdg::dialog::XdgDialogState::new::<Self>(&display_handle);
        let cursor_shape_state =
            smithay::wayland::cursor_shape::CursorShapeManagerState::new::<Self>(&display_handle);
        let single_pixel_buffer_state =
            smithay::wayland::single_pixel_buffer::SinglePixelBufferState::new::<Self>(
                &display_handle,
            );
        let alpha_modifier_state =
            smithay::wayland::alpha_modifier::AlphaModifierState::new::<Self>(&display_handle);
        let pointer_gestures_state =
            smithay::wayland::pointer_gestures::PointerGesturesState::new::<Self>(&display_handle);
        let presentation_state =
            smithay::wayland::presentation::PresentationState::new::<Self>(
                &display_handle,
                clock.id() as u32,
            );
        let text_input_state =
            smithay::wayland::text_input::TextInputManagerState::new::<Self>(&display_handle);
        let input_method_state = smithay::wayland::input_method::InputMethodManagerState::new::<
            Self,
            _,
        >(&display_handle, |_| true);
        let keyboard_shortcuts_inhibit_state =
            smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState::new::<Self>(
                &display_handle,
            );
        let xwayland_keyboard_grab_state =
            smithay::wayland::xwayland_keyboard_grab::XWaylandKeyboardGrabState::new::<Self>(
                &display_handle,
            );
        let foreign_toplevel_list_state =
            smithay::wayland::foreign_toplevel_list::ForeignToplevelListState::new::<Self>(
                &display_handle,
            );
        let workspaces = (0..config.workspaces.count)
            .map(|_| crate::workspace::Workspace::default())
            .collect();

        Self {
            display_handle,
            loop_handle,
            clock,
            config,
            config_fingerprint: crate::config::Config::fingerprint(),
            config_checked: std::time::Instant::now(),
            children: Vec::new(),
            startup_done: false,
            startup_deadline: std::time::Instant::now() + std::time::Duration::from_secs(5),
            input_devices: Vec::new(),
            output_positions: Default::default(),
            outputs_dirty: false,
            locked: false,
            session_lock_state,
            lock_pending: None,
            lock_resource: None,
            lock_surfaces: Vec::new(),
            lock_waiting: Default::default(),
            lock_generation: 0,
            idle_notifier,
            idle_inhibitors: Vec::new(),
            compositor_state,
            shm_state,
            xdg_shell_state,
            popup_manager: PopupManager::default(),
            output_manager_state,
            wlr_output_manager_state,
            foreign_toplevel_state,
            output_power_state,
            gamma_control_state,
            fractional_scale_state,
            viewporter_state,
            layer_shell_state,
            relative_pointer_state,
            pointer_constraints_global,
            ext_workspace_state,
            xdg_activation_state,
            xdg_foreign_state,
            xdg_dialog_state,
            cursor_shape_state,
            single_pixel_buffer_state,
            alpha_modifier_state,
            pointer_gestures_state,
            presentation_state,
            text_input_state,
            input_method_state,
            keyboard_shortcuts_inhibit_state,
            xwayland_keyboard_grab_state,
            foreign_toplevel_list_state,
            foreign_toplevel_list_handles: Default::default(),
            input_method_popups: Vec::new(),
            syncobj_state: None,
            xwayland_shell_state,
            xwm: None,
            x11_stacking_dirty: false,
            last_x11_stacking: Vec::new(),
            x11_restack_budget: (std::time::Instant::now(), 0),
            xdisplay: None,
            xwayland_client: None,
            xwayland_retry: None,
            xwayland_source: None,
            intercepted_keys: Default::default(),
            seat_state,
            xdg_decoration_state,
            screencopy_state,
            data_device_state,
            data_control_state,
            ext_data_control_state,
            primary_selection_state,
            space: Space::default(),
            seat,
            running: true,
            resize_window: None,
            resize_start_ptr: None,
            resize_edges: None,
            tile_tree: None,
            floating_windows: Default::default(),
            floating_checked: Default::default(),
            floating_drag: None,
            maximized_windows: Default::default(),
            workspaces,
            active_workspace: 0,
            active_workspaces: Default::default(),
            focused_output: None,
            window_workspace: Default::default(),
            fullscreen: None,
            layout_mode: LayoutMode::default(),
            physics: None,
            pieces: Vec::new(),
            camera_offset: (0.0, 0.0),
            target_camera_offset: (0.0, 0.0),
            camera_zoom: 1.0,
            saved_camera: (0.0, 0.0, 1.0),
            camera_pan_active: false,
            camera_pan_last_ptr: None,
            dragging: false,
            spin_dir: 0.0,
            spin_piece: None,
            tool: crate::sandbox::Tool::None,
            last_material: None,
            transition: None,
            physics_sizes: Default::default(),
            last_physics_tick: None,
            pointer_grab_target: None,
            forwarded_buttons: Default::default(),
            pointer_on_layer: false,
            pending_constraints: Vec::new(),
            pointer_focus: None,
            pointer_refresh_pending: false,
            pending_x11_focus: None,
            soft: Default::default(),
            soft_grab: None,
            snapshots: Default::default(),
            render_cache: Default::default(),
            session_loaded: false,
            restored_floor_y: None,
            autosave: None,
            restorer: None,
            pending_joints: Vec::new(),
            restored_windows: Default::default(),
            restore_workspaces: Vec::new(),
            restore_tried: Default::default(),
            pending_relaunch: Vec::new(),
            relaunch_deadline: None,
            pending_configures: std::collections::HashSet::new(),
            dmabuf_state,
            dmabuf_global: None,
            session: None,
            session_paused: false,
            cursor_status: CursorImageStatus::default_named(),
            cursor_dirty: true,
            pointer_location: (0.0, 0.0).into(),
            host_pointer_location: None,
            needs_render: true,
            layout_dirty: false,
        }
    }

    pub fn end_resize(&mut self) {
        if self.resize_window.is_none() {
            return;
        }
        self.resize_window = None;
        self.resize_start_ptr = None;
        self.resize_edges = None;
        self.cursor_status = CursorImageStatus::default_named();
        self.queue_pointer_refresh();
        self.recalculate_layout();
        self.needs_render = true;
    }

    /// Общая уборка окна (Wayland toplevel или X11): Space, тайлы, физика,
    /// фокус. Окно убирается из BSP-дерева в любом режиме — раньше в физике
    /// оно оставалось там, и после возврата в тайлинг закрытое окно занимало
    /// пустую ячейку (и даже заново попадало в Space).
    pub fn remove_window_common(&mut self, window: &Window) {
        self.floating_windows.remove(window);
        self.floating_checked.remove(window);
        self.maximized_windows.remove(window);
        self.restore_tried.remove(window);
        if self
            .pending_x11_focus
            .as_ref()
            .is_some_and(|x| window.x11_surface() == Some(x))
        {
            self.pending_x11_focus = None;
        }
        if self.floating_drag.as_ref().is_some_and(|d| &d.0 == window) {
            self.floating_drag = None;
        }
        let win_ws = self.window_workspace.remove(window);
        if let Some(idx) = win_ws
            && !self.is_workspace_visible(idx)
        {
            let _ = self.remove_hidden_workspace_window(idx, window);
            self.sync_toplevel_protocols();
            return;
        }
        if win_ws.is_none() && self.remove_hidden_window(window) {
            self.sync_toplevel_protocols();
            return;
        }
        let ws_idx = win_ws.unwrap_or(self.active_workspace);
        let was_focused = self.get_focused_window().as_ref() == Some(window);
        self.with_workspace(ws_idx, |s| {
            if s.is_fullscreen(window) {
                s.fullscreen = None;
            }
            s.space.unmap_elem(window);
            s.pending_configures.remove(window);
            s.physics_remove_window(window);
            if s.resize_window.as_ref() == Some(window) {
                s.resize_window = None;
                s.resize_start_ptr = None;
                s.resize_edges = None;
            }
            if let Some(tree) = s.tile_tree.take() {
                s.tile_tree = tree.remove(window);
            }
        });
        if self.with_workspace(ws_idx, |s| s.layout_mode == LayoutMode::Tiling) {
            self.recalculate_layout();
        }
        self.sync_x11_stacking();

        // Фокус у панели/лаунчера не отнимаем.
        let layer_focused = self
            .seat
            .get_keyboard()
            .and_then(|k| k.current_focus())
            .and_then(|f| f.surface())
            .is_some_and(|f| self.any_window_for_surface(&f).is_none());
        if was_focused || (self.get_focused_window().is_none() && !layer_focused) {
            let next_win = self.with_workspace(ws_idx, |s| {
                s.fullscreen_window().or_else(|| {
                    s.space
                        .elements()
                        .rev()
                        .find(|w| {
                            !w.x11_surface().is_some_and(|x| x.is_override_redirect())
                                && s.window_workspace.get(*w).copied().unwrap_or(s.active_workspace)
                                    == ws_idx
                        })
                        .cloned()
                })
            });
            if let Some(win) = next_win {
                self.focus_window(&win);
            } else if was_focused && !self.locked {
                let serial = smithay::utils::SERIAL_COUNTER.next_serial();
                if let Some(kbd) = self.seat.get_keyboard() {
                    kbd.set_focus(self, None, serial);
                }
            }
        }
        // Под курсором теперь другое окно.
        self.sync_toplevel_protocols();
        self.queue_pointer_refresh();
        self.needs_render = true;
    }

    /// Get the screen size from the first mapped output.
    pub fn output_size(&self) -> Size<i32, Logical> {
        self.desktop_geometry().size
    }

    /// Get current screen rectangle
    pub fn output_rect(&self) -> Rectangle<i32, Logical> {
        self.desktop_geometry()
    }

    /// Цвет фона из `[rendering] background`.
    pub fn background_color(&self) -> [f32; 4] {
        if self.locked {
            [0.0, 0.0, 0.0, 1.0]
        } else {
            crate::config::parse_color(&self.config.rendering.background)
        }
    }

    /// Окно, которому принадлежит wl_surface (toplevel или X11).
    pub(crate) fn window_for_surface(&self, surface: &WlSurface) -> Option<Window> {
        self.space
            .elements()
            .find(|w| w.wl_surface().as_deref() == Some(surface))
            .cloned()
    }
}
