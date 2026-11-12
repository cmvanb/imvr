//! The Wayland window: surface, buffers, and input events.

use std::collections::VecDeque;
use std::num::NonZeroU32;
use std::time::Duration;

use calloop::LoopHandle;
use calloop::ping::{Ping, make_ping};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState, FrameCallbackData};
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use smithay_client_toolkit::reexports::protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::keyboard::{
    self, KeyEvent, KeyboardHandler, Keysym, RawModifiers,
};
use smithay_client_toolkit::seat::pointer::{
    CursorIcon, PointerEvent, PointerEventKind, PointerHandler, ThemeSpec, ThemedPointer,
};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::xdg::XdgShell;
use smithay_client_toolkit::shell::xdg::window::{
    Window as XdgWindow, WindowConfigure, WindowDecorations, WindowHandler,
};
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{delegate_dispatch2, delegate_registry, registry_handlers};
use wayland_client::globals::{BindError, GlobalError, registry_queue_init};
use wayland_client::protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface};
use wayland_client::{ConnectError, Connection, DispatchError, EventQueue, Proxy, QueueHandle};
use xkbcommon::xkb;

const BTN_LEFT: u32 = 0x110;

/// How to open the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowOptions {
    /// The Wayland app id compositors match window rules against.
    pub app_id: String,
    /// The initial window title.
    pub title: String,
    /// The initial width in surface pixels, used unless the compositor picks one.
    pub width: u32,
    /// The initial height in surface pixels, used unless the compositor picks one.
    pub height: u32,
    /// Start fullscreen.
    pub fullscreen: bool,
}

impl Default for WindowOptions {
    fn default() -> Self {
        WindowOptions {
            app_id: "imvr".to_owned(),
            title: "imvr".to_owned(),
            width: 1280,
            height: 720,
            fullscreen: false,
        }
    }
}

/// Something that happened to the window, delivered in arrival order.
#[derive(Debug, Clone, PartialEq)]
pub enum WindowEvent {
    /// Draw a frame now with [`Window::present`]. Arrives after a
    /// [`Window::request_redraw`] or a resize, once the compositor is ready.
    Redraw,
    /// The drawable size changed. Sizes are in buffer pixels; `scale` is
    /// the output scale, for sizing fonts and other UI.
    Resized {
        /// Width in buffer pixels.
        width: u32,
        /// Height in buffer pixels.
        height: u32,
        /// Buffer pixels per surface pixel.
        scale: Scale,
    },
    /// The compositor or user asked the window to close.
    CloseRequested,
    /// A key went down.
    KeyPressed(KeyPress),
    /// The compositor repeated a held key. Only sent by compositors that do
    /// key repeat themselves, after [`RepeatInfo::Disabled`].
    KeyRepeated(KeyPress),
    /// A key went up.
    KeyReleased {
        /// The raw evdev keycode of the released key.
        keycode: u32,
    },
    /// The window gained keyboard focus.
    KeyboardEntered,
    /// The window lost keyboard focus; every held key counts as released.
    KeyboardLeft,
    /// The user's key repeat settings.
    RepeatInfo(RepeatInfo),
    /// The pointer moved with the left button held.
    Dragged {
        /// Horizontal motion in buffer pixels.
        dx: i32,
        /// Vertical motion in buffer pixels.
        dy: i32,
    },
    /// The user scrolled over the window.
    Scrolled {
        /// Pointer x in buffer pixels.
        x: f64,
        /// Pointer y in buffer pixels.
        y: f64,
        /// Horizontal scroll amount, as reported by the compositor.
        dx: f64,
        /// Vertical scroll amount, as reported by the compositor; positive scrolls down.
        dy: f64,
    },
}

/// The user's key repeat settings, as the compositor reports them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepeatInfo {
    /// Held keys do not repeat.
    Disabled,
    /// Held keys repeat `rate` times per second after `delay`.
    Enabled {
        /// Repeats per second.
        rate: NonZeroU32,
        /// Time from press to the first repeat.
        delay: Duration,
    },
}

impl From<keyboard::RepeatInfo> for RepeatInfo {
    fn from(info: keyboard::RepeatInfo) -> Self {
        match info {
            keyboard::RepeatInfo::Repeat { rate, delay } => RepeatInfo::Enabled {
                rate,
                delay: Duration::from_millis(u64::from(delay)),
            },
            keyboard::RepeatInfo::Disable => RepeatInfo::Disabled,
        }
    }
}

/// A buffer to draw one frame into.
#[derive(Debug)]
pub struct Frame<'a> {
    /// XRGB8888 pixels, bytes in B, G, R, X order, `stride` bytes per row.
    pub pixels: &'a mut [u8],
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Bytes per row.
    pub stride: usize,
}

/// Why the window failed.
#[derive(Debug, thiserror::Error)]
pub enum WindowError {
    /// No Wayland compositor to connect to.
    #[error("cannot connect to the Wayland compositor: {0}")]
    Connect(#[from] ConnectError),
    /// The initial registry roundtrip failed.
    #[error("cannot list Wayland globals: {0}")]
    Globals(#[from] GlobalError),
    /// The compositor lacks a protocol the window needs.
    #[error("the compositor lacks a required protocol: {0}")]
    MissingProtocol(#[from] BindError),
    /// Shared memory for frame buffers could not be set up.
    #[error("cannot allocate frame buffer: {0}")]
    Buffer(#[from] std::io::Error),
    /// The window could not join the event loop.
    #[error("cannot register with the event loop: {0}")]
    EventLoop(String),
}

/// The application state that owns the [`Window`].
///
/// The window dispatches inside the app's calloop loop and needs to reach
/// itself and the app from there, so the loop data implements this trait.
pub trait WindowApp {
    /// Returns the window this app owns.
    fn window(&mut self) -> &mut Window;

    /// Handles one window event. May call any [`Window`] method and register
    /// calloop sources.
    fn on_window_event(&mut self, event: WindowEvent);
}

/// A Wayland toplevel window that presents software-rendered frames.
pub struct Window {
    shell: Shell,
    redraw_ping: Ping,
}

impl Window {
    /// Connects to the compositor, opens the window, and registers its event
    /// sources on `handle`. Events reach [`WindowApp::on_window_event`] while
    /// the loop dispatches; the first is a [`WindowEvent::Resized`].
    pub fn open<A: WindowApp>(
        options: &WindowOptions,
        handle: &LoopHandle<'_, A>,
    ) -> Result<Window, WindowError> {
        let conn = Connection::connect_to_env()?;
        let (globals, queue) = registry_queue_init::<Shell>(&conn)?;
        let qh = queue.handle();

        let compositor = CompositorState::bind(&globals, &qh)?;
        let xdg_shell = XdgShell::bind(&globals, &qh)?;
        let shm = Shm::bind(&globals, &qh)?;
        let viewporter: Option<WpViewporter> = globals.bind(&qh, 1..=1, Noop).ok();
        let fractional_manager: Option<WpFractionalScaleManagerV1> =
            globals.bind(&qh, 1..=1, Noop).ok();

        let surface = compositor.create_surface(&qh);
        let scaling = match (&viewporter, &fractional_manager) {
            (Some(viewporter), Some(manager)) => Scaling::Fractional {
                viewport: viewporter.get_viewport(&surface, &qh, Noop),
                _fractional: manager.get_fractional_scale(&surface, &qh, FractionalScale),
            },
            _ => Scaling::Integer,
        };
        let window = xdg_shell.create_window(surface, WindowDecorations::RequestServer, &qh);
        window.set_app_id(options.app_id.as_str());
        window.set_title(options.title.as_str());
        if options.fullscreen {
            window.set_fullscreen(None);
        }
        window.commit();

        let initial_size = (options.width.max(1), options.height.max(1));
        let pool = SlotPool::new(initial_size.0 as usize * initial_size.1 as usize * 4, &shm)
            .map_err(buffer_error)?;

        let shell = Shell {
            registry: RegistryState::new(&globals),
            seat: SeatState::new(&globals, &qh),
            output: OutputState::new(&globals, &qh),
            compositor,
            _xdg_shell: xdg_shell,
            shm,
            pool,
            buffers: Vec::new(),
            window,
            _viewporter: viewporter,
            _fractional_manager: fractional_manager,
            scaling,
            qh: qh.clone(),
            keyboard: None,
            keyboard_focused: false,
            pointer: None,
            xkb_context: xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
            keymap: None,
            modifiers: Modifiers::default(),
            drag: Drag::default(),
            pointer_position: (0.0, 0.0),
            size: initial_size,
            scale: Scale::ONE,
            announced: None,
            fullscreen: options.fullscreen,
            redraw: RedrawGate::default(),
            events: VecDeque::new(),
        };

        let (redraw_ping, ping_source) = make_ping()?;
        handle
            .insert_source(ping_source, |(), (), app: &mut A| deliver(app))
            .map_err(|err| WindowError::EventLoop(err.error.to_string()))?;
        handle
            .insert_source(
                WaylandSource::new(conn, queue),
                |(), queue: &mut EventQueue<Shell>, app: &mut A| -> Result<usize, DispatchError> {
                    let dispatched = queue.dispatch_pending(&mut app.window().shell)?;
                    deliver(app);
                    Ok(dispatched)
                },
            )
            .map_err(|err| WindowError::EventLoop(err.error.to_string()))?;

        Ok(Window { shell, redraw_ping })
    }

    /// Sets the window title.
    pub fn set_title(&mut self, title: &str) {
        self.shell.window.set_title(title);
    }

    /// Asks the compositor to make the window fullscreen or windowed.
    pub fn set_fullscreen(&mut self, fullscreen: bool) {
        if fullscreen {
            self.shell.window.set_fullscreen(None);
        } else {
            self.shell.window.unset_fullscreen();
        }
    }

    /// Returns whether the compositor last configured the window fullscreen.
    pub fn is_fullscreen(&self) -> bool {
        self.shell.fullscreen
    }

    /// Returns the drawable size in buffer pixels.
    pub fn size(&self) -> (u32, u32) {
        self.shell.buffer_size()
    }

    /// Returns the current output scale.
    pub fn scale(&self) -> Scale {
        self.shell.scale
    }

    /// Schedules a [`WindowEvent::Redraw`] for when the compositor is ready
    /// for a new frame. Repeated calls before that coalesce into one.
    pub fn request_redraw(&mut self) {
        self.shell.redraw.requested = true;
        self.redraw_ping.ping();
    }

    /// Draws a frame with `draw` and shows it. Call on [`WindowEvent::Redraw`];
    /// does nothing before the compositor has configured the window.
    pub fn present(&mut self, draw: impl FnOnce(Frame<'_>)) -> Result<(), WindowError> {
        self.shell.present(draw)
    }
}

impl std::fmt::Debug for Window {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Window")
            .field("size", &self.size())
            .field("scale", &self.scale())
            .field("fullscreen", &self.is_fullscreen())
            .finish_non_exhaustive()
    }
}

fn deliver<A: WindowApp>(app: &mut A) {
    while let Some(event) = app.window().shell.next_event() {
        app.on_window_event(event);
    }
}

enum Scaling {
    Integer,
    Fractional {
        viewport: WpViewport,
        _fractional: WpFractionalScaleV1,
    },
}

struct Shell {
    registry: RegistryState,
    seat: SeatState,
    output: OutputState,
    compositor: CompositorState,
    _xdg_shell: XdgShell,
    shm: Shm,
    pool: SlotPool,
    buffers: Vec<Buffer>,
    window: XdgWindow,
    _viewporter: Option<WpViewporter>,
    _fractional_manager: Option<WpFractionalScaleManagerV1>,
    scaling: Scaling,
    qh: QueueHandle<Shell>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    keyboard_focused: bool,
    pointer: Option<ThemedPointer>,
    xkb_context: xkb::Context,
    keymap: Option<xkb::Keymap>,
    modifiers: Modifiers,
    drag: Drag,
    pointer_position: (f64, f64),
    size: (u32, u32),
    scale: Scale,
    announced: Option<((u32, u32), Scale)>,
    fullscreen: bool,
    redraw: RedrawGate,
    events: VecDeque<WindowEvent>,
}

impl Shell {
    fn buffer_size(&self) -> (u32, u32) {
        self.scale.buffer_size(self.size)
    }

    fn next_event(&mut self) -> Option<WindowEvent> {
        self.events
            .pop_front()
            .or_else(|| self.redraw.take().then_some(WindowEvent::Redraw))
    }

    fn set_scale(&mut self, scale: Scale) {
        self.scale = scale;
        self.announce_size();
    }

    fn announce_size(&mut self) {
        if !self.redraw.configured {
            return;
        }
        let current = (self.buffer_size(), self.scale);
        if self.announced != Some(current) {
            self.announced = Some(current);
            let ((width, height), scale) = current;
            self.events.push_back(WindowEvent::Resized {
                width,
                height,
                scale,
            });
            self.redraw.requested = true;
        }
    }

    fn leave_keyboard(&mut self) {
        if self.keyboard_focused {
            self.keyboard_focused = false;
            self.events.push_back(WindowEvent::KeyboardLeft);
        }
    }

    fn present(&mut self, draw: impl FnOnce(Frame<'_>)) -> Result<(), WindowError> {
        if !self.redraw.configured {
            return Ok(());
        }
        let (width, height) = self.buffer_size();
        let stride = width as usize * 4;
        let index = self.free_buffer(width, height, stride)?;
        let buffer = &self.buffers[index];
        let Some(pixels) = buffer.canvas(&mut self.pool) else {
            return Ok(());
        };
        draw(Frame {
            pixels,
            width,
            height,
            stride,
        });

        let surface = self.window.wl_surface();
        match &self.scaling {
            Scaling::Integer => surface.set_buffer_scale(self.scale.integer()),
            Scaling::Fractional { viewport, .. } => {
                viewport.set_destination(to_i32(self.size.0), to_i32(self.size.1));
            }
        }
        surface.damage_buffer(0, 0, to_i32(width), to_i32(height));
        surface.frame(&self.qh, FrameCallbackData(surface.clone()));
        buffer.attach_to(surface).map_err(buffer_error)?;
        self.window.commit();
        self.redraw.frame_pending = true;
        Ok(())
    }

    fn free_buffer(
        &mut self,
        width: u32,
        height: u32,
        stride: usize,
    ) -> Result<usize, WindowError> {
        self.buffers.retain(|buffer| {
            buffer.height() == to_i32(height) && buffer.stride() as usize == stride
        });
        let pool = &mut self.pool;
        if let Some(index) = self
            .buffers
            .iter()
            .position(|buffer| buffer.canvas(pool).is_some())
        {
            return Ok(index);
        }
        let (buffer, _) = self
            .pool
            .create_buffer(
                to_i32(width),
                to_i32(height),
                to_i32(stride as u32),
                wl_shm::Format::Xrgb8888,
            )
            .map_err(buffer_error)?;
        self.buffers.push(buffer);
        Ok(self.buffers.len() - 1)
    }
}

fn buffer_error(err: impl std::fmt::Display) -> WindowError {
    WindowError::Buffer(std::io::Error::other(err.to_string()))
}

fn to_i32(n: u32) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

impl CompositorHandler for Shell {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        factor: i32,
    ) {
        if matches!(self.scaling, Scaling::Integer) {
            self.set_scale(Scale::from_integer(factor));
        }
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        self.redraw.frame_pending = false;
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for Shell {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}

    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl WindowHandler for Shell {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &XdgWindow) {
        self.events.push_back(WindowEvent::CloseRequested);
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &XdgWindow,
        configure: WindowConfigure,
        _: u32,
    ) {
        if let (Some(width), Some(height)) = configure.new_size {
            self.size = (width.get(), height.get());
        }
        self.fullscreen = configure.is_fullscreen();
        self.redraw.configured = true;
        self.redraw.requested = true;
        self.announce_size();
    }
}

impl SeatHandler for Shell {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        match capability {
            Capability::Keyboard if self.keyboard.is_none() => {
                self.keyboard = self.seat.get_keyboard(qh, &seat, None).ok();
            }
            Capability::Pointer if self.pointer.is_none() => {
                let cursor_surface = self.compositor.create_surface(qh);
                self.pointer = self
                    .seat
                    .get_pointer_with_theme::<Shell, ()>(
                        qh,
                        &seat,
                        self.shm.wl_shm(),
                        cursor_surface,
                        ThemeSpec::System,
                    )
                    .ok();
            }
            _ => {}
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        match capability {
            Capability::Keyboard => {
                if let Some(keyboard) = self.keyboard.take() {
                    keyboard.release();
                    self.leave_keyboard();
                }
            }
            Capability::Pointer => {
                if let Some(pointer) = self.pointer.take() {
                    pointer.pointer().release();
                }
                self.drag.release();
            }
            _ => {}
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl KeyboardHandler for Shell {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
        if !self.keyboard_focused {
            self.keyboard_focused = true;
            self.events.push_back(WindowEvent::KeyboardEntered);
        }
    }

    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
        self.leave_keyboard();
    }

    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        let press = key_press(self.keymap.as_ref(), event, self.modifiers);
        self.events.push_back(WindowEvent::KeyPressed(press));
    }

    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        let press = key_press(self.keymap.as_ref(), event, self.modifiers);
        self.events.push_back(WindowEvent::KeyRepeated(press));
    }

    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        self.events.push_back(WindowEvent::KeyReleased {
            keycode: event.raw_code,
        });
    }

    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        modifiers: keyboard::Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
        self.modifiers = Modifiers {
            ctrl: modifiers.ctrl,
            alt: modifiers.alt,
            shift: modifiers.shift,
        };
    }

    fn update_repeat_info(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        info: keyboard::RepeatInfo,
    ) {
        self.events
            .push_back(WindowEvent::RepeatInfo(RepeatInfo::from(info)));
    }

    fn update_keymap(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        keymap: keyboard::Keymap<'_>,
    ) {
        self.keymap = xkb::Keymap::new_from_string(
            &self.xkb_context,
            keymap.as_string(),
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::COMPILE_NO_FLAGS,
        );
    }
}

impl PointerHandler for Shell {
    fn pointer_frame(
        &mut self,
        conn: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        let mut scroll = (0.0, 0.0);
        for event in events {
            if &event.surface != self.window.wl_surface() {
                continue;
            }
            match event.kind {
                PointerEventKind::Enter { .. } => {
                    if let Some(pointer) = &self.pointer {
                        let _ = pointer.set_cursor(conn, CursorIcon::Default);
                    }
                    self.drag.motion(event.position, self.scale);
                }
                PointerEventKind::Leave { .. } => {}
                PointerEventKind::Motion { .. } => self.drag.motion(event.position, self.scale),
                PointerEventKind::Press { button, .. } if button == BTN_LEFT => self.drag.press(),
                PointerEventKind::Release { button, .. } if button == BTN_LEFT => {
                    self.drag.release()
                }
                PointerEventKind::Press { .. } | PointerEventKind::Release { .. } => {}
                PointerEventKind::Axis {
                    horizontal,
                    vertical,
                    ..
                } => {
                    scroll.0 += horizontal.absolute;
                    scroll.1 += vertical.absolute;
                }
            }
            self.pointer_position = event.position;
        }
        if let Some((dx, dy)) = self.drag.take() {
            self.events.push_back(WindowEvent::Dragged { dx, dy });
        }
        if scroll != (0.0, 0.0) {
            let factor = self.scale.factor();
            self.events.push_back(WindowEvent::Scrolled {
                x: self.pointer_position.0 * factor,
                y: self.pointer_position.1 * factor,
                dx: scroll.0,
                dy: scroll.1,
            });
        }
    }
}

impl ShmHandler for Shell {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Shell {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }

    registry_handlers![OutputState, SeatState];
}

delegate_registry!(Shell);
delegate_dispatch2!(Shell);

/// User data for protocol objects whose events the window ignores.
struct Noop;

impl<I: Proxy> Dispatch2<I, Shell> for Noop {
    fn event(&self, _: &mut Shell, _: &I, _: I::Event, _: &Connection, _: &QueueHandle<Shell>) {}
}

struct FractionalScale;

impl Dispatch2<WpFractionalScaleV1, Shell> for FractionalScale {
    fn event(
        &self,
        shell: &mut Shell,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &Connection,
        _: &QueueHandle<Shell>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            shell.set_scale(Scale::from_fractional(scale));
        }
    }
}

/// The ratio of buffer pixels to surface pixels on the window's output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scale {
    per_120: u32,
}

impl Scale {
    const ONE: Scale = Scale { per_120: 120 };

    fn from_integer(factor: i32) -> Scale {
        Scale {
            per_120: u32::try_from(factor).unwrap_or(1).max(1) * 120,
        }
    }

    fn from_fractional(per_120: u32) -> Scale {
        Scale {
            per_120: per_120.max(1),
        }
    }

    /// Returns the scale as a factor, for example 1.5.
    pub fn factor(self) -> f64 {
        f64::from(self.per_120) / 120.0
    }

    fn integer(self) -> i32 {
        to_i32(self.per_120.div_ceil(120))
    }

    fn buffer_size(self, (width, height): (u32, u32)) -> (u32, u32) {
        let scale = |n: u32| (n * self.per_120 + 60) / 120;
        (scale(width), scale(height))
    }
}

/// Turns pointer motion with the left button held into whole buffer-pixel
/// deltas, carrying the fractional rest to the next frame.
#[derive(Debug, Default)]
struct Drag {
    held: bool,
    last: (f64, f64),
    carry: (f64, f64),
}

impl Drag {
    fn press(&mut self) {
        self.held = true;
        self.carry = (0.0, 0.0);
    }

    fn release(&mut self) {
        self.held = false;
    }

    fn motion(&mut self, position: (f64, f64), scale: Scale) {
        if self.held {
            let factor = scale.factor();
            self.carry.0 += (position.0 - self.last.0) * factor;
            self.carry.1 += (position.1 - self.last.1) * factor;
        }
        self.last = position;
    }

    fn take(&mut self) -> Option<(i32, i32)> {
        let dx = self.carry.0.trunc();
        let dy = self.carry.1.trunc();
        if dx == 0.0 && dy == 0.0 {
            return None;
        }
        self.carry.0 -= dx;
        self.carry.1 -= dy;
        Some((dx as i32, dy as i32))
    }
}

/// Lets a redraw through only once the surface is configured and the
/// compositor has consumed the previous frame.
#[derive(Debug, Default)]
struct RedrawGate {
    configured: bool,
    frame_pending: bool,
    requested: bool,
}

impl RedrawGate {
    fn take(&mut self) -> bool {
        let ready = self.requested && self.configured && !self.frame_pending;
        if ready {
            self.requested = false;
        }
        ready
    }
}

/// Modifier keys active during a key press.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    /// A Control key is active.
    pub ctrl: bool,
    /// An Alt key is active.
    pub alt: bool,
    /// A Shift key is active.
    pub shift: bool,
}

/// A key press, decoded through the compositor's keymap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyPress {
    /// The raw evdev keycode; the matching release carries the same value.
    pub keycode: u32,
    /// The xkb keysym name, for example `a`, `A`, `Return`, or `Left`.
    pub keysym: String,
    /// The UTF-8 text the key produces, empty when it produces none.
    pub text: String,
    /// Ctrl, Alt, and Shift as they were when the key went down.
    pub modifiers: Modifiers,
    /// The keymap marks this key as repeating while held.
    pub repeats: bool,
}

fn key_press(keymap: Option<&xkb::Keymap>, event: KeyEvent, modifiers: Modifiers) -> KeyPress {
    // Wayland keycodes are evdev codes; xkb keycodes are offset by 8.
    let repeats = keymap.is_none_or(|keymap| keymap.key_repeats((event.raw_code + 8).into()));
    KeyPress {
        keycode: event.raw_code,
        keysym: xkb::keysym_get_name(event.keysym),
        text: event.utf8.unwrap_or_default(),
        modifiers,
        repeats,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn us_keymap() -> xkb::Keymap {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        xkb::Keymap::new_from_names(&context, "", "", "us", "", None, xkb::COMPILE_NO_FLAGS)
            .expect("us keymap")
    }

    fn key_event(raw_code: u32, keysym: Keysym, utf8: &str) -> KeyEvent {
        KeyEvent {
            time: 0,
            raw_code,
            keysym,
            utf8: Some(utf8.to_owned()).filter(|text| !text.is_empty()),
        }
    }

    #[test]
    fn key_press_carries_keysym_name_text_and_modifiers() {
        let keymap = us_keymap();
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let press = key_press(Some(&keymap), key_event(30, Keysym::A, "A"), shift);
        assert_eq!(
            press,
            KeyPress {
                keycode: 30,
                keysym: "A".to_owned(),
                text: "A".to_owned(),
                modifiers: shift,
                repeats: true,
            }
        );
        let enter = key_press(
            Some(&keymap),
            key_event(28, Keysym::Return, "\r"),
            Modifiers::default(),
        );
        assert_eq!(enter.keysym, "Return");
    }

    #[test]
    fn modifier_keys_do_not_repeat_per_keymap() {
        let keymap = us_keymap();
        let press = key_press(
            Some(&keymap),
            key_event(42, Keysym::Shift_L, ""),
            Modifiers::default(),
        );
        assert_eq!(press.keysym, "Shift_L");
        assert_eq!(press.text, "");
        assert!(!press.repeats);
    }

    #[test]
    fn redraw_waits_for_the_first_configure() {
        let mut gate = RedrawGate {
            requested: true,
            ..RedrawGate::default()
        };
        assert!(!gate.take());
        gate.configured = true;
        assert!(gate.take());
        assert!(!gate.take());
    }

    #[test]
    fn redraw_waits_for_the_frame_callback() {
        let mut gate = RedrawGate {
            configured: true,
            frame_pending: true,
            requested: true,
        };
        assert!(!gate.take());
        gate.frame_pending = false;
        assert!(gate.take());
    }

    #[test]
    fn drag_reports_whole_buffer_pixels_and_carries_the_rest() {
        let mut drag = Drag::default();
        drag.motion((10.0, 10.0), Scale::ONE);
        drag.press();
        drag.motion((10.75, 9.5), Scale::ONE);
        assert_eq!(drag.take(), None);
        drag.motion((11.5, 8.0), Scale::ONE);
        assert_eq!(drag.take(), Some((1, -2)));
        drag.motion((11.75, 8.0), Scale::ONE);
        assert_eq!(drag.take(), None);
        drag.motion((12.25, 8.0), Scale::ONE);
        assert_eq!(drag.take(), Some((1, 0)));
    }

    #[test]
    fn drag_scales_deltas_to_buffer_pixels() {
        let mut drag = Drag::default();
        drag.press();
        drag.motion((0.0, 0.0), Scale::ONE);
        drag.motion((3.0, -1.0), Scale::from_integer(2));
        assert_eq!(drag.take(), Some((6, -2)));
    }

    #[test]
    fn motion_without_the_button_held_is_not_a_drag() {
        let mut drag = Drag::default();
        drag.motion((0.0, 0.0), Scale::ONE);
        drag.motion((50.0, 50.0), Scale::ONE);
        assert_eq!(drag.take(), None);
        drag.press();
        drag.motion((60.0, 50.0), Scale::ONE);
        drag.release();
        drag.motion((90.0, 50.0), Scale::ONE);
        assert_eq!(drag.take(), Some((10, 0)));
    }

    #[test]
    fn integer_scale_multiplies_buffer_size() {
        assert_eq!(Scale::from_integer(2).buffer_size((640, 480)), (1280, 960));
        assert_eq!(Scale::from_integer(2).factor(), 2.0);
    }

    #[test]
    fn fractional_scale_rounds_buffer_size_half_away_from_zero() {
        let scale = Scale::from_fractional(180);
        assert_eq!(scale.factor(), 1.5);
        assert_eq!(scale.buffer_size((101, 3)), (152, 5));
        assert_eq!(Scale::from_fractional(150).buffer_size((2, 1)), (3, 1));
    }
}
